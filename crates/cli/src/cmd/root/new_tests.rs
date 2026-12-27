//! Port of docker-agent `cmd/root/new_max_iterations_test.go`.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::chat::Message;
use ruagent_core::provider::{MessageStream, ModelId, Provider};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Result};
use ruagent_runtime::agent::Agent;
use ruagent_runtime::session::Session;
use ruagent_runtime::team::Team;

use super::{creator_model_providers, new_session_max_iterations};

/// `providerNameStub` reports a provider name without opening a model
/// client.
struct ProviderNameStub {
    name: String,
}

#[async_trait]
impl Provider for ProviderNameStub {
    fn id(&self) -> ModelId {
        ModelId::new(self.name.clone(), "m")
    }

    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> Result<MessageStream> {
        // Go returns (nil, nil) — a stream that was never meant to be
        // opened. Rust requires an Ok stream; empty is the closest stand-in
        // and the tests never call it.
        Ok(Box::pin(futures::stream::empty()))
    }
}

/// Go `team.New(team.WithAgents(agent.New("root", "", opts...)))` with one
/// `agent.WithModel(providerNameStub{name})` per name.
fn team_with_models(names: &[&str]) -> Team {
    let mut builder = Agent::builder("root", "");
    for name in names {
        builder = builder.with_model(Arc::new(ProviderNameStub {
            name: (*name).to_string(),
        }));
    }
    Team::new(vec![builder.build()])
}

/// Go `TestNewSessionMaxIterations`.
#[test]
fn test_new_session_max_iterations() {
    let tests: Vec<(&str, i64, Vec<&str>, i64)> = vec![
        ("omitted flag on dmr", 0, vec!["dmr"], 20),
        ("omitted flag on DMR", 0, vec!["DMR"], 20),
        ("omitted flag on openai", 0, vec!["openai"], 0),
        ("omitted flag with no model", 0, vec![], 0),
        ("explicit limit on dmr", 7, vec!["dmr"], 7),
        ("explicit limit on openai", 4, vec!["openai"], 4),
        ("dmr among several models", 0, vec!["openai", "dmr"], 20),
    ];

    for (name, explicit, providers, want) in tests {
        let tm = team_with_models(&providers);

        let got = new_session_max_iterations(explicit, Some(&tm));
        assert_eq!(got, want, "{name}");

        let sess = Session::new().with_max_iterations(got as i32);
        assert_eq!(
            sess.max_iterations, want as i32,
            "{name}: the session stores the value passed to WithMaxIterations; 0 is unlimited"
        );
    }

    // Go `t.Run("nil team", …)`: an explicit non-zero still wins with no
    // team; zero stays unlimited.
    assert_eq!(new_session_max_iterations(0, None), 0);
    assert_eq!(new_session_max_iterations(3, None), 3);
}

/// Rust-only companion to the nil-team subtest: `creator_model_providers`
/// mirrors Go's nil-team guard (empty list, no panic).
#[test]
fn test_creator_model_providers_nil_team() {
    assert!(creator_model_providers(None).is_empty());
    let tm = team_with_models(&["openai", "dmr"]);
    assert_eq!(creator_model_providers(Some(&tm)), vec!["openai", "dmr"]);
}
