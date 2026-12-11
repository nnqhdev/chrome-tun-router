use shared::{ProfileRuntimeStats, ProxyConfig, ProxyKind};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteDecision {
    Direct,
    Proxy {
        profile_id: Uuid,
        proxy: ProxyConfig,
    },
}

#[derive(Debug)]
struct ProfileCounters {
    active_tcp: AtomicU64,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
    blocked_udp: AtomicU64,
    dns_proxied: AtomicU64,
}

impl Default for ProfileCounters {
    fn default() -> Self {
        Self {
            active_tcp: AtomicU64::new(0),
            bytes_tx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
            blocked_udp: AtomicU64::new(0),
            dns_proxied: AtomicU64::new(0),
        }
    }
}

#[derive(Debug)]
struct RegisteredProfile {
    name: String,
    root_pid: u32,
    tracked_pids: Vec<u32>,
    proxy: ProxyConfig,
    counters: Arc<ProfileCounters>,
}

#[derive(Debug, Default)]
struct PolicyState {
    profiles: HashMap<Uuid, RegisteredProfile>,
    pid_to_profile: HashMap<u32, Uuid>,
}

#[derive(Debug, Clone, Default)]
pub struct PolicyTable {
    inner: Arc<RwLock<PolicyState>>,
}

impl PolicyTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_profile(
        &self,
        profile_id: Uuid,
        profile_name: String,
        root_pid: u32,
        proxy: ProxyConfig,
    ) {
        let mut guard = self.inner.write().expect("policy lock poisoned");
        if let Some(old) = guard.profiles.remove(&profile_id) {
            for pid in old.tracked_pids {
                guard.pid_to_profile.remove(&pid);
            }
        }
        let tracked_pids = vec![root_pid];
        guard.pid_to_profile.insert(root_pid, profile_id);
        guard.profiles.insert(
            profile_id,
            RegisteredProfile {
                name: profile_name,
                root_pid,
                tracked_pids,
                proxy,
                counters: Arc::new(ProfileCounters::default()),
            },
        );
    }

    pub fn unregister_profile(&self, profile_id: Uuid) -> bool {
        let mut guard = self.inner.write().expect("policy lock poisoned");
        if let Some(old) = guard.profiles.remove(&profile_id) {
            for pid in old.tracked_pids {
                guard.pid_to_profile.remove(&pid);
            }
            true
        } else {
            false
        }
    }

    pub fn update_proxy(&self, profile_id: Uuid, proxy: ProxyConfig) -> bool {
        let mut guard = self.inner.write().expect("policy lock poisoned");
        if let Some(entry) = guard.profiles.get_mut(&profile_id) {
            entry.proxy = proxy;
            true
        } else {
            false
        }
    }

    pub fn update_tracked_pids(&self, profile_id: Uuid, pids: Vec<u32>) {
        let mut guard = self.inner.write().expect("policy lock poisoned");
        let old_pids = match guard.profiles.get(&profile_id) {
            Some(p) => p.tracked_pids.clone(),
            None => return,
        };
        for pid in old_pids {
            guard.pid_to_profile.remove(&pid);
        }
        for &pid in &pids {
            guard.pid_to_profile.insert(pid, profile_id);
        }
        if let Some(entry) = guard.profiles.get_mut(&profile_id) {
            entry.tracked_pids = pids;
        }
    }

    pub fn all_tracked_pids(&self) -> Vec<u32> {
        let guard = self.inner.read().expect("policy lock poisoned");
        guard.pid_to_profile.keys().copied().collect()
    }

    pub fn root_pids(&self) -> Vec<(Uuid, u32)> {
        let guard = self.inner.read().expect("policy lock poisoned");
        guard
            .profiles
            .iter()
            .map(|(&id, p)| (id, p.root_pid))
            .collect()
    }

    pub fn proxied_root_pids(&self) -> Vec<(Uuid, u32)> {
        let guard = self.inner.read().expect("policy lock poisoned");
        guard
            .profiles
            .iter()
            .filter(|(_, p)| p.proxy.kind != ProxyKind::Direct)
            .map(|(&id, p)| (id, p.root_pid))
            .collect()
    }

    pub fn profile_pids_if_proxied(&self, profile_id: Uuid) -> Option<(u32, Vec<u32>)> {
        let guard = self.inner.read().expect("policy lock poisoned");
        let entry = guard.profiles.get(&profile_id)?;
        if entry.proxy.kind == ProxyKind::Direct {
            return None;
        }
        Some((entry.root_pid, entry.tracked_pids.clone()))
    }

    pub fn resolve_pid(&self, pid: u32) -> RouteDecision {
        let guard = self.inner.read().expect("policy lock poisoned");
        let Some(&profile_id) = guard.pid_to_profile.get(&pid) else {
            return RouteDecision::Direct;
        };
        let Some(entry) = guard.profiles.get(&profile_id) else {
            return RouteDecision::Direct;
        };
        if entry.proxy.kind == ProxyKind::Direct {
            RouteDecision::Direct
        } else {
            RouteDecision::Proxy {
                profile_id,
                proxy: entry.proxy.clone(),
            }
        }
    }

    pub fn snapshot_stats(&self) -> Vec<ProfileRuntimeStats> {
        let guard = self.inner.read().expect("policy lock poisoned");
        let mut out: Vec<ProfileRuntimeStats> = guard
            .profiles
            .iter()
            .map(|(&profile_id, p)| ProfileRuntimeStats {
                profile_id,
                profile_name: p.name.clone(),
                root_pid: p.root_pid,
                tracked_pids: p.tracked_pids.clone(),
                active_tcp: p.counters.active_tcp.load(Ordering::Relaxed),
                bytes_tx: p.counters.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: p.counters.bytes_rx.load(Ordering::Relaxed),
                blocked_udp: p.counters.blocked_udp.load(Ordering::Relaxed),
                dns_proxied: p.counters.dns_proxied.load(Ordering::Relaxed),
            })
            .collect();
        out.sort_by(|a, b| a.profile_name.cmp(&b.profile_name));
        out
    }

    fn counters_for(&self, profile_id: Uuid) -> Option<Arc<ProfileCounters>> {
        let guard = self.inner.read().expect("policy lock poisoned");
        guard.profiles.get(&profile_id).map(|p| Arc::clone(&p.counters))
    }

    pub fn inc_tcp(&self, profile_id: Uuid) {
        if let Some(c) = self.counters_for(profile_id) {
            c.active_tcp.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn dec_tcp(&self, profile_id: Uuid) {
        if let Some(c) = self.counters_for(profile_id) {
            let _ = c.active_tcp.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
        }
    }

    pub fn add_tx(&self, profile_id: Uuid, bytes: u64) {
        if let Some(c) = self.counters_for(profile_id) {
            c.bytes_tx.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub fn add_rx(&self, profile_id: Uuid, bytes: u64) {
        if let Some(c) = self.counters_for(profile_id) {
            c.bytes_rx.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub fn inc_blocked_udp(&self, profile_id: Uuid) {
        if let Some(c) = self.counters_for(profile_id) {
            c.blocked_udp.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn inc_dns_proxied(&self, profile_id: Uuid) {
        if let Some(c) = self.counters_for(profile_id) {
            c.dns_proxied.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_process_tree_pids_and_counters() {
        let table = PolicyTable::new();
        let pid_a = Uuid::new_v4();
        table.register_profile(
            pid_a,
            "Work".to_string(),
            100,
            ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_string(),
                port: 8080,
                username: None,
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: shared::Ipv6Mode::Block,
            },
        );
        table.update_tracked_pids(pid_a, vec![100, 101, 102]);
        assert!(matches!(table.resolve_pid(102), RouteDecision::Proxy { .. }));
        assert_eq!(table.resolve_pid(999), RouteDecision::Direct);

        table.inc_blocked_udp(pid_a);
        table.add_tx(pid_a, 512);
        let stats = table.snapshot_stats();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].blocked_udp, 1);
        assert_eq!(stats[0].bytes_tx, 512);

        assert!(table.unregister_profile(pid_a));
        assert_eq!(table.resolve_pid(102), RouteDecision::Direct);
    }

    #[test]
    fn proxied_root_pids_excludes_direct_profiles() {
        let table = PolicyTable::new();
        let direct_id = Uuid::new_v4();
        let proxy_id = Uuid::new_v4();

        table.register_profile(
            direct_id,
            "Direct".to_string(),
            100,
            ProxyConfig::direct(),
        );
        table.register_profile(
            proxy_id,
            "Proxied".to_string(),
            200,
            ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_string(),
                port: 8080,
                username: None,
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: shared::Ipv6Mode::Block,
            },
        );
        table.update_tracked_pids(proxy_id, vec![200, 201]);

        let proxied = table.proxied_root_pids();
        assert_eq!(proxied, vec![(proxy_id, 200)]);
        assert!(table.profile_pids_if_proxied(direct_id).is_none());
        assert_eq!(
            table.profile_pids_if_proxied(proxy_id),
            Some((200, vec![200, 201]))
        );
    }
}
