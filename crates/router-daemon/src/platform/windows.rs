use super::PhysicalNetworkInfo;
use anyhow::{bail, Context, Result};
use libloading::Library;
use router_core::{PidLookup, SocketBinder, TunIo};
use socket2::Socket;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::os::windows::io::AsRawSocket;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Command;
use std::sync::Arc;
use tracing::{info, warn};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetBestInterfaceEx, GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID,
    MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{
    setsockopt, AF_INET, AF_INET6, IPPROTO_IP, IPPROTO_IPV6, IP_UNICAST_IF, SOCKADDR, SOCKADDR_IN,
    SOCKET,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
};

type WintunAdapterHandle = *mut c_void;
type WintunSessionHandle = *mut c_void;

type FnWintunCreateAdapter = unsafe extern "system" fn(
    name: *const u16,
    tunnel_type: *const u16,
    requested_guid: *const [u8; 16],
) -> WintunAdapterHandle;
type FnWintunCloseAdapter = unsafe extern "system" fn(adapter: WintunAdapterHandle);
type FnWintunStartSession =
    unsafe extern "system" fn(adapter: WintunAdapterHandle, capacity: u32) -> WintunSessionHandle;
type FnWintunEndSession = unsafe extern "system" fn(session: WintunSessionHandle);
type FnWintunGetReadWaitEvent = unsafe extern "system" fn(session: WintunSessionHandle) -> HANDLE;
type FnWintunReceivePacket =
    unsafe extern "system" fn(session: WintunSessionHandle, packet_size: *mut u32) -> *mut u8;
type FnWintunReleaseReceivePacket =
    unsafe extern "system" fn(session: WintunSessionHandle, packet: *const u8);
type FnWintunAllocateSendPacket =
    unsafe extern "system" fn(session: WintunSessionHandle, packet_size: u32) -> *mut u8;
type FnWintunSendPacket =
    unsafe extern "system" fn(session: WintunSessionHandle, packet: *const u8);

struct WintunApi {
    _lib: Library,
    create_adapter: FnWintunCreateAdapter,
    close_adapter: FnWintunCloseAdapter,
    start_session: FnWintunStartSession,
    end_session: FnWintunEndSession,
    get_read_wait_event: FnWintunGetReadWaitEvent,
    receive_packet: FnWintunReceivePacket,
    release_receive_packet: FnWintunReleaseReceivePacket,
    allocate_send_packet: FnWintunAllocateSendPacket,
    send_packet: FnWintunSendPacket,
}

unsafe impl Send for WintunApi {}
unsafe impl Sync for WintunApi {}

