//! Port of the Go stdlib `mime` media-type parser/formatter
//! (`mime/mediatype.go`, `mime/grammar.go`, plus the percent/hex helpers of
//! `mime/encodedword.go`) — the subset Go's `pkg/promptattach` uses through
//! `mime.ParseMediaType` and `mime.FormatMediaType`.
//!
//! Hand-rolled rather than the `mime` crate: Go accepts a bare-token media
//! type (`"text"`), trims surrounding whitespace, and rejects `"image/"`,
//! `"foo="` (empty value) and `"text/plain;;"`, while the crate diverges on
//! several of these — promptattach's error categories depend on Go's exact
//! dispositions. Go's `params` is a map (random iteration order); this port
//! keeps insertion order and [`format_media_type`] sorts names like Go's
//! `slices.Sorted(maps.Keys(param))`, so output is identical.

use std::borrow::Cow;
use std::collections::BTreeMap;

use thiserror::Error;

/// Go `mime` package sentinel errors; wording mirrors the Go source so
/// wrapped messages read like Go's `fmt.Errorf("%w: %w", …)` output.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MediaTypeError {
    /// Go `errNoMediaType`.
    #[error("mime: no media type")]
    NoMediaType,
    /// Go `errNoSlashAfterFirstToken`.
    #[error("mime: expected slash after first token")]
    NoSlashAfterFirstToken,
    /// Go `errNoTokenAfterSlash`.
    #[error("mime: expected token after slash")]
    NoTokenAfterSlash,
    /// Go `errUnexpectedContentAfterMediaSubtype`.
    #[error("mime: unexpected content after media subtype")]
    UnexpectedContentAfterMediaSubtype,
    /// Go `ErrInvalidMediaParameter`.
    #[error("mime: invalid media parameter")]
    InvalidMediaParameter,
    /// Go `errDuplicateParamName`.
    #[error("mime: duplicate parameter name")]
    DuplicateParamName,
}

/// Go `mime.ParseMediaType`: parses a media type value with optional
/// parameters. Returns the lowercased, trimmed media-type essence and the
/// parameters (lowercased names, case-preserved values).
pub fn parse_media_type(v: &str) -> Result<(String, Vec<(String, String)>), MediaTypeError> {
    // Go: base, _, _ := strings.Cut(v, ";")
    let base_len = v.find(';').unwrap_or(v.len());
    // Go: mediatype = strings.TrimSpace(strings.ToLower(base))
    let media_type = v[..base_len].trim().to_ascii_lowercase();

    check_media_type_disposition(&media_type)?;

    let mut params: Vec<(String, String)> = Vec::new();
    // Go: lazily initialized map of base parameter name -> piece key -> value
    // for parameters whose name contains a '*'.
    let mut continuation: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();

    // Go: v = v[len(base):]
    let mut rest = &v[base_len..];
    loop {
        rest = rest.trim_start_matches(char::is_whitespace);
        if rest.is_empty() {
            break;
        }
        // Go: key, value, rest := consumeMediaParam(v). On failure it returns
        // ("", "", v) and the caller distinguishes a trailing ";" from junk.
        let (param, leftover) = consume_media_param(rest);
        let Some((key, value)) = param else {
            if rest.trim() == ";" {
                // Ignore trailing semicolons. Not an error.
                break;
            }
            return Err(MediaTypeError::InvalidMediaParameter);
        };
        // Go routes '*' names into the continuation map; the RFC 2231
        // stitching happens after the loop.
        let duplicate = if let Some((base, _)) = key.split_once('*') {
            let pieces = continuation.entry(base.to_string()).or_default();
            match pieces.get(&key) {
                Some(existing) => existing != &value,
                None => {
                    pieces.insert(key.clone(), value.clone());
                    false
                }
            }
        } else {
            match params.iter().find(|(name, _)| *name == key) {
                Some((_, existing)) => existing != &value,
                None => {
                    params.push((key.clone(), value.clone()));
                    false
                }
            }
        };
        if duplicate {
            // Duplicate parameter names are incorrect, but equal ones are
            // allowed.
            return Err(MediaTypeError::DuplicateParamName);
        }
        rest = leftover;
    }

    stitch_continuations(&mut params, continuation);
    Ok((media_type, params))
}

