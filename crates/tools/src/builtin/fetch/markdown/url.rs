//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/converter/url.go`
//! (`defaultAssembleAbsoluteURL`, `ParseAndEncodeQuery`, `percentEncodingReplacer`)
//! plus the subset of Go's `net/url` (`Parse`, `URL.String`, `QueryEscape`,
//! `QueryUnescape`, `shouldEscape`) that it relies on.
//!
//! Fidelity notes:
//!
//! - The frozen Rust API exposes no `WithDomain`, so the domain is always `""`;
//!   `parseBaseDomain("")` is nil and `ResolveReference` never runs. Only the
//!   "assemble without base domain" behavior is ported.
//! - `shouldEscape` reproduces Go 1.26's canonical rules (the ones the
//!   generated `encoding_table` is built from), per encoding mode.
//! - `parseHost`'s IPv6 branch validates the hostname with
//!   `netip.ParseAddr`, which has no stdlib equivalent here; bracketed hosts
//!   are accepted without IP validation instead. This only widens the set of
//!   otherwise-rejected malformed URLs.
//! - The `urlstrictcolons` godebug is unset by default, so a host with
//!   multiple colons errors out (port taken at the *first* colon), matching
//!   the default Go behavior.

/// `converter.percentEncodingReplacer`.
fn percent_encoding_replacer(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '[' => out.push_str("%5B"),
            ']' => out.push_str("%5D"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            _ => out.push(ch),
        }
    }
    out
}

/// Go `converter.Context.AssembleAbsoluteURL` with the default function and
/// an empty domain (the frozen API never provides one).
pub fn assemble_absolute_url(tag_name: &str, raw_url: &str) -> String {
    let _ = tag_name; // `defaultAssembleAbsoluteURL` ignores the tag name too.
    default_assemble_absolute_url(raw_url)
}

/// Go `defaultAssembleAbsoluteURL` with `domain == ""`.
fn default_assemble_absolute_url(raw_url: &str) -> String {
    let raw_url = raw_url.trim();

    if raw_url == "#" {
        // Golangs url.Parse does not seem to distinguish between
        // no fragment and an empty fragment.
        return "#".to_string();
    }

    // Increase the chance that the url will be parsed.
    let raw_url = raw_url.replace('\n', "%0A").replace('\t', "%09");

    let Ok(mut u) = url_parse(&raw_url) else {
        // We can't do anything with this url because it is invalid.
        return percent_encoding_replacer(&raw_url);
    };

    if u.scheme == "data" {
        // This is a data uri (for example an inline base64 image).
        return percent_encoding_replacer(&raw_url);
    }

    // The default Query().Encode() encodes the query parameters "sorted by
    // key". Instead we want to keep the original order, but still encode
    // the parameters.
    u.raw_query = parse_and_encode_query(&u.raw_query);

    // For better compatibility (especially in regards to mailto links),
    // instead of encoding a space with a "+" we use "%20" to prevent
    // e.g. the email reading "Hi+Johannes" instead of "Hi Johannes".
    u.raw_query = u.raw_query.replace('+', "%20");

    percent_encoding_replacer(&u.string())
}

// ---------------------------------------------------------------------------
// converter/url.go — ParseAndEncodeQuery
// ---------------------------------------------------------------------------

/// Go `decodeAndEncode`.
fn decode_and_encode(original: &str) -> String {
    match query_unescape(original) {
        None => original.to_string(),
        Some(bytes) => query_escape(&bytes),
    }
}

/// Go `ParseAndEncodeQuery`.
fn parse_and_encode_query(raw_query: &str) -> String {
    if raw_query.is_empty() {
        return String::new();
    }

    let raw_parts: Vec<&str> = raw_query.split('&').collect();
    let mut encoded_parts: Vec<String> = Vec::with_capacity(raw_parts.len());

    for part in raw_parts {
        // strings.SplitN(part, "=", 2)
        let mut splitted = part.splitn(2, '=');
        let key = splitted.next().unwrap_or("");
        let value = splitted.next();

        match value {
            None => {
                // A: Just the key.
                encoded_parts.push(decode_and_encode(key));
            }
            Some("") => {
                // B: The key and the equal sign.
                encoded_parts.push(format!("{}=", decode_and_encode(key)));
            }
            Some(v) => {
                // C: The key and the equal sign and the value.
                encoded_parts.push(format!(
                    "{}={}",
                    decode_and_encode(key),
                    decode_and_encode(v)
                ));
            }
        }
    }

    encoded_parts.join("&")
}

