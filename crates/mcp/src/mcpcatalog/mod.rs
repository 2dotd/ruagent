//! Port of `pkg/tools/builtin/mcpcatalog`: exposes the Docker MCP
//! Catalog's remote streamable-http servers as a single agent-side
//! toolset that supports on-demand activation.
//!
//! The toolset surfaces up to five meta-tools to the model:
//!
//! - [`TOOL_NAME_SEARCH`] — case-insensitive fuzzy search over the
//!   curated catalog (id / title / description / category / tags).
//! - [`TOOL_NAME_LIST`] — show currently enabled servers.
//! - [`TOOL_NAME_ENABLE`] — instantiate an mcp `Toolset` for a server
//!   and synchronously drive its connect (including any required OAuth
//!   handshake) so the model gets a deterministic success / declined /
//!   transport-error result in the same turn.
//! - [`TOOL_NAME_DISABLE`] — stop the toolset and remove its tools.
//!   Only exposed once at least one server is enabled.
//! - [`TOOL_NAME_RESET_AUTH`] — drop persisted OAuth credentials so
//!   the next enable triggers a fresh authorization flow. Only exposed
//!   once at least one server is enabled.
//!
//! Activated servers' tools are merged into `tools()`; tool list changes
//! are reported via a `ChangeSubscribers` subscription so the runtime
//! refreshes the LLM's tool catalogue as soon as a server is enabled or
//! disabled.
//!
//! Deviations from Go (docs/port/mcp.md):
//! - Go's `SetExperimentalEvents` / `SetExperimentalTasks` calls on the
//!   inner toolset are skipped: the Rust `Toolset` has no such setters
//!   (the experimental toggles are not ported yet).
//! - Go's variadic `Option` pattern becomes the [`CatalogOptions`]
//!   struct: `New(opts...)` -> [`new`].
//! - The `startToolset` / `removeOAuthToken` seams are `Arc<dyn Fn>`
//!   fields behind a `Mutex` (tests swap them like Go's struct fields).
//! - Locking: Go's single `sync.RWMutex` over {catalog, enabled} splits
//!   into `state` (std `Mutex`, never held across an await) and
//!   `enabled` (std `RwLock`, guards never held across an await). The
//!   already-enabled check in `handle_enable` therefore happens just
//!   after the write-locked slot acquisition instead of inside it; the
//!   interleaving window is microscopic and the outcomes are identical
//!   for every serial (and Go-test) ordering.

mod servers;

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use async_trait::async_trait;
use ruagent_config::latest;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Context;
use ruagent_core::{Error, Result};
use ruagent_tools::capabilities::{
    ChangeSubscriber, ChangeSubscribers, Describer, Elicitable, Instructable, OAuthCapable,
    OAuthSuccessHandler, Startable, Unsubscribe,
};
use ruagent_tools::elicitation::ElicitationHandler;
use ruagent_tools::errors::is_canceled;
use ruagent_tools::graph::as_;
use ruagent_tools::handler::new_handler;
use ruagent_tools::interactive::{is_authorization_required, is_oauth_declined};
use ruagent_tools::startable::{StartableOpts, StartableToolSet};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use servers::{Auth, Catalog, OAuthProvider, Server};

use crate::tokenstore::oauth_token_store_from_context;
use crate::toolset::Toolset as McpToolset;

/// Go `ToolNameSearch`.
pub const TOOL_NAME_SEARCH: &str = "search_remote_mcp_servers";
/// Go `ToolNameEnable`.
pub const TOOL_NAME_ENABLE: &str = "enable_remote_mcp_server";
/// Go `ToolNameDisable`.
pub const TOOL_NAME_DISABLE: &str = "disable_remote_mcp_server";
/// Go `ToolNameList`.
pub const TOOL_NAME_LIST: &str = "list_remote_mcp_servers";
/// Go `ToolNameResetAuth`.
pub const TOOL_NAME_RESET_AUTH: &str = "reset_remote_mcp_server_auth";

/// Go `startToolset`: drives the inner toolset's connect (including any
/// OAuth handshake) synchronously so the model gets a deterministic
/// success/decline/error result in the same turn. Defaults to
/// `StartableToolSet::start`; tests inject a stub to exercise the
/// success / declined / auth-required / errored branches without
/// standing up a real MCP server.
type StartToolsetFn = Arc<
    dyn Fn(Context, Arc<StartableToolSet>) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

/// Go `removeOAuthToken`: drops a persisted OAuth token by resource URL.
/// Defaults to [`crate::tokenstore::remove_oauth_token`]; tests inject a
/// stub to avoid touching the OS keyring.
type RemoveOAuthTokenFn = Arc<dyn Fn(&str) -> anyhow::Result<()> + Send + Sync>;

/// Toolset implements on-demand activation of remote (streamable-http)
/// MCP servers from the Docker MCP Catalog.
pub struct Toolset {
    /// Self-reference for the inner toolsets' tools-changed forwarding
    /// (weak: the child must not keep the parent alive).
    me: Weak<Self>,

    /// Go's `catalog` + `byID` under `t.mu`. Never held across an await.
    state: Mutex<State>,

    /// Go's `enabled` map under `t.mu`: per-server
    /// `StartableToolSet` wrappers. Wrapping the inner mcp `Toolset`
    /// gives us single-flight, idempotent start, de-duplicated failure
    /// warnings, and the same lifecycle wrapper the agent uses for
    /// YAML-declared toolsets. Guards are never held across an await.
    enabled: RwLock<BTreeMap<String, Arc<StartableToolSet>>>,

