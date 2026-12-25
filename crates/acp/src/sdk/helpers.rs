//! Constructor helpers — hand port of acp-go-sdk `helpers.go` and
//! `helpers_gen.go` (v0.13.5).
//!
//! Wire-fidelity notes:
//! - Go variadic params (`oldText ...string`, `entries ...PlanEntry`,
//!   `opts ...ToolCallStartOpt`) map to `Option<T>` / `Vec<T>` / iterator.
//! - Go struct literals leave unset fields at their zero value; the helpers
//!   here do the same (`String::new()`, `vec![]`, `None`). Union discriminators
//!   (`sessionUpdate`, `type`, ...) are force-inserted by the generated
//!   `Serialize` impls, exactly as the Go generated code does, so helpers do
//!   not set them.
//! - `NewUnstableCreateElicitationResponse{Accept,Decline,Cancel}` are NOT
//!   ported: their types are outside the pkg/acp closure (see docs/port/acp.md).

use serde_json::{json, Value};

use super::types_gen::*;

/// Go `type ToolCallStartOpt func(tc *SessionUpdateToolCall)`.
pub type ToolCallStartOpt = Box<dyn FnOnce(&mut SessionUpdateToolCall)>;
/// Go `type ToolCallUpdateOpt func(tu *SessionToolCallUpdate)`.
pub type ToolCallUpdateOpt = Box<dyn FnOnce(&mut SessionToolCallUpdate)>;

// --- helpers.go: content blocks ---

/// Go `TextBlock` (helpers.go).
pub fn text_block(text: impl Into<String>) -> ContentBlock {
    ContentBlock::Text(ContentBlockText {
        meta: None,
        annotations: None,
        text: text.into(),
        r#type: "text".into(),
    })
}

/// Go `ImageBlock` (helpers.go).
pub fn image_block(data: impl Into<String>, mime_type: impl Into<String>) -> ContentBlock {
    ContentBlock::Image(ContentBlockImage {
        meta: None,
        annotations: None,
        data: data.into(),
        mime_type: mime_type.into(),
        r#type: "image".into(),
        uri: None,
    })
}

/// Go `AudioBlock` (helpers.go).
pub fn audio_block(data: impl Into<String>, mime_type: impl Into<String>) -> ContentBlock {
    ContentBlock::Audio(ContentBlockAudio {
        meta: None,
        annotations: None,
        data: data.into(),
        mime_type: mime_type.into(),
        r#type: "audio".into(),
    })
}

/// Go `ResourceLinkBlock` (helpers.go).
pub fn resource_link_block(name: impl Into<String>, uri: impl Into<String>) -> ContentBlock {
    ContentBlock::ResourceLink(ContentBlockResourceLink {
        meta: None,
        annotations: None,
        description: None,
        mime_type: None,
        name: name.into(),
        size: None,
        title: None,
        r#type: "resource_link".into(),
        uri: uri.into(),
    })
}

/// Go `ResourceBlock` (helpers.go).
pub fn resource_block(res: EmbeddedResourceResource) -> ContentBlock {
    ContentBlock::Resource(ContentBlockResource {
        meta: None,
        annotations: None,
        resource: res,
        r#type: "resource".into(),
    })
}

// --- helpers.go: tool-call content ---

/// Go `ToolContent` (helpers.go).
pub fn tool_content(block: ContentBlock) -> ToolCallContent {
    ToolCallContent::Content(ToolCallContentContent {
        meta: None,
        content: block,
        r#type: "content".into(),
    })
}

/// Go `ToolDiffContent` (helpers.go); the Go variadic `oldText ...string`
/// becomes `old_text: Option<String>`.
pub fn tool_diff_content(
    path: impl Into<String>,
    new_text: impl Into<String>,
    old_text: Option<String>,
) -> ToolCallContent {
    ToolCallContent::Diff(ToolCallContentDiff {
        meta: None,
        new_text: new_text.into(),
        old_text,
        path: path.into(),
        r#type: "diff".into(),
    })
}

/// Go `ToolTerminalRef` (helpers.go).
pub fn tool_terminal_ref(terminal_id: impl Into<String>) -> ToolCallContent {
    ToolCallContent::Terminal(ToolCallContentTerminal {
        meta: None,
        terminal_id: terminal_id.into(),
        r#type: "terminal".into(),
    })
}

// --- helpers.go: session updates ---

/// Go `UpdateUserMessage` (helpers.go).
pub fn update_user_message(content: ContentBlock) -> SessionUpdate {
    SessionUpdate::UserMessageChunk(SessionUpdateUserMessageChunk {
        meta: None,
        content,
        message_id: None,
        session_update: String::new(),
    })
}

/// Go `UpdateUserMessageText` (helpers.go).
pub fn update_user_message_text(text: impl Into<String>) -> SessionUpdate {
    update_user_message(text_block(text))
}

