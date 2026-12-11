use super::{bind_udp_bound, connect_tcp_bound, resolve_host_ipv4_or_any, SocketBinder};
use anyhow::{bail, Context, Result};
use shared::ProxyConfig;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

pub struct Socks5Client;

pub struct Socks5UdpSession {
    pub _control_stream: TcpStream,
    pub udp_socket: UdpSocket,
    pub relay_addr: SocketAddr,
}

impl Socks5Client {
    async fn handshake_and_auth(
        proxy: &ProxyConfig,
        binder: &dyn SocketBinder,
    ) -> Result<(TcpStream, SocketAddr)> {
        let proxy_addr = resolve_host_ipv4_or_any(&proxy.host, proxy.port).await?;
        let mut stream = connect_tcp_bound(proxy_addr, binder)
            .await
            .with_context(|| format!("connect SOCKS5 proxy {}", proxy.display_masked()))?;

        let has_auth = proxy
            .username
            .as_deref()
            .is_some_and(|u| !u.is_empty());

        let greeting: Vec<u8> = if has_auth {
            vec![0x05, 0x02, 0x00, 0x02]
        } else {
            vec![0x05, 0x01, 0x00]
        };
        stream.write_all(&greeting).await?;

        let mut choice = [0u8; 2];
        stream.read_exact(&mut choice).await?;
        if choice[0] != 0x05 {
            bail!("unexpected SOCKS version: {}", choice[0]);
        }

        match choice[1] {
            0x00 => {}
            0x02 => {
                let user = proxy.username.as_deref().unwrap_or("");
                let pass = proxy.password.as_deref().unwrap_or("");
                if user.len() > 255 || pass.len() > 255 {
                    bail!("SOCKS5 credentials exceed 255 bytes");
                }
                let mut auth_buf = Vec::with_capacity(3 + user.len() + pass.len());
                auth_buf.push(0x01);
                auth_buf.push(user.len() as u8);
                auth_buf.extend_from_slice(user.as_bytes());
                auth_buf.push(pass.len() as u8);
                auth_buf.extend_from_slice(pass.as_bytes());
                stream.write_all(&auth_buf).await?;

                let mut auth_resp = [0u8; 2];
                stream.read_exact(&mut auth_resp).await?;
                if auth_resp[1] != 0x00 {
                    bail!("SOCKS5 username/password authentication rejected");
                }
            }
            0xFF => bail!("SOCKS5 proxy rejected all authentication methods"),
            other => bail!("SOCKS5 proxy selected unsupported auth method {other:#x}"),
        }

        Ok((stream, proxy_addr))
    }

    pub async fn connect_tcp(
        proxy: &ProxyConfig,
        target_host: &str,
        target_port: u16,
        binder: &dyn SocketBinder,
    ) -> Result<TcpStream> {
        let (mut stream, _) = Self::handshake_and_auth(proxy, binder).await?;
        let mut req = Vec::with_capacity(64);
        req.extend_from_slice(&[0x05, 0x01, 0x00]); // VER=5, CMD=CONNECT, RSV=0
        encode_target_addr(&mut req, target_host, target_port)?;
        stream.write_all(&req).await?;
        let _bnd = read_socks5_reply(&mut stream).await?;
        Ok(stream)
    }

