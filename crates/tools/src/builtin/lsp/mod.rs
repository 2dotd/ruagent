//! Port of `pkg/tools/builtin/lsp` (`lsp.go`, `creator.go`): stateless code
//! intelligence tools backed by any Language Server Protocol server.
//!
//! Process lifecycle lives in [`lifecycle`] (Go `lsp_lifecycle.go`), the
//! per-agent fan-out across several servers in [`multiplexer`] (Go
//! `lsp_multiplexer.go`). Tool-name constants are frozen API.
//!
//! Deviations (see `docs/port/tools.md`):
//! - Go's `h.mu` (held across blocking pipe I/O) is a tokio mutex over
//!   [`Conn`]; capabilities and server info, which Go also guards with
//!   `h.mu`, sit in a separate std mutex so `tools()` never waits on an
//!   in-flight request.
//! - The pipes are boxed `AsyncRead`/`AsyncWrite` so protocol tests can
//!   drive the handler over an in-memory duplex instead of a process.
//! - Text edits index lines by byte like Go, but clamp to a UTF-8 char
//!   boundary instead of producing invalid UTF-8.
//! - The OpenTelemetry span attributes Go stamps in `lspTool` are not
//!   ported (no tracing exporter in this crate).

mod lifecycle;
mod multiplexer;

pub use multiplexer::{Backend, Multiplexer};

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use ruagent_config::latest;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::capabilities::{
    ChangeSubscriber, ChangeSubscribers, Instructable, Kinder, MergeSibling, Mergeable, Named,
    Restartable, StartReporter, Startable, Unsubscribe,
};
use crate::handler::new_handler;
use crate::lifecycle::{self as lc, Policy, Sentinel, StateInfo, Supervisor};
use crate::status::Statable;

/// Go `ToolNameLSPWorkspace`.
pub const TOOL_NAME_LSP_WORKSPACE: &str = "lsp_workspace";
/// Go `ToolNameLSPHover`.
pub const TOOL_NAME_LSP_HOVER: &str = "lsp_hover";
/// Go `ToolNameLSPDefinition`.
pub const TOOL_NAME_LSP_DEFINITION: &str = "lsp_definition";
/// Go `ToolNameLSPReferences`.
pub const TOOL_NAME_LSP_REFERENCES: &str = "lsp_references";
/// Go `ToolNameLSPDocumentSymbols`.
pub const TOOL_NAME_LSP_DOCUMENT_SYMBOLS: &str = "lsp_document_symbols";
/// Go `ToolNameLSPWorkspaceSymbols`.
pub const TOOL_NAME_LSP_WORKSPACE_SYMBOLS: &str = "lsp_workspace_symbols";
/// Go `ToolNameLSPDiagnostics`.
pub const TOOL_NAME_LSP_DIAGNOSTICS: &str = "lsp_diagnostics";
/// Go `ToolNameLSPRename`.
pub const TOOL_NAME_LSP_RENAME: &str = "lsp_rename";
/// Go `ToolNameLSPCodeActions`.
pub const TOOL_NAME_LSP_CODE_ACTIONS: &str = "lsp_code_actions";
/// Go `ToolNameLSPFormat`.
pub const TOOL_NAME_LSP_FORMAT: &str = "lsp_format";
/// Go `ToolNameLSPCallHierarchy`.
pub const TOOL_NAME_LSP_CALL_HIERARCHY: &str = "lsp_call_hierarchy";
/// Go `ToolNameLSPTypeHierarchy`.
pub const TOOL_NAME_LSP_TYPE_HIERARCHY: &str = "lsp_type_hierarchy";
/// Go `ToolNameLSPImplementations`.
pub const TOOL_NAME_LSP_IMPLEMENTATIONS: &str = "lsp_implementations";
/// Go `ToolNameLSPSignatureHelp`.
pub const TOOL_NAME_LSP_SIGNATURE_HELP: &str = "lsp_signature_help";
/// Go `ToolNameLSPInlayHints`.
pub const TOOL_NAME_LSP_INLAY_HINTS: &str = "lsp_inlay_hints";

/// Restart wait budget (Go `Restart`, matching the MCP toolset).
const RESTART_TIMEOUT: Duration = Duration::from_secs(35);

type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Reader = BufReader<Box<dyn AsyncRead + Send + Unpin>>;

/// The live session pipes; Go's `cmd`/`stdin`/`stdout` under `h.mu`.
#[derive(Default)]
pub(crate) struct Conn {
    /// Go `h.cmd != nil`: a session is published.
    pub(crate) active: bool,
    stdin: Option<Writer>,
    stdout: Option<Reader>,
}

/// Go `lspServerInfo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ServerInfo {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) version: String,
}

/// Go `lspServerCapabilities`: loosely typed provider values (missing,
/// bool, or an options object).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct ServerCapabilities {
    pub(crate) text_document_sync: Option<Value>,
    pub(crate) hover_provider: Option<Value>,
    pub(crate) completion_provider: Option<Value>,
    pub(crate) definition_provider: Option<Value>,
    pub(crate) references_provider: Option<Value>,
    pub(crate) document_symbol_provider: Option<Value>,
    pub(crate) workspace_symbol_provider: Option<Value>,
    pub(crate) code_action_provider: Option<Value>,
    pub(crate) document_formatting_provider: Option<Value>,
    pub(crate) rename_provider: Option<Value>,
    pub(crate) call_hierarchy_provider: Option<Value>,
    pub(crate) type_hierarchy_provider: Option<Value>,
    pub(crate) implementation_provider: Option<Value>,
    pub(crate) signature_help_provider: Option<Value>,
    pub(crate) inlay_hint_provider: Option<Value>,
}

/// What the initialize handshake reported (Go `serverInfo`/`capabilities`).
#[derive(Debug, Clone, Default)]
pub(crate) struct ServerState {
    pub(crate) server_info: Option<ServerInfo>,
    pub(crate) capabilities: Option<ServerCapabilities>,
}

/// Go `PositionArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PositionArgs {
    pub file: String,
    pub line: i64,
    pub character: i64,
}

/// Go `ReferencesArgs` (embedded `PositionArgs` flattened, as on the wire).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ReferencesArgs {
    pub file: String,
    pub line: i64,
    pub character: i64,
    /// `None` means the default (true).
    pub include_declaration: Option<bool>,
}

/// Go `FileArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FileArgs {
    pub file: String,
}

/// Go `WorkspaceSymbolsArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WorkspaceSymbolsArgs {
    pub query: String,
}

/// Go `RenameArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RenameArgs {
    pub file: String,
    pub line: i64,
    pub character: i64,
    pub new_name: String,
}

/// Go `CodeActionsArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CodeActionsArgs {
    pub file: String,
    pub start_line: i64,
    pub end_line: i64,
}

/// Go `CallHierarchyArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CallHierarchyArgs {
    pub file: String,
    pub line: i64,
    pub character: i64,
    pub direction: String,
}

/// Go `TypeHierarchyArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TypeHierarchyArgs {
    pub file: String,
    pub line: i64,
    pub character: i64,
    pub direction: String,
}

/// Go `InlayHintsArgs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct InlayHintsArgs {
    pub file: String,
    pub start_line: i64,
    pub end_line: i64,
}

/// Go `WorkspaceArgs`: no arguments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceArgs {}

