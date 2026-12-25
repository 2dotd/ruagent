//! Port of `dmrmodels/resolve.go`: DMR endpoint discovery, connectivity
//! fallbacks, and the `docker model status --json` resolution that feeds
//! them.
//!
//! Deviations from Go (both documented in the port report):
//! - The desktop-engine route (`model-runner.docker.internal` on the host)
//!   builds Go's exact URL (`http://_/exp/vDD4.40/engines/v1`) but rides the
//!   default reqwest transport: Go dials `/var/run/docker.sock` through a
//!   custom `http.Transport`, and reqwest cannot take a custom connector
//!   without a new dependency.
//! - `DockerModelEndpointAndEngine` shells out through the injectable
//!   [`DockerCli`] seam instead of `exec.Command` (see [`super::docker`]).

use std::collections::HashMap;
use std::time::Duration;

use ruagent_core::{Context, Error};
use serde::Deserialize;

use crate::config::ModelConfig;
use crate::provider::catalog;

use super::docker::{
    docker_cli, docker_command_args, has_docker_connection, DockerCliError, DockerConnection,
};
use crate::httpclient::{HttpClient, RetryPolicy};

/// Mirrors `github.com/docker/model-runner/pkg/inference.InferencePrefix`.
pub const DMR_INFERENCE_PREFIX: &str = "/engines";
/// Mirrors `github.com/docker/model-runner/pkg/inference.ExperimentalEndpointsPrefix`.
pub const DMR_EXPERIMENTAL_ENDPOINTS_PREFIX: &str = "/exp/vDD4.40";
/// Default Docker Model Runner port.
pub const DMR_DEFAULT_PORT: &str = "12434";

/// Timeout for testing DMR endpoint connectivity — kept short to quickly
/// detect unreachable endpoints and try fallbacks (Go `connectivityTimeout`).
const CONNECTIVITY_TIMEOUT: Duration = Duration::from_secs(2);

/// Go `ErrNotInstalled` (exact user-facing text).
pub const NOT_INSTALLED_MESSAGE: &str = "docker model runner is not available\nplease install it and try again (https://docs.docker.com/ai/model-runner/get-started/)";

/// Go `ErrNotInstalled`.
pub fn err_not_installed() -> Error {
    Error::Provider(NOT_INSTALLED_MESSAGE.to_string())
}

/// Go `IsNotInstalledError`: a `docker model` invocation failed because the
/// Docker installation predates Model Runner (the CLI rejects the `--json`
/// flag). Matching on content rather than the exact message keeps detection
/// stable across docker CLI usage-text changes.
pub fn is_not_installed_error(err: &str) -> bool {
    err.contains("unknown flag: --json")
}

/// Go `defaultURL(host, port)`: e.g. `("127.0.0.1", "12434")` →
/// `"http://127.0.0.1:12434/engines/v1/"`.
pub fn default_url(host: &str, port: &str) -> String {
    format!(
        "http://{}{}/v1/",
        join_host_port(host, port),
        DMR_INFERENCE_PREFIX
    )
}

/// Go `net.JoinHostPort`: brackets IPv6 literals.
fn join_host_port(host: &str, port: &str) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Go `defaultContainerURL`: Docker Desktop's model-runner service.
pub fn default_container_url() -> String {
    format!("http://model-runner.docker.internal{DMR_INFERENCE_PREFIX}/v1/")
}

/// Go `DefaultHostURL`: the standard local model-runner port.
pub fn default_host_url() -> String {
    default_url("127.0.0.1", DMR_DEFAULT_PORT)
}

/// Go `defaultForEnvironment`.
fn default_for_environment() -> String {
    if in_container() {
        default_container_url()
    } else {
        default_host_url()
    }
}

