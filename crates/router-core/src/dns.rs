use crate::policy::RouteDecision;
use crate::proxy::{dial_tcp, SocketBinder};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

pub const QTYPE_A: u16 = 1;
pub const QTYPE_AAAA: u16 = 28;
const MAX_DNS_CACHE_ENTRIES: usize = 1024;

pub fn extract_question_key(query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < 12 || u16::from_be_bytes([query[4], query[5]]) == 0 {
        return None;
    }
    let mut key = Vec::with_capacity(32);
    let mut idx = 12;
    while idx < query.len() {
        let label_len = query[idx];
        if label_len == 0 {
            key.push(0);
            idx += 1;
            break;
        }
        if (label_len & 0xC0) == 0xC0 {
            if idx + 2 > query.len() {
                return None;
            }
            key.push(query[idx]);
            key.push(query[idx + 1]);
            idx += 2;
            break;
        }
        let end = idx + 1 + label_len as usize;
        if end > query.len() {
            return None;
        }
        key.push(label_len);
        for &b in &query[idx + 1..end] {
            key.push(b.to_ascii_lowercase());
        }
        idx = end;
    }
    if idx + 4 > query.len() {
        return None;
    }
    key.extend_from_slice(&query[idx..idx + 4]);
    Some(key)
}

fn skip_dns_name(pkt: &[u8], mut idx: usize) -> Option<usize> {
    let mut steps = 0usize;
    while idx < pkt.len() && steps < 128 {
        steps += 1;
        let label_len = pkt[idx];
        if label_len == 0 {
            return Some(idx + 1);
        }
        if (label_len & 0xC0) == 0xC0 {
            return (idx + 2 <= pkt.len()).then_some(idx + 2);
        }
        idx = idx.checked_add(1 + label_len as usize)?;
    }
    None
}

fn extract_positive_ttl(resp: &[u8]) -> Option<Duration> {
    if resp.len() < 12 {
        return None;
    }
    if (resp[2] & 0x80) == 0 || (resp[3] & 0x0F) != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([resp[4], resp[5]]) as usize;
    let ancount = u16::from_be_bytes([resp[6], resp[7]]) as usize;
    if ancount == 0 {
        return None;
    }

    let mut idx = 12;
    for _ in 0..qdcount {
        idx = skip_dns_name(resp, idx)?;
        if idx + 4 > resp.len() {
            return None;
        }
        idx += 4;
    }

    let mut min_ttl: Option<u32> = None;
    for _ in 0..ancount {
        let Some(after_name) = skip_dns_name(resp, idx) else {
            break;
        };
        if after_name + 10 > resp.len() {
            break;
        }
        let ttl = u32::from_be_bytes([
            resp[after_name + 4],
            resp[after_name + 5],
            resp[after_name + 6],
            resp[after_name + 7],
        ]);
        min_ttl = Some(min_ttl.map_or(ttl, |m| m.min(ttl)));
        let rdlength = u16::from_be_bytes([resp[after_name + 8], resp[after_name + 9]]) as usize;
        if after_name + 10 + rdlength > resp.len() {
            break;
        }
        idx = after_name + 10 + rdlength;
    }

    let secs = min_ttl.unwrap_or(60).clamp(30, 300) as u64;
    Some(Duration::from_secs(secs))
}

#[derive(Default)]
pub struct DnsCache {
    entries: Mutex<HashMap<(Uuid, Vec<u8>), (Vec<u8>, Instant)>>,
}

