//! Port of `toolsets.go` (`browserToolsets`, `browserToolsetCreators`,
//! `browserMemory`, `mcpCreator`), `small_off.go` (`registerOpenAPI`,
//! `openapiCreator`) and `rag.go` (`registerRAG`, `ragCreator`).
//!
//! The registry holds remote MCP plus the builtins that need neither a
//! process, a filesystem nor a socket. It is built per session: todo
//! (`shared: true`), plan and memory keep state that the agents of one team
//! share and two sessions never do; rag indexes the session's documents.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::anyhow;
use ruagent_config::latest::Toolset;
use ruagent_core::tools::ToolSet;
use ruagent_core::Error;
use ruagent_memory::database::Database;
use ruagent_teamloader::filter::with_tools_exclude_filter;
use ruagent_teamloader::instructions::with_instructions;
use ruagent_teamloader::registry::{
    creator, creator_from_toolset, new_toolset_registry, ToolsetCreator, ToolsetRegistry,
};
use ruagent_teamloader::toolsets::creators::{api_creator, fetch_creator, openapi_creator};
use ruagent_tools::builtin::calculator::CalculatorToolSet;
use ruagent_tools::builtin::datetime::DatetimeToolSet;
use ruagent_tools::builtin::memory::MemoryToolSet;
use ruagent_tools::builtin::modelpicker::ModelPickerToolSet;
use ruagent_tools::builtin::plan::{self, MemoryStorage, PlanToolSet};
use ruagent_tools::builtin::random::RandomToolSet;
use ruagent_tools::builtin::sessioncontext::SessionContextToolSet;
use ruagent_tools::builtin::think::ThinkToolSet;
use ruagent_tools::builtin::todo::TodoToolSet;
use ruagent_tools::builtin::userprompt::UserPromptToolSet;
use ruagent_tools::capabilities::Instructable;

use crate::audit::{check_memory, check_openapi, check_rag, check_remote_mcp, Profile};

/// Go `memoryPersistenceClaim`: opens the memory instructions and is false
/// in the browser.
pub const MEMORY_PERSISTENCE_CLAIM: &str =
    "You have persistent memory that survives across sessions.";
/// Go `browserMemoryScope`.
pub const BROWSER_MEMORY_SCOPE: &str = "You have memory scoped to this session: it survives turns and a restart of the session, but is lost when the session is closed, a new session is created or the page is reloaded.";

fn other(e: impl std::fmt::Display) -> Error {
    Error::Other(anyhow!("{e}"))
}

/// Go `browserMemory`: the memory toolset with its persistence claim
/// swapped for the session scope; the recall/store guidance stays.
pub fn browser_memory(db: Arc<dyn Database>) -> Arc<dyn ToolSet> {
    let ts = MemoryToolSet::new(db);
    let instructions =
        ts.instructions()
            .replacen(MEMORY_PERSISTENCE_CLAIM, BROWSER_MEMORY_SCOPE, 1);
    with_instructions(ts, &instructions)
}

/// Go `mcpCreator`: remote servers only.
pub fn mcp_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        let (ctx, toolset, env) = (ctx.clone(), toolset.clone(), run_config.env_provider());
        Box::pin(async move {
            check_remote_mcp(&toolset).map_err(other)?;
            Ok(
                ruagent_mcp::creator::remote_tool_set_from_config(&ctx, &toolset, env).await
                    as Arc<dyn ToolSet>,
            )
        })
    })
}

/// Go `openapiCreator`: http(s) specs only, then the stock creator.
/// Deviation: the URL is checked against the session env map (Go expands it
/// through the runtime config's env provider; both hold the same values).
fn browser_openapi_creator(env: BTreeMap<String, String>) -> ToolsetCreator {
    let inner = openapi_creator();
    Arc::new(move |ctx, toolset, parent_dir, run_config, agent_name| {
        if let Err(e) = check_openapi(toolset, &env) {
            return Box::pin(async move { Err(other(e)) });
        }
        inner(ctx, toolset, parent_dir, run_config, agent_name)
    })
}

