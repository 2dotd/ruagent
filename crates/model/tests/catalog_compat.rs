//! Port of `pkg/model/provider/catalog_compat_test.go`.
//!
//! An integration-test binary (own process) because cases set
//! `OPENAI_BASE_URL`/`ANTHROPIC_BASE_URL`, which the clients read at
//! construction; env-mutating cases hold [`env_lock`].
//!
//! `TestRegistryGoogleEndpointEnvironmentPrecedence` runs without Go's
//! `geminiintegration` gate: the Rust Gemini client is local code, not the
//! genai SDK, so there is no SDK integration to opt into.

use std::ffi::OsString;
use std::sync::{Arc, OnceLock};

use tokio::sync::{Mutex, MutexGuard};

use futures::StreamExt;
use ruagent_core::chat::Message;
use ruagent_core::Context;
use ruagent_model::config::environment::{self, MapEnvProvider};
use ruagent_model::config::{ModelConfig, ModelConfigExt};
use ruagent_model::provider::providers::new_default_registry;
use ruagent_model::provider::{catalog, clone, options, ModelProvider};
use serde_json::json;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().await
}

/// Go `t.Setenv` + cleanup. Callers hold [`env_lock`].
struct EnvGuard {
    key: &'static str,
    prev: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, prev }
    }

    fn unset(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

fn map_env(pairs: &[(&str, &str)]) -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().map(|(k, v)| (*k, *v))))
}

async fn server(body: &str) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body.to_owned()),
        )
        .mount(&srv)
        .await;
    srv
}

/// Sends one request and drains the stream (errors ignored, Go `Recv` loop).
async fn send_once(p: &Arc<dyn ModelProvider>) {
    let mut stream = p
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        if item.is_err() {
            break;
        }
    }
}

/// An `openai` model on a custom endpoint is unauthenticated, before and
/// after cloning, whether or not the host key is set.
#[tokio::test]
async fn registry_unauthenticated_openai_endpoint() {
    let _lock = env_lock().await;
    // The SDK's OS fallback would otherwise make this depend on the host.
    let _os = EnvGuard::unset("OPENAI_API_KEY");
    for key in ["", "host-key"] {
        let srv = server("data: [DONE]\n\n").await;
        let mut cfg = ModelConfig::new("openai", "local-model");
        cfg.base_url = srv.uri();
        cfg.provider_opts
            .insert("api_type".into(), json!("openai_chatcompletions"));
        let mut p = new_default_registry()
            .new_provider(
                &Context::background(),
                &cfg,
                map_env(&[("OPENAI_API_KEY", key)]),
                vec![],
            )
            .await
            .unwrap();
        for round in 0..2 {
            send_once(&p).await;
            let reqs = srv.received_requests().await.unwrap();
            let auth = reqs
                .last()
                .unwrap()
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            assert_eq!(auth, "", "host-key={key:?} round {round}");
            p = clone(&Context::background(), p, vec![]).await.unwrap();
        }
    }
}

/// The SDK base-URL env var applies when `base_url` is omitted; an explicit
/// `base_url` wins. Both survive cloning.
#[tokio::test]
async fn registry_endpoint_environment_precedence() {
    let _lock = env_lock().await;
    for name in ["openai", "anthropic"] {
        let body = if name == "anthropic" {
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        } else {
            "data: [DONE]\n\n"
        };
        let env_srv = server(body).await;
        let explicit_srv = server(body).await;
        let env_var = if name == "openai" {
            "OPENAI_BASE_URL"
        } else {
            "ANTHROPIC_BASE_URL"
        };
        let _env = EnvGuard::set(env_var, &env_srv.uri());
        for explicit in [false, true] {
            let mut cfg = ModelConfig::new(name, "test-model");
            let expected = if explicit {
                cfg.base_url = explicit_srv.uri();
                &explicit_srv
            } else {
                &env_srv
            };
            let other = if explicit { &env_srv } else { &explicit_srv };
            let before_expected = expected.received_requests().await.unwrap().len();
            let before_other = other.received_requests().await.unwrap().len();
            let mut p = new_default_registry()
                .new_provider(
                    &Context::background(),
                    &cfg,
                    map_env(&[("OPENAI_API_KEY", "test"), ("ANTHROPIC_API_KEY", "test")]),
                    vec![],
                )
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            for _ in 0..2 {
                send_once(&p).await;
                p = clone(&Context::background(), p, vec![]).await.unwrap();
            }
            let label = if explicit { "explicit" } else { "environment" };
            assert_eq!(
                expected.received_requests().await.unwrap().len() - before_expected,
                2,
                "{name}: both requests go to the {label} endpoint"
            );
            assert_eq!(
                other.received_requests().await.unwrap().len(),
                before_other,
                "{name}: the other endpoint is never reached ({label})"
            );
        }
    }
}

