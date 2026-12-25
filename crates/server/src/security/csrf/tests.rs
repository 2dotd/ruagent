//! Test matrix for the CSRF port. The 10 browser-mutation cases come
//! 1:1 from docker-agent `pkg/server/security_test.go`
//! TestServerBrowserMutations, evaluated at the Check level (the Go
//! test asserts through the full server; the middleware-level variant
//! lives in `security/tests.rs`). Request Host is "localhost:8080"
//! there, and sameOrigin() forces Method=POST, so every case uses POST.

use super::*;

const HOST: &str = "localhost:8080";

fn check(p: &CrossOriginProtection, origin: &str, fetch_site: &str) -> Result<(), CheckError> {
    let origin = if origin.is_empty() { None } else { Some(origin) };
    let fetch_site = if fetch_site.is_empty() { None } else { Some(fetch_site) };
    p.check("POST", HOST, fetch_site, origin)
}

/// TestServerBrowserMutations, case for case.
#[test]
fn browser_mutation_matrix() {
    let p = CrossOriginProtection::new();
    // {name: "native client", want: 200}
    assert!(check(&p, "", "").is_ok());
    // {name: "same origin", origin: localhost:8080, fetchSite: same-origin}
    assert!(check(&p, "http://localhost:8080", "same-origin").is_ok());
    // {name: "origin fallback", origin: localhost:8080}
    assert!(check(&p, "http://localhost:8080", "").is_ok());
    // {name: "cross site form", origin: attacker, fetchSite: cross-site}
    assert_eq!(
        check(&p, "http://attacker.example", "cross-site"),
        Err(CheckError::CrossOriginRequest)
    );
    // {name: "same site is not same origin", fetchSite: same-site}
    assert_eq!(
        check(&p, "", "same-site"),
        Err(CheckError::CrossOriginRequest)
    );
    // {name: "fetch metadata only", fetchSite: cross-site}
    assert_eq!(
        check(&p, "", "cross-site"),
        Err(CheckError::CrossOriginRequest)
    );
    // {name: "legacy browser", origin: attacker}
    assert_eq!(
        check(&p, "http://attacker.example", ""),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
    // {name: "different port", origin: localhost:3000}
    assert_eq!(
        check(&p, "http://localhost:3000", ""),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
    // {name: "opaque origin", origin: "null"} — parses with empty Host.
    assert_eq!(
        check(&p, "null", ""),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
    // {name: "malformed origin", origin: "://invalid"} — parse error.
    assert_eq!(
        check(&p, "://invalid", ""),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
}

#[test]
fn error_messages_match_go() {
    assert_eq!(
        CheckError::CrossOriginRequest.message(),
        "cross-origin request detected from Sec-Fetch-Site header"
    );
    assert_eq!(
        CheckError::CrossOriginRequestFromOldBrowser.message(),
        "cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host"
    );
}

#[test]
fn safe_methods_always_allowed() {
    // Check itself allows GET/HEAD/OPTIONS. NOTE: docker-agent's
    // sameOrigin() forces Method=POST on a copy before calling Check,
    // so through the middleware even GETs are checked (that is why
    // TestServerCrossOriginRoutes expects 403 for GET/HEAD/OPTIONS).
    let p = CrossOriginProtection::new();
    for method in ["GET", "HEAD", "OPTIONS"] {
        assert!(
            p.check(method, HOST, Some("cross-site"), Some("http://attacker.example"))
                .is_ok(),
            "{method} must be allowed by Check"
        );
    }
}

#[test]
fn fetch_site_none_allowed() {
    let p = CrossOriginProtection::new();
    // "none" (privacy-preserving fetches) is same-origin-equivalent.
    assert!(check(&p, "", "none").is_ok());
    assert!(check(&p, "http://attacker.example", "none").is_ok());
}

#[test]
fn host_comparison_is_byte_exact() {
    let p = CrossOriginProtection::new();
    // Case-sensitive: Go compares o.Host == req.Host as strings.
    assert_eq!(
        check(&p, "http://LOCALHOST:8080", ""),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
    // No Host header at all: empty string never matches a real origin.
    assert_eq!(
        p.check("POST", "", None, Some("http://localhost:8080")),
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    );
    // Port matters.
    assert!(check(&p, "http://localhost:8080", "").is_ok());
    assert!(check(&p, "http://localhost:8081", "").is_err());
}

#[test]
fn trusted_origins_exempt_requests() {
    let p = CrossOriginProtection::new();
    p.add_trusted_origin("http://trusted.example").unwrap();
    // Exempt on the Sec-Fetch-Site branch…
    assert!(check(&p, "http://trusted.example", "cross-site").is_ok());
    // …and on the old-browser Origin branch.
    assert!(check(&p, "http://trusted.example", "").is_ok());
    // An untrusted origin is still rejected.
    assert_eq!(
        check(&p, "http://other.example", "cross-site"),
        Err(CheckError::CrossOriginRequest)
    );
}

#[test]
fn add_trusted_origin_validation() {
    let p = CrossOriginProtection::new();
    // Parse error renders exactly as Go's url.Error wrapping.
    let e = p.add_trusted_origin("://invalid").unwrap_err();
    assert_eq!(
        e,
        "invalid origin \"://invalid\": parse \"://invalid\": missing protocol scheme"
    );
    // Scheme required (a colon-less, scheme-less reference).
    assert_eq!(
        p.add_trusted_origin("x").unwrap_err(),
        "invalid origin \"x\": scheme is required"
    );
    // Host required ("localhost:8080" parses with scheme "localhost",
    // opaque "8080" — the host is what is missing).
    assert_eq!(
        p.add_trusted_origin("localhost:8080").unwrap_err(),
        "invalid origin \"localhost:8080\": host is required"
    );
    // Host required.
    assert_eq!(
        p.add_trusted_origin("https:").unwrap_err(),
        "invalid origin \"https:\": host is required"
    );
    // Path / query / fragment forbidden.
    assert_eq!(
        p.add_trusted_origin("https://x/").unwrap_err(),
        "invalid origin \"https://x/\": path, query, and fragment are not allowed"
    );
    assert_eq!(
        p.add_trusted_origin("https://x?q").unwrap_err(),
        "invalid origin \"https://x?q\": path, query, and fragment are not allowed"
    );
    assert_eq!(
        p.add_trusted_origin("https://x#f").unwrap_err(),
        "invalid origin \"https://x#f\": path, query, and fragment are not allowed"
    );
    // Valid origins are accepted (and empty path/query/fragment forms).
    assert!(p.add_trusted_origin("https://x").is_ok());
    assert!(p.add_trusted_origin("https://x:443").is_ok());
    assert!(p.add_trusted_origin("https://x#").is_ok());
    assert!(p.add_trusted_origin("https://x?").is_ok());
}
