//! Ports of `catalog_alias_test.go` (docker-agent): configured provider
//! aliases (`fireworks`→`fireworks-ai`, `together`→`togetherai`,
//! `moonshot`→`moonshotai`, `opencode-zen`→`opencode`) resolve against the
//! models.dev catalogue while preserving multimodal (image) capabilities
//! through alias translation, capability overrides, and direct-vs-catalogue
//! precedence, with `max_tokens` clamped against the catalogue context
//! window.
//!
//! Deviations (recorded in docs/port/model.md):
//! - Go drives the catalogue through `embedded.Snapshot()`; the Rust store is
//!   an in-memory `Store`, so the rows synthesise the same entries. Limits
//!   chosen so the output-limit → context-clamp path is exercised
//!   (output 32_768 > context 16_384 − 1_024 ⇒ want 15_360).
//! - Go asserts supported images arrive as `image_url` data-URL parts; the
//!   Rust attachment converter now pins those same two wire values.
//! - wiremock rebuilds origin-form request URLs as `http://localhost{path}`,
//!   so Go's full-URL assert becomes a path + Host header assert.

use super::client::tests::{sse, CHAT_SSE};
use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{CapabilitiesConfig, ModelConfigExt};
use crate::modelinfo::resolve_caps;
use crate::modelsdev::{new_id, Limit, Modalities, Model, Store};
use crate::provider::options::with_models_dev_store;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{
    Document, DocumentSource, Message, MessagePart, MessagePartType, MessageRole,
};
use ruagent_core::provider::Provider;
use ruagent_core::tools::ToolCall;
use serde_json::{json, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer};

/// Go provider table: (configured, catalog, model).
const PROVIDERS: [(&str, &str, &str); 9] = [
    (
        "fireworks",
        "fireworks-ai",
        "accounts/fireworks/models/kimi-k3",
    ),
    ("together", "togetherai", "Qwen/Qwen3.8-Flash"),
    ("moonshot", "moonshotai", "kimi-k3"),
    ("opencode-zen", "opencode", "kimi-k3"),
    ("ovhcloud", "ovhcloud", "Qwen3.5-397B-A17B"),
    (
        "fireworks-ai",
        "fireworks-ai",
        "accounts/fireworks/models/kimi-k3",
    ),
    ("togetherai", "togetherai", "Qwen/Qwen3.8-Flash"),
    ("moonshotai", "moonshotai", "kimi-k3"),
    ("opencode", "opencode", "kimi-k3"),
];

const MODES: [&str; 6] = [
    "snapshot vision",
    "text only",
    "unknown",
    "override disables",
    "override enables",
    "direct text wins",
];

/// "Snapshot" catalogue limits: output 32_768 exceeds context 16_384 − 1_024,
/// so the payload's `max_tokens` must clamp to 15_360.
const VISION_LIMIT: Limit = Limit {
    context: 16_384,
    output: 32_768,
};
const NO_LIMIT: Limit = Limit {
    context: 0,
    output: 0,
};
const VISION: &[&str] = &["text", "image"];
const TEXT: &[&str] = &["text"];

/// One Go subtest's store/caps setup.
struct Case {
    model: String,
    entries: Vec<(&'static str, &'static str, &'static [&'static str], Limit)>,
    override_caps: Option<CapabilitiesConfig>,
    want_images: bool,
}