impl DnsCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, profile_id: Uuid, query: &[u8]) -> Option<Vec<u8>> {
        if query.len() < 2 {
            return None;
        }
        let key = (profile_id, extract_question_key(query)?);
        let now = Instant::now();
        let mut guard = self.entries.lock().expect("dns cache lock poisoned");
        if let Some((resp, expires)) = guard.get(&key) {
            if now < *expires && resp.len() >= 2 {
                let mut out = resp.clone();
                out[0] = query[0];
                out[1] = query[1];
                return Some(out);
            }
        }
        guard.remove(&key);
        None
    }

    pub fn insert(&self, profile_id: Uuid, query: &[u8], resp: &[u8]) {
        let Some(qkey) = extract_question_key(query) else {
            return;
        };
        let Some(ttl) = extract_positive_ttl(resp) else {
            return;
        };
        let now = Instant::now();
        let mut guard = self.entries.lock().expect("dns cache lock poisoned");
        if guard.len() >= MAX_DNS_CACHE_ENTRIES {
            guard.retain(|_, (_, expires)| *expires > now);
            if guard.len() >= MAX_DNS_CACHE_ENTRIES {
                guard.clear();
            }
        }
        guard.insert((profile_id, qkey), (resp.to_vec(), now + ttl));
    }
}

pub fn parse_first_qtype(query: &[u8]) -> Option<u16> {
    if query.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([query[4], query[5]]);
    if qdcount == 0 {
        return None;
    }
    let mut idx = 12;
    while idx < query.len() {
        let label_len = query[idx];
        if label_len == 0 {
            idx += 1;
            break;
        }
        if (label_len & 0xC0) == 0xC0 {
            idx += 2;
            break;
        }
        idx += 1 + label_len as usize;
    }
    if idx + 4 > query.len() {
        return None;
    }
    Some(u16::from_be_bytes([query[idx], query[idx + 1]]))
}