/// Go `inContainer`: `/.dockerenv` exists as a regular file.
fn in_container() -> bool {
    std::fs::metadata("/.dockerenv")
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// Go `testDMRConnectivity`: a quick health check; any response (even
/// 4xx/5xx) means the endpoint is reachable.
pub async fn test_dmr_connectivity(ctx: &Context, http: &HttpClient, base_url: &str) -> bool {
    // Go: strings.TrimSuffix(baseURL, "/") + "/models" (single slash).
    let health_url = format!("{}/models", base_url.strip_suffix('/').unwrap_or(base_url));
    let probe = tokio::time::timeout(
        CONNECTIVITY_TIMEOUT,
        async {
            let req = match http.inner().get(&health_url).build() {
                Ok(req) => req,
                Err(e) => {
                    tracing::debug!(url = %health_url, error = %e, "DMR connectivity check: failed to create request");
                    return false;
                }
            };
            match http.send(ctx, req, RetryPolicy::none()).await {
                Ok(resp) => {
                    tracing::debug!(
                        url = %health_url,
                        status = resp.status().as_u16(),
                        "DMR connectivity check: success"
                    );
                    true
                }
                Err(e) => {
                    tracing::debug!(url = %health_url, error = %e, "DMR connectivity check: request failed");
                    false
                }
            }
        },
    )
    .await;
    probe.unwrap_or(false)
}

/// Go `getDMRFallbackURLs`: fallback URLs to try when the primary endpoint
/// is unreachable. Containerized picks maximize cross-platform compatibility;
/// the host only falls back to localhost.
fn get_dmr_fallback_urls(containerized: bool) -> Vec<String> {
    if containerized {
        vec![
            default_container_url(),
            default_url("host.docker.internal", DMR_DEFAULT_PORT),
            default_url("172.17.0.1", DMR_DEFAULT_PORT),
        ]
    } else {
        vec![default_host_url()]
    }
}

/// Go `ResolveBaseURL`: determines the base URL to talk to Docker Model
/// Runner, mirroring the `docker model` CLI as closely as possible.
///
/// - A non-default BaseURL or MODEL_RUNNER_HOST takes precedence (no fallbacks).
/// - Desktop endpoints (`model-runner.docker.internal`) on the host route
///   through the selected Docker Engine's experimental endpoints prefix.
/// - A Docker-selected engine is never substituted with a local runner.
/// - Otherwise connectivity is probed and fallback URLs tried.
///
/// The second element is the HTTP client when a custom transport would be
/// needed (desktop-engine route); `None` means "use a default client".
pub async fn resolve_base_url(
    ctx: &Context,
    cfg: Option<&ModelConfig>,
    endpoint: &str,
) -> (String, Option<HttpClient>) {
    // Explicit configuration — return immediately without fallback testing.
    if let Some(cfg) = cfg {
        if !catalog::is_default_endpoint("dmr", &cfg.base_url) {
            tracing::debug!(url = %cfg.base_url, "DMR using explicitly configured BaseURL");
            return (cfg.base_url.clone(), None);
        }
    }
    if let Ok(host) = std::env::var("MODEL_RUNNER_HOST") {
        if !host.is_empty() {
            let base_url = format!("{}{}/v1/", host.trim_end_matches('/'), DMR_INFERENCE_PREFIX);
            tracing::debug!(url = %base_url, "DMR using MODEL_RUNNER_HOST");
            return (base_url, None);
        }
    }

    // Resolve primary URL based on endpoint.
    let (base_url, http_client) = resolve_primary_dmr_url(ctx, endpoint);

    // Never substitute a local runner for an engine selected by the CLI.
    if http_client.is_some() && has_docker_connection(ctx) {
        return (base_url, http_client);
    }

    // Test connectivity and try fallbacks if needed.
    let test_client = http_client.clone().unwrap_or_default();
    let containerized = in_container();

    if !test_dmr_connectivity(ctx, &test_client, &base_url).await {
        tracing::debug!(
            primary_url = %base_url,
            in_container = containerized,
            "DMR primary endpoint unreachable, trying fallbacks"
        );
        for fallback_url in get_dmr_fallback_urls(containerized) {
            if fallback_url == base_url {
                continue;
            }
            tracing::debug!(url = %fallback_url, "DMR trying fallback endpoint");
            if test_dmr_connectivity(ctx, &HttpClient::new(), &fallback_url).await {
                tracing::info!(
                    fallback_url = %fallback_url,
                    original_url = %base_url,
                    "DMR using fallback endpoint"
                );
                return (fallback_url, None);
            }
        }
        // All endpoints unreachable — continue with primary URL; the client
        // will fail on first actual use, providing a better error.
        tracing::error!(
            primary_url = %base_url,
            in_container = containerized,
            "DMR all endpoints currently unreachable, will fail on first use"
        );
    } else {
        tracing::debug!(url = %base_url, "DMR primary endpoint reachable");
    }

    (base_url, http_client)
}

/// Go `resolvePrimaryDMRURL`: resolves the primary DMR URL based on the
/// endpoint string, handling the various endpoint formats and platform-
/// specific routing without connectivity testing or fallbacks.
fn resolve_primary_dmr_url(ctx: &Context, endpoint: &str) -> (String, Option<HttpClient>) {
    let ep = endpoint.trim();

    // Legacy bug workaround: old DMR versions <= 0.1.44 could report
    // http://:0/engines/v1/.
    if ep == "http://:0/engines/v1/" {
        return (default_host_url(), None);
    }

    if ep.is_empty() {
        return (default_for_environment(), None);
    }

    let (host, port) = match parse_host_port(ep) {
        Some(hp) => hp,
        None => {
            tracing::debug!(
                endpoint,
                "failed to parse DMR endpoint, falling back to defaults"
            );
            return (default_for_environment(), None);
        }
    };

    // Desktop endpoint on the host — route through the selected Docker
    // Engine. Deviation: Go builds an http.Transport dialing the Docker
    // unix socket (or the connection's dial func) and wraps it in
    // dockerTransport; reqwest cannot take a custom connector, so RU returns
    // the default client with Go's exact URL.
    if host == "model-runner.docker.internal" && !in_container() {
        let exp_prefix = DMR_EXPERIMENTAL_ENDPOINTS_PREFIX.trim_start_matches('/');
        let base_url = format!("http://_/{exp_prefix}{DMR_INFERENCE_PREFIX}/v1");
        let _connection = ctx.value::<DockerConnection>();
        return (base_url, Some(HttpClient::new()));
    }

    let port: &str = if port.is_empty() {
        DMR_DEFAULT_PORT
    } else {
        port.as_str()
    };

    // Inside a container — use the endpoint as-is.
    if in_container() {
        let mut base_url = ep.to_string();
        if !base_url.ends_with('/') {
            base_url.push('/');
        }
        return (base_url, None);
    }

    // Host case — always talk to localhost:<port>, even if the status
    // endpoint uses a gateway IP like 172.17.0.1.
    (default_url("127.0.0.1", port), None)
}

/// Go `url.Parse(endpoint)` reduced to `Hostname()` / `Port()`. `None`
/// mirrors a Go parse error (invalid scheme, colon in the first path
/// segment, or whitespace in the authority).
fn parse_host_port(ep: &str) -> Option<(String, String)> {
    let rest = match ep.split_once("://") {
        Some((scheme, rest)) if valid_scheme(scheme) => rest,
        // No (valid) scheme: Go parses the text as a relative URL, unless
        // the first path segment contains a colon.
        _ => {
            return relative_fallback(ep);
        }
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        // e.g. "unix:///var/run/docker.sock": empty host, empty port.
        return Some((String::new(), String::new()));
    }
    if authority
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        // Go: `invalid character " " in host name`.
        return None;
    }
    split_authority(authority)
}

