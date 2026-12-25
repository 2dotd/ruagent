//! Faithful port of the `net/url` parsing rules that
//! `net/http.CrossOriginProtection` depends on:
//! [getScheme / parse / Parse / parseAuthority / parseHost /
//! validOptionalPort / unescape](https://github.com/golang/go/blob/go1.26/src/net/url/url.go)
//! plus the generated
//! [encoding table](https://github.com/golang/go/blob/go1.26/src/net/url/encoding_table.go).
//!
//! The CSRF check only needs the Host comparison
//! (`url.Parse(origin).Host == req.Host`), so the port reproduces exactly
//! the pieces of Go's algorithm that decide the Host and whether parsing
//! fails — and nothing else (no re-encoding, no IDNA).
//!
//! Go hosts are byte strings; `%80`/`%FF` escapes yield non-UTF-8 hosts
//! (verified empirically). [`parse_host_bytes`] therefore returns raw
//! bytes so the comparison is byte-faithful; [`parse_host`] is a
//! convenience wrapper that fails closed on non-UTF-8 hosts (documented
//! deviation — see its docs).

/// Errors rendered exactly as Go renders `url.Error` from `url.Parse`:
/// `parse "<u>": <err>`, where `<u>` is the URL after the fragment cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// Go `url.Error.URL` — the raw URL with the fragment already cut.
    pub url: String,
    /// Go `url.Error.Err.Error()` text.
    pub msg: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse \"{}\": {}", self.url, self.msg)
    }
}

impl std::error::Error for ParseError {}

/// Go `url.Parse(origin)` → the Host component, as raw bytes.
///
/// This is the value `CrossOriginProtection.Check` compares against the
/// request Host. Empty means "no host" (relative, opaque, or scheme-less
/// URLs) — never an error by itself.
pub fn parse_host_bytes(s: &str) -> Result<Vec<u8>, ParseError> {
    let (u, frag) = cut_fragment(s);
    let core = parse_core(u).map_err(|msg| ParseError { url: u.to_string(), msg })?;
    check_fragment(frag, s)?;
    Ok(core.host)
}

/// Go `url.Parse` result with the userinfo presence that
/// `httpsec.LoopbackHost` inspects (`u.User != nil`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWithUserinfo {
    pub host: Vec<u8>,
    /// Raw userinfo between scheme and host, present iff the authority
    /// contained an `@` (Go sets `u.User` then; validity was already
    /// enforced by parse).
    pub userinfo: Option<String>,
}

/// Go `url.Parse("//" + host)` shape for the LoopbackHost guard: host
/// bytes plus whether userinfo was present.
pub fn parse_host_with_userinfo(s: &str) -> Result<ParsedWithUserinfo, ParseError> {
    let (u, frag) = cut_fragment(s);
    let core = parse_core(u).map_err(|msg| ParseError { url: u.to_string(), msg })?;
    check_fragment(frag, s)?;
    Ok(ParsedWithUserinfo { host: core.host, userinfo: core.userinfo })
}

/// Go `url.setFragment(frag)` — only malformed %-escapes can fail; the
/// error wraps the FULL rawURL (Parse wraps parse errors with the
/// fragment-cut URL, setFragment errors with the original).
fn check_fragment(frag: Option<&str>, full: &str) -> Result<(), ParseError> {
    if let Some(f) = frag {
        if !f.is_empty() {
            unescape(f, Mode::Fragment).map_err(|msg| ParseError { url: full.to_string(), msg })?;
        }
    }
    Ok(())
}

/// Go `url.URL.Hostname()` — `u.Host` with a valid port stripped and
/// enclosing square brackets removed ([`split_host_port`]).
pub fn hostname(host: &[u8]) -> &[u8] {
    let mut h = host;
    // Go: colon := strings.LastIndexByte(host, ':'); strip only when the
    // port is valid (RFC 3986 requires numeric ports).
    if let Some(colon) = h.iter().rposition(|&c| c == b':') {
        if valid_optional_port_bytes(&h[colon..]) {
            h = &h[..colon];
        }
    }
    if h.first() == Some(&b'[') && h.last() == Some(&b']') && h.len() >= 2 {
        h = &h[1..h.len() - 1];
    }
    h
}

/// [`parse_host_bytes`] as a String.
///
/// DEVIATION (fail-closed): Go keeps non-UTF-8 host bytes (`http://x%80`
/// → host `x\x80`); this port errors instead. The CSRF decision is
/// unchanged for every request that can actually reach an axum handler:
/// request hosts arrive as UTF-8 header values or not at all, so a
/// non-UTF-8 origin host can never byte-match one — Go's comparison would
/// reject too (the only exception is a request whose own Host header is
/// non-UTF-8, which Go's server rejects earlier with 400 "malformed Host
/// header" via `httpguts.ValidHostHeader`).
pub fn parse_host(s: &str) -> Result<String, ParseError> {
    let bytes = parse_host_bytes(s)?;
    String::from_utf8(bytes).map_err(|_| ParseError {
        url: s.to_string(),
        msg: "invalid host: non-UTF-8 address".to_string(),
    })
}

