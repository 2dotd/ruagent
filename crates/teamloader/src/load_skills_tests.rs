//! Port of docker-agent `pkg/teamloader/skills_toolsets_test.go` (4 tests)
//! and `skills_filter_test.go` (13 tests): the skills ToolSet wired through
//! `load_with_config`, plus the staged skills helpers in `loader.rs`.
//!
//! Deviations from Go:
//! - `t.Setenv("OPENAI_API_KEY", "dummy")` is not needed: the ruagent
//!   openai client holds `api_key: Option<String>` and resolves lazily.
//! - Go's `withTestProviderRegistry()` test registry registers every
//!   builtin toolset; the ruagent test registries below register only the
//!   types these YAMLs reference (`shell`, `worker`).
//! - Go's `require.Same` (pointer identity) becomes `Arc::ptr_eq`.
//! - Go's `t.Cleanup(tm.StopToolSets)` has no Rust counterpart; test 4
//!   stops the team inline (same assertions) and the spawned worker task
//!   is reclaimed at test-runtime shutdown.
//! - Go's nil-vs-empty-slice distinction in `filterSkillsByName(loaded, nil)`
//!   collapses to a single `&[]` call.
//! - The 13 filter/inline-helper tests intentionally duplicate the staged
//!   helper tests in `loader::tests` (1:1 file parity with the Go tests;
//!   noted in `docs/port/teamloader.md`).

use std::any::{Any, TypeId};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::InlineSkill;
use ruagent_configload::config::new_bytes_source;
use ruagent_core::tools::{NoopRuntime, Tool};
use ruagent_core::Result;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_tools::builtin::skills::{PreparedSkillFork, RunSkillArgs};
use ruagent_tools::capabilities::Runnable;
use ruagent_tools::graph;
use ruagent_tools::skills::Skill;
use ruagent_tools::start_coordinator::StartOutcomeKind;
use tokio::sync::mpsc;

use super::*;
use crate::registry::new_toolset_registry;
use crate::testutil::shell_creator;

// ---- harness ---------------------------------------------------------------

/// Go `Load(t.Context(), config.NewBytesSource(name, data),
/// &config.RuntimeConfig{}, withTestProviderRegistry()...)`.
async fn load_yaml(name: &str, yaml: &str, opts: LoadOptions) -> LoadResult {
    let source = new_bytes_source(name, yaml);
    let rc = RuntimeConfig::default();
    load_with_config(&Context::background(), &source, &rc, opts)
        .await
        .expect("load must succeed")
}

/// Go `withTestProviderRegistry()` minus the options these YAMLs do not
/// exercise (expander, code mode, toon, deferred); the toolset registry
/// carries only `shell`, the one type the fork-skill YAMLs reference.
fn test_opts() -> LoadOptions {
    LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(new_toolset_registry(std::collections::HashMap::from([(
            "shell".to_string(),
            shell_creator(),
        )])))
}

/// Go `skillSetFrom` (skills_toolsets_test.go:104): `tools.As[*skillstool.ToolSet]`.
fn skill_set_from(root: &Agent) -> Option<Arc<SkillsToolSet>> {
    root.tool_sets()
        .iter()
        .find_map(graph::as_::<SkillsToolSet>)
}

/// Go `skillSet.PrepareForkSubSession(...)` with the three `require` checks.
async fn prepare_builder(skill_set: &SkillsToolSet, ctx: &Context) -> PreparedSkillFork {
    let (prepared, failure, err) = skill_set
        .prepare_fork_sub_session(
            ctx,
            RunSkillArgs {
                name: "builder".to_string(),
                task: String::new(),
            },
            &NoopRuntime,
        )
        .await;
    err.expect("PrepareForkSubSession must not error");
    assert!(failure.is_none(), "PrepareForkSubSession must not fail");
    prepared.expect("prepared fork must not be nil")
}

// ---- skills_toolsets_test.go ------------------------------------------------

