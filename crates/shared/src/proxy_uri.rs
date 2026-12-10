use crate::models::{Ipv6Mode, ProxyConfig, ProxyKind};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProxyParseError {
    #[error("empty proxy string")]
    Empty,
    #[error("unsupported proxy scheme: {0}")]
    UnsupportedScheme(String),
    #[error("invalid host:port format")]
    InvalidHostPort,
    #[error("invalid port: {0}")]
    InvalidPort(String),
}

/// Parses proxy strings in formats:
/// - `direct`
/// - `socks5://[user:pass@]host:port`
/// - `http://[user:pass@]host:port` or `https://[user:pass@]host:port`
/// - `host:port` (defaults to SOCKS5)
/// - `host:port:user:pass` (defaults to SOCKS5)
pub fn parse_proxy_string(input: &str) -> Result<ProxyConfig, ProxyParseError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(ProxyParseError::Empty);
    }
    if raw.eq_ignore_ascii_case("direct") || raw.eq_ignore_ascii_case("direct://") {
        return Ok(ProxyConfig::direct());
    }

    let (kind, rest) = if let Some((scheme, after)) = raw.split_once("://") {
        let kind = match scheme.to_ascii_lowercase().as_str() {
            "socks5" | "socks5h" | "socks" => ProxyKind::Socks5,
            "http" | "https" => ProxyKind::Http,
            "direct" => return Ok(ProxyConfig::direct()),
            other => return Err(ProxyParseError::UnsupportedScheme(other.to_string())),
        };
        (kind, after.trim_end_matches('/'))
    } else {
        (ProxyKind::Socks5, raw)
    };

    if let Some((auth, host_port)) = rest.rsplit_once('@') {
        let (host, port) = split_host_port(host_port)?;
        let (username, password) = match auth.split_once(':') {
            Some((u, p)) => (
                non_empty(u),
                Some(p.to_string()).filter(|s| !s.is_empty()),
            ),
            None => (non_empty(auth), None),
        };
        return Ok(ProxyConfig {
            kind,
            host,
            port,
            username,
            password,
            udp_enabled: kind == ProxyKind::Socks5,
            block_ipv6_dns: true,
            ipv6_mode: Ipv6Mode::Block,
        });
    }

    let parts: Vec<&str> = rest.split(':').collect();
    match parts.len() {
        2 => {
            let (host, port) = split_host_port(rest)?;
            Ok(ProxyConfig {
                kind,
                host,
                port,
                username: None,
                password: None,
                udp_enabled: kind == ProxyKind::Socks5,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            })
        }
        4 => {
            let host = parts[0].trim();
            if host.is_empty() {
                return Err(ProxyParseError::InvalidHostPort);
            }
            let port = parts[1]
                .trim()
                .parse::<u16>()
                .map_err(|_| ProxyParseError::InvalidPort(parts[1].to_string()))?;
            if port == 0 {
                return Err(ProxyParseError::InvalidPort(parts[1].to_string()));
            }
            Ok(ProxyConfig {
                kind,
                host: host.to_string(),
                port,
                username: non_empty(parts[2]),
                password: non_empty(parts[3]),
                udp_enabled: kind == ProxyKind::Socks5,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            })
        }
        _ => {
            // Support IPv6 bracketed host: `[::1]:1080`
            let (host, port) = split_host_port(rest)?;
            Ok(ProxyConfig {
                kind,
                host,
                port,
                username: None,
                password: None,
                udp_enabled: kind == ProxyKind::Socks5,
                block_ipv6_dns: true,
                ipv6_mode: Ipv6Mode::Block,
            })
        }
    }
}

fn non_empty(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn split_host_port(s: &str) -> Result<(String, u16), ProxyParseError> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let (host, port_part) = rest
            .split_once("]:")
            .ok_or(ProxyParseError::InvalidHostPort)?;
        if host.is_empty() {
            return Err(ProxyParseError::InvalidHostPort);
        }
        let port = port_part
            .parse::<u16>()
            .map_err(|_| ProxyParseError::InvalidPort(port_part.to_string()))?;
        if port == 0 {
            return Err(ProxyParseError::InvalidPort(port_part.to_string()));
        }
        return Ok((host.to_string(), port));
    }

    let (host, port_part) = s.rsplit_once(':').ok_or(ProxyParseError::InvalidHostPort)?;
    let host = host.trim();
    if host.is_empty() || host.contains(':') {
        return Err(ProxyParseError::InvalidHostPort);
    }
    let port = port_part
        .trim()
        .parse::<u16>()
        .map_err(|_| ProxyParseError::InvalidPort(port_part.to_string()))?;
    if port == 0 {
        return Err(ProxyParseError::InvalidPort(port_part.to_string()));
    }
    Ok((host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_socks5_uri_with_auth() {
        let cfg = parse_proxy_string("socks5://alice:s3cr3t@1.2.3.4:1080").unwrap();
        assert_eq!(cfg.kind, ProxyKind::Socks5);
        assert_eq!(cfg.host, "1.2.3.4");
        assert_eq!(cfg.port, 1080);
        assert_eq!(cfg.username.as_deref(), Some("alice"));
        assert_eq!(cfg.password.as_deref(), Some("s3cr3t"));
        assert!(cfg.udp_enabled);
        assert_eq!(cfg.display_masked(), "socks5://alice:***@1.2.3.4:1080");
    }

    #[test]
    fn parses_http_uri_disables_udp() {
        let cfg = parse_proxy_string("http://user:pass@proxy.example.com:8080/").unwrap();
        assert_eq!(cfg.kind, ProxyKind::Http);
        assert_eq!(cfg.host, "proxy.example.com");
        assert_eq!(cfg.port, 8080);
        assert!(!cfg.udp_enabled);
        assert!(!cfg.effective_udp_enabled());
    }

    #[test]
    fn parses_colon_quad() {
        let cfg = parse_proxy_string("10.0.0.5:9000:u1:p1").unwrap();
        assert_eq!(cfg.kind, ProxyKind::Socks5);
        assert_eq!(cfg.host, "10.0.0.5");
        assert_eq!(cfg.port, 9000);
        assert_eq!(cfg.username.as_deref(), Some("u1"));
        assert_eq!(cfg.password.as_deref(), Some("p1"));
    }

    #[test]
    fn rejects_invalid_port() {
        assert!(matches!(
            parse_proxy_string("socks5://1.2.3.4:0"),
            Err(ProxyParseError::InvalidPort(_))
        ));
    }
}