/// Go `UpdateAgentMessage` (helpers.go).
pub fn update_agent_message(content: ContentBlock) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(SessionUpdateAgentMessageChunk {
        meta: None,
        content,
        message_id: None,
        session_update: String::new(),
    })
}

/// Go `UpdateAgentMessageText` (helpers.go).
pub fn update_agent_message_text(text: impl Into<String>) -> SessionUpdate {
    update_agent_message(text_block(text))
}

/// Go `UpdateAgentThought` (helpers.go).
pub fn update_agent_thought(content: ContentBlock) -> SessionUpdate {
    SessionUpdate::AgentThoughtChunk(SessionUpdateAgentThoughtChunk {
        meta: None,
        content,
        message_id: None,
        session_update: String::new(),
    })
}

/// Go `UpdateAgentThoughtText` (helpers.go).
pub fn update_agent_thought_text(text: impl Into<String>) -> SessionUpdate {
    update_agent_thought(text_block(text))
}

/// Go `UpdatePlan` (helpers.go); variadic `entries ...PlanEntry` becomes a Vec.
pub fn update_plan(entries: Vec<PlanEntry>) -> SessionUpdate {
    SessionUpdate::Plan(SessionUpdatePlan {
        meta: None,
        entries,
        session_update: String::new(),
    })
}

// --- helpers.go: tool_call start ---

/// Go `StartToolCall` (helpers.go); variadic opts become an iterator.
pub fn start_tool_call(
    id: impl Into<String>,
    title: impl Into<String>,
    opts: impl IntoIterator<Item = ToolCallStartOpt>,
) -> SessionUpdate {
    let mut tc = SessionUpdateToolCall {
        meta: None,
        content: vec![],
        kind: ToolKind(String::new()),
        locations: vec![],
        raw_input: None,
        raw_output: None,
        session_update: String::new(),
        status: ToolCallStatus(String::new()),
        title: title.into(),
        tool_call_id: id.into(),
    };
    for opt in opts {
        opt(&mut tc);
    }
    SessionUpdate::ToolCall(tc)
}

/// Go `WithStartKind` (helpers.go).
pub fn with_start_kind(k: ToolKind) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| tc.kind = k)
}

/// Go `WithStartStatus` (helpers.go).
pub fn with_start_status(s: ToolCallStatus) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| tc.status = s)
}

/// Go `WithStartContent` (helpers.go).
pub fn with_start_content(c: Vec<ToolCallContent>) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| tc.content = c)
}

/// Go `WithStartLocations` (helpers.go): sets file locations and, if a single
/// path is provided, mirrors it as `rawInput.path` when rawInput is empty or
/// an object without a `path` key (non-object rawInput is left untouched).
pub fn with_start_locations(l: Vec<ToolCallLocation>) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| {
        tc.locations = l.clone();
        if l.len() == 1 && !l[0].path.is_empty() {
            match tc.raw_input.take() {
                None => {
                    let mut m = serde_json::Map::new();
                    m.insert("path".into(), Value::String(l[0].path.clone()));
                    tc.raw_input = Some(Value::Object(m));
                }
                Some(Value::Object(mut m)) => {
                    if !m.contains_key("path") {
                        m.insert("path".into(), Value::String(l[0].path.clone()));
                    }
                    tc.raw_input = Some(Value::Object(m));
                }
                Some(other) => tc.raw_input = Some(other),
            }
        }
    })
}

/// Go `WithStartRawInput` (helpers.go).
pub fn with_start_raw_input(v: Value) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| tc.raw_input = Some(v))
}

/// Go `WithStartRawOutput` (helpers.go).
pub fn with_start_raw_output(v: Value) -> ToolCallStartOpt {
    Box::new(move |tc: &mut SessionUpdateToolCall| tc.raw_output = Some(v))
}

// --- helpers.go: tool_call update ---

/// Go `UpdateToolCall` (helpers.go); variadic opts become an iterator.
pub fn update_tool_call(
    id: impl Into<String>,
    opts: impl IntoIterator<Item = ToolCallUpdateOpt>,
) -> SessionUpdate {
    let mut tu = SessionToolCallUpdate {
        meta: None,
        content: vec![],
        kind: None,
        locations: vec![],
        raw_input: None,
        raw_output: None,
        session_update: String::new(),
        status: None,
        title: None,
        tool_call_id: id.into(),
    };
    for opt in opts {
        opt(&mut tu);
    }
    SessionUpdate::ToolCallUpdate(tu)
}

/// Go `WithUpdateTitle` (helpers.go).
pub fn with_update_title(t: impl Into<String> + 'static) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.title = Some(t.into()))
}

/// Go `WithUpdateKind` (helpers.go).
pub fn with_update_kind(k: ToolKind) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.kind = Some(k))
}

