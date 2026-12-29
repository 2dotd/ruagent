//! Port of docker-agent `pkg/tools/tools.go` + `pkg/tools/runtime.go` (core types + contracts).
//! Optional Go interfaces discovered by type assertion (Startable, Named, …) live in
//! `ruagent-tools` and are reached through [`ToolSet::provide`].

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::context::Context;
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FunctionCall {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ToolCall {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    #[serde(default)]
    pub function: FunctionCall,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_id: String,
}

fn function_type() -> String {
    "function".into()
}

impl ToolCall {
    pub fn function(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: function_type(),
            function: FunctionCall {
                name: name.into(),
                arguments: arguments.into(),
            },
            provider_id: String::new(),
        }
    }

    /// Strict parse; empty arguments are treated as `{}` like `UnmarshalToolArguments`.
    /// JSON repair (Go aijson) lives in `ruagent-tools`.
    pub fn parse_arguments<T: serde::de::DeserializeOwned>(&self) -> serde_json::Result<T> {
        let args = if self.function.arguments.trim().is_empty() {
            "{}"
        } else {
            &self.function.arguments
        };
        serde_json::from_str(args)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct MediaContent {
    pub data: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DocumentContent {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uri: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub data: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ToolCallResult {
    pub output: String,
    #[serde(
        default,
        rename = "isError",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MediaContent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audios: Vec<MediaContent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<DocumentContent>,
    #[serde(
        default,
        rename = "structuredContent",
        skip_serializing_if = "Option::is_none"
    )]
    pub structured_content: Option<serde_json::Value>,
}

impl ToolCallResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ..Default::default()
        }
    }
    pub fn error(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: true,
            ..Default::default()
        }
    }
    /// Go `WithoutPayload`: keeps only the error flag and meta.
    pub fn without_payload(&self) -> Self {
        Self {
            is_error: self.is_error,
            meta: self.meta.clone(),
            ..Default::default()
        }
    }
}

/// Go `tools.Capability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capability {
    Output,
    Recall,
    TodoLists,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Output => "output",
            Capability::Recall => "recall",
            Capability::TodoLists => "todo_lists",
        }
    }
}

/// Go `tools.ConfirmedRun`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConfirmedRun {
    pub tool_name: String,
    pub args: HashMap<String, serde_json::Value>,
    pub metadata: HashMap<String, String>,
}

/// Go `tools.SkillContent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillContent {
    pub name: String,
    /// local, remote, or inline
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub content: String,
}

pub type ConfirmedExec =
    Box<dyn FnOnce(Context, ConfirmedRun) -> BoxFuture<'static, Result<String>> + Send>;

/// Go `pkg/tools/builtin/todo/types`: the todo wire contracts shared by the
/// todo toolset and the hosts that keep its lists with the conversation.
pub mod todo {
    use std::any::Any;

    use async_trait::async_trait;
    use serde::{Deserialize, Serialize};

    use crate::context::Context;
    use crate::Result;

    /// Go `types.Todo`.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Todo {
        /// Go jsonschema tag: `ID of the todo item`.
        pub id: String,
        /// Go jsonschema tag: `Description of the todo item`.
        pub description: String,
        /// Go jsonschema tag: `Status of the todo item (pending, in-progress, completed)`.
        pub status: String,
    }

    /// Go `types.List`: a todo list as a host stores it. `last_id` is the
    /// highest ID number handed out, so an ID is never reused.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct List {
        pub todos: Vec<Todo>,
        pub last_id: i64,
    }

    /// The `update` argument of [`ConversationLists::update_todo_list`].
    pub type ListUpdate<'a> = Box<dyn FnOnce(List) -> Result<List> + Send + 'a>;

    /// Go `types.ConversationLists`: the host-owned store of a
    /// conversation's todo lists. `owner` identifies the calling toolset
    /// instance, not a caller-supplied name.
    #[async_trait]
    pub trait ConversationLists: Send + Sync {
        /// Atomically replaces owner's list with what `update` returns.
        async fn update_todo_list(
            &self,
            ctx: &Context,
            owner: &(dyn Any + Send + Sync),
            update: ListUpdate<'_>,
        ) -> Result<List>;
        /// Owner's list; one never written is empty.
        async fn read_todo_list(
            &self,
            ctx: &Context,
            owner: &(dyn Any + Send + Sync),
        ) -> Result<List>;
    }
}