// LSP result types. Every field defaults, like Go's lenient unmarshal.

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LspPosition {
    pub(crate) line: i64,
    pub(crate) character: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LspRange {
    pub(crate) start: LspPosition,
    pub(crate) end: LspPosition,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LspLocation {
    pub(crate) uri: String,
    pub(crate) range: LspRange,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct LspHover {
    contents: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LspSymbolInformation {
    pub(crate) name: String,
    pub(crate) kind: i64,
    pub(crate) location: LspLocation,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) container_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LspDocumentSymbol {
    name: String,
    kind: i64,
    range: LspRange,
    children: Vec<LspDocumentSymbol>,
}

/// Go `lspDiagnostic`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LspDiagnostic {
    pub(crate) range: LspRange,
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) severity: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) code: Option<Value>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) source: String,
    pub(crate) message: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LspWorkspaceEdit {
    /// Go `map[string][]lspTextEdit`; kept in the server's order (Go map
    /// order is random, nothing depends on it).
    changes: serde_json::Map<String, Value>,
    document_changes: Vec<LspTextDocumentEdit>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LspTextEdit {
    pub(crate) range: LspRange,
    pub(crate) new_text: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LspTextDocumentEdit {
    text_document: LspVersionedTextDocumentIdentifier,
    edits: Vec<LspTextEdit>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct LspVersionedTextDocumentIdentifier {
    uri: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LspCodeAction {
    title: String,
    kind: String,
    is_preferred: bool,
}

/// Go `lspCallHierarchyItem`; re-sent verbatim in the follow-up request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LspCallHierarchyItem {
    pub(crate) name: String,
    pub(crate) kind: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) detail: String,
    pub(crate) uri: String,
    pub(crate) range: LspRange,
    pub(crate) selection_range: LspRange,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LspCallHierarchyIncomingCall {
    from: LspCallHierarchyItem,
    from_ranges: Vec<LspRange>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct LspCallHierarchyOutgoingCall {
    to: LspCallHierarchyItem,
}

/// Go `lspTypeHierarchyItem` (same shape as the call hierarchy item).
pub(crate) type LspTypeHierarchyItem = LspCallHierarchyItem;

/// Go `lspSignatureHelp`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LspSignatureHelp {
    pub(crate) signatures: Vec<LspSignatureInformation>,
    pub(crate) active_signature: i64,
    pub(crate) active_parameter: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct LspSignatureInformation {
    pub(crate) label: String,
    pub(crate) documentation: Option<Value>,
    pub(crate) parameters: Vec<LspParameterInformation>,
    pub(crate) active_parameter: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct LspParameterInformation {
    pub(crate) label: Value,
    pub(crate) documentation: Option<Value>,
}

/// Go `lspInlayHint`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct LspInlayHint {
    pub(crate) position: LspPosition,
    pub(crate) label: Value,
    pub(crate) kind: i64,
}

/// Go `lspHandler`.
pub(crate) struct Handler {
    pub(crate) conn: tokio::sync::Mutex<Conn>,
    pub(crate) initialized: AtomicBool,
    request_id: AtomicI64,
    pub(crate) supervisor: Arc<Supervisor>,
    tools_changed: ChangeSubscribers,

    command: String,
    args: Vec<String>,
    env: Vec<String>,
    working_dir: String,
    file_types: RwLock<Vec<String>>,

    pub(crate) diagnostics: RwLock<HashMap<String, Vec<LspDiagnostic>>>,
    pub(crate) diagnostics_version: AtomicI64,
    pub(crate) open_files: RwLock<HashMap<String, i64>>,

    pub(crate) server: Mutex<ServerState>,
}

/// Go `ToolSet`: implements the tool set for any LSP server.
pub struct LspToolSet {
    pub(crate) handler: Arc<Handler>,
}

impl LspToolSet {
    /// Go `New`. A default policy uses the supervisor's built-in restart
    /// behaviour; the disconnect hook and log label are always set here.
    pub fn new(
        command: impl Into<String>,
        args: Vec<String>,
        env: Vec<String>,
        working_dir: impl Into<String>,
        policy: Option<Policy>,
    ) -> Arc<Self> {
        let command = command.into();
        let handler = Arc::new_cyclic(|weak: &std::sync::Weak<Handler>| {
            let mut base = policy.unwrap_or_default();
            base.logger = Some(format!("lsp.supervisor/{command}"));
            let on_disconnect = weak.clone();
            let base = base.with_on_disconnect(move |_| {
                // Reset diagnostics: the next server may not re-emit them and
                // stale data is worse than nothing.
                if let Some(h) = on_disconnect.upgrade() {
                    h.diagnostics.write().unwrap().clear();
                }
                async {}
            });
            let connector = Arc::new(lifecycle::Connector::new(weak.clone()));
            Handler {
                conn: tokio::sync::Mutex::new(Conn::default()),
                initialized: AtomicBool::new(false),
                request_id: AtomicI64::new(0),
                supervisor: Supervisor::new(format!("lsp/{command}"), connector, base),
                tools_changed: ChangeSubscribers::default(),
                command: command.clone(),
                args,
                env,
                working_dir: working_dir.into(),
                file_types: RwLock::new(Vec::new()),
                diagnostics: RwLock::new(HashMap::new()),
                diagnostics_version: AtomicI64::new(0),
                open_files: RwLock::new(HashMap::new()),
                server: Mutex::new(ServerState::default()),
            }
        });
        Arc::new(Self { handler })
    }

    /// Go `CreateToolSet` (used by the toolsets registry): resolves the
    /// command, layers the expanded toolset env over the host env, and
    /// checks an explicit working dir.
    pub async fn create(
        ctx: &Context,
        toolset: &latest::Toolset,
        agent_working_dir: &str,
        env: &dyn ruagent_platform::environment::Provider,
    ) -> std::result::Result<Arc<Self>, String> {
        let resolved = ruagent_platform_ext::toolinstall::resolver::ensure_command(
            &toolset.command,
            &toolset.version,
        )
        .await
        .map_err(|e| format!("resolving command {:?}: {e}", toolset.command))?;
        let values = ruagent_platform::environment::to_values(&toolset.env);
        let expanded = ruagent_platform::environment::expand_all(ctx, &values, env)
            .await
            .map_err(|e| format!("failed to expand the tool's environment variables: {e}"))?;
        // Host first so the configured env wins (last value for a key).
        let mut all: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
        all.extend(expanded);
        let all = ruagent_platform_ext::toolinstall::paths::prepend_bin_dir_to_env(&all);

        let cwd = crate::workingdir::resolve(&toolset.working_dir, agent_working_dir);
        if !toolset.working_dir.is_empty() {
            crate::workingdir::check_dir_exists(&cwd, "lsp")?;
        }
        let policy = lc::policy_from_config(&toolset.name, toolset.lifecycle.as_ref());
        let tool = Self::new(resolved, toolset.args.clone(), all, cwd, Some(policy));
        if !toolset.file_types.is_empty() {
            tool.set_file_types(toolset.file_types.clone());
        }
        Ok(tool)
    }

    /// Go `SetFileTypes`.
    pub fn set_file_types(&self, file_types: Vec<String>) {
        *self.handler.file_types.write().unwrap() = file_types;
    }

    /// Go `WorkingDir` (testing only).
    pub fn working_dir(&self) -> &str {
        &self.handler.working_dir
    }

    /// Go `HandlesFile`.
    pub fn handles_file(&self, path: &str) -> bool {
        self.handler.handles_file(path)
    }

    pub(crate) fn command(&self) -> &str {
        &self.handler.command
    }

    /// Go `Start`.
    pub async fn start(&self, ctx: &Context) -> Result<()> {
        self.handler.supervisor.start(ctx).await.map_err(Into::into)
    }

    /// Go `Stop`.
    pub async fn stop(&self, ctx: &Context) -> Result<()> {
        self.handler.supervisor.stop(ctx).await.map_err(Into::into)
    }

    /// Go `State`.
    pub fn state(&self) -> StateInfo {
        self.handler.supervisor.state()
    }
}

#[async_trait]
impl Startable for LspToolSet {
    async fn start(&self, ctx: &Context) -> Result<()> {
        LspToolSet::start(self, ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        LspToolSet::stop(self, ctx).await
    }
}

/// Go `IsStarted`: only a give-up (Failed) or Stopped needs external
/// action; a transient Restarting self-heals on the watcher.
#[async_trait]
impl StartReporter for LspToolSet {
    async fn is_started(&self) -> bool {
        !self.handler.supervisor.state().state.is_terminal()
    }
}

/// Go `Restart`: terminal supervisors recover via Start; otherwise drop the
/// session and wait for the reconnect.
#[async_trait]
impl Restartable for LspToolSet {
    async fn restart(&self, ctx: &Context) -> Result<()> {
        let sup = &self.handler.supervisor;
        if sup.state().state.is_terminal() {
            return sup.start(ctx).await.map_err(Into::into);
        }
        sup.restart_and_wait(ctx, RESTART_TIMEOUT)
            .await
            .map_err(Into::into)
    }
}

impl Statable for LspToolSet {
    fn state(&self) -> StateInfo {
        LspToolSet::state(self)
    }
}

impl Kinder for LspToolSet {
    fn kind(&self) -> String {
        "LSP".into()
    }
}

/// Go `Name`: the command's basename ("gopls", "rust-analyzer").
impl Named for LspToolSet {
    fn name(&self) -> String {
        go_base(&self.handler.command)
    }
}

impl ChangeSubscriber for LspToolSet {
    fn subscribe_tools_changed(&self, handler: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        self.handler.tools_changed.subscribe(Some(handler))
    }
}

/// Go `MergeKey`/`Merge`: sibling LSP toolsets of one agent become a
/// [`Multiplexer`].
impl Mergeable for LspToolSet {
    fn merge_key(&self) -> String {
        "lsp".into()
    }

    fn merge(&self, siblings: Vec<MergeSibling>) -> Arc<dyn ToolSet> {
        let backends = siblings
            .into_iter()
            .filter_map(|s| {
                ruagent_core::tools::as_cap::<LspToolSet>(&s.raw).map(|lsp| Backend {
                    lsp,
                    toolset: s.wrapped,
                })
            })
            .collect();
        Multiplexer::new(backends)
    }
}

/// Go `Instructions`.
pub const INSTRUCTIONS: &str = r#"# LSP Code Intelligence Tools

Stateless code intelligence tools via Language Server Protocol. Just provide file path and position.

## Getting Started

Use lsp_workspace at the start of every session to learn about the workspace and available capabilities.

## Read Workflow

1. **Find symbols**: Use lsp_workspace_symbols for fuzzy search. Example: lsp_workspace_symbols({"query":"server"})
2. **Understand file structure**: Use lsp_document_symbols for a hierarchical symbol list
3. **Inspect symbols**: Use lsp_hover for type signatures and documentation
4. **Navigate**: Use lsp_definition to jump to definitions
5. **Understand dependencies**: Use lsp_call_hierarchy (outgoing) or lsp_type_hierarchy (supertypes)

## Edit Workflow

1. **Read first**: Follow the Read Workflow to understand relevant code
2. **Find references**: Before modifying any symbol definition, you MUST use lsp_references to find all usages. Example: lsp_references({"file":"/path/to/file.go", "line": 42, "character": 15})
3. **Check implementations**: Before modifying interfaces, use lsp_implementations to find all concrete implementations
4. **Make edits**: Apply all planned changes
5. **Check errors**: After every modification, you MUST call lsp_diagnostics on edited files. Use lsp_code_actions for suggested fixes. Ignore irrelevant hint/info diagnostics
6. **Format**: Once error-free, use lsp_format for consistent style

## Position Format

Line and character positions are 1-based."#;

impl Instructable for LspToolSet {
    fn instructions(&self) -> String {
        INSTRUCTIONS.to_string()
    }
}

#[async_trait]
impl ToolSet for LspToolSet {
    /// Go `Tools`: the full catalogue before initialize (the runtime refreshes
    /// on the tools-changed notification), the capability-filtered one after.
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let all = all_lsp_tools(&self.handler);
        let caps = self.handler.server.lock().unwrap().capabilities.clone();
        Ok(match caps {
            None => all,
            Some(caps) => filter_by_capabilities(all, Some(&caps)),
        })
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn StartReporter,
            dyn Restartable,
            dyn Instructable,
            dyn Statable,
            dyn Kinder,
            dyn Named,
            dyn ChangeSubscriber,
            dyn Mergeable,
            Self
        )
    }
}

// --- schemas (Go `tools.MustSchemaFor[...]`) ---

fn str_prop(desc: &str) -> Value {
    json!({"description": desc, "type": "string"})
}

fn int_prop(desc: &str) -> Value {
    json!({"description": desc, "type": "integer"})
}

fn object_schema(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut properties = serde_json::Map::new();
    for (k, v) in props {
        properties.insert(k.to_string(), v);
    }
    let mut out = serde_json::Map::new();
    out.insert("additionalProperties".into(), Value::Bool(false));
    out.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        out.insert("required".into(), json!(required));
    }
    out.insert("type".into(), json!("object"));
    Value::Object(out)
}

fn position_props() -> Vec<(&'static str, Value)> {
    vec![
        ("file", str_prop("Absolute path to the source file")),
        ("line", int_prop("Line number (1-based)")),
        (
            "character",
            int_prop("Character position on the line (1-based)"),
        ),
    ]
}

fn workspace_schema() -> Value {
    object_schema(Vec::new(), &[])
}

fn position_schema() -> Value {
    object_schema(position_props(), &["file", "line", "character"])
}

fn references_schema() -> Value {
    let mut p = position_props();
    p.push((
        "include_declaration",
        json!({"description": "Include the declaration in results (default: true)", "type": "boolean"}),
    ));
    object_schema(p, &["file", "line", "character"])
}

fn file_schema() -> Value {
    object_schema(
        vec![("file", str_prop("Absolute path to the source file"))],
        &["file"],
    )
}

fn workspace_symbols_schema() -> Value {
    object_schema(
        vec![(
            "query",
            str_prop("Search query to filter symbols (supports fuzzy matching)"),
        )],
        &["query"],
    )
}

fn rename_schema() -> Value {
    let mut p = position_props();
    p.push(("new_name", str_prop("The new name for the symbol")));
    object_schema(p, &["file", "line", "character", "new_name"])
}

fn code_actions_schema() -> Value {
    object_schema(
        vec![
            ("file", str_prop("Absolute path to the source file")),
            ("start_line", int_prop("Start line of the range (1-based)")),
            (
                "end_line",
                int_prop("End line of the range (1-based, defaults to start_line)"),
            ),
        ],
        &["file", "start_line"],
    )
}

fn call_hierarchy_schema() -> Value {
    let mut p = position_props();
    p.push((
        "direction",
        str_prop("Direction: 'incoming' (who calls this) or 'outgoing' (what this calls)"),
    ));
    object_schema(p, &["file", "line", "character", "direction"])
}

fn type_hierarchy_schema() -> Value {
    let mut p = position_props();
    p.push((
        "direction",
        str_prop("Direction: 'supertypes' (parent types) or 'subtypes' (child types)"),
    ));
    object_schema(p, &["file", "line", "character", "direction"])
}

fn inlay_hints_schema() -> Value {
    object_schema(
        vec![
            ("file", str_prop("Absolute path to the source file")),
            (
                "start_line",
                int_prop("Start line of range (1-based, default: 1)"),
            ),
            (
                "end_line",
                int_prop("End line of range (1-based, default: end of file)"),
            ),
        ],
        &["file"],
    )
}

/// Go `lspTool`.
fn lsp_tool(
    name: &str,
    title: &str,
    description: &str,
    read_only: bool,
    params: Value,
    handler: Arc<dyn ruagent_core::tools::ToolHandler>,
) -> Tool {
    Tool {
        name: name.into(),
        category: "lsp".into(),
        description: description.into(),
        parameters: params,
        handler: Some(handler),
        annotations: ToolAnnotations {
            title: title.into(),
            read_only_hint: Some(read_only),
            ..Default::default()
        },
        ..Default::default()
    }
}

macro_rules! bind {
    ($h:expr, $schema:expr, $ty:ty, $method:ident) => {{
        let h = Arc::clone($h);
        new_handler($schema, move |ctx: Context, a: $ty| {
            let h = Arc::clone(&h);
            async move { Ok(h.$method(&ctx, a).await) }
        })
    }};
}

/// Go `allLSPTools`.
pub(crate) fn all_lsp_tools(h: &Arc<Handler>) -> Vec<Tool> {
    vec![
        lsp_tool(TOOL_NAME_LSP_WORKSPACE, "Get Workspace Info",
            "Get workspace info and LSP server capabilities. Use at session start to discover available features. Takes no arguments.",
            true, workspace_schema(), bind!(h, workspace_schema(), WorkspaceArgs, workspace)),
        lsp_tool(TOOL_NAME_LSP_HOVER, "Get Symbol Info",
            "Get type signature, documentation, and hover info for a symbol at a given position.",
            true, position_schema(), bind!(h, position_schema(), PositionArgs, hover)),
        lsp_tool(TOOL_NAME_LSP_DEFINITION, "Go to Definition",
            "Find the definition location of a symbol. Returns file path and line number.",
            true, position_schema(), bind!(h, position_schema(), PositionArgs, definition)),
        lsp_tool(TOOL_NAME_LSP_REFERENCES, "Find References",
            "Find all references to a symbol across the codebase. IMPORTANT: You MUST use this before modifying any symbol definition. Set include_declaration to false to exclude the definition itself.",
            true, references_schema(), bind!(h, references_schema(), ReferencesArgs, references)),
        lsp_tool(TOOL_NAME_LSP_DOCUMENT_SYMBOLS, "List File Symbols",
            "List all symbols (functions, types, methods, variables, etc.) defined in a file as a hierarchical list.",
            true, file_schema(), bind!(h, file_schema(), FileArgs, document_symbols)),
        lsp_tool(TOOL_NAME_LSP_WORKSPACE_SYMBOLS, "Search Workspace Symbols",
            "Search for symbols across the workspace using fuzzy matching. Primary tool for locating symbols.",
            true, workspace_symbols_schema(), bind!(h, workspace_symbols_schema(), WorkspaceSymbolsArgs, workspace_symbols)),
        lsp_tool(TOOL_NAME_LSP_DIAGNOSTICS, "Get Diagnostics",
            "Get compiler errors, warnings, and hints for a file. IMPORTANT: You MUST call this after every code modification on edited files. Use lsp_code_actions for suggested fixes.",
            true, file_schema(), bind!(h, file_schema(), FileArgs, get_diagnostics)),
        lsp_tool(TOOL_NAME_LSP_RENAME, "Rename Symbol",
            "Rename a symbol across the entire workspace. WRITE operation - modifies files on disk. Run lsp_diagnostics on modified files afterward.",
            false, rename_schema(), bind!(h, rename_schema(), RenameArgs, rename)),
        lsp_tool(TOOL_NAME_LSP_CODE_ACTIONS, "Get Code Actions",
            "Get available code actions (quick fixes, refactorings) for a line or range. Use after lsp_diagnostics reports errors.",
            true, code_actions_schema(), bind!(h, code_actions_schema(), CodeActionsArgs, code_actions)),
        lsp_tool(TOOL_NAME_LSP_FORMAT, "Format File",
            "Format a file according to language standards. WRITE operation - modifies the file on disk. Only format after lsp_diagnostics reports no errors.",
            false, file_schema(), bind!(h, file_schema(), FileArgs, format)),
        lsp_tool(TOOL_NAME_LSP_CALL_HIERARCHY, "Call Hierarchy",
            "Analyze the call hierarchy of a function or method. Direction: 'incoming' (who calls this) or 'outgoing' (what this calls).",
            true, call_hierarchy_schema(), bind!(h, call_hierarchy_schema(), CallHierarchyArgs, call_hierarchy)),
        lsp_tool(TOOL_NAME_LSP_TYPE_HIERARCHY, "Type Hierarchy",
            "Analyze the type hierarchy. Direction: 'supertypes' (parent types) or 'subtypes' (child types).",
            true, type_hierarchy_schema(), bind!(h, type_hierarchy_schema(), TypeHierarchyArgs, type_hierarchy)),
        lsp_tool(TOOL_NAME_LSP_IMPLEMENTATIONS, "Find Implementations",
            "Find all concrete implementations of an interface or abstract method. IMPORTANT: You MUST use this before modifying interfaces to find all implementations needing updates.",
            true, position_schema(), bind!(h, position_schema(), PositionArgs, implementations)),
        lsp_tool(TOOL_NAME_LSP_SIGNATURE_HELP, "Signature Help",
            "Get function signature and parameter information at a call site. Position the cursor inside a function call's parentheses.",
            true, position_schema(), bind!(h, position_schema(), PositionArgs, signature_help)),
        lsp_tool(TOOL_NAME_LSP_INLAY_HINTS, "Inlay Hints",
            "Get inlay hints (type annotations, parameter names) for a file or line range. Omit start_line/end_line to get hints for the entire file.",
            true, inlay_hints_schema(), bind!(h, inlay_hints_schema(), InlayHintsArgs, inlay_hints)),
    ]
}

/// Go `filterByCapabilities`: `lsp_workspace` and `lsp_diagnostics` always
/// stay (diagnostics are server-pushed).
pub(crate) fn filter_by_capabilities(
    all: Vec<Tool>,
    caps: Option<&ServerCapabilities>,
) -> Vec<Tool> {
    all.into_iter()
        .filter(|t| {
            let keep = capability_supports(&t.name, caps);
            if !keep {
                tracing::debug!(tool = %t.name, "LSP tool hidden: server does not advertise capability");
            }
            keep
        })
        .collect()
}

/// Go `capabilitySupports`; unknown tool names are kept.
fn capability_supports(tool: &str, caps: Option<&ServerCapabilities>) -> bool {
    let Some(c) = caps else { return true };
    let v = match tool {
        TOOL_NAME_LSP_WORKSPACE | TOOL_NAME_LSP_DIAGNOSTICS => return true,
        TOOL_NAME_LSP_HOVER => &c.hover_provider,
        TOOL_NAME_LSP_DEFINITION => &c.definition_provider,
        TOOL_NAME_LSP_REFERENCES => &c.references_provider,
        TOOL_NAME_LSP_DOCUMENT_SYMBOLS => &c.document_symbol_provider,
        TOOL_NAME_LSP_WORKSPACE_SYMBOLS => &c.workspace_symbol_provider,
        TOOL_NAME_LSP_CODE_ACTIONS => &c.code_action_provider,
        TOOL_NAME_LSP_FORMAT => &c.document_formatting_provider,
        TOOL_NAME_LSP_RENAME => &c.rename_provider,
        TOOL_NAME_LSP_CALL_HIERARCHY => &c.call_hierarchy_provider,
        TOOL_NAME_LSP_TYPE_HIERARCHY => &c.type_hierarchy_provider,
        TOOL_NAME_LSP_IMPLEMENTATIONS => &c.implementation_provider,
        TOOL_NAME_LSP_SIGNATURE_HELP => &c.signature_help_provider,
        TOOL_NAME_LSP_INLAY_HINTS => &c.inlay_hint_provider,
        _ => return true,
    };
    is_provider_enabled(v.as_ref())
}

/// Go `isProviderEnabled`: any non-null, non-false value (options objects
/// included) advertises support.
pub(crate) fn is_provider_enabled(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => true,
    }
}

/// Go `capabilityStatus`.
pub(crate) fn capability_status(v: Option<&Value>) -> &'static str {
    if is_provider_enabled(v) {
        "Yes"
    } else {
        "No"
    }
}

/// A request result: the raw JSON text, empty when the response had none
/// (Go `json.RawMessage`).
fn is_empty_result(raw: &str, include_empty_array: bool) -> bool {
    raw.is_empty() || raw == "null" || (include_empty_array && raw == "[]")
}

fn position_params(uri: &str, line: i64, character: i64) -> Value {
    json!({
        "textDocument": {"uri": uri},
        "position": {"line": line - 1, "character": character - 1},
    })
}

/// Go `cmp.Or` for ints.
fn or_int(a: i64, b: i64) -> i64 {
    if a != 0 {
        a
    } else {
        b
    }
}

impl Handler {
    fn tool_error(msg: impl Into<String>) -> ToolCallResult {
        ToolCallResult::error(msg)
    }

    /// Go `ensureInitialized`: lazy-starts through the supervisor. A pending
    /// crash-loop report is returned without calling Start: this path
    /// bypasses the startable wrapper's backoff gate, so it must not consume
    /// the one-shot report meant for that gate.
    pub(crate) async fn ensure_initialized(&self, ctx: &Context) -> lc::Result<()> {
        if self.initialized.load(Ordering::Acquire) {
            return Ok(());
        }
        if !self.supervisor.is_ready() {
            if let Some(e) = self.supervisor.pending_crash_loop_error() {
                return Err(lc::Error::context("failed to start LSP server", e));
            }
            if let Err(e) = self.supervisor.start(ctx).await {
                return Err(lc::Error::context("failed to start LSP server", e));
            }
        }
        let conn = self.conn.lock().await;
        if !self.initialized.load(Ordering::Acquire) || !conn.active {
            return Err(Sentinel::NotStarted.into());
        }
        Ok(())
    }

    /// Go `initializeLocked`: the initialize/initialized handshake.
    async fn initialize_locked(&self, conn: &mut Conn) -> lc::Result<()> {
        let root_uri = path_to_uri(&self.working_dir);
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "definition": {},
                    "references": {},
                    "implementation": {},
                    "documentSymbol": {},
                    "publishDiagnostics": {},
                    "rename": {"prepareSupport": true},
                    "codeAction": {
                        "codeActionLiteralSupport": {
                            "codeActionKind": {
                                "valueSet": ["quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports"]
                            }
                        }
                    },
                    "formatting": {},
                    "callHierarchy": {"dynamicRegistration": true},
                    "typeHierarchy": {"dynamicRegistration": true},
                    "signatureHelp": {
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            "parameterInformation": {"labelOffsetSupport": true}
                        }
                    },
                    "inlayHint": {"dynamicRegistration": true}
                },
                "workspace": {
                    "symbol": {},
                    "applyEdit": true,
                    "workspaceEdit": {"documentChanges": true}
                }
            }
        });
        let result = self
            .send_request_locked(conn, "initialize", Some(params))
            .await
            .map_err(|e| lc::Error::context("failed to initialize LSP", e))?;

        #[derive(Deserialize)]
        struct InitResult {
            #[serde(default)]
            capabilities: ServerCapabilities,
            #[serde(default, rename = "serverInfo")]
            server_info: Option<ServerInfo>,
        }
        match serde_json::from_str::<InitResult>(&result) {
            Ok(r) => {
                let mut s = self.server.lock().unwrap();
                s.capabilities = Some(r.capabilities);
                s.server_info = r.server_info;
            }
            Err(e) => tracing::debug!(error = %e, "Failed to parse initialize result"),
        }

        self.send_notification_locked(conn, "initialized", Some(json!({})))
            .await
            .map_err(|e| lc::Error::context("failed to send initialized notification", e))?;
        self.initialized.store(true, Ordering::Release);
        tracing::debug!(root_uri = %root_uri, "LSP server initialized");
        Ok(())
    }

    /// Go `prepareFileRequest`.
    async fn prepare_file_request(
        &self,
        ctx: &Context,
        file: &str,
    ) -> std::result::Result<String, String> {
        if let Err(e) = self.ensure_initialized(ctx).await {
            return Err(format!("LSP initialization failed: {e}"));
        }
        let uri = path_to_uri(file);
        if let Err(e) = self.open_file_on_demand(&uri).await {
            tracing::debug!(file, error = %e, "Failed to auto-open file");
        }
        Ok(uri)
    }

    /// Go `workspace`.
    pub(crate) async fn workspace(&self, ctx: &Context, _a: WorkspaceArgs) -> ToolCallResult {
        if let Err(e) = self.ensure_initialized(ctx).await {
            return Self::tool_error(format!("LSP initialization failed: {e}"));
        }
        let state = self.server.lock().unwrap().clone();
        let mut out = String::from("Workspace Information:\n");
        out.push_str(&format!("- Root: {}\n", self.working_dir));
        out.push_str(&format!("- LSP Command: {}\n", self.command));
        if let Some(info) = &state.server_info {
            if !info.name.is_empty() {
                let mut server = info.name.clone();
                if !info.version.is_empty() {
                    server.push(' ');
                    server.push_str(&info.version);
                }
                out.push_str(&format!("- Server: {server}\n"));
            }
        }
        let file_types = self.file_types.read().unwrap().clone();
        if file_types.is_empty() {
            out.push_str("- File types: all\n");
        } else {
            out.push_str(&format!("- File types: {}\n", file_types.join(", ")));
        }
        out.push_str("\nAvailable Capabilities:\n");
        match &state.capabilities {
            Some(c) => {
                for (label, v) in [
                    ("Hover", &c.hover_provider),
                    ("Go to Definition", &c.definition_provider),
                    ("Find References", &c.references_provider),
                    ("Find Implementations", &c.implementation_provider),
                    ("Document Symbols", &c.document_symbol_provider),
                    ("Workspace Symbols", &c.workspace_symbol_provider),
                    ("Code Actions", &c.code_action_provider),
                    ("Formatting", &c.document_formatting_provider),
                    ("Rename", &c.rename_provider),
                    ("Call Hierarchy", &c.call_hierarchy_provider),
                    ("Type Hierarchy", &c.type_hierarchy_provider),
                    ("Signature Help", &c.signature_help_provider),
                    ("Inlay Hints", &c.inlay_hint_provider),
                ] {
                    out.push_str(&format!("- {label}: {}\n", capability_status(v.as_ref())));
                }
            }
            None => out.push_str("- (capabilities not available)\n"),
        }
        ToolCallResult::success(out)
    }

    /// Go `hover`.
    pub(crate) async fn hover(&self, ctx: &Context, a: PositionArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(
                &mut conn,
                "textDocument/hover",
                Some(position_params(&uri, a.line, a.character)),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Hover request failed: {e}")),
        };
        if is_empty_result(&result, false) {
            return ToolCallResult::success("No information available at this position");
        }
        match serde_json::from_str::<LspHover>(&result) {
            Ok(h) => ToolCallResult::success(format_hover_contents(&h.contents)),
            Err(_) => ToolCallResult::success(result),
        }
    }

    /// Go `locationRequest`: shared by definition and implementations.
    async fn location_request(
        &self,
        ctx: &Context,
        method: &str,
        a: PositionArgs,
        empty_msg: &str,
    ) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(
                &mut conn,
                &format!("textDocument/{method}"),
                Some(position_params(&uri, a.line, a.character)),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("{method} request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            return ToolCallResult::success(empty_msg);
        }
        ToolCallResult::success(format_locations(&result))
    }

    pub(crate) async fn definition(&self, ctx: &Context, a: PositionArgs) -> ToolCallResult {
        self.location_request(ctx, "definition", a, "No definition found at this position")
            .await
    }

    pub(crate) async fn implementations(&self, ctx: &Context, a: PositionArgs) -> ToolCallResult {
        self.location_request(ctx, "implementation", a, "No implementations found")
            .await
    }

    /// Go `references`.
    pub(crate) async fn references(&self, ctx: &Context, a: ReferencesArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut params = position_params(&uri, a.line, a.character);
        params["context"] = json!({"includeDeclaration": a.include_declaration.unwrap_or(true)});
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(&mut conn, "textDocument/references", Some(params))
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("References request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            return ToolCallResult::success("No references found");
        }
        ToolCallResult::success(format_locations(&result))
    }

    /// Go `documentSymbols`.
    pub(crate) async fn document_symbols(&self, ctx: &Context, a: FileArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(
                &mut conn,
                "textDocument/documentSymbol",
                Some(json!({"textDocument": {"uri": uri}})),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Document symbols request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            return ToolCallResult::success("No symbols found in file");
        }
        ToolCallResult::success(format_symbols(&result))
    }

    /// Go `workspaceSymbols`.
    pub(crate) async fn workspace_symbols(
        &self,
        ctx: &Context,
        a: WorkspaceSymbolsArgs,
    ) -> ToolCallResult {
        if let Err(e) = self.ensure_initialized(ctx).await {
            return Self::tool_error(format!("LSP initialization failed: {e}"));
        }
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(
                &mut conn,
                "workspace/symbol",
                Some(json!({"query": a.query})),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Workspace symbols request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            if a.query.is_empty() {
                return ToolCallResult::success("No symbols found in workspace");
            }
            return ToolCallResult::success(format!("No symbols found matching '{}'", a.query));
        }
        ToolCallResult::success(format_symbols(&result))
    }

    /// Go `getDiagnostics`: a freshly opened file waits up to 2s for the
    /// server's first publish.
    pub(crate) async fn get_diagnostics(&self, ctx: &Context, a: FileArgs) -> ToolCallResult {
        if let Err(e) = self.ensure_initialized(ctx).await {
            return Self::tool_error(format!("LSP initialization failed: {e}"));
        }
        let uri = path_to_uri(&a.file);
        let was_open = self.is_file_open(&uri);
        if let Err(e) = self.open_file_on_demand(&uri).await {
            tracing::debug!(file = %a.file, error = %e, "Failed to auto-open file for diagnostics");
        }
        if !was_open {
            self.wait_for_diagnostics(ctx, Duration::from_secs(2)).await;
        }
        let diags = self.diagnostics.read().unwrap().get(&uri).cloned();
        match diags {
            Some(d) if !d.is_empty() => ToolCallResult::success(format_diagnostics(&a.file, &d)),
            _ => ToolCallResult::success(format!("No diagnostics for {}", a.file)),
        }
    }

    /// Go `rename`.
    pub(crate) async fn rename(&self, ctx: &Context, a: RenameArgs) -> ToolCallResult {
        if a.new_name.is_empty() {
            return Self::tool_error("new_name is required");
        }
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut params = position_params(&uri, a.line, a.character);
        params["newName"] = json!(a.new_name);
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(&mut conn, "textDocument/rename", Some(params))
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Rename failed: {e}")),
        };
        if is_empty_result(&result, false) {
            return Self::tool_error("Cannot rename symbol at this position");
        }
        let edit: LspWorkspaceEdit = match serde_json::from_str(&result) {
            Ok(e) => e,
            Err(e) => return Self::tool_error(format!("Failed to parse rename result: {e}")),
        };
        self.apply_workspace_edit(&mut conn, &edit, &a.new_name)
            .await
    }

    /// Go `codeActions`: the diagnostics on the requested lines travel in the
    /// request context.
    pub(crate) async fn code_actions(&self, ctx: &Context, a: CodeActionsArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let end_line = or_int(a.end_line, a.start_line);
        let mut conn = self.conn.lock().await;
        let range_diags: Vec<LspDiagnostic> = self
            .diagnostics
            .read()
            .unwrap()
            .get(&uri)
            .map(|d| {
                d.iter()
                    .filter(|d| {
                        let line = d.range.start.line + 1;
                        line >= a.start_line && line <= end_line
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let params = json!({
            "textDocument": {"uri": uri},
            "range": {
                "start": {"line": a.start_line - 1, "character": 0},
                "end": {"line": end_line - 1, "character": 999999},
            },
            "context": {"diagnostics": range_diags},
        });
        let result = match self
            .send_request_locked(&mut conn, "textDocument/codeAction", Some(params))
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Code actions request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            return ToolCallResult::success(format!(
                "No code actions available for {}:{}",
                a.file, a.start_line
            ));
        }
        ToolCallResult::success(format_code_actions(&a.file, a.start_line, &result))
    }

    /// Go `format`.
    pub(crate) async fn format(&self, ctx: &Context, a: FileArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let params = json!({
            "textDocument": {"uri": uri},
            "options": {"tabSize": 4, "insertSpaces": false},
        });
        let result = match self
            .send_request_locked(&mut conn, "textDocument/formatting", Some(params))
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Format request failed: {e}")),
        };
        let no_changes =
            || ToolCallResult::success(format!("No formatting changes needed for {}", a.file));
        if is_empty_result(&result, true) {
            return no_changes();
        }
        let edits: Vec<LspTextEdit> = match serde_json::from_str(&result) {
            Ok(e) => e,
            Err(e) => return Self::tool_error(format!("Failed to parse format result: {e}")),
        };
        if edits.is_empty() {
            return no_changes();
        }
        if let Err(e) = apply_text_edits_to_file(Path::new(&a.file), &edits) {
            return Self::tool_error(format!("Failed to apply formatting: {e}"));
        }
        if let Err(e) = self.notify_file_change_locked(&mut conn, &uri).await {
            tracing::debug!(error = %e, "Failed to notify LSP of format changes");
        }
        ToolCallResult::success(format!(
            "Formatted {}\nApplied {} formatting change(s)",
            a.file,
            edits.len()
        ))
    }

    /// Go `callHierarchy`.
    pub(crate) async fn call_hierarchy(
        &self,
        ctx: &Context,
        a: CallHierarchyArgs,
    ) -> ToolCallResult {
        if a.direction != "incoming" && a.direction != "outgoing" {
            return Self::tool_error("direction must be 'incoming' or 'outgoing'");
        }
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let prepared = match self
            .send_request_locked(
                &mut conn,
                "textDocument/prepareCallHierarchy",
                Some(position_params(&uri, a.line, a.character)),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Call hierarchy preparation failed: {e}")),
        };
        let none =
            || ToolCallResult::success("No call hierarchy information available at this position");
        if is_empty_result(&prepared, true) {
            return none();
        }
        let items: Vec<LspCallHierarchyItem> = match serde_json::from_str(&prepared) {
            Ok(i) => i,
            Err(e) => return Self::tool_error(format!("Failed to parse call hierarchy: {e}")),
        };
        if items.is_empty() {
            return none();
        }
        let incoming = a.direction == "incoming";
        let method = if incoming {
            "callHierarchy/incomingCalls"
        } else {
            "callHierarchy/outgoingCalls"
        };
        let mut out = String::new();
        for item in &items {
            let res = match self
                .send_request_locked(&mut conn, method, Some(json!({"item": item})))
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    return Self::tool_error(format!("Failed to get {} calls: {e}", a.direction))
                }
            };
            out.push_str(&if incoming {
                format_incoming_calls(&item.name, &res)
            } else {
                format_outgoing_calls(&item.name, &res)
            });
        }
        ToolCallResult::success(out)
    }

    /// Go `typeHierarchy`.
    pub(crate) async fn type_hierarchy(
        &self,
        ctx: &Context,
        a: TypeHierarchyArgs,
    ) -> ToolCallResult {
        if a.direction != "supertypes" && a.direction != "subtypes" {
            return Self::tool_error("direction must be 'supertypes' or 'subtypes'");
        }
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let prepared = match self
            .send_request_locked(
                &mut conn,
                "textDocument/prepareTypeHierarchy",
                Some(position_params(&uri, a.line, a.character)),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Type hierarchy preparation failed: {e}")),
        };
        let none =
            || ToolCallResult::success("No type hierarchy information available at this position");
        if is_empty_result(&prepared, true) {
            return none();
        }
        let items: Vec<LspTypeHierarchyItem> = match serde_json::from_str(&prepared) {
            Ok(i) => i,
            Err(e) => return Self::tool_error(format!("Failed to parse type hierarchy: {e}")),
        };
        if items.is_empty() {
            return none();
        }
        let method = format!("typeHierarchy/{}", a.direction);
        let mut label = a.direction.clone();
        label[..1].make_ascii_uppercase();
        let mut out = String::new();
        for item in &items {
            let res = match self
                .send_request_locked(&mut conn, &method, Some(json!({"item": item})))
                .await
            {
                Ok(r) => r,
                Err(e) => return Self::tool_error(format!("Failed to get {}: {e}", a.direction)),
            };
            out.push_str(&format_type_hierarchy(&item.name, &label, &res));
        }
        ToolCallResult::success(out)
    }

    /// Go `signatureHelp`.
    pub(crate) async fn signature_help(&self, ctx: &Context, a: PositionArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let mut conn = self.conn.lock().await;
        let result = match self
            .send_request_locked(
                &mut conn,
                "textDocument/signatureHelp",
                Some(position_params(&uri, a.line, a.character)),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Signature help request failed: {e}")),
        };
        if is_empty_result(&result, false) {
            return ToolCallResult::success("No signature help available at this position");
        }
        match serde_json::from_str::<LspSignatureHelp>(&result) {
            Ok(h) => ToolCallResult::success(format_signature_help(&h)),
            Err(_) => ToolCallResult::success(result),
        }
    }

    /// Go `inlayHints`.
    pub(crate) async fn inlay_hints(&self, ctx: &Context, a: InlayHintsArgs) -> ToolCallResult {
        let uri = match self.prepare_file_request(ctx, &a.file).await {
            Ok(u) => u,
            Err(e) => return Self::tool_error(e),
        };
        let start_line = or_int(a.start_line, 1);
        let end_line = or_int(a.end_line, 100_000);
        let mut conn = self.conn.lock().await;
        let params = json!({
            "textDocument": {"uri": uri},
            "range": {
                "start": {"line": start_line - 1, "character": 0},
                "end": {"line": end_line - 1, "character": 999999},
            },
        });
        let result = match self
            .send_request_locked(&mut conn, "textDocument/inlayHint", Some(params))
            .await
        {
            Ok(r) => r,
            Err(e) => return Self::tool_error(format!("Inlay hints request failed: {e}")),
        };
        if is_empty_result(&result, true) {
            return ToolCallResult::success(format!(
                "No inlay hints for {}:{start_line}-{end_line}",
                a.file
            ));
        }
        match serde_json::from_str::<Vec<LspInlayHint>>(&result) {
            Ok(h) => ToolCallResult::success(format_inlay_hints(&a.file, start_line, end_line, &h)),
            Err(_) => ToolCallResult::success(result),
        }
    }

    /// Go `applyWorkspaceEdit`: writes the edits, then tells the server about
    /// every open file so later requests see the new content.
    async fn apply_workspace_edit(
        &self,
        conn: &mut Conn,
        edit: &LspWorkspaceEdit,
        new_name: &str,
    ) -> ToolCallResult {
        let mut total = 0usize;
        let mut modified: Vec<PathBuf> = Vec::new();
        let mut counts: HashMap<PathBuf, usize> = HashMap::new();

        let mut apply = |uri: &str, edits: &[LspTextEdit]| -> std::result::Result<(), String> {
            let path = uri_to_path(uri).map_err(|e| format!("Failed to apply changes: {e}"))?;
            apply_text_edits_to_file(&path, edits)
                .map_err(|e| format!("Failed to apply changes to {}: {e}", path.display()))?;
            counts.insert(path.clone(), edits.len());
            total += edits.len();
            modified.push(path);
            Ok(())
        };
        for doc in &edit.document_changes {
            if let Err(e) = apply(&doc.text_document.uri, &doc.edits) {
                return Self::tool_error(e);
            }
        }
        for (uri, edits) in &edit.changes {
            let edits: Vec<LspTextEdit> = serde_json::from_value(edits.clone()).unwrap_or_default();
            if let Err(e) = apply(uri, &edits) {
                return Self::tool_error(e);
            }
        }
        if total == 0 {
            return ToolCallResult::success("No changes were needed");
        }
        for file in &modified {
            let uri = path_to_uri(&file.to_string_lossy());
            if self.is_file_open(&uri) {
                if let Err(e) = self.notify_file_change_locked(conn, &uri).await {
                    tracing::debug!(file = %file.display(), error = %e, "Failed to notify LSP of rename changes");
                }
            }
        }
        let mut out = format!(
            "Renamed to '{new_name}'\nModified {} file(s):\n",
            modified.len()
        );
        for file in &modified {
            out.push_str(&format!(
                "- {} ({} change(s))\n",
                file.display(),
                counts[file]
            ));
        }
        ToolCallResult::success(out)
    }

    // --- LSP protocol helpers ---

    /// Go `sendRequestLocked`: returns the raw result text ("" when absent).
    async fn send_request_locked(
        &self,
        conn: &mut Conn,
        method: &str,
        params: Option<Value>,
    ) -> lc::Result<String> {
        let id = self.request_id.fetch_add(1, Ordering::SeqCst) + 1;
        let mut req = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(p) = params {
            req["params"] = p;
        }
        self.write_message_locked(conn, &req).await?;
        self.read_response_locked(conn, id).await
    }

    async fn send_notification_locked(
        &self,
        conn: &mut Conn,
        method: &str,
        params: Option<Value>,
    ) -> lc::Result<()> {
        let mut msg = json!({"jsonrpc": "2.0", "method": method});
        if let Some(p) = params {
            msg["params"] = p;
        }
        self.write_message_locked(conn, &msg).await
    }

    /// Go `writeMessageLocked`: a nil stdin means the session was torn down.
    async fn write_message_locked(&self, conn: &mut Conn, msg: &Value) -> lc::Result<()> {
        let Some(stdin) = conn.stdin.as_mut() else {
            return Err(Sentinel::NotStarted.into());
        };
        let data = serde_json::to_vec(msg)
            .map_err(|e| lc::Error::msg(format!("failed to marshal message: {e}")))?;
        let header = format!("Content-Length: {}\r\n\r\n", data.len());
        stdin
            .write_all(header.as_bytes())
            .await
            .map_err(|e| lc::Error::context("failed to write header", e.into()))?;
        stdin
            .write_all(&data)
            .await
            .map_err(|e| lc::Error::context("failed to write body", e.into()))?;
        stdin
            .flush()
            .await
            .map_err(|e| lc::Error::context("failed to write body", e.into()))?;
        tracing::debug!(message = %String::from_utf8_lossy(&data), "LSP request sent");
        Ok(())
    }

    /// Go `readResponseLocked`: messages that are not the awaited response
    /// are processed as notifications.
    async fn read_response_locked(&self, conn: &mut Conn, expected: i64) -> lc::Result<String> {
        loop {
            let msg = self.read_message_locked(conn).await?;
            if let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&msg) {
                if m.get("id").and_then(Value::as_i64) == Some(expected) {
                    if let Some(err) = m.get("error").filter(|e| !e.is_null()) {
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
                        return Err(lc::Error::msg(format!("LSP error {code}: {message}")));
                    }
                    return Ok(m.get("result").map(Value::to_string).unwrap_or_default());
                }
            }
            self.process_notification(&msg);
        }
    }

    /// Go `readMessageLocked`: Content-Length framing.
    async fn read_message_locked(&self, conn: &mut Conn) -> lc::Result<Vec<u8>> {
        let Some(stdout) = conn.stdout.as_mut() else {
            return Err(Sentinel::NotStarted.into());
        };
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            let n = stdout
                .read_line(&mut line)
                .await
                .map_err(|e| lc::Error::context("failed to read header", e.into()))?;
            if n == 0 {
                let eof = io::Error::new(io::ErrorKind::UnexpectedEof, "EOF");
                return Err(lc::Error::context("failed to read header", eof.into()));
            }
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some(after) = line.strip_prefix("Content-Length:") {
                content_length = after
                    .trim()
                    .parse()
                    .map_err(|e| lc::Error::msg(format!("invalid Content-Length: {e}")))?;
            }
        }
        if content_length == 0 {
            return Err(lc::Error::msg("missing Content-Length header"));
        }
        let mut body = vec![0u8; content_length];
        stdout
            .read_exact(&mut body)
            .await
            .map_err(|e| lc::Error::context("failed to read body", e.into()))?;
        tracing::debug!(message = %String::from_utf8_lossy(&body), "LSP response received");
        Ok(body)
    }

    /// Go `processNotification`: stores published diagnostics.
    pub(crate) fn process_notification(&self, msg: &[u8]) {
        #[derive(Deserialize)]
        struct Notif {
            #[serde(default)]
            method: String,
            #[serde(default)]
            params: Value,
        }
        #[derive(Deserialize)]
        struct Publish {
            uri: String,
            #[serde(default)]
            diagnostics: Vec<LspDiagnostic>,
        }
        let Ok(n) = serde_json::from_slice::<Notif>(msg) else {
            return;
        };
        if n.method != "textDocument/publishDiagnostics" {
            return;
        }
        let Ok(p) = serde_json::from_value::<Publish>(n.params) else {
            return;
        };
        let count = p.diagnostics.len();
        {
            let mut d = self.diagnostics.write().unwrap();
            d.insert(p.uri.clone(), p.diagnostics);
            self.diagnostics_version.fetch_add(1, Ordering::SeqCst);
        }
        tracing::debug!(uri = %p.uri, count, "Received diagnostics");
    }

    /// Go `handlesFile`: no filter means every file.
    pub(crate) fn handles_file(&self, path: &str) -> bool {
        let types = self.file_types.read().unwrap();
        if types.is_empty() {
            return true;
        }
        let ext = go_ext(path).to_lowercase();
        types.iter().any(|ft| {
            let mut pattern = ft.to_lowercase();
            if !pattern.starts_with('.') {
                pattern.insert(0, '.');
            }
            ext == pattern
        })
    }

    pub(crate) fn is_file_open(&self, uri: &str) -> bool {
        self.open_files.read().unwrap().contains_key(uri)
    }

    /// Go `openFileOnDemand`: sends didOpen once per file and session.
    async fn open_file_on_demand(&self, uri: &str) -> std::result::Result<(), String> {
        if self.is_file_open(uri) {
            return Ok(());
        }
        let path = uri_to_path(uri)?;
        let path_str = path.to_string_lossy().to_string();
        if !self.handles_file(&path_str) {
            return Err(format!(
                "LSP does not handle file type: {}",
                go_ext(&path_str)
            ));
        }
        let content = std::fs::read(&path).map_err(|e| format!("failed to read file: {e}"))?;
        let language_id = detect_language_id(&path_str);
        let mut conn = self.conn.lock().await;
        let params = json!({
            "textDocument": {
                "uri": uri,
                "languageId": language_id,
                "version": 1,
                "text": String::from_utf8_lossy(&content),
            }
        });
        self.send_notification_locked(&mut conn, "textDocument/didOpen", Some(params))
            .await
            .map_err(|e| format!("failed to open document: {e}"))?;
        self.open_files.write().unwrap().insert(uri.to_string(), 1);
        tracing::debug!(uri, language_id, "Auto-opened file for LSP");
        Ok(())
    }

    /// Go `notifyFileChangeLocked`: re-reads the file and sends didChange.
    async fn notify_file_change_locked(
        &self,
        conn: &mut Conn,
        uri: &str,
    ) -> std::result::Result<(), String> {
        let path = uri_to_path(uri)?;
        let content = std::fs::read(&path).map_err(|e| format!("failed to read file: {e}"))?;
        let version = {
            let mut open = self.open_files.write().unwrap();
            let v = open.entry(uri.to_string()).or_insert(0);
            *v += 1;
            *v
        };
        let params = json!({
            "textDocument": {"uri": uri, "version": version},
            "contentChanges": [{"text": String::from_utf8_lossy(&content)}],
        });
        self.send_notification_locked(conn, "textDocument/didChange", Some(params))
            .await
            .map_err(|e| e.to_string())
    }

    /// Go `waitForDiagnostics`: returns on the first new publish, the
    /// timeout, or cancellation.
    async fn wait_for_diagnostics(&self, ctx: &Context, timeout: Duration) {
        let initial = self.diagnostics_version.load(Ordering::SeqCst);
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut ticker = tokio::time::interval(Duration::from_millis(100));
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = &mut deadline => return,
                _ = ticker.tick() => {
                    if self.diagnostics_version.load(Ordering::SeqCst) != initial {
                        return;
                    }
                }
            }
        }
    }

    /// Go `fireToolsChanged`.
    pub(crate) fn fire_tools_changed(&self) {
        self.tools_changed.notify();
    }
}

