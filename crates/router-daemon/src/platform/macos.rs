use super::PhysicalNetworkInfo;
use anyhow::{bail, Context, Result};
use router_core::{PidLookup, SocketBinder, TunIo};
use socket2::Socket;
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::pin::Pin;
use std::process::Command;
use tokio::io::unix::AsyncFd;
use tracing::{info, warn};

// Verified against macOS SDK headers:
// <sys/sys_domain.h>, <sys/kern_control.h>, <net/if_utun.h>, <sys/proc_info.h>
const PF_SYSTEM_VAL: libc::c_int = 32;
const AF_SYS_CONTROL_VAL: u16 = 2;
const SYSPROTO_CONTROL_VAL: libc::c_int = 2;
const UTUN_OPT_IFNAME_VAL: libc::c_int = 2;
const CTLIOCGINFO_VAL: libc::c_ulong = 0xc0644e03;
const IP_BOUND_IF_VAL: libc::c_int = 25;
const IPV6_BOUND_IF_VAL: libc::c_int = 125;

const PROC_PIDTBSDINFO_VAL: libc::c_int = 3;
const PROC_PIDLISTFDS_VAL: libc::c_int = 1;
const PROC_PIDFDSOCKETINFO_VAL: libc::c_int = 3;
const PROX_FDTYPE_SOCKET_VAL: u32 = 2;
const SOCKINFO_IN_VAL: libc::c_int = 1;
const SOCKINFO_TCP_VAL: libc::c_int = 2;

const BSDINFO_SIZE: usize = 136;
const BSDINFO_PPID_OFFSET: usize = 16;

const FDINFO_SIZE: usize = 8;
const SOCKET_FDINFO_SIZE: usize = 792;
const SOCKET_FDINFO_PSI_OFFSET: usize = 24;
const PSI_SOI_FAMILY_OFFSET: usize = 160;
const PSI_SOI_KIND_OFFSET: usize = 232;
const PSI_SOI_PROTO_OFFSET: usize = 240;
const INSI_LPORT_OFFSET: usize = 4;

#[repr(C)]
struct CtlInfo {
    ctl_id: u32,
    ctl_name: [libc::c_char; 96],
}