/// Go url scheme rule: ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ).
fn valid_scheme(scheme: &str) -> bool {
    let mut chars = scheme.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
}

/// A scheme-less endpoint Go would parse as a relative URL (empty host).
fn relative_fallback(ep: &str) -> Option<(String, String)> {
    let first = ep.split(['/', '?', '#']).next().unwrap_or(ep);
    if first.contains(':') {
        // Go: "first path segment in URL cannot contain colon".
        None
    } else {
        Some((String::new(), String::new()))
    }
}

/// Splits an authority into Go's `Hostname()` (IPv6 brackets stripped) and
/// `Port()` (as written; empty when absent).
fn split_authority(authority: &str) -> Option<(String, String)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port_part) = rest.split_once(']')?;
        let port = port_part.strip_prefix(':').unwrap_or("");
        check_port(port)?;
        return Some((host.to_string(), port.to_string()));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => {
            check_port(port)?;
            Some((host.to_string(), port.to_string()))
        }
        None => Some((authority.to_string(), String::new())),
    }
}

fn check_port(port: &str) -> Option<()> {
    if port.is_empty() || port.chars().all(|c| c.is_ascii_digit()) {
        Some(())
    } else {
        None
    }
}

/// `docker model status --json` output (Go's anonymous `st` struct in
/// `DockerModelEndpointAndEngine`).
#[derive(Debug, Clone, Default, Deserialize)]
struct ModelStatusOutput {
    #[serde(default)]
    #[allow(dead_code)] // parsed for parity; Go never reads it
    running: bool,
    #[serde(default)]
    backends: Option<HashMap<String, String>>,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    engine: String,
}

