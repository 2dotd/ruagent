//! Tests for `inspection.rs`. Go ships no tests for this package; these pin
//! every documented behavior with fake toolsets standing in for the
//! capability seams (Named, Kinder, Statable, Restartable, Describer,
//! StartableToolSet).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use ruagent_config::latest::{AgentConfig, InlineSkill, SkillsConfig, Toolset};
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Result};
use ruagent_tools::capabilities::{Describer, Kinder, Named, Restartable, Startable};
use ruagent_tools::lifecycle::{State, StateInfo};
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use ruagent_tools::status::Statable;
use tokio::sync::Notify;

use super::inspection::{
    agent_option_flags, config_skill_names, declared_tool_names, lifecycle_state_for_unsupervised,
    started_tool_names, toolset_details, toolset_state_bucket,
};
use super::*;
use crate::agent::Agent;
use crate::team::Team;
use crate::testutil::FakeProvider;

/// A toolset whose optional capabilities are exposed only when configured,
/// mirroring Go interface assertions on concrete types.
#[derive(Default)]
struct FakeToolSet {
    tools: Vec<&'static str>,
    name: Option<&'static str>,
    kind: Option<&'static str>,
    description: Option<&'static str>,
    state: Option<(State, i32)>,
    restartable: bool,
    /// Blocks `start` until notified (start-in-flight probe).
    start_gate: Option<Arc<Notify>>,
}

impl Named for FakeToolSet {
    fn name(&self) -> String {
        self.name.unwrap_or_default().into()
    }
}
impl Kinder for FakeToolSet {
    fn kind(&self) -> String {
        self.kind.unwrap_or_default().into()
    }
}
impl Describer for FakeToolSet {
    fn describe(&self) -> String {
        self.description.unwrap_or_default().into()
    }
}
impl Statable for FakeToolSet {
    fn state(&self) -> StateInfo {
        let (state, restart_count) = self.state.unwrap_or((State::READY, 0));
        StateInfo {
            state,
            since: Instant::now(),
            last_error: None,
            restart_count,
        }
    }
}
#[async_trait]
impl Restartable for FakeToolSet {
    async fn restart(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}
#[async_trait]
impl Startable for FakeToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        if let Some(gate) = &self.start_gate {
            gate.notified().await;
        }
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl ToolSet for FakeToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(self
            .tools
            .iter()
            .map(|n| Tool {
                name: (*n).into(),
                ..Default::default()
            })
            .collect())
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        fn boxed<T: ?Sized + 'static>(a: Arc<T>) -> Option<Box<dyn Any + Send + Sync>>
        where
            Arc<T>: Send + Sync,
        {
            Some(Box::new(a))
        }
        if self.name.is_some() && cap == TypeId::of::<Arc<dyn Named>>() {
            return boxed::<dyn Named>(self);
        }
        if self.kind.is_some() && cap == TypeId::of::<Arc<dyn Kinder>>() {
            return boxed::<dyn Kinder>(self);
        }
        if self.description.is_some() && cap == TypeId::of::<Arc<dyn Describer>>() {
            return boxed::<dyn Describer>(self);
        }
        if self.state.is_some() && cap == TypeId::of::<Arc<dyn Statable>>() {
            return boxed::<dyn Statable>(self);
        }
        if self.restartable && cap == TypeId::of::<Arc<dyn Restartable>>() {
            return boxed::<dyn Restartable>(self);
        }
        if cap == TypeId::of::<Arc<dyn Startable>>() {
            return boxed::<dyn Startable>(self);
        }
        None
    }
}

fn fake(f: FakeToolSet) -> Arc<dyn ToolSet> {
    Arc::new(f)
}

