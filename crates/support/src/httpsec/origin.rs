//! Port of `pkg/httpsec/httpsec.go`: `ParseOrigins`, `OriginMatcher`,
//! `validateOrigin`, plus the Go-style `net/url` primitives shared with
//! [`host`](super::host).
//!
//! Go delegates parsing to `net/url`, whose behavior differs from the Rust
//! `url` crate exactly where this port needs fidelity: Go preserves host
//! case for special schemes, accepts ports with no range check (`:99999`),
//! and parses scheme-less input with `scheme == ""` (the `url` crate rejects
//! all three). Scheme/authority/host handling is therefore hand-rolled as a
//! 1:1 mirror of Go's `getScheme`/`parseHost`/`unescape(s, encodeHost)`;
//! every quirk below was verified empirically against the Go implementation
//! (see docs/port/httpsec.md).

use regex::Regex;

/// Holds validated literal origins and compiled origin patterns.
/// Port of Go's `OriginMatcher`.
#[derive(Debug)]
pub struct OriginMatcher {
    literals: Vec<String>,
    patterns: Vec<Regex>,
}

/// Parses a comma-separated list of literal origins and regular expression
/// patterns prefixed with `~`. Port of Go's `ParseOrigins`.
pub fn parse_origins(spec: &str) -> Result<OriginMatcher, String> {
    let mut matcher = OriginMatcher {
        literals: Vec::new(),
        patterns: Vec::new(),
    };
    for raw in spec.split(',') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some(pattern) = entry.strip_prefix('~') {
            let re = Regex::new(pattern)
                .map_err(|err| format!("invalid CORS regex {pattern:?}: {err}"))?;
            matcher.patterns.push(re);
            continue;
        }
        validate_origin(entry)?;
        matcher.literals.push(entry.to_string());
    }
    if matcher.literals.is_empty() && matcher.patterns.is_empty() {
        return Err("no usable CORS origins".to_string());
    }
    Ok(matcher)
}

impl OriginMatcher {
    /// Returns the configured literal origins. Port of Go's `Literals`
    /// (Go clones the slice; this borrows instead).
    pub fn literals(&self) -> &[String] {
        &self.literals
    }

    /// Reports whether the matcher has regular expression patterns.
    /// Port of Go's `HasPatterns`.
    pub fn has_patterns(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// Reports whether origin matches a configured regular expression.
    /// Port of Go's `MatchPattern`.
    pub fn match_pattern(&self, origin: &str) -> bool {
        self.patterns.iter().any(|pattern| pattern.is_match(origin))
    }

    /// Reports whether origin is allowed by any literal origin, the `*`
    /// wildcard, or a configured regular expression. Port of Go's `Match`.
    pub fn matches(&self, origin: &str) -> bool {
        self.literals
            .iter()
            .any(|literal| literal == "*" || literal == origin)
            || self.match_pattern(origin)
    }
}

/// Port of Go's `validateOrigin`. Mirrors Go's error order: `url.Parse`
/// errors (control characters, missing protocol scheme, invalid userinfo,
/// invalid host/port/escape) come first — wrapped in Go's `url.Error` form
/// `parse %q: <err>` — then scheme, host, and finally path/query/fragment.
fn validate_origin(origin: &str) -> Result<(), String> {
    if origin == "*" {
        return Ok(());
    }
    // Go's url.Parse rejects ASCII control bytes anywhere in the URL before
    // parsing (stringContainsCTLByte).
    if origin.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(parse_error(origin, "net/url: invalid control character in URL"));
    }
    let (scheme, rest) = match get_scheme(origin) {
        Err(()) => return Err(parse_error(origin, "missing protocol scheme")),
        Ok(None) => ("", origin),
        Ok(Some((scheme, rest))) => (scheme, rest),
    };
    // url.Parse only parses an authority when "//" follows the scheme;
    // anything else leaves Host empty (Go: opaque/relative form).
    let (host, tail) = match rest.strip_prefix("//") {
        None => ("", ""),
        Some(after) => {
            // The authority ends at the first /, ?, or #; the remainder is
            // path/query/fragment (rejected after scheme and host, as in Go).
            let end = after.find(['/', '?', '#']).unwrap_or(after.len());
            let (authority, tail) = after.split_at(end);
            let host_part = split_userinfo(authority).map_err(|err| parse_error(origin, &err))?;
            parse_host(scheme, host_part).map_err(|err| parse_error(origin, &err))?;
            (host_part, tail)
        }
    };
    // Go lowercases u.Scheme inside url.Parse, so this case-insensitive
    // compare matches `u.Scheme != "http" && u.Scheme != "https"` exactly.
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return Err(format!(
            "invalid CORS origin {origin:?}: scheme must be http or https"
        ));
    }
    if host.is_empty() {
        return Err(format!("invalid CORS origin {origin:?}: missing host"));
    }
    if !tail.is_empty() {
        return Err(format!(
            "invalid CORS origin {origin:?}: must not include path, query, or fragment"
        ));
    }
    Ok(())
}