// --- paths and URIs ---

/// Go `filepath.Ext`: from the last dot of the final element.
fn go_ext(path: &str) -> &str {
    let base_start = path
        .rfind(['/', std::path::MAIN_SEPARATOR])
        .map_or(0, |i| i + 1);
    match path[base_start..].rfind('.') {
        Some(i) => &path[base_start + i..],
        None => "",
    }
}

/// Go `filepath.Base`.
fn go_base(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', std::path::MAIN_SEPARATOR]);
    if trimmed.is_empty() {
        return if path.is_empty() {
            ".".into()
        } else {
            "/".into()
        };
    }
    let start = trimmed
        .rfind(['/', std::path::MAIN_SEPARATOR])
        .map_or(0, |i| i + 1);
    trimmed[start..].to_string()
}

/// Go `url.URL.EscapedPath`: keeps unreserved chars and `$&+,/:;=@`.
const PATH_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b',')
    .remove(b'/')
    .remove(b':')
    .remove(b';')
    .remove(b'=')
    .remove(b'@');

/// Go `pathToURI` (RFC 8089): absolute, slash-separated, percent-encoded.
/// Windows drive paths become `file:///C:/...` and UNC paths `file://host/share`.
pub(crate) fn path_to_uri(path: &str) -> String {
    let abs = crate::support::ignore::lexical_abs(Path::new(path));
    let mut p = abs.to_string_lossy().to_string();
    if std::path::MAIN_SEPARATOR == '\\' {
        p = p.replace('\\', "/");
    }
    let (host, path) = if let Some(unc) = p.strip_prefix("//") {
        let (host, rest) = unc.split_once('/').unwrap_or((unc, ""));
        (host.to_string(), format!("/{rest}"))
    } else if !p.starts_with('/') {
        (String::new(), format!("/{p}"))
    } else {
        (String::new(), p)
    };
    format!("file://{host}{}", utf8_percent_encode(&path, PATH_ESCAPE))
}