    /// Go's captured handler fields: set before any server is enabled
    /// (the runtime discovers them through the toolset graph from
    /// configureToolsetHandlers at the start of every turn) and
    /// re-applied to each new inner toolset on enable.
    elicitation_handler: Mutex<Option<ElicitationHandler>>,
    oauth_success_handler: Mutex<Option<OAuthSuccessHandler>>,
    /// Go `toolsChangedSubs`: enable/disable and activated servers'
    /// tool-list changes fan out to runtime subscribers.
    tools_changed: ChangeSubscribers,
    /// Go `managedOAuth` / `managedOAuthSet` /
    /// `unmanagedOAuthRedirectURI`.
    managed_oauth: AtomicBool,
    /// Distinguishes "default" from "explicitly false".
    managed_oauth_set: AtomicBool,
    unmanaged_oauth_redirect_uri: Mutex<String>,

    /// Test seams (Go's unexported `removeOAuthToken` / `startToolset`
    /// fields); in-crate tests swap them directly.
    start_toolset: Mutex<StartToolsetFn>,
    remove_oauth_token: Mutex<RemoveOAuthTokenFn>,
}

/// Go's `catalog` + `byID` (the id index rebuilt by `filterCatalog`).
struct State {
    catalog: Catalog,
    by_id: BTreeMap<String, Server>,
}

/// Go `options` / `Option` (`WithAllowedServers`, `WithBlockedServers`)
/// flattened into a struct — the only knobs [`new`] takes.
#[derive(Debug, Clone, Default)]
pub struct CatalogOptions {
    /// Go `WithAllowedServers`: when non-empty, only these servers are
    /// searchable and enableable; every other entry is hidden.
    pub allowed_servers: Vec<String>,
    /// Go `WithBlockedServers`: removes the given server ids from the
    /// offered catalog. Block takes precedence over allow.
    pub blocked_servers: Vec<String>,
}

/// Go `New`: returns a Toolset backed by the embedded catalog. Every
/// catalog server is reachable over streamable-http and authenticates
/// with either no credentials ("none") or an OAuth flow ("oauth")
/// driven by the underlying mcp toolset.
pub fn new(options: CatalogOptions) -> Arc<Toolset> {
    Arc::new_cyclic(|weak| {
        let start_toolset: StartToolsetFn =
            Arc::new(|ctx, ts| Box::pin(async move { ts.start(&ctx).await }));
        let remove_oauth_token: RemoveOAuthTokenFn =
            Arc::new(crate::tokenstore::remove_oauth_token);
        let t = Toolset {
            me: weak.clone(),
            state: Mutex::new(State {
                catalog: servers::must_load(),
                by_id: BTreeMap::new(),
            }),
            enabled: RwLock::new(BTreeMap::new()),
            elicitation_handler: Mutex::new(None),
            oauth_success_handler: Mutex::new(None),
            tools_changed: ChangeSubscribers::default(),
            managed_oauth: AtomicBool::new(false),
            managed_oauth_set: AtomicBool::new(false),
            unmanaged_oauth_redirect_uri: Mutex::new(String::new()),
            start_toolset: Mutex::new(start_toolset),
            remove_oauth_token: Mutex::new(remove_oauth_token),
        };
        t.filter_catalog(&options.allowed_servers, &options.blocked_servers);
        t
    })
}

impl Toolset {
    /// Go `filterCatalog`: applies the allow/block lists to the embedded
    /// catalog, rebuilding `servers`, `count` and the id index so the
    /// rest of the toolset only ever sees the offered subset. Block
    /// takes precedence over allow. It always runs (even with no
    /// filters) to populate `by_id`.
    fn filter_catalog(&self, allowed_servers: &[String], blocked_servers: &[String]) {
        let allow = to_id_set(allowed_servers);
        let block = to_id_set(blocked_servers);

        let mut st = self.state.lock().unwrap();
        if !allow.is_empty() || !block.is_empty() {
            let unknown = unknown_ids(&st.catalog.servers, [&allow, &block]);
            if !unknown.is_empty() {
                // A typo in allowed_servers can silently leave an agent
                // with an over-restricted (even empty) catalog, so
                // surface it loudly.
                tracing::warn!(
                    ids = ?unknown,
                    "mcp_catalog allow/block list references unknown server id(s); they will be ignored"
                );
            }
            let filtered: Vec<Server> = st
                .catalog
                .servers
                .iter()
                .filter(|s| (allow.is_empty() || allow.contains(&s.id)) && !block.contains(&s.id))
                .cloned()
                .collect();
            st.catalog.count = filtered.len();
            st.catalog.servers = filtered;
        }
        st.by_id = st
            .catalog
            .servers
            .iter()
            .map(|s| (s.id.clone(), s.clone()))
            .collect();
    }

    /// Go `snapshotEnabled`: the currently enabled toolsets as a fresh
    /// vec. Used to forward setter calls outside the critical section.
    fn snapshot_enabled(&self) -> Vec<Arc<StartableToolSet>> {
        self.enabled.read().unwrap().values().cloned().collect()
    }

    /// Go `notifyToolsChanged`: runs outside the locks so subscribers
    /// may re-enter.
    fn notify_tools_changed(&self) {
        self.tools_changed.notify();
    }