/// Go `TestForkSkillToolsets_Resolved`: an inline fork skill that declares
/// assistive toolsets has them resolved from the top-level toolsets section
/// and exposed through the agent's skills toolset, keyed by skill name.
#[tokio::test]
async fn fork_skill_toolsets_resolved() {
    let yaml = r#"toolsets:
  shell_ts:
    type: shell
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: builder
        description: Build things in an isolated context.
        context: fork
        toolsets:
          - shell_ts
        instructions: Do the build.
"#;
    let res = load_yaml("fork_toolsets.yaml", yaml, test_opts()).await;
    let team = res.team.expect("team must load");
    let root = team.agent("root").expect("root agent");

    let skill_set = skill_set_from(&root);
    assert!(skill_set.is_some(), "agent must expose a skills toolset");
    let skill_set = skill_set.unwrap();

    let prepared = prepare_builder(&skill_set, &Context::background()).await;
    assert_eq!(
        prepared.tool_sets.len(),
        1,
        "fork skill must carry its resolved assistive toolset"
    );
}

/// Go `TestForkSkillToolsets_AllowedToolsThreaded`: a fork skill's
/// allowed_tools list is threaded through to the prepared fork (it is
/// enforced against the inherited tools at runtime, see pkg/runtime).
#[tokio::test]
async fn fork_skill_toolsets_allowed_tools_threaded() {
    let yaml = r#"agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: auditor
        description: Read-only audit in an isolated context.
        context: fork
        allowed_tools:
          - read_file
        instructions: Inspect only.
"#;
    let res = load_yaml("fork_allowed.yaml", yaml, test_opts()).await;
    let team = res.team.expect("team must load");
    let root = team.agent("root").expect("root agent");

    let skill_set = skill_set_from(&root).expect("agent must expose a skills toolset");

    let (prepared, failure, err) = skill_set
        .prepare_fork_sub_session(
            &Context::background(),
            RunSkillArgs {
                name: "auditor".to_string(),
                task: "go".to_string(),
            },
            &NoopRuntime,
        )
        .await;
    err.expect("PrepareForkSubSession must not error");
    assert!(failure.is_none(), "PrepareForkSubSession must not fail");
    let prepared = prepared.expect("prepared fork must not be nil");
    assert_eq!(prepared.allowed_tools, vec!["read_file".to_string()]);
    assert!(prepared.tool_sets.is_empty());
}

/// Go `TestForkSkillToolsets_ReadonlyAgentFiltersMutatingTools`: a readonly
/// agent does not gain mutating tools through a fork skill's assistive
/// toolset: the agent-level readonly flag is applied to the skill's
/// toolset, so only read-only tools survive. Without this, a
/// `readonly: true` agent could call a mutating tool (e.g. shell) inside a
/// fork sub-session.
#[tokio::test]
async fn fork_skill_toolsets_readonly_agent_filters_mutating_tools() {
    let yaml = r#"toolsets:
  shell_ts:
    type: shell
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    readonly: true
    skills:
      - name: builder
        description: Build things in an isolated context.
        context: fork
        toolsets:
          - shell_ts
        instructions: Do the build.
"#;
    let res = load_yaml("fork_readonly.yaml", yaml, test_opts()).await;
    let team = res.team.expect("team must load");
    let root = team.agent("root").expect("root agent");

    let skill_set = skill_set_from(&root).expect("agent must expose a skills toolset");
    let prepared = prepare_builder(&skill_set, &Context::background()).await;
    assert_eq!(prepared.tool_sets.len(), 1);

    // Start and list the skill's toolset; the mutating shell tool must be
    // filtered out by the agent-level readonly flag, leaving only the
    // read-only-hinted tools.
    let ts = &prepared.tool_sets[0];
    if let Some(startable) = graph::as_::<StartableToolSet>(ts) {
        startable.start(&Context::background()).await.expect("start");
    }
    let listed = ts.tools(&Context::background()).await.expect("tools");
    for tool in &listed {
        assert_ne!(
            tool.name, "shell",
            "readonly agent must not expose the mutating shell tool via a fork skill"
        );
        assert_ne!(
            tool.name,
            "run_shell_background",
            "readonly agent must not expose mutating background-shell tools via a fork skill"
        );
    }
}

