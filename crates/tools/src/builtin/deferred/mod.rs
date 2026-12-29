//! Port of `pkg/tools/builtin/deferred`. Tool-name constants are frozen API.
//!
//! `search_tool`/`add_tool` over the deferred tools of the agent's other
//! toolsets. Each source is snapshotted lazily, on the first search/add after
//! it can be listed: the sources may still be starting when the first turn
//! runs, so a start-time snapshot would race them.
//!
//! Deviations:
//! - Go iterates the deferred-tool map (random order) before its stable sort
//!   by score; the port starts from name order so equal scores are
//!   deterministic.
//! - Go's OpenTelemetry span attributes become a `tracing::debug!` event with
//!   the same keys.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capabilities::{Catalog, Instructable, Named};
use crate::handler::new_handler;
use crate::named::describe_toolset;

/// Go `ToolNameAddTool`.
pub const TOOL_NAME_ADD_TOOL: &str = "add_tool";
/// Go `ToolNameSearchTool`.
pub const TOOL_NAME_SEARCH_TOOL: &str = "search_tool";

/// Go `SearchToolArgs`.
#[derive(Debug, Default, Deserialize)]
pub struct SearchToolArgs {
    #[serde(default)]
    pub query: String,
}

/// Go `SearchToolResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchToolResult {
    pub name: String,
    pub description: String,
}

/// Go `AddToolArgs`.
#[derive(Debug, Default, Deserialize)]
pub struct AddToolArgs {
    #[serde(default)]
    pub name: String,
}

/// Go `MustSchemaFor[SearchToolArgs]()`.
pub fn search_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "Search query to find tools by name or description (case-insensitive)"
            }
        },
        "required": ["query"],
        "additionalProperties": false
    })
}

/// Go `MustSchemaFor[AddToolArgs]()`.
pub fn add_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "description": "The name of the tool to activate"}
        },
        "required": ["name"],
        "additionalProperties": false
    })
}

/// Go `deferredSource`.
struct DeferredSource {
    toolset: Arc<dyn ToolSet>,
    defer_all: bool,
    tools: Vec<String>,
    /// The source's deferred tools once listed successfully; `listed` stays
    /// false while the source is unavailable so it is retried.
    snapshot: Vec<Tool>,
    listed: bool,
}

impl DeferredSource {
    fn defers(&self, name: &str) -> bool {
        self.defer_all || self.tools.iter().any(|t| t == name)
    }
}

#[derive(Default)]
struct State {
    /// Activation order is kept, so `tools()` is deterministic.
    activated: Vec<Tool>,
    sources: Vec<DeferredSource>,
}

impl State {
    fn active(&self, name: &str) -> Option<&Tool> {
        self.activated.iter().find(|t| t.name == name)
    }
}

/// Go `addOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddOutcome {
    Activated,
    AlreadyActive,
    NotFound,
}

impl AddOutcome {
    fn as_str(self) -> &'static str {
        match self {
            AddOutcome::Activated => "activated",
            AddOutcome::AlreadyActive => "already_active",
            AddOutcome::NotFound => "not_found",
        }
    }
}

/// Go `ToolSet`. Handlers share the state through an `Arc`, as Go's method
/// values share the receiver.
#[derive(Clone, Default)]
pub struct DeferredToolSet {
    state: Arc<RwLock<State>>,
}