/// Go's post-loop stitching: joins RFC 2231 continuation parts
/// (`foo*0`, `foo*1`, `foo*`) into single parameters. Go iterates the
/// continuation map in random order; each key writes a distinct parameter,
/// so the BTreeMap order here cannot change the result.
fn stitch_continuations(
    params: &mut Vec<(String, String)>,
    continuation: BTreeMap<String, BTreeMap<String, String>>,
) {
    for (key, piece_map) in continuation {
        let single_part_key = format!("{key}*");
        if let Some(v) = piece_map.get(&single_part_key) {
            if let Some(decoded) = decode2231_enc(v) {
                set_param(params, key, decoded);
            }
            continue;
        }

        let mut buf = String::new();
        let mut valid = false;
        for n in 0.. {
            let simple_part = format!("{key}*{n}");
            if let Some(v) = piece_map.get(&simple_part) {
                valid = true;
                buf.push_str(v);
                continue;
            }
            let encoded_part = format!("{simple_part}*");
            let Some(v) = piece_map.get(&encoded_part) else {
                break;
            };
            valid = true;
            if n == 0 {
                if let Some(decoded) = decode2231_enc(v) {
                    buf.push_str(&decoded);
                }
            } else {
                if let Some(decoded) = percent_hex_unescape(v) {
                    buf.push_str(&decoded);
                }
            }
        }
        if valid {
            set_param(params, key, buf);
        }
    }
}

/// Go `params[key] = value`: a map assignment overwrites, so a plain `foo`
/// parameter followed by a `foo*` continuation is replaced by the stitched
/// value (Go: "foo=a;foo*=utf-8''b" -> foo=b).
fn set_param(params: &mut Vec<(String, String)>, key: String, value: String) {
    if let Some((_, slot)) = params.iter_mut().find(|(name, _)| *name == key) {
        *slot = value;
    } else {
        params.push((key, value));
    }
}

/// Go `checkMediaTypeDisposition`.
fn check_media_type_disposition(s: &str) -> Result<(), MediaTypeError> {
    let (typ, rest) = consume_token(s);
    if typ.is_empty() {
        return Err(MediaTypeError::NoMediaType);
    }
    if rest.is_empty() {
        return Ok(());
    }
    let Some(after_slash) = rest.strip_prefix('/') else {
        return Err(MediaTypeError::NoSlashAfterFirstToken);
    };
    let (subtype, rest) = consume_token(after_slash);
    if subtype.is_empty() {
        return Err(MediaTypeError::NoTokenAfterSlash);
    }
    if !rest.is_empty() {
        return Err(MediaTypeError::UnexpectedContentAfterMediaSubtype);
    }
    Ok(())
}

/// Go `consumeToken`: the longest run of token chars at the front of `v`,
/// plus the remainder.
fn consume_token(v: &str) -> (&str, &str) {
    let end = v.bytes().position(|c| !is_token_char(c)).unwrap_or(v.len());
    v.split_at(end)
}