/// Go `TestForkSkillToolsetsOwnedUntilTeamShutdown`: the fork-skill worker
/// toolset is owned by the team (not per invocation): ordinary agent
/// startup leaves it stopped, repeated prepares share one lifecycle owner,
/// and only the team shutdown ends the worker.
#[tokio::test]
async fn fork_skill_toolsets_owned_until_team_shutdown() {
    let yaml = r#"toolsets:
  worker:
    type: worker
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    skills:
      - name: builder
        description: Build things.
        context: fork
        toolsets: [worker]
        instructions: Build.
"#;
    let (started_tx, mut started_rx) = mpsc::channel(1);
    let (finished_tx, mut finished_rx) = mpsc::channel(1);
    let inner = Arc::new(ForkWorker {
        started: started_tx,
        finished: finished_tx,
    });
    let worker_creator: crate::registry::ToolsetCreator = Arc::new(
        move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
            let inner = inner.clone();
            Box::pin(async move { Ok(inner as Arc<dyn ToolSet>) })
        },
    );
    let opts = test_opts().with_toolset_registry(new_toolset_registry(
        std::collections::HashMap::from([("worker".to_string(), worker_creator)]),
    ));
    let res = load_yaml("fork_worker.yaml", yaml, opts).await;
    let team = res.team.expect("team must load");
    let root = team.agent("root").expect("root agent");

    let ctx = Context::background();
    for outcome in root.start_tool_sets(&ctx, Duration::from_secs(1)) {
        let outcome = outcome.await.expect("start outcome must be delivered");
        assert_eq!(
            outcome.kind,
            StartOutcomeKind::Ready,
            "toolset must start ready, err: {:?}",
            outcome.err
        );
    }
    assert!(
        started_rx.try_recv().is_err(),
        "ordinary startup must not start assistive toolsets"
    );

    let skill_set = skill_set_from(&root).expect("agent must expose a skills toolset");
    let first = prepare_builder(&skill_set, &ctx).await;
    let second = prepare_builder(&skill_set, &ctx).await;
    assert_eq!(first.tool_sets.len(), 1);
    assert!(
        Arc::ptr_eq(&first.tool_sets[0], &second.tool_sets[0]),
        "invocations share the team-owned lifecycle"
    );
    let wrapper = graph::as_::<StartableToolSet>(&first.tool_sets[0])
        .expect("fork toolset must be a StartableToolSet");

    // Go: ctx, cancel := context.WithCancel(t.Context())
    let cancel_ctx = ctx.child();
    wrapper.start(&cancel_ctx).await.expect("wrapper start");
    let run_ctx = started_rx.recv().await.expect("worker must report its run context");
    // Go: cancel()
    cancel_ctx.cancel.cancel();
    wrapper.start(&ctx).await.expect("re-start must succeed");
    assert!(
        !run_ctx.is_cancelled(),
        "ending one invocation must not stop the shared worker"
    );
    // Go: tm.StopToolSets(ctx) with the cancelled ctx, then <-finished.
    team.stop_tool_sets(&cancel_ctx)
        .await
        .expect("team stop must succeed");
    finished_rx.recv().await.expect("worker must finish");
    assert!(run_ctx.is_cancelled());
    assert!(!wrapper.is_started().await);
}

/// Go `forkWorker` (skills_toolsets_test.go:231): a minimal `Runnable`
/// toolset that reports its run context on start and signals completion
/// once the run context is cancelled.
struct ForkWorker {
    started: mpsc::Sender<Context>,
    finished: mpsc::Sender<()>,
}

#[async_trait]
impl ToolSet for ForkWorker {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Runnable, Self)
    }
}

#[async_trait]
impl Runnable for ForkWorker {
    async fn run(&self, ctx: Context) {
        // Go: `defer close(w.finished)` fires after `<-ctx.Done()`.
        let _ = self.started.send(ctx.clone()).await;
        ctx.cancelled().await;
        let _ = self.finished.send(()).await;
    }
}

// ---- skills_filter_test.go --------------------------------------------------

/// Go `TestFilterSkillsByName_NoFilterReturnsAll`.
#[test]
fn filter_skills_by_name_no_filter_returns_all() {
    let loaded = vec![
        Skill {
            name: "git".to_string(),
            ..Default::default()
        },
        Skill {
            name: "docker".to_string(),
            ..Default::default()
        },
        Skill {
            name: "kubernetes".to_string(),
            ..Default::default()
        },
    ];

    // Go checks nil and []string{} separately; both are `&[]` here.
    let result = filter_skills_by_name(&loaded, &[]);
    assert_eq!(result, loaded);

    let result = filter_skills_by_name(&loaded, &[]);
    assert_eq!(result, loaded);
}

