use super::{connect_tcp_bound, resolve_host_ipv4_or_any, SocketBinder};
use anyhow::{bail, Context, Result};
use base64::Engine as _;
use shared::ProxyConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub struct HttpConnectClient;

impl HttpConnectClient {
    pub async fn connect_tcp(
        proxy: &ProxyConfig,
        target_host: &str,
        target_port: u16,
        binder: &dyn SocketBinder,
    ) -> Result<TcpStream> {
        let proxy_addr = resolve_host_ipv4_or_any(&proxy.host, proxy.port).await?;
        let mut stream = connect_tcp_bound(proxy_addr, binder)
            .await
            .with_context(|| format!("connect HTTP proxy {}", proxy.display_masked()))?;

        let authority = if target_host.contains(':') && !target_host.starts_with('[') {
            format!("[{target_host}]:{target_port}")
        } else {
            format!("{target_host}:{target_port}")
        };
        let mut req = format!(
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n"
        );
        if let Some(user) = proxy.username.as_deref().filter(|u| !u.is_empty()) {
            let pass = proxy.password.as_deref().unwrap_or("");
            let encoded = base64::engine::general_purpose::STANDARD
                .encode(format!("{user}:{pass}").as_bytes());
            req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).await?;

        // Read HTTP response header byte-by-byte up to \r\n\r\n so we never over-read tunneled payload.
        let mut header_bytes = Vec::with_capacity(256);
        let mut byte = [0u8; 1];
        loop {
            let n = stream.read(&mut byte).await?;
            if n == 0 {
                bail!("HTTP proxy closed connection before sending headers");
            }
            header_bytes.push(byte[0]);
            if header_bytes.ends_with(b"\r\n\r\n") {
                break;
            }
            if header_bytes.len() > 16 * 1024 {
                bail!("HTTP proxy response header exceeded 16 KiB");
            }
        }

        let header_str = String::from_utf8_lossy(&header_bytes);
        let status_line = header_str.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .with_context(|| format!("malformed HTTP CONNECT status line: {status_line}"))?;

        if !(200..300).contains(&status_code) {
            bail!("HTTP CONNECT rejected ({status_line})");
        }

        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::NoopBinder;
    use shared::ProxyKind;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn http_connect_authenticates_and_tunnels() {
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();

        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = echo_listener.accept().await.unwrap();
            let mut b = [0u8; 8];
            let n = s.read(&mut b).await.unwrap();
            s.write_all(&b[..n]).await.unwrap();
        });

        tokio::spawn(async move {
            let (mut s, _) = proxy_listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("CONNECT 127.0.0.1:"));
            assert!(req.contains("Proxy-Authorization: Basic "));
            let mut up = TcpStream::connect(echo_addr).await.unwrap();
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
        });

        let cfg = ProxyConfig {
            kind: ProxyKind::Http,
            host: "127.0.0.1".to_string(),
            port: proxy_port,
            username: Some("alice".to_string()),
            password: Some("secret".to_string()),
            udp_enabled: false,
            block_ipv6_dns: true,
            ipv6_mode: shared::Ipv6Mode::Block,
        };
        let mut s = HttpConnectClient::connect_tcp(
            &cfg,
            &echo_addr.ip().to_string(),
            echo_addr.port(),
            &NoopBinder,
        )
        .await
        .unwrap();
        s.write_all(b"hello").await.unwrap();
        let mut out = [0u8; 5];
        s.read_exact(&mut out).await.unwrap();
        assert_eq!(&out, b"hello");
    }

    #[tokio::test]
    async fn http_connect_brackets_ipv6_authority() {
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = proxy_listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let n = s.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("CONNECT [2001:db8::1]:443 HTTP/1.1\r\n"));
            assert!(req.contains("Host: [2001:db8::1]:443\r\n"));
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
        });

        let cfg = ProxyConfig {
            kind: ProxyKind::Http,
            host: "127.0.0.1".to_string(),
            port: proxy_port,
            username: None,
            password: None,
            udp_enabled: false,
            block_ipv6_dns: true,
            ipv6_mode: shared::Ipv6Mode::Proxy,
        };
        let _s = HttpConnectClient::connect_tcp(&cfg, "2001:db8::1", 443, &NoopBinder)
            .await
            .unwrap();
    }
}