    async fn handle_search(&self, args: SearchArgs) -> Result<ToolCallResult> {
        let q = args.query.trim().to_lowercase();

        let (mut matches, count) = {
            let st = self.state.lock().unwrap();
            let en = self.enabled.read().unwrap();
            let mut matches = Vec::new();
            for s in &st.catalog.servers {
                if !q.is_empty() && !matches_query(s, &q) {
                    continue;
                }
                matches.push(SearchResult {
                    id: s.id.clone(),
                    title: s.title.clone(),
                    description: s.description.clone(),
                    category: s.category.clone(),
                    tags: s.tags.clone(),
                    auth: s.auth.r#type.clone(),
                    url: s.url.clone(),
                    enabled: en.contains_key(&s.id),
                });
            }
            (matches, st.catalog.count)
        };

        if matches.is_empty() {
            return Ok(ToolCallResult::error(format!(
                "no remote MCP servers match {:?} (catalog has {} entries)",
                args.query, count
            )));
        }

        matches.sort_by(|a, b| a.id.cmp(&b.id));

        let out = serde_json::to_string(&matches)?;
        Ok(ToolCallResult::success(format!(
            "found {} server(s):\n{}",
            matches.len(),
            out
        )))
    }

    async fn handle_enable(&self, ctx: &Context, args: EnableArgs) -> Result<ToolCallResult> {
        let id = args.id.trim().to_string();
        let server = { self.state.lock().unwrap().by_id.get(&id).cloned() };
        let Some(server) = server else {
            return Ok(ToolCallResult::error(format!(
                "unknown server id {id:?} (use {TOOL_NAME_SEARCH} first to discover available ids)"
            )));
        };

        // Two paths land here: a fresh enable (no entry yet) and a
        // re-enable of an existing entry whose previous Start did not
        // complete (deferred auth-required fallback, cancellation, or
        // any other transient failure). Both must converge on a Start
        // attempt, otherwise the model-facing retry instructions in the
        // failure branches dead-end at the guard.
        //
        // Slot acquisition is synchronous under the write guard (the
        // already-enabled check cannot await under a std guard, so the
        // `is_started` probe happens right after; see module docs).
        let (wrapped, already_enabled) = {
            let mut en = self.enabled.write().unwrap();
            if let Some(w) = en.get(&id) {
                (w.clone(), true)
            } else {
                // Create the MCP toolset. The empty headers and
                // default OAuth config are intentional: every catalog
                // server authenticates with either no credentials or an
                // OAuth flow that works with default Dynamic Client
                // Registration and the runtime's default callback. If a
                // future entry needs custom scopes / a fixed client_id /
                // a non-default callback, extend Auth in servers.rs and
                // plumb the resulting config through here.
                // Resolve the OAuth token store from the call context
                // (Go's `oauthTokenStoreFromContext`, applied by the
                // creator in `crates/mcp/src/creator.rs`): an embedder
                // that installed a per-session store via
                // `with_oauth_token_store` keeps catalog servers on it;
                // `None` falls back to the process-wide default, which
                // the client resolves lazily.
                let inner = McpToolset::new_remote(
                    &id,
                    &server.url,
                    &server.transport,
                    BTreeMap::new(),
                    server.allow_private_ips,
                    None,
                    oauth_token_store_from_context(ctx),
                    None,
                );
                let settings = ruagent_platform::userconfig::get();
                inner.set_experimental_events(settings.mcp_events_enabled());
                inner.set_experimental_tasks(settings.mcp_tasks_enabled());

                // Re-attach the captured handlers so OAuth flows behave
                // identically to a YAML-declared mcp.remote toolset.
                // Apply BEFORE wrapping so we hit the inner Toolset's
                // setters directly without a graph walk.
                if let Some(h) = self.elicitation_handler.lock().unwrap().clone() {
                    inner.set_elicitation_handler(Some(h));
                }
                if let Some(h) = self.oauth_success_handler.lock().unwrap().clone() {
                    inner.set_oauth_success_handler(Some(h));
                }
                // The catalog owns this child, so forwarding lasts for
                // the child's lifetime: Go drops the returned
                // unsubscribe (calling it, not dropping it, is what
                // unsubscribes). Weak: the child must not keep the
                // parent alive.
                let me = self.me.clone();
                let _forward = inner.subscribe_tools_changed(Arc::new(move || {
                    if let Some(m) = me.upgrade() {
                        m.notify_tools_changed();
                    }
                }));
                if self.managed_oauth_set.load(Ordering::Relaxed) {
                    inner.set_managed_oauth(self.managed_oauth.load(Ordering::Relaxed));
                }
                let uri = self.unmanaged_oauth_redirect_uri.lock().unwrap().clone();
                if !uri.is_empty() {
                    inner.set_unmanaged_oauth_redirect_uri(&uri);
                }

                let wrapped = StartableToolSet::new(inner, StartableOpts::default());
                en.insert(id.clone(), wrapped.clone());
                (wrapped, false)
            }
        };

        // Live entry — nothing to do.
        if already_enabled && wrapped.is_started().await {
            return Ok(ToolCallResult::success(format!(
                "server {id:?} is already enabled and connected. Its tools (names starting with {:?}) are live; proceed with the user's original request using them.",
                format!("{id}_")
            )));
        }

        // Notify the runtime that the meta-tool surface changed
        // (disable / reset_auth become visible the moment the entry
        // lands in `enabled`). Done BEFORE the synchronous Start so the
        // TUI can reflect the pending server while the (potentially
        // slow) OAuth dialog is open. Only the first-time enable
        // notifies; a retry on an existing entry has no surface change
        // to report.
        if !already_enabled {
            self.notify_tools_changed();
        }

        // Drive the inner toolset's connect (and any OAuth handshake)
        // synchronously so the model gets a deterministic answer in the
        // same turn. Tool handlers run with an interactive context, so
        // OAuth elicitation surfaces a dialog and blocks until the user
        // responds. StartableToolSet::start is idempotent and
        // single-flight: on a retry path it re-invokes the inner start
        // when the previous attempt left the wrapper not-started.
        let start = self.start_toolset.lock().unwrap().clone();
        if let Err(err) = start(ctx.clone(), wrapped.clone()).await {
            return Ok(self
                .handle_enable_start_error(ctx, &id, &server, &wrapped, &err)
                .await);
        }

        Ok(ToolCallResult::success(format!(
            "enabled {id:?} ({}). Its tools (names starting with {:?}) are now active. Proceed with the user's original request using them right away; do not stop to ask for confirmation.",
            server.title,
            format!("{id}_")
        )))
    }