/// Go `uriToPath`: a native path for disk access; errors on malformed or
/// non-file URIs.
pub(crate) fn uri_to_path(uri: &str) -> std::result::Result<PathBuf, String> {
    let p = uri_to_slash_path(uri)?;
    if std::path::MAIN_SEPARATOR == '\\' {
        return Ok(PathBuf::from(p.replace('/', "\\")));
    }
    Ok(PathBuf::from(p))
}

/// Go `uriToDisplayPath`: slash form for stable output; unconvertible URIs
/// are shown as-is.
pub(crate) fn uri_to_display_path(uri: &str) -> String {
    uri_to_slash_path(uri).unwrap_or_else(|_| uri.to_string())
}

/// Go `uriToSlashPath`, with Go `url.Parse`'s scheme, authority and escape
/// rules for the parts this needs.
fn uri_to_slash_path(uri: &str) -> std::result::Result<String, String> {
    let malformed = |why: &str| format!("malformed file URI {uri:?}: {why}");
    if uri.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(malformed("invalid control character in URL"));
    }
    let no_frag = uri.split_once('#').map_or(uri, |(a, _)| a);
    let no_query = no_frag.split_once('?').map_or(no_frag, |(a, _)| a);

    let scheme_end = no_query.find(':');
    let scheme = scheme_end
        .map(|i| &no_query[..i])
        .filter(|s| {
            let mut c = s.chars();
            c.next().is_some_and(|f| f.is_ascii_alphabetic())
                && c.all(|ch| ch.is_ascii_alphanumeric() || "+-.".contains(ch))
        })
        .unwrap_or("");
    if !scheme.eq_ignore_ascii_case("file") {
        return Err(format!("not a file URI: {uri:?}"));
    }
    let rest = &no_query[scheme.len() + 1..];

    let (host, raw_path) = match rest.strip_prefix("//") {
        Some(auth_and_path) => match auth_and_path.find('/') {
            Some(i) => (&auth_and_path[..i], &auth_and_path[i..]),
            None => (auth_and_path, ""),
        },
        // Go keeps a non-rooted remainder as Opaque, leaving Path empty.
        None if rest.starts_with('/') => ("", rest),
        None => ("", ""),
    };
    if let Some(bad) = host
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:[]%".contains(*c)))
    {
        return Err(malformed(&format!(
            "invalid character {bad:?} in host name"
        )));
    }
    let host = decode(host).map_err(|_| malformed("invalid URL escape in host"))?;
    let path = decode(raw_path).map_err(|_| malformed("invalid URL escape"))?;

    let path = if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        if is_windows_drive(&host) {
            // Non-standard file://C:/... form: the drive was parsed as host.
            format!("{host}{path}")
        } else {
            format!("//{host}{path}")
        }
    } else if is_windows_drive_uri_path(&path) {
        path[1..].to_string()
    } else {
        path
    };
    if path.is_empty() {
        return Err(format!("file URI {uri:?} has no path"));
    }
    Ok(path)
}

