//! Test matrix for the `net/url` port. Every expectation below was
//! verified empirically against go1.26.1 `url.Parse` (scratch program)
//! and against the Go source in /usr/local/go/src/net/url.

use super::*;

fn ok_bytes(s: &str) -> Vec<u8> {
    parse_host_bytes(s).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn ok_host(s: &str) -> Vec<u8> {
    ok_bytes(s)
}

fn err_text(s: &str) -> String {
    parse_host_bytes(s)
        .map(|h| panic!("{s:?} should fail to parse, got host {:?}", String::from_utf8_lossy(&h)))
        .unwrap_err()
        .to_string()
}

#[test]
fn hosts_and_authorities() {
    // Fragment / query cuts happen before authority parsing.
    assert_eq!(ok_host("http://x#f"), b"x");
    assert_eq!(ok_host("http://x#"), b"x");
    assert_eq!(ok_host("http://x?"), b"x");
    assert_eq!(ok_host("http://x?q#f"), b"x");
    assert_eq!(ok_host("http://x/p?q#f"), b"x");
    // IPv6 literal with port.
    assert_eq!(ok_host("http://[::1]:8080"), b"[::1]:8080");
    // Userinfo stripped at the LAST '@'.
    assert_eq!(ok_host("http://user:pw@x"), b"x");
    assert_eq!(ok_host("http://user:p@ss@x"), b"x");
    assert_eq!(ok_host("http://us%40er@x"), b"x");
    assert_eq!(ok_host("http://user@:80"), b":80");
    assert_eq!(ok_host("http://@x"), b"x");
    // Scheme-less authority.
    assert_eq!(ok_host("//localhost:8080/x"), b"localhost:8080");
    // Host case preserved; port kept; empty port kept.
    assert_eq!(ok_host("https://EXAMPLE.com:443/p"), b"EXAMPLE.com:443");
    assert_eq!(ok_host("http://host:99999"), b"host:99999");
    assert_eq!(ok_host("http://host:"), b"host:");
    assert_eq!(ok_host("http://:8080"), b":8080");
    // Empty / asterisk / no-host forms.
    assert_eq!(ok_host(""), b"");
    assert_eq!(ok_host("*"), b"");
    assert_eq!(ok_host("null"), b"");
    assert_eq!(ok_host("x/y"), b"");
    assert_eq!(ok_host("http:///x"), b"");
    assert_eq!(ok_host("///x"), b"");
    // Opaque URLs (scheme, no "//") never carry a host.
    assert_eq!(ok_host("x:80"), b"");
    assert_eq!(ok_host("mailto:someone@example.com"), b"");
    // Space in the PATH is fine; only host chars are checked.
    assert_eq!(ok_host("http://x/a b"), b"x");
}

#[test]
fn host_percent_escapes() {
    // %25 is the RFC 6874 escape hatch; everything else must decode to
    // non-ASCII (first hex digit >= 8).
    assert_eq!(ok_host("http://x%2541"), b"x%41");
    assert_eq!(ok_host("http://x%25"), b"x%");
    assert_eq!(ok_host("http://ex%C3%A2mple"), "exâmple".as_bytes());
    assert_eq!(ok_host("http://x%C3%80y"), "xÀy".as_bytes());
    // Non-UTF-8 hosts are byte-faithful through parse_host_bytes…
    assert_eq!(ok_host("http://x%80"), b"x\x80");
    assert_eq!(ok_host("http://x%FF"), b"x\xff");
    // …and the String wrapper fails closed on them (documented deviation).
    assert!(parse_host("http://x%80").is_err());
    assert!(parse_host("http://x%FF").is_err());
    // UTF-8 hosts pass through the String wrapper.
    assert_eq!(parse_host("http://ex%C3%A2mple").unwrap(), "exâmple");
}

#[test]
fn invalid_escapes_rejected() {
    // First hex digit < 8 (ASCII byte) may not be %-encoded in a host.
    assert_eq!(
        err_text("http://x%41"),
        "parse \"http://x%41\": invalid URL escape \"%41\""
    );
    assert_eq!(err_text("http://x%0a"), "parse \"http://x%0a\": invalid URL escape \"%0a\"");
    assert_eq!(err_text("http://x%09"), "parse \"http://x%09\": invalid URL escape \"%09\"");
    assert_eq!(err_text("http://x%7f"), "parse \"http://x%7f\": invalid URL escape \"%7f\"");
    assert_eq!(
        err_text("http://ex%20mple"),
        "parse \"http://ex%20mple\": invalid URL escape \"%20\""
    );
    // Malformed escapes.
    assert_eq!(err_text("http://x%zz"), "parse \"http://x%zz\": invalid URL escape \"%zz\"");
    assert_eq!(err_text("http://x%2"), "parse \"http://x%2\": invalid URL escape \"%2\"");
    assert_eq!(err_text("http://x%"), "parse \"http://x%\": invalid URL escape \"%\"");
    assert_eq!(
        err_text("http://x%25%34%31"),
        "parse \"http://x%25%34%31\": invalid URL escape \"%34\""
    );
    // Path and fragment escapes are checked too (encodePath/encodeFragment
    // reject only malformed escapes).
    assert_eq!(
        err_text("http://x/%zz"),
        "parse \"http://x/%zz\": invalid URL escape \"%zz\""
    );
    // Fragment errors wrap the FULL rawURL (Go wraps setFragment errors
    // with rawURL, parse errors with the fragment-cut u).
    assert_eq!(
        err_text("http://x#%zz"),
        "parse \"http://x#%zz\": invalid URL escape \"%zz\""
    );
}

#[test]
fn invalid_host_characters_rejected() {
    assert_eq!(
        err_text("http://exa mple"),
        "parse \"http://exa mple\": invalid character \" \" in host name"
    );
    assert_eq!(
        err_text("http://x y"),
        "parse \"http://x y\": invalid character \" \" in host name"
    );
}

#[test]
fn invalid_ports_rejected() {
    assert_eq!(
        err_text("http://x:80:90"),
        "parse \"http://x:80:90\": invalid port \":80:90\" after host"
    );
    assert_eq!(
        err_text("http://host:notaport"),
        "parse \"http://host:notaport\": invalid port \":notaport\" after host"
    );
    // Bracketed hosts validate the port too.
    assert_eq!(
        err_text("http://[::1]:80:90"),
        "parse \"http://[::1]:80:90\": invalid port \":80:90\" after host"
    );
    // postgres schemes split at the LAST colon (Go's non-RFC exception).
    assert_eq!(
        err_text("postgresql://a:b:c"),
        "parse \"postgresql://a:b:c\": invalid port \":c\" after host"
    );
}

#[test]
fn ip_literal_rules() {
    // '[' at a non-zero position is always invalid.
    assert_eq!(err_text("http://a[b"), "parse \"http://a[b\": invalid IP-literal");
    // Unclosed bracket.
    assert_eq!(err_text("http://[::1"), "parse \"http://[::1\": missing ']' in host");
    // IPv4 in brackets is rejected (netip Is4).
    assert_eq!(err_text("http://[1.2.3.4]"), "parse \"http://[1.2.3.4]\": invalid IP-literal");
    // Not an address at all — error TEXT is an approximation of netip's
    // (documented deviation); the decision (reject) is faithful.
    let t = err_text("http://[v1.x]");
    assert!(t.starts_with("parse \"http://[v1.x]\": invalid host:"), "{t}");
    // DEVIATION (fail-closed): RFC 6874 zone identifiers parse in Go
    // (netip) but not in Rust's Ipv6Addr; the port rejects them.
    assert!(parse_host_bytes("http://[fe80::1%25en0]").is_err());
}

#[test]
fn scheme_and_relative_rules() {
    // Colon at index 0.
    assert_eq!(
        err_text("://invalid"),
        "parse \"://invalid\": missing protocol scheme"
    );
    // Relative reference with a colon in the first path segment.
    assert_eq!(
        err_text("1abc:def"),
        "parse \"1abc:def\": first path segment in URL cannot contain colon"
    );
    // Control characters.
    assert_eq!(
        err_text("\tx"),
        "parse \"\tx\": net/url: invalid control character in URL"
    );
    // Scheme is lowercased by the port (parse_url exposes it).
    let parsed = parse_url("HTTP://X").unwrap();
    assert_eq!(parsed.scheme, "http");
    assert_eq!(ok_host("HTTP://X"), b"X");
}

#[test]
fn userinfo_validation() {
    assert_eq!(
        err_text("http://user na@x"),
        "parse \"http://user na@x\": net/url: invalid userinfo"
    );
}

#[test]
fn hostname_strips_port_and_brackets() {
    // Go url.URL.Hostname over the LoopbackHost test matrix hosts.
    assert_eq!(hostname(b"[::1]:8080"), b"::1");
    assert_eq!(hostname(b"[::1]"), b"::1");
    assert_eq!(hostname(b"[::ffff:127.0.0.1]:8080"), b"::ffff:127.0.0.1");
    assert_eq!(hostname(b"localhost:8080"), b"localhost");
    assert_eq!(hostname(b"localhost"), b"localhost");
    // Invalid port: colon is NOT stripped (RFC 3986 numeric ports only).
    assert_eq!(hostname(b"localhost:bad-port"), b"localhost:bad-port");
    assert_eq!(hostname(b"127.0.0.1:8080"), b"127.0.0.1");
}

#[test]
fn userinfo_presence_for_loopback_host() {
    let with_user = parse_host_with_userinfo("http://u@x").unwrap();
    assert_eq!(with_user.host, b"x");
    assert_eq!(with_user.userinfo.as_deref(), Some("u"));
    let without = parse_host_with_userinfo("http://x").unwrap();
    assert_eq!(without.host, b"x");
    assert_eq!(without.userinfo, None);
    // Last '@' wins; the earlier part stays in userinfo.
    let two_at = parse_host_with_userinfo("//a@b@c").unwrap();
    assert_eq!(two_at.host, b"c");
    assert_eq!(two_at.userinfo.as_deref(), Some("a@b"));
}

#[test]
fn parse_url_for_trusted_origin_validation() {
    // The AddTrustedOrigin surface: scheme + host required, path/query/
    // fragment forbidden.
    let good = parse_url("https://app.example").unwrap();
    assert_eq!(good, ParsedUrl {
        scheme: "https".into(),
        host_empty: false,
        path_empty: true,
        raw_query_empty: true,
        fragment_empty: true,
    });
    // Userinfo does not count as path.
    assert!(!parse_url("http://u@x").unwrap().host_empty);
    // Path / query / fragment each disqualify.
    assert!(!parse_url("http://x/").unwrap().path_empty);
    assert!(!parse_url("http://x?q").unwrap().raw_query_empty);
    assert!(!parse_url("http://x#f").unwrap().fragment_empty);
    // Scheme-less and host-less origins.
    assert!(parse_url("x").unwrap().scheme.is_empty());
    assert!(parse_url("mailto:a@b").unwrap().host_empty);
    // Fragment escapes still validated.
    assert!(parse_url("http://x#%zz").is_err());
}