/// Wraps a `net/url`-level error the way Go's `url.Error` + `validateOrigin`
/// do: `invalid CORS origin %q: parse %q: <url error>`.
fn parse_error(origin: &str, url_err: &str) -> String {
    format!("invalid CORS origin {origin:?}: parse {origin:?}: {url_err}")
}

/// Port of Go's `getScheme`. `Err(())` mirrors Go's "missing protocol
/// scheme" error (input starting with ':'); `Ok(None)` means no valid scheme
/// was found, i.e. Go's `scheme == ""` (which `validateOrigin` then rejects
/// as a scheme error).
pub(crate) fn get_scheme(input: &str) -> Result<Option<(&str, &str)>, ()> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() {
            // Scheme character; keep scanning.
        } else if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok(None);
            }
        } else if c == b':' {
            if i == 0 {
                return Err(());
            }
            return Ok(Some((&input[..i], &input[i + 1..])));
        } else {
            // Invalid character: no valid scheme.
            return Ok(None);
        }
        i += 1;
    }
    Ok(None)
}

/// Splits an authority at the last `@` (Go's `parseAuthority` userinfo
/// split), validating the userinfo. Returns the host part.
pub(crate) fn split_userinfo(authority: &str) -> Result<&str, String> {
    match authority.rfind('@') {
        Some(i) => {
            if !valid_userinfo(&authority[..i]) {
                return Err("net/url: invalid userinfo".to_string());
            }
            Ok(&authority[i + 1..])
        }
        None => Ok(authority),
    }
}

/// Port of Go's `parseHost(scheme, host)`: validates the authority host
/// component and returns the cleaned (percent-unescaped) host bytes. Go
/// hosts are arbitrary bytes, so this returns `Vec<u8>`, not `String`. The
/// scheme matters only for Go's postgres exception (last-colon port split).
pub(crate) fn parse_host(scheme: &str, host: &str) -> Result<Vec<u8>, String> {
    // Go: LastIndex(host, "[") > 0 → invalid IP-literal (a '[' anywhere but
    // the start, including a second one after the opening bracket).
    if host.rfind('[').is_some_and(|i| i > 0) {
        return Err("invalid IP-literal".to_string());
    }
    if let Some(after_open) = host.strip_prefix('[') {
        let close = after_open
            .rfind(']')
            .ok_or_else(|| "missing ']' in host".to_string())?;
        let colon_port = &after_open[close + 1..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {colon_port:?} after host"));
        }
        let hostname = &after_open[..close];
        // Deviation: Go accepts IPv6 zone identifiers ("%25..."); std's
        // Ipv6Addr has no zone support, so bracketed hosts containing '%' are
        // rejected here (stricter; unreachable from browser Origin headers).
        if hostname.contains('%') {
            return Err(format!("invalid host: invalid address {hostname:?}"));
        }
        hostname
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| host_address_error(hostname))?;
        let mut cleaned = Vec::with_capacity(host.len() + 2);
        cleaned.push(b'[');
        cleaned.extend_from_slice(hostname.as_bytes());
        cleaned.push(b']');
        cleaned.extend_from_slice(&unescape_host(colon_port)?);
        return Ok(cleaned);
    }
    // Without brackets, Go validates the port after the FIRST ':' (verified:
    // "1:2:3" reports invalid port ":2:3") and keeps all colons in the host.
    // Exception (Go 1.26 parseHost): postgres schemes split after the LAST
    // ':' so host lists like "h1:1,h2:2" parse (validateOrigin then rejects
    // the scheme).
    if let Some(colon) = host.find(':') {
        let colon_idx = if matches!(scheme, "postgresql" | "postgres") {
            host.rfind(':').unwrap_or(colon)
        } else {
            colon
        };
        let colon_port = &host[colon_idx..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {colon_port:?} after host"));
        }
    }
    unescape_host(host)
}