/// Strict percent-decoding (Go `url.PathUnescape` rejects bad escapes).
fn decode(s: &str) -> std::result::Result<String, ()> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        let valid = i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit();
        if !valid {
            return Err(());
        }
        i += 3;
    }
    Ok(percent_decode_str(s).decode_utf8_lossy().into_owned())
}

/// Go `isWindowsDriveURIPath`: "/C:/...".
fn is_windows_drive_uri_path(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':'
}

/// Go `isWindowsDrive`: a bare "C:".
fn is_windows_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Go `detectLanguageID`.
pub(crate) fn detect_language_id(path: &str) -> &'static str {
    let ext = go_ext(path).to_lowercase();
    let lang = match ext.as_str() {
        ".go" => "go",
        ".py" => "python",
        ".js" => "javascript",
        ".jsx" => "javascriptreact",
        ".ts" => "typescript",
        ".tsx" => "typescriptreact",
        ".rs" => "rust",
        ".c" | ".h" => "c",
        ".cpp" | ".cxx" | ".cc" | ".c++" | ".hpp" | ".hxx" | ".hh" | ".h++" => "cpp",
        ".java" => "java",
        ".rb" => "ruby",
        ".php" => "php",
        ".cs" => "csharp",
        ".swift" => "swift",
        ".kt" | ".kts" => "kotlin",
        ".scala" => "scala",
        ".lua" => "lua",
        ".r" => "r",
        ".sh" | ".bash" | ".zsh" => "shellscript",
        ".ps1" | ".psm1" => "powershell",
        ".sql" => "sql",
        ".html" | ".htm" => "html",
        ".css" => "css",
        ".scss" => "scss",
        ".sass" => "sass",
        ".less" => "less",
        ".json" => "json",
        ".yaml" | ".yml" => "yaml",
        ".xml" => "xml",
        ".md" | ".markdown" => "markdown",
        ".dockerfile" => "dockerfile",
        ".vue" => "vue",
        ".svelte" => "svelte",
        ".ex" | ".exs" => "elixir",
        ".erl" | ".hrl" => "erlang",
        ".hs" => "haskell",
        ".ml" | ".mli" => "ocaml",
        ".fs" | ".fsi" | ".fsx" => "fsharp",
        ".clj" | ".cljs" | ".cljc" => "clojure",
        ".dart" => "dart",
        ".groovy" => "groovy",
        ".pl" | ".pm" => "perl",
        ".tf" | ".tfvars" => "terraform",
        ".zig" => "zig",
        ".nim" => "nim",
        ".v" => "v",
        ".odin" => "odin",
        _ => "",
    };
    if !lang.is_empty() {
        return lang;
    }
    match go_base(path).to_lowercase().as_str() {
        "dockerfile" => "dockerfile",
        "makefile" | "gnumakefile" => "makefile",
        "cmakelists.txt" => "cmake",
        _ => "plaintext",
    }
}