impl DeferredToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Go `AddSource`.
    pub fn add_source(&self, toolset: Arc<dyn ToolSet>, defer_all: bool, tool_names: Vec<String>) {
        self.state.write().unwrap().sources.push(DeferredSource {
            toolset,
            defer_all,
            tools: tool_names,
            snapshot: Vec::new(),
            listed: false,
        });
    }

    /// Go `HasSources`.
    pub fn has_sources(&self) -> bool {
        !self.state.read().unwrap().sources.is_empty()
    }

    /// Go `snapshotPendingSources`: lists every source not yet snapshotted,
    /// without holding the lock (an MCP list may be a network round-trip). A
    /// source that cannot list yet is skipped and retried on the next call.
    async fn snapshot_pending_sources(&self, ctx: &Context) {
        // Sources are only ever appended, so an index stays valid.
        let pending: Vec<(usize, Arc<dyn ToolSet>)> = {
            let state = self.state.read().unwrap();
            state
                .sources
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.listed)
                .map(|(i, s)| (i, s.toolset.clone()))
                .collect()
        };

        for (index, toolset) in pending {
            let all_tools = match toolset.tools(ctx).await {
                Ok(all) => all,
                Err(error) => {
                    tracing::debug!(
                        source = %describe_toolset(&toolset),
                        %error,
                        "Deferred source unavailable; skipping"
                    );
                    continue;
                }
            };

            let mut state = self.state.write().unwrap();
            let source = &mut state.sources[index];
            // A concurrent call may have snapshotted the same source; first wins.
            if !source.listed {
                source.snapshot = all_tools
                    .into_iter()
                    .filter(|t| source.defers(&t.name))
                    .collect();
                source.listed = true;
            }
        }
    }

    /// Go `deferredTools`: the deferred tools of all listed sources, first
    /// source winning on duplicate names. Activated tools are skipped unless
    /// `include_activated`: search_tool offers only what add_tool can still
    /// activate, while the catalog covers every deferred tool.
    async fn deferred_tools(
        &self,
        ctx: &Context,
        include_activated: bool,
    ) -> BTreeMap<String, Tool> {
        self.snapshot_pending_sources(ctx).await;

        let state = self.state.read().unwrap();
        let mut result = BTreeMap::new();
        for source in &state.sources {
            for tool in &source.snapshot {
                if !include_activated && state.active(&tool.name).is_some() {
                    continue;
                }
                result
                    .entry(tool.name.clone())
                    .or_insert_with(|| tool.clone());
            }
        }
        result
    }

    /// Go `handleSearchTool`.
    pub async fn handle_search_tool(
        &self,
        ctx: &Context,
        args: SearchToolArgs,
    ) -> Result<ToolCallResult> {
        let query: Vec<char> = args.query.trim().to_lowercase().chars().collect();
        let deferred = self.deferred_tools(ctx, false).await;

        let mut matches: Vec<(SearchToolResult, i32)> = Vec::new();
        for (name, tool) in &deferred {
            let score = if query.is_empty() {
                0
            } else {
                let (score, matched) =
                    ruagent_support::fuzzy::score(&format!("{name} {}", tool.description), &query);
                if !matched {
                    continue;
                }
                score
            };
            matches.push((
                SearchToolResult {
                    name: name.clone(),
                    description: tool.description.clone(),
                },
                score,
            ));
        }
        // Stable: equal scores keep name order.
        matches.sort_by_key(|m| std::cmp::Reverse(m.1));
        let results: Vec<SearchToolResult> = matches.into_iter().map(|(r, _)| r).collect();

        tracing::debug!(
            cagent.tool.deferred.op = "search_tool",
            cagent.tool.deferred.query = %args.query,
            cagent.tool.deferred.match_count = results.len(),
            cagent.tool.deferred.pool_size = deferred.len(),
        );

        if results.is_empty() {
            return Ok(ToolCallResult::error(format!(
                "No deferred tools found matching '{}'",
                args.query
            )));
        }
        let output = serde_json::to_string(&results).map_err(|e| {
            ruagent_core::Error::Other(anyhow::anyhow!("failed to marshal results: {e}"))
        })?;
        Ok(ToolCallResult::success(format!(
            "Found {} deferred tool(s):\n{output}",
            results.len()
        )))
    }

    /// Go `handleAddTool`.
    pub async fn handle_add_tool(
        &self,
        ctx: &Context,
        args: AddToolArgs,
    ) -> Result<ToolCallResult> {
        self.snapshot_pending_sources(ctx).await;

        // Decide and apply under one lock so concurrent add_tool calls for the
        // same name report exactly one activation.
        let (outcome, tool, activated_count) = {
            let mut state = self.state.write().unwrap();
            let (outcome, tool) = activate_locked(&mut state, &args.name);
            (outcome, tool, state.activated.len())
        };

        tracing::debug!(
            cagent.tool.deferred.op = "add_tool",
            cagent.tool.deferred.tool_name = %args.name,
            cagent.tool.deferred.outcome = outcome.as_str(),
            cagent.tool.deferred.activated_count = activated_count,
        );

        Ok(match outcome {
            AddOutcome::AlreadyActive => {
                ToolCallResult::success(format!("Tool '{}' is already active", args.name))
            }
            AddOutcome::Activated => ToolCallResult::success(format!(
                "Tool '{}' has been activated and is now available for use.\n\nDescription: {}",
                args.name,
                tool.map(|t| t.description).unwrap_or_default()
            )),
            AddOutcome::NotFound => {
                ToolCallResult::error(format!("Tool '{}' not found.", args.name))
            }
        })
    }
}

