use crate::policy::RouteDecision;
use crate::proxy::{dial_tcp, SocketBinder};
use anyhow::{bail, Context, Result};
use std::net::{IpAddr, Ipv4Addr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const QTYPE_A: u16 = 1;
pub const QTYPE_AAAA: u16 = 28;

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

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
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
    .map_err(|_| anyhow::anyhow!("DNS-over-TCP query to {target_dns}:53 timed out after 5s"))?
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
}