// ---------------------------------------------------------------------------
// net/url — encoding modes and shouldEscape
// ---------------------------------------------------------------------------

/// Go `net/url` `encoding` modes (only the ones this port uses).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Path,
    /// Unused by the frozen plugin set; kept for `net/url` model completeness.
    #[allow(dead_code)]
    PathSegment,
    Host,
    Zone,
    UserPassword,
    QueryComponent,
    Fragment,
}

/// Go `shouldEscape` (the canonical rules the generated encoding table is
/// built from). `true` means the byte must be percent-encoded.
fn should_escape(c: u8, mode: Mode) -> bool {
    // §2.3 Unreserved characters (alphanumerics).
    if c.is_ascii_alphanumeric() {
        return false;
    }

    if mode == Mode::Host || mode == Mode::Zone {
        // §3.2.2 Host allows sub-delims as part of reg-name, plus : [ ] < >.
        if matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        ) {
            return false;
        }
    }

    match c {
        // §2.3 Unreserved characters (mark).
        b'-' | b'_' | b'.' | b'~' => return false,

        // §2.2 Reserved characters (reserved).
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            return match mode {
                Mode::Path => c == b'?',
                Mode::PathSegment => c == b'/' || c == b';' || c == b',' || c == b'?',
                Mode::UserPassword => c == b'@' || c == b'/' || c == b'?' || c == b':',
                Mode::QueryComponent => true,
                Mode::Fragment => false,
                Mode::Host | Mode::Zone => true,
            };
        }

        _ => {}
    }

    if mode == Mode::Fragment {
        // RFC 3986 §2.2 sub-delims subset that fragment never escapes.
        if matches!(c, b'!' | b'(' | b')' | b'*') {
            return false;
        }
    }

    // Everything else must be escaped.
    true
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn un_hex(c: u8) -> u8 {
    9 * (c >> 6) + (c & 15)
}

// ---------------------------------------------------------------------------
// net/url — unescape / escape
// ---------------------------------------------------------------------------

/// Go `unescape`, byte-exact (Go strings are byte sequences). `Err` mirrors
/// Go's `EscapeError`.
fn unescape_bytes(s: &str, mode: Mode) -> Result<Vec<u8>, ()> {
    let bytes = s.as_bytes();

    // Count %, check that they're well-formed.
    let mut n = 0usize;
    let mut has_plus = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                n += 1;
                if i + 2 >= bytes.len() || !is_hex(bytes[i + 1]) || !is_hex(bytes[i + 2]) {
                    return Err(());
                }
                if mode == Mode::Host && un_hex(bytes[i + 1]) < 8 && &s[i..i + 3] != "%25" {
                    return Err(());
                }
                if mode == Mode::Zone {
                    let v = un_hex(bytes[i + 1]) << 4 | un_hex(bytes[i + 2]);
                    if &s[i..i + 3] != "%25" && v != b' ' && should_escape(v, Mode::Host) {
                        return Err(());
                    }
                }
                i += 3;
            }
            b'+' => {
                has_plus = mode == Mode::QueryComponent;
                i += 1;
            }
            _ => {
                if (mode == Mode::Host || mode == Mode::Zone)
                    && bytes[i] < 0x80
                    && should_escape(bytes[i], mode)
                {
                    return Err(());
                }
                i += 1;
            }
        }
    }

    if n == 0 && !has_plus {
        return Ok(bytes.to_vec());
    }

    let unescaped_plus_sign = if mode == Mode::QueryComponent {
        b' '
    } else {
        b'+'
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                out.push(un_hex(bytes[i + 1]) << 4 | un_hex(bytes[i + 2]));
                i += 3;
            }
            b'+' => {
                out.push(unescaped_plus_sign);
                i += 1;
            }
            _ => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// `unescape_bytes` plus UTF-8 validation, for the URL string fields.
///
/// Inputs to `url_parse` always come from the HTML parser, which yields
/// valid UTF-8, so percent-decoded path/fragment/host values are valid UTF-8
/// for every input that reaches here; a hypothetical non-UTF-8 decode fails
/// the parse, and the caller's percent-encoding-replacer fallback produces
/// the same output Go's re-escaping would.
fn unescape(s: &str, mode: Mode) -> Result<String, ()> {
    unescape_bytes(s, mode).and_then(|b| String::from_utf8(b).map_err(|_| ()))
}

