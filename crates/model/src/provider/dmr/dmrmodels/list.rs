//! Port of `dmrmodels/list.go`: OpenAI-compatible `/models` discovery with
//! optional DMR metadata, plus per-model metadata lookup.
//!
//! Deliberately free of the provider client so runtime-only embedders can
//! use model discovery without linking the full DMR client (Go package doc).

use std::time::Duration;

use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};

use super::docker::has_docker_connection;
use super::resolve::{
    docker_model_endpoint_and_engine, err_not_installed, is_not_installed_error, resolve_base_url,
};
use crate::httpclient::{HttpClient, RetryPolicy};

/// Bounds the `/models` request so a slow or wedged Docker Model Runner
/// endpoint can't stall model discovery (Go `listModelsTimeout`).
const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(5);

/// An entry from the OpenAI-compatible models endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    /// Go leaves a missing `id` as "" (encoding/json never errors on absent
    /// fields); serde needs the explicit default to match.
    #[serde(default)]
    pub id: String,
    /// Describes the packaged model, not necessarily its running
    /// configuration.
    #[serde(default, rename = "dmr", skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "i32_is_zero")]
    pub context_window: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub architecture: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parameters: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quantization: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,
}

fn i32_is_zero(v: &i32) -> bool {
    *v == 0
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<Model>,
}

/// Go `ListModels`: sorted, unique IDs of locally available models
/// (discovers the runner first).
pub async fn list_models(ctx: &Context) -> Result<Vec<String>> {
    let models = list_models_with_metadata(ctx).await?;
    Ok(model_ids(&models))
}

/// Go `ListModelsWithMetadata`: discovers the runner and lists its locally
/// available models, retaining optional DMR metadata.
pub async fn list_models_with_metadata(ctx: &Context) -> Result<Vec<Model>> {
    let mut endpoint = String::new();
    if std::env::var("MODEL_RUNNER_HOST")
        .unwrap_or_default()
        .is_empty()
    {
        match docker_model_endpoint_and_engine(ctx).await {
            Ok((ep, _)) => endpoint = ep,
            Err(e) => {
                let text = e.to_string();
                // Mirror NewClient: the unknown "--json" flag is the signal
                // that the Docker installation predates Model Runner, i.e.
                // DMR is not installed at all.
                if is_not_installed_error(&text) {
                    return Err(err_not_installed());
                }
                if has_docker_connection(ctx) {
                    return Err(Error::Provider(text));
                }
                // Otherwise the docker CLI plugin may simply be unavailable
                // while the engine still serves DMR on a default endpoint,
                // so fall through and let ResolveBaseURL probe the defaults.
                tracing::debug!(
                    error = %text,
                    "docker model status query failed while listing models"
                );
            }
        }
    }

    let (base_url, http_client) = resolve_base_url(ctx, None, &endpoint).await;
    let http_client = http_client.unwrap_or_default();
    list_models_with_metadata_at(ctx, &http_client, &base_url).await
}

/// Go `ListModelsAt`: lists model IDs at an already resolved endpoint.
pub async fn list_models_at(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
) -> Result<Vec<String>> {
    let models = list_models_with_metadata_at(ctx, http, base_url).await?;
    Ok(model_ids(&models))
}

/// Go `ListModelsWithMetadataAt`: retains optional DMR metadata, including
/// on older runners that return only IDs. The result is sorted and
/// deduplicated by ID.
pub async fn list_models_with_metadata_at(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
) -> Result<Vec<Model>> {
    let endpoint = format!("{}/models", base_url.trim_end_matches('/'));
    let body: ModelsResponse = get_json(ctx, http, &endpoint).await?;
    let mut models: Vec<Model> = body
        .data
        .into_iter()
        .map(|mut m| {
            m.id = m.id.trim().to_string();
            m
        })
        .filter(|m| !m.id.is_empty())
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id)); // stable, like Go SortStableFunc+Compare
                                            // CompactFunc: drop consecutive IDs equal to the previous kept one.
    let mut deduped: Vec<Model> = Vec::with_capacity(models.len());
    for m in models {
        if deduped.last().map(|last| last.id != m.id).unwrap_or(true) {
            deduped.push(m);
        }
    }
    tracing::debug!(count = deduped.len(), base_url, "Listed DMR models");
    Ok(deduped)
}