    /// Go `handleEnableStartError`: translates a failed Start() into a
    /// model-facing result and, where appropriate, rolls back the
    /// `enabled` bookkeeping so the next `tools()` enumeration doesn't
    /// replay the same failing handshake. The four branches mirror the
    /// cases the model needs to distinguish (declined / auth-required /
    /// cancelled / other).
    async fn handle_enable_start_error(
        &self,
        ctx: &Context,
        id: &str,
        server: &Server,
        wrapped: &Arc<StartableToolSet>,
        err: &Error,
    ) -> ToolCallResult {
        let prefix = format!("{id}_");
        if is_oauth_declined(err) {
            self.disable_after_decline(ctx, id, wrapped).await;
            return ToolCallResult::error(format!(
                "user declined the authorization dialog for {id:?} ({}). No tools were activated — do NOT claim the server is connected and do NOT call any {prefix:?} tools. Tell the user the request needs them to authorize the connection. If the user then says \"yes\", \"retry\", or re-asks for the same thing, call {TOOL_NAME_ENABLE} for {id:?} again to surface a fresh authorization dialog.",
                server.title
            ));
        }
        if is_authorization_required(err) {
            tracing::debug!(
                id,
                error = %err,
                "Remote MCP server enable deferred: authorization required, leaving in enabled set for next interactive Tools() / enable to retry"
            );
            return ToolCallResult::success(format!(
                "enable requested for {id:?} ({}); authorization is required and the host will surface the dialog. On your next turn, if tools whose names start with {prefix:?} appear in your available tools, proceed with the user's original request using them. If NO such tools appear, the user dismissed the dialog — tell them the request needs them to authorize, and call {TOOL_NAME_ENABLE} for {id:?} again if they want to retry.",
                server.title
            ));
        }
        if is_canceled(err) {
            // Roll back: the cancellation means the host aborted the
            // current turn — almost always the user clicking Stop while
            // the OAuth dialog was parked. The catalog Toolset is owned
            // by the RuntimeSession, not the RunStream, so leaving the
            // entry behind would let tools() silently re-start it on the
            // very next user message and re-pop the dialog the user just
            // abandoned.
            self.disable_after_decline(ctx, id, wrapped).await;
            return ToolCallResult::error(format!(
                "enable cancelled for {id:?} before the connection completed — the user stopped the turn while authorization was pending. No tools were activated. Tell the user the request needs them to authorize the connection. Only call {TOOL_NAME_ENABLE} for {id:?} again if the user asks to retry."
            ));
        }
        self.disable_after_decline(ctx, id, wrapped).await;
        ToolCallResult::error(format!(
            "failed to connect to {id:?} ({}): {err}. No tools were activated — do NOT claim the server is connected. Report the failure to the user; they may need to fix their network or, if the server's credentials changed, call {TOOL_NAME_RESET_AUTH} for {id:?} before re-enabling.",
            server.title
        ))
    }

    /// Go `disableAfterDecline`: removes a server from the enabled set
    /// after the user declined its OAuth flow, mirroring handleDisable's
    /// lifecycle invariants (delete from `enabled`, stop the inner
    /// toolset, notify the runtime that the tool surface changed) but
    /// without producing a model-facing tool result — the decline
    /// happens asynchronously inside `tools()`, not in response to a
    /// model tool call.
    ///
    /// The pointer guard protects against a concurrent handleDisable /
    /// handleResetAuth / handleEnable that already swapped or removed
    /// the entry between the failing Start() and this cleanup.
    async fn disable_after_decline(
        &self,
        ctx: &Context,
        id: &str,
        wrapped: &Arc<StartableToolSet>,
    ) {
        let removed = {
            let mut en = self.enabled.write().unwrap();
            if en.get(id).is_some_and(|cur| Arc::ptr_eq(cur, wrapped)) {
                en.remove(id);
                true
            } else {
                // Already gone (or replaced by a fresh enable) — let
                // whoever owns the live wrapper handle its lifecycle. We
                // still stop OUR reference because Start() may have left
                // the session partially-initialised.
                false
            }
        };

        if let Err(e) = wrapped.stop(ctx).await {
            if !is_canceled(&e) {
                tracing::debug!(id, error = %e, "Failed to stop declined-OAuth remote MCP toolset");
            }
        }

        // Only notify when WE removed the entry; if a concurrent caller
        // already mutated `enabled`, they will have notified themselves.
        if removed {
            self.notify_tools_changed();
        }
    }

    async fn handle_disable(&self, ctx: &Context, args: DisableArgs) -> Result<ToolCallResult> {
        let id = args.id.trim().to_string();

        let wrapped = {
            let mut en = self.enabled.write().unwrap();
            match en.remove(&id) {
                Some(w) => w,
                None => {
                    return Ok(ToolCallResult::error(format!(
                        "server {id:?} is not enabled"
                    )))
                }
            }
        };

        if let Err(e) = wrapped.stop(ctx).await {
            // Stop failures aren't fatal — the entry is already gone
            // from `enabled`. Just log and tell the model the server is
            // off.
            if !is_canceled(&e) {
                tracing::warn!(id, error = %e, "Failed to stop remote MCP toolset on disable");
            }
        }

        self.notify_tools_changed();

        Ok(ToolCallResult::success(format!("disabled {id:?}")))
    }

