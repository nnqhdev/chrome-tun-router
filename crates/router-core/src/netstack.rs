use crate::policy::{PolicyTable, RouteDecision};
use crate::proxy::{dial_tcp, SocketBinder};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{Socket as TcpSocket, SocketBuffer, State as TcpState};
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv6Address};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::warn;

const TUN_MTU: usize = 1500;
const SOCKET_BUF_BYTES: usize = 128 * 1024;
const MAX_PENDING_WRITE_BYTES: usize = 256 * 1024;
const TCP_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

pub type TcpTuple = (IpAddr, u16, IpAddr, u16);

pub struct VirtualTunDevice {
    rx_queue: VecDeque<Vec<u8>>,
    tx_queue: VecDeque<Vec<u8>>,
}

impl VirtualTunDevice {
    pub fn new() -> Self {
        Self {
            rx_queue: VecDeque::new(),
            tx_queue: VecDeque::new(),
        }
    }

    pub fn push_rx(&mut self, pkt: Vec<u8>) {
        self.rx_queue.push_back(pkt);
    }

    pub fn pop_tx(&mut self) -> Option<Vec<u8>> {
        self.tx_queue.pop_front()
    }
}

pub struct VirtualRxToken(Vec<u8>);
impl RxToken for VirtualRxToken {
    fn consume<R, F>(mut self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&mut self.0)
    }
}

pub struct VirtualTxToken<'a>(&'a mut VecDeque<Vec<u8>>);
impl<'a> TxToken for VirtualTxToken<'a> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let res = f(&mut buf);
        self.0.push_back(buf);
        res
    }
}

impl Device for VirtualTunDevice {
    type RxToken<'a> = VirtualRxToken where Self: 'a;
    type TxToken<'a> = VirtualTxToken<'a> where Self: 'a;

    fn receive(
        &mut self,
        _timestamp: SmolInstant,
    ) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let pkt = self.rx_queue.pop_front()?;
        Some((VirtualRxToken(pkt), VirtualTxToken(&mut self.tx_queue)))
    }

    fn transmit(&mut self, _timestamp: SmolInstant) -> Option<Self::TxToken<'_>> {
        Some(VirtualTxToken(&mut self.tx_queue))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = TUN_MTU;
        caps
    }
}

struct TcpCountGuard {
    policy: PolicyTable,
    profile_id: Option<uuid::Uuid>,
}

impl Drop for TcpCountGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.profile_id {
            self.policy.dec_tcp(pid);
        }
    }
}

struct ActiveTcpSession {
    handle: SocketHandle,
    decision: RouteDecision,
    to_upstream: mpsc::Sender<Vec<u8>>,
    from_upstream: mpsc::Receiver<Vec<u8>>,
    pending_write: VecDeque<u8>,
    upstream_eof: bool,
    local_eof_sent: bool,
    dial_failed: Arc<AtomicBool>,
    relay_task: tokio::task::JoinHandle<()>,
    last_activity: std::time::Instant,
}

impl Drop for ActiveTcpSession {
    fn drop(&mut self) {
        self.relay_task.abort();
    }
}

pub struct SmoltcpBridge {
    device: VirtualTunDevice,
    iface: Interface,
    sockets: SocketSet<'static>,
    sessions: HashMap<TcpTuple, ActiveTcpSession>,
    handle_to_tuple: HashMap<SocketHandle, TcpTuple>,
    start_instant: std::time::Instant,
}

