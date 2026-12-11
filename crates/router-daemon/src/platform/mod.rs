use anyhow::Result;
use router_core::{PidLookup, SocketBinder, TunIo};
use std::net::Ipv4Addr;

#[derive(Debug, Clone)]
pub struct PhysicalNetworkInfo {
    pub iface_name: String,
    pub iface_index: u32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub iface_index6: Option<u32>,
    pub gateway_ip: Option<Ipv4Addr>,
    #[cfg_attr(windows, allow(dead_code))]
    pub gateway_ip6: Option<String>,
}

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "macos")]
pub use macos::{
    collect_descendant_pids, detect_physical_network, is_pid_alive, open_tun,
    terminate_process_tree, MacOsPidLookup as PlatformPidLookup,
    MacOsSocketBinder as PhysicalSocketBinder, MacOsTunDevice as PlatformTunDevice, RouteGuard,
};

#[cfg(target_os = "windows")]
pub use windows::{
    collect_descendant_pids, detect_physical_network, is_pid_alive, open_tun,
    terminate_process_tree, RouteGuard, WindowsPidLookup as PlatformPidLookup,
    WindowsSocketBinder as PhysicalSocketBinder, WindowsTunDevice as PlatformTunDevice,
};

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
compile_error!("router-daemon currently supports macOS and Windows only");

pub fn setup_platform_tun(
    tun_ip: Ipv4Addr,
    net_info: &PhysicalNetworkInfo,
) -> Result<(PlatformTunDevice, String, RouteGuard)> {
    open_tun(tun_ip, net_info)
}

pub fn make_pid_lookup() -> Box<dyn PidLookup> {
    Box::new(PlatformPidLookup::default())
}

pub fn make_socket_binder(net_info: &PhysicalNetworkInfo) -> Box<dyn SocketBinder> {
    #[cfg(target_os = "windows")]
    {
        Box::new(PhysicalSocketBinder::new(
            net_info.iface_index,
            net_info.iface_index6.unwrap_or(net_info.iface_index),
        ))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Box::new(PhysicalSocketBinder::new(net_info.iface_index))
    }
}

#[allow(dead_code)]
fn _assert_tun_io<T: TunIo>() {}