/// Go `WithUpdateStatus` (helpers.go).
pub fn with_update_status(s: ToolCallStatus) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.status = Some(s))
}

/// Go `WithUpdateContent` (helpers.go).
pub fn with_update_content(c: Vec<ToolCallContent>) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.content = c)
}

/// Go `WithUpdateLocations` (helpers.go).
pub fn with_update_locations(l: Vec<ToolCallLocation>) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.locations = l)
}

/// Go `WithUpdateRawInput` (helpers.go).
pub fn with_update_raw_input(v: Value) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.raw_input = Some(v))
}

/// Go `WithUpdateRawOutput` (helpers.go).
pub fn with_update_raw_output(v: Value) -> ToolCallUpdateOpt {
    Box::new(move |tu: &mut SessionToolCallUpdate| tu.raw_output = Some(v))
}

/// Go `StartReadToolCall` (helpers.go): kind=read, status=pending,
/// locations=[{path}], rawInput={path}.
pub fn start_read_tool_call(
    id: impl Into<String>,
    title: impl Into<String>,
    path: impl Into<String>,
    opts: impl IntoIterator<Item = ToolCallStartOpt>,
) -> SessionUpdate {
    let path = path.into();
    let mut base = vec![
        with_start_kind(ToolKind::read()),
        with_start_status(ToolCallStatus::pending()),
        with_start_locations(vec![ToolCallLocation {
            meta: None,
            line: None,
            path: path.clone(),
        }]),
        with_start_raw_input(json!({ "path": path })),
    ];
    base.extend(opts);
    start_tool_call(id, title, base)
}

/// Go `StartEditToolCall` (helpers.go): kind=edit, status=pending,
/// locations=[{path}], rawInput={path, content}.
pub fn start_edit_tool_call(
    id: impl Into<String>,
    title: impl Into<String>,
    path: impl Into<String>,
    content: Value,
    opts: impl IntoIterator<Item = ToolCallStartOpt>,
) -> SessionUpdate {
    let path = path.into();
    let mut base = vec![
        with_start_kind(ToolKind::edit()),
        with_start_status(ToolCallStatus::pending()),
        with_start_locations(vec![ToolCallLocation {
            meta: None,
            line: None,
            path: path.clone(),
        }]),
        with_start_raw_input(json!({ "content": content, "path": path })),
    ];
    base.extend(opts);
    start_tool_call(id, title, base)
}

// --- helpers_gen.go: variant constructors ---

/// Go `NewPlanUpdateContentItems` (helpers_gen.go).
pub fn new_plan_update_content_items(
    id: impl Into<String>,
    entries: Vec<PlanEntry>,
) -> PlanUpdateContent {
    PlanUpdateContent::Items(PlanUpdateContentItems {
        meta: None,
        entries,
        id: id.into(),
        r#type: "items".into(),
    })
}

/// Go `NewPlanUpdateContentFile` (helpers_gen.go).
pub fn new_plan_update_content_file(
    id: impl Into<String>,
    uri: impl Into<String>,
) -> PlanUpdateContent {
    PlanUpdateContent::File(PlanUpdateContentFile {
        meta: None,
        id: id.into(),
        r#type: "file".into(),
        uri: uri.into(),
    })
}

/// Go `NewPlanUpdateContentMarkdown` (helpers_gen.go).
pub fn new_plan_update_content_markdown(
    id: impl Into<String>,
    content: impl Into<String>,
) -> PlanUpdateContent {
    PlanUpdateContent::Markdown(PlanUpdateContentMarkdown {
        meta: None,
        content: content.into(),
        id: id.into(),
        r#type: "markdown".into(),
    })
}

/// Go `NewRequestPermissionOutcomeCancelled` (helpers_gen.go).
pub fn new_request_permission_outcome_cancelled() -> RequestPermissionOutcome {
    RequestPermissionOutcome::Cancelled(RequestPermissionOutcomeCancelled {
        outcome: "cancelled".into(),
    })
}

/// Go `NewRequestPermissionOutcomeSelected` (helpers_gen.go).
pub fn new_request_permission_outcome_selected(
    option_id: impl Into<String>,
) -> RequestPermissionOutcome {
    RequestPermissionOutcome::Selected(RequestPermissionOutcomeSelected {
        meta: None,
        option_id: option_id.into(),
        outcome: "selected".into(),
    })
}

/// Go `NewSessionConfigOptionSelect` (helpers_gen.go). `id`/`name` are left
/// at their Go zero values (empty strings), mirroring the generated helper.
pub fn new_session_config_option_select(
    current_value: impl Into<String>,
    options: SessionConfigSelectOptions,
) -> SessionConfigOption {
    SessionConfigOption::Select(SessionConfigOptionSelect {
        meta: None,
        category: None,
        current_value: current_value.into(),
        description: None,
        id: String::new(),
        name: String::new(),
        options,
        r#type: "select".into(),
    })
}

