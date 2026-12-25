//! Faithful port of Go's `mime.ParseMediaType` and `mime.FormatMediaType`
//! ([mediatype.go](https://github.com/golang/go/blob/go1.26/src/mime/mediatype.go))
//! plus the RFC 1521 grammar helpers
//! ([grammar.go](https://github.com/golang/go/blob/go1.26/src/mime/grammar.go)):
//! consumeToken, consumeValue, consumeMediaParam, checkMediaTypeDisposition,
//! isToken, isTSpecial, needsEncoding, decode2231Enc, percentHexUnescape.
//!
//! Used by the `requireJSON` middleware (docker-agent `pkg/server/security.go`),
//! which rejects anything that is not `application/json` with 415 and
//! normalizes the accepted Content-Type through FormatMediaType.

use std::collections::BTreeMap;
use std::fmt;

/// Go `mime.ParseMediaType` result: the lowercased, trimmed media type
/// and the parameter map (keys lowercased, values case-preserved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMediaType {
    pub mediatype: String,
    pub params: BTreeMap<String, String>,
}

/// Go's six `mime` parse errors, with the exact error texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// "mime: no media type"
    NoMediaType,
    /// "mime: expected slash after first token"
    NoSlashAfterFirstToken,
    /// "mime: expected token after slash"
    NoTokenAfterSlash,
    /// "mime: unexpected content after media subtype"
    UnexpectedContentAfterMediaSubtype,
    /// `mime.ErrInvalidMediaParameter` — "mime: invalid media parameter".
    ///
    /// DEVIATION: Go also returns the parsed media type alongside this
    /// error; [`parse_media_type`] drops it (the only consumer, the
    /// requireJSON middleware, rejects on `err != nil` regardless).
    InvalidMediaParameter,
    /// "mime: duplicate parameter name"
    DuplicateParamName,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            ParseError::NoMediaType => "mime: no media type",
            ParseError::NoSlashAfterFirstToken => "mime: expected slash after first token",
            ParseError::NoTokenAfterSlash => "mime: expected token after slash",
            ParseError::UnexpectedContentAfterMediaSubtype => {
                "mime: unexpected content after media subtype"
            }
            ParseError::InvalidMediaParameter => "mime: invalid media parameter",
            ParseError::DuplicateParamName => "mime: duplicate parameter name",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for ParseError {}

/// Go `mime.ParseMediaType(v)`.
pub fn parse_media_type(v: &str) -> Result<ParsedMediaType, ParseError> {
    // Go: base, _, _ := strings.Cut(v, ";")
    let base = v.split(';').next().unwrap_or(v);
    // Go: strings.TrimSpace(strings.ToLower(base))
    let mediatype = base.trim().to_ascii_lowercase();
    // Go returns ("", nil, err) when the disposition check fails.
    check_media_type_disposition(&mediatype)?;

    let mut params: BTreeMap<String, String> = BTreeMap::new();
    // Go: map of base parameter name -> parameter name -> value, for
    // parameters containing a '*' character (RFC 2231 continuations).
    let mut continuation: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    // Go: v = v[len(base):]
    let mut rest = &v[base.len()..];
    loop {
        rest = trim_left_space(rest);
        if rest.is_empty() {
            break;
        }
        let (key, value, next) = consume_media_param(rest);
        if key.is_empty() {
            // Go: ignore trailing semicolons; otherwise a parse error.
            if next.trim() == ";" {
                break;
            }
            return Err(ParseError::InvalidMediaParameter);
        }
        // Go routes '*' keys into the continuation map; duplicates are
        // rejected only when the values differ.
        if let Some(star) = key.find('*') {
            let entry = continuation
                .entry(key[..star].to_string())
                .or_default();
            if let Some(existing) = entry.get(&key) {
                if *existing != value {
                    return Err(ParseError::DuplicateParamName);
                }
            }
            entry.insert(key, value);
        } else {
            if let Some(existing) = params.get(&key) {
                if *existing != value {
                    return Err(ParseError::DuplicateParamName);
                }
            }
            params.insert(key, value);
        }
        rest = next;
    }

    stitch_continuations(&mut params, &continuation);
    Ok(ParsedMediaType { mediatype, params })
}

