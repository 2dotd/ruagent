//! Minimal reimplementation of Go `net/url.Parse` semantics, limited to what
//! the ported code needs: scheme / host / hostname / path / query / fragment
//! extraction plus parse errors for the cases Go rejects.
//!
//! Why not the `url` crate: it is WHATWG-based and diverges from Go on inputs
//! this crate must classify identically —
//! - `https:///cb` → crate host `cb`, Go host `""` (missing-host error),
//! - `https://a.example.com` → crate path `"/"`, Go path `""` (valid origin),
//! - `https://hook.example/%zz?sig=leak` → crate accepts, Go errors
//!   (`invalid URL escape "%zz"`), and
//! - `not a url` → crate errors, Go parses as a relative path (empty scheme).
//!
//! Go source: https://github.com/golang/go/blob/go1.24/src/net/url/url.go
//! Used by `a2astore::push::validate_config` (Go `a2astore/push.go`
//! `validateConfig`) and `seam::validate_origin` (Go `httpsec.validateOrigin`).

/// Go `url.URL`, fields relevant to validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoUrl {
    /// Go `URL.Scheme` (lowercased; empty for relative references).
    pub scheme: String,
    /// Go `URL.Host` — host:port, userinfo stripped.
    pub host: String,
    /// Go `URL.Hostname()` — host without the port.
    pub hostname: String,
    /// Go `URL.Path` (still percent-encoded as in `RawPath`; only emptiness
    /// matters for the ported validators).
    pub path: String,
    /// Go `URL.RawQuery`.
    pub raw_query: String,
    /// Go `URL.Fragment`.
    pub fragment: String,
}

/// Parse error, mirroring Go `*url.Error` messages closely enough that the
/// validators can produce Go-compatible text without echoing secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoUrlErr {
    pub msg: String,
}

impl std::fmt::Display for GoUrlErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse {:?}: {}", "", self.msg)
    }
}

impl std::error::Error for GoUrlErr {}

fn invalid_escape() -> GoUrlErr {
    GoUrlErr {
        msg: "invalid URL escape".into(),
    }
}

fn invalid_port(port: &str) -> GoUrlErr {
    GoUrlErr {
        msg: format!("invalid port {port:?}"),
    }
}

/// Every `%` must be followed by two hex digits (Go `unescape`).
fn check_escapes(s: &str) -> Result<(), GoUrlErr> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len()
                || !b[i + 1].is_ascii_hexdigit()
                || !b[i + 2].is_ascii_hexdigit()
            {
                return Err(invalid_escape());
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Go `parseHost`: validates the authority host and splits port.
fn parse_host(hostport: &str) -> Result<(String, String), GoUrlErr> {
    check_escapes(hostport)?;
    if hostport.contains(|c: char| c.is_ascii_control() || c == ' ') {
        return Err(GoUrlErr {
            msg: "invalid character in host name".into(),
        });
    }
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        // IPv6 literal: [v1]:port — port must follow the closing bracket.
        let close = rest.find(']').ok_or_else(|| GoUrlErr {
            msg: "missing ']' in host".into(),
        })?;
        let after = &rest[close + 1..];
        if after.is_empty() {
            (hostport.to_string(), String::new())
        } else if let Some(p) = after.strip_prefix(':') {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid_port(p));
            }
            (format!("[{rest}]"), p.to_string())
        } else {
            return Err(invalid_port(after));
        }
    } else {
        match hostport.find(':') {
            None => (hostport.to_string(), String::new()),
            Some(idx) => {
                let p = &hostport[idx + 1..];
                if !p.is_empty() && !p.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid_port(p));
                }
                (hostport[..idx].to_string(), p.to_string())
            }
        }
    };
    Ok((host, port))
}