/// Synthesizes a valid DNS NOERROR response with 0 answers for AAAA queries
/// so IPv6 lookups don't bypass the IPv4 proxy tunnel.
pub fn synthesize_empty_noerror(query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let mut idx = 12;
    while idx < query.len() {
        let label_len = query[idx];
        if label_len == 0 {
            idx += 1;
            break;
        }
        if (label_len & 0xC0) == 0xC0 {
            idx += 2;
            break;
        }
        idx += 1 + label_len as usize;
    }
    if idx + 4 > query.len() {
        return None;
    }
    let question_end = idx + 4;
    let mut resp = Vec::with_capacity(question_end);
    resp.extend_from_slice(&query[..question_end]);
    // QR=1, preserve OPCODE + RD, RA=1, RCODE=0
    let rd = query[2] & 0x01;
    resp[2] = 0x80 | (query[2] & 0x78) | rd;
    resp[3] = 0x80; // RA=1, NOERROR
    resp[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    resp[6..12].fill(0); // ANCOUNT=0, NSCOUNT=0, ARCOUNT=0
    Some(resp)
}

fn is_private_or_link_local(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()
}

pub async fn resolve_dns_over_tcp_proxy(
    query: &[u8],
    dst_ip: Ipv4Addr,
    decision: &RouteDecision,
    binder: &dyn SocketBinder,
) -> Result<Vec<u8>> {
    if query.len() > u16::MAX as usize {
        bail!("DNS query too large");
    }
    // Remote proxies cannot reach local RFC1918 router DNS (e.g. 192.168.1.1);
    // fall back to 1.1.1.1:53 inside the proxy tunnel.
    let target_dns = if is_private_or_link_local(dst_ip) {
        Ipv4Addr::new(1, 1, 1, 1)
    } else {
        dst_ip
    };

    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        let mut stream = dial_tcp(decision, IpAddr::V4(target_dns), 53, binder)
            .await
            .with_context(|| format!("DNS-over-TCP dial to {target_dns}:53 failed"))?;

        let len_prefix = (query.len() as u16).to_be_bytes();
        let mut framed = Vec::with_capacity(2 + query.len());
        framed.extend_from_slice(&len_prefix);
        framed.extend_from_slice(query);
        stream.write_all(&framed).await?;

        let mut resp_len_buf = [0u8; 2];
        stream.read_exact(&mut resp_len_buf).await?;
        let resp_len = u16::from_be_bytes(resp_len_buf) as usize;
        if resp_len == 0 || resp_len > 1432 {
            bail!("invalid DNS-over-TCP response length: {resp_len}");
        }
        let mut resp = vec![0u8; resp_len];
        stream.read_exact(&mut resp).await?;
        Ok(resp)
    })
    .await
    .map_err(|_| anyhow::anyhow!("DNS-over-TCP query to {target_dns}:53 timed out after 8s"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::NoopBinder;
    use tokio::net::TcpListener;

    fn sample_dns_query(qtype: u16) -> Vec<u8> {
        let mut q = vec![
            0xAB, 0xCD, // ID
            0x01, 0x00, // RD=1
            0x00, 0x01, // QDCOUNT=1
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        q.extend_from_slice(&[7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0]);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&1u16.to_be_bytes()); // QCLASS=IN
        q
    }

    #[test]
    fn detects_aaaa_and_synthesizes_noerror() {
        let q = sample_dns_query(QTYPE_AAAA);
        assert_eq!(parse_first_qtype(&q), Some(QTYPE_AAAA));
        let resp = synthesize_empty_noerror(&q).unwrap();
        assert_eq!(&resp[0..2], &[0xAB, 0xCD]);
        assert_eq!(resp[2] & 0x80, 0x80); // QR=1
        assert_eq!(resp[3] & 0x0F, 0); // NOERROR
        assert_eq!(u16::from_be_bytes([resp[6], resp[7]]), 0); // ANCOUNT=0
    }

    #[tokio::test]
    async fn frames_dns_over_tcp_against_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut len_b = [0u8; 2];
            s.read_exact(&mut len_b).await.unwrap();
            let len = u16::from_be_bytes(len_b) as usize;
            let mut q = vec![0u8; len];
            s.read_exact(&mut q).await.unwrap();
            let r = synthesize_empty_noerror(&q).unwrap();
            let mut out = (r.len() as u16).to_be_bytes().to_vec();
            out.extend_from_slice(&r);
            s.write_all(&out).await.unwrap();
        });

        let q = sample_dns_query(QTYPE_A);
        // Use Direct route to loopback listener port by invoking TCP framing directly via SOCKS5 loopback or direct test:
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut framed = (q.len() as u16).to_be_bytes().to_vec();
        framed.extend_from_slice(&q);
        s.write_all(&framed).await.unwrap();
        let mut rb = [0u8; 2];
        s.read_exact(&mut rb).await.unwrap();
        let rlen = u16::from_be_bytes(rb) as usize;
        let mut r = vec![0u8; rlen];
        s.read_exact(&mut r).await.unwrap();
        assert_eq!(&r[0..2], &[0xAB, 0xCD]);
        let _ = NoopBinder;
    }

    #[test]
    fn dns_cache_rewrites_txid_and_isolates_profiles() {
        let cache = DnsCache::new();
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let q1 = sample_dns_query(QTYPE_A);
        let mut q2 = q1.clone();
        q2[0] = 0x12;
        q2[1] = 0x34;

        // Empty NOERROR (ANCOUNT=0) must not be cached.
        let empty_resp = synthesize_empty_noerror(&q1).unwrap();
        cache.insert(p1, &q1, &empty_resp);
        assert!(cache.get(p1, &q2).is_none());

        // Valid A response with ANCOUNT=1 and TTL=120s.
        let mut ok_resp = empty_resp.clone();
        ok_resp[6..8].copy_from_slice(&1u16.to_be_bytes());
        ok_resp.extend_from_slice(&[
            0xC0, 0x0C, // name pointer
            0x00, 0x01, // TYPE A
            0x00, 0x01, // CLASS IN
            0x00, 0x00, 0x00, 0x78, // TTL = 120
            0x00, 0x04, // RDLENGTH = 4
            93, 184, 216, 34,
        ]);

        cache.insert(p1, &q1, &ok_resp);
        let hit = cache.get(p1, &q2).expect("cache hit for same profile");
        assert_eq!(&hit[0..2], &[0x12, 0x34]);
        assert_eq!(&hit[2..], &ok_resp[2..]);
        assert!(cache.get(p2, &q2).is_none(), "must isolate profiles");

        // NXDOMAIN (RCODE=3) must not be cached.
        let mut nx_resp = ok_resp.clone();
        nx_resp[3] = (nx_resp[3] & 0xF0) | 3;
        cache.insert(p2, &q2, &nx_resp);
        assert!(cache.get(p2, &q2).is_none());
    }
}
