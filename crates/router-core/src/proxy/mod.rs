pub mod http_connect;
pub mod socks5;

use crate::policy::RouteDecision;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use shared::{ProxyConfig, ProxyKind};
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Instant;
use tokio::net::{TcpStream, UdpSocket};

/// Binds outbound daemon sockets to the primary physical network interface
/// so split-default TUN routes never cause routing loops.
pub trait SocketBinder: Send + Sync {
    fn bind_socket(&self, sock: &Socket, is_ipv6: bool) -> io::Result<()>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NoopBinder;

impl SocketBinder for NoopBinder {
    fn bind_socket(&self, _sock: &Socket, _is_ipv6: bool) -> io::Result<()> {
        Ok(())
    }
}

pub fn resolve_host_ipv4_or_any(host: &str, port: u16) -> Result<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("failed to resolve proxy host {host}:{port}"))?
        .collect();
    addrs
        .iter()
        .copied()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.into_iter().next())
        .with_context(|| format!("no addresses resolved for {host}:{port}"))
}

pub fn connect_tcp_bound(
    addr: SocketAddr,
    binder: &dyn SocketBinder,
) -> impl std::future::Future<Output = Result<TcpStream>> + Send {
    let domain = match addr {
        SocketAddr::V4(_) => Domain::IPV4,
        SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock_res = (|| -> io::Result<Socket> {
        let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
        sock.set_nonblocking(true)?;
        sock.set_nodelay(true)?;
        binder.bind_socket(&sock, addr.is_ipv6())?;
        Ok(sock)
    })();

    async move {
        let sock = sock_res?;
        let std_stream: std::net::TcpStream = match sock.connect(&addr.into()) {
            Ok(()) => sock.into(),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.raw_os_error() == Some(36) /* EINPROGRESS */ || e.raw_os_error() == Some(115) || e.raw_os_error() == Some(10035) => {
                sock.into()
            }
            Err(e) => return Err(e.into()),
        };
        let stream = TcpStream::from_std(std_stream)?;
        stream.writable().await?;
        if let Some(err) = stream.take_error()? {
            return Err(err.into());
        }
        Ok(stream)
    }
}

pub fn bind_udp_bound(binder: &dyn SocketBinder) -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_nonblocking(true)?;
    binder.bind_socket(&sock, false)?;
    let bind_addr: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    sock.bind(&bind_addr.into())?;
    let std_udp: std::net::UdpSocket = sock.into();
    Ok(UdpSocket::from_std(std_udp)?)
}

pub fn bind_udp_bound_v6(binder: &dyn SocketBinder) -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_nonblocking(true)?;
    let _ = sock.set_only_v6(true);
    binder.bind_socket(&sock, true)?;
    let bind_addr: SocketAddr = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0);
    sock.bind(&bind_addr.into())?;
    let std_udp: std::net::UdpSocket = sock.into();
    Ok(UdpSocket::from_std(std_udp)?)
}

pub async fn dial_tcp(
    decision: &RouteDecision,
    dst_ip: IpAddr,
    dst_port: u16,
    binder: &dyn SocketBinder,
) -> Result<TcpStream> {
    match decision {
        RouteDecision::Direct => {
            let target = SocketAddr::new(dst_ip, dst_port);
            connect_tcp_bound(target, binder).await
        }
        RouteDecision::Proxy { proxy, .. } => match proxy.kind {
            ProxyKind::Direct => {
                let target = SocketAddr::new(dst_ip, dst_port);
                connect_tcp_bound(target, binder).await
            }
            ProxyKind::Socks5 => {
                socks5::Socks5Client::connect_tcp(proxy, &dst_ip.to_string(), dst_port, binder)
                    .await
            }
            ProxyKind::Http => {
                http_connect::HttpConnectClient::connect_tcp(
                    proxy,
                    &dst_ip.to_string(),
                    dst_port,
                    binder,
                )
                .await
            }
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub exit_ip: Option<String>,
    pub detail: String,
}

async fn fetch_exit_ip_over_stream(mut stream: TcpStream) -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let req = b"GET / HTTP/1.1\r\nHost: api.ipify.org\r\nUser-Agent: chrome-tun-router\r\nConnection: close\r\n\r\n";
    stream.write_all(req).await.ok()?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() >= 4096 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let (_, body) = text.split_once("\r\n\r\n")?;
    let trimmed = body.trim();
    if trimmed.parse::<IpAddr>().is_ok() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub async fn test_proxy(proxy: &ProxyConfig, binder: &dyn SocketBinder) -> ProxyTestResult {
    let start = Instant::now();
    let res: Result<(Option<String>, String)> = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        async {
            match proxy.kind {
                ProxyKind::Direct => {
                    let ipify_addr = resolve_host_ipv4_or_any("api.ipify.org", 80)?;
                    let stream = connect_tcp_bound(ipify_addr, binder).await?;
                    let exit_ip = fetch_exit_ip_over_stream(stream).await;
                    Ok((exit_ip, "Direct TCP OK".to_string()))
                }
                ProxyKind::Socks5 => {
                    let mut exit_ip = None;
                    if let Ok(stream) =
                        socks5::Socks5Client::connect_tcp(proxy, "api.ipify.org", 80, binder).await
                    {
                        exit_ip = fetch_exit_ip_over_stream(stream).await;
                    } else {
                        let _stream =
                            socks5::Socks5Client::connect_tcp(proxy, "1.1.1.1", 80, binder).await?;
                    }
                    let detail = if proxy.effective_udp_enabled() {
                        match socks5::Socks5Client::udp_associate(proxy, binder).await {
                            Ok(_) => "SOCKS5 TCP + UDP Associate OK".to_string(),
                            Err(e) => format!("SOCKS5 TCP OK (UDP Associate rejected: {e})"),
                        }
                    } else {
                        "SOCKS5 TCP CONNECT OK (UDP disabled)".to_string()
                    };
                    Ok((exit_ip, detail))
                }
                ProxyKind::Http => {
                    let mut exit_ip = None;
                    if let Ok(stream) =
                        http_connect::HttpConnectClient::connect_tcp(proxy, "api.ipify.org", 80, binder)
                            .await
                    {
                        exit_ip = fetch_exit_ip_over_stream(stream).await;
                    } else {
                        let _stream =
                            http_connect::HttpConnectClient::connect_tcp(proxy, "1.1.1.1", 80, binder)
                                .await?;
                    }
                    Ok((
                        exit_ip,
                        "HTTP CONNECT tunnel OK (UDP blocked fail-closed)".to_string(),
                    ))
                }
            }
        },
    )
    .await
    .map_err(|_| anyhow::anyhow!("proxy test timed out after 5s"))
    .and_then(|inner| inner);

    let latency_ms = start.elapsed().as_millis() as u64;
    match res {
        Ok((exit_ip, detail)) => ProxyTestResult {
            ok: true,
            latency_ms,
            exit_ip,
            detail,
        },
        Err(e) => ProxyTestResult {
            ok: false,
            latency_ms,
            exit_ip: None,
            detail: format!("{e:#}"),
        },
    }
}