/// Go `activateLocked`: activates `name` from the first listed source that
/// defers it.
fn activate_locked(state: &mut State, name: &str) -> (AddOutcome, Option<Tool>) {
    if let Some(tool) = state.active(name) {
        return (AddOutcome::AlreadyActive, Some(tool.clone()));
    }
    let found = state
        .sources
        .iter()
        .flat_map(|s| s.snapshot.iter())
        .find(|t| t.name == name)
        .cloned();
    match found {
        Some(tool) => {
            state.activated.push(tool.clone());
            (AddOutcome::Activated, Some(tool))
        }
        None => (AddOutcome::NotFound, None),
    }
}

impl Named for DeferredToolSet {
    /// Loader-created, so no registry `WithName` wrapper.
    fn name(&self) -> String {
        "deferred".into()
    }
}

impl Instructable for DeferredToolSet {
    fn instructions(&self) -> String {
        "## Deferred Tools

Use search_tool to discover additional tools by keyword (e.g., \"remote\", \"read\", \"write\"). Use add_tool to activate a discovered tool."
            .into()
    }
}

#[async_trait]
impl Catalog for DeferredToolSet {
    /// Go `CatalogTools`: every deferred tool, handlers included and activated
    /// or not, sorted by name so requests stay byte-stable.
    async fn catalog_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        Ok(self.deferred_tools(ctx, true).await.into_values().collect())
    }
}

#[async_trait]
impl ToolSet for DeferredToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let search = self.clone();
        let add = self.clone();
        let mut result = vec![
            Tool {
                name: TOOL_NAME_SEARCH_TOOL.into(),
                category: "deferred".into(),
                description: "Search for available deferred tools by name or description. Use this to discover tools that can be activated.".into(),
                parameters: search_tool_schema(),
                output_schema: json!({"type": "string"}),
                handler: Some(new_handler(search_tool_schema(), move |ctx, args| {
                    let ts = search.clone();
                    async move { ts.handle_search_tool(&ctx, args).await }
                })),
                annotations: ToolAnnotations {
                    title: "Search Tool".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_ADD_TOOL.into(),
                category: "deferred".into(),
                description: "Activate a deferred tool by name, making it available for use. Use search_tool first to find available tools.".into(),
                parameters: add_tool_schema(),
                output_schema: json!({"type": "string"}),
                handler: Some(new_handler(add_tool_schema(), move |ctx, args| {
                    let ts = add.clone();
                    async move { ts.handle_add_tool(&ctx, args).await }
                })),
                annotations: ToolAnnotations {
                    title: "Add Tool".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];
        result.extend(self.state.read().unwrap().activated.iter().cloned());
        Ok(result)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, dyn Named, dyn Catalog, Self)
    }
}

#[cfg(test)]
#[path = "deferred_tests.rs"]
mod tests;