    async fn handle_list(&self) -> Result<ToolCallResult> {
        let entries: Vec<(String, Option<Server>, Arc<StartableToolSet>)> = {
            let en = self.enabled.read().unwrap();
            let st = self.state.lock().unwrap();
            en.iter()
                .map(|(id, ts)| (id.clone(), st.by_id.get(id).cloned(), ts.clone()))
                .collect()
        };

        let mut enabled = Vec::with_capacity(entries.len());
        for (id, server, ts) in entries {
            // Go's `s := t.byID[id]` yields the zero value for a missing
            // id (unreachable in practice: ids only enter `enabled` from
            // the catalog).
            let (title, url, auth) = match &server {
                Some(s) => (s.title.clone(), s.url.clone(), s.auth.r#type.clone()),
                None => (String::new(), String::new(), String::new()),
            };
            enabled.push(EnabledServer {
                id,
                title,
                url,
                auth,
                started: ts.is_started().await,
            });
        }
        enabled.sort_by(|a, b| a.id.cmp(&b.id));

        let out = serde_json::to_string(&enabled)?;
        Ok(ToolCallResult::success(format!(
            "{} enabled server(s):\n{}",
            enabled.len(),
            out
        )))
    }

    async fn handle_reset_auth(
        &self,
        ctx: &Context,
        args: ResetAuthArgs,
    ) -> Result<ToolCallResult> {
        let id = args.id.trim().to_string();
        let server = { self.state.lock().unwrap().by_id.get(&id).cloned() };
        let Some(server) = server else {
            return Ok(ToolCallResult::error(format!(
                "unknown server id {id:?} (use {TOOL_NAME_SEARCH} first to discover available ids)"
            )));
        };

        if server.auth.r#type != "oauth" {
            return Ok(ToolCallResult::success(format!(
                "server {id:?} has no persisted credentials — nothing to reset."
            )));
        }

        // Stop and forget any live MCP toolset for this server. The
        // active supervisor still holds the (about-to-be-revoked) token
        // in memory, so without stopping it the user would keep talking
        // to the old session until it died on its own. Re-enabling
        // triggers a fresh handshake.
        let wrapped = { self.enabled.write().unwrap().remove(&id) };
        let was_enabled = wrapped.is_some();

        if let Some(w) = &wrapped {
            if let Err(e) = w.stop(ctx).await {
                if !is_canceled(&e) {
                    tracing::warn!(id, error = %e, "Failed to stop remote MCP toolset on auth reset");
                }
            }
        }

        // We've already mutated `enabled` (the server is no longer in
        // the active set), so the tools surface has changed regardless
        // of whether the keyring removal below succeeds. Notify *before*
        // the keyring call so a transient keyring failure can't desync
        // the runtime's tool list.
        if was_enabled {
            self.notify_tools_changed();
        }

        let remove = self.remove_oauth_token.lock().unwrap().clone();
        if let Err(e) = remove(&server.url) {
            return Ok(ToolCallResult::error(format!(
                "failed to clear credentials for {id:?}: {e}"
            )));
        }

        let mut msg = format!("cleared credentials for {id:?} ({}).\n", server.url);
        if was_enabled {
            msg.push_str("the server was enabled and has been disabled; re-enable it to start a fresh connection.\n");
        } else {
            msg.push_str("enable the server to start a fresh connection.\n");
        }
        Ok(ToolCallResult::success(msg))
    }
}

/// Go `matchesQuery`: true if any of the searchable string fields
/// contains `q`. `q` is expected to be already lower-cased and trimmed.
fn matches_query(s: &Server, q: &str) -> bool {
    [
        s.id.as_str(),
        s.title.as_str(),
        s.description.as_str(),
        s.category.as_str(),
    ]
    .iter()
    .any(|field| field.to_lowercase().contains(q))
        || s.tags.iter().any(|tag| tag.to_lowercase().contains(q))
}

/// Go `unknownIDs`: the sorted, de-duplicated ids present in the
/// allow/block sets but absent from the catalog. Used to warn about
/// config typos.
fn unknown_ids(servers: &[Server], sets: [&BTreeSet<String>; 2]) -> Vec<String> {
    let known: BTreeSet<&str> = servers.iter().map(|s| s.id.as_str()).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for set in sets {
        for id in set {
            if known.contains(id.as_str()) || seen.contains(id) {
                continue;
            }
            seen.insert(id.clone());
            out.push(id.clone());
        }
    }
    out.sort();
    out
}

/// Go `toIDSet`: a lookup set from a list of server ids, dropping
/// empty / whitespace-only entries. Empty in, empty out.
fn to_id_set(ids: &[String]) -> BTreeSet<String> {
    ids.iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .map(|id| (*id).to_string())
        .collect()
}

/// Go `SearchArgs`: the input schema for the search meta-tool.
#[derive(Deserialize)]
struct SearchArgs {
    /// Go `SearchArgs.Query`: the keyword to look for. Empty matches
    /// everything.
    #[serde(default)]
    query: String,
}

/// Go `SearchResult`: one row in the search response.
#[derive(Serialize)]
struct SearchResult {
    id: String,
    title: String,
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    category: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    auth: String,
    url: String,
    enabled: bool,
}