/// Go `GetModel`: retrieves metadata using the runner's own model-reference
/// resolution.
pub async fn get_model(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
) -> Result<Model> {
    let endpoint = format!(
        "{}/models/{}",
        base_url.trim_end_matches('/'),
        path_escape_segment(model)
    );
    get_json(ctx, http, &endpoint).await
}

fn model_ids(models: &[Model]) -> Vec<String> {
    models.iter().map(|m| m.id.clone()).collect()
}

/// Go `getJSON`: GET `endpoint`, 200 + JSON decode, wrapped in the
/// list-models timeout.
async fn get_json<T: serde::de::DeserializeOwned>(
    ctx: &Context,
    http: &HttpClient,
    endpoint: &str,
) -> Result<T> {
    let req = http
        .inner()
        .get(endpoint)
        .build()
        .map_err(|e| Error::Provider(format!("creating DMR models request: {e}")))?;
    tokio::time::timeout(LIST_MODELS_TIMEOUT, async {
        let resp = http
            .send(ctx, req, RetryPolicy::none())
            .await
            .map_err(|e| Error::Provider(format!("querying DMR models endpoint: {e}")))?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(Error::Provider(format!(
                "DMR models endpoint returned status {status}"
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::Provider(format!("decoding DMR models response: {e}")))?;
        serde_json::from_slice::<T>(&bytes)
            .map_err(|e| Error::Provider(format!("decoding DMR models response: {e}")))
    })
    .await
    .map_err(|_| {
        Error::Provider("querying DMR models endpoint: context deadline exceeded".to_string())
    })?
}

/// Go `url.PathEscape` (encodePathSegment): escapes everything except
/// unreserved characters and `:`, `@`, `$`, `+`, `&`, `=` (verified against
/// Go's net/url).
fn path_escape_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => out.push(*b as char),
            b'-' | b'_' | b'.' | b'~' | b'$' | b'+' | b'&' | b'=' | b':' | b'@' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::dmr::testutil::{env_lock, EnvGuard};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Binds and immediately drops a listener so connects are refused (Go's
    /// failing-dial stand-in).
    fn closed_addr() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        format!("http://{addr}/")
    }

    #[tokio::test]
    async fn test_list_models_at_parses_and_sorts_model_ids() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[
                    {"id":"ai/qwen3:latest"},
                    {"id":"ai/gemma3:latest"},
                    {"id":"ai/embeddinggemma"}
                ]}"#,
            ))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let models = list_models_at(&Context::background(), &http, &format!("{}/", server.uri()))
            .await
            .expect("no error");
        // Sorted, embedding models are NOT filtered here (callers do that).
        assert_eq!(
            models,
            vec![
                "ai/embeddinggemma".to_string(),
                "ai/gemma3:latest".to_string(),
                "ai/qwen3:latest".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn test_list_models_at_empty_list_is_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"data":[]}"#))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let models = list_models_at(&Context::background(), &http, &server.uri())
            .await
            .expect("no error");
        assert!(models.is_empty());
    }

    #[tokio::test]
    async fn test_list_models_at_blank_ids_are_skipped_and_duplicates_compacted() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[
                    {"id":"ai/qwen3:latest"},
                    {"id":"   "},
                    {"id":""},
                    {"id":"ai/qwen3:latest"}
                ]}"#,
            ))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let models = list_models_at(&Context::background(), &http, &server.uri())
            .await
            .expect("no error");
        assert_eq!(models, vec!["ai/qwen3:latest".to_string()]);
    }

    #[tokio::test]
    async fn test_list_models_at_non_200_status_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let err = list_models_at(&Context::background(), &http, &server.uri())
            .await
            .expect_err("error");
        assert!(
            err.to_string().contains("returned status 503"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn test_list_models_at_malformed_body_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;

        let http = HttpClient::new();
        let err = list_models_at(&Context::background(), &http, &server.uri())
            .await
            .expect_err("error");
        assert!(
            err.to_string().contains("decoding DMR models response"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn test_list_models_at_unreachable_endpoint_is_an_error() {
        // adapted: Go asserts errors.Is(err, dialErr) through a custom
        // failing dialer; RU only asserts the request fails (the transport
        // error chain is not inspectable through Error::Provider).
        let err = list_models_at(&Context::background(), &HttpClient::new(), &closed_addr())
            .await
            .expect_err("error");
        assert!(
            err.to_string().contains("querying DMR models endpoint"),
            "unexpected error: {err}"
        );
    }

    // The env lock is held across awaits on purpose: it serializes env
    // mutation like Go's t.Setenv, and these tests run on a single-threaded
    // runtime.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_list_models_resolves_via_model_runner_host() {
        let _lock = env_lock();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/engines/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[{"id":"ai/qwen3:latest"},{"id":"ai/gemma3:latest"}]}"#,
            ))
            .mount(&server)
            .await;

        let _env = EnvGuard::set("MODEL_RUNNER_HOST", &server.uri());

        let models = list_models(&Context::background()).await.expect("no error");
        assert_eq!(
            models,
            vec![
                "ai/gemma3:latest".to_string(),
                "ai/qwen3:latest".to_string()
            ]
        );
    }

    #[allow(clippy::await_holding_lock)] // serializes env mutation; single-threaded runtime
    #[tokio::test]
    async fn test_list_models_disconnected_model_runner_host_returns_an_error_not_a_panic() {
        // adapted: Go hijacks the connection and closes it; RU accepts and
        // drops the socket on a background thread (same wire behavior).
        let _lock = env_lock();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            // Accept connections and immediately drop them, like Go's
            // Hijack + Close.
            for stream in listener.incoming() {
                drop(stream);
            }
        });
        let _env = EnvGuard::set("MODEL_RUNNER_HOST", &format!("http://{addr}"));

        let err = list_models(&Context::background())
            .await
            .expect_err("error");
        assert!(
            err.to_string().contains("querying DMR models endpoint"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn test_list_models_with_metadata_at() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/engines/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"data":[
                   {"id":" ai/qwen3:latest ","dmr":{"context_window":32768,"architecture":"qwen3","parameters":"8B","quantization":"Q4_K_M","size":"4.9 GiB"}},
                   {"id":"ai/qwen3:latest"}, {"id":""}, {"id":"ai/legacy"}, {"id":"ai/null","dmr":null}
                 ]}"#,
            ))
            .mount(&server)
            .await;
        let http = HttpClient::new();
        let models = list_models_with_metadata_at(
            &Context::background(),
            &http,
            &format!("{}/engines/v1/", server.uri()),
        )
        .await
        .expect("no error");
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "ai/legacy");
        assert!(models[0].metadata.is_none());
        assert!(models[1].metadata.is_none());
        assert_eq!(
            models[2],
            Model {
                id: "ai/qwen3:latest".to_string(),
                metadata: Some(Metadata {
                    context_window: 32768,
                    architecture: "qwen3".to_string(),
                    parameters: "8B".to_string(),
                    quantization: "Q4_K_M".to_string(),
                    size: "4.9 GiB".to_string(),
                }),
            }
        );
    }

    #[tokio::test]
    async fn test_get_model() {
        let server = MockServer::start().await;
        // Go's mux pattern "GET /engines/v1/models/{name...}" decodes the
        // path; wiremock matches the raw (percent-encoded) request target,
        // which is Go's url.PathEscape output for the model reference.
        Mock::given(method("GET"))
            .and(path("/engines/v1/models/hf.co%2Forg%2Fmodel:Q4_K_M"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"id":"hf.co/org/model:Q4_K_M","dmr":{"context_window":8192}}"#,
            ))
            .mount(&server)
            .await;
        let http = HttpClient::new();
        let model = get_model(
            &Context::background(),
            &http,
            &format!("{}/engines/v1/", server.uri()),
            "hf.co/org/model:Q4_K_M",
        )
        .await
        .expect("no error");
        let metadata = model.metadata.expect("metadata present");
        assert_eq!(metadata.context_window, 8192);
    }

    #[test]
    fn test_path_escape_segment_matches_go() {
        // new: pins path_escape_segment against Go url.PathEscape ground
        // truth (captured from net/url).
        assert_eq!(
            path_escape_segment("hf.co/org/model:Q4_K_M"),
            "hf.co%2Forg%2Fmodel:Q4_K_M"
        );
        assert_eq!(
            path_escape_segment("a b/c;d,e?f&g=h#i%j\"k<l>m[n]o'p@q:r;s,t"),
            "a%20b%2Fc%3Bd%2Ce%3Ff&g=h%23i%25j%22k%3Cl%3Em%5Bn%5Do%27p@q:r%3Bs%2Ct"
        );
        assert_eq!(path_escape_segment("$+~-._"), "$+~-._");
        assert_eq!(path_escape_segment("!()*"), "%21%28%29%2A");
        assert_eq!(path_escape_segment("é"), "%C3%A9");
    }
}