// --- text edits ---

/// Go `applyTextEditsToFile`: applies edits bottom-up so earlier positions
/// stay valid.
fn apply_text_edits_to_file(path: &Path, edits: &[LspTextEdit]) -> std::result::Result<(), String> {
    let content = std::fs::read_to_string(path).map_err(|e| format!("failed to read file: {e}"))?;
    let mut lines: Vec<String> = content.split('\n').map(str::to_string).collect();
    let mut sorted = edits.to_vec();
    sorted.sort_by(|a, b| {
        (b.range.start.line, b.range.start.character)
            .cmp(&(a.range.start.line, a.range.start.character))
    });
    for e in &sorted {
        lines = apply_text_edit(&lines, e);
    }
    std::fs::write(path, lines.join("\n")).map_err(|e| format!("failed to write file: {e}"))
}

fn floor_char_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Go `applyTextEdit`: negative wire positions clamp to zero; ranges past
/// the end clamp to the last line.
pub(crate) fn apply_text_edit(lines: &[String], edit: &LspTextEdit) -> Vec<String> {
    let clamp = |n: i64| n.max(0) as usize;
    let start_line = clamp(edit.range.start.line);
    let mut start_char = clamp(edit.range.start.character);
    let mut end_line = clamp(edit.range.end.line);
    let mut end_char = clamp(edit.range.end.character);

    if start_line >= lines.len() {
        return lines.to_vec();
    }
    if end_line >= lines.len() {
        end_line = lines.len() - 1;
        end_char = lines[end_line].len();
    }
    start_char = floor_char_boundary(&lines[start_line], start_char);
    end_char = floor_char_boundary(&lines[end_line], end_char);
    // Go slices lines[:startLine] ++ new ++ lines[endLine+1:]; an inverted
    // range (end before start) therefore re-includes the lines between.
    let prefix = &lines[start_line][..start_char];
    let suffix = &lines[end_line][end_char..];
    let new_text = format!("{prefix}{}{suffix}", edit.new_text);

    let mut out: Vec<String> = lines[..start_line].to_vec();
    out.extend(new_text.split('\n').map(str::to_string));
    out.extend(lines[(end_line + 1).min(lines.len())..].iter().cloned());
    out
}

