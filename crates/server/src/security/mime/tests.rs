//! Test matrix for the mime port. The rejection/acceptance cases come
//! 1:1 from docker-agent `pkg/server/security_test.go`
//! TestServerJSONContentType; the parser edge cases come from
//! /usr/local/go/src/mime/mediatype.go semantics.

use super::*;

fn parse_ok(v: &str) -> ParsedMediaType {
    parse_media_type(v).unwrap_or_else(|e| panic!("{v:?}: {e}"))
}

fn parse_err(v: &str) -> ParseError {
    parse_media_type(v)
        .map(|p| panic!("{v:?} should fail to parse, got {:?}", p.mediatype))
        .unwrap_err()
}

/// The docker-agent JSON matrix: everything that must NOT pass
/// requireJSON (err != nil || mediatype != "application/json").
#[test]
fn json_matrix_rejections() {
    // "text/plain", "text/plain;charset=UTF-8",
    // "application/x-www-form-urlencoded",
    // "multipart/form-data; boundary=abc", "application/jsonp"
    // parse fine but are not application/json.
    for v in [
        "text/plain",
        "text/plain;charset=UTF-8",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=abc",
        "application/jsonp",
    ] {
        let p = parse_ok(v);
        assert_ne!(p.mediatype, "application/json", "{v:?}");
    }
    // "application/json; invalid" — parameter parse error.
    assert_eq!(
        parse_err("application/json; invalid"),
        ParseError::InvalidMediaParameter
    );
    assert_eq!(
        ParseError::InvalidMediaParameter.to_string(),
        "mime: invalid media parameter"
    );
    // "" — no media type at all.
    assert_eq!(parse_err(""), ParseError::NoMediaType);
    assert_eq!(ParseError::NoMediaType.to_string(), "mime: no media type");
}

/// The docker-agent JSON matrix: everything that MUST pass requireJSON.
#[test]
fn json_matrix_acceptances() {
    let p = parse_ok("application/json");
    assert_eq!(p.mediatype, "application/json");
    assert!(p.params.is_empty());

    let p = parse_ok("application/json; charset=utf-8");
    assert_eq!(p.mediatype, "application/json");
    assert_eq!(p.params.get("charset").map(String::as_str), Some("utf-8"));

    // Echo's binder matches case-sensitively; ParseMediaType lowercases.
    let p = parse_ok("Application/JSON");
    assert_eq!(p.mediatype, "application/json");
    assert!(p.params.is_empty());
}

#[test]
fn disposition_check_errors() {
    // consumeToken stops at the first non-token char.
    assert_eq!(parse_err("(x)"), ParseError::NoMediaType);
    // Token, then non-'/' remainder.
    assert_eq!(parse_err("application json"), ParseError::NoSlashAfterFirstToken);
    assert_eq!(
        ParseError::NoSlashAfterFirstToken.to_string(),
        "mime: expected slash after first token"
    );
    // Slash, then nothing token-like.
    assert_eq!(parse_err("application/"), ParseError::NoTokenAfterSlash);
    assert_eq!(
        ParseError::NoTokenAfterSlash.to_string(),
        "mime: expected token after slash"
    );
    // Token after subtype plus trailing junk.
    assert_eq!(
        parse_err("application/json extra"),
        ParseError::UnexpectedContentAfterMediaSubtype
    );
    assert_eq!(
        ParseError::UnexpectedContentAfterMediaSubtype.to_string(),
        "mime: unexpected content after media subtype"
    );
    // A bare token (no slash) is a valid disposition.
    assert_eq!(parse_ok("application").mediatype, "application");
    // Trailing semicolon after a valid type is ignored (Go: break).
    assert_eq!(parse_ok("application/json;").mediatype, "application/json");
    // Two semicolons: the second param fails and the remainder does not
    // trim to exactly ";" → parse error (Go: TrimSpace("; ;") != ";").
    assert_eq!(
        parse_err("application/json; ;"),
        ParseError::InvalidMediaParameter
    );
}