/// Go `escape`. The result is always ASCII (either copied unreserved bytes or
/// `%XX` triples).
fn escape(s: &[u8], mode: Mode) -> String {
    let mut space_count = 0usize;
    let mut hex_count = 0usize;
    for &c in s {
        if should_escape(c, mode) {
            if c == b' ' && mode == Mode::QueryComponent {
                space_count += 1;
            } else {
                hex_count += 1;
            }
        }
    }

    if space_count == 0 && hex_count == 0 {
        return String::from_utf8(s.to_vec()).expect("input is valid UTF-8");
    }

    const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";

    let mut out = Vec::with_capacity(s.len() + 2 * hex_count);
    for &c in s {
        if c == b' ' && mode == Mode::QueryComponent {
            out.push(b'+');
        } else if should_escape(c, mode) {
            out.push(b'%');
            out.push(UPPERHEX[(c >> 4) as usize]);
            out.push(UPPERHEX[(c & 15) as usize]);
        } else {
            out.push(c);
        }
    }
    String::from_utf8(out).expect("percent-encoding only produces ASCII")
}

/// Go `url.QueryUnescape`.
fn query_unescape(s: &str) -> Option<Vec<u8>> {
    unescape_bytes(s, Mode::QueryComponent).ok()
}

/// Go `url.QueryEscape`.
fn query_escape(s: &[u8]) -> String {
    escape(s, Mode::QueryComponent)
}

/// Go `validEncoded`.
fn valid_encoded(s: &str, mode: Mode) -> bool {
    for &c in s.as_bytes() {
        // RFC 3986, Appendix A. pchar = unreserved / pct-encoded / sub-delims / ":" / "@".
        match c {
            b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':'
            | b'@' | b'[' | b']' | b'%' => continue,
            _ => {
                if should_escape(c, mode) {
                    return false;
                }
            }
        }
    }
    true
}

// ---------------------------------------------------------------------------
// net/url — URL struct, Parse, String
// ---------------------------------------------------------------------------

/// Go `*url.Userinfo`.
#[derive(Debug, Clone)]
struct Userinfo {
    username: String,
    password: String,
    password_set: bool,
}

impl Userinfo {
    /// Go `(*Userinfo).String`.
    fn string(&self) -> String {
        let mut s = escape(self.username.as_bytes(), Mode::UserPassword);
        if self.password_set {
            s.push(':');
            s.push_str(&escape(self.password.as_bytes(), Mode::UserPassword));
        }
        s
    }
}

/// A port of Go's `url.URL` (fields used by `Parse`/`String`).
#[derive(Debug, Clone, Default)]
struct Url {
    scheme: String,
    opaque: String,
    user: Option<Userinfo>,
    host: String,
    path: String,
    raw_path: String,
    raw_query: String,
    force_query: bool,
    fragment: String,
    raw_fragment: String,
    omit_host: bool,
}

/// Go `stringContainsCTLByte`.
fn string_contains_ctl_byte(s: &str) -> bool {
    s.bytes().any(|b| b < b' ' || b == 0x7f)
}

/// Go `getScheme`. `Err` mirrors "missing protocol scheme".
fn get_scheme(raw_url: &str) -> Result<(String, &str), ()> {
    let bytes = raw_url.as_bytes();
    for (i, &c) in bytes.iter().enumerate() {
        if c.is_ascii_alphabetic() {
            // do nothing
        } else if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok((String::new(), raw_url));
            }
        } else if c == b':' {
            if i == 0 {
                return Err(());
            }
            return Ok((raw_url[..i].to_string(), &raw_url[i + 1..]));
        } else {
            // Invalid character, so there is no valid scheme.
            return Ok((String::new(), raw_url));
        }
    }
    Ok((String::new(), raw_url))
}

/// Go `validOptionalPort`.
fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    port[1..].bytes().all(|b| b.is_ascii_digit()) && port.starts_with(':')
}

/// Go `validUserinfo`.
fn valid_userinfo(s: &str) -> bool {
    for r in s.chars() {
        if r.is_ascii_alphanumeric() {
            continue;
        }
        match r {
            '-' | '.' | '_' | ':' | '~' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ','
            | ';' | '=' | '%' | '@' => continue,
            _ => return false,
        }
    }
    true
}