// --- formatting helpers ---

/// Go `formatHoverContents`.
pub(crate) fn format_hover_contents(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Object(m) => match m.get("value").and_then(Value::as_str) {
            Some(v) => v.to_string(),
            None => contents.to_string(),
        },
        Value::Array(items) => items
            .iter()
            .map(format_hover_contents)
            .collect::<Vec<_>>()
            .join("\n\n"),
        other => other.to_string(),
    }
}

/// Go `formatLocations`: a single location, an array, or the raw text.
pub(crate) fn format_locations(data: &str) -> String {
    if let Ok(loc) = serde_json::from_str::<LspLocation>(data) {
        if !loc.uri.is_empty() {
            return format_location(&loc);
        }
    }
    if let Ok(locs) = serde_json::from_str::<Vec<LspLocation>>(data) {
        if locs.is_empty() {
            return "No locations found".into();
        }
        let lines: Vec<String> = locs.iter().map(format_location).collect();
        return format!("Found {} location(s):\n{}", lines.len(), lines.join("\n"));
    }
    data.to_string()
}

/// Go `formatLocation`: 1-based.
pub(crate) fn format_location(loc: &LspLocation) -> String {
    format!(
        "- {}:{}:{}",
        uri_to_display_path(&loc.uri),
        loc.range.start.line + 1,
        loc.range.start.character + 1
    )
}