/// Go `consumeValue`: a "value" is a token or a quoted-string; returns the
/// de-quoted value and the remainder. On failure Go returns `("", v)` —
/// the caller detects it as `value.is_empty() && rest == input`.
fn consume_value(v: &str) -> (Cow<'_, str>, &str) {
    if v.is_empty() {
        return (Cow::Borrowed(""), "");
    }
    if !v.starts_with('"') {
        let (token, rest) = consume_token(v);
        return (Cow::Borrowed(token), rest);
    }

    // quoted-string
    let bytes = v.as_bytes();
    let mut buffer = String::new();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            return (Cow::Owned(buffer), &v[i + 1..]);
        }
        // When MSIE sends a full file path it does not escape backslashes;
        // an unnecessary backslash before a tspecial is treated as a literal
        // (Go's comment).
        if bytes[i] == b'\\' && i + 1 < bytes.len() && is_t_special(bytes[i + 1]) {
            // tspecials are ASCII, so the byte is a valid char.
            buffer.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        if bytes[i] == b'\r' || bytes[i] == b'\n' {
            return (Cow::Borrowed(""), v);
        }
        // i is always a char boundary: quotes, backslashes and tspecials are
        // ASCII and the input &str is valid UTF-8.
        match v[i..].chars().next() {
            Some(ch) => {
                buffer.push(ch);
                i += ch.len_utf8();
            }
            // Unreachable: i < len and i is a boundary.
            None => return (Cow::Borrowed(""), v),
        }
    }
    // Did not find end quote.
    (Cow::Borrowed(""), v)
}

/// Go `consumeMediaParam`: consumes one `;name=value` parameter from the
/// front of `v`. Returns `((key, value), rest)` on success; `(None, v)` on
/// failure — the caller decides between a trailing ";" and a parse error.
fn consume_media_param(v: &str) -> (Option<(String, String)>, &str) {
    let rest = v.trim_start_matches(char::is_whitespace);
    let Some(after_semi) = rest.strip_prefix(';') else {
        return (None, v);
    };
    let after_semi = after_semi.trim_start_matches(char::is_whitespace);
    let (param, rest) = consume_token(after_semi);
    // Go: param = strings.ToLower(param)
    let param = param.to_ascii_lowercase();
    if param.is_empty() {
        return (None, v);
    }
    let rest = rest.trim_start_matches(char::is_whitespace);
    let Some(after_eq) = rest.strip_prefix('=') else {
        return (None, v);
    };
    let after_eq = after_eq.trim_start_matches(char::is_whitespace);
    let (value, rest2) = consume_value(after_eq);
    if value.is_empty() && rest2 == after_eq {
        // The value consumed nothing: "foo=" or an unterminated quote.
        return (None, v);
    }
    (Some((param, value.into_owned())), rest2)
}

/// Go `decode2231Enc`: decodes an RFC 2231 `charset'language'value` string.
/// The language part is ignored, like Go's TODO.
fn decode2231_enc(v: &str) -> Option<String> {
    let (charset, rest) = v.split_once('\'')?;
    let (_language, ext_other_vals) = rest.split_once('\'')?;
    match charset.to_ascii_lowercase().as_str() {
        "us-ascii" | "utf-8" => {}
        // Empty or unsupported encoding.
        _ => return None,
    }
    percent_hex_unescape(ext_other_vals)
}

/// Go `mime.percentHexUnescape` (the mime package's own copy): validates and
/// decodes `%XX` sequences. `None` on a malformed or truncated escape, or —
/// a deviation Go cannot hit — when the decoded bytes are not valid UTF-8.
fn percent_hex_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut percents = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        percents += 1;
        if i + 2 >= bytes.len() || !is_hex(bytes[i + 1]) || !is_hex(bytes[i + 2]) {
            return None;
        }
        i += 3;
    }
    if percents == 0 {
        return Some(s.to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() - 2 * percents);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(un_hex(bytes[i + 1]) << 4 | un_hex(bytes[i + 2]));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn un_hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        // Callers validate with is_hex first.
        _ => c - b'A' + 10,
    }
}