/// Go `tools.ScratchpadAppender`: an optional host-owned, conversation-scoped
/// think store. `owner` identifies the calling toolset instance, not a
/// caller-supplied namespace. Returns every thought kept so far, in order.
#[async_trait]
pub trait ScratchpadAppender: Send + Sync {
    async fn append_thought(
        &self,
        ctx: &Context,
        owner: &(dyn Any + Send + Sync),
        thought: &str,
    ) -> Result<Vec<String>>;
}

/// Error text of the default [`ToolRuntime::run_tool`].
pub const NESTED_TOOL_RUNS_UNSUPPORTED: &str = "nested tool runs are not supported by this runtime";

/// Go `tools.Runtime`. Implementations must stay valid after the handler returns.
#[async_trait]
pub trait ToolRuntime: Send + Sync {
    async fn check_skill_content(&self, _ctx: &Context, _content: SkillContent) -> Result<()> {
        Ok(())
    }
    async fn emit_output(&self, _ctx: &Context, _output: &str) {}
    async fn recall(&self, _ctx: &Context, _message: &str) -> Result<()> {
        Err(Error::RecallNotSupported)
    }
    /// Denied/unsupported must return the matching error without calling `exec`.
    async fn confirm_and_run(
        &self,
        _ctx: &Context,
        _run: ConfirmedRun,
        _exec: ConfirmedExec,
    ) -> Result<String> {
        Err(Error::ConfirmationUnsupported)
    }
    /// Go `tools.Runtime.RunTool`: reports a nested invocation without
    /// recording a model-facing response. Runtimes without the dispatcher
    /// lane keep the default error.
    async fn run_tool(&self, _ctx: &Context, _tc: ToolCall, _tool: Tool) -> Result<ToolCallResult> {
        Err(Error::Other(anyhow::anyhow!(NESTED_TOOL_RUNS_UNSUPPORTED)))
    }
    /// Go `rt.(tools.ToolRunner)`: whether [`Self::run_tool`] is wired.
    fn supports_tool_runner(&self) -> bool {
        false
    }
    fn supports(&self, _capability: Capability) -> bool {
        false
    }
    /// Go hands `tools.Runtime` to work that outlives the handler call (a
    /// background job recalls the agent loop after `run_background_job`
    /// returned). A borrowed handle cannot live that long, so such work asks
    /// for a shared handle; `None` keeps the runtime request-scoped.
    fn shared(&self) -> Option<Arc<dyn ToolRuntime>> {
        None
    }
    /// Go type-asserts the runtime to `types.ConversationLists` once
    /// `supports(Capability::TodoLists)` holds.
    fn todo_lists(&self) -> Option<&dyn todo::ConversationLists> {
        None
    }
    /// Go type-asserts the runtime to `tools.ScratchpadAppender`.
    fn scratchpad(&self) -> Option<&dyn ScratchpadAppender> {
        None
    }
    /// Whether the runtime is conversation-scoped, so the think tool must
    /// fail rather than drop thoughts when [`Self::scratchpad`] is `None`.
    /// Go treats every runtime but `NopRuntime` as scoped; the default is
    /// `false` so hosts that have not wired a scratchpad keep ephemeral
    /// thoughts.
    fn scratchpad_scoped(&self) -> bool {
        false
    }
}

/// Go `NopRuntime`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopRuntime;
#[async_trait]
impl ToolRuntime for NoopRuntime {}

#[async_trait]
pub trait ToolHandler: Send + Sync {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult>;
}

/// Tool definition. Fields marked `serde(skip)` mirror Go `json:"-"`.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub parameters: serde_json::Value,
    #[serde(default)]
    pub annotations: ToolAnnotations,
    #[serde(default, rename = "outputSchema")]
    pub output_schema: serde_json::Value,
    #[serde(skip)]
    pub handler: Option<Arc<dyn ToolHandler>>,
    #[serde(skip)]
    pub runtime_handler: String,
    #[serde(skip)]
    pub delegation: bool,
    #[serde(skip)]
    pub client_executed: bool,
    #[serde(skip)]
    pub allow_repeated_calls: bool,
    #[serde(skip)]
    pub add_description_parameter: bool,
    #[serde(skip)]
    pub deferred: bool,
    #[serde(skip)]
    pub deferred_at_tool_call_id: String,
    #[serde(skip)]
    pub in_catalog: bool,
    #[serde(skip)]
    pub search_only: bool,
    #[serde(skip)]
    pub model_override: String,
    #[serde(skip)]
    pub metadata: BTreeMap<String, String>,
}

