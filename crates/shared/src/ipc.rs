use crate::models::{DaemonStatus, ProxyConfig};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub fn default_ipc_endpoint() -> String {
    #[cfg(unix)]
    {
        "/tmp/chrome-tun-router.sock".to_string()
    }
    #[cfg(windows)]
    {
        r"\\.\pipe\chrome-tun-router".to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    GetStatus,
    StartTun {
        tun_ip: Option<String>,
    },
    StopTun,
    RegisterProfile {
        profile_id: Uuid,
        profile_name: String,
        root_pid: u32,
        proxy: ProxyConfig,
    },
    UnregisterProfile {
        profile_id: Uuid,
    },
    UpdateProfileProxy {
        profile_id: Uuid,
        proxy: ProxyConfig,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong { version: String, daemon_pid: u32 },
    Status(DaemonStatus),
    Ok { message: String },
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProxyKind;

    #[test]
    fn roundtrips_ipc_messages() {
        let req = IpcRequest::RegisterProfile {
            profile_id: Uuid::new_v4(),
            profile_name: "Work".to_string(),
            root_pid: 4242,
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: 1080,
                username: Some("u".to_string()),
                password: Some("p".to_string()),
                udp_enabled: true,
                block_ipv6_dns: true,
                ipv6_mode: crate::models::Ipv6Mode::Block,
            },
        };
        let line = serde_json::to_string(&req).unwrap();
        let decoded: IpcRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(req, decoded);

        let resp = IpcResponse::Pong {
            version: "0.1.0".to_string(),
            daemon_pid: 99,
        };
        let resp_line = serde_json::to_string(&resp).unwrap();
        let decoded_resp: IpcResponse = serde_json::from_str(&resp_line).unwrap();
        assert_eq!(resp, decoded_resp);
    }
}