/// Go `NewSessionConfigOptionBoolean` (helpers_gen.go). `id`/`name` are left
/// at their Go zero values, mirroring the generated helper.
pub fn new_session_config_option_boolean(current_value: bool) -> SessionConfigOption {
    SessionConfigOption::Boolean(SessionConfigOptionBoolean {
        meta: None,
        category: None,
        current_value,
        description: None,
        id: String::new(),
        name: String::new(),
        r#type: "boolean".into(),
    })
}

/// Go `NewUnstableCreateElicitationRequestForm` (helpers_gen.go). `message`
/// is left at its Go zero value, mirroring the generated helper.
pub fn new_unstable_create_elicitation_request_form(
    requested_schema: UnstableElicitationSchema,
) -> UnstableCreateElicitationRequest {
    UnstableCreateElicitationRequest::Form(UnstableCreateElicitationForm {
        meta: None,
        message: String::new(),
        mode: "form".into(),
        requested_schema,
    })
}

/// Go `NewUnstableCreateElicitationRequestUrl` (helpers_gen.go). `message` is
/// left at its Go zero value, mirroring the generated helper.
pub fn new_unstable_create_elicitation_request_url(
    elicitation_id: impl Into<String>,
    url: impl Into<String>,
) -> UnstableCreateElicitationRequest {
    UnstableCreateElicitationRequest::Url(UnstableCreateElicitationUrl {
        meta: None,
        elicitation_id: elicitation_id.into(),
        message: String::new(),
        mode: "url".into(),
        url: url.into(),
    })
}

/// Go `NewUnstableNesSuggestionEdit` (helpers_gen.go).
pub fn new_unstable_nes_suggestion_edit(
    id: impl Into<String>,
    uri: impl Into<String>,
    edits: Vec<UnstableNesTextEdit>,
) -> UnstableNesSuggestion {
    UnstableNesSuggestion::Edit(UnstableNesSuggestionEdit {
        cursor_position: None,
        edits,
        id: id.into(),
        kind: "edit".into(),
        uri: uri.into(),
    })
}

/// Go `NewUnstableNesSuggestionJump` (helpers_gen.go).
pub fn new_unstable_nes_suggestion_jump(
    id: impl Into<String>,
    uri: impl Into<String>,
    position: UnstablePosition,
) -> UnstableNesSuggestion {
    UnstableNesSuggestion::Jump(UnstableNesSuggestionJump {
        id: id.into(),
        kind: "jump".into(),
        position,
        uri: uri.into(),
    })
}

/// Go `NewUnstableNesSuggestionRename` (helpers_gen.go).
pub fn new_unstable_nes_suggestion_rename(
    id: impl Into<String>,
    uri: impl Into<String>,
    position: UnstablePosition,
    new_name: impl Into<String>,
) -> UnstableNesSuggestion {
    UnstableNesSuggestion::Rename(UnstableNesSuggestionRename {
        id: id.into(),
        kind: "rename".into(),
        new_name: new_name.into(),
        position,
        uri: uri.into(),
    })
}

/// Go `NewUnstableNesSuggestionSearchAndReplace` (helpers_gen.go).
pub fn new_unstable_nes_suggestion_search_and_replace(
    id: impl Into<String>,
    uri: impl Into<String>,
    search: impl Into<String>,
    replace: impl Into<String>,
) -> UnstableNesSuggestion {
    UnstableNesSuggestion::SearchAndReplace(UnstableNesSuggestionSearchAndReplace {
        id: id.into(),
        is_regex: None,
        kind: "searchAndReplace".into(),
        replace: replace.into(),
        search: search.into(),
        uri: uri.into(),
    })
}

/// Go `NewUnstableSessionConfigOptionSelect` (helpers_gen.go). `id`/`name`
/// are left at their Go zero values, mirroring the generated helper.
pub fn new_unstable_session_config_option_select(
    current_value: impl Into<String>,
    options: SessionConfigSelectOptions,
) -> UnstableSessionConfigOption {
    UnstableSessionConfigOption::Select(UnstableSessionConfigOptionSelect {
        meta: None,
        category: None,
        current_value: current_value.into(),
        description: None,
        id: String::new(),
        name: String::new(),
        options,
        r#type: "select".into(),
    })
}

/// Go `NewUnstableSessionConfigOptionBoolean` (helpers_gen.go). `id`/`name`
/// are left at their Go zero values, mirroring the generated helper.
pub fn new_unstable_session_config_option_boolean(
    current_value: bool,
) -> UnstableSessionConfigOption {
    UnstableSessionConfigOption::Boolean(UnstableSessionConfigOptionBoolean {
        meta: None,
        category: None,
        current_value,
        description: None,
        id: String::new(),
        name: String::new(),
        r#type: "boolean".into(),
    })
}
