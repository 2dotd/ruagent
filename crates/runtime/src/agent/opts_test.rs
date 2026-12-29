//! Port of docker-agent `pkg/agent/opts_test.go`.
//!
//! `TestWithStructuredOutput` lives with the agent unit tests
//! (`structured_output_field`).

use std::any::TypeId;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use ruagent_config::latest::StructuredOutput;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Result};
use ruagent_tools::capabilities::Startable;
use ruagent_tools::startable::{StartableOpts, StartableToolSet};

use super::agent_test::{cap, err};
use crate::agent::Agent;

/// Go `flakyStartToolset`: the first `Start` fails.
#[derive(Default)]
struct FlakyStartToolSet {
    calls: AtomicUsize,
}

#[async_trait]
impl ToolSet for FlakyStartToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        cap(c, self as Arc<dyn Startable>)
    }
}

#[async_trait]
impl Startable for FlakyStartToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(err("no events channel available for elicitation"));
        }
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

/// Go `trackingStartToolset`: counts `Start`/`Stop`.
#[derive(Default)]
struct TrackingStartToolSet {
    starts: AtomicUsize,
    stops: AtomicUsize,
}

#[async_trait]
impl ToolSet for TrackingStartToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        cap(c, self as Arc<dyn Startable>)
    }
}

#[async_trait]
impl Startable for TrackingStartToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn test_startable_tool_set_retries_after_failure() {
    let ctx = Context::background();
    let inner = Arc::new(FlakyStartToolSet::default());
    let ts = StartableToolSet::new(inner.clone(), StartableOpts::default());

    assert!(ts.start(&ctx).await.is_err());
    assert!(!ts.is_started().await);

    ts.start(&ctx).await.unwrap();
    assert!(ts.is_started().await);

    // Once started, Start does not reach the inner toolset again.
    ts.start(&ctx).await.unwrap();
    assert_eq!(inner.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_startable_tool_set_restart_after_stop() {
    let ctx = Context::background();
    let inner = Arc::new(TrackingStartToolSet::default());
    let ts = StartableToolSet::new(inner.clone(), StartableOpts::default());

    ts.start(&ctx).await.unwrap();
    assert!(ts.is_started().await);
    assert_eq!(inner.starts.load(Ordering::SeqCst), 1);

    // Stop resets the started latch so a later Start re-initializes.
    ts.stop(&ctx).await.unwrap();
    assert!(!ts.is_started().await);
    assert_eq!(inner.stops.load(Ordering::SeqCst), 1);

    ts.start(&ctx).await.unwrap();
    assert!(ts.is_started().await);
    assert_eq!(inner.starts.load(Ordering::SeqCst), 2);
}

fn structured(name: &str, mode: &str, schema: serde_json::Value) -> StructuredOutput {
    StructuredOutput {
        name: name.into(),
        mode: mode.into(),
        schema: serde_json::from_value(schema).unwrap(),
        ..Default::default()
    }
}

// Deviation: Go re-applies `WithStructuredOutput` to the built agent to reset
// the compile cache. Rust opts only exist on the builder, so the reset half
// is pinned as "an agent built again from the same config compiles a fresh
// tool".
#[test]
fn test_structured_output_tool_compiled_once_and_reset_by_opt() {
    let tool_mode = structured("result", "tool", serde_json::json!({"type": "object"}));

    let a = Agent::builder("root", "prompt")
        .with_structured_output(Some(tool_mode.clone()))
        .build();
    let first = a.structured_output_tool().unwrap().expect("compiled tool");
    let second = a.structured_output_tool().unwrap().expect("compiled tool");
    assert!(
        Arc::ptr_eq(&first, &second),
        "repeated calls reuse the cache"
    );

    let rebuilt = Agent::builder("root", "prompt")
        .with_structured_output(Some(tool_mode))
        .build();
    let third = rebuilt
        .structured_output_tool()
        .unwrap()
        .expect("compiled tool");
    assert!(
        !Arc::ptr_eq(&first, &third),
        "a new opt application recompiles"
    );

    let native = Agent::builder("native", "prompt")
        .with_structured_output(Some(structured(
            "result",
            "",
            serde_json::json!({"type": "object"}),
        )))
        .build();
    assert!(
        native.structured_output_tool().unwrap().is_none(),
        "native mode compiles nothing"
    );

    assert!(
        Agent::new("bare", "prompt")
            .structured_output_tool()
            .unwrap()
            .is_none()
    );

    let broken = Agent::builder("broken", "prompt")
        .with_structured_output(Some(structured(
            "broken",
            "tool",
            serde_json::json!({"type": 42}),
        )))
        .build();
    let e = broken.structured_output_tool().unwrap_err();
    assert!(e.to_string().contains("schema"), "{e}");
}
