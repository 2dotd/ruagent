//! Port of docker-agent `pkg/httpclient/ssrf_test.go`.

use super::*;

// Go TestIsPublicIP + TestIsPublicIP_IPv4MappedIPv6.
#[test]
fn is_public_ip_table() {
    for (ip, public) in [
        ("8.8.8.8", true),
        ("1.1.1.1", true),
        ("2001:4860:4860::8888", true),
        ("127.0.0.1", false),
        ("::1", false),
        ("10.0.0.1", false),
        ("172.16.0.1", false),
        ("192.168.0.1", false),
        ("169.254.169.254", false),
        ("fe80::1", false),
        ("224.0.0.1", false),
        ("0.0.0.0", false),
        ("::", false),
        ("100.64.0.1", false),
        ("100.127.255.254", false),
        ("100.63.255.255", true),
        ("100.128.0.1", true),
        ("2002:a9fe:a9fe::", false),
        ("2002:0a00:0001::", false),
        ("2002::1", false),
        ("2001::1", true),
        ("2003::1", true),
        ("64:ff9b::a9fe:a9fe", false),
        ("64:ff9b::a00:1", false),
        ("64:ff9c::1", true),
        ("64:ff9b:1::1", false),
        ("64:ff9b:1:abcd::", false),
        ("64:ff9b:2::1", true),
        ("fec0::1", false),
        ("feff::1", false),
        ("febf::1", false),
        ("::ffff:127.0.0.1", false),
        ("::ffff:10.0.0.1", false),
        ("::ffff:169.254.169.254", false),
        ("::ffff:8.8.8.8", true),
        ("fd00::1", false),
    ] {
        assert_eq!(is_public_ip(ip.parse().unwrap()), public, "{ip}");
    }
}

// Go TestSSRFDialControl + TestSSRFDialControl_IPv6ZoneID.
#[test]
fn dial_control_table() {
    for (addr, want) in [
        ("8.8.8.8:443", ""),
        ("[2001:4860:4860::8888]:443", ""),
        ("127.0.0.1:80", "non-public"),
        ("[::1]:80", "non-public"),
        ("10.0.0.1:80", "non-public"),
        ("169.254.169.254:80", "non-public"),
        ("0.0.0.0:80", "non-public"),
        ("example.com:80", "not a valid IP"),
        ("8.8.8.8", "parsing dial address"),
        ("[100.64.0.1]:80", "non-public"),
        ("[2002:a9fe:a9fe::]:443", "non-public"),
        ("[64:ff9b::a9fe:a9fe]:443", "non-public"),
        ("[64:ff9b:1::1]:443", "non-public"),
        ("[fec0::1]:443", "non-public"),
        ("[fe80::1%eth0]:80", "not a valid IP"),
    ] {
        match ssrf_dial_control(addr) {
            Ok(()) => assert!(want.is_empty(), "{addr} should fail with {want}"),
            Err(e) => assert!(!want.is_empty() && e.contains(want), "{addr}: {e}"),
        }
    }
}

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

// Go TestBoundedRedirects / TestHTTPSOnlyRedirects / TestLocalhostOnlyRedirects.
#[test]
fn redirect_checks() {
    for n in 0..3 {
        assert!(check_bounded(n, 3).is_ok());
    }
    assert!(check_bounded(3, 3)
        .unwrap_err()
        .contains("stopped after 3 redirects"));

    for (target, hops, want) in [
        ("https://example.com/agent.yaml", 1, ""),
        ("http://example.com/agent.yaml", 1, "non-https"),
        ("file:///etc/passwd", 1, "non-https"),
        ("javascript:alert(1)", 1, "non-https"),
        ("ftp://example.com/x", 1, "non-https"),
        ("https://example.com/agent.yaml", 10, "10 redirects"),
    ] {
        match check_https_only(&u(target), hops, 10) {
            Ok(()) => assert!(want.is_empty(), "{target}"),
            Err(e) => assert!(e.contains(want), "{target}: {e}"),
        }
    }
    for (target, hops, want) in [
        ("http://localhost/agent.yaml", 1, ""),
        ("http://localhost:8080/agent.yaml", 1, ""),
        ("http://example.com/agent.yaml", 1, "non-localhost"),
        ("https://localhost/agent.yaml", 1, "non-localhost"),
        (
            "http://169.254.169.254/latest/meta-data/",
            1,
            "non-localhost",
        ),
        ("http://10.0.0.1/agent.yaml", 1, "non-localhost"),
        ("http://127.0.0.1/agent.yaml", 1, "non-localhost"),
        ("http://localhost/agent.yaml", 10, "10 redirects"),
    ] {
        match check_localhost_only(&u(target), hops, 10) {
            Ok(()) => assert!(want.is_empty(), "{target}"),
            Err(e) => assert!(e.contains(want), "{target}: {e}"),
        }
    }
    let e = check_https_only(&u("http://user:secret@example.com/"), 0, 10).unwrap_err();
    assert!(!e.contains("secret"), "password redacted: {e}");
}

