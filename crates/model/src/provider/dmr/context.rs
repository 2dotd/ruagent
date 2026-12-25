//! Port of `dmr/context.go`: context-window discovery from the runner's
//! engine-wide `_configure` listing, falling back to the packaged model
//! metadata.
//!
//! Lands as a free function because `Client` does not exist yet; `client.rs`
//! will add the delegating `Client::context_window` wrapper (Go is a method
//! on `*Client`).

// client.rs consumes these in the next slice; Go keeps everything here
// package-private, and the crate has no package-private.
#![allow(dead_code)]

use std::time::Duration;

use reqwest::Url;
use ruagent_core::{Context, Error, Result};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::config::ProviderOpts;
use crate::httpclient::{HttpClient, RetryPolicy};
use crate::provider::dmr::configure::{
    parse_raw_runtime_flags, parse_runtime_flags, ConfigureBackendConfig,
};
use crate::provider::dmr::dmrmodels;

/// Go's 5s `context.WithTimeout` around the whole discovery. The metadata
/// fallback carries its own 5s timeout inside `dmrmodels::get_model` (Go's
/// `GetModel` behaves the same way under the outer deadline).
const CONFIG_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// These flags can override the context inferred from DMR's structured
/// config. Go `hasContextFlags`.
pub(crate) fn has_context_flags(flags: &[String]) -> bool {
    const CONTEXT_FLAGS: [&str; 8] = [
        "-c",
        "--ctx-size",
        "--max-model-len",
        "--context-length",
        "--max-tokens",
        "-np",
        "--parallel",
        "--hf-overrides",
    ];
    flags.iter().any(|flag| {
        let name: &str = flag.split_once('=').map_or(flag.as_str(), |(n, _)| n);
        CONTEXT_FLAGS.contains(&name)
    })
}

/// Go `modelConfigURL`: GET _configure is engine-wide even when inference
/// uses a backend-scoped URL. Returns the config endpoint URL (query
/// preserved) and the backend named in the base URL ("" when engine-wide).
pub(crate) fn model_config_url(base_url: &str) -> Result<(Url, String)> {
    let mut u = Url::parse(base_url)
        .map_err(|e| anyhow::anyhow!("parsing DMR base URL: {e}"))?;
    // Go: TrimSuffix(TrimRight(u.Path, "/"), "/v1").
    let trimmed = u.path().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    let mut backend = String::new();
    let mut new_path = format!("{trimmed}/_configure");
    // Go: strings.Cut at the first "/engines/"; backend is the suffix.
    if let Some(idx) = trimmed.find("/engines/") {
        let (prefix, rest) = trimmed.split_at(idx);
        backend = rest["/engines/".len()..].to_string();
        new_path = format!("{prefix}/engines/_configure");
    }
    // Go assigns u.Path directly (no error path).
    u.set_path(&new_path);
    Ok((u, backend))
}

/// One entry from the runner's engine-wide `_configure` listing. Go decodes
/// into an untagged struct (`Backend`/`Mode`/`Config`); encoding/json matches
/// field names case-insensitively, so the decoder does the same instead of
/// relying on serde's exact renames.
#[derive(Debug, Default)]
struct ConfigEntry {
    backend: String,
    mode: String,
    config: ConfigureBackendConfig,
}

impl<'de> Deserialize<'de> for ConfigEntry {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(ConfigEntryVisitor)
    }
}

struct ConfigEntryVisitor;

impl<'de> Visitor<'de> for ConfigEntryVisitor {
    type Value = ConfigEntry;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a DMR config entry")
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entry = ConfigEntry::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.to_ascii_lowercase().as_str() {
                "backend" => entry.backend = map.next_value()?,
                "mode" => entry.mode = map.next_value()?,
                "config" => entry.config = map.next_value()?,
                // Unknown keys: Go ignores them.
                _ => {
                    let _: Value = map.next_value()?;
                }
            }
        }
        Ok(entry)
    }
}

