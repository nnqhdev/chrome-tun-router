use crate::dns::{
    parse_first_qtype, resolve_dns_over_tcp_proxy, synthesize_empty_noerror, DnsCache, QTYPE_AAAA,
};
use crate::netstack::{SmoltcpBridge, TcpTuple};
use crate::packet::{
    build_icmpv6_prohibited, build_ipv4_udp_packet, build_ipv6_udp_packet, parse_ipv4, parse_ipv6,
    parse_tcp, parse_udp, PROTO_TCP, PROTO_UDP,
};
use crate::policy::{PolicyTable, RouteDecision};
use crate::proxy::socks5::{
    decode_socks5_udp_datagram, encode_socks5_udp_datagram, Socks5Client, Socks5UdpSession,
};
use crate::proxy::{bind_udp_bound, bind_udp_bound_v6, SocketBinder};
use anyhow::Result;
use shared::Ipv6Mode;
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};
use uuid::Uuid;

pub trait TunIo: Send {
    fn recv_packet<'a>(
        &'a mut self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<Vec<u8>>> + Send + 'a>>;
    fn send_packet<'a>(
        &'a mut self,
        pkt: &'a [u8],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<()>> + Send + 'a>>;
}

pub trait PidLookup: Send + Sync {
    fn lookup_socket_pid(
        &self,
        is_udp: bool,
        src_ip: IpAddr,
        src_port: u16,
        tracked_pids: &[u32],
    ) -> Option<u32>;

    fn collect_descendants(&self, root_pid: u32) -> Vec<u32> {
        vec![root_pid]
    }
}

enum UdpSenderEntry {
    Direct {
        sock: Arc<UdpSocket>,
        reader_task: tokio::task::JoinHandle<()>,
        last_used: Instant,
    },
    Pending {
        profile_id: Uuid,
        queued: Vec<(Ipv4Addr, u16, Vec<u8>)>,
        last_used: Instant,
    },
    Socks5 {
        profile_id: Uuid,
        session: Arc<Socks5UdpSession>,
        reader_task: tokio::task::JoinHandle<()>,
        last_used: Instant,
    },
    Blocked {
        profile_id: Uuid,
        last_used: Instant,
    },
}

impl Drop for UdpSenderEntry {
    fn drop(&mut self) {
        match self {
            UdpSenderEntry::Direct { reader_task, .. }
            | UdpSenderEntry::Socks5 { reader_task, .. } => {
                reader_task.abort();
            }
            UdpSenderEntry::Pending { .. } | UdpSenderEntry::Blocked { .. } => {}
        }
    }
}

struct DirectUdpV6Entry {
    sock: Arc<UdpSocket>,
    reader_task: tokio::task::JoinHandle<()>,
    last_used: Instant,
}

impl Drop for DirectUdpV6Entry {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

const MAX_QUEUED_UDP_PER_FLOW: usize = 8;

async fn probe_ipv6_uplink(binder: &dyn SocketBinder) -> bool {
    const TARGETS: [Ipv6Addr; 2] = [
        Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111), // Cloudflare
        Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888), // Google
    ];
    for ip in TARGETS {
        if let Ok(Ok(_)) = tokio::time::timeout(
            Duration::from_secs(3),
            crate::proxy::dial_tcp(&RouteDecision::Direct, IpAddr::V6(ip), 443, binder),
        )
        .await
        {
            return true;
        }
    }
    false
}

fn resolve_decision_with_refresh(
    is_udp: bool,
    src_ip: IpAddr,
    src_port: u16,
    pid_lookup: &dyn PidLookup,
    policy: &PolicyTable,
    last_pid_refresh: &mut Instant,
) -> RouteDecision {
    let tracked = policy.all_tracked_pids();
    if tracked.is_empty() {
        return RouteDecision::Direct;
    }
    if let Some(pid) = pid_lookup.lookup_socket_pid(is_udp, src_ip, src_port, &tracked) {
        return policy.resolve_pid(pid);
    }

    // Close the startup race where Chrome's Network Service opens a socket
    // before the periodic 250ms process-tree tick picks up the new child PID.
    if last_pid_refresh.elapsed() >= Duration::from_millis(20) {
        *last_pid_refresh = Instant::now();
        for (profile_id, root_pid) in policy.root_pids() {
            let pids = pid_lookup.collect_descendants(root_pid);
            policy.update_tracked_pids(profile_id, pids);
        }
        let refreshed = policy.all_tracked_pids();
        if let Some(pid) = pid_lookup.lookup_socket_pid(is_udp, src_ip, src_port, &refreshed) {
            return policy.resolve_pid(pid);
        }
    }

    RouteDecision::Direct
}