fn startable(inner: Arc<dyn ToolSet>) -> Arc<StartableToolSet> {
    StartableToolSet::new(inner, StartableOpts::default())
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn unique_names_drops_empty_and_duplicates_in_first_seen_order() {
    let names = strings(&["b", "", "A", "b", "c", "a"]);
    assert_eq!(strings(&["b", "A", "c", "a"]), unique_names(names, false));
}

#[test]
fn unique_names_sorted_is_case_insensitive() {
    let names = strings(&["beta", "", "Alpha", "beta", "charlie"]);
    assert_eq!(
        strings(&["Alpha", "beta", "charlie"]),
        unique_names(names, true)
    );
    assert!(unique_names(Vec::new(), true).is_empty());
}

#[test]
fn toolset_state_bucket_collapses_lifecycle_states() {
    assert_eq!(ToolsetState::Error, toolset_state_bucket(State::FAILED));
    assert_eq!(ToolsetState::Stopped, toolset_state_bucket(State::STOPPED));
    for s in [
        State::READY,
        State::DEGRADED,
        State::STARTING,
        State::RESTARTING,
    ] {
        assert_eq!(ToolsetState::Started, toolset_state_bucket(s), "{s}");
    }
    assert_eq!("started", ToolsetState::Started.as_str());
    assert_eq!("stopped", ToolsetState::Stopped.as_str());
    assert_eq!("error", ToolsetState::Error.as_str());
}

#[test]
fn declared_tool_names_keys_by_name_then_type_and_skips_open_toolsets() {
    let cfg = AgentConfig {
        toolsets: vec![
            Toolset {
                name: "docs".into(),
                r#type: "mcp".into(),
                tools: strings(&["search"]),
                ..Default::default()
            },
            Toolset {
                r#type: "filesystem".into(),
                tools: strings(&["read_file", "write_file"]),
                ..Default::default()
            },
            // No allow-list: serves all tools, so omitted.
            Toolset {
                r#type: "shell".into(),
                ..Default::default()
            },
            // No key at all.
            Toolset {
                tools: strings(&["x"]),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let got = declared_tool_names(&cfg);
    assert_eq!(2, got.len());
    assert_eq!(strings(&["search"]), got["docs"]);
    assert_eq!(strings(&["read_file", "write_file"]), got["filesystem"]);
}

#[test]
fn config_skill_names_merges_inline_include_and_used_groups_sorted() {
    let cfg = AgentConfig {
        skills: SkillsConfig {
            sources: strings(&["local"]),
            include: strings(&["beta", "alpha"]),
            inline: vec![InlineSkill {
                name: "Zeta".into(),
                ..Default::default()
            }],
        },
        use_skills: strings(&["alpha", "gamma", ""]),
        ..Default::default()
    };
    assert_eq!(
        strings(&["alpha", "beta", "gamma", "Zeta"]),
        config_skill_names(&cfg)
    );
}

#[test]
fn agent_option_flags_reads_agent_values_and_code_mode_from_config() {
    let a = Agent::builder("a", "")
        .with_add_date(true)
        .with_add_environment_info(true)
        .with_redact_secrets(true)
        .build();
    let cfg = AgentConfig {
        code_mode_tools: true,
        ..Default::default()
    };
    assert_eq!(
        strings(&[
            "add-date",
            "add-environment-info",
            "redact-secrets",
            "code-mode-tools"
        ]),
        agent_option_flags(&a, Some(&cfg))
    );
    // Code mode is only knowable from the retained config.
    assert_eq!(
        strings(&["add-date", "add-environment-info", "redact-secrets"]),
        agent_option_flags(&a, None)
    );
    assert!(agent_option_flags(&Agent::new("b", ""), None).is_empty());
}

#[test]
fn toolset_name_prefers_named_then_fallback() {
    let named = fake(FakeToolSet {
        name: Some("docs"),
        ..Default::default()
    });
    assert_eq!("docs", toolset_name(&named, "fallback"));
    // Named is found through the startable wrapper.
    let wrapped: Arc<dyn ToolSet> = startable(named);
    assert_eq!("docs", toolset_name(&wrapped, "fallback"));
    let anonymous = fake(FakeToolSet::default());
    assert_eq!("fallback", toolset_name(&anonymous, "fallback"));
}

#[tokio::test]
async fn toolset_status_reads_supervised_state_kind_and_restartability() {
    let ts = fake(FakeToolSet {
        name: Some("lsp"),
        kind: Some("LSP"),
        description: Some("lsp(gopls)"),
        state: Some((State::DEGRADED, 3)),
        restartable: true,
        ..Default::default()
    });
    let status = toolset_status(&ts).await;
    assert_eq!("lsp", status.name);
    assert_eq!("LSP", status.kind);
    assert_eq!("lsp(gopls)", status.description);
    assert_eq!(State::DEGRADED, status.state);
    assert_eq!(3, status.restart_count);
    assert!(status.restartable);
}

#[tokio::test]
async fn toolset_status_unsupervised_defaults_to_ready_and_uses_description_as_name() {
    let ts = fake(FakeToolSet {
        description: Some("mcp(stdio cmd=x)"),
        ..Default::default()
    });
    let status = toolset_status(&ts).await;
    assert_eq!(State::READY, status.state);
    assert_eq!("mcp(stdio cmd=x)", status.name);
    assert_eq!("", status.kind);
    assert!(!status.restartable);
}

#[tokio::test]
async fn toolset_status_of_startable_follows_its_probe_and_can_restart() {
    let inner = fake(FakeToolSet {
        name: Some("fs"),
        ..Default::default()
    });
    let s = startable(inner);
    let ts: Arc<dyn ToolSet> = s.clone();

    let before = toolset_status(&ts).await;
    assert_eq!(State::STOPPED, before.state, "not yet started");
    assert_eq!("fs", before.name);
    assert_eq!(s.can_restart(), before.restartable);

    s.start(&Context::background()).await.unwrap();
    assert_eq!(State::READY, toolset_status(&ts).await.state);
}

#[tokio::test]
async fn lifecycle_state_for_unsupervised_reports_in_flight_start_as_starting() {
    let gate = Arc::new(Notify::new());
    let s = startable(fake(FakeToolSet {
        start_gate: Some(gate.clone()),
        ..Default::default()
    }));
    let ts: Arc<dyn ToolSet> = s.clone();

    let starter = tokio::spawn({
        let s = s.clone();
        async move { s.start(&Context::background()).await }
    });
    // Wait until the start holds the lifecycle lock.
    let mut state = State::STOPPED;
    for _ in 0..200 {
        state = lifecycle_state_for_unsupervised(&ts).await;
        if state == State::STARTING {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(State::STARTING, state);
    assert!(
        started_tool_names(&Context::background(), &ts)
            .await
            .is_none(),
        "in-flight start must not block or list"
    );

    gate.notify_one();
    starter.await.unwrap().unwrap();
    assert_eq!(State::READY, lifecycle_state_for_unsupervised(&ts).await);
    // A plain (non-startable) toolset is ready by definition.
    assert_eq!(
        State::READY,
        lifecycle_state_for_unsupervised(&fake(FakeToolSet::default())).await
    );
}

#[tokio::test]
async fn started_tool_names_only_lists_started_toolsets() {
    let ctx = Context::background();
    let plain = fake(FakeToolSet {
        tools: vec!["a"],
        ..Default::default()
    });
    assert_eq!(
        None,
        started_tool_names(&ctx, &plain).await,
        "not startable"
    );

    let s = startable(fake(FakeToolSet {
        tools: vec!["read", "", "write"],
        ..Default::default()
    }));
    let ts: Arc<dyn ToolSet> = s.clone();
    assert_eq!(None, started_tool_names(&ctx, &ts).await, "not started yet");
    s.start(&ctx).await.unwrap();
    assert_eq!(
        Some(strings(&["read", "write"])),
        started_tool_names(&ctx, &ts).await
    );
}

#[tokio::test]
async fn toolset_details_prefers_live_names_then_declared_allow_list() {
    let ctx = Context::background();
    let live = startable(fake(FakeToolSet {
        name: Some("live"),
        tools: vec!["t1", "t2"],
        ..Default::default()
    }));
    live.start(&ctx).await.unwrap();
    let declared: Arc<dyn ToolSet> = startable(fake(FakeToolSet {
        name: Some("declared"),
        ..Default::default()
    }));
    let failed = fake(FakeToolSet {
        name: Some("broken"),
        kind: Some("MCP"),
        state: Some((State::FAILED, 0)),
        ..Default::default()
    });
    let a = Agent::builder("a", "")
        .with_tool_sets([live as Arc<dyn ToolSet>, declared, failed])
        .build();
    let cfg = AgentConfig {
        toolsets: vec![Toolset {
            name: "declared".into(),
            tools: strings(&["only_this"]),
            ..Default::default()
        }],
        ..Default::default()
    };

    let got = toolset_details(&ctx, &a, Some(&cfg)).await;
    assert_eq!(
        vec![
            ToolsetDetail {
                name: "live".into(),
                kind: String::new(),
                state: ToolsetState::Started,
                tools: strings(&["t1", "t2"]),
            },
            ToolsetDetail {
                name: "declared".into(),
                kind: String::new(),
                state: ToolsetState::Stopped,
                tools: strings(&["only_this"]),
            },
            ToolsetDetail {
                name: "broken".into(),
                kind: "MCP".into(),
                state: ToolsetState::Error,
                tools: Vec::new(),
            },
        ],
        got
    );
    assert!(toolset_details(&ctx, &Agent::new("empty", ""), None)
        .await
        .is_empty());
}

#[tokio::test]
async fn agent_config_info_combines_static_and_live_views() {
    let ctx = Context::background();
    let helper_b = Agent::new("beta", "");
    let helper_a = Agent::new("Alpha", "");
    let reviewer = Agent::new("reviewer", "");
    let root = Agent::builder("root", "")
        .with_sub_agents([helper_b.clone(), helper_a.clone(), helper_b.clone()])
        .with_handoffs([reviewer.clone()])
        .with_fallback_model(FakeProvider::new("openai/gpt-b"))
        .with_fallback_model(FakeProvider::new("anthropic/claude-a"))
        .with_fallback_model(FakeProvider::new("openai/gpt-b"))
        .with_max_iterations(7)
        .with_num_history_items(20)
        .with_max_consecutive_tool_calls(4)
        .with_add_date(true)
        .build();
    let team =
        Team::new(vec![root, helper_a, helper_b, reviewer]).with_agent_configs(HashMap::from([(
            "root".to_string(),
            AgentConfig {
                skills: SkillsConfig {
                    include: strings(&["review"]),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]));
    let svc = Service {
        team: &team,
        current_agent: "root".into(),
    };

    let info = svc.agent_config_info(&ctx, "root").await;
    assert_eq!(strings(&["Alpha", "beta"]), info.sub_agents);
    assert_eq!(strings(&["reviewer"]), info.handoffs);
    assert_eq!(
        strings(&["openai/gpt-b", "anthropic/claude-a"]),
        info.fallbacks,
        "fallbacks keep priority order"
    );
    assert_eq!(strings(&["review"]), info.skills);
    assert_eq!(7, info.max_iterations);
    assert_eq!(20, info.num_history_items);
    assert_eq!(4, info.max_consecutive_tool_calls);
    assert_eq!(strings(&["add-date"]), info.options);
    assert!(info.toolsets.is_empty());
    assert!(info.is_current);
    assert_eq!(
        Some(TOOL_EXECUTION_DOCKER_AGENT),
        info.execution_capabilities
            .as_ref()
            .map(|c| c.tool_execution.as_str())
    );

    // A non-current agent without retained config has no skills.
    let other = svc.agent_config_info(&ctx, "reviewer").await;
    assert!(!other.is_current);
    assert!(other.skills.is_empty());

    // Unknown agents yield the zero value.
    assert_eq!(
        AgentConfigInfo::default(),
        svc.agent_config_info(&ctx, "missing").await
    );
}