#[test]
fn param_parsing_basics() {
    // Keys lowercased, values case-preserved.
    let p = parse_ok("application/json; CharSet=UTF-8");
    assert_eq!(p.params.get("charset").map(String::as_str), Some("UTF-8"));
    // Whitespace around ';' and '=' is trimmed.
    let p = parse_ok("application/json ;  charset = utf-8 ");
    assert_eq!(p.params.get("charset").map(String::as_str), Some("utf-8"));
    // Quoted values are de-quoted.
    let p = parse_ok("application/json; charset=\"utf-8\"");
    assert_eq!(p.params.get("charset").map(String::as_str), Some("utf-8"));
    // MSIE heuristic: backslash before a NON-tspecial stays literal.
    let p = parse_ok(r#"application/json; charset="C:\dev""#);
    assert_eq!(p.params.get("charset").map(String::as_str), Some("C:\\dev"));
    // Backslash before a tspecial collapses (MSIE file paths).
    let p = parse_ok(r#"application/json; x="a\/b""#);
    assert_eq!(p.params.get("x").map(String::as_str), Some("a/b"));
}

#[test]
fn duplicate_params() {
    // Equal duplicates are allowed (Go: `exists && v != value`).
    let p = parse_ok("application/json; charset=utf-8; charset=utf-8");
    assert_eq!(p.params.get("charset").map(String::as_str), Some("utf-8"));
    // Unequal duplicates are rejected.
    assert_eq!(
        parse_err("application/json; charset=utf-8; charset=iso-8859-1"),
        ParseError::DuplicateParamName
    );
    assert_eq!(
        ParseError::DuplicateParamName.to_string(),
        "mime: duplicate parameter name"
    );
}

#[test]
fn rfc2231_continuations() {
    // Single-part form: filename*=utf-8''na%C3%AFve → filename=naïve.
    let p = parse_ok("application/json; filename*=utf-8''na%C3%AFve");
    assert_eq!(p.params.get("filename").map(String::as_str), Some("naïve"));
    // Multi-part form: filename*0=x; filename*1*=y → xy.
    let p = parse_ok("application/json; filename*0=x; filename*1*=y");
    assert_eq!(p.params.get("filename").map(String::as_str), Some("xy"));
    // Unsupported charset: the continuation is dropped, not stored.
    let p = parse_ok("application/json; filename*=bogus''x");
    assert!(!p.params.contains_key("filename"));
    // Malformed escape in the single-part form: dropped.
    let p = parse_ok("application/json; filename*=utf-8''%zz");
    assert!(!p.params.contains_key("filename"));
    // Simple parts stay RAW (Go writes them un-decoded); only '*'-suffixed
    // parts are percent-decoded.
    let p = parse_ok("application/json; filename*0=a%20b; filename*1=c");
    assert_eq!(p.params.get("filename").map(String::as_str), Some("a%20bc"));
    let p = parse_ok("application/json; filename*0=a; filename*1*=%21b");
    assert_eq!(p.params.get("filename").map(String::as_str), Some("a!b"));
}

#[test]
fn format_media_type_roundtrips() {
    // The requireJSON path: accepted types are re-serialized.
    assert_eq!(
        format_media_type("application/json", &BTreeMap::new()),
        "application/json"
    );
    let mut params = BTreeMap::new();
    params.insert("charset".to_string(), "utf-8".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        "application/json; charset=utf-8"
    );
    // Lowercased media type and attribute names.
    let mut params = BTreeMap::new();
    params.insert("CharSet".to_string(), "UTF-8".to_string());
    assert_eq!(format_media_type("Application/JSON", &params), "application/json; charset=UTF-8");
    // Sorted parameter keys (Go: slices.Sorted).
    let mut params = BTreeMap::new();
    params.insert("z".to_string(), "1".to_string());
    params.insert("a".to_string(), "2".to_string());
    assert_eq!(format_media_type("application/json", &params), "application/json; a=2; z=1");
    // Token without slash is lowercased as-is.
    assert_eq!(format_media_type("Application", &BTreeMap::new()), "application");
}

#[test]
fn format_media_type_violations() {
    // Non-token subtype → "".
    assert_eq!(format_media_type("application/x y", &BTreeMap::new()), "");
    // More than one slash → "" (subtype "x/y" is not a token).
    assert_eq!(format_media_type("a/b/c", &BTreeMap::new()), "");
    // Non-token attribute → "".
    let mut params = BTreeMap::new();
    params.insert("a b".to_string(), "c".to_string());
    assert_eq!(format_media_type("application/json", &params), "");
}

#[test]
fn format_media_type_value_encodings() {
    // Token value: written raw.
    let mut params = BTreeMap::new();
    params.insert("charset".to_string(), "utf-8".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        "application/json; charset=utf-8"
    );
    // Space does NOT trigger needsEncoding (0x20 is not < ' '); it is not
    // a token char either → quoted form.
    let mut params = BTreeMap::new();
    params.insert("x".to_string(), "a b".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        r#"application/json; x="a b""#
    );
    // A control byte triggers RFC 2231 utf-8'' percent-encoding.
    let mut params = BTreeMap::new();
    params.insert("x".to_string(), "a\u{1}b".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        "application/json; x*=utf-8''a%01b"
    );
    // Non-ASCII value forces the encoded form too.
    let mut params = BTreeMap::new();
    params.insert("x".to_string(), "ü".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        "application/json; x*=utf-8''%C3%BC"
    );
    // Quoted value: '"' and '\\' escaped, everything else raw.
    let mut params = BTreeMap::new();
    params.insert("x".to_string(), "a\"b\\c".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        r#"application/json; x="a\"b\\c""#
    );
    // Tab alone does not force encoding (needsEncoding excludes '\t'),
    // and tab is not a token char → quoted form.
    let mut params = BTreeMap::new();
    params.insert("x".to_string(), "a\tb".to_string());
    assert_eq!(
        format_media_type("application/json", &params),
        "application/json; x=\"a\tb\""
    );
}

#[test]
fn percent_hex_unescape_rules() {
    assert_eq!(percent_hex_unescape("na%C3%AFve").unwrap(), "naïve");
    // No percents: returned unchanged.
    assert_eq!(percent_hex_unescape("plain").unwrap(), "plain");
    // Malformed escapes fail.
    assert!(percent_hex_unescape("%zz").is_none());
    assert!(percent_hex_unescape("%2").is_none());
    assert!(percent_hex_unescape("abc%").is_none());
}

#[test]
fn decode_2231_enc_rules() {
    assert_eq!(
        decode_2231_enc("utf-8''a%20b").as_deref(),
        Some("a b")
    );
    assert_eq!(decode_2231_enc("us-ascii''x").as_deref(), Some("x"));
    // Case-insensitive charset.
    assert_eq!(decode_2231_enc("UTF-8''x").as_deref(), Some("x"));
    // Missing quotes / unknown charset / empty charset → None.
    assert!(decode_2231_enc("utf-8x").is_none());
    assert!(decode_2231_enc("bogus''x").is_none());
    assert!(decode_2231_enc("''x").is_none());
}