pub struct RouterEngine;

impl RouterEngine {
    pub async fn run<T: TunIo>(
        mut tun: T,
        tun_ip: Ipv4Addr,
        pid_lookup: Arc<dyn PidLookup>,
        binder: Arc<dyn SocketBinder>,
        policy: PolicyTable,
        mut shutdown_rx: oneshot::Receiver<()>,
    ) -> Result<()> {
        let mut bridge = SmoltcpBridge::new(tun_ip);
        let (udp_reply_tx, mut udp_reply_rx) = mpsc::channel::<Vec<u8>>(256);
        let (udp_assoc_tx, mut udp_assoc_rx) =
            mpsc::channel::<((Ipv4Addr, u16), Uuid, std::result::Result<Arc<Socks5UdpSession>, ()>)>(
                64,
            );
        let mut udp_nat: HashMap<(Ipv4Addr, u16), UdpSenderEntry> = HashMap::new();
        let mut udp_nat_v6: HashMap<(Ipv6Addr, u16), DirectUdpV6Entry> = HashMap::new();
        let mut last_pid_refresh = Instant::now() - Duration::from_secs(1);
        let dns_cache = Arc::new(DnsCache::new());
        let ipv6_uplink_ok = Arc::new(AtomicBool::new(false));
        let probe_task = {
            let flag = Arc::clone(&ipv6_uplink_ok);
            let b = Arc::clone(&binder);
            tokio::spawn(async move {
                let mut last: Option<bool> = None;
                loop {
                    let ok = probe_ipv6_uplink(b.as_ref()).await;
                    flag.store(ok, Ordering::Relaxed);
                    if last != Some(ok) {
                        info!(
                            "IPv6 uplink {}",
                            if ok {
                                "reachable: direct IPv6 enabled"
                            } else {
                                "unreachable: rejecting direct IPv6 so apps fall back to IPv4"
                            }
                        );
                        last = Some(ok);
                    }
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            })
        };

        let mut poll_interval = tokio::time::interval(Duration::from_millis(5));
        let mut gc_interval = tokio::time::interval(Duration::from_secs(15));

        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    debug!("router engine shutting down");
                    break;
                }
                pkt_res = tun.recv_packet() => {
                    let pkt = match pkt_res {
                        Ok(p) => p,
                        Err(e) => {
                            debug!("TUN recv error: {e}");
                            break;
                        }
                    };
                    if !pkt.is_empty() && (pkt[0] >> 4) == 6 {
                        let Some(ip6) = parse_ipv6(&pkt) else {
                            continue;
                        };
                        if ip6.dst_ip.is_multicast() || ip6.dst_ip.is_unspecified() {
                            continue;
                        }
                        match ip6.next_header {
                            PROTO_TCP => {
                                let Some(tcp) = parse_tcp(ip6.payload) else {
                                    continue;
                                };
                                let tuple: TcpTuple = (
                                    IpAddr::V6(ip6.src_ip),
                                    tcp.src_port,
                                    IpAddr::V6(ip6.dst_ip),
                                    tcp.dst_port,
                                );
                                if !bridge.has_tuple(&tuple) && tcp.is_syn_only() {
                                    let decision = resolve_decision_with_refresh(
                                        false,
                                        IpAddr::V6(ip6.src_ip),
                                        tcp.src_port,
                                        pid_lookup.as_ref(),
                                        &policy,
                                        &mut last_pid_refresh,
                                    );
                                    let session_decision = match decision {
                                        RouteDecision::Direct => Some(RouteDecision::Direct),
                                        RouteDecision::Proxy { profile_id, proxy } => {
                                            match proxy.ipv6_mode {
                                                Ipv6Mode::Block => {
                                                    if let Some(resp) = build_icmpv6_prohibited(&pkt) {
                                                        let _ = tun.send_packet(&resp).await;
                                                    }
                                                    None
                                                }
                                                Ipv6Mode::Direct => Some(RouteDecision::Direct),
                                                Ipv6Mode::Proxy => {
                                                    Some(RouteDecision::Proxy { profile_id, proxy })
                                                }
                                            }
                                        }
                                    };
                                    if let Some(d) = session_decision {
                                        if matches!(d, RouteDecision::Direct)
                                            && !ipv6_uplink_ok.load(Ordering::Relaxed)
                                        {
                                            if let Some(resp) = build_icmpv6_prohibited(&pkt) {
                                                let _ = tun.send_packet(&resp).await;
                                            }
                                            continue;
                                        }
                                        bridge.register_syn_session(
                                            tuple,
                                            d,
                                            Arc::clone(&binder),
                                            policy.clone(),
                                        );
                                    } else {
                                        continue;
                                    }
                                }
                                if bridge.has_tuple(&tuple) {
                                    bridge.inject_rx(pkt);
                                    for out in bridge.poll_and_drain() {
                                        let _ = tun.send_packet(&out).await;
                                    }
                                }
                            }
                            PROTO_UDP => {
                                let Some(udp) = parse_udp(ip6.payload) else {
                                    continue;
                                };
                                let src_ip = ip6.src_ip;
                                let dst_ip = ip6.dst_ip;
                                let src_port = udp.src_port;
                                let dst_port = udp.dst_port;
                                let payload = udp.payload.to_vec();

                                let decision = resolve_decision_with_refresh(
                                    true,
                                    IpAddr::V6(src_ip),
                                    src_port,
                                    pid_lookup.as_ref(),
                                    &policy,
                                    &mut last_pid_refresh,
                                );

                                // Intercept IPv6 DNS queries from proxied profiles before IPv6 block/proxy rules
                                // so DNS resolution stays inside the proxy tunnel and AAAA leaks are guarded.
                                if dst_port == 53 {
                                    if let RouteDecision::Proxy { profile_id, proxy } = &decision {
                                        policy.inc_dns_proxied(*profile_id);
                                        if proxy.ipv6_mode == Ipv6Mode::Block
                                            && parse_first_qtype(&payload) == Some(QTYPE_AAAA)
                                        {
                                            if let Some(synth) = synthesize_empty_noerror(&payload) {
                                                let pkt_out = build_ipv6_udp_packet(
                                                    dst_ip, src_ip, 53, src_port, &synth,
                                                );
                                                let _ = tun.send_packet(&pkt_out).await;
                                            }
                                            continue;
                                        }

                                        if let Some(cached) = dns_cache.get(*profile_id, &payload) {
                                            let pkt_out = build_ipv6_udp_packet(
                                                dst_ip, src_ip, 53, src_port, &cached,
                                            );
                                            let _ = tun.send_packet(&pkt_out).await;
                                            continue;
                                        }

                                        let reply_tx = udp_reply_tx.clone();
                                        let binder_c = Arc::clone(&binder);
                                        let decision_c = decision.clone();
                                        let dns_cache_c = Arc::clone(&dns_cache);
                                        let pid = *profile_id;
                                        tokio::spawn(async move {
                                            match resolve_dns_over_tcp_proxy(
                                                &payload,
                                                Ipv4Addr::new(1, 1, 1, 1),
                                                &decision_c,
                                                binder_c.as_ref(),
                                            )
                                            .await
                                            {
                                                Ok(dns_resp) => {
                                                    dns_cache_c.insert(pid, &payload, &dns_resp);
                                                    let pkt_out = build_ipv6_udp_packet(
                                                        dst_ip, src_ip, 53, src_port, &dns_resp,
                                                    );
                                                    let _ = reply_tx.send(pkt_out).await;
                                                }
                                                Err(e) => {
                                                    warn!("proxied DNS query failed: {e:#}");
                                                }
                                            }
                                        });
                                        continue;
                                    }
                                }

                                match &decision {
                                    RouteDecision::Proxy { profile_id, proxy }
                                        if proxy.ipv6_mode == Ipv6Mode::Block =>
                                    {
                                        policy.inc_blocked_udp(*profile_id);
                                        if let Some(resp) = build_icmpv6_prohibited(&pkt) {
                                            let _ = tun.send_packet(&resp).await;
                                        }
                                        continue;
                                    }
                                    RouteDecision::Proxy { profile_id, proxy }
                                        if proxy.ipv6_mode == Ipv6Mode::Proxy =>
                                    {
                                        // Fail-closed: HTTP/TCP proxies cannot tunnel IPv6 UDP.
                                        policy.inc_blocked_udp(*profile_id);
                                        continue;
                                    }
                                    _ => {}
                                }

                                if !ipv6_uplink_ok.load(Ordering::Relaxed) {
                                    if let Some(resp) = build_icmpv6_prohibited(&pkt) {
                                        let _ = tun.send_packet(&resp).await;
                                    }
                                    continue;
                                }

                                let nat_key = (src_ip, src_port);
                                if !udp_nat_v6.contains_key(&nat_key) {
                                    if let Ok(sock) = bind_udp_bound_v6(binder.as_ref()) {
                                        let sock = Arc::new(sock);
                                        let sock_rx = Arc::clone(&sock);
                                        let reply_tx = udp_reply_tx.clone();
                                        let reader_task = tokio::spawn(async move {
                                            let mut buf = vec![0u8; 4096];
                                            while let Ok((n, peer)) =
                                                sock_rx.recv_from(&mut buf).await
                                            {
                                                if let SocketAddr::V6(peer_v6) = peer {
                                                    if n > 1432 {
                                                        continue;
                                                    }
                                                    let pkt_out = build_ipv6_udp_packet(
                                                        *peer_v6.ip(),
                                                        src_ip,
                                                        peer_v6.port(),
                                                        src_port,
                                                        &buf[..n],
                                                    );
                                                    if reply_tx.send(pkt_out).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                        });
                                        udp_nat_v6.insert(
                                            nat_key,
                                            DirectUdpV6Entry {
                                                sock,
                                                reader_task,
                                                last_used: Instant::now(),
                                            },
                                        );
                                    }
                                }
                                if let Some(entry) = udp_nat_v6.get_mut(&nat_key) {
                                    entry.last_used = Instant::now();
                                    let dst = SocketAddr::new(IpAddr::V6(dst_ip), dst_port);
                                    let _ = entry.sock.send_to(&payload, dst).await;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    let Some(ip_view) = parse_ipv4(&pkt) else {
                        continue;
                    };
                    if ip_view.dst_ip.is_multicast()
                        || ip_view.dst_ip.is_broadcast()
                        || ip_view.dst_ip.is_unspecified()
                    {
                        continue;
                    }

                    match ip_view.protocol {
                        PROTO_TCP => {
                            let Some(tcp) = parse_tcp(ip_view.payload) else {
                                continue;
                            };
                            let tuple: TcpTuple = (
                                IpAddr::V4(ip_view.src_ip),
                                tcp.src_port,
                                IpAddr::V4(ip_view.dst_ip),
                                tcp.dst_port,
                            );

                            if !bridge.has_tuple(&tuple) && tcp.is_syn_only() {
                                let decision = resolve_decision_with_refresh(
                                    false,
                                    IpAddr::V4(ip_view.src_ip),
                                    tcp.src_port,
                                    pid_lookup.as_ref(),
                                    &policy,
                                    &mut last_pid_refresh,
                                );
                                bridge.register_syn_session(
                                    tuple,
                                    decision,
                                    Arc::clone(&binder),
                                    policy.clone(),
                                );
                            }
                            bridge.inject_rx(pkt);
                            for out in bridge.poll_and_drain() {
                                let _ = tun.send_packet(&out).await;
                            }
                        }
                        PROTO_UDP => {
                            let Some(udp) = parse_udp(ip_view.payload) else {
                                continue;
                            };
                            let src_ip = ip_view.src_ip;
                            let dst_ip = ip_view.dst_ip;
                            let src_port = udp.src_port;
                            let dst_port = udp.dst_port;
                            let payload = udp.payload.to_vec();

                            let decision = resolve_decision_with_refresh(
                                true,
                                IpAddr::V4(src_ip),
                                src_port,
                                pid_lookup.as_ref(),
                                &policy,
                                &mut last_pid_refresh,
                            );

                            // Handle DNS queries from proxied profiles via DNS-over-TCP inside the proxy.
                            if dst_port == 53 {
                                if let RouteDecision::Proxy { profile_id, proxy } = &decision {
                                    policy.inc_dns_proxied(*profile_id);
                                    if proxy.ipv6_mode == Ipv6Mode::Block
                                        && parse_first_qtype(&payload) == Some(QTYPE_AAAA)
                                    {
                                        if let Some(synth) = synthesize_empty_noerror(&payload) {
                                            let pkt_out = build_ipv4_udp_packet(
                                                dst_ip, src_ip, 53, src_port, &synth,
                                            );
                                            let _ = tun.send_packet(&pkt_out).await;
                                        }
                                        continue;
                                    }

                                    if let Some(cached) = dns_cache.get(*profile_id, &payload) {
                                        let pkt_out = build_ipv4_udp_packet(
                                            dst_ip, src_ip, 53, src_port, &cached,
                                        );
                                        let _ = tun.send_packet(&pkt_out).await;
                                        continue;
                                    }

                                    let reply_tx = udp_reply_tx.clone();
                                    let binder_c = Arc::clone(&binder);
                                    let decision_c = decision.clone();
                                    let dns_cache_c = Arc::clone(&dns_cache);
                                    let pid = *profile_id;
                                    tokio::spawn(async move {
                                        match resolve_dns_over_tcp_proxy(
                                            &payload,
                                            dst_ip,
                                            &decision_c,
                                            binder_c.as_ref(),
                                        )
                                        .await
                                        {
                                            Ok(dns_resp) => {
                                                dns_cache_c.insert(pid, &payload, &dns_resp);
                                                let pkt_out = build_ipv4_udp_packet(
                                                    dst_ip, src_ip, 53, src_port, &dns_resp,
                                                );
                                                let _ = reply_tx.send(pkt_out).await;
                                            }
                                            Err(e) => {
                                                warn!("proxied DNS query failed: {e:#}");
                                            }
                                        }
                                    });
                                    continue;
                                }
                            }

                            let nat_key = (src_ip, src_port);
                            if !udp_nat.contains_key(&nat_key) {
                                match &decision {
                                    RouteDecision::Direct => {
                                        if let Ok(sock) = bind_udp_bound(binder.as_ref()) {
                                            let sock = Arc::new(sock);
                                            let sock_rx = Arc::clone(&sock);
                                            let reply_tx = udp_reply_tx.clone();
                                            let reader_task = tokio::spawn(async move {
                                                let mut buf = vec![0u8; 4096];
                                                while let Ok((n, peer)) =
                                                    sock_rx.recv_from(&mut buf).await
                                                {
                                                    if let SocketAddr::V4(peer_v4) = peer {
                                                        if n > 1452 {
                                                            continue;
                                                        }
                                                        let pkt_out = build_ipv4_udp_packet(
                                                            *peer_v4.ip(),
                                                            src_ip,
                                                            peer_v4.port(),
                                                            src_port,
                                                            &buf[..n],
                                                        );
                                                        if reply_tx.send(pkt_out).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                }
                                            });
                                            udp_nat.insert(
                                                nat_key,
                                                UdpSenderEntry::Direct {
                                                    sock,
                                                    reader_task,
                                                    last_used: Instant::now(),
                                                },
                                            );
                                        }
                                    }
                                    RouteDecision::Proxy { profile_id, proxy } => {
                                        if proxy.effective_udp_enabled() {
                                            udp_nat.insert(
                                                nat_key,
                                                UdpSenderEntry::Pending {
                                                    profile_id: *profile_id,
                                                    queued: Vec::new(),
                                                    last_used: Instant::now(),
                                                },
                                            );
                                            let proxy_c = proxy.clone();
                                            let binder_c = Arc::clone(&binder);
                                            let assoc_tx = udp_assoc_tx.clone();
                                            let pid = *profile_id;
                                            tokio::spawn(async move {
                                                let res = tokio::time::timeout(
                                                    Duration::from_secs(3),
                                                    Socks5Client::udp_associate(
                                                        &proxy_c,
                                                        binder_c.as_ref(),
                                                    ),
                                                )
                                                .await;
                                                let out = match res {
                                                    Ok(Ok(sess)) => Ok(Arc::new(sess)),
                                                    _ => Err(()),
                                                };
                                                let _ = assoc_tx.send((nat_key, pid, out)).await;
                                            });
                                        } else {
                                            udp_nat.insert(
                                                nat_key,
                                                UdpSenderEntry::Blocked {
                                                    profile_id: *profile_id,
                                                    last_used: Instant::now(),
                                                },
                                            );
                                        }
                                    }
                                }
                            }

                            if let Some(entry) = udp_nat.get_mut(&nat_key) {
                                match entry {
                                    UdpSenderEntry::Direct { sock, last_used, .. } => {
                                        *last_used = Instant::now();
                                        let dst = SocketAddr::new(IpAddr::V4(dst_ip), dst_port);
                                        let _ = sock.send_to(&payload, dst).await;
                                    }
                                    UdpSenderEntry::Pending {
                                        profile_id,
                                        queued,
                                        last_used,
                                    } => {
                                        *last_used = Instant::now();
                                        if queued.len() < MAX_QUEUED_UDP_PER_FLOW {
                                            queued.push((dst_ip, dst_port, payload));
                                        } else {
                                            policy.inc_blocked_udp(*profile_id);
                                        }
                                    }
                                    UdpSenderEntry::Socks5 {
                                        profile_id,
                                        session,
                                        last_used,
                                        ..
                                    } => {
                                        *last_used = Instant::now();
                                        policy.add_tx(*profile_id, payload.len() as u64);
                                        let dg = encode_socks5_udp_datagram(dst_ip, dst_port, &payload);
                                        let _ = session.udp_socket.send_to(&dg, session.relay_addr).await;
                                    }
                                    UdpSenderEntry::Blocked {
                                        profile_id,
                                        last_used,
                                    } => {
                                        *last_used = Instant::now();
                                        policy.inc_blocked_udp(*profile_id);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Some((nat_key, profile_id, assoc_res)) = udp_assoc_rx.recv() => {
                    let queued = match udp_nat.get_mut(&nat_key) {
                        Some(UdpSenderEntry::Pending { queued, .. }) => std::mem::take(queued),
                        _ => Vec::new(),
                    };
                    match assoc_res {
                        Ok(session) => {
                            let sess_rx = Arc::clone(&session);
                            let reply_tx = udp_reply_tx.clone();
                            let pol = policy.clone();
                            let src_ip = nat_key.0;
                            let src_port = nat_key.1;
                            let reader_task = tokio::spawn(async move {
                                let mut buf = vec![0u8; 4096];
                                while let Ok((n, _)) = sess_rx.udp_socket.recv_from(&mut buf).await {
                                    if let Some((r_ip, r_port, body)) =
                                        decode_socks5_udp_datagram(&buf[..n])
                                    {
                                        if body.len() > 1452 {
                                            continue;
                                        }
                                        pol.add_rx(profile_id, body.len() as u64);
                                        let pkt_out = build_ipv4_udp_packet(
                                            r_ip, src_ip, r_port, src_port, body,
                                        );
                                        if reply_tx.send(pkt_out).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            });
                            for (q_dst_ip, q_dst_port, q_payload) in queued {
                                policy.add_tx(profile_id, q_payload.len() as u64);
                                let dg = encode_socks5_udp_datagram(q_dst_ip, q_dst_port, &q_payload);
                                let _ = session.udp_socket.send_to(&dg, session.relay_addr).await;
                            }
                            udp_nat.insert(
                                nat_key,
                                UdpSenderEntry::Socks5 {
                                    profile_id,
                                    session,
                                    reader_task,
                                    last_used: Instant::now(),
                                },
                            );
                        }
                        Err(()) => {
                            for _ in queued {
                                policy.inc_blocked_udp(profile_id);
                            }
                            udp_nat.insert(
                                nat_key,
                                UdpSenderEntry::Blocked {
                                    profile_id,
                                    last_used: Instant::now(),
                                },
                            );
                        }
                    }
                }
                Some(reply_pkt) = udp_reply_rx.recv() => {
                    let _ = tun.send_packet(&reply_pkt).await;
                }
                _ = poll_interval.tick() => {
                    for out in bridge.poll_and_drain() {
                        let _ = tun.send_packet(&out).await;
                    }
                }
                _ = gc_interval.tick() => {
                    let now = Instant::now();
                    udp_nat.retain(|_, v| {
                        let last = match v {
                            UdpSenderEntry::Direct { last_used, .. } => *last_used,
                            UdpSenderEntry::Pending { last_used, .. } => *last_used,
                            UdpSenderEntry::Socks5 { last_used, .. } => *last_used,
                            UdpSenderEntry::Blocked { last_used, .. } => *last_used,
                        };
                        now.duration_since(last) < Duration::from_secs(60)
                    });
                    udp_nat_v6.retain(|_, v| now.duration_since(v.last_used) < Duration::from_secs(60));
                }
            }
        }
        probe_task.abort();
        udp_nat.clear();
        udp_nat_v6.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::NoopBinder;
    use shared::{ProxyConfig, ProxyKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct MemoryTun {
        in_rx: mpsc::Receiver<Vec<u8>>,
        out_tx: mpsc::Sender<Vec<u8>>,
    }

    impl TunIo for MemoryTun {
        fn recv_packet<'a>(
            &'a mut self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<Vec<u8>>> + Send + 'a>>
        {
            Box::pin(async move {
                self.in_rx
                    .recv()
                    .await
                    .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
            })
        }

        fn send_packet<'a>(
            &'a mut self,
            pkt: &'a [u8],
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<()>> + Send + 'a>>
        {
            Box::pin(async move {
                let _ = self.out_tx.send(pkt.to_vec()).await;
                Ok(())
            })
        }
    }

    struct MockPidLookup {
        root_pid: u32,
        child_pid: u32,
        udp_port: u16,
    }

    impl PidLookup for MockPidLookup {
        fn lookup_socket_pid(
            &self,
            is_udp: bool,
            _src_ip: IpAddr,
            src_port: u16,
            tracked_pids: &[u32],
        ) -> Option<u32> {
            if is_udp && src_port == self.udp_port && tracked_pids.contains(&self.child_pid) {
                Some(self.child_pid)
            } else {
                None
            }
        }

        fn collect_descendants(&self, root_pid: u32) -> Vec<u32> {
            if root_pid == self.root_pid {
                vec![self.root_pid, self.child_pid]
            } else {
                vec![root_pid]
            }
        }
    }

    #[tokio::test]
    async fn rejected_socks5_udp_associate_fails_closed_with_on_demand_pid_refresh() {
        // Loopback SOCKS5 server that rejects UDP ASSOCIATE (reply 0x07).
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = proxy_listener.accept().await {
                tokio::spawn(async move {
                    let mut g = [0u8; 3];
                    if s.read_exact(&mut g).await.is_err() {
                        return;
                    }
                    let _ = s.write_all(&[0x05, 0x00]).await;
                    let mut req = [0u8; 10];
                    if s.read_exact(&mut req).await.is_ok() {
                        let _ = s
                            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                            .await;
                    }
                });
            }
        });

        let policy = PolicyTable::new();
        let profile_id = Uuid::new_v4();
        // Register ONLY root_pid=100; child_pid=200 must be discovered on demand!
        policy.register_profile(
            profile_id,
            "Test".to_string(),
            100,
            ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: proxy_port,
                username: None,
                password: None,
                udp_enabled: true,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            },
        );

        let (in_tx, in_rx) = mpsc::channel(16);
        let (out_tx, _out_rx) = mpsc::channel(16);
        let tun = MemoryTun { in_rx, out_tx };
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let pid_lookup = Arc::new(MockPidLookup {
            root_pid: 100,
            child_pid: 200,
            udp_port: 44444,
        });

        let pol_c = policy.clone();
        let handle = tokio::spawn(async move {
            let _ = RouterEngine::run(
                tun,
                Ipv4Addr::new(10, 88, 0, 2),
                pid_lookup,
                Arc::new(NoopBinder),
                pol_c,
                shutdown_rx,
            )
            .await;
        });

        // Send two non-DNS UDP packets from child_pid's port 44444.
        let pkt = build_ipv4_udp_packet(
            Ipv4Addr::new(10, 88, 0, 2),
            Ipv4Addr::new(8, 8, 8, 8),
            44444,
            443,
            b"quic-probe",
        );
        in_tx.send(pkt.clone()).await.unwrap();
        in_tx.send(pkt).await.unwrap();

        tokio::time::sleep(Duration::from_millis(120)).await;
        let stats = policy.snapshot_stats();
        assert_eq!(stats[0].blocked_udp, 2);

        let _ = shutdown_tx.send(());
        let _ = handle.await;
    }

    #[tokio::test]
    async fn ipv6_dns_aaaa_query_is_synthesized_when_blocked() {
        let policy = PolicyTable::new();
        let profile_id = Uuid::new_v4();
        policy.register_profile(
            profile_id,
            "V6DnsTest".to_string(),
            100,
            ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_string(),
                port: 8080,
                username: None,
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            },
        );

        let (in_tx, in_rx) = mpsc::channel(16);
        let (out_tx, mut out_rx) = mpsc::channel(16);
        let tun = MemoryTun { in_rx, out_tx };
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let pid_lookup = Arc::new(MockPidLookup {
            root_pid: 100,
            child_pid: 200,
            udp_port: 55555,
        });

        let pol_c = policy.clone();
        let handle = tokio::spawn(async move {
            let _ = RouterEngine::run(
                tun,
                Ipv4Addr::new(10, 88, 0, 2),
                pid_lookup,
                Arc::new(NoopBinder),
                pol_c,
                shutdown_rx,
            )
            .await;
        });

        // Build DNS AAAA query payload (QTYPE = 28)
        let mut dns_q = vec![
            0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        dns_q.extend_from_slice(&[7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0]);
        dns_q.extend_from_slice(&QTYPE_AAAA.to_be_bytes());
        dns_q.extend_from_slice(&1u16.to_be_bytes());

        let src6 = Ipv6Addr::new(0xfd00, 0x88, 0, 0, 0, 0, 0, 2);
        let dns6 = Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888);
        let pkt = build_ipv6_udp_packet(src6, dns6, 55555, 53, &dns_q);
        in_tx.send(pkt).await.unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let ip6 = parse_ipv6(&reply).unwrap();
        assert_eq!(ip6.next_header, PROTO_UDP);
        assert_eq!(ip6.src_ip, dns6);
        assert_eq!(ip6.dst_ip, src6);
        let udp = parse_udp(ip6.payload).unwrap();
        assert_eq!(udp.src_port, 53);
        assert_eq!(udp.dst_port, 55555);
        assert_eq!(&udp.payload[0..2], &[0x12, 0x34]);
        assert_eq!(udp.payload[2] & 0x80, 0x80); // QR=1
        assert_eq!(udp.payload[3] & 0x0F, 0); // NOERROR
        assert_eq!(u16::from_be_bytes([udp.payload[6], udp.payload[7]]), 0); // ANCOUNT=0

        let stats = policy.snapshot_stats();
        assert_eq!(stats[0].dns_proxied, 1);

        let _ = shutdown_tx.send(());
        let _ = handle.await;
    }
}