/// Go: a bracketed host must be valid IPv6; an IPv4 literal ("[127.0.0.1]")
/// reports "invalid IP-literal", anything else "invalid host: <err>".
fn host_address_error(hostname: &str) -> String {
    if hostname.parse::<std::net::Ipv4Addr>().is_ok() {
        "invalid IP-literal".to_string()
    } else {
        format!("invalid host: invalid address {hostname:?}")
    }
}

/// Port of Go's `unescape(s, encodeHost)`. Percent-decodes with the host-mode
/// restrictions, verified against Go:
/// - `%XX` needs two hex digits, else "invalid URL escape";
/// - escapes whose first hex digit is `< 8` (decoding into ASCII) are
///   rejected — Go checks `unhex(s[i+1]) < 8` — with `%25` the sole exempt;
/// - decoded bytes `>= 0x80` pass (Go's host mode allows non-ASCII);
/// - raw bytes `< 0x80` must not be a control char, space, or one of the
///   forbidden host code points `\ ^ ` { | }` DEL (byte sweep verified
///   against Go's encoding table); raw bytes `>= 0x80` pass.
pub(crate) fn unescape_host(s: &str) -> Result<Vec<u8>, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            if bytes[i] < 0x80 && is_forbidden_host_byte(bytes[i]) {
                return Err(invalid_host_char(bytes[i]));
            }
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if i + 2 >= bytes.len()
            || !bytes[i + 1].is_ascii_hexdigit()
            || !bytes[i + 2].is_ascii_hexdigit()
        {
            let end = (i + 3).min(bytes.len());
            return Err(format!("invalid URL escape {:?}", &s[i..end]));
        }
        let first_digit = unhex(bytes[i + 1]);
        let is_pct25 = &s[i..i + 3] == "%25";
        if first_digit < 8 && !is_pct25 {
            return Err(format!("invalid URL escape {:?}", &s[i..i + 3]));
        }
        out.push(first_digit * 16 + unhex(bytes[i + 2]));
        i += 3;
    }
    Ok(out)
}

/// Go's `unhex`: value of a single hex digit (caller validates it first).
fn unhex(c: u8) -> u8 {
    9 * (c >> 6) + (c & 15)
}

/// Raw host bytes Go rejects (`shouldEscape(c, encodeHost)` for c < 0x80,
/// sweep-verified): control chars, space, and `\ ^ ` { | }` DEL.
fn is_forbidden_host_byte(c: u8) -> bool {
    c <= 0x20 || matches!(c, 0x5c | 0x5e | 0x60 | 0x7b..=0x7d | 0x7f)
}

/// Go's `InvalidHostError`: `invalid character <quoted> in host name`.
fn invalid_host_char(c: u8) -> String {
    format!("invalid character {} in host name", quote_byte(c))
}

/// Minimal `strconv.Quote` for a single byte (printable ASCII as-is, common
/// escapes for the whitespace controls, everything else as `\xNN`).
fn quote_byte(c: u8) -> String {
    match c {
        b'"' => "\"\\\"\"".to_string(),
        b'\\' => "\"\\\\\"".to_string(),
        b'\n' => "\"\\n\"".to_string(),
        b'\r' => "\"\\r\"".to_string(),
        b'\t' => "\"\\t\"".to_string(),
        0x20..=0x7e => format!("\"{}\"", c as char),
        _ => format!("\"\\x{c:02x}\""),
    }
}

/// Port of Go's `validOptionalPort`: empty, or ':' followed by digits only —
/// no range check (Go accepts e.g. ":99999", verified).
fn valid_optional_port(colon_port: &str) -> bool {
    let mut bytes = colon_port.bytes();
    match bytes.next() {
        None => true,
        Some(b':') => bytes.all(|b| b.is_ascii_digit()),
        _ => false,
    }
}

/// Port of Go's `validUserinfo`: ASCII letters/digits plus `-._:~!$&'()*+,;=%@`
/// (non-ASCII runes are rejected, as Go's rune loop does).
pub(crate) fn valid_userinfo(userinfo: &str) -> bool {
    userinfo.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '.' | '_' | ':' | '~' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+'
                    | ',' | ';' | '=' | '%' | '@'
            )
    })
}