impl Tool {
    /// Go `(*tools.Tool).DisplayName`: `cmp.Or(Annotations.Title, Name)` —
    /// the annotation title when set, else the name.
    pub fn display_name(&self) -> String {
        if self.annotations.title.is_empty() {
            self.name.clone()
        } else {
            self.annotations.title.clone()
        }
    }
}

impl std::fmt::Debug for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tool")
            .field("name", &self.name)
            .field("category", &self.category)
            .field("description", &self.description)
            .field("parameters", &self.parameters)
            .field("has_handler", &self.handler.is_some())
            .field("delegation", &self.delegation)
            .field("deferred", &self.deferred)
            .finish_non_exhaustive()
    }
}

/// Compares the model-facing definition only (the JSON-visible fields).
impl PartialEq for Tool {
    fn eq(&self, o: &Self) -> bool {
        self.name == o.name
            && self.category == o.category
            && self.description == o.description
            && self.parameters == o.parameters
            && self.annotations == o.annotations
            && self.output_schema == o.output_schema
    }
}

/// Port of Go `tools.ToolSet`. Lifecycle (`Startable`, `Runnable`, …) and other optional
/// interfaces are capability traits in `ruagent-tools`, discovered via [`ToolSet::provide`].
#[async_trait]
pub trait ToolSet: Send + Sync + 'static {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>>;

    /// Go type assertion. Return `Box<Arc<dyn Cap>>` when `cap == TypeId::of::<Arc<dyn Cap>>()`.
    fn provide(self: Arc<Self>, _cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        None
    }

    /// Go `Unwrapper`.
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        None
    }

    /// Go `Composite`.
    fn children(&self) -> Vec<Arc<dyn ToolSet>> {
        Vec::new()
    }
}