/// Go `ragCreator`: the rag toolset over the session's documents. The
/// manager indexes them in memory instead of files and starts no watcher.
pub fn rag_creator(documents: BTreeMap<String, Vec<u8>>) -> ToolsetCreator {
    Arc::new(move |ctx, toolset, parent_dir, run_config, _agent_name| {
        let (ctx, toolset, parent_dir) = (ctx.clone(), toolset.clone(), parent_dir.to_string());
        let documents = documents.clone();
        let rc = Arc::new(ruagent_rag::seams::RuntimeConfig::from_configload(
            run_config,
        ));
        Box::pin(async move {
            check_rag(&toolset, &documents).map_err(other)?;
            let rag_name = if toolset.name.is_empty() {
                "rag".to_string()
            } else {
                toolset.name.clone()
            };
            let mgr = ruagent_rag::builder::new_manager(
                &ctx,
                &rag_name,
                toolset.rag_config.as_ref(),
                ruagent_rag::builder::ManagersBuildConfig {
                    parent_dir,
                    models_gateway: rc.models_gateway.clone(),
                    env: rc.env_provider(),
                    models: rc.models.clone(),
                    providers: rc.providers.clone(),
                    runtime_config: rc.clone(),
                    documents: Some(documents),
                },
            )
            .await
            .map_err(|e| other(format!("failed to create RAG manager: {e}")))?;
            let tool_name = if mgr.tool_name().is_empty() {
                rag_name
            } else {
                mgr.tool_name().to_string()
            };
            let timeout = toolset
                .rag_config
                .as_ref()
                .map(|c| Duration::from_nanos(c.get_indexing_timeout().0.max(0) as u64))
                .unwrap_or_default();
            let ts = ruagent_rag::tools::RagToolSet::new(Some(Arc::new(mgr)), &tool_name)
                .with_indexing_timeout(timeout);
            Ok(Arc::new(ts) as Arc<dyn ToolSet>)
        })
    })
}

/// Go `browserToolsetCreators`, with `registerOpenAPI` / `registerRAG`
/// keyed by the profile.
pub fn browser_toolset_creators(
    documents: &BTreeMap<String, Vec<u8>>,
    env: &BTreeMap<String, String>,
    profile: Profile,
) -> HashMap<String, ToolsetCreator> {
    let shared_todos: Arc<OnceLock<Arc<TodoToolSet>>> = Arc::default();
    // Plans live in memory and there are no files to move them through.
    let plans: Arc<OnceLock<Arc<dyn ToolSet>>> = Arc::default();
    let memories: Arc<OnceLock<Arc<dyn Database>>> = Arc::default();

    let mut creators: HashMap<String, ToolsetCreator> = HashMap::from([
        (
            "datetime".to_string(),
            creator(|| async { DatetimeToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        ("mcp".to_string(), mcp_creator()),
        (
            "calculator".to_string(),
            creator(|| async { CalculatorToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        (
            "think".to_string(),
            creator(|| async { ThinkToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        (
            "random".to_string(),
            creator(|| async { RandomToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        (
            "todo".to_string(),
            creator_from_toolset(move |ts: &Toolset| {
                let todo = if ts.shared {
                    shared_todos.get_or_init(TodoToolSet::new_shared).clone()
                } else {
                    TodoToolSet::new()
                };
                async move { Ok(todo as Arc<dyn ToolSet>) }
            }),
        ),
        (
            "plan".to_string(),
            creator(move || {
                let ts = plans
                    .get_or_init(|| {
                        with_tools_exclude_filter(
                            PlanToolSet::with_storage(Arc::new(MemoryStorage::new())),
                            &[
                                plan::TOOL_NAME_UPDATE_PLAN_FROM_FILE,
                                plan::TOOL_NAME_EXPORT_PLAN_TO_FILE,
                            ],
                        )
                    })
                    .clone();
                async move { Ok(ts) }
            }),
        ),
        (
            "memory".to_string(),
            creator_from_toolset(move |ts: &Toolset| {
                let res = check_memory(ts).map_err(other).map(|()| {
                    browser_memory(
                        memories
                            .get_or_init(|| {
                                Arc::new(ruagent_memory::database::inmemory::Database::new())
                            })
                            .clone(),
                    )
                });
                async move { res }
            }),
        ),
        (
            "user_prompt".to_string(),
            creator(|| async { UserPromptToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        (
            "session_context".to_string(),
            creator(|| async { SessionContextToolSet::create().map(|t| t as Arc<dyn ToolSet>) }),
        ),
        ("fetch".to_string(), fetch_creator()),
        ("api".to_string(), api_creator()),
        (
            "model_picker".to_string(),
            creator_from_toolset(|ts: &Toolset| {
                let res = ModelPickerToolSet::create_tool_set(ts)
                    .map(|t| t as Arc<dyn ToolSet>)
                    .map_err(other);
                async move { res }
            }),
        ),
    ]);
    // Go `registerOpenAPI` (small.go registers nothing).
    if profile != Profile::Small {
        creators.insert("openapi".into(), browser_openapi_creator(env.clone()));
    }
    // Go `registerRAG` (rag_off.go registers nothing).
    if profile == Profile::DefaultWithRag {
        creators.insert("rag".into(), rag_creator(documents.clone()));
    }
    creators
}

/// Go `browserToolsets`.
pub fn browser_toolsets(
    documents: &BTreeMap<String, Vec<u8>>,
    env: &BTreeMap<String, String>,
    profile: Profile,
) -> Arc<dyn ToolsetRegistry> {
    new_toolset_registry(browser_toolset_creators(documents, env, profile))
}