/// Go `url.Parse` (subset): returns scheme/host/hostname/path/query/fragment.
pub fn parse(raw: &str) -> Result<GoUrl, GoUrlErr> {
    // Go rejects control bytes up front (stringContainsCTLByte).
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(GoUrlErr {
            msg: "invalid control character in URL".into(),
        });
    }

    // Scheme: ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"
    let mut scheme = String::new();
    let mut rest = raw;
    if raw.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic()) {
        let mut i = 1;
        while i < raw.len()
            && (raw.as_bytes()[i].is_ascii_alphanumeric()
                || matches!(raw.as_bytes()[i], b'+' | b'-' | b'.'))
        {
            i += 1;
        }
        if i < raw.len() && raw.as_bytes()[i] == b':' {
            scheme = raw[..i].to_ascii_lowercase();
            rest = &raw[i + 1..];
        } else {
            // No scheme: whole input is a relative reference (Go keeps it as
            // the path; the ported validators fail on the scheme check).
            return Ok(GoUrl {
                scheme: String::new(),
                host: String::new(),
                hostname: String::new(),
                path: raw.to_string(),
                raw_query: String::new(),
                fragment: String::new(),
            });
        }
    }

    // Split fragment first, then query (Go url.parse order: '#' before '?').
    let (before_qf, fragment) = match rest.find('#') {
        Some(idx) => (&rest[..idx], rest[idx + 1..].to_string()),
        None => (rest, String::new()),
    };
    let (before_h, raw_query) = match before_qf.find('?') {
        Some(idx) => (&before_qf[..idx], before_qf[idx + 1..].to_string()),
        None => (before_qf, String::new()),
    };

    let mut host = String::new();
    let mut hostname = String::new();
    let path;
    if let Some(after_slashes) = before_h.strip_prefix("//") {
        // Authority mode: authority ends at the first '/' (Go parseAuthority).
        let auth_end = after_slashes.find('/').unwrap_or(after_slashes.len());
        let authority = &after_slashes[..auth_end];
        path = after_slashes[auth_end..].to_string();
        let hostport = match authority.rfind('@') {
            Some(p) => {
                check_escapes(&authority[..p])?; // userinfo
                &authority[p + 1..]
            }
            None => authority,
        };
        let (h, port) = parse_host(hostport)?;
        hostname = h.clone();
        host = if port.is_empty() { h } else { format!("{h}:{port}") };
    } else {
        // Opaque (e.g. `mailto:x`, `file` handled via /// above): rest is the
        // path; host stays empty so validators report missing-host.
        path = before_h.to_string();
    }
    // Go unescapes the path and fragment at parse time (setPath/setFragment);
    // an invalid escape there is a parse error. RawQuery is stored as-is.
    check_escapes(&path)?;
    check_escapes(&fragment)?;

    Ok(GoUrl {
        scheme,
        host,
        hostname,
        path,
        raw_query,
        fragment,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Behaviour documented in the module header; each case pins a divergence
    /// between the `url` crate and Go `net/url`.
    #[test]
    fn go_url_parse_cases() {
        // https:///cb → Go host "" (missing host), crate host "cb".
        let u = parse("https:///cb").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "");
        assert_eq!(u.hostname, "");

        // %zz → Go parse error; crate accepts.
        assert!(parse("https://hook.example/%zz?sig=leak").is_err());

        // No scheme → relative reference with empty scheme (no error).
        let u = parse("not a url").unwrap();
        assert_eq!(u.scheme, "");
        assert_eq!(u.host, "");
        let u = parse("/callback").unwrap();
        assert_eq!(u.scheme, "");
        assert_eq!(u.path, "/callback");

        // ftp / file schemes parse fine; validators reject them.
        let u = parse("ftp://hook.example/cb").unwrap();
        assert_eq!(u.scheme, "ftp");
        assert_eq!(u.hostname, "hook.example");
        let u = parse("file:///etc/passwd").unwrap();
        assert_eq!(u.scheme, "file");
        assert_eq!(u.hostname, "");
        assert_eq!(u.path, "/etc/passwd");

        // Origin without path keeps an empty path (crate would say "/").
        let u = parse("https://a.example.com").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.hostname, "a.example.com");
        assert_eq!(u.path, "");
        assert_eq!(u.raw_query, "");
        assert_eq!(u.fragment, "");

        // Host with port: Host keeps it, Hostname strips it.
        let u = parse("https://a.example.com:8443/cb").unwrap();
        assert_eq!(u.host, "a.example.com:8443");
        assert_eq!(u.hostname, "a.example.com");

        // Userinfo is stripped from Host and stored aside.
        let u = parse("https://user:pass@hook.example/cb").unwrap();
        assert_eq!(u.host, "hook.example");
        assert_eq!(u.hostname, "hook.example");

        // Query and fragment split.
        let u = parse("https://hook.example/cb?sig=leak#frag").unwrap();
        assert_eq!(u.path, "/cb");
        assert_eq!(u.raw_query, "sig=leak");
        assert_eq!(u.fragment, "frag");

        // Invalid port rejected like Go.
        assert!(parse("https://hook.example:abc/cb").is_err());

        // Valid percent escapes in the path are accepted.
        assert!(parse("https://hook.example/%20cb").is_ok());

        // Uppercase scheme is lowercased like Go.
        let u = parse("HTTPS://Hook.Example/CB").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.hostname, "Hook.Example");
    }
}
