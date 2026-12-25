//! Port of the `skillsHTTPClient` package var (`cache.go:31-43`) and the
//! no-redirect GitHub client copy (`github.go:238-240`).
//!
//! Deviation 3 (`docs/port/skills.md`): Go swaps the package var in
//! `TestMain`; here the clients are injected via [`Http`].
//!
//! The base URL is operator-supplied and the contents are fed to the model
//! as instructions, so a hostile (or compromised) registry could otherwise
//! be used to read internal endpoints (loopback, RFC1918, link-local incl.
//! cloud metadata at 169.254.169.254) and exfiltrate them through prompt
//! injection. Remote skill hosts are not in the allowlist, so they always
//! use the direct SSRF-guarded path: the client refuses such targets at
//! dial time, after DNS resolution, defeating DNS rebinding.

use std::sync::Arc;
use std::time::Duration;

use ruagent_platform::httpclient::ssrf::{self, SsrfResolver};

/// Go `remoteHTTPTimeout`: caps each HTTP request made to a remote skills
/// source.
pub const REMOTE_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Value of the platform crate's private `DIAL_TIMEOUT` (connect timeout +
/// TCP keepalive of the SSRF-guarded client), copied so the no-redirect
/// GitHub client mirrors `ssrf_safe_client_builder` exactly.
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Injectable replacement for the Go `skillsHTTPClient` package var.
#[derive(Clone)]
pub struct Http {
    /// Go `skillsHTTPClient`: remote skill registries, SSRF-guarded.
    pub registry: reqwest::Client,
    /// The same client with redirects disabled — Go copies the struct and
    /// sets `CheckRedirect = http.ErrUseLastResponse` (github.go:238-240):
    /// canonical GitHub endpoints need no redirects; never forward
    /// credentials. reqwest bakes the redirect policy in at build time, so
    /// this is rebuilt with the same components + `Policy::none()`.
    pub github: reqwest::Client,
}

impl Http {
    /// Production clients. Go leaves the package var at its initial value
    /// outside tests: `httpclient.NewSafeClient(remoteHTTPTimeout, false)`.
    pub fn production() -> Self {
        Self {
            registry: ssrf::new_safe_client(REMOTE_HTTP_TIMEOUT, false),
            github: reqwest::Client::builder()
                .connect_timeout(DIAL_TIMEOUT)
                .tcp_keepalive(DIAL_TIMEOUT)
                .dns_resolver(Arc::new(SsrfResolver::new()))
                .redirect(reqwest::redirect::Policy::none())
                .timeout(REMOTE_HTTP_TIMEOUT)
                .build()
                .expect("static reqwest client config"),
        }
    }

    /// Test clients: Go `TestMain` swaps in
    /// `httpclient.NewSafeClient(remoteHTTPTimeout, true)` (loopback-allowing;
    /// httptest binds to 127.0.0.1) with a cloned DefaultTransport. The Rust
    /// analogue is a plain client with the same timeout; `for_tests` skips
    /// every guard.
    pub fn for_tests() -> Self {
        Self {
            registry: reqwest::Client::builder()
                .timeout(REMOTE_HTTP_TIMEOUT)
                .build()
                .expect("static reqwest client config"),
            github: reqwest::Client::builder()
                .timeout(REMOTE_HTTP_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("static reqwest client config"),
        }
    }
}