/// Go `mime.FormatMediaType`: serializes a media type and parameters per RFC
/// 2045/2616 — lowercased type and parameter names, parameter names sorted,
/// RFC 2231 encoding for values that need it, quoting otherwise. Returns the
/// empty string when any argument violates the standard.
pub fn format_media_type(t: &str, params: &[(String, String)]) -> String {
    let mut out = String::new();
    match t.split_once('/') {
        None => {
            if !is_token(t) {
                return String::new();
            }
            out.push_str(&t.to_ascii_lowercase());
        }
        Some((major, sub)) => {
            if !is_token(major) || !is_token(sub) {
                return String::new();
            }
            out.push_str(&major.to_ascii_lowercase());
            out.push('/');
            out.push_str(&sub.to_ascii_lowercase());
        }
    }

    // Go: slices.Sorted(maps.Keys(param)).
    let mut sorted: Vec<&(String, String)> = params.iter().collect();
    sorted.sort_unstable_by_key(|(name, _)| name.as_str());

    for (attribute, value) in sorted {
        out.push(';');
        out.push(' ');
        if !is_token(attribute) {
            return String::new();
        }
        out.push_str(&attribute.to_ascii_lowercase());

        let need_enc = needs_encoding(value);
        if need_enc {
            // RFC 2231 section 4.
            out.push('*');
        }
        out.push('=');

        if need_enc {
            out.push_str("utf-8''");
            // RFC 2231 section 7: attribute-char is any US-ASCII CHAR except
            // SPACE, CTLs, "*", "'", "%", or tspecials. Go encodes byte by
            // byte; a non-ASCII rune violates on every one of its bytes, so
            // encoding rune by rune (each violating rune's UTF-8 bytes) is
            // equivalent and keeps every slice on a char boundary.
            for ch in value.chars() {
                // is_t_special only sees ch < 0x7F: the earlier conditions
                // already caught every non-ASCII rune.
                let violates = ch <= ' '
                    || ch >= '\u{7F}'
                    || ch == '*'
                    || ch == '\''
                    || ch == '%'
                    || is_t_special(ch as u8);
                if violates {
                    for byte in ch.encode_utf8(&mut [0u8; 4]).as_bytes() {
                        out.push('%');
                        out.push(UPPER_HEX[(byte >> 4) as usize] as char);
                        out.push(UPPER_HEX[(byte & 0x0F) as usize] as char);
                    }
                } else {
                    out.push(ch);
                }
            }
            continue;
        }

        if is_token(value) {
            out.push_str(value);
            continue;
        }

        out.push('"');
        let mut offset = 0;
        for (index, ch) in value.bytes().enumerate() {
            if ch == b'"' || ch == b'\\' {
                out.push_str(&value[offset..index]);
                // Go sets offset to index, not index+1: the escape
                // backslash is re-emitted by the next chunk.
                offset = index;
                out.push('\\');
            }
        }
        out.push_str(&value[offset..]);
        out.push('"');
    }
    out
}

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Go `isTokenChar` (RFC 1521/2045 token charset).
fn is_token_char(c: u8) -> bool {
    matches!(
        c,
        b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'!' | b'#' | b'$' | b'%' | b'&' | b'\''
            | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'{' | b'|' | b'}' | b'~'
    )
}

/// Go `isToken`.
fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_token_char)
}

/// Go `isTSpecial` (RFC 1521/2045 tspecials).
fn is_t_special(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')'
            | b'<'
            | b'>'
            | b'@'
            | b','
            | b';'
            | b':'
            | b'\\'
            | b'"'
            | b'/'
            | b'['
            | b']'
            | b'?'
            | b'='
    )
}

/// Go `mime.needsEncoding` (encodedword.go): any rune outside printable
/// ASCII other than tab. Go ranges over runes; so does this port.
fn needs_encoding(s: &str) -> bool {
    s.chars().any(|c| !(' '..='~').contains(&c) && c != '\t')
}

#[cfg(test)]
mod tests {
    // Go's stdlib mime package owns these tests; promptattach_test.go covers
    // the parser only through DecodeDataURI/Document. These pin the Go
    // semantics the port relies on (verified against Go 1.24 directly).
    use super::*;

