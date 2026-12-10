use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    Direct,
    #[default]
    Socks5,
    Http,
}

impl ProxyKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProxyKind::Direct => "DIRECT",
            ProxyKind::Socks5 => "SOCKS5",
            ProxyKind::Http => "HTTP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Ipv6Mode {
    #[default]
    Block,
    Direct,
    Proxy,
}

impl Ipv6Mode {
    pub fn next(self) -> Self {
        match self {
            Ipv6Mode::Block => Ipv6Mode::Direct,
            Ipv6Mode::Direct => Ipv6Mode::Proxy,
            Ipv6Mode::Proxy => Ipv6Mode::Block,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Ipv6Mode::Block => "IPv6: Block",
            Ipv6Mode::Direct => "IPv6: Direct",
            Ipv6Mode::Proxy => "IPv6: Proxy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    #[serde(default = "default_true")]
    pub udp_enabled: bool,
    #[serde(default = "default_true")]
    pub block_ipv6_dns: bool,
    #[serde(default)]
    pub ipv6_mode: Ipv6Mode,
}

fn default_true() -> bool {
    true
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            kind: ProxyKind::Direct,
            host: String::new(),
            port: 0,
            username: None,
            password: None,
            udp_enabled: false,
            block_ipv6_dns: true,
            ipv6_mode: Ipv6Mode::Direct,
        }
    }
}

impl ProxyConfig {
    pub fn direct() -> Self {
        Self::default()
    }

    /// Returns a human-readable summary that never reveals the password.
    pub fn display_masked(&self) -> String {
        if self.kind == ProxyKind::Direct {
            return "direct://local".to_string();
        }
        let scheme = match self.kind {
            ProxyKind::Direct => "direct",
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Http => "http",
        };
        match (&self.username, &self.password) {
            (Some(u), Some(_)) if !u.is_empty() => {
                format!("{scheme}://{u}:***@{}:{}", self.host, self.port)
            }
            (Some(u), None) if !u.is_empty() => {
                format!("{scheme}://{u}@{}:{}", self.host, self.port)
            }
            _ => format!("{scheme}://{}:{}", self.host, self.port),
        }
    }

    pub fn effective_udp_enabled(&self) -> bool {
        match self.kind {
            ProxyKind::Direct => true,
            ProxyKind::Socks5 => self.udp_enabled,
            // HTTP CONNECT only tunnels TCP; UDP is dropped fail-closed.
            ProxyKind::Http => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub notes: String,
    pub user_data_dir: PathBuf,
    pub proxy: ProxyConfig,
    #[serde(default)]
    pub chrome_binary_override: Option<PathBuf>,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProfileRuntimeStats {
    pub profile_id: Uuid,
    pub profile_name: String,
    pub root_pid: u32,
    pub tracked_pids: Vec<u32>,
    pub active_tcp: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub blocked_udp: u64,
    pub dns_proxied: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp_ms: u64,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DaemonStatus {
    pub tun_running: bool,
    pub tun_name: Option<String>,
    pub tun_ip: Option<String>,
    pub physical_iface: Option<String>,
    pub physical_gateway: Option<String>,
    pub daemon_pid: u32,
    pub active_profiles: Vec<ProfileRuntimeStats>,
    pub recent_logs: Vec<LogEntry>,
}
