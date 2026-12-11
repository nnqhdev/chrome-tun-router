use crate::platform::{
    collect_descendant_pids, detect_physical_network, is_pid_alive, make_pid_lookup,
    make_socket_binder, setup_platform_tun, terminate_process_tree, RouteGuard,
};
use router_core::{PolicyTable, RouterEngine};
use shared::{DaemonStatus, IpcRequest, IpcResponse, LogEntry, ProfileRuntimeStats};
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{oneshot, Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;
use tracing::info;

const DEFAULT_TUN_IP: Ipv4Addr = Ipv4Addr::new(10, 88, 0, 2);
const MAX_LOGS: usize = 200;

struct TunRuntime {
    tun_name: String,
    tun_ip: String,
    physical_iface: String,
    physical_gateway: Option<String>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
    _route_guard: RouteGuard,
}

pub struct DaemonService {
    policy: PolicyTable,
    logs: Arc<Mutex<VecDeque<LogEntry>>>,
    tun: AsyncMutex<Option<TunRuntime>>,
    shutdown_notify: Arc<Notify>,
}

impl DaemonService {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new() -> Self {
        Self::with_shutdown(Arc::new(Notify::new()))
    }

    pub fn with_shutdown(shutdown_notify: Arc<Notify>) -> Self {
        let svc = Self {
            policy: PolicyTable::new(),
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOGS))),
            tun: AsyncMutex::new(None),
            shutdown_notify,
        };
        svc.push_log("INFO", "router-daemon initialized".to_string());
        svc
    }

    pub fn push_log(&self, level: &str, message: impl Into<String>) {
        let msg = message.into();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut guard = self.logs.lock().expect("logs lock poisoned");
        if guard.len() >= MAX_LOGS {
            guard.pop_front();
        }
        guard.push_back(LogEntry {
            timestamp_ms: ts,
            level: level.to_string(),
            message: msg,
        });
    }

    pub async fn start_process_tree_refresher(self: Arc<Self>) {
        let mut ticker = tokio::time::interval(Duration::from_millis(250));
        loop {
            ticker.tick().await;
            let roots = self.policy.root_pids();
            for (profile_id, root_pid) in roots {
                if !is_pid_alive(root_pid) {
                    if self.policy.unregister_profile(profile_id) {
                        self.push_log(
                            "INFO",
                            format!("Profile {profile_id} root PID {root_pid} exited; unregistered"),
                        );
                    }
                    continue;
                }
                let pids = tokio::task::spawn_blocking(move || collect_descendant_pids(root_pid))
                    .await
                    .unwrap_or_else(|_| vec![root_pid]);
                self.policy.update_tracked_pids(profile_id, pids);
            }
        }
    }

    pub async fn start_tun(&self, requested_ip: Option<String>) -> Result<String, String> {
        let mut guard = self.tun.lock().await;
        if guard.is_some() {
            return Ok("TUN engine is already running".to_string());
        }

        let tun_ip: Ipv4Addr = match requested_ip {
            Some(s) if !s.trim().is_empty() => s
                .trim()
                .parse()
                .map_err(|e| format!("invalid TUN IP: {e}"))?,
            _ => DEFAULT_TUN_IP,
        };

        let net_info = detect_physical_network().map_err(|e| format!("{e:#}"))?;
        let (tun_dev, tun_name, route_guard) =
            setup_platform_tun(tun_ip, &net_info).map_err(|e| format!("{e:#}"))?;
        let pid_lookup: Arc<dyn router_core::PidLookup> = Arc::from(make_pid_lookup());
        let binder: Arc<dyn router_core::SocketBinder> = Arc::from(make_socket_binder(&net_info));
        let policy = self.policy.clone();
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let logs = Arc::clone(&self.logs);

        let task = tokio::spawn(async move {
            if let Err(e) =
                RouterEngine::run(tun_dev, tun_ip, pid_lookup, binder, policy, shutdown_rx).await
            {
                let mut l = logs.lock().expect("logs lock poisoned");
                l.push_back(LogEntry {
                    timestamp_ms: 0,
                    level: "ERROR".to_string(),
                    message: format!("RouterEngine exited with error: {e:#}"),
                });
            }
        });

        let summary = format!(
            "TUN {tun_name} ({tun_ip}) started; physical uplink {}",
            net_info.iface_name
        );
        self.push_log("INFO", summary.clone());
        info!("{summary}");

        *guard = Some(TunRuntime {
            tun_name,
            tun_ip: tun_ip.to_string(),
            physical_iface: net_info.iface_name,
            physical_gateway: net_info.gateway_ip.map(|g| g.to_string()),
            shutdown_tx: Some(shutdown_tx),
            task,
            _route_guard: route_guard,
        });

        Ok(summary)
    }

    async fn kill_proxied_profiles(&self) -> usize {
        let proxied = self.policy.proxied_root_pids();
        if proxied.is_empty() {
            return 0;
        }
        let count = proxied.len();
        for &(profile_id, root_pid) in &proxied {
            let _ = tokio::task::spawn_blocking(move || terminate_process_tree(root_pid)).await;
            self.policy.unregister_profile(profile_id);
        }
        for _ in 0..10 {
            let still_alive = proxied.iter().any(|&(_, pid)| is_pid_alive(pid));
            if !still_alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let msg = format!(
            "Kill-switch: terminated {count} proxied Chrome profile(s) before stopping TUN"
        );
        self.push_log("WARN", msg.clone());
        info!("{msg}");
        count
    }

    pub async fn stop_tun(&self) -> String {
        let mut guard = self.tun.lock().await;
        self.kill_proxied_profiles().await;
        if let Some(mut rt) = guard.take() {
            if let Some(tx) = rt.shutdown_tx.take() {
                let _ = tx.send(());
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), &mut rt.task).await;
            rt.task.abort();
            drop(rt);
            self.push_log("INFO", "TUN engine stopped and routes cleaned up".to_string());
            "TUN stopped".to_string()
        } else {
            "TUN is not running".to_string()
        }
    }

    pub async fn handle_request(&self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Ping => IpcResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                daemon_pid: std::process::id(),
            },
            IpcRequest::GetStatus => {
                let guard = self.tun.lock().await;
                let active_profiles: Vec<ProfileRuntimeStats> = self.policy.snapshot_stats();
                let recent_logs = self
                    .logs
                    .lock()
                    .expect("logs lock poisoned")
                    .iter()
                    .cloned()
                    .collect();
                let status = match &*guard {
                    Some(rt) => DaemonStatus {
                        tun_running: true,
                        tun_name: Some(rt.tun_name.clone()),
                        tun_ip: Some(rt.tun_ip.clone()),
                        physical_iface: Some(rt.physical_iface.clone()),
                        physical_gateway: rt.physical_gateway.clone(),
                        daemon_pid: std::process::id(),
                        active_profiles,
                        recent_logs,
                    },
                    None => DaemonStatus {
                        tun_running: false,
                        tun_name: None,
                        tun_ip: None,
                        physical_iface: None,
                        physical_gateway: None,
                        daemon_pid: std::process::id(),
                        active_profiles,
                        recent_logs,
                    },
                };
                IpcResponse::Status(status)
            }
            IpcRequest::StartTun { tun_ip } => match self.start_tun(tun_ip).await {
                Ok(message) => IpcResponse::Ok { message },
                Err(message) => {
                    self.push_log("ERROR", message.clone());
                    IpcResponse::Error { message }
                }
            },
            IpcRequest::StopTun => {
                let message = self.stop_tun().await;
                IpcResponse::Ok { message }
            }
            IpcRequest::RegisterProfile {
                profile_id,
                profile_name,
                root_pid,
                proxy,
            } => {
                if proxy.kind != shared::ProxyKind::Direct && self.tun.lock().await.is_none() {
                    return IpcResponse::Error {
                        message: "TUN is not running; refusing to register proxied profile"
                            .to_string(),
                    };
                }
                self.policy
                    .register_profile(profile_id, profile_name.clone(), root_pid, proxy.clone());
                let pids = tokio::task::spawn_blocking(move || collect_descendant_pids(root_pid))
                    .await
                    .unwrap_or_else(|_| vec![root_pid]);
                let count = pids.len();
                self.policy.update_tracked_pids(profile_id, pids);
                let msg = format!(
                    "Registered '{profile_name}' (root PID {root_pid}, {count} tracked PIDs) -> {}",
                    proxy.display_masked()
                );
                self.push_log("INFO", msg.clone());
                IpcResponse::Ok { message: msg }
            }
            IpcRequest::UnregisterProfile { profile_id } => {
                if let Some((root_pid, tracked)) = self.policy.profile_pids_if_proxied(profile_id) {
                    let _ = tokio::task::spawn_blocking(move || {
                        if is_pid_alive(root_pid) {
                            terminate_process_tree(root_pid);
                        }
                        for pid in tracked {
                            if pid > 1 && is_pid_alive(pid) {
                                terminate_process_tree(pid);
                            }
                        }
                    })
                    .await;
                }
                let removed = self.policy.unregister_profile(profile_id);
                let msg = format!("Unregistered profile {profile_id} (existed={removed})");
                self.push_log("INFO", msg.clone());
                IpcResponse::Ok { message: msg }
            }
            IpcRequest::UpdateProfileProxy { profile_id, proxy } => {
                if self.policy.update_proxy(profile_id, proxy.clone()) {
                    let msg = format!(
                        "Updated proxy for {profile_id} -> {}",
                        proxy.display_masked()
                    );
                    self.push_log("INFO", msg.clone());
                    IpcResponse::Ok { message: msg }
                } else {
                    IpcResponse::Error {
                        message: format!("profile {profile_id} is not currently registered"),
                    }
                }
            }
            IpcRequest::Shutdown => {
                let _ = self.stop_tun().await;
                self.push_log("INFO", "Shutdown requested over IPC".to_string());
                self.shutdown_notify.notify_waiters();
                IpcResponse::Ok {
                    message: "Shutting down router-daemon".to_string(),
                }
            }
        }
    }
}