/// Go `parseHost` (minus the `netip.ParseAddr` IPv6 validation — see module docs).
fn parse_host(scheme: &str, host: &str) -> Result<String, ()> {
    if let Some(open_bracket_idx) = host.rfind('[') {
        if open_bracket_idx > 0 {
            return Err(()); // "invalid IP-literal"
        }
        // open_bracket_idx == 0: IP-literal.
        let close_bracket_idx = host.rfind(']').ok_or(())?;
        let colon_port = &host[close_bracket_idx + 1..];
        if !valid_optional_port(colon_port) {
            return Err(());
        }
        let unescaped_colon_port = unescape(colon_port, Mode::Host)?;
        // Go validates the hostname as an IPv6 address here; skipped (see docs).
        let hostname = &host[open_bracket_idx + 1..close_bracket_idx];
        let _ = scheme;
        let unescaped_hostname = unescape(hostname, Mode::Host)?;
        return Ok(format!("[{unescaped_hostname}]{unescaped_colon_port}"));
    }

    if let Some(i) = host.find(':') {
        let last_colon = host.rfind(':').unwrap_or(i);
        let mut i = i;
        if last_colon != i && (scheme == "postgresql" || scheme == "postgres") {
            i = last_colon;
        }
        // The `urlstrictcolons` godebug is unset by default, so a host
        // with multiple colons keeps the first colon and fails port
        // validation below.
        let colon_port = &host[i..];
        if !valid_optional_port(colon_port) {
            return Err(());
        }
    }

    unescape(host, Mode::Host)
}

/// Go `parseAuthority`.
fn parse_authority(scheme: &str, authority: &str) -> Result<(Option<Userinfo>, String), ()> {
    let i = match authority.rfind('@') {
        None => {
            let host = parse_host(scheme, authority)?;
            return Ok((None, host));
        }
        Some(i) => i,
    };
    let host = parse_host(scheme, &authority[i + 1..])?;
    let userinfo = &authority[..i];
    if !valid_userinfo(userinfo) {
        return Err(());
    }
    if !userinfo.contains(':') {
        let username = unescape(userinfo, Mode::UserPassword)?;
        return Ok((
            Some(Userinfo {
                username,
                password: String::new(),
                password_set: false,
            }),
            host,
        ));
    }
    let mut parts = userinfo.splitn(2, ':');
    let username = unescape(parts.next().unwrap_or(""), Mode::UserPassword)?;
    let password = unescape(parts.next().unwrap_or(""), Mode::UserPassword)?;
    Ok((
        Some(Userinfo {
            username,
            password,
            password_set: true,
        }),
        host,
    ))
}

impl Url {
    /// Go `(*URL).setPath`.
    pub fn set_path(&mut self, p: &str) -> Result<(), ()> {
        let path = unescape(p, Mode::Path)?;
        self.raw_path = if escape(path.as_bytes(), Mode::Path) == p {
            String::new()
        } else {
            p.to_string()
        };
        self.path = path;
        Ok(())
    }

    /// Go `(*URL).setFragment`.
    pub fn set_fragment(&mut self, f: &str) -> Result<(), ()> {
        let frag = unescape(f, Mode::Fragment)?;
        self.raw_fragment = if escape(frag.as_bytes(), Mode::Fragment) == f {
            String::new()
        } else {
            f.to_string()
        };
        self.fragment = frag;
        Ok(())
    }

    /// Go `(*URL).EscapedPath`.
    pub fn escaped_path(&self) -> String {
        if !self.raw_path.is_empty() && valid_encoded(&self.raw_path, Mode::Path) {
            if let Ok(p) = unescape(&self.raw_path, Mode::Path) {
                if p == self.path {
                    return self.raw_path.clone();
                }
            }
        }
        if self.path == "*" {
            return "*".to_string(); // don't escape (Issue 11202)
        }
        escape(self.path.as_bytes(), Mode::Path)
    }

    /// Go `(*URL).EscapedFragment`.
    pub fn escaped_fragment(&self) -> String {
        if !self.raw_fragment.is_empty() && valid_encoded(&self.raw_fragment, Mode::Fragment) {
            if let Ok(f) = unescape(&self.raw_fragment, Mode::Fragment) {
                if f == self.fragment {
                    return self.raw_fragment.clone();
                }
            }
        }
        escape(self.fragment.as_bytes(), Mode::Fragment)
    }