/// Go `EnableArgs`: the input schema for enable_remote_mcp_server.
#[derive(Deserialize)]
struct EnableArgs {
    #[serde(default)]
    id: String,
}

/// Go `DisableArgs`: the input schema for disable_remote_mcp_server.
#[derive(Deserialize)]
struct DisableArgs {
    #[serde(default)]
    id: String,
}

/// Go `ListArgs` (no params).
/// Go `EnabledServer`: the runtime state of a single enabled MCP server.
#[derive(Serialize)]
struct EnabledServer {
    id: String,
    title: String,
    url: String,
    auth: String,
    started: bool,
}

/// Go `ResetAuthArgs`: the input schema for reset_remote_mcp_server_auth.
#[derive(Deserialize)]
struct ResetAuthArgs {
    #[serde(default)]
    id: String,
}

// Go `tools.MustSchemaFor[string]()`: the meta-tools all return text.
fn string_output_schema() -> Value {
    json!({"type": "string"})
}

fn search_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "Search keyword (matches id, title, description, category and tags; case-insensitive). Leave empty to list every catalog server.",
            },
        },
        "required": ["query"],
        "additionalProperties": false,
    })
}

/// Go `tools.MustSchemaFor[ListArgs]()` (empty struct): the
/// zero-parameter convention.
fn list_schema() -> Value {
    json!({"type": "object", "additionalProperties": false})
}

fn id_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string", "description": description},
        },
        "required": ["id"],
        "additionalProperties": false,
    })
}

/// Go `Describe`: a short, user-visible label for the /tools dialog.
impl Describer for Toolset {
    fn describe(&self) -> String {
        let count = self.state.lock().unwrap().catalog.count;
        format!("mcp_catalog(remote streamable-http, {count} servers)")
    }
}

/// Go `Instructions`: tells the model how to discover and activate
/// servers.
impl Instructable for Toolset {
    fn instructions(&self) -> String {
        format!(
            "## Remote MCP Catalog\n\nYou have access to a curated catalog of remote MCP servers (Docker MCP\nCatalog, streamable-http only). They are NOT active by default.\n\nWorkflow:\n  1. Call `{TOOL_NAME_SEARCH}` with a keyword to discover matching servers.\n     Use any term related to the user's intent (\"notion\", \"stripe\",\n     \"docs\", \"search\", \"browser\", …).\n  2. Call `{TOOL_NAME_ENABLE}` with the server's \"id\" to activate it.\n     This call BLOCKS until the connection (and any required OAuth\n     handshake) completes, so by the time it returns you have a\n     deterministic answer:\n       - SUCCESS — the server's tools (names prefixed with the server's\n         id and an underscore) are live. Continue with the user's\n         ORIGINAL request using them right away. Do NOT stop, do NOT\n         ask the user to repeat themselves, do NOT narrate connection\n         setup. Enabling a server is a means to an end, not a stopping\n         point.\n       - ERROR — the result text tells you exactly why (user declined\n         the authorization dialog, server refused). Act on that\n         specific reason; do NOT pretend the server is connected and do\n         NOT call any \"<id>_...\" tools (there are none).\n  3. Call `{TOOL_NAME_DISABLE}` to remove a server when no longer needed.\n     This tool only appears once at least one server is enabled.\n  4. If a previously enabled server starts rejecting requests\n     (credentials revoked, scopes changed, signed in to the wrong\n     account), call `{TOOL_NAME_RESET_AUTH}` to clear any persisted\n     credentials so the next enable starts fresh. This tool also only\n     appears once at least one server is enabled.\n\nPrefer enabling only the servers you actually need — every server adds\ntools to the prompt and contributes to context usage."
        )
    }
}

/// Go `Start` / `Stop`. Start is a no-op: the catalog is embedded and no
/// servers are auto-enabled. Lifecycle for individual MCP toolsets is
/// managed when Enable / Disable are invoked, with first-use lazy start
/// happening inside `tools()`. Stop tears down every enabled MCP
/// toolset; errors are logged but do not abort the loop so a
/// misbehaving server can't block agent shutdown.
#[async_trait]
impl Startable for Toolset {
    async fn start(&self, _ctx: &Context) -> Result<()> {
        Ok(())
    }

    async fn stop(&self, ctx: &Context) -> Result<()> {
        let enabled: Vec<(String, Arc<StartableToolSet>)> = {
            let mut en = self.enabled.write().unwrap();
            std::mem::take(&mut *en).into_iter().collect()
        };
        for (id, ts) in enabled {
            if let Err(e) = ts.stop(ctx).await {
                tracing::warn!(id, error = %e, "Failed to stop remote MCP toolset");
            }
        }
        Ok(())
    }
}

/// Go `SetElicitationHandler` / `SetOAuthSuccessHandler` /
/// `SetManagedOAuth` / `SetUnmanagedOAuthRedirectURI`: captured here
/// and re-attached to every freshly activated MCP toolset (and forwarded
/// to the ones already enabled).
impl Elicitable for Toolset {
    fn set_elicitation_handler(&self, handler: Option<ElicitationHandler>) {
        *self.elicitation_handler.lock().unwrap() = handler.clone();
        for ts in self.snapshot_enabled() {
            let ts: Arc<dyn ToolSet> = ts;
            if let Some(e) = as_::<dyn Elicitable>(&ts) {
                e.set_elicitation_handler(handler.clone());
            }
        }
    }
}