/// Port of Go's `URL.Hostname` (via `splitHostPort`): strip a valid trailing
/// port, then IPv6 brackets. Consumed by the host module's LoopbackHost
/// predicate (next slice); the allow keeps the lint quiet until then.
#[allow(dead_code)]
pub(crate) fn hostname_of(host: &str) -> &str {
    let mut host = host;
    if let Some(colon) = host.rfind(':') {
        let colon_port = &host[colon..];
        if valid_optional_port(colon_port) {
            host = &host[..colon];
        }
    }
    if host.len() >= 2 && host.starts_with('[') && host.ends_with(']') {
        host = &host[1..host.len() - 1];
    }
    host
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // Go TestParseOrigins (pkg/httpsec/httpsec_test.go) — all 14 cases, 1:1.
    // -----------------------------------------------------------------------

    #[test]
    fn go_literal() {
        let m = parse_origins("https://example.com").unwrap();
        assert_eq!(m.literals(), &["https://example.com"][..]);
        assert!(!m.has_patterns());
        assert!(m.matches("https://example.com"));
        assert!(!m.matches("https://other.com"));
    }

    #[test]
    fn go_literals_with_whitespace() {
        let m = parse_origins(" https://example.com, http://localhost:3000 ").unwrap();
        assert_eq!(
            m.literals(),
            &["https://example.com", "http://localhost:3000"][..]
        );
        assert!(!m.has_patterns());
    }

    #[test]
    fn go_wildcard() {
        let m = parse_origins("*").unwrap();
        assert_eq!(m.literals(), &["*"][..]);
        assert!(m.matches("https://anything.example.com"));
    }

    #[test]
    fn go_pattern() {
        let m = parse_origins("~^https://[a-z]+\\.example\\.com$").unwrap();
        assert!(m.literals().is_empty());
        assert!(m.has_patterns());
        assert!(m.match_pattern("https://app.example.com"));
        assert!(!m.match_pattern("https://example.com"));
    }

    #[test]
    fn go_literal_and_pattern() {
        let m = parse_origins("https://example.com,~^https://[a-z]+\\.example\\.com$").unwrap();
        assert_eq!(m.literals(), &["https://example.com"][..]);
        assert!(m.has_patterns());
        assert!(m.matches("https://example.com"));
        assert!(m.matches("https://app.example.com"));
        assert!(!m.matches("https://other.com"));
    }

    #[test]
    fn go_blank_entries() {
        let m = parse_origins(", , https://example.com, ,").unwrap();
        assert_eq!(m.literals(), &["https://example.com"][..]);
    }

    #[test]
    fn go_empty() {
        assert_eq!(parse_origins(" , ").unwrap_err(), "no usable CORS origins");
    }

    #[test]
    fn go_invalid_pattern() {
        let err = parse_origins("~[").unwrap_err();
        assert!(err.starts_with("invalid CORS regex \"[\": "), "{err}");
    }

    #[test]
    fn go_missing_scheme() {
        let err = parse_origins("example.com").unwrap_err();
        assert!(err.contains("scheme must be http or https"), "{err}");
    }

    #[test]
    fn go_unsupported_scheme() {
        let err = parse_origins("ftp://example.com").unwrap_err();
        assert!(err.contains("scheme must be http or https"), "{err}");
    }

    #[test]
    fn go_missing_host() {
        let err = parse_origins("https:").unwrap_err();
        assert!(err.contains("missing host"), "{err}");
    }

    #[test]
    fn go_path() {
        let err = parse_origins("https://example.com/path").unwrap_err();
        assert!(err.contains("must not include path"), "{err}");
    }

    #[test]
    fn go_query() {
        let err = parse_origins("https://example.com?query=value").unwrap_err();
        assert!(err.contains("must not include path"), "{err}");
    }

    #[test]
    fn go_fragment() {
        let err = parse_origins("https://example.com#fragment").unwrap_err();
        assert!(err.contains("must not include path"), "{err}");
    }

    // -----------------------------------------------------------------------
    // Edge cases beyond the Go table — every expectation verified empirically
    // against Go 1.26.1 (see docs/port/httpsec.md).
    // -----------------------------------------------------------------------

    #[test]
    fn empty_spec() {
        assert_eq!(parse_origins("").unwrap_err(), "no usable CORS origins");
    }

    #[test]
    fn wildcard_with_literals() {
        let m = parse_origins("*,https://example.com").unwrap();
        assert_eq!(m.literals(), &["*", "https://example.com"][..]);
        assert!(m.matches("anything at all"));
        assert!(m.matches("https://example.com"));
    }

    #[test]
    fn bare_tilde_compiles_empty_pattern() {
        // Go: regexp.Compile("") succeeds and matches any origin.
        let m = parse_origins("~").unwrap();
        assert!(m.has_patterns());
        assert!(m.match_pattern("https://anything.example"));
        assert!(m.matches("https://anything.example"));
    }

    #[test]
    fn uppercase_scheme_host_case_preserved() {
        // Go lowercases the scheme in url.Parse but preserves host case; the
        // literal is stored as the raw trimmed entry.
        let m = parse_origins("HTTPS://EXAMPLE.COM").unwrap();
        assert_eq!(m.literals(), &["HTTPS://EXAMPLE.COM"][..]);
        assert!(m.matches("HTTPS://EXAMPLE.COM"));
        // Match is an exact string compare — case matters.
        assert!(!m.matches("https://example.com"));
    }

    #[test]
    fn single_slash_is_missing_host() {
        let err = parse_origins("https:/example.com").unwrap_err();
        assert!(err.contains("missing host"), "{err}");
    }

    #[test]
    fn opaque_form_is_missing_host() {
        let err = parse_origins("https:example.com").unwrap_err();
        assert!(err.contains("missing host"), "{err}");
    }

    #[test]
    fn userinfo_is_allowed_in_origins() {
        // validateOrigin does not reject userinfo (only LoopbackHost does);
        // the literal keeps the raw entry.
        let m = parse_origins("https://user@example.com").unwrap();
        assert_eq!(m.literals(), &["https://user@example.com"][..]);
    }

    #[test]
    fn encoded_at_in_userinfo() {
        // Verified: url.Parse("https://user%40pw@example.com") → OK, user set.
        assert!(parse_origins("https://user%40pw@example.com").is_ok());
    }

    #[test]
    fn invalid_userinfo() {
        let err = parse_origins("https://us er@example.com").unwrap_err();
        assert!(err.contains("net/url: invalid userinfo"), "{err}");
    }

    #[test]
    fn userinfo_with_empty_host() {
        let err = parse_origins("http://user@").unwrap_err();
        assert!(err.contains("missing host"), "{err}");
    }

    #[test]
    fn port_has_no_range_check() {
        // Go's validOptionalPort is digits-only; :99999 and :0 are accepted.
        assert!(parse_origins("https://example.com:99999").is_ok());
        assert!(parse_origins("https://example.com:0").is_ok());
        let m = parse_origins("https://example.com:99999").unwrap();
        assert_eq!(m.literals(), &["https://example.com:99999"][..]);
    }

    #[test]
    fn invalid_port_characters() {
        let err = parse_origins("https://example.com:80x").unwrap_err();
        assert!(err.contains("invalid port \":80x\" after host"), "{err}");
    }

    #[test]
    fn multi_colon_host_uses_first_colon() {
        // Verified against Go: "1:2:3" → invalid port ":2:3" (first colon).
        let err = parse_origins("https://1:2:3").unwrap_err();
        assert!(err.contains("invalid port \":2:3\" after host"), "{err}");
    }

    #[test]
    fn postgres_multi_colon_host_parses_then_fails_scheme() {
        // Go 1.26 parseHost special-cases postgres: the last-colon split lets
        // "h1:1,h2:2" parse; validateOrigin then rejects the scheme.
        let err = parse_origins("postgres://h1:1,h2:2").unwrap_err();
        assert!(err.contains("scheme must be http or https"), "{err}");
    }

    #[test]
    fn non_ascii_hosts() {
        // Percent-escaped and raw non-ASCII hosts are both accepted by Go.
        assert!(parse_origins("https://exa%c3%a9mple.com").is_ok());
        assert!(parse_origins("https://émple.com").is_ok());
        assert!(parse_origins("https://exa%80mple.com").is_ok());
    }

    #[test]
    fn low_byte_escapes_rejected() {
        // unescape(s, encodeHost) rejects escapes decoding into ASCII (first
        // hex digit < 8), %25 the sole exempt (verified in Go source).
        for spec in [
            "https://exa%20mple.com",
            "https://exa%0Ample.com",
            "https://exa%ple.com",
            "https://exa%zzmple.com",
            "https://exa%c",
            "https://exa%",
        ] {
            let err = parse_origins(spec).unwrap_err();
            assert!(err.contains("invalid URL escape"), "{spec} → {err}");
        }
    }

    #[test]
    fn pct25_escape_is_exempt() {
        // "%2541" → "%41", "%25b" → "%b": valid; literal keeps the raw entry.
        let m = parse_origins("https://exa%2541.com").unwrap();
        assert_eq!(m.literals(), &["https://exa%2541.com"][..]);
    }

    #[test]
    fn forbidden_host_bytes_rejected() {
        // Full 0–127 byte sweep verified against Go: the raw host bytes Go's
        // unescape rejects are control chars, space, and \ ^ ` { | } DEL.
        for spec in [
            "https://exa{ple.com",
            "https://exa|ple.com",
            "https://exa\\ple.com",
            "https://exa^ple.com",
            "https://exa`ple.com",
            "https://exa\x7fple.com",
            "https://exa ple.com",
        ] {
            assert!(parse_origins(spec).is_err(), "{spec:?}");
        }
    }

    #[test]
    fn host_special_chars_accepted() {
        // Sweep complements: " < > ] are accepted raw by Go's unescape.
        assert!(parse_origins("https://ex\"<>]ple.com").is_ok());
    }

    #[test]
    fn bracketed_ipv6_hosts() {
        for spec in [
            "https://[::1]",
            "https://[::1]:8080",
            "https://[::ffff:127.0.0.1]:8080",
        ] {
            assert!(parse_origins(spec).is_ok(), "{spec}");
        }
    }

    #[test]
    fn bracketed_ipv4_is_invalid_ip_literal() {
        let err = parse_origins("https://[127.0.0.1]").unwrap_err();
        assert!(err.contains("invalid IP-literal"), "{err}");
    }

    #[test]
    fn bracketed_unclosed() {
        let err = parse_origins("https://[::1").unwrap_err();
        assert!(err.contains("missing ']' in host"), "{err}");
    }

    #[test]
    fn bracket_in_middle_is_invalid_ip_literal() {
        let err = parse_origins("https://exa[mple.com").unwrap_err();
        assert!(err.contains("invalid IP-literal"), "{err}");
    }

    #[test]
    fn bracketed_zone_id_is_rejected_deviation() {
        // DEVIATION (docs/port/httpsec.md): Go accepts "[fe80::1%25en0]"
        // (RFC 6874 zone); std's Ipv6Addr has no zone support, so this port
        // rejects any '%' in bracketed hosts (stricter; browsers never send
        // zone IDs in Origin headers).
        assert!(parse_origins("https://[fe80::1%25en0]").is_err());
    }

    #[test]
    fn control_characters_rejected() {
        // Go's url.Parse rejects ASCII control bytes before parsing.
        let err = parse_origins("https://ex\nample.com").unwrap_err();
        assert!(err.contains("invalid control character in URL"), "{err}");
        assert!(parse_origins("https://exa\x00mple.com").is_err());
    }

    #[test]
    fn leading_colon_is_missing_protocol_scheme() {
        let err = parse_origins("://example.com").unwrap_err();
        assert!(err.contains("missing protocol scheme"), "{err}");
    }

    #[test]
    fn protocol_relative_is_scheme_error() {
        // Go: url.Parse("//example.com") → scheme "", host "example.com"
        // → validateOrigin rejects the (empty) scheme.
        let err = parse_origins("//example.com").unwrap_err();
        assert!(err.contains("scheme must be http or https"), "{err}");
    }

    #[test]
    fn empty_authority_is_missing_host() {
        let err = parse_origins("http://").unwrap_err();
        assert!(err.contains("missing host"), "{err}");
    }

    // -----------------------------------------------------------------------
    // Ported net/url primitives (pub(crate) helpers shared with the host
    // module) — unit-pinned against verified Go behavior.
    // -----------------------------------------------------------------------

    #[test]
    fn get_scheme_table() {
        assert!(matches!(get_scheme("http://x"), Ok(Some(("http", "//x")))));
        // getScheme returns the raw scheme; url.Parse lowercases it later.
        assert!(matches!(get_scheme("HTTPS://x"), Ok(Some(("HTTPS", "//x")))));
        assert!(matches!(get_scheme("example.com"), Ok(None)));
        assert!(matches!(
            get_scheme("https:example.com"),
            Ok(Some(("https", "example.com")))
        ));
        assert!(matches!(get_scheme("://x"), Err(())));
        assert!(matches!(get_scheme("0http://x"), Ok(None))); // digit first
        assert!(matches!(get_scheme("+http://x"), Ok(None))); // '+' first
        assert!(matches!(get_scheme("h ttp://x"), Ok(None))); // space: invalid char
    }

    #[test]
    fn parse_host_table() {
        let ok = |scheme: &str, host: &str, want: &[u8]| {
            assert_eq!(parse_host(scheme, host).unwrap().as_slice(), want, "{scheme} {host}");
        };
        ok("", "example.com", b"example.com");
        ok("http", "LOCALHOST:8080", b"LOCALHOST:8080");
        ok("http", ":8080", b":8080");
        ok("http", "[::1]:8080", b"[::1]:8080");
        ok("http", "exa%c3%a9", b"exa\xc3\xa9");
        ok("postgres", "h1:1,h2:2", b"h1:1,h2:2"); // last-colon split
        let err = parse_host("http", "1:2:3").unwrap_err();
        assert!(err.contains("invalid port \":2:3\" after host"), "{err}");
        let err = parse_host("http", "[127.0.0.1]").unwrap_err();
        assert!(err.contains("invalid IP-literal"), "{err}");
        let err = parse_host("http", "[::1").unwrap_err();
        assert!(err.contains("missing ']' in host"), "{err}");
        let err = parse_host("http", "exa[mple").unwrap_err();
        assert!(err.contains("invalid IP-literal"), "{err}");
    }

    #[test]
    fn unescape_host_table() {
        assert_eq!(unescape_host("%25").unwrap(), b"%"); // %25 exempt → '%'
        assert_eq!(unescape_host("%2541").unwrap(), b"%41"); // → '%' + raw "41"
        assert_eq!(unescape_host("%c3%a9").unwrap(), b"\xc3\xa9");
        assert!(unescape_host("%20").is_err()); // ASCII target, first digit < 8
        assert!(unescape_host("%00").is_err());
        assert!(unescape_host("%").is_err());
        assert!(unescape_host("%zz").is_err());
        assert!(unescape_host("a{b").is_err());
        assert!(unescape_host("a\x7fb").is_err());
    }

    #[test]
    fn valid_optional_port_table() {
        assert!(valid_optional_port(""));
        assert!(valid_optional_port(":8080"));
        assert!(valid_optional_port(":"));
        assert!(valid_optional_port(":99999")); // no range check (verified)
        assert!(!valid_optional_port(":80x"));
        assert!(!valid_optional_port(":-1"));
        assert!(!valid_optional_port("8080")); // must start with ':'
    }

    #[test]
    fn hostname_of_table() {
        // Go's URL.Hostname via splitHostPort: strip a valid trailing port,
        // then IPv6 brackets.
        assert_eq!(hostname_of("localhost:8080"), "localhost");
        assert_eq!(hostname_of("LOCALHOST:"), "LOCALHOST");
        assert_eq!(hostname_of("[::1]:8080"), "::1");
        assert_eq!(hostname_of("[::1]"), "::1");
        assert_eq!(hostname_of("localhost:bad"), "localhost:bad"); // invalid port: keep
        assert_eq!(hostname_of("example.com"), "example.com");
        assert_eq!(hostname_of(""), "");
    }

    #[test]
    fn split_userinfo_table() {
        assert_eq!(split_userinfo("example.com").unwrap(), "example.com");
        assert_eq!(split_userinfo("user@example.com").unwrap(), "example.com");
        // Split at the LAST '@'; %40 is not a raw '@'.
        assert_eq!(split_userinfo("user%40pw@example.com").unwrap(), "example.com");
        assert_eq!(split_userinfo("user@pw@example.com").unwrap(), "example.com");
        assert!(split_userinfo("us er@example.com").is_err());
        assert!(!valid_userinfo("us er"));
        assert!(valid_userinfo("user%40pw"));
        assert!(valid_userinfo("-._:~!$&'()*+,;=%@"));
        assert!(!valid_userinfo("üser")); // non-ASCII rejected (Go rune loop)
    }
}