/// Go `TestFilterSkillsByName_KeepsMatchingSkills`.
#[test]
fn filter_skills_by_name_keeps_matching_skills() {
    let loaded = vec![
        Skill {
            name: "git".to_string(),
            ..Default::default()
        },
        Skill {
            name: "docker".to_string(),
            ..Default::default()
        },
        Skill {
            name: "kubernetes".to_string(),
            ..Default::default()
        },
    ];

    let result = filter_skills_by_name(
        &loaded,
        &["git".to_string(), "kubernetes".to_string()],
    );
    assert_eq!(
        result,
        vec![
            Skill {
                name: "git".to_string(),
                ..Default::default()
            },
            Skill {
                name: "kubernetes".to_string(),
                ..Default::default()
            },
        ]
    );
}

/// Go `TestFilterSkillsByName_PreservesOriginalOrder`: the include list
/// order does not reorder the filtered output.
#[test]
fn filter_skills_by_name_preserves_original_order() {
    let loaded = vec![
        Skill {
            name: "a".to_string(),
            ..Default::default()
        },
        Skill {
            name: "b".to_string(),
            ..Default::default()
        },
        Skill {
            name: "c".to_string(),
            ..Default::default()
        },
    ];

    let result = filter_skills_by_name(&loaded, &["c".to_string(), "a".to_string()]);
    assert_eq!(
        result,
        vec![
            Skill {
                name: "a".to_string(),
                ..Default::default()
            },
            Skill {
                name: "c".to_string(),
                ..Default::default()
            },
        ]
    );
}

/// Go `TestFilterSkillsByName_IgnoresUnknownNames`.
#[test]
fn filter_skills_by_name_ignores_unknown_names() {
    let loaded = vec![Skill {
        name: "git".to_string(),
        ..Default::default()
    }];

    let result =
        filter_skills_by_name(&loaded, &["git".to_string(), "does-not-exist".to_string()]);
    assert_eq!(
        result,
        vec![Skill {
            name: "git".to_string(),
            ..Default::default()
        }]
    );
}

/// Go `TestFilterSkillsByName_EmptyLoaded`.
#[test]
fn filter_skills_by_name_empty_loaded() {
    let result = filter_skills_by_name(&[], &["git".to_string()]);
    assert!(result.is_empty());
}

/// Go `TestInlineSkills_Conversion`.
#[test]
fn inline_skills_conversion() {
    let defs = vec![InlineSkill {
        name: "triage".to_string(),
        description: "Triage a bug.".to_string(),
        instructions: "Do the triage.".to_string(),
        context: "fork".to_string(),
        model: "openai/gpt-4o-mini".to_string(),
        allowed_tools: vec!["read_file".to_string()],
        ..Default::default()
    }];

    let result = inline_skills(&defs);
    assert_eq!(result.len(), 1);

    let skill = &result[0];
    assert_eq!(skill.name, "triage");
    assert_eq!(skill.description, "Triage a bug.");
    assert_eq!(skill.inline_content, "Do the triage.");
    assert!(skill.is_inline());
    assert!(skill.is_fork());
    assert_eq!(skill.model, "openai/gpt-4o-mini");
    assert_eq!(skill.allowed_tools, vec!["read_file".to_string()]);
    // Inline skills have no filesystem footprint.
    assert!(skill.file_path.is_empty());
    assert!(skill.base_dir.is_empty());
    assert!(!skill.local);
}

/// Go `TestInlineSkills_Empty`. Go asserts nil; the ruagent helper returns
/// an empty vec (documented deviation in `loader::inline_skills`).
#[test]
fn inline_skills_empty() {
    assert!(inline_skills(&[]).is_empty());
}

/// Go `TestOverrideWithInlineSkills_NoInlineKeepsLoaded`.
#[test]
fn override_with_inline_skills_no_inline_keeps_loaded() {
    let loaded = vec![
        Skill {
            name: "git".to_string(),
            ..Default::default()
        },
        Skill {
            name: "docker".to_string(),
            ..Default::default()
        },
    ];

    assert_eq!(override_with_inline_skills(loaded.clone(), Vec::new()), loaded);
}