impl WintunApi {
    fn load() -> Result<Self> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("wintun.dll"));
            }
        }
        candidates.push(PathBuf::from("wintun.dll"));

        let mut last_err = None;
        let mut loaded = None;
        for path in &candidates {
            match unsafe { Library::new(path) } {
                Ok(lib) => {
                    loaded = Some(lib);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }

        let lib = loaded.with_context(|| {
            format!(
                "could not load signed wintun.dll (place wintun.dll from https://www.wintun.net next to router-daemon.exe): {:?}",
                last_err
            )
        })?;

        unsafe {
            let create_adapter = *lib.get::<FnWintunCreateAdapter>(b"WintunCreateAdapter\0")?;
            let close_adapter = *lib.get::<FnWintunCloseAdapter>(b"WintunCloseAdapter\0")?;
            let start_session = *lib.get::<FnWintunStartSession>(b"WintunStartSession\0")?;
            let end_session = *lib.get::<FnWintunEndSession>(b"WintunEndSession\0")?;
            let get_read_wait_event =
                *lib.get::<FnWintunGetReadWaitEvent>(b"WintunGetReadWaitEvent\0")?;
            let receive_packet = *lib.get::<FnWintunReceivePacket>(b"WintunReceivePacket\0")?;
            let release_receive_packet =
                *lib.get::<FnWintunReleaseReceivePacket>(b"WintunReleaseReceivePacket\0")?;
            let allocate_send_packet =
                *lib.get::<FnWintunAllocateSendPacket>(b"WintunAllocateSendPacket\0")?;
            let send_packet = *lib.get::<FnWintunSendPacket>(b"WintunSendPacket\0")?;

            Ok(Self {
                _lib: lib,
                create_adapter,
                close_adapter,
                start_session,
                end_session,
                get_read_wait_event,
                receive_packet,
                release_receive_packet,
                allocate_send_packet,
                send_packet,
            })
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn detect_physical_network() -> Result<PhysicalNetworkInfo> {
    let mut dest: SOCKADDR_IN = unsafe { std::mem::zeroed() };
    dest.sin_family = AF_INET;
    dest.sin_addr.S_un.S_addr = u32::from_ne_bytes([1, 1, 1, 1]);
    let mut best_if: u32 = 0;
    let rc = unsafe {
        GetBestInterfaceEx(
            &dest as *const SOCKADDR_IN as *const SOCKADDR,
            &mut best_if,
        )
    };
    if rc != NO_ERROR || best_if == 0 {
        bail!("GetBestInterfaceEx failed with code {rc}");
    }
    Ok(PhysicalNetworkInfo {
        iface_name: format!("ifIndex:{best_if}"),
        iface_index: best_if,
        gateway_ip: None,
        gateway_ip6: None,
    })
}

const IPV6_UNICAST_IF_VAL: i32 = 31;

#[derive(Debug, Clone)]
pub struct WindowsSocketBinder {
    iface_index: u32,
}

impl WindowsSocketBinder {
    pub fn new(iface_index: u32) -> Self {
        Self { iface_index }
    }
}

impl SocketBinder for WindowsSocketBinder {
    fn bind_socket(&self, sock: &Socket, is_ipv6: bool) -> io::Result<()> {
        if is_ipv6 {
            // Windows IPV6_UNICAST_IF uses host byte order.
            let idx_host = self.iface_index;
            let rc = unsafe {
                setsockopt(
                    sock.as_raw_socket() as SOCKET,
                    IPPROTO_IPV6 as i32,
                    IPV6_UNICAST_IF_VAL,
                    &idx_host as *const u32 as *const u8,
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
        } else {
            // Windows IP_UNICAST_IF requires network byte order (big-endian).
            let idx_be = self.iface_index.to_be();
            let rc = unsafe {
                setsockopt(
                    sock.as_raw_socket() as SOCKET,
                    IPPROTO_IP as i32,
                    IP_UNICAST_IF as i32,
                    &idx_be as *const u32 as *const u8,
                    std::mem::size_of::<u32>() as i32,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

struct WintunSessionOwner {
    api: Arc<WintunApi>,
    adapter: WintunAdapterHandle,
    session: WintunSessionHandle,
}

unsafe impl Send for WintunSessionOwner {}
unsafe impl Sync for WintunSessionOwner {}

impl Drop for WintunSessionOwner {
    fn drop(&mut self) {
        unsafe {
            (self.api.end_session)(self.session);
            (self.api.close_adapter)(self.adapter);
        }
    }
}

pub struct RouteGuard {
    tun_ip: String,
    adapter_name: String,
    active: bool,
}

fn hidden_cmd(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn install_ipv6_block_routes(adapter_name: &str) {
    for prefix6 in ["::/1", "8000::/1"] {
        let _ = hidden_cmd("netsh")
            .args([
                "interface",
                "ipv6",
                "add",
                "route",
                prefix6,
                adapter_name,
                "metric=5",
            ])
            .output();
    }
}

pub fn remove_ipv6_block_routes(adapter_name: &str) {
    for prefix6 in ["::/1", "8000::/1"] {
        let _ = hidden_cmd("netsh")
            .args([
                "interface",
                "ipv6",
                "delete",
                "route",
                prefix6,
                adapter_name,
            ])
            .status();
    }
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        info!("cleaning up Windows split-default routes");
        let _ = hidden_cmd("route")
            .args(["delete", "0.0.0.0", "mask", "128.0.0.0", &self.tun_ip])
            .status();
        let _ = hidden_cmd("route")
            .args(["delete", "128.0.0.0", "mask", "128.0.0.0", &self.tun_ip])
            .status();
        remove_ipv6_block_routes(&self.adapter_name);
    }
}

pub struct WindowsTunDevice {
    owner: Arc<WintunSessionOwner>,
    rx_rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

pub fn open_tun(
    tun_ip: Ipv4Addr,
    _net_info: &PhysicalNetworkInfo,
) -> Result<(WindowsTunDevice, String, RouteGuard)> {
    let api = Arc::new(WintunApi::load()?);
    let adapter_name = "ChromeTunRouter";
    let name_w = to_wide_null(adapter_name);
    let type_w = to_wide_null("Wintun");

    let adapter = unsafe { (api.create_adapter)(name_w.as_ptr(), type_w.as_ptr(), std::ptr::null()) };
    if adapter.is_null() {
        bail!(
            "WintunCreateAdapter failed (last error: {}; run as Administrator)",
            unsafe { GetLastError() }
        );
    }

    let ring_capacity = 0x40_0000; // 4 MiB ring buffer
    let session = unsafe { (api.start_session)(adapter, ring_capacity) };
    if session.is_null() {
        unsafe { (api.close_adapter)(adapter) };
        bail!("WintunStartSession failed (last error: {})", unsafe { GetLastError() });
    }

    let owner = Arc::new(WintunSessionOwner {
        api: Arc::clone(&api),
        adapter,
        session,
    });

    let ip_s = tun_ip.to_string();
    let netsh_out = hidden_cmd("netsh")
        .args([
            "interface",
            "ipv4",
            "set",
            "address",
            &format!("name={adapter_name}"),
            "source=static",
            &format!("address={ip_s}"),
            "mask=255.255.255.0",
        ])
        .output()
        .context("failed to execute netsh")?;
    if !netsh_out.status.success() {
        warn!(
            "netsh address config stderr: {}",
            String::from_utf8_lossy(&netsh_out.stderr)
        );
    }

    let guard = RouteGuard {
        tun_ip: ip_s.clone(),
        adapter_name: adapter_name.to_string(),
        active: true,
    };
    for prefix in ["0.0.0.0", "128.0.0.0"] {
        let out = hidden_cmd("route")
            .args(["add", prefix, "mask", "128.0.0.0", &ip_s, "metric", "5"])
            .output()
            .with_context(|| format!("failed to add route {prefix}/1"))?;
        if !out.status.success() {
            warn!(
                "route add {prefix} stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    // Capture IPv6 traffic on Wintun as well so dual-stack browsers fall back cleanly to IPv4.
    let _ = hidden_cmd("netsh")
        .args([
            "interface",
            "ipv6",
            "set",
            "address",
            &format!("interface={adapter_name}"),
            "address=fd00:88::2/64",
        ])
        .output();
    install_ipv6_block_routes(adapter_name);

    let (rx_tx, rx_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
    let owner_reader = Arc::clone(&owner);
    std::thread::spawn(move || {
        let wait_event = unsafe { (owner_reader.api.get_read_wait_event)(owner_reader.session) };
        loop {
            let mut size: u32 = 0;
            let ptr = unsafe { (owner_reader.api.receive_packet)(owner_reader.session, &mut size) };
            if !ptr.is_null() {
                let pkt = unsafe { std::slice::from_raw_parts(ptr, size as usize) }.to_vec();
                unsafe { (owner_reader.api.release_receive_packet)(owner_reader.session, ptr) };
                if rx_tx.blocking_send(pkt).is_err() {
                    break;
                }
            } else {
                let err = unsafe { GetLastError() };
                if err == 259 {
                    // ERROR_NO_MORE_ITEMS
                    unsafe { WaitForSingleObject(wait_event, INFINITE) };
                } else {
                    break;
                }
            }
        }
    });

    Ok((WindowsTunDevice { owner, rx_rx }, adapter_name.to_string(), guard))
}

impl TunIo for WindowsTunDevice {
    fn recv_packet<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move {
            self.rx_rx
                .recv()
                .await
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "wintun reader closed"))
        })
    }

    fn send_packet<'a>(
        &'a mut self,
        pkt: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let size = pkt.len() as u32;
            let buf_ptr =
                unsafe { (self.owner.api.allocate_send_packet)(self.owner.session, size) };
            if buf_ptr.is_null() {
                return Err(io::Error::last_os_error());
            }
            unsafe {
                std::ptr::copy_nonoverlapping(pkt.as_ptr(), buf_ptr, pkt.len());
                (self.owner.api.send_packet)(self.owner.session, buf_ptr);
            }
            Ok(())
        })
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    unsafe { CloseHandle(handle) };
    true
}

pub fn collect_descendant_pids(root_pid: u32) -> Vec<u32> {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return vec![root_pid];
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            children_map
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snap) };

    let mut result = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_pid);
    while let Some(cur) = queue.pop_front() {
        if !result.contains(&cur) {
            result.push(cur);
            if let Some(children) = children_map.get(&cur) {
                for &c in children {
                    queue.push_back(c);
                }
            }
        }
    }
    result
}

#[derive(Debug, Default)]
pub struct WindowsPidLookup;

impl PidLookup for WindowsPidLookup {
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
        let tracked_set: HashSet<u32> = tracked_pids.iter().copied().collect();
        let mut size: u32 = 0;
        let af = if src_ip.is_ipv6() {
            AF_INET6 as u32
        } else {
            AF_INET as u32
        };

        if !is_udp {
            unsafe {
                GetExtendedTcpTable(
                    std::ptr::null_mut(),
                    &mut size,
                    0,
                    af,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                );
            }
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u8; size as usize];
            let rc = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                    0,
                    af,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            };
            if rc != NO_ERROR {
                return None;
            }
            if src_ip.is_ipv6() {
                let table = unsafe { &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID) };
                let rows = unsafe {
                    std::slice::from_raw_parts(
                        table.table.as_ptr() as *const MIB_TCP6ROW_OWNER_PID,
                        table.dwNumEntries as usize,
                    )
                };
                for row in rows {
                    let lport = u16::from_be(row.dwLocalPort as u16);
                    if lport == src_port && tracked_set.contains(&row.dwOwningPid) {
                        return Some(row.dwOwningPid);
                    }
                }
            } else {
                let table = unsafe { &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID) };
                let rows = unsafe {
                    std::slice::from_raw_parts(
                        table.table.as_ptr() as *const MIB_TCPROW_OWNER_PID,
                        table.dwNumEntries as usize,
                    )
                };
                for row in rows {
                    let lport = u16::from_be(row.dwLocalPort as u16);
                    if lport == src_port && tracked_set.contains(&row.dwOwningPid) {
                        return Some(row.dwOwningPid);
                    }
                }
            }
        } else {
            unsafe {
                GetExtendedUdpTable(
                    std::ptr::null_mut(),
                    &mut size,
                    0,
                    af,
                    UDP_TABLE_OWNER_PID,
                    0,
                );
            }
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u8; size as usize];
            let rc = unsafe {
                GetExtendedUdpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                    0,
                    af,
                    UDP_TABLE_OWNER_PID,
                    0,
                )
            };
            if rc != NO_ERROR {
                return None;
            }
            if src_ip.is_ipv6() {
                let table = unsafe { &*(buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID) };
                let rows = unsafe {
                    std::slice::from_raw_parts(
                        table.table.as_ptr() as *const MIB_UDP6ROW_OWNER_PID,
                        table.dwNumEntries as usize,
                    )
                };
                for row in rows {
                    let lport = u16::from_be(row.dwLocalPort as u16);
                    if lport == src_port && tracked_set.contains(&row.dwOwningPid) {
                        return Some(row.dwOwningPid);
                    }
                }
            } else {
                let table = unsafe { &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID) };
                let rows = unsafe {
                    std::slice::from_raw_parts(
                        table.table.as_ptr() as *const MIB_UDPROW_OWNER_PID,
                        table.dwNumEntries as usize,
                    )
                };
                for row in rows {
                    let lport = u16::from_be(row.dwLocalPort as u16);
                    if lport == src_port && tracked_set.contains(&row.dwOwningPid) {
                        return Some(row.dwOwningPid);
                    }
                }
            }
        }
        None
    }
}