/// The `url.Parse` result fields `CrossOriginProtection.AddTrustedOrigin`
/// validates: scheme required, host required, path/query/fragment forbidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    /// Go `u.Host` emptiness (the value itself is never used by
    /// AddTrustedOrigin — only whether it is empty).
    pub host_empty: bool,
    pub path_empty: bool,
    pub raw_query_empty: bool,
    pub fragment_empty: bool,
}

/// Go `url.Parse` with the fields AddTrustedOrigin inspects.
pub fn parse_url(s: &str) -> Result<ParsedUrl, ParseError> {
    let (u, frag) = cut_fragment(s);
    let core = parse_core(u).map_err(|msg| ParseError { url: u.to_string(), msg })?;
    let fragment_empty = match frag {
        None | Some("") => true,
        Some(_) => {
            check_fragment(frag, s)?;
            false
        }
    };
    Ok(ParsedUrl {
        scheme: core.scheme,
        host_empty: core.host.is_empty(),
        path_empty: core.path.is_empty(),
        raw_query_empty: core.raw_query.is_empty(),
        fragment_empty,
    })
}

/// Go `strings.Cut(rawURL, "#")` — Parse cuts the fragment before parsing.
fn cut_fragment(s: &str) -> (&str, Option<&str>) {
    match s.find('#') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

/// Go `parse()` core (viaRequest=false, as `url.Parse` calls it).
/// Err carries the bare Go error text; callers wrap it as `url.Error`.
struct Core {
    scheme: String,
    host: Vec<u8>,
    /// Go `u.User`: raw userinfo when the authority carried an `@`.
    userinfo: Option<String>,
    /// Raw remainder Go hands to `setPath`; `u.Path` is empty iff this is.
    path: String,
    raw_query: String,
}

fn parse_core(u: &str) -> Result<Core, String> {
    // Go: stringContainsCTLByte check on the fragment-cut URL.
    if u.bytes().any(|c| c < 0x20 || c == 0x7f) {
        return Err("net/url: invalid control character in URL".to_string());
    }
    // Go: `if rawURL == "*"` → Path "*", everything else empty.
    if u == "*" {
        return Ok(Core {
            scheme: String::new(),
            host: Vec::new(),
            userinfo: None,
            path: "*".to_string(),
            raw_query: String::new(),
        });
    }
    // Go: getScheme; a colon at index 0 is "missing protocol scheme".
    let (scheme, rest) = get_scheme(u)?;
    let scheme = scheme.to_ascii_lowercase();
    // Go cuts the query (ForceQuery handling is equivalent for host and
    // for RawQuery emptiness: a lone trailing '?' yields an empty query
    // either way).
    let (rest, raw_query) = match rest.find('?') {
        Some(i) => (&rest[..i], rest[i + 1..].to_string()),
        None => (rest, String::new()),
    };

    if !rest.starts_with('/') {
        if !scheme.is_empty() {
            // Opaque URL: Go returns with Opaque=rest, Path "", Host "".
            return Ok(Core { scheme, host: Vec::new(), userinfo: None, path: String::new(), raw_query });
        }
        // RFC 3986 §3.3: a relative reference's first path segment cannot
        // contain a colon (golang.org/issue/16822).
        let segment = rest.split_once('/').map_or(rest, |(a, _)| a);
        if segment.contains(':') {
            return Err("first path segment in URL cannot contain colon".to_string());
        }
        return Ok(Core { scheme, host: Vec::new(), userinfo: None, path: rest.to_string(), raw_query });
    }

    // Go: `(url.Scheme != "" || !viaRequest && !strings.HasPrefix(rest,
    // "///")) && strings.HasPrefix(rest, "//")` — with viaRequest=false.
    if (!scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
        let after = &rest[2..];
        let (authority, path) = match after.find('/') {
            Some(i) => (&after[..i], &after[i..]),
            None => (after, ""),
        };
        let (host, userinfo) = parse_authority(&scheme, authority)?;
        // Go: url.setPath(rest) — only malformed %-escapes can fail; the
        // error text is Go's own.
        unescape(path, Mode::Path)?;
        return Ok(Core {
            scheme,
            host,
            userinfo,
            path: path.to_string(),
            raw_query,
        });
    }
    // No authority ("///x", or scheme-less relative that reached here).
    unescape(rest, Mode::Path)?;
    Ok(Core { scheme, host: Vec::new(), userinfo: None, path: rest.to_string(), raw_query })
}

/// Go `getScheme`: scans alphanumerics plus `+-.`; a digit/`+`/`-`/`.` at
/// index 0 means no scheme; `:` at index 0 is "missing protocol scheme";
/// `:` later splits scheme from rest; any other byte means no scheme.
fn get_scheme(s: &str) -> Result<(&str, &str), String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphabetic() {
            i += 1;
        } else if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok(("", s));
            }
            i += 1;
        } else if c == b':' {
            if i == 0 {
                return Err("missing protocol scheme".to_string());
            }
            return Ok((&s[..i], &s[i + 1..]));
        } else {
            return Ok(("", s));
        }
    }
    Ok(("", s))
}