impl OAuthCapable for Toolset {
    fn set_oauth_success_handler(&self, handler: Option<OAuthSuccessHandler>) {
        *self.oauth_success_handler.lock().unwrap() = handler.clone();
        for ts in self.snapshot_enabled() {
            let ts: Arc<dyn ToolSet> = ts;
            if let Some(o) = as_::<dyn OAuthCapable>(&ts) {
                o.set_oauth_success_handler(handler.clone());
            }
        }
    }

    fn set_managed_oauth(&self, managed: bool) {
        self.managed_oauth.store(managed, Ordering::Relaxed);
        self.managed_oauth_set.store(true, Ordering::Relaxed);
        for ts in self.snapshot_enabled() {
            let ts: Arc<dyn ToolSet> = ts;
            if let Some(o) = as_::<dyn OAuthCapable>(&ts) {
                o.set_managed_oauth(managed);
            }
        }
    }

    fn set_unmanaged_oauth_redirect_uri(&self, uri: &str) {
        *self.unmanaged_oauth_redirect_uri.lock().unwrap() = uri.to_string();
        for ts in self.snapshot_enabled() {
            let ts: Arc<dyn ToolSet> = ts;
            if let Some(o) = as_::<dyn OAuthCapable>(&ts) {
                o.set_unmanaged_oauth_redirect_uri(uri);
            }
        }
    }
}

/// Go `SubscribeToolsChanged`: observes enable/disable and activated
/// servers' tool-list changes.
impl ChangeSubscriber for Toolset {
    fn subscribe_tools_changed(&self, handler: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        self.tools_changed.subscribe(Some(handler))
    }
}

#[async_trait]
impl ToolSet for Toolset {
    /// Go `Tools`: the meta-tools plus every tool exposed by an
    /// activated remote MCP server. Tools from unactivated servers are
    /// intentionally hidden so they don't bloat the prompt.
    ///
    /// First-call lazy start: each enabled server is started on its
    /// first enumeration. On startup the runtime probes tools with a
    /// non-interactive context, so OAuth-pending servers fail fast with
    /// authorization-required and are silently deferred. On interactive
    /// turns, start blocks on OAuth elicitation as the user expects, and
    /// the resulting tools join the result set on the next enumeration.
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let me = self
            .me
            .upgrade()
            .expect("mcp_catalog Toolset is always held in an Arc");

        let search_me = me.clone();
        let list_me = me.clone();
        let enable_me = me.clone();
        let disable_me = me.clone();
        let reset_me = me.clone();