/// Go's post-loop stitching of RFC 2231 continuation parameters
/// ("foo*0", "foo*1=", "foo*") into "foo".
fn stitch_continuations(
    params: &mut BTreeMap<String, String>,
    continuation: &BTreeMap<String, BTreeMap<String, String>>,
) {
    for (key, piece_map) in continuation {
        // Single-part form: "key*=<encoded-value>".
        if let Some(v) = piece_map.get(&(key.clone() + "*")) {
            if let Some(decv) = decode_2231_enc(v) {
                params.insert(key.clone(), decv);
            }
            continue;
        }
        let mut buf = String::new();
        let mut valid = false;
        let mut n = 0usize;
        loop {
            let simple_part = format!("{key}*{n}");
            if let Some(v) = piece_map.get(&simple_part) {
                valid = true;
                buf.push_str(v);
                n += 1;
                continue;
            }
            let encoded_part = format!("{simple_part}*");
            let Some(v) = piece_map.get(&encoded_part) else {
                break;
            };
            valid = true;
            if n == 0 {
                if let Some(decv) = decode_2231_enc(v) {
                    buf.push_str(&decv);
                }
            } else {
                // Go ignores the bool here: an invalid escape yields "".
                buf.push_str(&percent_hex_unescape(v).unwrap_or_default());
            }
            n += 1;
        }
        if valid {
            params.insert(key.clone(), buf);
        }
    }
}

/// Go `decode2231Enc`: "charset'lang'value" with charset us-ascii/utf-8.
fn decode_2231_enc(v: &str) -> Option<String> {
    let (charset, rest) = v.split_once('\'')?;
    // Go ignores the language part.
    let (_, ext) = rest.split_once('\'')?;
    match charset.to_ascii_lowercase().as_str() {
        "us-ascii" | "utf-8" => {}
        _ => return None,
    }
    percent_hex_unescape(ext)
}

/// Go `percentHexUnescape`.
///
/// DEVIATION: Go keeps non-UTF-8 decoded bytes in the string; this port
/// converts lossily at the boundary. Real Content-Type parameters are
/// ASCII, so the deviation is unreachable in the requireJSON path.
fn percent_hex_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut percents = 0usize;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        percents += 1;
        if i + 2 >= b.len() || !is_hex(b[i + 1]) || !is_hex(b[i + 2]) {
            return None;
        }
        i += 3;
    }
    if percents == 0 {
        return Some(s.to_string());
    }
    let mut t = Vec::with_capacity(b.len() - 2 * percents);
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            t.push((unhex(b[i + 1]) << 4) | unhex(b[i + 2]));
            i += 3;
        } else {
            t.push(b[i]);
            i += 1;
        }
    }
    Some(String::from_utf8_lossy(&t).into_owned())
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_digit() || (b'A'..=b'F').contains(&c) || (b'a'..=b'f').contains(&c)
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'A'..=b'F' => c - b'A' + 10,
        _ => c - b'a' + 10,
    }
}

/// Go `checkMediaTypeDisposition`.
fn check_media_type_disposition(s: &str) -> Result<(), ParseError> {
    let (typ, rest) = consume_token(s);
    if typ.is_empty() {
        return Err(ParseError::NoMediaType);
    }
    if rest.is_empty() {
        return Ok(());
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return Err(ParseError::NoSlashAfterFirstToken);
    };
    let (subtype, rest) = consume_token(rest);
    if subtype.is_empty() {
        return Err(ParseError::NoTokenAfterSlash);
    }
    if !rest.is_empty() {
        return Err(ParseError::UnexpectedContentAfterMediaSubtype);
    }
    Ok(())
}

/// Go `consumeToken`: RFC 2045 token from the beginning of `v`.
fn consume_token(v: &str) -> (&str, &str) {
    for (i, c) in v.bytes().enumerate() {
        if !is_token_char(c) {
            return (&v[..i], &v[i..]);
        }
    }
    (v, "")
}

/// Go `consumeValue`: a 'token' or a 'quoted-string' (de-quoted).
///
/// Includes the MSIE backslash heuristic: an unnecessary backslash before
/// a tspecial is treated as a literal backslash escape of that tspecial.
/// The remainder is always a slice of the input.
fn consume_value(v: &str) -> (String, &str) {
    if v.is_empty() {
        // Go's bare `return`: zero values; v is "" so rest == v anyway.
        return (String::new(), v);
    }
    let b = v.as_bytes();
    if b[0] != b'"' {
        let (t, r) = consume_token(v);
        return (t.to_string(), r);
    }
    let mut buffer: Vec<u8> = Vec::new();
    let mut i = 1;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            return (String::from_utf8_lossy(&buffer).into_owned(), &v[i + 1..]);
        }
        if c == b'\\' && i + 1 < b.len() && is_t_special(b[i + 1]) {
            buffer.push(b[i + 1]);
            i += 2;
            continue;
        }
        if c == b'\r' || c == b'\n' {
            return (String::new(), v);
        }
        buffer.push(c);
        i += 1;
    }
    // Did not find end quote.
    (String::new(), v)
}

