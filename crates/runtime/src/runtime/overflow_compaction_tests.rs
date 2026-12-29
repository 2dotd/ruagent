//! Port of docker-agent `pkg/runtime/overflow_compaction_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Result};

use crate::agent::Agent;
use crate::modelerrors::{to_error, ContextOverflowError};
use crate::runtime::local::{ModelDefinition, ModelStore, DEFAULT_MAX_OVERFLOW_COMPACTIONS};
use crate::runtime::{Event, LocalRuntime, Runtime};
use crate::session::Session;
use crate::team::Team;
use crate::testutil::{FakeProvider, Script};

struct Store;

#[async_trait]
impl ModelStore for Store {
    async fn get_model(&self, _ctx: &Context, id: &ModelId) -> Result<ModelDefinition> {
        Ok(ModelDefinition {
            name: id.model.clone(),
            context_limit: 100,
            cost: None,
        })
    }
}

/// Go `runOverflowSession`: drives a session against a model that always
/// overflows and reports started compactions plus the final error event.
async fn run_overflow_session(rt: &LocalRuntime) -> (usize, bool) {
    let sess = Session::new().with_user_message("Hello").shared();
    let mut rx = rt.run_stream(&Context::background(), sess);
    let mut compactions = 0;
    let mut saw_error = false;
    while let Some(event) = rx.recv().await {
        match event {
            Event::SessionCompaction { ref status, .. } if status == "started" => {
                compactions += 1;
            }
            Event::Error { .. } => saw_error = true,
            _ => {}
        }
    }
    (compactions, saw_error)
}

fn overflow_provider() -> Arc<FakeProvider> {
    FakeProvider::with_scripts(
        "test/overflow-model",
        vec![Script::fail_with(|| {
            to_error(ContextOverflowError::wrap("prompt is too long"))
        })],
    )
}

// Go TestWithMaxOverflowCompactions_Zero.
#[tokio::test]
async fn with_max_overflow_compactions_zero() {
    let a = Agent::builder("root", "test")
        .with_model(overflow_provider())
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(true)
        .with_max_overflow_compactions(0)
        .with_model_store(Arc::new(Store))
        .build()
        .unwrap();

    let (compactions, saw_error) = run_overflow_session(&rt).await;
    assert_eq!(
        compactions, 0,
        "with cap 0, no compaction should be attempted"
    );
    assert!(saw_error, "overflow should surface as an ErrorEvent");
}

// Go TestWithMaxOverflowCompactions_Negative.
#[tokio::test]
async fn with_max_overflow_compactions_negative() {
    let a = Agent::builder("root", "test")
        .with_model(FakeProvider::new("test/mock-model"))
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_max_overflow_compactions(-5)
        .build()
        .unwrap();

    assert_eq!(
        rt.inner.max_overflow_compactions, 0,
        "negative caps should clamp to 0"
    );
}

// Go TestWithMaxOverflowCompactions_Default.
#[tokio::test]
async fn with_max_overflow_compactions_default() {
    let a = Agent::builder("root", "test")
        .with_model(overflow_provider())
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(true)
        .with_model_store(Arc::new(Store))
        .build()
        .unwrap();

    assert_eq!(
        rt.inner.max_overflow_compactions,
        DEFAULT_MAX_OVERFLOW_COMPACTIONS
    );
    let (compactions, saw_error) = run_overflow_session(&rt).await;
    assert!(
        compactions <= DEFAULT_MAX_OVERFLOW_COMPACTIONS as usize,
        "compactions exceeded the configured cap"
    );
    assert!(saw_error, "overflow should surface as an ErrorEvent");
}