    pub async fn udp_associate(
        proxy: &ProxyConfig,
        binder: &dyn SocketBinder,
    ) -> Result<Socks5UdpSession> {
        let (mut control_stream, proxy_addr) = Self::handshake_and_auth(proxy, binder).await?;
        // CMD = 0x03 (UDP ASSOCIATE), DST = 0.0.0.0:0
        let req = [0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
        control_stream.write_all(&req).await?;
        let mut relay_addr = read_socks5_reply(&mut control_stream).await?;
        if relay_addr.ip().is_unspecified() {
            relay_addr.set_ip(proxy_addr.ip());
        }
        let udp_socket = bind_udp_bound(binder)?;
        Ok(Socks5UdpSession {
            _control_stream: control_stream,
            udp_socket,
            relay_addr,
        })
    }
}

fn encode_target_addr(buf: &mut Vec<u8>, host: &str, port: u16) -> Result<()> {
    if let Ok(ip4) = host.parse::<Ipv4Addr>() {
        buf.push(0x01);
        buf.extend_from_slice(&ip4.octets());
    } else if let Ok(ip6) = host.parse::<std::net::Ipv6Addr>() {
        buf.push(0x04);
        buf.extend_from_slice(&ip6.octets());
    } else {
        if host.len() > 255 {
            bail!("target domain too long");
        }
        buf.push(0x03);
        buf.push(host.len() as u8);
        buf.extend_from_slice(host.as_bytes());
    }
    buf.extend_from_slice(&port.to_be_bytes());
    Ok(())
}

async fn read_socks5_reply(stream: &mut TcpStream) -> Result<SocketAddr> {
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    if hdr[0] != 0x05 {
        bail!("invalid SOCKS5 reply version {}", hdr[0]);
    }
    if hdr[1] != 0x00 {
        bail!("SOCKS5 command failed with reply code {:#x}", hdr[1]);
    }
    let ip = match hdr[3] {
        0x01 => {
            let mut b = [0u8; 4];
            stream.read_exact(&mut b).await?;
            IpAddr::V4(Ipv4Addr::from(b))
        }
        0x04 => {
            let mut b = [0u8; 16];
            stream.read_exact(&mut b).await?;
            IpAddr::V6(std::net::Ipv6Addr::from(b))
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut dom = vec![0u8; len[0] as usize];
            stream.read_exact(&mut dom).await?;
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        }
        atyp => bail!("unsupported SOCKS5 ATYP {atyp:#x}"),
    };
    let mut port_b = [0u8; 2];
    stream.read_exact(&mut port_b).await?;
    let port = u16::from_be_bytes(port_b);
    Ok(SocketAddr::new(ip, port))
}

pub fn encode_socks5_udp_datagram(dst_ip: Ipv4Addr, dst_port: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    out.extend_from_slice(&dst_ip.octets());
    out.extend_from_slice(&dst_port.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode_socks5_udp_datagram(pkt: &[u8]) -> Option<(Ipv4Addr, u16, &[u8])> {
    if pkt.len() < 10 || pkt[2] != 0x00 {
        return None;
    }
    match pkt[3] {
        0x01 => {
            let ip = Ipv4Addr::new(pkt[4], pkt[5], pkt[6], pkt[7]);
            let port = u16::from_be_bytes([pkt[8], pkt[9]]);
            Some((ip, port, &pkt[10..]))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::NoopBinder;
    use shared::ProxyKind;
    use tokio::net::{TcpListener, UdpSocket as TokioUdp};

    #[tokio::test]
    async fn socks5_tcp_and_udp_associate_loopback() {
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = tcp_listener.local_addr().unwrap().port();

        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo_listener.accept().await.unwrap();
            let mut buf = [0u8; 16];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(&buf[..n]).await.unwrap();
        });

        let udp_relay = TokioUdp::bind("127.0.0.1:0").await.unwrap();
        let udp_relay_port = udp_relay.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            if let Ok((n, peer)) = udp_relay.recv_from(&mut buf).await {
                if let Some((dst_ip, dst_port, payload)) = decode_socks5_udp_datagram(&buf[..n]) {
                    let resp = encode_socks5_udp_datagram(dst_ip, dst_port, payload);
                    let _ = udp_relay.send_to(&resp, peer).await;
                }
            }
        });

        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = tcp_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut g = [0u8; 4];
                    s.read_exact(&mut g).await.unwrap();
                    // require user/pass auth
                    s.write_all(&[0x05, 0x02]).await.unwrap();
                    let mut ver = [0u8; 2];
                    s.read_exact(&mut ver).await.unwrap();
                    let mut u = vec![0u8; ver[1] as usize];
                    s.read_exact(&mut u).await.unwrap();
                    let mut plen = [0u8; 1];
                    s.read_exact(&mut plen).await.unwrap();
                    let mut p = vec![0u8; plen[0] as usize];
                    s.read_exact(&mut p).await.unwrap();
                    assert_eq!(&u, b"user1");
                    assert_eq!(&p, b"pass1");
                    s.write_all(&[0x01, 0x00]).await.unwrap();

                    let mut req = [0u8; 10];
                    s.read_exact(&mut req).await.unwrap();
                    if req[1] == 0x01 {
                        let dst = SocketAddr::new(
                            IpAddr::V4(Ipv4Addr::new(req[4], req[5], req[6], req[7])),
                            u16::from_be_bytes([req[8], req[9]]),
                        );
                        let mut upstream = TcpStream::connect(dst).await.unwrap();
                        s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                            .await
                            .unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut s, &mut upstream).await;
                    } else if req[1] == 0x03 {
                        let mut rep = vec![0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1];
                        rep.extend_from_slice(&udp_relay_port.to_be_bytes());
                        s.write_all(&rep).await.unwrap();
                        let mut sink = [0u8; 8];
                        let _ = s.read(&mut sink).await;
                    }
                });
            }
        });

        let cfg = ProxyConfig {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".to_string(),
            port: proxy_port,
            username: Some("user1".to_string()),
            password: Some("pass1".to_string()),
            udp_enabled: true,
            block_ipv6_dns: true,
            ipv6_mode: shared::Ipv6Mode::Block,
        };

        let mut client =
            Socks5Client::connect_tcp(&cfg, &echo_addr.ip().to_string(), echo_addr.port(), &NoopBinder)
                .await
                .unwrap();
        client.write_all(b"ping").await.unwrap();
        let mut resp = [0u8; 4];
        client.read_exact(&mut resp).await.unwrap();
        assert_eq!(&resp, b"ping");

        let udp_sess = Socks5Client::udp_associate(&cfg, &NoopBinder).await.unwrap();
        let pkt = encode_socks5_udp_datagram(Ipv4Addr::new(8, 8, 8, 8), 53, b"udp-ok");
        udp_sess
            .udp_socket
            .send_to(&pkt, udp_sess.relay_addr)
            .await
            .unwrap();
        let mut buf = [0u8; 128];
        let (n, _) = udp_sess.udp_socket.recv_from(&mut buf).await.unwrap();
        let (ip, port, body) = decode_socks5_udp_datagram(&buf[..n]).unwrap();
        assert_eq!(ip, Ipv4Addr::new(8, 8, 8, 8));
        assert_eq!(port, 53);
        assert_eq!(body, b"udp-ok");
    }
}