/// Go `consumeMediaParam`: "; key=value" from the beginning of `v`.
fn consume_media_param(v: &str) -> (String, String, &str) {
    let rest = trim_left_space(v);
    let Some(rest) = rest.strip_prefix(';') else {
        return (String::new(), String::new(), v);
    };
    let rest = trim_left_space(rest);
    let (param, rest) = consume_token(rest);
    let param = param.to_ascii_lowercase();
    if param.is_empty() {
        return (String::new(), String::new(), v);
    }
    let rest = trim_left_space(rest);
    let Some(rest) = rest.strip_prefix('=') else {
        return (String::new(), String::new(), v);
    };
    let rest = trim_left_space(rest);
    let (value, rest2) = consume_value(rest);
    if value.is_empty() && rest2 == rest {
        return (String::new(), String::new(), v);
    }
    (param, value, rest2)
}

/// Go `strings.TrimLeftFunc(v, unicode.IsSpace)`.
fn trim_left_space(v: &str) -> &str {
    v.trim_start_matches(char::is_whitespace)
}

/// Go `isToken`: non-empty and every byte a token char.
pub fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_token_char)
}

/// Go `isTokenChar` (grammar.go): alphanumerics plus the punctuation set
/// RFC 1521 allows outside tspecials.
fn is_token_char(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_'
                | b'`' | b'{' | b'|' | b'}' | b'~'
        )
}

/// Go `isTSpecial` (grammar.go): RFC 1521/2045 tspecials.
fn is_t_special(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b':' | b'\\' | b'"' | b'/' | b'['
            | b']' | b'?' | b'='
    )
}

/// Go `needsEncoding` (encodedword.go): any rune outside printable ASCII
/// except tab.
fn needs_encoding(s: &str) -> bool {
    s.chars().any(|c| !(' '..='~').contains(&c) && c != '\t')
}

const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";

/// Go `mime.FormatMediaType(t, param)`: serializes a media type and
/// parameters per RFC 2045/2616. Returns "" on any standard violation
/// (non-token major/subtype/attribute).
///
/// Parameter names and the media type are lowercased; values needing
/// encoding use RFC 2231 `*=utf-8''...` form.
pub fn format_media_type(t: &str, param: &BTreeMap<String, String>) -> String {
    let mut b = String::new();
    match t.split_once('/') {
        None => {
            if !is_token(t) {
                return String::new();
            }
            b.push_str(&t.to_ascii_lowercase());
        }
        Some((major, sub)) => {
            if !is_token(major) || !is_token(sub) {
                return String::new();
            }
            b.push_str(&major.to_ascii_lowercase());
            b.push('/');
            b.push_str(&sub.to_ascii_lowercase());
        }
    }
    // Go iterates slices.Sorted(maps.Keys(param)) — BTreeMap is sorted.
    for (attribute, value) in param {
        b.push(';');
        b.push(' ');
        if !is_token(attribute) {
            return String::new();
        }
        b.push_str(&attribute.to_ascii_lowercase());
        let need_enc = needs_encoding(value);
        if need_enc {
            // RFC 2231 section 4
            b.push('*');
        }
        b.push('=');
        if need_enc {
            // RFC 2231 section 7: escape everything outside
            // attribute-char (US-ASCII except SPACE, CTLs, "*", "'", "%",
            // tspecials). Every byte of a multi-byte char is >= 0x7F and
            // therefore escaped individually, so the segments sliced
            // between escapes are always pure ASCII on char boundaries;
            // `get` is a belt-and-braces guard for that invariant.
            let mut enc = String::from("utf-8''");
            let mut enc_offset = 0usize;
            for (index, ch) in value.bytes().enumerate() {
                if ch <= b' '
                    || ch >= 0x7F
                    || ch == b'*'
                    || ch == b'\''
                    || ch == b'%'
                    || is_t_special(ch)
                {
                    enc.push_str(value.get(enc_offset..index).unwrap_or(""));
                    enc_offset = index + 1;
                    enc.push('%');
                    enc.push(UPPERHEX[(ch >> 4) as usize] as char);
                    enc.push(UPPERHEX[(ch & 0x0F) as usize] as char);
                }
            }
            enc.push_str(value.get(enc_offset..).unwrap_or(""));
            b.push_str(&enc);
            continue;
        }
        if is_token(value) {
            b.push_str(value);
            continue;
        }
        // Quoted string: escape '"' and '\\'. Values reaching this branch
        // are printable ASCII + tab (anything else took the encoded
        // branch), so byte slicing is boundary-safe.
        b.push('"');
        let mut offset = 0usize;
        for (index, ch) in value.bytes().enumerate() {
            if ch == b'"' || ch == b'\\' {
                b.push_str(value.get(offset..index).unwrap_or(""));
                offset = index;
                b.push('\\');
            }
        }
        b.push_str(value.get(offset..).unwrap_or(""));
        b.push('"');
    }
    b
}

#[cfg(test)]
mod tests;