/// Typed helper over [`ToolSet::provide`]: `as_cap::<dyn Startable>(ts)`.
pub fn as_cap<C: ?Sized + 'static>(ts: &Arc<dyn ToolSet>) -> Option<Arc<C>>
where
    Arc<C>: Send + Sync,
{
    ts.clone()
        .provide(TypeId::of::<Arc<C>>())?
        .downcast::<Arc<C>>()
        .ok()
        .map(|b| *b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_arguments_parse_as_empty_object() {
        let c = ToolCall::function("1", "t", "");
        let v: serde_json::Value = c.parse_arguments().unwrap();
        assert_eq!(v, serde_json::json!({}));
    }

    #[test]
    fn whitespace_arguments_parse_as_empty_object() {
        let c = ToolCall::function("1", "t", "  \n");
        assert!(c.parse_arguments::<serde_json::Value>().is_ok());
    }

    #[test]
    fn invalid_arguments_error() {
        let c = ToolCall::function("1", "t", "{not json");
        assert!(c.parse_arguments::<serde_json::Value>().is_err());
    }

    #[test]
    fn tool_call_type_defaults_to_function() {
        let c: ToolCall = serde_json::from_str(r#"{"id":"x","function":{"name":"n"}}"#).unwrap();
        assert_eq!(c.kind, "function");
    }

    #[test]
    fn tool_call_provider_id_omitted_when_empty() {
        let v = serde_json::to_value(ToolCall::function("1", "n", "{}")).unwrap();
        assert!(v.get("provider_id").is_none());
        let mut c = ToolCall::function("1", "n", "{}");
        c.provider_id = "p".into();
        assert_eq!(serde_json::to_value(c).unwrap()["provider_id"], "p");
    }

    #[test]
    fn result_json_uses_go_names() {
        let v = serde_json::to_value(ToolCallResult::error("boom")).unwrap();
        assert_eq!(v, serde_json::json!({"output":"boom","isError":true}));
        let v = serde_json::to_value(ToolCallResult::success("ok")).unwrap();
        assert_eq!(v, serde_json::json!({"output":"ok"}));
    }

    #[test]
    fn without_payload_keeps_error_and_meta_only() {
        let r = ToolCallResult {
            output: "big".into(),
            is_error: true,
            meta: Some(serde_json::json!({"k":1})),
            images: vec![MediaContent {
                data: "x".into(),
                mime_type: "image/png".into(),
            }],
            ..Default::default()
        };
        let s = r.without_payload();
        assert_eq!(s.output, "");
        assert!(s.is_error);
        assert_eq!(s.meta, r.meta);
        assert!(s.images.is_empty());
    }

    #[test]
    fn capability_strings_match_go() {
        assert_eq!(Capability::Output.as_str(), "output");
        assert_eq!(Capability::Recall.as_str(), "recall");
        assert_eq!(Capability::TodoLists.as_str(), "todo_lists");
    }

    #[tokio::test]
    async fn noop_runtime_matches_go_nop_runtime() {
        let rt = NoopRuntime;
        let ctx = Context::background();
        assert!(rt
            .check_skill_content(&ctx, SkillContent::default())
            .await
            .is_ok());
        assert!(matches!(
            rt.recall(&ctx, "m").await,
            Err(Error::RecallNotSupported)
        ));
        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c2 = called.clone();
        let exec: ConfirmedExec = Box::new(move |_, _| {
            c2.store(true, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(String::new()) })
        });
        let res = rt
            .confirm_and_run(&ctx, ConfirmedRun::default(), exec)
            .await;
        assert!(matches!(res, Err(Error::ConfirmationUnsupported)));
        assert!(
            !called.load(std::sync::atomic::Ordering::SeqCst),
            "exec must not run when unsupported"
        );
        assert!(!rt.supports(Capability::Output));
    }

    struct H;
    #[async_trait]
    impl ToolHandler for H {
        async fn call(
            &self,
            _: &Context,
            _: &ToolCall,
            _: &dyn ToolRuntime,
        ) -> Result<ToolCallResult> {
            Ok(ToolCallResult::success(""))
        }
    }

    #[test]
    fn display_name_prefers_annotation_title() {
        let t = Tool {
            name: "read_file".into(),
            annotations: ToolAnnotations {
                title: "Read File".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(t.display_name(), "Read File");
    }

    #[test]
    fn display_name_falls_back_to_name_when_title_empty() {
        let t = Tool {
            name: "read_file".into(),
            ..Default::default()
        };
        assert_eq!(t.display_name(), "read_file");
    }

    #[test]
    fn tool_skip_fields_not_serialized_and_ignored_in_eq() {
        let a = Tool {
            name: "x".into(),
            handler: Some(Arc::new(H)),
            delegation: true,
            deferred: true,
            ..Default::default()
        };
        let b = Tool {
            name: "x".into(),
            ..Default::default()
        };
        assert_eq!(a, b);
        let s = serde_json::to_string(&a).unwrap();
        for f in ["handler", "delegation", "deferred", "metadata"] {
            assert!(!s.contains(f), "{f} leaked into JSON: {s}");
        }
    }

    // Capability discovery through provide/as_cap, mirroring Go type assertion.
    trait Named: Send + Sync {
        fn name(&self) -> String;
    }
    struct Plain;
    #[async_trait]
    impl ToolSet for Plain {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
    }
    struct WithName;
    impl Named for WithName {
        fn name(&self) -> String {
            "n".into()
        }
    }
    #[async_trait]
    impl ToolSet for WithName {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            (cap == TypeId::of::<Arc<dyn Named>>())
                .then(|| Box::new(self as Arc<dyn Named>) as Box<dyn Any + Send + Sync>)
        }
    }

    #[test]
    fn as_cap_finds_capability_or_none() {
        let named: Arc<dyn ToolSet> = Arc::new(WithName);
        assert_eq!(as_cap::<dyn Named>(&named).unwrap().name(), "n");
        let plain: Arc<dyn ToolSet> = Arc::new(Plain);
        assert!(as_cap::<dyn Named>(&plain).is_none());
    }

    #[tokio::test]
    async fn default_unwrap_and_children_are_empty() {
        let ts: Arc<dyn ToolSet> = Arc::new(Plain);
        assert!(ts.unwrap_toolset().is_none());
        assert!(ts.children().is_empty());
        assert!(ts.tools(&Context::background()).await.unwrap().is_empty());
    }
}
