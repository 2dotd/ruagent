//! Client-bound ports of `diagnostics_test.go`.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ruagent_core::chat::{Message, MessageRole};
use ruagent_core::provider::Provider;
use ruagent_core::tools::Tool;
use serde_json::json;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::Client;
use crate::config::environment::{self, MapEnvProvider};
use crate::config::{ModelConfig, ModelConfigExt};

thread_local! {
    static LOG_LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct LineCollector<'a>(&'a mut String);

impl Visit for LineCollector<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

#[derive(Clone, Default)]
struct DebugLogCapture;

impl Subscriber for DebugLogCapture {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= &tracing::Level::DEBUG
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if event.metadata().level() > &tracing::Level::DEBUG
            || !event
                .metadata()
                .target()
                .starts_with("ruagent_model::provider::gemini")
        {
            return;
        }
        LOG_LINES.with(|lines| {
            let mut line = String::new();
            event.record(&mut LineCollector(&mut line));
            lines.borrow_mut().push(line);
        });
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

struct LogGuard {
    _subscriber: tracing::subscriber::DefaultGuard,
}

impl LogGuard {
    fn start() -> Self {
        LOG_LINES.with(|lines| lines.borrow_mut().clear());
        Self {
            _subscriber: tracing::subscriber::set_default(DebugLogCapture),
        }
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        LOG_LINES.with(|lines| lines.borrow_mut().clear());
    }
}

fn captured_logs() -> String {
    LOG_LINES.with(|lines| lines.borrow().join("\n"))
}

fn env() -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::new([("GOOGLE_API_KEY", "test-key")]))
}

fn user_message(text: &str) -> Message {
    Message {
        role: MessageRole::User,
        content: text.to_owned(),
        ..Default::default()
    }
}

/// Go `TestCreateChatCompletionStream_DebugLogNeverLeaksToolSchemas`.
#[tokio::test(flavor = "current_thread")]
async fn create_chat_completion_stream_debug_log_never_leaks_tool_schemas() {
    const MARKER: &str = "SECRET_TOOL_DESCRIPTION_MARKER_E2E";

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw("data: [DONE]\n\n", "text/event-stream"),
        )
        .mount(&server)
        .await;

    let _logs = LogGuard::start();
    let mut cfg = ModelConfig::new("google", "gemini-4-neon");
    cfg.base_url = server.uri();
    let client = Client::new(&ruagent_core::Context::background(), cfg, env(), vec![])
        .await
        .unwrap();
    let tool = Tool {
        name: MARKER.to_owned(),
        description: MARKER.to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {"secret": {"type": "string", "description": MARKER}}
        }),
        ..Default::default()
    };

    let stream = client
        .create_chat_completion_stream(
            &ruagent_core::Context::background(),
            &[user_message("hello")],
            &[tool],
        )
        .await
        .unwrap();
    drop(stream);

    assert!(
        !captured_logs().contains(MARKER),
        "debug logs must never contain a tool name, description, or schema value"
    );
}

fn rust_source_files(root: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(root).unwrap_or_else(|e| panic!("read {}: {e}", root.display())) {
        let entry = entry.unwrap_or_else(|e| panic!("read entry under {}: {e}", root.display()));
        let path = entry.path();
        if path.is_dir() {
            rust_source_files(&path, files);
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.ends_with(".rs") && !name.ends_with("_test.rs") && !name.ends_with("_tests.rs") {
            files.push(path);
        }
    }
}

/// Go `TestSplitDiffView_NeverReferencedInToolOrRequestBuildingSource`.
#[test]
fn split_diff_view_never_referenced_in_tool_or_request_building_source() {
    let model = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates = model.parent().expect("model crate has crates parent");
    let roots = [
        model.join("src/provider/gemini"),
        crates.join("tools/src"),
        crates.join("runtime/src"),
    ];
    let needles = ["splitdiff", "split-diff", "split_diff"];

    for root in roots {
        let mut files = Vec::new();
        rust_source_files(&root, &mut files);
        for path in files {
            let source = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
                .to_lowercase();
            for needle in needles {
                assert!(
                    !source.contains(needle),
                    "{} must never reference split-diff: it is local-only UI state, never a tool/request field",
                    path.display()
                );
            }
        }
    }
}