/// Error from [`docker_model_endpoint_and_engine`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DockerModelStatusError {
    /// Go `fmt.Errorf("%s: %s: %w", join(cmd.Args), trim(stderr), err)`.
    #[error("{0}")]
    Cli(#[from] DockerCliError),
    /// Go returns the raw `json.Unmarshal` error unwrapped.
    #[error("{0}")]
    Parse(String),
}

/// Go `DockerModelEndpointAndEngine`: shells out to `docker model status
/// --json` through the [`DockerCli`] seam and returns the resolved endpoint
/// URL and the active inference engine name.
///
/// Engine fallback: `st.Engine` → `backends["llama.cpp"]` → first backend
/// key → `"llama.cpp"`. (Go iterates the map in random order when falling
/// back to "first key"; RU sorts for determinism — deviation.)
pub async fn docker_model_endpoint_and_engine(
    ctx: &Context,
) -> Result<(String, String), DockerModelStatusError> {
    let args = docker_command_args(ctx, &["model", "status", "--json"]);
    let stdout = docker_cli(ctx)
        .run(ctx, &args)
        .await
        .map_err(DockerModelStatusError::Cli)?;
    let st: ModelStatusOutput =
        serde_json::from_str(&stdout).map_err(|e| DockerModelStatusError::Parse(e.to_string()))?;

    let endpoint = st.endpoint.trim().to_string();

    let mut engine = st.engine.trim().to_string();
    if engine.is_empty() {
        if let Some(backends) = &st.backends {
            if backends.contains_key("llama.cpp") {
                engine = "llama.cpp".to_string();
            } else {
                let mut keys: Vec<&String> = backends.keys().collect();
                keys.sort();
                engine = keys.first().map(|k| k.to_string()).unwrap_or_default();
            }
        }
    }
    if engine.is_empty() {
        engine = "llama.cpp".to_string();
    }

    Ok((endpoint, engine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::dmr::dmrmodels::docker::{
        context_with_docker_connection, with_docker_cli, DockerCli, DockerCliError,
    };
    use crate::provider::dmr::testutil::{env_lock, EnvGuard};
    use ruagent_core::Context;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Binds and immediately drops a listener so connects to the address are
    /// refused (Go's failing-dial stand-in).
    fn closed_addr() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        format!("http://{addr}/")
    }

    #[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
    #[tokio::test]
    async fn test_resolve_base_url_catalog_default() {
        let _lock = env_lock();
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", "http://runner.example:12434");

        let catalog_default = catalog::lookup("dmr").base_url.clone();
        let mut cfg = ModelConfig {
            provider: "dmr".to_string(),
            base_url: catalog_default.clone(),
            ..Default::default()
        };
        let (endpoint, client) = resolve_base_url(&Context::background(), Some(&cfg), "").await;
        assert_eq!(endpoint, "http://runner.example:12434/engines/v1/");
        assert!(client.is_none());
        // Resolution must not mutate the config.
        assert_eq!(cfg.base_url, catalog_default);

        cfg.base_url = "http://custom.example/v1".to_string();
        let (endpoint, client) = resolve_base_url(&Context::background(), Some(&cfg), "").await;
        assert_eq!(endpoint, cfg.base_url);
        assert!(client.is_none());
    }

    #[test]
    fn test_get_dmr_fallback_urls_inside_container() {
        let urls = get_dmr_fallback_urls(true);
        // Should return 3 container-specific fallback URLs
        assert_eq!(urls.len(), 3);
        // Verify the expected URLs in order (container-specific endpoints)
        assert_eq!(urls[0], "http://model-runner.docker.internal/engines/v1/");
        assert_eq!(urls[1], "http://host.docker.internal:12434/engines/v1/");
        assert_eq!(urls[2], "http://172.17.0.1:12434/engines/v1/");
    }

    #[test]
    fn test_get_dmr_fallback_urls_on_host() {
        let urls = get_dmr_fallback_urls(false);
        // Should return 1 host-specific fallback URL
        assert_eq!(urls.len(), 1);
        // Verify localhost is the only fallback on host
        assert_eq!(urls[0], "http://127.0.0.1:12434/engines/v1/");
    }

    #[tokio::test]
    async fn test_dmr_connectivity_reachable_endpoint() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[]}"#))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let result =
            test_dmr_connectivity(&Context::background(), &http, &format!("{}/", server.uri()))
                .await;
        assert!(result);
    }

    #[tokio::test]
    async fn test_dmr_connectivity_reachable_endpoint_with_error_response() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        // Should still return true because server is reachable
        let http = HttpClient::new();
        let result =
            test_dmr_connectivity(&Context::background(), &http, &format!("{}/", server.uri()))
                .await;
        assert!(result);
    }

    #[tokio::test]
    async fn test_dmr_connectivity_unreachable_endpoint() {
        let http = HttpClient::new();
        let result = test_dmr_connectivity(&Context::background(), &http, &closed_addr()).await;
        assert!(!result);
    }

    #[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
    #[tokio::test]
    async fn test_resolved_docker_transport_retains_connection() {
        // adapted: Go dials the test server through the connection's dial
        // func and lists models over that transport. RU cannot wire a custom
        // connector (no new deps), so this asserts the resolution contract:
        // the experimental-prefix URL and a non-nil client, with the docker
        // connection honored (no fallback substitution). The ListModelsAt
        // half of the Go test is skipped for the same reason.
        if in_container() {
            return; // Go: t.Skip("Desktop engine routing is host-only")
        }
        let _lock = env_lock();
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", "");
        let ctx = context_with_docker_connection(&Context::background(), vec![], None);
        let (base_url, client) = resolve_base_url(&ctx, None, &default_container_url()).await;
        assert_eq!(base_url, "http://_/exp/vDD4.40/engines/v1");
        assert!(
            client.is_some(),
            "docker-selected engine must keep its client"
        );
    }

    // skipped: TestSelectedDockerTransportErrorsNameEngine — Go drives a
    // failing net.Conn through http.Transport and asserts the wrapped error
    // names the engine socket. RU has no custom-connector seam (reqwest +
    // no new deps), so the error-injection half is unportable.

    #[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
    #[tokio::test]
    async fn test_resolve_selected_docker_does_not_probe_fallbacks() {
        // adapted: Go additionally drives ListModelsAt through the docker
        // transport and asserts the dial ran exactly once with the engine
        // error; RU has no custom connector, so only the selection half is
        // ported — selection must not probe or switch to a local runner.
        if in_container() {
            return; // Go: t.Skip("Desktop engine routing is host-only")
        }
        let _lock = env_lock();
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", "");
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let ctx = context_with_docker_connection(
            &Context::background(),
            vec![],
            Some(Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        );
        let (base_url, client) = resolve_base_url(&ctx, None, &default_container_url()).await;
        assert!(client.is_some());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "selection must not probe or switch to a local runner"
        );
        assert!(base_url.starts_with("http://_/exp/"));
    }

    #[tokio::test]
    async fn test_docker_model_endpoint_and_engine_parses_status() {
        // new: Go has no direct test for DockerModelEndpointAndEngine
        // (client tests drive it through PATH shims, adapted here via the
        // DockerCli seam).
        struct FixedCli(String);
        #[async_trait::async_trait]
        impl DockerCli for FixedCli {
            async fn run(
                &self,
                _ctx: &Context,
                _args: &[String],
            ) -> Result<String, DockerCliError> {
                Ok(self.0.clone())
            }
        }

        let ctx = with_docker_cli(
            &Context::background(),
            Arc::new(FixedCli(
                r#"{"running":true,"endpoint":" http://127.0.0.1:12434/engines/v1/ ","engine":"  ","backends":{"vllm":"http://x","llama.cpp":"http://y"}}"#.to_string(),
            )),
        );
        let (endpoint, engine) = docker_model_endpoint_and_engine(&ctx)
            .await
            .expect("status parses");
        assert_eq!(endpoint, "http://127.0.0.1:12434/engines/v1/");
        // engine empty + backends has llama.cpp → llama.cpp
        assert_eq!(engine, "llama.cpp");

        // Empty engine, backends without llama.cpp → first sorted key.
        let ctx = with_docker_cli(
            &Context::background(),
            Arc::new(FixedCli(
                r#"{"running":true,"endpoint":"http://e","engine":"","backends":{"zeta":"http://z","alpha":"http://a"}}"#.to_string(),
            )),
        );
        let (_, engine) = docker_model_endpoint_and_engine(&ctx)
            .await
            .expect("parses");
        assert_eq!(engine, "alpha");

        // No backends at all → llama.cpp default.
        let ctx = with_docker_cli(
            &Context::background(),
            Arc::new(FixedCli(r#"{"running":true}"#.to_string())),
        );
        let (endpoint, engine) = docker_model_endpoint_and_engine(&ctx)
            .await
            .expect("parses");
        assert_eq!(endpoint, "");
        assert_eq!(engine, "llama.cpp");
    }

    #[tokio::test]
    async fn test_docker_model_endpoint_and_engine_cli_error_propagates() {
        // new: the unknown "--json" flag surfaces through the seam so the
        // client's IsNotInstalledError check can fire (Go covers this via
        // PATH shims in client_test.go).
        struct FailingCli;
        #[async_trait::async_trait]
        impl DockerCli for FailingCli {
            async fn run(&self, _ctx: &Context, args: &[String]) -> Result<String, DockerCliError> {
                Err(DockerCliError {
                    args: args.to_vec(),
                    stderr: "unknown flag: --json\n\nUsage:  docker [OPTIONS] COMMAND".to_string(),
                    exit: "exit status 1".to_string(),
                })
            }
        }

        let ctx = with_docker_cli(&Context::background(), Arc::new(FailingCli));
        let err = docker_model_endpoint_and_engine(&ctx)
            .await
            .expect_err("CLI failure");
        let text = err.to_string();
        assert!(
            is_not_installed_error(&text),
            "usage text must trip IsNotInstalledError: {text}"
        );
        assert!(text.contains("docker model status --json"));
        assert!(text.contains("exit status 1"));
    }

    #[tokio::test]
    async fn test_parse_host_port_mirrors_go() {
        // new: pins the hand-rolled parser against Go url.Parse/Hostname/Port
        // behavior for the endpoint forms resolve_primary_dmr_url sees.
        let cases: Vec<(&str, Option<(&str, &str)>)> = vec![
            (
                "http://model-runner.docker.internal/engines/v1/",
                Some(("model-runner.docker.internal", "")),
            ),
            (
                "http://172.17.0.1:12435/engines/v1/",
                Some(("172.17.0.1", "12435")),
            ),
            ("http://:0/engines/v1/", Some(("", "0"))),
            ("http://[::1]:12434/engines/v1/", Some(("::1", "12434"))),
            ("/engines/v1/", Some(("", ""))),
            ("engines/v1", Some(("", ""))),
            ("unix:///var/run/docker.sock", Some(("", ""))),
            ("127.0.0.1:12434/engines/v1/", None),
            ("http://host name/x", None),
        ];
        for (input, expected) in cases {
            assert_eq!(
                parse_host_port(input),
                expected.map(|(h, p)| (h.to_string(), p.to_string())),
                "parse_host_port({input:?})"
            );
        }
    }
}
