//! HTTP clients for `urlSource`, built on `ruagent_platform::httpclient::ssrf`
//! (Go `NewDesktopAwareSSRFSafeTransport`, `HTTPSOnlyRedirects`,
//! `LocalhostOnlyRedirects`). Docker Desktop's PAC proxy path is not ported.

use std::time::Duration;

use ruagent_platform::httpclient::ssrf::{self, Redirects};
use url::Url;

/// Go `EncryptedConfigDigestHeader`.
pub const ENCRYPTED_CONFIG_DIGEST_HEADER: &str = "X-Cagent-Encrypted-Config-Digest";
/// Go `EncryptedConfigBodyField`.
pub const ENCRYPTED_CONFIG_BODY_FIELD: &str = "encrypted_agent_config";

const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HOPS: usize = 10;

/// Rejects IP-literal URLs pointing at non-public addresses (the resolver
/// never sees literals).
pub fn check_ip_literal(u: &Url) -> Result<(), String> {
    ssrf::guard_url(u)
}

/// SSRF-safe transport with HTTPS-only redirects, 60s timeout.
pub fn ssrf_safe_client() -> reqwest::Client {
    ssrf::ssrf_safe_client_builder(Redirects::HttpsOnly(MAX_HOPS))
        .timeout(TIMEOUT)
        .build()
        .expect("static reqwest client config")
}

/// Localhost-only redirects, 60s timeout, no SSRF guard (loopback is the point).
pub fn localhost_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(ssrf::redirect_policy(Redirects::LocalhostOnly(MAX_HOPS), false))
        .build()
        .expect("static reqwest client config")
}

/// Go `httpclient.NewHTTPClient` for the test-only unsafe path.
pub fn plain_client() -> reqwest::Client {
    reqwest::Client::builder()
        .build()
        .expect("static reqwest client config")
}
