//! Server-side helpers for the A2A endpoint.

/// Replaces wildcard listen addresses (like "0.0.0.0" or "::") with
/// "localhost" so the agent card URL is actually usable by clients.
// Wired by the a2asrv handler slice; unused until then.
#[allow(dead_code)]
pub(crate) fn routable_addr(addr: &str) -> String {
    match split_host_port(addr) {
        Some((host, port)) if host.is_empty() || host == "0.0.0.0" || host == "::" => {
            format!("localhost:{port}")
        }
        _ => addr.to_string(),
    }
}

/// Mirrors Go's `net.SplitHostPort`:
/// - `"[ipv6]:port"` — colons inside the brackets belong to the host
/// - `"host:port"` / `":port"` — exactly one colon; empty host allowed
///
/// Returns `None` when the port is missing or extra colons appear
/// without brackets; callers then treat the address as opaque.
// Wired by the a2asrv handler slice; unused until then.
#[allow(dead_code)]
fn split_host_port(addr: &str) -> Option<(&str, &str)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = rest[close + 1..].strip_prefix(':')?;
        if host.is_empty() {
            return None;
        }
        return Some((host, port));
    }
    let mut parts = addr.splitn(2, ':');
    let host = parts.next().unwrap_or_default();
    let port = parts.next()?;
    if port.contains(':') {
        return None;
    }
    Some((host, port))
}

#[cfg(test)]
mod tests {
    use super::routable_addr;

    #[test]
    fn routable_addr_ipv6_wildcard() {
        assert_eq!(routable_addr("[::]:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_ipv4_wildcard() {
        assert_eq!(routable_addr("0.0.0.0:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_empty_host() {
        assert_eq!(routable_addr(":8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_localhost_unchanged() {
        assert_eq!(routable_addr("localhost:8080"), "localhost:8080");
    }

    #[test]
    fn routable_addr_loopback_unchanged() {
        assert_eq!(routable_addr("127.0.0.1:8080"), "127.0.0.1:8080");
    }

    #[test]
    fn routable_addr_private_ip_unchanged() {
        assert_eq!(routable_addr("192.168.1.1:9090"), "192.168.1.1:9090");
    }

    #[test]
    fn routable_addr_hostname_unchanged() {
        assert_eq!(routable_addr("my-host:8080"), "my-host:8080");
    }

    #[test]
    fn routable_addr_no_port_unchanged() {
        assert_eq!(routable_addr("not-a-host-port"), "not-a-host-port");
    }

    #[test]
    fn routable_addr_empty_string() {
        assert_eq!(routable_addr(""), "");
    }

    #[test]
    fn routable_addr_ipv6_loopback_unchanged() {
        assert_eq!(routable_addr("[::1]:80"), "[::1]:80");
    }
}