/// An explicit canonical endpoint bypasses the models gateway, keeps the
/// explicit token key, and both survive cloning.
#[tokio::test]
async fn registry_explicit_canonical_endpoint_bypasses_gateway() {
    let mut cfg = ModelConfig::new("openai", "gpt-4o");
    cfg.base_url = catalog::lookup("openai").base_url;
    cfg.token_key = "CUSTOM_KEY".into();
    let p = new_default_registry()
        .new_provider(
            &Context::background(),
            &cfg,
            map_env(&[("CUSTOM_KEY", "direct-key")]),
            vec![options::with_gateway("https://gateway.example")],
        )
        .await
        .unwrap();
    assert_eq!(p.base_config().model_options.gateway(), "");
    assert_eq!(p.base_config().model_config.token_key, "CUSTOM_KEY");
    let cloned = clone(&Context::background(), p, vec![]).await.unwrap();
    assert_eq!(cloned.base_config().model_options.gateway(), "");
    assert_eq!(cloned.base_config().model_config.base_url, cfg.base_url);
}

/// Go `TestRegistryGoogleEndpointEnvironmentPrecedence` (gemini and vertex):
/// `GOOGLE_GEMINI_BASE_URL`/`GOOGLE_VERTEX_BASE_URL` apply when `base_url`
/// is omitted; an explicit `base_url` wins.
#[tokio::test]
async fn registry_google_endpoint_environment_precedence() {
    let _lock = env_lock().await;
    for (backend, var) in [
        ("gemini", "GOOGLE_GEMINI_BASE_URL"),
        ("vertex", "GOOGLE_VERTEX_BASE_URL"),
    ] {
        let env_srv = server("").await;
        let explicit_srv = server("").await;
        let _env = EnvGuard::set(var, &env_srv.uri());
        for explicit in [false, true] {
            let mut cfg = ModelConfig::new("google", "gemini-2.0-flash");
            if explicit {
                cfg.base_url = explicit_srv.uri();
            }
            let mut opts = vec![];
            if backend == "vertex" {
                cfg.provider_opts
                    .insert("project".into(), json!("test-project"));
                cfg.provider_opts
                    .insert("location".into(), json!("us-central1"));
                let source: options::TokenSource =
                    Arc::new(|_| Box::pin(async { Ok("test-token".to_owned()) }));
                opts.push(options::with_token_source(source));
            }
            let p = new_default_registry()
                .new_provider(
                    &Context::background(),
                    &cfg,
                    map_env(&[("GOOGLE_API_KEY", "test-key")]),
                    opts,
                )
                .await
                .unwrap();
            // Only the endpoint matters; the scripted reply is not a valid stream.
            let _ = p
                .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
                .await;
            let (hit, missed) = if explicit {
                (&explicit_srv, &env_srv)
            } else {
                (&env_srv, &explicit_srv)
            };
            let before = missed.received_requests().await.unwrap().len();
            assert!(
                !hit.received_requests().await.unwrap().is_empty(),
                "{backend} explicit={explicit}"
            );
            assert_eq!(
                missed.received_requests().await.unwrap().len(),
                before,
                "{backend} explicit={explicit}"
            );
        }
    }
}