/// Go `ContextWindow`: resolves the runner configuration before the packaged
/// model's window. It never reconfigures the model or changes the user's
/// provider options.
pub(crate) async fn context_window(
    ctx: &Context,
    http: &HttpClient,
    base_url: &str,
    model: &str,
    provider_opts: &ProviderOpts,
    gateway: &str,
) -> Result<i64> {
    // A gateway need not expose runner management APIs. Raw flags can
    // override structured limits, so don't guess the allocation in either
    // case.
    if !gateway.is_empty() || has_context_flags(&parse_runtime_flags(provider_opts)) {
        return Ok(0);
    }
    // Go swallows the parse error here (`raw, _ :=`): an unparseable value
    // just means there are no raw flags to honour.
    let raw = parse_raw_runtime_flags(provider_opts).unwrap_or_default();
    if !raw.is_empty() || provider_opts.contains_key("hf_overrides") {
        return Ok(0);
    }

    let (mut endpoint, backend) = model_config_url(base_url)?;
    // Go: query.Set("model", …) then Encode — replaces any existing model
    // param, preserves the rest.
    let mut pairs: Vec<(String, String)> = endpoint
        .query_pairs()
        .into_owned()
        .filter(|(k, _)| k != "model")
        .collect();
    pairs.push(("model".to_string(), model.to_string()));
    endpoint.set_query(None);
    for (k, v) in &pairs {
        endpoint.query_pairs_mut().append_pair(k, v);
    }

    let req = http
        .inner()
        .get(endpoint)
        .build()
        .map_err(|e| Error::Provider(format!("creating DMR config request: {e}")))?;

    let bytes = tokio::time::timeout(
        CONFIG_DISCOVERY_TIMEOUT,
        async {
            let resp = http
                .send(ctx, req, RetryPolicy::none())
                .await
                .map_err(|e| Error::Provider(format!("querying DMR config: {e}")))?;
            let status = resp.status().as_u16();
            if status != 200 {
                // Without runtime configuration, the packaged maximum may
                // overstate the allocation. Leave discovery unknown even on
                // older runners.
                return Err(Error::Provider(format!(
                    "DMR config endpoint returned status {status}"
                )));
            }
            resp.bytes()
                .await
                .map_err(|e| Error::Provider(format!("decoding DMR config: {e}")))
        },
    )
    .await
    .map_err(|_| {
        Error::Provider("querying DMR config: context deadline exceeded".to_string())
    })?
    ?;

    let configs: Vec<ConfigEntry> = serde_json::from_slice(&bytes)
        .map_err(|e| Error::Provider(format!("decoding DMR config: {e}")))?;

    let mut limit: i64 = 0;
    let mut needs_metadata = configs.is_empty();
    let mut matched = false;
    for entry in &configs {
        if entry.mode != "completion" || (!backend.is_empty() && entry.backend != backend) {
            continue;
        }
        matched = true;
        if has_context_flags(&entry.config.runtime_flags)
            || entry
                .config
                .vllm
                .as_ref()
                .is_some_and(|v| !v.hf_overrides.is_empty())
        {
            return Ok(0);
        }
        match entry.config.context_size {
            None | Some(0) => needs_metadata = true,
            Some(n) => {
                let n = i64::from(n);
                if n < 0 {
                    return Ok(0);
                }
                if n > 0 && (limit == 0 || n < limit) {
                    limit = n;
                }
            }
        }
    }
    if matched && !needs_metadata && limit > 0 {
        return Ok(limit);
    }

    let info = dmrmodels::get_model(ctx, http, base_url, model).await?;
    if let Some(metadata) = info.metadata {
        if metadata.context_window > 0 {
            let window = i64::from(metadata.context_window);
            let window = if limit > 0 { window.min(limit) } else { window };
            return Ok(window);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn opts_runtime_flags(flags: &[&str]) -> ProviderOpts {
        let mut o = ProviderOpts::new();
        o.insert(
            "runtime_flags".to_string(),
            Value::Array(
                flags
                    .iter()
                    .map(|f| Value::String((*f).to_string()))
                    .collect(),
            ),
        );
        o
    }

    /// Port of `TestContextWindow` (context_test.go): table-driven Go, so one
    /// Rust fn asserting all 16 rows inline. The Go handler dispatches on
    /// `r.URL.Path` (decoded); wiremock matches the raw request target, so
    /// the metadata endpoint is the percent-encoded `ai%2Fqwen3` form (same
    /// adaptation as `dmrmodels::list::tests::test_get_model`).
    #[tokio::test]
    async fn context_window_resolution() {
        struct Row {
            name: &'static str,
            configs: &'static str,
            metadata: &'static str,
            opts: ProviderOpts,
            /// 0 means "serve 200 + configs".
            status: u16,
            want: i64,
            want_err: bool,
            want_metadata: bool,
        }
        let rows = [
            Row {
                name: "configured window overrides metadata",
                configs: r#"[{"Backend":"llama.cpp","Mode":"completion","Config":{"context-size":8192}}]"#,
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 8192,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "embedding config ignored",
                configs: r#"[{"Mode":"embedding","Config":{"context-size":512}}]"#,
                metadata: r#"{"dmr":{"context_window":32768}}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 32768,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "no runtime config",
                configs: "[]",
                metadata: r#"{"dmr":{"context_window":32768}}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 32768,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "zero falls back to metadata",
                configs: r#"[{"Mode":"completion","Config":{"context-size":0}}]"#,
                metadata: r#"{"dmr":{"context_window":32768}}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 32768,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "legacy metadata",
                configs: "[]",
                metadata: r#"{"id":"ai/qwen3"}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "negative metadata",
                configs: "[]",
                metadata: r#"{"dmr":{"context_window":-1}}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "unlimited config is unknown",
                configs: r#"[{"Mode":"completion","Config":{"context-size":-1}}]"#,
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "multiple backends use smaller allocation",
                configs: r#"[{"Backend":"llama.cpp","Mode":"completion","Config":{"context-size":8192}},{"Backend":"vllm","Mode":"completion","Config":{"context-size":16384}}]"#,
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 8192,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "runtime context flag is unknown",
                configs: r#"[{"Mode":"completion","Config":{"context-size":32768,"runtime-flags":["--ctx-size=4096"]}}]"#,
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "structured hf overrides are unknown",
                configs: r#"[{"Mode":"completion","Config":{"vllm":{"hf-overrides":{"max_position_embeddings":4096}}}}]"#,
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "one backend uses packaged window",
                configs: r#"[{"Backend":"llama.cpp","Mode":"completion","Config":{}},{"Backend":"vllm","Mode":"completion","Config":{"context-size":65536}}]"#,
                metadata: r#"{"dmr":{"context_window":32768}}"#,
                opts: ProviderOpts::new(),
                status: 0,
                want: 32768,
                want_err: false,
                want_metadata: true,
            },
            Row {
                name: "unrelated flags allow discovery",
                configs: r#"[{"Mode":"completion","Config":{"context-size":8192,"runtime-flags":["--threads","8"]}}]"#,
                metadata: "",
                opts: opts_runtime_flags(&["--threads", "8"]),
                status: 0,
                want: 8192,
                want_err: false,
                want_metadata: false,
            },
            Row {
                name: "unsupported management API",
                configs: "",
                metadata: "",
                opts: ProviderOpts::new(),
                status: 404,
                want: 0,
                want_err: true,
                want_metadata: false,
            },
            Row {
                name: "server error",
                configs: "",
                metadata: "",
                opts: ProviderOpts::new(),
                status: 503,
                want: 0,
                want_err: true,
                want_metadata: false,
            },
            Row {
                name: "malformed config",
                configs: "not json",
                metadata: "",
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: true,
                want_metadata: false,
            },
            Row {
                name: "malformed metadata",
                configs: "[]",
                metadata: "not json",
                opts: ProviderOpts::new(),
                status: 0,
                want: 0,
                want_err: true,
                want_metadata: true,
            },
        ];

        for row in rows {
            let server = MockServer::start().await;
            let config_resp = if row.status != 0 {
                ResponseTemplate::new(row.status)
            } else {
                ResponseTemplate::new(200).set_body_string(row.configs)
            };
            Mock::given(method("GET"))
                .and(path("/engines/_configure"))
                .respond_with(config_resp)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/engines/v1/models/ai%2Fqwen3"))
                .respond_with(ResponseTemplate::new(200).set_body_string(row.metadata))
                .mount(&server)
                .await;

            let ctx = Context::background();
            let http = HttpClient::new();
            let base_url = format!("{}/engines/v1", server.uri());
            let result =
                context_window(&ctx, &http, &base_url, "ai/qwen3", &row.opts, "").await;

            if row.want_err {
                let err = result.expect_err(&format!("row {}", row.name));
                assert!(
                    !err.to_string().is_empty(),
                    "row {} error carries text",
                    row.name
                );
            } else {
                let limit = result.expect("no error");
                assert_eq!(limit, row.want, "row {}", row.name);
            }

            // Go's handler counts metadata calls and asserts the model query
            // param on every _configure request; wiremock 0.6 exposes calls
            // per server, so filter by path.
            let requests = server.received_requests().await.unwrap_or_default();
            let metadata_calls = requests
                .iter()
                .filter(|r| r.url.path() == "/engines/v1/models/ai%2Fqwen3")
                .count();
            assert_eq!(
                metadata_calls > 0,
                row.want_metadata,
                "metadata calls for row {}",
                row.name
            );
            let config_requests: Vec<_> = requests
                .iter()
                .filter(|r| r.url.path() == "/engines/_configure")
                .collect();
            assert_eq!(
                config_requests.len(),
                1,
                "config calls for row {}",
                row.name
            );
            let query = config_requests[0].url.query().unwrap_or_default();
            assert!(
                query.contains("model=ai%2Fqwen3") || query.contains("model=ai/qwen3"),
                "row {} query {query:?} lacks model param",
                row.name
            );
        }
    }

    /// Port of `TestContextWindowSkipsUnsafeDiscovery` (context_test.go):
    /// gateway, context runtime flags, and raw runtime flags each skip
    /// discovery with (0, nil) and no HTTP. The Go rows build `base.Config`
    /// values; RU's free function takes the same inputs the future
    /// `Client::context_window` wrapper will pass through.
    #[tokio::test]
    async fn context_window_skips_unsafe_discovery() {
        let ctx = Context::background();
        let http = HttpClient::new();

        // Gateway set: runner management APIs may not exist.
        let limit = context_window(&ctx, &http, "http://unused/engines/v1", "ai/qwen3", &ProviderOpts::new(), "http://gateway")
            .await
            .expect("no error");
        assert_eq!(limit, 0);

        // Context runtime flags can override the structured limit.
        let limit = context_window(
            &ctx,
            &http,
            "http://unused/engines/v1",
            "ai/qwen3",
            &opts_runtime_flags(&["-c", "4096"]),
            "",
        )
        .await
        .expect("no error");
        assert_eq!(limit, 0);

        // Raw flags override everything; discovery must not guess.
        let mut opts = ProviderOpts::new();
        opts.insert(
            "raw_runtime_flags".to_string(),
            Value::String("--ctx-size 4096".to_string()),
        );
        let limit = context_window(&ctx, &http, "http://unused/engines/v1", "ai/qwen3", &opts, "")
            .await
            .expect("no error");
        assert_eq!(limit, 0);
    }

    /// Port of `TestModelConfigURL` (context_test.go): all 3 table rows
    /// inline.
    #[test]
    fn model_config_url_resolution() {
        let cases = [
            (
                "http://host/engines/v1/",
                "http://host/engines/_configure",
                "",
            ),
            (
                "http://_/exp/vDD4.40/engines/v1",
                "http://_/exp/vDD4.40/engines/_configure",
                "",
            ),
            (
                "https://remote/engines/vllm/v1?x=1",
                "https://remote/engines/_configure?x=1",
                "vllm",
            ),
        ];
        for (base, want, want_backend) in cases {
            let (url, backend) = model_config_url(base).expect("parse");
            assert_eq!(url.to_string(), want, "base {base}");
            assert_eq!(backend, want_backend, "base {base}");
        }
    }

    /// Adapted port of `TestContextWindowUsesResolvedTransport`
    /// (context_test.go). Go re-dials every address to the test server via a
    /// custom `http.Transport`, keeping the `http://_/exp/...` host form; RU
    /// has no custom-connector seam (same reason as the dmrmodels transport
    /// skip). The intent — a backend-scoped base URL still hits the
    /// engine-wide `_configure` endpoint under the path prefix, and the
    /// backend filter picks the vllm allocation — is preserved by pointing
    /// the base URL at the wiremock server with the same `/exp/...` prefix.
    #[tokio::test]
    async fn context_window_backend_scoped_url_uses_engine_config() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/exp/vDD4.40/engines/_configure"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"Backend":"llama.cpp","Mode":"completion","Config":{"context-size":2048}},{"Backend":"vllm","Mode":"completion","Config":{"context-size":8192}}]"#,
            ))
            .mount(&server)
            .await;

        let ctx = Context::background();
        let http = HttpClient::new();
        let base_url = format!("{}/exp/vDD4.40/engines/vllm/v1", server.uri());
        let limit = context_window(&ctx, &http, &base_url, "ai/qwen3", &ProviderOpts::new(), "")
            .await
            .expect("no error");
        assert_eq!(limit, 8192);
    }
}