    #[test]
    fn parse_media_type_cases() {
        type Case = (
            &'static str,
            &'static str,
            &'static [(&'static str, &'static str)],
        );
        // (input, want essence, want params in format order).
        let cases: [Case; 16] = [
            ("text/plain", "text/plain", &[]),
            ("text", "text", &[]),
            ("audio/*", "audio/*", &[]),
            (" text/plain ", "text/plain", &[]),
            (
                "Text/PLAIN;CHARSET=UTF-8",
                "text/plain",
                &[("charset", "UTF-8")],
            ),
            (
                "text/plain;charset=utf-8",
                "text/plain",
                &[("charset", "utf-8")],
            ),
            (
                "text/plain;charset=\"utf-8\"",
                "text/plain",
                &[("charset", "utf-8")],
            ),
            (
                "text/plain ; charset = utf-8",
                "text/plain",
                &[("charset", "utf-8")],
            ),
            (
                "text/plain;charset=utf-8;boundary=x",
                "text/plain",
                // Insertion order; only format_media_type sorts.
                &[("charset", "utf-8"), ("boundary", "x")],
            ),
            ("text/plain; ", "text/plain", &[]),
            (
                "text/plain;foo=bar;foo=bar",
                "text/plain",
                &[("foo", "bar")],
            ),
            (
                "text/plain;foo*=utf-8''a%20b",
                "text/plain",
                &[("foo", "a b")],
            ),
            ("text/plain;foo*0=a;foo*1=b", "text/plain", &[("foo", "ab")]),
            // A continuation replaces the plain parameter (Go map overwrite).
            (
                "text/plain;foo=a;foo*=utf-8''b",
                "text/plain",
                &[("foo", "b")],
            ),
            ("text/plain;foo=\"a\\,b\"", "text/plain", &[("foo", "a,b")]),
            (
                "text/plain;foo=\"a\\qb\"",
                "text/plain",
                &[("foo", "a\\qb")],
            ),
        ];
        for (input, want_type, want_params) in cases {
            let (got_type, got_params) =
                parse_media_type(input).unwrap_or_else(|e| panic!("{input:?}: {e}"));
            assert_eq!(got_type, want_type, "{input:?}");
            let got_params: Vec<(&str, &str)> = got_params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            assert_eq!(got_params, want_params, "{input:?}");
        }
    }

    #[test]
    fn parse_media_type_rejects() {
        let cases = [
            ("", MediaTypeError::NoMediaType),
            ("image/", MediaTypeError::NoTokenAfterSlash),
            ("text/plain;foo=", MediaTypeError::InvalidMediaParameter),
            ("text/plain;foo", MediaTypeError::InvalidMediaParameter),
            ("text/plain;;", MediaTypeError::InvalidMediaParameter),
            (
                "text/plain;foo=bar;foo=baz",
                MediaTypeError::DuplicateParamName,
            ),
        ];
        for (input, want) in cases {
            let err = parse_media_type(input).expect_err(input);
            assert_eq!(err, want, "{input:?}");
        }
    }

    #[test]
    fn format_media_type_cases() {
        let param = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let cases = [
            ("text/plain", &[][..], "text/plain"),
            ("text", &[][..], "text"),
            (
                "Text/Plain",
                &param(&[("charset", "UTF-8")]),
                "text/plain; charset=UTF-8",
            ),
            (
                "text/plain",
                &param(&[("foo", "bar baz")]),
                "text/plain; foo=\"bar baz\"",
            ),
            (
                "text/plain",
                &param(&[("foo", "café")]),
                "text/plain; foo*=utf-8''caf%C3%A9",
            ),
            // Names sorted, values keep case.
            (
                "audio/mpeg",
                &param(&[("zzz", "a b"), ("aaa", "tok")]),
                "audio/mpeg; aaa=tok; zzz=\"a b\"",
            ),
            ("", &[][..], ""),
            ("fo o", &[][..], ""),
            ("text/plain", &param(&[("fo o", "x")]), ""),
            (
                "text/plain",
                &param(&[("foo", "a\"b"), ("bar", "c\\d")]),
                "text/plain; bar=\"c\\\\d\"; foo=\"a\\\"b\"",
            ),
        ];
        for (t, params, want) in cases {
            assert_eq!(format_media_type(t, params), want, "{t:?}");
        }
    }
}