#[repr(C)]
struct SockaddrCtl {
    sc_len: u8,
    sc_family: u8,
    ss_sysaddr: u16,
    sc_id: u32,
    sc_unit: u32,
    sc_reserved: [u32; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ProcFdInfo {
    proc_fd: i32,
    proc_fdtype: u32,
}

const _: () = assert!(std::mem::size_of::<SockaddrCtl>() == 32);
const _: () = assert!(std::mem::size_of::<ProcFdInfo>() == FDINFO_SIZE);

extern "C" {
    fn proc_listallpids(buffer: *mut libc::c_void, buffersize: libc::c_int) -> libc::c_int;
    fn proc_pidinfo(
        pid: libc::c_int,
        flavor: libc::c_int,
        arg: u64,
        buffer: *mut libc::c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
    fn proc_pidfdinfo(
        pid: libc::c_int,
        fd: libc::c_int,
        flavor: libc::c_int,
        buffer: *mut libc::c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
}

pub fn detect_physical_network() -> Result<PhysicalNetworkInfo> {
    let output = Command::new("route")
        .args(["-n", "get", "default"])
        .output()
        .context("failed to run `route -n get default`")?;
    if !output.status.success() {
        bail!(
            "`route -n get default` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut iface_name: Option<String> = None;
    let mut gateway_ip: Option<Ipv4Addr> = None;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("interface:") {
            iface_name = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("gateway:") {
            gateway_ip = rest.trim().parse::<Ipv4Addr>().ok();
        }
    }

    let iface_name = iface_name.context("could not find default interface from `route -n get default`")?;
    if iface_name.starts_with("utun") {
        bail!("default route already points to {iface_name}; stop existing VPN/TUN routes first");
    }

    let c_iface = CString::new(iface_name.as_str())?;
    let iface_index = unsafe { libc::if_nametoindex(c_iface.as_ptr()) };
    if iface_index == 0 {
        bail!("if_nametoindex failed for {iface_name}");
    }

    let mut gateway_ip6: Option<String> = None;
    let mut iface6: Option<String> = None;
    if let Ok(out6) = Command::new("route")
        .args(["-n", "get", "-inet6", "default"])
        .output()
    {
        if out6.status.success() {
            let s6 = String::from_utf8_lossy(&out6.stdout);
            for line in s6.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("gateway:") {
                    let gw = rest.trim();
                    if !gw.is_empty() {
                        gateway_ip6 = Some(gw.to_string());
                    }
                } else if let Some(rest) = trimmed.strip_prefix("interface:") {
                    let iface = rest.trim();
                    if !iface.is_empty() {
                        iface6 = Some(iface.to_string());
                    }
                }
            }
        }
    }
    if iface6.as_deref() != Some(iface_name.as_str()) {
        gateway_ip6 = None;
    }

    Ok(PhysicalNetworkInfo {
        iface_name,
        iface_index,
        iface_index6: Some(iface_index),
        gateway_ip,
        gateway_ip6,
    })
}

#[derive(Debug, Clone)]
pub struct MacOsSocketBinder {
    iface_index: u32,
}

impl MacOsSocketBinder {
    pub fn new(iface_index: u32) -> Self {
        Self { iface_index }
    }
}

impl SocketBinder for MacOsSocketBinder {
    fn bind_socket(&self, sock: &Socket, is_ipv6: bool) -> io::Result<()> {
        let fd = sock.as_raw_fd();
        let idx = self.iface_index;
        let (level, opt) = if is_ipv6 {
            (libc::IPPROTO_IPV6, IPV6_BOUND_IF_VAL)
        } else {
            (libc::IPPROTO_IP, IP_BOUND_IF_VAL)
        };
        let rc = unsafe {
            libc::setsockopt(
                fd,
                level,
                opt,
                &idx as *const u32 as *const libc::c_void,
                std::mem::size_of::<u32>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub struct RouteGuard {
    tun_name: String,
    physical_iface: String,
    scoped_default_added: bool,
    scoped_default6_added: bool,
    active: bool,
}

impl RouteGuard {
    fn new(
        tun_name: String,
        physical_iface: String,
        scoped_default_added: bool,
        scoped_default6_added: bool,
    ) -> Self {
        Self {
            tun_name,
            physical_iface,
            scoped_default_added,
            scoped_default6_added,
            active: true,
        }
    }
}

pub fn install_ipv6_block_routes(tun_name: &str) {
    for net6 in ["::/1", "8000::/1"] {
        match Command::new("route")
            .args(["-n", "add", "-inet6", net6, "-interface", tun_name])
            .output()
        {
            Ok(out) if !out.status.success() => {
                warn!(
                    "route add -inet6 {net6} stderr: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            Err(e) => warn!("failed to add IPv6 route {net6} -> {tun_name}: {e}"),
            _ => {}
        }
    }
}

pub fn remove_ipv6_block_routes(_tun_name: &str) {
    let _ = Command::new("route")
        .args(["-n", "delete", "-inet6", "::/1"])
        .output();
    let _ = Command::new("route")
        .args(["-n", "delete", "-inet6", "8000::/1"])
        .output();
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        info!("cleaning up split-default routes on {}", self.tun_name);
        let _ = Command::new("route")
            .args(["-n", "delete", "-net", "0.0.0.0/1"])
            .output();
        let _ = Command::new("route")
            .args(["-n", "delete", "-net", "128.0.0.0/1"])
            .output();
        remove_ipv6_block_routes(&self.tun_name);
        if self.scoped_default_added {
            let _ = Command::new("route")
                .args([
                    "-n",
                    "delete",
                    "-net",
                    "default",
                    "-ifscope",
                    &self.physical_iface,
                ])
                .output();
        }
        if self.scoped_default6_added {
            let _ = Command::new("route")
                .args([
                    "-n",
                    "delete",
                    "-inet6",
                    "default",
                    "-ifscope",
                    &self.physical_iface,
                ])
                .output();
        }
    }
}

pub struct MacOsTunDevice {
    async_fd: AsyncFd<OwnedFd>,
}

impl MacOsTunDevice {
    fn create_utun() -> Result<(OwnedFd, String)> {
        let fd = unsafe {
            libc::socket(
                PF_SYSTEM_VAL,
                libc::SOCK_DGRAM,
                SYSPROTO_CONTROL_VAL,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error())
                .context("failed to open PF_SYSTEM utun socket (are you running as root?)");
        }
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };

        let mut ctl_info = CtlInfo {
            ctl_id: 0,
            ctl_name: [0; 96],
        };
        let utun_ctrl = b"com.apple.net.utun_control\0";
        for (i, &b) in utun_ctrl.iter().enumerate() {
            ctl_info.ctl_name[i] = b as libc::c_char;
        }
        let rc = unsafe { libc::ioctl(owned.as_raw_fd(), CTLIOCGINFO_VAL, &mut ctl_info) };
        if rc != 0 {
            return Err(io::Error::last_os_error()).context("ioctl CTLIOCGINFO failed");
        }

        let sc = SockaddrCtl {
            sc_len: std::mem::size_of::<SockaddrCtl>() as u8,
            sc_family: libc::AF_SYSTEM as u8,
            ss_sysaddr: AF_SYS_CONTROL_VAL,
            sc_id: ctl_info.ctl_id,
            sc_unit: 0, // auto-assign utunN
            sc_reserved: [0; 5],
        };
        let rc = unsafe {
            libc::connect(
                owned.as_raw_fd(),
                &sc as *const SockaddrCtl as *const libc::sockaddr,
                std::mem::size_of::<SockaddrCtl>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error()).context("connect utun sockaddr_ctl failed");
        }

        let mut name_buf = [0u8; 64];
        let mut name_len = name_buf.len() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                owned.as_raw_fd(),
                SYSPROTO_CONTROL_VAL,
                UTUN_OPT_IFNAME_VAL,
                name_buf.as_mut_ptr() as *mut libc::c_void,
                &mut name_len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error()).context("getsockopt UTUN_OPT_IFNAME failed");
        }
        let ifname = unsafe { CStr::from_ptr(name_buf.as_ptr() as *const libc::c_char) }
            .to_string_lossy()
            .into_owned();

        // Set non-blocking for Tokio AsyncFd.
        let flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error()).context("fcntl F_GETFL failed");
        }
        let rc = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if rc != 0 {
            return Err(io::Error::last_os_error()).context("fcntl O_NONBLOCK failed");
        }

        Ok((owned, ifname))
    }
}

pub fn open_tun(
    tun_ip: Ipv4Addr,
    net_info: &PhysicalNetworkInfo,
) -> Result<(MacOsTunDevice, String, RouteGuard)> {
    let (fd, ifname) = MacOsTunDevice::create_utun()?;
    let peer_ip = Ipv4Addr::new(
        tun_ip.octets()[0],
        tun_ip.octets()[1],
        tun_ip.octets()[2],
        tun_ip.octets()[3].saturating_sub(1).max(1),
    );
    let ip_s = tun_ip.to_string();
    let peer_s = peer_ip.to_string();

    let ifcfg = Command::new("ifconfig")
        .args([&ifname, "inet", &ip_s, &peer_s, "up", "mtu", "1500"])
        .output()
        .context("failed to execute ifconfig")?;
    if !ifcfg.status.success() {
        bail!(
            "ifconfig {ifname} failed: {}",
            String::from_utf8_lossy(&ifcfg.stderr)
        );
    }

    // Assign a ULA IPv6 address so we can capture IPv6 traffic and reject it cleanly via ICMPv6.
    let ifcfg6 = Command::new("ifconfig")
        .args([&ifname, "inet6", "fd00:88::2", "prefixlen", "64", "up"])
        .output()
        .context("failed to execute ifconfig inet6")?;
    if !ifcfg6.status.success() {
        warn!(
            "ifconfig {ifname} inet6 stderr: {}",
            String::from_utf8_lossy(&ifcfg6.stderr)
        );
    }

    // CRITICAL on macOS: IP_BOUND_IF looks up the per-interface scoped routing table.
    // Ensure `<default> -ifscope <physical_iface>` exists before hijacking 0.0.0.0/1 + 128.0.0.0/1.
    let mut scoped_added = false;
    if let Some(gw) = net_info.gateway_ip {
        let gw_s = gw.to_string();
        let sc = Command::new("route")
            .args([
                "-n",
                "add",
                "-net",
                "default",
                &gw_s,
                "-ifscope",
                &net_info.iface_name,
            ])
            .output()
            .with_context(|| format!("failed to add scoped default route on {}", net_info.iface_name))?;
        if sc.status.success() {
            scoped_added = true;
            info!(
                "installed scoped default route via {} on {}",
                gw_s, net_info.iface_name
            );
        } else {
            warn!(
                "route add -ifscope {} stderr: {}",
                net_info.iface_name,
                String::from_utf8_lossy(&sc.stderr)
            );
        }
    }

    let mut scoped6_added = false;
    if let Some(gw6) = &net_info.gateway_ip6 {
        let sc6 = Command::new("route")
            .args([
                "-n",
                "add",
                "-inet6",
                "default",
                gw6,
                "-ifscope",
                &net_info.iface_name,
            ])
            .output();
        match sc6 {
            Ok(out) if out.status.success() => {
                scoped6_added = true;
                info!(
                    "installed scoped IPv6 default route via {} on {}",
                    gw6, net_info.iface_name
                );
            }
            Ok(out) => {
                warn!(
                    "route add -inet6 -ifscope {} stderr: {}",
                    net_info.iface_name,
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            Err(e) => {
                warn!("failed to add scoped IPv6 default route on {}: {e}", net_info.iface_name);
            }
        }
    }

    // Install IPv4 + IPv6 split-default routes so per-profile IPv6 policies apply to every profile.
    let guard = RouteGuard::new(
        ifname.clone(),
        net_info.iface_name.clone(),
        scoped_added,
        scoped6_added,
    );
    for net in ["0.0.0.0/1", "128.0.0.0/1"] {
        let out = Command::new("route")
            .args(["-n", "add", "-net", net, "-interface", &ifname])
            .output()
            .with_context(|| format!("failed to add route {net} -> {ifname}"))?;
        if !out.status.success() {
            bail!(
                "failed to install split-default route {net} -> {ifname}: {} (disconnect any other VPN/TUN and retry)",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    install_ipv6_block_routes(&ifname);

    let async_fd = unsafe { AsyncFd::register(fd) }.map_err(io::Error::from)?;
    Ok((MacOsTunDevice { async_fd }, ifname, guard))
}

impl TunIo for MacOsTunDevice {
    fn recv_packet<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                let mut guard = self.async_fd.readable().await?;
                match guard.try_io(|inner| {
                    let fd: RawFd = inner.get_ref().as_raw_fd();
                    let n = unsafe {
                        libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                    };
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }) {
                    Ok(Ok(n)) => {
                        // macOS utun prepends 4-byte AF header ([0,0,0,AF_INET=2]).
                        if n <= 4 {
                            continue;
                        }
                        let af = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
                        if af != libc::AF_INET as u32 && af != libc::AF_INET6 as u32 {
                            continue;
                        }
                        return Ok(buf[4..n].to_vec());
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_would_block) => continue,
                }
            }
        })
    }

    fn send_packet<'a>(
        &'a mut self,
        pkt: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let af = if !pkt.is_empty() && (pkt[0] >> 4) == 6 {
                libc::AF_INET6 as u32
            } else {
                libc::AF_INET as u32
            };
            let mut framed = Vec::with_capacity(4 + pkt.len());
            framed.extend_from_slice(&af.to_be_bytes());
            framed.extend_from_slice(pkt);

            loop {
                let mut guard = self.async_fd.writable().await?;
                match guard.try_io(|inner| {
                    let fd: RawFd = inner.get_ref().as_raw_fd();
                    let n = unsafe {
                        libc::write(
                            fd,
                            framed.as_ptr() as *const libc::c_void,
                            framed.len(),
                        )
                    };
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                }) {
                    Ok(res) => return res,
                    Err(_would_block) => continue,
                }
            }
        })
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = io::Error::last_os_error().raw_os_error();
    err == Some(libc::EPERM)
}

pub fn collect_descendant_pids(root_pid: u32) -> Vec<u32> {
    let bytes_needed = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if bytes_needed <= 0 {
        return vec![root_pid];
    }
    let count = (bytes_needed as usize / std::mem::size_of::<libc::pid_t>()) + 64;
    let mut pids = vec![0 as libc::pid_t; count];
    let ret = unsafe {
        proc_listallpids(
            pids.as_mut_ptr() as *mut libc::c_void,
            (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
        )
    };
    if ret <= 0 {
        return vec![root_pid];
    }
    let num_pids = (ret as usize) / std::mem::size_of::<libc::pid_t>();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut bsd_buf = [0u8; BSDINFO_SIZE];

    for &pid in &pids[..num_pids.min(pids.len())] {
        if pid <= 0 {
            continue;
        }
        let n = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTBSDINFO_VAL,
                0,
                bsd_buf.as_mut_ptr() as *mut libc::c_void,
                BSDINFO_SIZE as libc::c_int,
            )
        };
        if n as usize == BSDINFO_SIZE {
            let ppid = u32::from_ne_bytes([
                bsd_buf[BSDINFO_PPID_OFFSET],
                bsd_buf[BSDINFO_PPID_OFFSET + 1],
                bsd_buf[BSDINFO_PPID_OFFSET + 2],
                bsd_buf[BSDINFO_PPID_OFFSET + 3],
            ]);
            children_map.entry(ppid).or_default().push(pid as u32);
        }
    }

    let mut result = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    while let Some(cur) = queue.pop_front() {
        if !result.contains(&cur) {
            result.push(cur);
            if let Some(children) = children_map.get(&cur) {
                for &child in children {
                    queue.push_back(child);
                }
            }
        }
    }
    result
}

pub fn terminate_process_tree(root_pid: u32) {
    if root_pid <= 1 {
        return;
    }
    let pids = collect_descendant_pids(root_pid);
    for pid in pids.into_iter().rev() {
        if pid > 1 {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct MacOsPidLookup;

impl PidLookup for MacOsPidLookup {
    fn collect_descendants(&self, root_pid: u32) -> Vec<u32> {
        collect_descendant_pids(root_pid)
    }

    fn lookup_socket_pid(
        &self,
        is_udp: bool,
        src_ip: IpAddr,
        src_port: u16,
        tracked_pids: &[u32],
    ) -> Option<u32> {
        let target_lport_be = src_port.to_be() as i32;
        let expected_family = if src_ip.is_ipv6() {
            libc::AF_INET6
        } else {
            libc::AF_INET
        };

        for &pid in tracked_pids {
            let needed = unsafe {
                proc_pidinfo(
                    pid as libc::c_int,
                    PROC_PIDLISTFDS_VAL,
                    0,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if needed <= 0 {
                continue;
            }
            let fd_cap = (needed as usize / FDINFO_SIZE) + 16;
            let mut fds = vec![
                ProcFdInfo {
                    proc_fd: 0,
                    proc_fdtype: 0,
                };
                fd_cap
            ];
            let actual = unsafe {
                proc_pidinfo(
                    pid as libc::c_int,
                    PROC_PIDLISTFDS_VAL,
                    0,
                    fds.as_mut_ptr() as *mut libc::c_void,
                    (fds.len() * FDINFO_SIZE) as libc::c_int,
                )
            };
            if actual <= 0 {
                continue;
            }
            let fd_count = (actual as usize) / FDINFO_SIZE;
            let mut sock_buf = [0u8; SOCKET_FDINFO_SIZE];

            for fd_info in &fds[..fd_count.min(fds.len())] {
                if fd_info.proc_fdtype != PROX_FDTYPE_SOCKET_VAL {
                    continue;
                }
                let s_bytes = unsafe {
                    proc_pidfdinfo(
                        pid as libc::c_int,
                        fd_info.proc_fd,
                        PROC_PIDFDSOCKETINFO_VAL,
                        sock_buf.as_mut_ptr() as *mut libc::c_void,
                        SOCKET_FDINFO_SIZE as libc::c_int,
                    )
                };
                if s_bytes as usize != SOCKET_FDINFO_SIZE {
                    continue;
                }
                let psi = &sock_buf[SOCKET_FDINFO_PSI_OFFSET..];
                let family = i32::from_ne_bytes([
                    psi[PSI_SOI_FAMILY_OFFSET],
                    psi[PSI_SOI_FAMILY_OFFSET + 1],
                    psi[PSI_SOI_FAMILY_OFFSET + 2],
                    psi[PSI_SOI_FAMILY_OFFSET + 3],
                ]);
                if family != expected_family {
                    continue;
                }
                let kind = i32::from_ne_bytes([
                    psi[PSI_SOI_KIND_OFFSET],
                    psi[PSI_SOI_KIND_OFFSET + 1],
                    psi[PSI_SOI_KIND_OFFSET + 2],
                    psi[PSI_SOI_KIND_OFFSET + 3],
                ]);
                let expected_kind = if is_udp {
                    SOCKINFO_IN_VAL
                } else {
                    SOCKINFO_TCP_VAL
                };
                if kind != expected_kind {
                    continue;
                }
                // Both in_sockinfo and tcp_sockinfo.tcpsi_ini start at PSI_SOI_PROTO_OFFSET.
                let lport_off = PSI_SOI_PROTO_OFFSET + INSI_LPORT_OFFSET;
                let lport = i32::from_ne_bytes([
                    psi[lport_off],
                    psi[lport_off + 1],
                    psi[lport_off + 2],
                    psi[lport_off + 3],
                ]);
                if lport == target_lport_be {
                    return Some(pid);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn libproc_finds_live_tcp_and_udp_sockets_for_current_pid() {
        let my_pid = std::process::id();
        assert!(is_pid_alive(my_pid));
        let descendants = collect_descendant_pids(my_pid);
        assert!(descendants.contains(&my_pid));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let listen_addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(listen_addr).unwrap();
        let _server = listener.accept().unwrap();
        let client_local_port = client.local_addr().unwrap().port();

        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_local_port = udp.local_addr().unwrap().port();

        let lookup = MacOsPidLookup;
        let found_tcp = lookup.lookup_socket_pid(
            false,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            client_local_port,
            &[my_pid],
        );
        assert_eq!(found_tcp, Some(my_pid), "failed to find live TCP socket PID");

        let found_udp = lookup.lookup_socket_pid(
            true,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            udp_local_port,
            &[my_pid],
        );
        assert_eq!(found_udp, Some(my_pid), "failed to find live UDP socket PID");

        // Also verify IPv6 live TCP and UDP sockets via libproc.
        let listener6 = TcpListener::bind("[::1]:0").unwrap();
        let listen6_addr = listener6.local_addr().unwrap();
        let client6 = TcpStream::connect(listen6_addr).unwrap();
        let _server6 = listener6.accept().unwrap();
        let client6_local_port = client6.local_addr().unwrap().port();

        let udp6 = UdpSocket::bind("[::1]:0").unwrap();
        let udp6_local_port = udp6.local_addr().unwrap().port();

        let found_tcp6 = lookup.lookup_socket_pid(
            false,
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            client6_local_port,
            &[my_pid],
        );
        assert_eq!(found_tcp6, Some(my_pid), "failed to find live IPv6 TCP socket PID");

        let found_udp6 = lookup.lookup_socket_pid(
            true,
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            udp6_local_port,
            &[my_pid],
        );
        assert_eq!(found_udp6, Some(my_pid), "failed to find live IPv6 UDP socket PID");
    }
}