/// Go `TestOverrideWithInlineSkills_InlineWinsOverDiscovered`: a discovered
/// skill sharing a name with an inline one must be dropped, not merely
/// appended after it: otherwise the model sees the name twice and lookups
/// resolve to the discovered skill.
#[test]
fn override_with_inline_skills_inline_wins_over_discovered() {
    let loaded = vec![
        Skill {
            name: "commit".to_string(),
            description: "from disk".to_string(),
            file_path: "/skills/commit/SKILL.md".to_string(),
            local: true,
            ..Default::default()
        },
        Skill {
            name: "docker".to_string(),
            description: "from disk".to_string(),
            local: true,
            ..Default::default()
        },
    ];
    let inline = vec![Skill {
        name: "commit".to_string(),
        description: "from config".to_string(),
        inline_content: "body".to_string(),
        ..Default::default()
    }];

    let result = override_with_inline_skills(loaded, inline);

    assert_eq!(result.len(), 2);
    assert_eq!(result[0].name, "docker");
    assert_eq!(result[1].name, "commit");
    assert_eq!(result[1].description, "from config");
    assert!(result[1].is_inline());
}

/// Go `TestOverrideWithInlineSkills_DropsEveryShadowedDuplicate`: skills.Load
/// keys local and remote skills separately, so the same name can appear more
/// than once. An inline definition must displace all of them.
#[test]
fn override_with_inline_skills_drops_every_shadowed_duplicate() {
    let loaded = vec![
        Skill {
            name: "git".to_string(),
            description: "local".to_string(),
            local: true,
            ..Default::default()
        },
        Skill {
            name: "git".to_string(),
            description: "remote".to_string(),
            ..Default::default()
        },
    ];
    let inline = vec![Skill {
        name: "git".to_string(),
        description: "inline".to_string(),
        inline_content: "body".to_string(),
        ..Default::default()
    }];

    let result = override_with_inline_skills(loaded, inline);

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].description, "inline");
}

/// Go `TestOverrideWithInlineSkills_DisjointNamesAreConcatenated`.
#[test]
fn override_with_inline_skills_disjoint_names_are_concatenated() {
    let loaded = vec![Skill {
        name: "git".to_string(),
        local: true,
        ..Default::default()
    }];
    let inline = vec![Skill {
        name: "changelog".to_string(),
        inline_content: "body".to_string(),
        ..Default::default()
    }];

    let result = override_with_inline_skills(loaded, inline);

    assert_eq!(result.len(), 2);
    assert_eq!(result[0].name, "git");
    assert_eq!(result[1].name, "changelog");
}

/// Go `TestOverrideWithInlineSkills_NoLoadedSkills`.
#[test]
fn override_with_inline_skills_no_loaded_skills() {
    let inline = vec![Skill {
        name: "changelog".to_string(),
        inline_content: "body".to_string(),
        ..Default::default()
    }];

    assert_eq!(override_with_inline_skills(Vec::new(), inline.clone()), inline);
}

/// Go `TestFilterSkillsByName_KeepsAllDuplicateNameMatches`: the loaded
/// slice may contain multiple skills with the same name (e.g. one from the
/// local filesystem and one from a remote source, which are keyed separately
/// in skills.Load). The filter must not silently drop duplicates — both
/// should be included so downstream code (NewSkillsToolset) can apply its
/// own precedence rules.
#[test]
fn filter_skills_by_name_keeps_all_duplicate_name_matches() {
    let loaded = vec![
        Skill {
            name: "git".to_string(),
            description: "local".to_string(),
            ..Default::default()
        },
        Skill {
            name: "git".to_string(),
            description: "remote".to_string(),
            ..Default::default()
        },
        Skill {
            name: "docker".to_string(),
            ..Default::default()
        },
    ];

    let result = filter_skills_by_name(&loaded, &["git".to_string()]);
    assert_eq!(
        result,
        vec![
            Skill {
                name: "git".to_string(),
                description: "local".to_string(),
                ..Default::default()
            },
            Skill {
                name: "git".to_string(),
                description: "remote".to_string(),
                ..Default::default()
            },
        ]
    );
}