/// Go `parseAuthority`: drop userinfo at the LAST `@`, parse the host,
/// then validate + unescape the userinfo. Returns the host bytes and the
/// raw userinfo (Go `u.User != nil` iff present).
fn parse_authority(scheme: &str, authority: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let at = authority.rfind('@');
    let host_part = match at {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    let host = parse_host_inner(scheme, host_part)?;
    if let Some(i) = at {
        let userinfo = &authority[..i];
        if !valid_userinfo(userinfo) {
            return Err("net/url: invalid userinfo".to_string());
        }
        // Go unescapes userinfo with encodeUserPassword: only malformed
        // %-escapes can fail there.
        if let Some((user, pass)) = userinfo.split_once(':') {
            unescape(user, Mode::UserPassword)?;
            unescape(pass, Mode::UserPassword)?;
        } else {
            unescape(userinfo, Mode::UserPassword)?;
        }
        return Ok((host, Some(userinfo.to_string())));
    }
    Ok((host, None))
}

/// Go `validUserinfo`: alphanumeric plus `-._:~!$&'()*+,;=%` and `@`
/// (RFC 3986 §3.2.1 forbids `@`, but Go allows it in passwords —
/// golang.org/issue/3439).
fn valid_userinfo(s: &str) -> bool {
    s.chars().all(|r| {
        r.is_ascii_alphanumeric()
            || matches!(
                r,
                '-' | '.' | '_' | ':' | '~' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+'
                    | ',' | ';' | '=' | '%' | '@'
            )
    })
}

/// Go `parseHost`.
fn parse_host_inner(scheme: &str, host: &str) -> Result<Vec<u8>, String> {
    // Go: openBracketIdx := strings.LastIndex(host, "[")
    match host.rfind('[') {
        Some(0) => {
            // RFC 3986 / RFC 6874 IP-Literal: "[fe80::1]", "[fe80::1%25en0]",
            // "[fe80::1]:80".
            let close = host.rfind(']').ok_or("missing ']' in host")?;
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                return Err(format!("invalid port {} after host", go_quote(colon_port)));
            }
            let unescaped_port = unescape(colon_port, Mode::Host)?;
            let hostname = &host[1..close];
            // RFC 6874: %25 introduces the zone identifier.
            let unescaped_hostname: Vec<u8> = if let Some(z) = hostname.find("%25") {
                let mut v = unescape(&hostname[..z], Mode::Host)?;
                v.extend_from_slice(&unescape(&hostname[z..], Mode::Zone)?);
                v
            } else {
                unescape(hostname, Mode::Host)?
            };
            // Go: netip.ParseAddr, then reject IPv4 (Is4) — brackets are
            // for IPv6 only.
            //
            // DEVIATION (approximation + fail-closed): netip's internal
            // error text is not reproduced, and Rust's Ipv6Addr cannot
            // represent zone suffixes ("fe80::1%en0" parses in Go, errors
            // here). Both deviations only affect the error TEXT and
            // zoned-literal Origins, never a same-host CSRF match.
            let text = std::str::from_utf8(&unescaped_hostname)
                .map_err(|_| format!("invalid host: ParseAddr({}) failed", go_quote("<non-UTF-8>")))?;
            if text.parse::<std::net::Ipv4Addr>().is_ok() {
                return Err("invalid IP-literal".to_string());
            }
            if text.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(format!(
                    "invalid host: ParseAddr({}) failed: not a valid IP-literal",
                    go_quote(text)
                ));
            }
            let mut out = Vec::with_capacity(host.len());
            out.push(b'[');
            out.extend_from_slice(&unescaped_hostname);
            out.push(b']');
            out.extend_from_slice(&unescaped_port);
            Ok(out)
        }
        // Go: openBracketIdx > 0 — a '[' anywhere but the start is invalid.
        Some(_) => Err("invalid IP-literal".to_string()),
        None => {
            // Go: the FIRST colon splits host:port — except for postgres
            // schemes (last colon) and when the urlstrictcolons env knob
            // is "0" (default "1" → strict, so the env branch is dead).
            if let Some(i) = host.find(':') {
                let mut colon_at = i;
                if host.rfind(':') != Some(i) && (scheme == "postgresql" || scheme == "postgres") {
                    colon_at = host.rfind(':').unwrap_or(i);
                }
                let colon_port = &host[colon_at..];
                if !valid_optional_port(colon_port) {
                    return Err(format!("invalid port {} after host", go_quote(colon_port)));
                }
            }
            unescape(host, Mode::Host)
        }
    }
}

