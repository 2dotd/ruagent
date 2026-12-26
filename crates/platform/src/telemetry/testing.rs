//! Test support for the telemetry ports (slice 3). Go's `MockHTTPClient`
//! (telemetry_test.go:21-98) captures requests through a mock
//! `http.RoundTripper`; reqwest has no transport injection, so the port
//! stands up a wiremock server in its place (the `upstream/tests.rs`
//! precedent) and points the client's endpoint at it — no test sends real
//! network traffic.
//!
//! Determinism: Go's `synctest` bubble drains a test's goroutines before
//! it asserts; the port's detached sends run on `TELEMETRY_RUNTIME`
//! outside any bubble, so [`drain_telemetry_sends`] waits for them all to
//! complete — then the capture server's recording is final and tests read
//! it without polling.

use std::ffi::OsString;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use ruagent_core::Context;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::telemetry::client::{new_client, TracingSink};
use crate::telemetry::events::SENDS_IN_FLIGHT;
use crate::telemetry::types::Client;

/// Go `NewMockHTTPClient` (telemetry_test.go:31): a capture server that
/// answers every request `200 {"success": true}` (Go's default mock
/// response) and records every request for inspection.
pub(crate) async fn spawn_capture_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"success": true}"#))
        .mount(&server)
        .await;
    server
}

/// An enabled client (Go's telemetry tests all construct with
/// `enabled=true, debugMode=true`), built through `new_client` like Go's
/// tests; the test then sets `endpoint`/`api_key`/`header` itself.
///
/// The caller must hold `crate::test_lock`: `new_client` → `get_user_uuid`
/// reads/writes `<configDir>/user-uuid`, and the config-dir override is
/// process-global. The config dir is redirected to a temp dir so tests
/// never touch the real HOME (Go's `TestTempHomeIsolation`
/// (main_test.go) isolates HOME binary-wide; the port isolates per client
/// construction). The default config dir is restored on the way out.
///
/// The `userid` resolver caches after the first call, so only the first
/// enabled client in a test binary touches the filesystem at all.
pub(crate) async fn enabled_client(version: &str) -> Client {
    let temp = tempfile::tempdir().expect("temp dir for user-uuid isolation");
    ruagent_support::paths::set_config_dir(temp.path());
    let client = new_client(
        &Context::background(),
        Arc::new(TracingSink),
        true, // enabled — Go's tests pass true
        true, // debugMode — Go's tests pass true
        version,
        None, // Go passes the mock client; the port's wiremock server takes
              // that role, so the default reqwest client is used
    );
    ruagent_support::paths::set_config_dir(""); // empty restores the default
    client
}

/// Go `t.Setenv` (auto-restores at test end): sets `key` for the guard's
/// lifetime. Env is process-global — callers hold the crate test lock for
/// the guard's lifetime.
pub(crate) struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    pub(crate) fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

/// Go `synctest.Wait()` semantics: wait until every detached send
/// dispatched under the test lock has completed, so the test's capture
/// server holds its final request set (Go's mock captures at the
/// transport layer inside the test's goroutine bubble; the port's sends
/// run on `TELEMETRY_RUNTIME` and must be drained before the capture is
/// read). Prevents a finished test's leftover sends from poisoning a
/// later test's server when it rebinds the released port.
///
/// Each send's own bound is the 10s deadline in `perform_http_request`;
/// the barrier allows 15s and then panics — a send outliving its bound
/// would itself be a bug worth failing on.
pub(crate) async fn drain_telemetry_sends(what: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let in_flight = SENDS_IN_FLIGHT.load(Ordering::SeqCst);
        if in_flight == 0 {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("{what}: {in_flight} telemetry send(s) still in flight after 15s");
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}