/// Go's per-mode switch over the embedded snapshot.
fn case_for(provider: (&'static str, &'static str, &'static str), mode: &str) -> Case {
    let (configured, catalog, model) = provider;
    match mode {
        "snapshot vision" => Case {
            model: model.into(),
            entries: vec![(catalog, model, VISION, VISION_LIMIT)],
            override_caps: None,
            want_images: true,
        },
        "text only" => Case {
            model: "text-only".into(),
            entries: vec![(catalog, "text-only", TEXT, NO_LIMIT)],
            override_caps: None,
            want_images: false,
        },
        "unknown" => Case {
            model: "unknown-catalog-model".into(),
            entries: vec![(catalog, model, VISION, VISION_LIMIT)],
            override_caps: None,
            want_images: false,
        },
        "override disables" => Case {
            model: model.into(),
            entries: vec![(catalog, model, VISION, VISION_LIMIT)],
            override_caps: Some(CapabilitiesConfig {
                image: false,
                ..Default::default()
            }),
            want_images: false,
        },
        "override enables" => Case {
            model: "text-only".into(),
            entries: vec![(catalog, "text-only", TEXT, NO_LIMIT)],
            override_caps: Some(CapabilitiesConfig {
                image: true,
                ..Default::default()
            }),
            want_images: true,
        },
        _ => {
            // "direct text wins": the catalogue entry is vision, but a direct
            // entry under the configured provider for the same model is text;
            // the exact ID beats the canonical fallback. ovhcloud's catalogue
            // key is lowercased (Go's snapshot quirk).
            let catalog_model = if configured == "ovhcloud" {
                "qwen3.5-397b-a17b"
            } else {
                model
            };
            let mut entries = vec![(catalog, catalog_model, VISION, NO_LIMIT)];
            entries.push((configured, model, TEXT, NO_LIMIT));
            Case {
                model: model.into(),
                entries,
                override_caps: None,
                want_images: false,
            }
        }
    }
}

fn store_with(entries: &[(&str, &str, &[&str], Limit)]) -> Arc<Store> {
    let mut store = Store::new();
    for (provider, model, input, limit) in entries {
        store = store.with_model(
            new_id(provider, model),
            Model {
                modalities: Modalities {
                    input: input.iter().map(|i| (*i).to_string()).collect(),
                    ..Default::default()
                },
                limit: limit.clone(),
                ..Default::default()
            },
        );
    }
    Arc::new(store)
}

/// Go `imagePart`: an inline image/png document.
fn doc_part(name: &str, data: u8) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.into(),
            mime_type: "image/png".into(),
            source: DocumentSource {
                inline_data: vec![data],
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

async fn run_case(provider: (&'static str, &'static str, &'static str), mode: &str) {
    let (configured, _catalog, _model) = provider;
    let c = case_for(provider, mode);
    let label = format!("{configured}/{mode}");
    let store = store_with(&c.entries);

    // Go: the configured max_tokens is replaced by the catalogue output limit
    // when known, then clamped against the catalogue context window.
    let mut max_tokens = 32_000i64;
    let mut want_max_tokens = 32_000i64;
    if let Ok(m) = store.get_model(&new_id(configured, &c.model)) {
        if m.limit.output > 0 {
            max_tokens = m.limit.output;
            want_max_tokens = max_tokens;
            if m.limit.context > 0 {
                want_max_tokens = want_max_tokens.min((m.limit.context - 1024).max(1));
            }
        }
    }

    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(CHAT_SSE))
        .mount(&srv)
        .await;

    let mut cfg = ModelConfig::new(configured, &c.model);
    cfg.base_url = format!("{}/configured/v1", srv.uri());
    cfg.token_key = "CATALOG_TEST_TOKEN".into();
    cfg.max_tokens = Some(max_tokens);
    cfg.provider_opts
        .insert("api_type".into(), json!("openai_chatcompletions"));
    cfg.capabilities = c.override_caps;

    let client = Client::new(
        &Context::background(),
        cfg,
        Arc::new(MapEnvProvider::new([
            ("CATALOG_TEST_TOKEN", "fake-configured-token"),
            ("OPENAI_API_KEY", "fake-wrong-token"),
        ])),
        vec![with_models_dev_store(store)],
    )
    .await
    .unwrap();

    // Go's three-message conversation: user text+image, assistant tool call,
    // tool result text+image.
    let messages = vec![
        Message {
            role: MessageRole::User,
            multi_content: vec![
                text_part("describe the attachment"),
                doc_part("attachment.png", 1),
            ],
            ..Default::default()
        },
        Message {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall::function("call-image", "read_file", "{}")],
            ..Default::default()
        },
        Message {
            role: MessageRole::Tool,
            tool_call_id: "call-image".into(),
            multi_content: vec![text_part("image loaded"), doc_part("tool.png", 2)],
            ..Default::default()
        },
    ];

    let stream = client
        .create_chat_completion_stream(&Context::background(), &messages, &[])
        .await
        .unwrap();
    // Go requires every Recv error to be io.EOF: no intermediate error.
    for chunk in stream.collect::<Vec<_>>().await {
        chunk.unwrap();
    }

    let requests = srv.received_requests().await.unwrap();
    let req = requests.first().expect("no request captured");
    // wiremock rebuilds origin-form request URLs as `http://localhost{path}`
    // (request.rs), so Go's full-URL assert becomes path + Host header here.
    assert_eq!(req.url.path(), "/configured/v1/chat/completions", "{label}");
    assert_eq!(
        req.headers.get("host").and_then(|v| v.to_str().ok()),
        Some(srv.uri().trim_start_matches("http://")),
        "{label}"
    );
    assert_eq!(
        req.headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer fake-configured-token"),
        "{label}"
    );
    let payload: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(payload["model"], json!(c.model), "{label}");
    assert_eq!(payload["max_tokens"], json!(want_max_tokens), "{label}");

    // The alias/override resolution that decides image preservation. Go
    // asserts the wire payload here; see the module doc for the deviation.
    assert_eq!(client.caps().supports_image(), c.want_images, "{label}");
    let mut image_urls = Vec::new();
    let mut tool_image_urls = Vec::new();
    for msg in payload["messages"].as_array().unwrap_or(&Vec::new()) {
        let role = msg["role"].as_str().unwrap_or_default();
        if role != "user" && role != "tool" {
            continue;
        }
        let parts = match &msg["content"] {
            Value::Array(parts) => parts.clone(),
            _ => Vec::new(),
        };
        for part in parts {
            if role == "tool"
                && part["type"] == "text"
                && part["text"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("data:image/"))
            {
                tool_image_urls.push(part["text"].clone());
            }
            if part["type"] == "image_url" {
                image_urls.push(part["image_url"]["url"].clone());
            }
        }
    }
    if c.want_images {
        assert_eq!(
            image_urls,
            vec![
                json!("data:image/png;base64,AQ=="),
                json!("data:image/png;base64,Ag=="),
            ],
            "{label}: {image_urls:?}"
        );
    } else {
        assert!(image_urls.is_empty(), "{label}: {image_urls:?}");
    }
    assert!(tool_image_urls.is_empty(), "{label}: {tool_image_urls:?}");
}

/// Go `TestChatCompletions_CatalogAliasesPreserveImages` (table-driven:
/// 9 provider rows × 6 modes).
#[tokio::test]
async fn chat_completions_catalog_aliases_preserve_images() {
    for provider in PROVIDERS {
        for mode in MODES {
            run_case(provider, mode).await;
        }
    }
}

/// Edge case Go doesn't cover: a provider that is not a legacy alias gets no
/// canonical fallback, so a catalogue entry under another provider is not
/// found and capabilities stay text-only.
#[test]
fn unknown_alias_provider_has_no_canonical_fallback() {
    let store = Store::new().with_model(
        new_id("fireworks-ai", "kimi-k3"),
        Model {
            modalities: Modalities {
                input: vec!["text".into(), "image".into()],
                ..Default::default()
            },
            ..Default::default()
        },
    );
    // The legacy alias does fall back to the canonical entry.
    assert!(resolve_caps(Some(&store), &new_id("fireworks", "kimi-k3"), None).supports_image());
    // An unrelated provider name has no mapping and no exact entry.
    assert!(store.get_model(&new_id("mystery", "kimi-k3")).is_err());
    assert!(!resolve_caps(Some(&store), &new_id("mystery", "kimi-k3"), None).supports_image());
}

/// Edge case Go doesn't cover: an empty model name is an invalid ID — no
/// store hit and no capabilities, even for a legacy alias provider.
#[test]
fn empty_model_name_has_no_capabilities() {
    let store = Store::new().with_model(
        new_id("fireworks-ai", "kimi-k3"),
        Model {
            modalities: Modalities {
                input: vec!["text".into(), "image".into()],
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(store.get_model(&new_id("fireworks", "")).is_err());
    assert!(!resolve_caps(Some(&store), &new_id("fireworks", ""), None).supports_image());
}