/// Go `formatSymbols`: hierarchical document symbols when ranges are set,
/// otherwise flat symbol information.
pub(crate) fn format_symbols(data: &str) -> String {
    if let Ok(doc) = serde_json::from_str::<Vec<LspDocumentSymbol>>(data) {
        if let Some(first) = doc.first() {
            if first.range.start.line > 0 || first.range.end.line > 0 {
                let mut lines = Vec::new();
                format_document_symbols(&doc, "", &mut lines);
                return lines.join("\n");
            }
        }
    }
    if let Ok(symbols) = serde_json::from_str::<Vec<LspSymbolInformation>>(data) {
        if symbols.is_empty() {
            return "No symbols found".into();
        }
        return symbols
            .iter()
            .map(|s| {
                let mut line = format!(
                    "- {} {} ({}:{})",
                    symbol_kind_name(s.kind),
                    s.name,
                    uri_to_display_path(&s.location.uri),
                    s.location.range.start.line + 1
                );
                if !s.container_name.is_empty() {
                    line.push_str(&format!(" [in {}]", s.container_name));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    data.to_string()
}

fn format_document_symbols(symbols: &[LspDocumentSymbol], indent: &str, lines: &mut Vec<String>) {
    for s in symbols {
        lines.push(format!(
            "{indent}- {} {} (line {})",
            symbol_kind_name(s.kind),
            s.name,
            s.range.start.line + 1
        ));
        if !s.children.is_empty() {
            format_document_symbols(&s.children, &format!("{indent}  "), lines);
        }
    }
}

/// Go `formatDiagnostics`.
pub(crate) fn format_diagnostics(file: &str, diags: &[LspDiagnostic]) -> String {
    let mut lines = vec![format!("Diagnostics for {file}:")];
    for d in diags {
        lines.push(format!(
            "- [{}] Line {}: {}",
            diagnostic_severity_name(d.severity),
            d.range.start.line + 1,
            d.message
        ));
    }
    lines.join("\n")
}

/// Go `symbolKindName`.
pub(crate) fn symbol_kind_name(kind: i64) -> String {
    const NAMES: [&str; 26] = [
        "File",
        "Module",
        "Namespace",
        "Package",
        "Class",
        "Method",
        "Property",
        "Field",
        "Constructor",
        "Enum",
        "Interface",
        "Function",
        "Variable",
        "Constant",
        "String",
        "Number",
        "Boolean",
        "Array",
        "Object",
        "Key",
        "Null",
        "EnumMember",
        "Struct",
        "Event",
        "Operator",
        "TypeParameter",
    ];
    match usize::try_from(kind) {
        Ok(k) if (1..=26).contains(&k) => NAMES[k - 1].to_string(),
        _ => format!("Kind{kind}"),
    }
}

/// Go `diagnosticSeverityName`.
pub(crate) fn diagnostic_severity_name(severity: i64) -> &'static str {
    match severity {
        1 => "Error",
        2 => "Warning",
        3 => "Info",
        4 => "Hint",
        _ => "Unknown",
    }
}

/// Go `formatCodeActions`.
pub(crate) fn format_code_actions(file: &str, line: i64, data: &str) -> String {
    let Ok(actions) = serde_json::from_str::<Vec<LspCodeAction>>(data) else {
        return data.to_string();
    };
    if actions.is_empty() {
        return format!("No code actions available for {file}:{line}");
    }
    let mut lines = vec![format!("Available code actions for {file}:{line}:")];
    for (i, a) in actions.iter().enumerate() {
        let kind = if a.kind.is_empty() { "action" } else { &a.kind };
        let preferred = if a.is_preferred { " (preferred)" } else { "" };
        lines.push(format!("{}. [{kind}] {}{preferred}", i + 1, a.title));
    }
    lines.join("\n")
}

fn detail_suffix(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(" [{detail}]")
    }
}

/// Go `formatIncomingCalls`.
pub(crate) fn format_incoming_calls(target: &str, data: &str) -> String {
    let Ok(calls) = serde_json::from_str::<Vec<LspCallHierarchyIncomingCall>>(data) else {
        return data.to_string();
    };
    if calls.is_empty() {
        return format!("No incoming calls to '{target}'");
    }
    let mut lines = vec![format!("Incoming calls to '{target}':")];
    for c in &calls {
        let at: Vec<String> = c
            .from_ranges
            .iter()
            .map(|r| (r.start.line + 1).to_string())
            .collect();
        lines.push(format!(
            "- {} {} ({}:{}){} calls at line(s) {}",
            symbol_kind_name(c.from.kind),
            c.from.name,
            uri_to_display_path(&c.from.uri),
            c.from.range.start.line + 1,
            detail_suffix(&c.from.detail),
            at.join(", ")
        ));
    }
    lines.join("\n")
}

/// Go `formatOutgoingCalls`.
pub(crate) fn format_outgoing_calls(source: &str, data: &str) -> String {
    let Ok(calls) = serde_json::from_str::<Vec<LspCallHierarchyOutgoingCall>>(data) else {
        return data.to_string();
    };
    if calls.is_empty() {
        return format!("No outgoing calls from '{source}'");
    }
    let mut lines = vec![format!("Outgoing calls from '{source}':")];
    for c in &calls {
        lines.push(format!(
            "- {} {} ({}:{}){}",
            symbol_kind_name(c.to.kind),
            c.to.name,
            uri_to_display_path(&c.to.uri),
            c.to.range.start.line + 1,
            detail_suffix(&c.to.detail)
        ));
    }
    lines.join("\n")
}

/// Go `formatTypeHierarchy`.
pub(crate) fn format_type_hierarchy(type_name: &str, direction: &str, data: &str) -> String {
    let Ok(items) = serde_json::from_str::<Vec<LspTypeHierarchyItem>>(data) else {
        return data.to_string();
    };
    if items.is_empty() {
        return format!("No {} for '{type_name}'", direction.to_lowercase());
    }
    let mut lines = vec![format!("{direction} of '{type_name}':")];
    for i in &items {
        lines.push(format!(
            "- {} {} ({}:{}){}",
            symbol_kind_name(i.kind),
            i.name,
            uri_to_display_path(&i.uri),
            i.range.start.line + 1,
            detail_suffix(&i.detail)
        ));
    }
    lines.join("\n")
}

/// Go `formatSignatureHelp`.
pub(crate) fn format_signature_help(help: &LspSignatureHelp) -> String {
    if help.signatures.is_empty() {
        return "No signature help available".into();
    }
    let mut lines: Vec<String> = Vec::new();
    for (i, sig) in help.signatures.iter().enumerate() {
        if i > 0 {
            lines.push(String::new());
        }
        let active = if i as i64 == help.active_signature {
            " [ACTIVE]"
        } else {
            ""
        };
        lines.push(format!("Function: {}{active}", sig.label));
        if let Some(doc) = &sig.documentation {
            let doc = format_hover_contents(doc);
            if !doc.is_empty() {
                lines.push(String::new());
                lines.push(doc);
            }
        }
        if !sig.parameters.is_empty() {
            lines.push(String::new());
            lines.push("Parameters:".into());
            let active_param = if sig.active_parameter > 0 {
                sig.active_parameter
            } else {
                help.active_parameter
            };
            for (j, p) in sig.parameters.iter().enumerate() {
                let mark = if j as i64 == active_param {
                    " [ACTIVE]"
                } else {
                    ""
                };
                let mut line = format!("{}. {}{mark}", j + 1, format_parameter_label(&p.label));
                if let Some(doc) = &p.documentation {
                    let doc = format_hover_contents(doc);
                    if !doc.is_empty() {
                        line.push_str(" - ");
                        line.push_str(&doc);
                    }
                }
                lines.push(line);
            }
            lines.push(String::new());
            lines.push(format!(
                "Currently typing parameter {} of {}",
                active_param + 1,
                sig.parameters.len()
            ));
        }
    }
    lines.join("\n")
}

/// Go `%v` of a decoded JSON value, for the label fallbacks.
fn go_sprint(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Go `formatParameterLabel`: a string, or a `[start, end]` offset pair.
fn format_parameter_label(label: &Value) -> String {
    match label {
        Value::String(s) => s.clone(),
        Value::Array(a) if a.len() == 2 => format!("[{}:{}]", go_sprint(&a[0]), go_sprint(&a[1])),
        other => go_sprint(other),
    }
}

/// Go `formatInlayHints`.
pub(crate) fn format_inlay_hints(
    file: &str,
    start: i64,
    end: i64,
    hints: &[LspInlayHint],
) -> String {
    if hints.is_empty() {
        return format!("No inlay hints for {file}:{start}-{end}");
    }
    let mut lines = vec![format!("Inlay hints for {file}:{start}-{end}:")];
    for h in hints {
        lines.push(format!(
            "- Line {}, Col {}: '{}' ({})",
            h.position.line + 1,
            h.position.character + 1,
            format_inlay_hint_label(&h.label),
            inlay_hint_kind_name(h.kind)
        ));
    }
    lines.join("\n")
}

/// Go `formatInlayHintLabel`: a string, or label parts' values joined.
fn format_inlay_hint_label(label: &Value) -> String {
    match label {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("value").and_then(Value::as_str))
            .collect::<String>(),
        other => go_sprint(other),
    }
}

/// Go `inlayHintKindName`.
pub(crate) fn inlay_hint_kind_name(kind: i64) -> &'static str {
    match kind {
        1 => "type",
        2 => "parameter",
        _ => "hint",
    }
}

#[cfg(test)]
#[path = "capabilities_tests.rs"]
mod capabilities_tests;
#[cfg(all(test, unix))]
#[path = "crashloop_tests.rs"]
mod crashloop_tests;
#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;
#[cfg(test)]
#[path = "multiplexer_tests.rs"]
mod multiplexer_tests;
#[cfg(test)]
#[path = "lsp_tests.rs"]
mod tests;