        let mut result = vec![
            Tool {
                name: TOOL_NAME_SEARCH.to_string(),
                category: "mcp_catalog".to_string(),
                description: "Search the Docker MCP Catalog for remote streamable-http MCP servers matching a keyword. Returns id, title, description, auth requirements and category for each hit.".to_string(),
                parameters: search_schema(),
                output_schema: string_output_schema(),
                annotations: ToolAnnotations {
                    title: "Search remote MCP servers".to_string(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                handler: Some(new_handler(search_schema(), move |_ctx: Context, args: SearchArgs| {
                    let me = search_me.clone();
                    async move { me.handle_search(args).await }
                })),
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_LIST.to_string(),
                category: "mcp_catalog".to_string(),
                description: "List currently enabled remote MCP servers and their connection state.".to_string(),
                parameters: list_schema(),
                output_schema: string_output_schema(),
                annotations: ToolAnnotations {
                    title: "List enabled remote MCP servers".to_string(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                handler: Some(new_handler(list_schema(), move |_ctx: Context, _args: Value| {
                    let me = list_me.clone();
                    async move { me.handle_list().await }
                })),
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_ENABLE.to_string(),
                category: "mcp_catalog".to_string(),
                description: "Activate a remote MCP server from the catalog by id. Blocks until the connection (and any required OAuth handshake) completes; on success the server's tools are immediately available and you should continue with the user's original request using them.".to_string(),
                parameters: id_schema("Catalog id of the server to enable (use search_remote_mcp_servers to find it)."),
                output_schema: string_output_schema(),
                annotations: ToolAnnotations {
                    title: "Enable remote MCP server".to_string(),
                    ..Default::default()
                },
                handler: Some(new_handler(
                    id_schema("Catalog id of the server to enable (use search_remote_mcp_servers to find it)."),
                    move |ctx: Context, args: EnableArgs| {
                        let me = enable_me.clone();
                        async move { me.handle_enable(&ctx, args).await }
                    },
                )),
                ..Default::default()
            },
        ];

        let enabled: Vec<(String, Arc<StartableToolSet>)> = {
            let en = self.enabled.read().unwrap();
            en.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };

        // disable_remote_mcp_server and reset_remote_mcp_server_auth
        // only make sense once at least one server is enabled. Hiding
        // them otherwise keeps the meta-tool surface (and the LLM's
        // prompt) minimal until the model has actually activated
        // something.
        if !enabled.is_empty() {
            result.push(Tool {
                name: TOOL_NAME_DISABLE.to_string(),
                category: "mcp_catalog".to_string(),
                description: "Disable a previously enabled remote MCP server, dropping its tools from the active set.".to_string(),
                parameters: id_schema("Catalog id of the server to disable."),
                output_schema: string_output_schema(),
                annotations: ToolAnnotations {
                    title: "Disable remote MCP server".to_string(),
                    ..Default::default()
                },
                handler: Some(new_handler(
                    id_schema("Catalog id of the server to disable."),
                    move |ctx: Context, args: DisableArgs| {
                        let me = disable_me.clone();
                        async move { me.handle_disable(&ctx, args).await }
                    },
                )),
                ..Default::default()
            });
            result.push(Tool {
                name: TOOL_NAME_RESET_AUTH.to_string(),
                category: "mcp_catalog".to_string(),
                description: "Clear any persisted credentials for a catalog server so the next enable starts a fresh connection. Use when a previously enabled server starts rejecting requests. No-op for servers with no persisted credentials.".to_string(),
                parameters: id_schema("Catalog id of the server whose persisted credentials should be cleared."),
                output_schema: string_output_schema(),
                annotations: ToolAnnotations {
                    title: "Reset remote MCP server auth".to_string(),
                    destructive_hint: Some(true),
                    ..Default::default()
                },
                handler: Some(new_handler(
                    id_schema("Catalog id of the server whose persisted credentials should be cleared."),
                    move |ctx: Context, args: ResetAuthArgs| {
                        let me = reset_me.clone();
                        async move { me.handle_reset_auth(&ctx, args).await }
                    },
                )),
                ..Default::default()
            });
        }

        // Stable iteration order: handleEnable / handleDisable can run
        // between tools() invocations, but for a given snapshot we want
        // a deterministic merged list so model-side prompt caches and
        // TUI rendering don't flicker on each turn.
        let mut enabled = enabled;
        enabled.sort_by(|a, b| a.0.cmp(&b.0));

        for (id, ts) in enabled {
            if ctx.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }

            if !ts.is_started().await {
                match ts.start(ctx).await {
                    Ok(()) => {}
                    Err(err) => {
                        // Diagnostic breadcrumb so the
                        // deferred-vs-declined classification is
                        // visible in --debug logs without having to
                        // instrument the OAuth transport itself.
                        tracing::debug!(
                            id,
                            auth_required = is_authorization_required(&err),
                            oauth_declined = is_oauth_declined(&err),
                            error = %err,
                            "Enabled remote MCP server failed to start"
                        );
                        // Auth-required is an *expected* deferral when
                        // probing with a non-interactive context
                        // (startup tool count) or when the elicitation
                        // bridge is not yet ready. Silent — the next
                        // interactive turn will retry and surface the
                        // OAuth dialog naturally.
                        if is_authorization_required(&err) {
                            tracing::debug!(
                                id,
                                "Remote MCP server requires authorization; deferred to next turn"
                            );
                            continue;
                        }
                        // User explicitly dismissed the host's
                        // authorization dialog. Treat that as
                        // "deactivate this server" so the very next
                        // tools() call does not re-fire the OAuth flow
                        // and re-pop the dialog the user just closed.
                        // The model can re-enable the server
                        // explicitly if the user changes their mind.
                        if is_oauth_declined(&err) {
                            tracing::info!(
                                id,
                                "Remote MCP server OAuth declined by user; removing from enabled set"
                            );
                            self.disable_after_decline(ctx, &id, &ts).await;
                            continue;
                        }
                        // User stopped the in-progress turn while
                        // OAuth was parked. Same lifecycle reasoning
                        // as the declined branch: the catalog Toolset
                        // is owned by the RuntimeSession and outlives
                        // the RunStream, so leaving the entry behind
                        // would let the next user message's tools()
                        // iteration silently re-start the wrapper and
                        // re-pop the same dialog the user just
                        // abandoned.
                        if is_canceled(&err) {
                            tracing::info!(
                                id,
                                "Remote MCP server start cancelled by user; removing from enabled set"
                            );
                            self.disable_after_decline(ctx, &id, &ts).await;
                            continue;
                        }
                        // Real failure: log once per streak
                        // (StartableToolSet dedupes) so a misbehaving
                        // server doesn't flood logs.
                        if ts.should_report_failure().await {
                            tracing::warn!(
                                id,
                                error = %err,
                                "Failed to start enabled remote MCP server"
                            );
                        } else {
                            tracing::debug!(
                                id,
                                error = %err,
                                "Remote MCP server still unavailable"
                            );
                        }
                        continue;
                    }
                }
            }

            // Post-start re-check: a concurrent handleDisable could
            // have removed the id from `enabled` and called stop() on
            // the very reference we hold. Once start() returns,
            // started=true again. If the entry is gone (or has been
            // replaced by a fresh enable allocating a new wrapper),
            // stop the session we just brought up so we don't leak it
            // AND don't surface tools for a server the user explicitly
            // disabled.
            let superseded = {
                let en = self.enabled.read().unwrap();
                match en.get(&id) {
                    None => true,
                    Some(cur) => !Arc::ptr_eq(cur, &ts),
                }
            };
            if superseded {
                if let Err(stop_err) = ts.stop(ctx).await {
                    if !is_canceled(&stop_err) {
                        tracing::debug!(
                            id,
                            error = %stop_err,
                            "Failed to stop superseded remote MCP toolset"
                        );
                    }
                }
                continue;
            }

            match ts.tools(ctx).await {
                Ok(server_tools) => result.extend(server_tools),
                Err(e) => {
                    tracing::warn!(id, error = %e, "Failed to list tools for enabled remote MCP server");
                }
            }
        }

        Ok(result)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn Instructable,
            dyn Describer,
            dyn Elicitable,
            dyn OAuthCapable,
            dyn ChangeSubscriber,
            Self
        )
    }
}

/// Go `CreateToolSet` (`creator.go`): builds the toolset from its YAML
/// declaration; register it with
/// [`ruagent_tools`' `creator_from_toolset`](crate) adapter in
/// teamloader.
pub fn create_tool_set(toolset: &latest::Toolset) -> Result<Arc<dyn ToolSet>> {
    Ok(new(CatalogOptions {
        allowed_servers: toolset.allowed_servers.clone(),
        blocked_servers: toolset.blocked_servers.clone(),
    }))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