/// Go `validOptionalPort` — `port` INCLUDES the leading ':' (Go slices
/// `host[i:]`). Empty is fine; everything after ':' must be ASCII digits.
fn valid_optional_port(port: &str) -> bool {
    valid_optional_port_bytes(port.as_bytes())
}

/// [`valid_optional_port`] over raw bytes (used by [`hostname`], where
/// hosts may be non-UTF-8).
fn valid_optional_port_bytes(port: &[u8]) -> bool {
    if port.is_empty() {
        return true;
    }
    if port[0] != b':' {
        return false;
    }
    port[1..].iter().all(|c| c.is_ascii_digit())
}

/// The `encoding` modes this port needs (Go's `encoding_table.go` modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Host,
    Zone,
    Fragment,
    Path,
    UserPassword,
}

/// Go `unescape(s, mode)` — byte-faithful, including the encodeHost rules:
/// %-escapes may only introduce non-ASCII bytes (first hex digit ≥ 8) or
/// the literal "%25" for RFC 6874 zones; raw ASCII bytes outside the host
/// allowed-set are InvalidHostError.
fn unescape(s: &str, mode: Mode) -> Result<Vec<u8>, String> {
    let b = s.as_bytes();
    // Go: count %, check well-formedness.
    let mut n = 0usize;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                n += 1;
                if i + 2 >= b.len() || !is_hex(b[i + 1]) || !is_hex(b[i + 2]) {
                    let end = (i + 3).min(b.len());
                    return Err(format!("invalid URL escape {}", go_quote(&s[i..end])));
                }
                // RFC 3986: in the host component %-encoding can only be
                // used for non-ASCII bytes — except %25 (RFC 6874 zones).
                if mode == Mode::Host && unhex(b[i + 1]) < 8 && &s[i..i + 3] != "%25" {
                    return Err(format!("invalid URL escape {}", go_quote(&s[i..i + 3])));
                }
                if mode == Mode::Zone {
                    let v = (unhex(b[i + 1]) << 4) | unhex(b[i + 2]);
                    if &s[i..i + 3] != "%25" && v != b' ' && should_escape_host(v) {
                        return Err(format!("invalid URL escape {}", go_quote(&s[i..i + 3])));
                    }
                }
                i += 3;
            }
            b'+' => {
                // hasPlus = mode == encodeQueryComponent — never true here.
                i += 1;
            }
            _ => {
                if (mode == Mode::Host || mode == Mode::Zone)
                    && b[i] < 0x80
                    && should_escape_host(b[i])
                {
                    return Err(format!(
                        "invalid character {} in host name",
                        go_quote(&s[i..i + 1])
                    ));
                }
                i += 1;
            }
        }
    }
    if n == 0 {
        return Ok(b.to_vec());
    }
    // Go: rebuild with escapes decoded; '+' stays '+' outside query mode.
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                out.push((unhex(b[i + 1]) << 4) | unhex(b[i + 2]));
                i += 3;
            }
            _ => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    Ok(out)
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_digit() || (b'A'..=b'F').contains(&c) || (b'a'..=b'f').contains(&c)
}

/// Go `unhex` (precondition: ishex).
fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'A'..=b'F' => c - b'A' + 10,
        _ => c - b'a' + 10,
    }
}

/// Go `shouldEscape(c, encodeHost)` — `table[c]&encodeHost == 0`. The
/// generated table's encodeHost bit is set for alphanumerics plus
/// `! " $ & ' ( ) * + , - . : ; < = [ ] _ ~` (RFC 3986 reg-name:
/// unreserved + sub-delims, plus the extra punctuation Go allows).
fn should_escape_host(c: u8) -> bool {
    !matches!(
        c,
        b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'!' | b'"' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b','
            | b'-' | b'.' | b':' | b';' | b'<' | b'=' | b'>' | b'[' | b']' | b'_' | b'~'
    )
}

/// Go `strconv.Quote` for error texts. Identical to Rust's `{:?}` for
/// printable ASCII (every realistic case); non-printable bytes differ in
/// escape style (Go `\xNN`, Rust `\u{NN}`) — documented deviation that
/// never affects a decision (CSRF surfaces only its own fixed messages).
fn go_quote(s: &str) -> String {
    format!("{s:?}")
}

#[cfg(test)]
mod tests;