impl SmoltcpBridge {
    pub fn new(tun_ip: Ipv4Addr) -> Self {
        let mut device = VirtualTunDevice::new();
        let config = Config::new(HardwareAddress::Ip);
        let start_instant = std::time::Instant::now();
        let mut iface = Interface::new(config, &mut device, SmolInstant::ZERO);

        // Give smoltcp the peer/gateway IP in the TUN subnet (not `tun_ip` itself!)
        // so packets arriving from the host (`src_ip == tun_ip`) are never dropped as own-IP.
        let octets = tun_ip.octets();
        let peer_octets = [octets[0], octets[1], octets[2], if octets[3] == 1 { 2 } else { 1 }];
        let peer_ip = Ipv4Address::new(peer_octets[0], peer_octets[1], peer_octets[2], peer_octets[3]);
        let peer_ip6 = Ipv6Address::new(0xfd00, 0x0088, 0, 0, 0, 0, 0, 1);

        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::Ipv4(peer_ip), 24));
            let _ = addrs.push(IpCidr::new(IpAddress::Ipv6(peer_ip6), 64));
        });
        let _ = iface.routes_mut().add_default_ipv4_route(peer_ip);
        let _ = iface.routes_mut().add_default_ipv6_route(peer_ip6);
        // Accept SYN packets for any external destination IP (v4 or v6).
        iface.set_any_ip(true);

        Self {
            device,
            iface,
            sockets: SocketSet::new(vec![]),
            sessions: HashMap::new(),
            handle_to_tuple: HashMap::new(),
            start_instant,
        }
    }

    fn now(&self) -> SmolInstant {
        SmolInstant::from_millis(self.start_instant.elapsed().as_millis() as i64)
    }

    pub fn has_tuple(&self, tuple: &TcpTuple) -> bool {
        self.sessions.contains_key(tuple)
    }

    pub fn decision_for_tuple(&self, tuple: &TcpTuple) -> Option<&RouteDecision> {
        self.sessions.get(tuple).map(|s| &s.decision)
    }

    pub fn register_syn_session(
        &mut self,
        tuple: TcpTuple,
        decision: RouteDecision,
        binder: Arc<dyn SocketBinder>,
        policy: PolicyTable,
    ) {
        if self.sessions.contains_key(&tuple) {
            return;
        }
        let (_src_ip, _src_port, dst_ip, dst_port) = tuple;

        let rx_buf = SocketBuffer::new(vec![0u8; SOCKET_BUF_BYTES]);
        let tx_buf = SocketBuffer::new(vec![0u8; SOCKET_BUF_BYTES]);
        let mut sock = TcpSocket::new(rx_buf, tx_buf);
        let listen_ip = match dst_ip {
            IpAddr::V4(v4) => IpAddress::Ipv4(v4),
            IpAddr::V6(v6) => IpAddress::Ipv6(v6),
        };
        if let Err(e) = sock.listen((listen_ip, dst_port)) {
            warn!("smoltcp listen failed for {dst_ip}:{dst_port}: {e:?}");
            return;
        }
        let handle = self.sockets.add(sock);

        let (to_up_tx, mut to_up_rx) = mpsc::channel::<Vec<u8>>(64);
        let (from_up_tx, from_up_rx) = mpsc::channel::<Vec<u8>>(64);

        let decision_clone = decision.clone();
        let policy_clone = policy.clone();
        let profile_id_opt = match &decision {
            RouteDecision::Proxy { profile_id, .. } => {
                policy.inc_tcp(*profile_id);
                Some(*profile_id)
            }
            RouteDecision::Direct => None,
        };
        let tcp_guard = TcpCountGuard {
            policy: policy_clone.clone(),
            profile_id: profile_id_opt,
        };

        let dial_failed = Arc::new(AtomicBool::new(false));
        let dial_failed_c = Arc::clone(&dial_failed);
        let dial_timeout = if matches!(decision_clone, RouteDecision::Proxy { .. }) {
            std::time::Duration::from_secs(15)
        } else {
            std::time::Duration::from_secs(10)
        };

        let relay_task = tokio::spawn(async move {
            let _tcp_guard = tcp_guard;
            let stream = match tokio::time::timeout(
                dial_timeout,
                dial_tcp(&decision_clone, dst_ip, dst_port, binder.as_ref()),
            )
            .await
            {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    warn!("upstream TCP dial {dst_ip}:{dst_port} failed: {e:#}");
                    dial_failed_c.store(true, Ordering::Relaxed);
                    return;
                }
                Err(_) => {
                    warn!(
                        "upstream TCP dial {dst_ip}:{dst_port} timed out after {}s",
                        dial_timeout.as_secs()
                    );
                    dial_failed_c.store(true, Ordering::Relaxed);
                    return;
                }
            };

            let (mut up_rd, mut up_wr) = stream.into_split();
            let policy_tx = policy_clone.clone();
            let write_fut = async move {
                while let Some(chunk) = to_up_rx.recv().await {
                    let len = chunk.len() as u64;
                    if up_wr.write_all(&chunk).await.is_err() {
                        break;
                    }
                    if let Some(pid) = profile_id_opt {
                        policy_tx.add_tx(pid, len);
                    }
                }
                let _ = up_wr.shutdown().await;
            };

            let policy_rx = policy_clone.clone();
            let read_fut = async move {
                let mut buf = vec![0u8; 16384];
                loop {
                    match up_rd.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Some(pid) = profile_id_opt {
                                policy_rx.add_rx(pid, n as u64);
                            }
                            if from_up_tx.send(buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            };

            let _ = tokio::join!(write_fut, read_fut);
        });

        self.handle_to_tuple.insert(handle, tuple);
        self.sessions.insert(
            tuple,
            ActiveTcpSession {
                handle,
                decision,
                to_upstream: to_up_tx,
                from_upstream: from_up_rx,
                pending_write: VecDeque::new(),
                upstream_eof: false,
                local_eof_sent: false,
                dial_failed,
                relay_task,
                last_activity: std::time::Instant::now(),
            },
        );
    }

    pub fn inject_rx(&mut self, pkt: Vec<u8>) {
        self.device.push_rx(pkt);
    }

    pub fn poll_and_drain(&mut self) -> Vec<Vec<u8>> {
        let now = self.now();
        let _ = self.iface.poll(now, &mut self.device, &mut self.sockets);

        let mut dead_tuples = Vec::new();
        for (&tuple, sess) in &mut self.sessions {
            let sock = self.sockets.get_mut::<TcpSocket>(sess.handle);

            // Drain recv from browser -> upstream channel only when a slot is available,
            // preserving TCP window backpressure when upstream stalls.
            while sock.can_recv() {
                let Ok(permit) = sess.to_upstream.try_reserve() else {
                    break;
                };
                let mut tmp = [0u8; 16384];
                match sock.recv_slice(&mut tmp) {
                    Ok(n) if n > 0 => {
                        sess.last_activity = std::time::Instant::now();
                        permit.send(tmp[..n].to_vec());
                    }
                    _ => {
                        drop(permit);
                        break;
                    }
                }
            }

            if matches!(
                sock.state(),
                TcpState::CloseWait | TcpState::Closing | TcpState::LastAck | TcpState::Closed
            ) && !sess.local_eof_sent
            {
                sess.local_eof_sent = true;
                // Closing sender channel signals EOF to upstream writer task
                let (dummy_tx, _) = mpsc::channel(1);
                let _old_tx = std::mem::replace(&mut sess.to_upstream, dummy_tx);
                drop(_old_tx);
            }

            // Pull from upstream -> pending_write -> sock.send_slice with bounded buffer
            if !sess.upstream_eof {
                while sess.pending_write.len() < MAX_PENDING_WRITE_BYTES {
                    match sess.from_upstream.try_recv() {
                        Ok(chunk) => {
                            for b in chunk {
                                sess.pending_write.push_back(b);
                            }
                        }
                        Err(mpsc::error::TryRecvError::Empty) => break,
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            sess.upstream_eof = true;
                            break;
                        }
                    }
                }
            }

            if sock.can_send() && !sess.pending_write.is_empty() {
                let (head, _) = sess.pending_write.as_slices();
                if let Ok(sent) = sock.send_slice(head) {
                    if sent > 0 {
                        sess.last_activity = std::time::Instant::now();
                    }
                    sess.pending_write.drain(..sent);
                }
                if !sess.pending_write.is_empty() && sock.can_send() {
                    let (head2, _) = sess.pending_write.as_slices();
                    if let Ok(sent2) = sock.send_slice(head2) {
                        if sent2 > 0 {
                            sess.last_activity = std::time::Instant::now();
                        }
                        sess.pending_write.drain(..sent2);
                    }
                }
            }

            if sess.upstream_eof && sess.pending_write.is_empty() {
                if sess.dial_failed.load(Ordering::Relaxed) {
                    sock.abort();
                } else if matches!(sock.state(), TcpState::Established | TcpState::CloseWait) {
                    sock.close();
                } else if sock.state() == TcpState::SynReceived {
                    sock.abort();
                }
            }

            let stale_half_open = matches!(
                sock.state(),
                TcpState::SynReceived | TcpState::TimeWait | TcpState::Closing | TcpState::LastAck
            ) && sess.last_activity.elapsed() > TCP_IDLE_TIMEOUT;
            let stale_listen = sock.state() == TcpState::Listen
                && sess.last_activity.elapsed() > std::time::Duration::from_secs(5);
            if stale_half_open || stale_listen {
                sock.abort();
                dead_tuples.push(tuple);
            } else if sock.state() == TcpState::Closed && !sock.is_listening() {
                dead_tuples.push(tuple);
            }
        }

        let _ = self.iface.poll(self.now(), &mut self.device, &mut self.sockets);

        for tuple in dead_tuples {
            if let Some(sess) = self.sessions.remove(&tuple) {
                self.handle_to_tuple.remove(&sess.handle);
                self.sockets.remove(sess.handle);
            }
        }

        let mut tx_packets = Vec::new();
        while let Some(pkt) = self.device.pop_tx() {
            tx_packets.push(pkt);
        }
        tx_packets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{internet_checksum, parse_ipv4, parse_tcp, PROTO_TCP};
    use crate::proxy::NoopBinder;
    use tokio::net::TcpListener;

    fn build_ipv4_tcp_packet(
        src_ip: Ipv4Addr,
        dst_ip: Ipv4Addr,
        src_port: u16,
        dst_port: u16,
        seq: u32,
        ack: u32,
        flags: u8,
        payload: &[u8],
    ) -> Vec<u8> {
        let tcp_len = (20 + payload.len()) as u16;
        let total_len = 20u16 + tcp_len;
        let mut pkt = vec![0u8; total_len as usize];
        pkt[0] = 0x45;
        pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
        pkt[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
        pkt[8] = 64;
        pkt[9] = PROTO_TCP;
        pkt[12..16].copy_from_slice(&src_ip.octets());
        pkt[16..20].copy_from_slice(&dst_ip.octets());
        let ip_csum = internet_checksum(&pkt[..20]);
        pkt[10..12].copy_from_slice(&ip_csum.to_be_bytes());

        pkt[20..22].copy_from_slice(&src_port.to_be_bytes());
        pkt[22..24].copy_from_slice(&dst_port.to_be_bytes());
        pkt[24..28].copy_from_slice(&seq.to_be_bytes());
        pkt[28..32].copy_from_slice(&ack.to_be_bytes());
        pkt[32] = 0x50; // data offset = 5 (20 bytes)
        pkt[33] = flags;
        pkt[34..36].copy_from_slice(&65535u16.to_be_bytes());
        pkt[40..].copy_from_slice(payload);

        let mut pseudo = Vec::with_capacity(12 + tcp_len as usize);
        pseudo.extend_from_slice(&src_ip.octets());
        pseudo.extend_from_slice(&dst_ip.octets());
        pseudo.push(0);
        pseudo.push(PROTO_TCP);
        pseudo.extend_from_slice(&tcp_len.to_be_bytes());
        pseudo.extend_from_slice(&pkt[20..]);
        let tcp_csum = internet_checksum(&pseudo);
        pkt[36..38].copy_from_slice(&tcp_csum.to_be_bytes());
        pkt
    }

    #[tokio::test]
    async fn smoltcp_bridge_accepts_any_ip_syn_and_relays_echo() {
        use shared::{ProxyConfig, ProxyKind};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo_listener.accept().await.unwrap();
            let mut buf = [0u8; 32];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(&buf[..n]).await.unwrap();
        });

        // Loopback SOCKS5 server forwarding any CONNECT target to `echo_addr`.
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = proxy_listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            s.read_exact(&mut g).await.unwrap();
            s.write_all(&[0x05, 0x00]).await.unwrap();
            let mut hdr = [0u8; 4];
            s.read_exact(&mut hdr).await.unwrap();
            let mut rest = [0u8; 6];
            s.read_exact(&mut rest).await.unwrap();
            let mut up = tokio::net::TcpStream::connect(echo_addr).await.unwrap();
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
        });

        let tun_ip = Ipv4Addr::new(10, 88, 0, 2);
        let dst_ip = Ipv4Addr::new(93, 184, 216, 34);
        let dst_port = 80;
        let mut bridge = SmoltcpBridge::new(tun_ip);
        let binder = Arc::new(NoopBinder);
        let policy = PolicyTable::new();

        let tuple = (IpAddr::V4(tun_ip), 50000, IpAddr::V4(dst_ip), dst_port);
        let decision = RouteDecision::Proxy {
            profile_id: uuid::Uuid::new_v4(),
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: proxy_port,
                username: None,
                password: None,
                udp_enabled: true,
                block_ipv6_dns: true,
                ipv6_mode: shared::Ipv6Mode::Block,
            },
        };
        bridge.register_syn_session(tuple, decision, binder, policy);

        // 1. Send SYN
        let syn = build_ipv4_tcp_packet(tun_ip, dst_ip, 50000, dst_port, 1000, 0, 0x02, &[]);
        bridge.inject_rx(syn);
        let tx = bridge.poll_and_drain();
        assert!(!tx.is_empty(), "expected SYN-ACK from smoltcp");
        let syn_ack_ip = parse_ipv4(&tx[0]).unwrap();
        let syn_ack_tcp = parse_tcp(syn_ack_ip.payload).unwrap();
        assert!(syn_ack_tcp.is_syn() && syn_ack_tcp.is_ack());
        let server_seq = u32::from_be_bytes([
            syn_ack_ip.payload[4],
            syn_ack_ip.payload[5],
            syn_ack_ip.payload[6],
            syn_ack_ip.payload[7],
        ]);

        // 2. Send ACK + PSH payload
        let ack = build_ipv4_tcp_packet(
            tun_ip,
            dst_ip,
            50000,
            dst_port,
            1001,
            server_seq.wrapping_add(1),
            0x18,
            b"echo-via-tun",
        );
        bridge.inject_rx(ack);

        let mut received_echo = false;
        for _ in 0..40 {
            let pkts = bridge.poll_and_drain();
            for p in pkts {
                if let Some(ip) = parse_ipv4(&p) {
                    if let Some(tcp) = parse_tcp(ip.payload) {
                        if tcp.payload == b"echo-via-tun" {
                            received_echo = true;
                        }
                    }
                }
            }
            if received_echo {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(received_echo, "did not receive echoed payload from smoltcp bridge");
    }

    #[tokio::test]
    async fn smoltcp_bridge_streams_128kib_with_backpressure() {
        use shared::{ProxyConfig, ProxyKind};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        const TOTAL_BYTES: usize = 128 * 1024;
        let expected: Vec<u8> = (0..TOTAL_BYTES).map(|i| (i % 251) as u8).collect();

        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo_listener.accept().await.unwrap();
            let (mut rd, mut wr) = s.split();
            let _ = tokio::io::copy(&mut rd, &mut wr).await;
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = proxy_listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            s.read_exact(&mut g).await.unwrap();
            s.write_all(&[0x05, 0x00]).await.unwrap();
            let mut req = [0u8; 10];
            s.read_exact(&mut req).await.unwrap();
            let mut up = tokio::net::TcpStream::connect(echo_addr).await.unwrap();
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
        });

        let tun_ip = Ipv4Addr::new(10, 88, 0, 2);
        let dst_ip = Ipv4Addr::new(93, 184, 216, 34);
        let dst_port = 443;
        let mut bridge = SmoltcpBridge::new(tun_ip);
        let binder = Arc::new(NoopBinder);
        let policy = PolicyTable::new();

        let tuple = (IpAddr::V4(tun_ip), 51000, IpAddr::V4(dst_ip), dst_port);
        let decision = RouteDecision::Proxy {
            profile_id: uuid::Uuid::new_v4(),
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: proxy_port,
                username: None,
                password: None,
                udp_enabled: true,
                block_ipv6_dns: true,
                ipv6_mode: shared::Ipv6Mode::Block,
            },
        };
        bridge.register_syn_session(tuple, decision, binder, policy);

        let syn = build_ipv4_tcp_packet(tun_ip, dst_ip, 51000, dst_port, 1000, 0, 0x02, &[]);
        bridge.inject_rx(syn);
        let tx = bridge.poll_and_drain();
        let syn_ack_ip = parse_ipv4(&tx[0]).unwrap();
        let mut expected_server_seq = u32::from_be_bytes([
            syn_ack_ip.payload[4],
            syn_ack_ip.payload[5],
            syn_ack_ip.payload[6],
            syn_ack_ip.payload[7],
        ])
        .wrapping_add(1);

        let mut client_seq = 1001u32;
        let mut sent_offset = 0usize;
        let mut echoed = Vec::with_capacity(TOTAL_BYTES);

        // Send initial ACK to complete handshake
        bridge.inject_rx(build_ipv4_tcp_packet(
            tun_ip,
            dst_ip,
            51000,
            dst_port,
            client_seq,
            expected_server_seq,
            0x10,
            &[],
        ));

        for _ in 0..400 {
            if sent_offset < TOTAL_BYTES {
                let end = (sent_offset + 1400).min(TOTAL_BYTES);
                let chunk = &expected[sent_offset..end];
                bridge.inject_rx(build_ipv4_tcp_packet(
                    tun_ip,
                    dst_ip,
                    51000,
                    dst_port,
                    client_seq,
                    expected_server_seq,
                    0x18,
                    chunk,
                ));
                client_seq = client_seq.wrapping_add(chunk.len() as u32);
                sent_offset = end;
            }

            let pkts = bridge.poll_and_drain();
            let mut got_new = false;
            for p in pkts {
                if let Some(ip) = parse_ipv4(&p) {
                    if let Some(tcp) = parse_tcp(ip.payload) {
                        if !tcp.payload.is_empty() {
                            let seg_seq = u32::from_be_bytes([
                                ip.payload[4],
                                ip.payload[5],
                                ip.payload[6],
                                ip.payload[7],
                            ]);
                            if seg_seq == expected_server_seq {
                                echoed.extend_from_slice(tcp.payload);
                                expected_server_seq =
                                    expected_server_seq.wrapping_add(tcp.payload.len() as u32);
                                got_new = true;
                            }
                        }
                    }
                }
            }
            if got_new {
                bridge.inject_rx(build_ipv4_tcp_packet(
                    tun_ip,
                    dst_ip,
                    51000,
                    dst_port,
                    client_seq,
                    expected_server_seq,
                    0x10,
                    &[],
                ));
            }
            if echoed.len() >= TOTAL_BYTES {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        assert_eq!(echoed.len(), TOTAL_BYTES, "did not receive full 128 KiB echo");
        assert_eq!(echoed, expected, "128 KiB payload mismatch");
    }

    fn build_ipv6_tcp_packet(
        src_ip: std::net::Ipv6Addr,
        dst_ip: std::net::Ipv6Addr,
        src_port: u16,
        dst_port: u16,
        seq: u32,
        ack: u32,
        flags: u8,
        payload: &[u8],
    ) -> Vec<u8> {
        let tcp_len = (20 + payload.len()) as u16;
        let mut pkt = vec![0u8; 40 + tcp_len as usize];
        pkt[0] = 0x60;
        pkt[4..6].copy_from_slice(&tcp_len.to_be_bytes());
        pkt[6] = PROTO_TCP;
        pkt[7] = 64;
        pkt[8..24].copy_from_slice(&src_ip.octets());
        pkt[24..40].copy_from_slice(&dst_ip.octets());

        pkt[40..42].copy_from_slice(&src_port.to_be_bytes());
        pkt[42..44].copy_from_slice(&dst_port.to_be_bytes());
        pkt[44..48].copy_from_slice(&seq.to_be_bytes());
        pkt[48..52].copy_from_slice(&ack.to_be_bytes());
        pkt[52] = 0x50;
        pkt[53] = flags;
        pkt[54..56].copy_from_slice(&65535u16.to_be_bytes());
        pkt[60..].copy_from_slice(payload);

        let mut pseudo = Vec::with_capacity(40 + tcp_len as usize);
        pseudo.extend_from_slice(&src_ip.octets());
        pseudo.extend_from_slice(&dst_ip.octets());
        pseudo.extend_from_slice(&(tcp_len as u32).to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, PROTO_TCP]);
        pseudo.extend_from_slice(&pkt[40..]);
        let tcp_csum = internet_checksum(&pseudo);
        pkt[56..58].copy_from_slice(&tcp_csum.to_be_bytes());
        pkt
    }

    #[tokio::test]
    async fn smoltcp_bridge_accepts_ipv6_syn_and_relays_echo() {
        use crate::packet::parse_ipv6;
        use shared::{Ipv6Mode, ProxyConfig, ProxyKind};
        use std::net::Ipv6Addr;

        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo_listener.accept().await.unwrap();
            let mut buf = [0u8; 32];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(&buf[..n]).await.unwrap();
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = proxy_listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            s.read_exact(&mut g).await.unwrap();
            s.write_all(&[0x05, 0x00]).await.unwrap();
            let mut hdr = [0u8; 4];
            s.read_exact(&mut hdr).await.unwrap();
            assert_eq!(hdr[3], 0x04); // IPv6 target
            let mut addr_port = [0u8; 18];
            s.read_exact(&mut addr_port).await.unwrap();
            let mut up = tokio::net::TcpStream::connect(echo_addr).await.unwrap();
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
        });

        let tun_ip = Ipv4Addr::new(10, 88, 0, 2);
        let src_ip6 = Ipv6Addr::new(0xfd00, 0x88, 0, 0, 0, 0, 0, 2);
        let dst_ip6 = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
        let dst_port = 443;

        let mut bridge = SmoltcpBridge::new(tun_ip);
        let binder = Arc::new(NoopBinder);
        let policy = PolicyTable::new();
        let tuple = (IpAddr::V6(src_ip6), 52000, IpAddr::V6(dst_ip6), dst_port);
        let decision = RouteDecision::Proxy {
            profile_id: uuid::Uuid::new_v4(),
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: proxy_port,
                username: None,
                password: None,
                udp_enabled: true,
                block_ipv6_dns: false,
                ipv6_mode: Ipv6Mode::Proxy,
            },
        };
        bridge.register_syn_session(tuple, decision, binder, policy);

        let syn = build_ipv6_tcp_packet(src_ip6, dst_ip6, 52000, dst_port, 2000, 0, 0x02, &[]);
        bridge.inject_rx(syn);
        let tx = bridge.poll_and_drain();
        assert!(!tx.is_empty(), "expected IPv6 SYN-ACK from smoltcp");
        let syn_ack_ip = parse_ipv6(&tx[0]).unwrap();
        let syn_ack_tcp = parse_tcp(syn_ack_ip.payload).unwrap();
        assert!(syn_ack_tcp.is_syn() && syn_ack_tcp.is_ack());
        let server_seq = u32::from_be_bytes([
            syn_ack_ip.payload[4],
            syn_ack_ip.payload[5],
            syn_ack_ip.payload[6],
            syn_ack_ip.payload[7],
        ]);

        let ack = build_ipv6_tcp_packet(
            src_ip6,
            dst_ip6,
            52000,
            dst_port,
            2001,
            server_seq.wrapping_add(1),
            0x18,
            b"echo-v6",
        );
        bridge.inject_rx(ack);

        let mut received_echo = false;
        for _ in 0..40 {
            for p in bridge.poll_and_drain() {
                if let Some(ip) = parse_ipv6(&p) {
                    if let Some(tcp) = parse_tcp(ip.payload) {
                        if tcp.payload == b"echo-v6" {
                            received_echo = true;
                        }
                    }
                }
            }
            if received_echo {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(received_echo, "did not receive echoed IPv6 payload");
    }

    #[tokio::test]
    async fn dropping_bridge_decrements_active_tcp_counter() {
        use shared::{Ipv6Mode, ProxyConfig, ProxyKind};

        let policy = PolicyTable::new();
        let profile_id = uuid::Uuid::new_v4();
        policy.register_profile(
            profile_id,
            "GuardTest".to_string(),
            1234,
            ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_string(),
                port: 1, // unreachable port
                username: None,
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            },
        );

        let tun_ip = Ipv4Addr::new(10, 88, 0, 2);
        let dst_ip = Ipv4Addr::new(93, 184, 216, 34);
        let tuple = (IpAddr::V4(tun_ip), 53000, IpAddr::V4(dst_ip), 443);
        let decision = RouteDecision::Proxy {
            profile_id,
            proxy: ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_string(),
                port: 1,
                username: None,
                password: None,
                udp_enabled: false,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            },
        };

        let mut bridge = SmoltcpBridge::new(tun_ip);
        bridge.register_syn_session(tuple, decision, Arc::new(NoopBinder), policy.clone());
        assert_eq!(policy.snapshot_stats()[0].active_tcp, 1);

        drop(bridge);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(policy.snapshot_stats()[0].active_tcp, 0);
    }
}