// Go TestProxyHostPort.
#[test]
fn proxy_host_port_parsing() {
    for (spec, want) in [
        ("", ""),
        ("http://172.17.0.0:3128", "172.17.0.0:3128"),
        ("http://10.0.0.1", "10.0.0.1:80"),
        ("https://10.0.0.1", "10.0.0.1:443"),
        ("socks5://10.0.0.1", "10.0.0.1:1080"),
        ("172.17.0.0:3128", "172.17.0.0:3128"),
        ("172.17.0.0", "172.17.0.0:80"),
        ("http://[::1]:3128", "[::1]:3128"),
        ("http://proxy.internal:3128", "proxy.internal:3128"),
    ] {
        assert_eq!(proxy_host_port(spec), want, "{spec}");
    }
}

// Go TestCanonicalHostPort.
#[test]
fn canonical_host_port_cases() {
    for (i, want) in [
        ("10.0.0.1:3128", "10.0.0.1:3128"),
        ("[::ffff:10.0.0.1]:3128", "10.0.0.1:3128"),
        ("[::ffff:0a00:0001]:3128", "10.0.0.1:3128"),
        ("[2001:db8::1]:3128", "[2001:db8::1]:3128"),
        ("example.com:3128", "example.com:3128"),
        ("not a valid address", "not a valid address"),
    ] {
        assert_eq!(canonical_host_port(i), want, "{i}");
    }
}

#[test]
fn guard_url_literals_and_proxy_exemption() {
    for t in [
        "http://127.0.0.1/",
        "http://[::1]/",
        "http://10.0.0.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0/",
    ] {
        assert!(
            guard_url(&u(t)).unwrap_err().contains("non-public address"),
            "{t}"
        );
    }
    assert!(guard_url(&u("https://8.8.8.8/")).is_ok());
    assert!(
        guard_url(&u("https://example.com/")).is_ok(),
        "names are checked at resolution"
    );
    let proxies: HashSet<String> = ["10.0.0.1:3128".to_string()].into();
    assert!(guard_url_with(&u("http://10.0.0.1:3128/"), &proxies).is_ok());
    assert!(guard_url_with(&u("http://10.0.0.1:3129/"), &proxies).is_err());
}

// Go TestNewSSRFSafeTransport_RefusesPrivateIP, via the resolver path.
#[tokio::test]
async fn resolver_refuses_names_resolving_to_private_ips() {
    let r = SsrfResolver {
        proxies: HashSet::new(),
    };
    let err = match r.resolve("localhost".parse().unwrap()).await {
        Err(e) => e.to_string(),
        Ok(_) => panic!("localhost must be refused"),
    };
    assert!(err.contains("non-public address"), "{err}");

    // A configured proxy host stays resolvable even when private.
    let r = SsrfResolver {
        proxies: ["localhost:3128".to_string()].into(),
    };
    assert!(r.resolve("localhost".parse().unwrap()).await.is_ok());
}

// Go TestProxyDialAllowlist_NoDNSAtConstruction: hostnames are kept verbatim.
#[test]
fn allowlist_keeps_hostnames_without_dns() {
    assert_eq!(
        proxy_host_port("http://proxy.invalid:3128"),
        "proxy.invalid:3128"
    );
}

#[tokio::test]
async fn safe_client_refuses_loopback_server() {
    let server = wiremock::MockServer::start().await;
    let c = new_safe_client(Duration::from_secs(5), false);
    let url = server.uri().replace("127.0.0.1", "localhost");
    let err = c.get(&url).send().await.unwrap_err();
    let chain = format!("{err:?}");
    assert!(chain.contains("non-public address"), "{chain}");
    // The test-only unsafe client reaches it.
    let c = new_safe_client(Duration::from_secs(5), true);
    assert!(c.get(server.uri()).send().await.is_ok());
}