    /// Go `(*URL).String`.
    fn string(&self) -> String {
        let mut buf = String::new();

        if !self.scheme.is_empty() {
            buf.push_str(&self.scheme);
            buf.push(':');
        }
        if !self.opaque.is_empty() {
            buf.push_str(&self.opaque);
        } else {
            if !self.scheme.is_empty() || !self.host.is_empty() || self.user.is_some() {
                if self.omit_host && self.host.is_empty() && self.user.is_none() {
                    // omit empty host
                } else {
                    if !self.host.is_empty() || !self.path.is_empty() || self.user.is_some() {
                        buf.push_str("//");
                    }
                    if let Some(ui) = &self.user {
                        buf.push_str(&ui.string());
                        buf.push('@');
                    }
                    if !self.host.is_empty() {
                        buf.push_str(&escape(self.host.as_bytes(), Mode::Host));
                    }
                }
            }
            let path = self.escaped_path();
            if !path.is_empty() && !path.starts_with('/') && !self.host.is_empty() {
                buf.push('/');
            }
            if buf.is_empty() {
                // RFC 3986 §4.2: a first path segment containing ":" must be
                // preceded by a dot-segment.
                let segment = path.split('/').next().unwrap_or("");
                if segment.contains(':') {
                    buf.push_str("./");
                }
            }
            buf.push_str(&path);
        }
        if self.force_query || !self.raw_query.is_empty() {
            buf.push('?');
            buf.push_str(&self.raw_query);
        }
        if !self.fragment.is_empty() {
            buf.push('#');
            buf.push_str(&self.escaped_fragment());
        }
        buf
    }
}

/// Go `parse` (viaRequest = false).
fn parse_via_parse(raw_url: &str) -> Result<Url, ()> {
    if string_contains_ctl_byte(raw_url) {
        return Err(());
    }

    let mut url = Url::default();

    if raw_url == "*" {
        url.path = "*".to_string();
        return Ok(url);
    }

    // Split off possible leading "http:", "mailto:", etc.
    let (scheme, mut rest) = get_scheme(raw_url)?;
    url.scheme = scheme.to_lowercase();

    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        url.force_query = true;
        rest = &rest[..rest.len() - 1];
    } else if let Some(idx) = rest.find('?') {
        url.raw_query = rest[idx + 1..].to_string();
        rest = &rest[..idx];
    }

    if !rest.starts_with('/') {
        if !url.scheme.is_empty() {
            // We consider rootless paths per RFC 3986 as opaque.
            url.opaque = rest.to_string();
            return Ok(url);
        }
        // RFC 3986, §3.3: the first path segment of a relative reference
        // cannot contain a colon.
        let segment = rest.split('/').next().unwrap_or("");
        if segment.contains(':') {
            return Err(());
        }
    }

    let has_authority_prefix =
        rest.starts_with("//") && (!url.scheme.is_empty() || !rest.starts_with("///"));
    if has_authority_prefix {
        let after_prefix = &rest[2..];
        let (authority, rest_after) = match after_prefix.find('/') {
            Some(i) => (&after_prefix[..i], &after_prefix[i..]),
            None => (after_prefix, ""),
        };
        let (user, host) = parse_authority(&url.scheme, authority)?;
        url.user = user;
        url.host = host;
        rest = rest_after;
    } else if !url.scheme.is_empty() && rest.starts_with('/') {
        // OmitHost is set when rawURL has an empty host (authority).
        url.omit_host = true;
    }

    url.set_path(rest)?;
    Ok(url)
}

/// Go `url.Parse`.
fn url_parse(raw_url: &str) -> Result<Url, ()> {
    let (before, frag) = match raw_url.find('#') {
        Some(i) => (&raw_url[..i], &raw_url[i + 1..]),
        None => (raw_url, ""),
    };
    let mut url = parse_via_parse(before)?;
    if frag.is_empty() {
        return Ok(url);
    }
    url.set_fragment(frag)?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gt_url_shapes() {
        // Shapes verified against the Go oracle (fetchgt/ground_truth.txt).
        assert_eq!(assemble_absolute_url("a", ""), "");
        assert_eq!(assemble_absolute_url("a", "#"), "#");
        assert_eq!(assemble_absolute_url("a", "#frag"), "#frag");
        assert_eq!(assemble_absolute_url("a", "/a(b)"), "/a%28b%29");
        assert_eq!(assemble_absolute_url("a", "/rel"), "/rel");
        assert_eq!(assemble_absolute_url("a", "?q=1"), "?q=1");
        assert_eq!(
            assemble_absolute_url("a", "https://example.com/p?x=1&y=2"),
            "https://example.com/p?x=1&y=2"
        );
        assert_eq!(
            assemble_absolute_url("a", "javascript:alert(1)"),
            "javascript:alert%281%29"
        );
        assert_eq!(assemble_absolute_url("a", "mailto:a@b.c"), "mailto:a@b.c");
        assert_eq!(
            assemble_absolute_url("a", "data:text/plain,hi"),
            "data:text/plain,hi"
        );
    }
}
