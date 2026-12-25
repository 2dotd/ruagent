//! A2A protocol wire types: 1:1 port of the subset of a2a-go v2 `a2a`
//! (core.go, agent.go, push.go, svcparams-free) used by docker-agent
//! `pkg/a2a`, with JSON shapes byte-compatible with the Go SDK's
//! marshalling (see `a2a/core.go` custom MarshalJSON impls).
//!
//! Deviations from Go (all documented in docs/port/a2a.md):
//! - `TaskID`/`ArtifactID` are plain `String` aliases (Go newtypes over
//!   string; identical on the wire).
//! - `Message::parts` / `Artifact::parts` deserialize to `[]` when absent
//!   (Go marshals nil slices as `null`; handlers treat both as empty).
//! - Agent-card `securityRequirements`/`securitySchemes` pass through as
//!   raw JSON values: docker-agent never sets or reads them, and the SDK's
//!   full scheme union is out of scope for this port.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::PROTOCOL_VERSION;

/// Go `a2a.TaskID` (string newtype).
pub type TaskId = String;
/// Go `a2a.ArtifactID` (string newtype).
pub type ArtifactId = String;

/// `a2a.NewMessageID` / `NewTaskID` / `NewContextID` / `NewArtifactID`:
/// UUIDv7 strings.
pub fn new_uuid_string() -> String {
    uuid::Uuid::now_v7().to_string()
}
pub fn new_message_id() -> String {
    new_uuid_string()
}
pub fn new_task_id() -> TaskId {
    new_uuid_string()
}
pub fn new_context_id() -> String {
    new_uuid_string()
}
pub fn new_artifact_id() -> ArtifactId {
    new_uuid_string()
}

/// Go `a2a.TaskInfo`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskInfo {
    pub task_id: TaskId,
    pub context_id: String,
}

/// Go `a2a.TaskInfoProvider`.
pub trait TaskInfoProvider {
    fn task_info(&self) -> TaskInfo;
}

/// Go `a2a.MetadataCarrier` (read/write access to extension metadata).
pub trait MetadataCarrier {
    fn meta(&self) -> Option<&Map<String, Value>>;
    fn meta_mut(&mut self) -> &mut Map<String, Value>;
}

fn ensure_meta(map: &mut Option<Map<String, Value>>) -> &mut Map<String, Value> {
    map.get_or_insert_with(Map::new)
}

impl MetadataCarrier for Map<String, Value> {
    fn meta(&self) -> Option<&Map<String, Value>> {
        Some(self)
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        self
    }
}

fn opt_map_is_empty(m: &Option<Map<String, Value>>) -> bool {
    m.as_ref().is_none_or(Map::is_empty)
}

/// Go `a2a.MessageRole`. Wire values: `ROLE_USER`, `ROLE_AGENT`; the empty
/// role round-trips through `ROLE_UNSPECIFIED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum MessageRole {
    #[default]
    Unspecified,
    Agent,
    User,
}

impl MessageRole {
    /// Go `a2a.MessageRoleUser`.
    pub const USER: MessageRole = MessageRole::User;
    /// Go `a2a.MessageRoleAgent`.
    pub const AGENT: MessageRole = MessageRole::Agent;

    /// Go `MessageRole.String()`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unspecified => "ROLE_UNSPECIFIED",
            Self::Agent => "ROLE_AGENT",
            Self::User => "ROLE_USER",
        }
    }
}

impl std::fmt::Display for MessageRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for MessageRole {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MessageRole {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "ROLE_UNSPECIFIED" | "" => Self::Unspecified,
            "ROLE_AGENT" => Self::Agent,
            "ROLE_USER" => Self::User,
            _ => Self::Unspecified,
        })
    }
}

/// Go `a2a.TaskState`. Wire values are the `TASK_STATE_*` strings; the empty
/// state round-trips through `TASK_STATE_UNSPECIFIED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum TaskState {
    #[default]
    Unspecified,
    AuthRequired,
    Canceled,
    Completed,
    Failed,
    InputRequired,
    Rejected,
    Submitted,
    Working,
}

impl TaskState {
    pub const AUTH_REQUIRED: TaskState = TaskState::AuthRequired;
    pub const CANCELED: TaskState = TaskState::Canceled;
    pub const COMPLETED: TaskState = TaskState::Completed;
    pub const FAILED: TaskState = TaskState::Failed;
    pub const INPUT_REQUIRED: TaskState = TaskState::InputRequired;
    pub const REJECTED: TaskState = TaskState::Rejected;
    pub const SUBMITTED: TaskState = TaskState::Submitted;
    pub const WORKING: TaskState = TaskState::Working;

    /// Go `TaskState.String()`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unspecified => "TASK_STATE_UNSPECIFIED",
            Self::AuthRequired => "TASK_STATE_AUTH_REQUIRED",
            Self::Canceled => "TASK_STATE_CANCELED",
            Self::Completed => "TASK_STATE_COMPLETED",
            Self::Failed => "TASK_STATE_FAILED",
            Self::InputRequired => "TASK_STATE_INPUT_REQUIRED",
            Self::Rejected => "TASK_STATE_REJECTED",
            Self::Submitted => "TASK_STATE_SUBMITTED",
            Self::Working => "TASK_STATE_WORKING",
        }
    }

    /// Go `TaskState.Terminal()`.
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Canceled | Self::Failed | Self::Rejected
        )
    }
}

impl std::fmt::Display for TaskState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for TaskState {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TaskState {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "TASK_STATE_UNSPECIFIED" | "" => Self::Unspecified,
            "TASK_STATE_AUTH_REQUIRED" => Self::AuthRequired,
            "TASK_STATE_CANCELED" => Self::Canceled,
            "TASK_STATE_COMPLETED" => Self::Completed,
            "TASK_STATE_FAILED" => Self::Failed,
            "TASK_STATE_INPUT_REQUIRED" => Self::InputRequired,
            "TASK_STATE_REJECTED" => Self::Rejected,
            "TASK_STATE_SUBMITTED" => Self::Submitted,
            "TASK_STATE_WORKING" => Self::Working,
            _ => Self::Unspecified,
        })
    }
}

/// One part of a message or artifact body. Go flattens the `PartContent`
/// union into the part object with exactly one of `text`/`raw`/`data`/`url`.
#[derive(Debug, Clone, PartialEq)]
pub enum PartContent {
    /// Go `a2a.Text`.
    Text(String),
    /// Go `a2a.Raw` (`[]byte`; wire form is standard base64 with padding).
    Raw(Vec<u8>),
    /// Go `a2a.Data`.
    Data(Value),
    /// Go `a2a.URL` (empty URLs are skipped on marshal, ignored on unmarshal).
    Url(String),
}

/// Go `a2a.Part`.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub content: PartContent,
    pub filename: String,
    pub media_type: String,
    pub metadata: Option<Map<String, Value>>,
}

impl Default for Part {
    fn default() -> Self {
        Self {
            content: PartContent::Text(String::new()),
            filename: String::new(),
            media_type: String::new(),
            metadata: None,
        }
    }
}

impl Part {
    /// Go `a2a.NewTextPart`.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: PartContent::Text(text.into()),
            ..Default::default()
        }
    }
    /// Go `a2a.NewRawPart`.
    pub fn raw(raw: Vec<u8>) -> Self {
        Self {
            content: PartContent::Raw(raw),
            ..Default::default()
        }
    }
    /// Go `a2a.NewDataPart`.
    pub fn data(data: Value) -> Self {
        Self {
            content: PartContent::Data(data),
            ..Default::default()
        }
    }
    /// Go `a2a.NewFileURLPart`.
    pub fn file_url(url: impl Into<String>, media_type: impl Into<String>) -> Self {
        Self {
            content: PartContent::Url(url.into()),
            media_type: media_type.into(),
            ..Default::default()
        }
    }
    /// Go `Part.Text()`: text content or "".
    pub fn text_content(&self) -> &str {
        match &self.content {
            PartContent::Text(t) => t,
            _ => "",
        }
    }
    /// Go `Part.Data()`: structured data or `Value::Null`.
    pub fn data_content(&self) -> Value {
        match &self.content {
            PartContent::Data(v) => v.clone(),
            _ => Value::Null,
        }
    }
    /// `true` when this part carries text content (Go `Text` variant).
    pub fn is_text(&self) -> bool {
        matches!(self.content, PartContent::Text(_))
    }
}

impl MetadataCarrier for Part {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

impl Serialize for Part {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        let mut m = Map::new();
        match &self.content {
            PartContent::Text(t) => {
                m.insert("text".into(), Value::String(t.clone()));
            }
            PartContent::Raw(b) => {
                m.insert(
                    "raw".into(),
                    Value::String(base64::engine::general_purpose::STANDARD.encode(b)),
                );
            }
            PartContent::Data(v) => {
                m.insert("data".into(), v.clone());
            }
            // Go skips an empty URL entirely.
            PartContent::Url(u) if !u.is_empty() => {
                m.insert("url".into(), Value::String(u.clone()));
            }
            PartContent::Url(_) => {}
        }
        if !self.filename.is_empty() {
            m.insert("filename".into(), Value::String(self.filename.clone()));
        }
        if !self.media_type.is_empty() {
            m.insert("mediaType".into(), Value::String(self.media_type.clone()));
        }
        if let Some(md) = &self.metadata {
            if !md.is_empty() {
                m.insert("metadata".into(), Value::Object(md.clone()));
            }
        }
        m.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Part {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(PartVisitor)
    }
}

struct PartVisitor;

impl<'de> serde::de::Visitor<'de> for PartVisitor {
    type Value = Part;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a message or artifact part object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        use base64::Engine as _;
        use serde::de::Error as _;

        let mut text: Option<String> = None;
        let mut raw: Option<Vec<u8>> = None;
        let mut data: Option<Value> = None;
        let mut url: Option<String> = None;
        let mut filename = String::new();
        let mut media_type = String::new();
        let mut metadata: Option<Map<String, Value>> = None;
        let mut keys: Vec<String> = Vec::new();
        let mut n = 0usize;

        while let Some(k) = map.next_key::<String>()? {
            keys.push(k.clone());
            match k.as_str() {
                "text" => {
                    text = Some(map.next_value()?);
                    n += 1;
                }
                "raw" => {
                    let s: String = map.next_value()?;
                    raw = Some(
                        base64::engine::general_purpose::STANDARD
                            .decode(&s)
                            .map_err(|e| A::Error::custom(format!("invalid raw part: {e}")))?,
                    );
                    n += 1;
                }
                "data" => {
                    data = Some(map.next_value()?);
                    n += 1;
                }
                "url" => {
                    let u: String = map.next_value()?;
                    // Go ignores an empty URL when hydrating content.
                    if !u.is_empty() {
                        url = Some(u);
                        n += 1;
                    }
                }
                "filename" => filename = map.next_value()?,
                "mediaType" => media_type = map.next_value()?,
                "metadata" => metadata = map.next_value()?,
                _ => {
                    let _: Value = map.next_value()?;
                }
            }
        }

        let content = if n == 0 {
            return Err(A::Error::custom(format!(
                "unknown part content type: {keys:?}"
            )));
        } else if n > 1 {
            return Err(A::Error::custom(format!(
                "expected exactly one of text, raw, data, or url, got {n}"
            )));
        } else if let Some(t) = text {
            PartContent::Text(t)
        } else if let Some(r) = raw {
            PartContent::Raw(r)
        } else if let Some(dv) = data {
            PartContent::Data(dv)
        } else {
            PartContent::Url(url.unwrap_or_default())
        };

        Ok(Part {
            content,
            filename,
            media_type,
            metadata,
        })
    }
}

/// Go `a2a.Message`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(rename = "messageId")]
    pub id: String,
    #[serde(
        default,
        rename = "contextId",
        skip_serializing_if = "String::is_empty"
    )]
    pub context_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
    #[serde(default)]
    pub parts: Vec<Part>,
    #[serde(
        default,
        rename = "referenceTaskIds",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub reference_task_ids: Vec<TaskId>,
    pub role: MessageRole,
    #[serde(
        default,
        rename = "taskId",
        skip_serializing_if = "String::is_empty"
    )]
    pub task_id: TaskId,
}

impl Message {
    /// Go `a2a.NewMessage`.
    pub fn new(role: MessageRole, parts: Vec<Part>) -> Self {
        Self {
            id: new_message_id(),
            context_id: String::new(),
            extensions: Vec::new(),
            metadata: None,
            parts,
            reference_task_ids: Vec::new(),
            role,
            task_id: String::new(),
        }
    }

    /// Go `a2a.NewMessageForTask`.
    pub fn for_task(role: MessageRole, info: &TaskInfo, parts: Vec<Part>) -> Self {
        Self {
            id: new_message_id(),
            context_id: info.context_id.clone(),
            extensions: Vec::new(),
            metadata: None,
            parts,
            reference_task_ids: Vec::new(),
            role,
            task_id: info.task_id.clone(),
        }
    }

    pub fn task_info(&self) -> TaskInfo {
        TaskInfo {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
        }
    }
}

impl TaskInfoProvider for Message {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

impl MetadataCarrier for Message {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

/// Go `a2a.TaskStatus`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Box<Message>>,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
}

/// Go `a2a.Task`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<Artifact>,
    #[serde(rename = "contextId")]
    pub context_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Message>,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
    pub status: TaskStatus,
}

impl Task {
    /// Go `a2a.NewSubmittedTask`: fills in task/context IDs when missing.
    pub fn new_submitted(info: &TaskInfo, initial_message: Message) -> Self {
        let task_id = if info.task_id.is_empty() {
            new_task_id()
        } else {
            info.task_id.clone()
        };
        let context_id = if info.context_id.is_empty() {
            new_context_id()
        } else {
            info.context_id.clone()
        };
        Self {
            id: task_id,
            context_id,
            status: TaskStatus {
                state: TaskState::Submitted,
                ..Default::default()
            },
            history: vec![initial_message],
            ..Default::default()
        }
    }

    pub fn task_info(&self) -> TaskInfo {
        TaskInfo {
            task_id: self.id.clone(),
            context_id: self.context_id.clone(),
        }
    }
}

impl TaskInfoProvider for Task {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

impl MetadataCarrier for Task {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

/// Go `a2a.Artifact`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    #[serde(rename = "artifactId")]
    pub artifact_id: ArtifactId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub parts: Vec<Part>,
}

impl MetadataCarrier for Artifact {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

/// Go `a2a.TaskArtifactUpdateEvent`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskArtifactUpdateEvent {
    #[serde(default, skip_serializing_if = "is_false")]
    pub append: bool,
    pub artifact: Artifact,
    #[serde(rename = "contextId")]
    pub context_id: String,
    #[serde(
        default,
        rename = "lastChunk",
        skip_serializing_if = "is_false"
    )]
    pub last_chunk: bool,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
}

impl TaskArtifactUpdateEvent {
    /// Go `a2a.NewArtifactEvent` (random artifact ID).
    pub fn new_event(info: &TaskInfo, parts: Vec<Part>) -> Self {
        Self {
            append: false,
            artifact: Artifact {
                artifact_id: new_artifact_id(),
                parts,
                ..Default::default()
            },
            context_id: info.context_id.clone(),
            last_chunk: false,
            task_id: info.task_id.clone(),
            metadata: None,
        }
    }

    /// Go `a2a.NewArtifactUpdateEvent` (append=true, provided ID).
    pub fn new_update(info: &TaskInfo, id: ArtifactId, parts: Vec<Part>) -> Self {
        Self {
            append: true,
            artifact: Artifact {
                artifact_id: id,
                parts,
                ..Default::default()
            },
            context_id: info.context_id.clone(),
            last_chunk: false,
            task_id: info.task_id.clone(),
            metadata: None,
        }
    }

    pub fn task_info(&self) -> TaskInfo {
        TaskInfo {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
        }
    }
}

impl TaskInfoProvider for TaskArtifactUpdateEvent {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

impl MetadataCarrier for TaskArtifactUpdateEvent {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

/// Go `a2a.TaskStatusUpdateEvent`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskStatusUpdateEvent {
    #[serde(rename = "contextId")]
    pub context_id: String,
    pub status: TaskStatus,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
}

impl TaskStatusUpdateEvent {
    /// Go `a2a.NewStatusUpdateEvent` (stamps `now`).
    pub fn new_event(info: &TaskInfo, state: TaskState, msg: Option<Message>) -> Self {
        Self {
            context_id: info.context_id.clone(),
            status: TaskStatus {
                message: msg.map(Box::new),
                state,
                timestamp: Some(Utc::now()),
            },
            task_id: info.task_id.clone(),
            metadata: None,
        }
    }

    pub fn task_info(&self) -> TaskInfo {
        TaskInfo {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
        }
    }
}

impl TaskInfoProvider for TaskStatusUpdateEvent {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

impl MetadataCarrier for TaskStatusUpdateEvent {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Go `a2a.StreamResponse`: an event wrapper serialized as a single-field
/// object (`message`/`task`/`statusUpdate`/`artifactUpdate`).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamResponse {
    Message(Box<Message>),
    Task(Box<Task>),
    StatusUpdate(Box<TaskStatusUpdateEvent>),
    ArtifactUpdate(Box<TaskArtifactUpdateEvent>),
}

impl StreamResponse {
    pub fn task_info(&self) -> TaskInfo {
        match self {
            Self::Message(m) => m.task_info(),
            Self::Task(t) => t.task_info(),
            Self::StatusUpdate(e) => e.task_info(),
            Self::ArtifactUpdate(e) => e.task_info(),
        }
    }
}

impl TaskInfoProvider for StreamResponse {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

impl Serialize for StreamResponse {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = Map::new();
        match self {
            Self::Message(v) => {
                m.insert("message".into(), serde_json::to_value(v).map_err(serde::ser::Error::custom)?);
            }
            Self::Task(v) => {
                m.insert("task".into(), serde_json::to_value(v).map_err(serde::ser::Error::custom)?);
            }
            Self::StatusUpdate(v) => {
                m.insert("statusUpdate".into(), serde_json::to_value(v).map_err(serde::ser::Error::custom)?);
            }
            Self::ArtifactUpdate(v) => {
                m.insert("artifactUpdate".into(), serde_json::to_value(v).map_err(serde::ser::Error::custom)?);
            }
        }
        m.serialize(s)
    }
}

impl<'de> Deserialize<'de> for StreamResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = Value::deserialize(d)?;
        let obj = value.as_object().ok_or_else(|| {
            D::Error::custom("failed to unmarshal event: expected object")
        })?;
        let mut n = 0;
        let mut out = None;
        for (k, v) in obj {
            let ev = match k.as_str() {
                "message" => Self::Message(Box::new(
                    serde_json::from_value(v.clone()).map_err(D::Error::custom)?,
                )),
                "task" => Self::Task(Box::new(
                    serde_json::from_value(v.clone()).map_err(D::Error::custom)?,
                )),
                "statusUpdate" => Self::StatusUpdate(Box::new(
                    serde_json::from_value(v.clone()).map_err(D::Error::custom)?,
                )),
                "artifactUpdate" => Self::ArtifactUpdate(Box::new(
                    serde_json::from_value(v.clone()).map_err(D::Error::custom)?,
                )),
                _ => continue,
            };
            out = Some(ev);
            n += 1;
        }
        if n == 0 {
            let keys: Vec<&String> = obj.keys().collect();
            return Err(D::Error::custom(format!(
                "unknown event type: {keys:?}"
            )));
        }
        if n > 1 {
            return Err(D::Error::custom(format!(
                "expected exactly one event type, got {n}"
            )));
        }
        out.ok_or_else(|| D::Error::custom("unknown event type"))
    }
}

/// Go `a2a.SendMessageConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SendMessageConfig {
    #[serde(
        default,
        rename = "acceptedOutputModes",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub accepted_output_modes: Vec<String>,
    #[serde(default, rename = "returnImmediately", skip_serializing_if = "is_false")]
    pub return_immediately: bool,
    #[serde(default, rename = "historyLength", skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
    #[serde(
        default,
        rename = "taskPushNotificationConfig",
        skip_serializing_if = "Option::is_none"
    )]
    pub push_config: Option<PushConfig>,
}

/// Go `a2a.SendMessageRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SendMessageRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(
        default,
        rename = "configuration",
        skip_serializing_if = "Option::is_none"
    )]
    pub config: Option<SendMessageConfig>,
    /// Go keeps this a pointer so a missing message is a handler-level
    /// "message is required" error rather than a decode failure.
    #[serde(default)]
    pub message: Option<Message>,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
}

/// Go `a2a.SendMessageResult` is `*Task` or `*Message`; the JSON-RPC layer
/// wraps either in a [`StreamResponse`].
#[derive(Debug, Clone, PartialEq)]
pub enum SendMessageResult {
    Task(Box<Task>),
    Message(Box<Message>),
}

impl From<Task> for SendMessageResult {
    fn from(t: Task) -> Self {
        Self::Task(Box::new(t))
    }
}
impl From<Message> for SendMessageResult {
    fn from(m: Message) -> Self {
        Self::Message(Box::new(m))
    }
}

impl Serialize for SendMessageResult {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Task(t) => StreamResponse::Task(t.clone()).serialize(s),
            Self::Message(m) => StreamResponse::Message(m.clone()).serialize(s),
        }
    }
}

/// Go `a2a.GetTaskRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GetTaskRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    pub id: TaskId,
    #[serde(default, rename = "historyLength", skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
}

/// Go `a2a.CancelTaskRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CancelTaskRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    pub id: TaskId,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub metadata: Option<Map<String, Value>>,
}

impl MetadataCarrier for CancelTaskRequest {
    fn meta(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_ref()
    }
    fn meta_mut(&mut self) -> &mut Map<String, Value> {
        ensure_meta(&mut self.metadata)
    }
}

/// Go `a2a.SubscribeToTaskRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SubscribeToTaskRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    pub id: TaskId,
}

/// Go `a2a.ListTasksRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListTasksRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(
        default,
        rename = "contextId",
        skip_serializing_if = "String::is_empty"
    )]
    pub context_id: String,
    /// Go `omitempty` on a string: the unspecified state is omitted.
    #[serde(
        default,
        skip_serializing_if = "TaskState::is_unspecified"
    )]
    pub status: TaskState,
    #[serde(default, rename = "pageSize", skip_serializing_if = "is_zero")]
    pub page_size: i32,
    #[serde(
        default,
        rename = "pageToken",
        skip_serializing_if = "String::is_empty"
    )]
    pub page_token: String,
    #[serde(default, rename = "historyLength", skip_serializing_if = "Option::is_none")]
    pub history_length: Option<i32>,
    #[serde(
        default,
        rename = "statusTimestampAfter",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_timestamp_after: Option<DateTime<Utc>>,
    #[serde(
        default,
        rename = "includeArtifacts",
        skip_serializing_if = "is_false"
    )]
    pub include_artifacts: bool,
}

impl TaskState {
    fn is_unspecified(&self) -> bool {
        matches!(self, Self::Unspecified)
    }
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

/// Go `a2a.ListTasksResponse`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListTasksResponse {
    pub tasks: Vec<Task>,
    #[serde(rename = "totalSize")]
    pub total_size: i32,
    #[serde(rename = "pageSize")]
    pub page_size: i32,
    #[serde(rename = "nextPageToken")]
    pub next_page_token: String,
}

/// Go `a2a.GetTaskPushConfigRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GetTaskPushConfigRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    pub id: String,
}

/// Go `a2a.ListTaskPushConfigRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListTaskPushConfigRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    #[serde(default, rename = "pageSize", skip_serializing_if = "is_zero")]
    pub page_size: i32,
    #[serde(
        default,
        rename = "pageToken",
        skip_serializing_if = "String::is_empty"
    )]
    pub page_token: String,
}

/// Go `a2a.ListTaskPushConfigResponse`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListTaskPushConfigResponse {
    pub configs: Vec<PushConfig>,
    #[serde(default, rename = "nextPageToken", skip_serializing_if = "String::is_empty")]
    pub next_page_token: String,
}

/// Go `a2a.DeleteTaskPushConfigRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeleteTaskPushConfigRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    pub id: String,
}

/// Go `a2a.PushConfig`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PushConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(rename = "taskId")]
    pub task_id: TaskId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(
        default,
        rename = "authentication",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth: Option<PushAuthInfo>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    pub url: String,
}

/// Go `a2a.PushAuthInfo`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PushAuthInfo {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credentials: String,
    pub scheme: String,
}

/// Go `a2a.GetExtendedAgentCardRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GetExtendedAgentCardRequest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
}

/// Go `a2a.TransportProtocol` (open-form string).
pub type TransportProtocol = String;
/// Go `a2a.TransportProtocolJSONRPC`.
pub const TRANSPORT_PROTOCOL_JSONRPC: &str = "JSONRPC";
/// Go `a2a.TransportProtocolGRPC`.
pub const TRANSPORT_PROTOCOL_GRPC: &str = "GRPC";
/// Go `a2a.TransportProtocolHTTPJSON`.
pub const TRANSPORT_PROTOCOL_HTTP_JSON: &str = "HTTP+JSON";
/// Go `a2a.ProtocolVersion`.
pub type ProtocolVersion = String;

/// Go `a2a.NewAgentInterface`.
pub fn new_agent_interface(url: impl Into<String>, binding: TransportProtocol) -> AgentInterface {
    AgentInterface {
        url: url.into(),
        protocol_binding: binding,
        tenant: String::new(),
        protocol_version: PROTOCOL_VERSION.to_string(),
    }
}

/// Go `a2a.AgentInterface`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentInterface {
    pub url: String,
    #[serde(rename = "protocolBinding")]
    pub protocol_binding: TransportProtocol,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
    #[serde(rename = "protocolVersion")]
    pub protocol_version: ProtocolVersion,
}

/// Go `a2a.AgentCapabilities`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentCapabilities {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<AgentExtension>,
    #[serde(rename = "pushNotifications")]
    pub push_notifications: bool,
    pub streaming: bool,
    #[serde(
        default,
        rename = "extendedAgentCard",
        skip_serializing_if = "is_false"
    )]
    pub extended_agent_card: bool,
}

/// Go `a2a.AgentExtension`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentExtension {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub params: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uri: String,
}

/// Go `a2a.AgentProvider`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentProvider {
    #[serde(rename = "organization")]
    pub org: String,
    pub url: String,
}

/// Go `a2a.AgentSkill`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentSkill {
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    pub id: String,
    #[serde(default, rename = "inputModes", skip_serializing_if = "Vec::is_empty")]
    pub input_modes: Vec<String>,
    pub name: String,
    #[serde(default, rename = "outputModes", skip_serializing_if = "Vec::is_empty")]
    pub output_modes: Vec<String>,
    /// Go `SecurityRequirementsOptions` (OR of AND-groups); passed through
    /// raw — docker-agent never sets it.
    #[serde(
        default,
        rename = "securityRequirements",
        skip_serializing_if = "Option::is_none"
    )]
    pub security_requirements: Option<Value>,
    /// Go marshals `tags` without omitempty (nil → null); kept always.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Go `a2a.AgentCardSignature`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentCardSignature {
    #[serde(default, skip_serializing_if = "opt_map_is_empty")]
    pub header: Option<Map<String, Value>>,
    pub protected: String,
    pub signature: String,
}

/// Go `a2a.AgentCard`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentCard {
    #[serde(rename = "supportedInterfaces")]
    pub supported_interfaces: Vec<AgentInterface>,
    pub capabilities: AgentCapabilities,
    #[serde(default, rename = "defaultInputModes")]
    pub default_input_modes: Vec<String>,
    #[serde(default, rename = "defaultOutputModes")]
    pub default_output_modes: Vec<String>,
    pub description: String,
    #[serde(
        default,
        rename = "documentationUrl",
        skip_serializing_if = "String::is_empty"
    )]
    pub documentation_url: String,
    #[serde(
        default,
        rename = "iconUrl",
        skip_serializing_if = "String::is_empty"
    )]
    pub icon_url: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AgentProvider>,
    /// Go `SecurityRequirementsOptions` with omitempty; raw pass-through.
    #[serde(
        default,
        rename = "securityRequirements",
        skip_serializing_if = "Option::is_none"
    )]
    pub security_requirements: Option<Value>,
    /// Go `NamedSecuritySchemes` with omitempty; raw pass-through.
    #[serde(
        default,
        rename = "securitySchemes",
        skip_serializing_if = "Option::is_none"
    )]
    pub security_schemes: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signatures: Vec<AgentCardSignature>,
    pub skills: Vec<AgentSkill>,
    pub version: String,
}

/// Go `a2a.SvcParamExtensions` header name (svcparams.go).
pub const SVC_PARAM_EXTENSIONS_HEADER: &str = "x-a2a-extensions";

/// Service parameters attached to a request (Go `a2asrv.ServiceParams`:
/// lower-cased multi-value header map).
#[derive(Debug, Clone, Default)]
pub struct ServiceParams {
    kv: BTreeMap<String, Vec<String>>,
}

impl ServiceParams {
    /// Go `NewServiceParams`: keys are lower-cased, values cloned.
    pub fn new(src: impl IntoIterator<Item = (String, Vec<String>)>) -> Self {
        let mut kv = BTreeMap::new();
        for (k, v) in src {
            kv.entry(k.to_lowercase()).or_insert_with(Vec::new).extend(v);
        }
        Self { kv }
    }

    /// Case-insensitive lookup (Go `ServiceParams.Get`).
    pub fn get(&self, key: &str) -> Option<&Vec<String>> {
        self.kv.get(&key.to_lowercase())
    }

    /// Go `ServiceParams.List`.
    pub fn list(&self) -> impl Iterator<Item = (&String, &Vec<String>)> {
        self.kv.iter()
    }

    /// Go `ServiceParams.With`.
    pub fn with(&self, additional: impl IntoIterator<Item = (String, Vec<String>)>) -> Self {
        let mut kv = self.kv.clone();
        for (k, v) in additional {
            kv.entry(k.to_lowercase()).or_default().extend(v);
        }
        Self { kv }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn task_state_wire_strings() {
        assert_eq!(
            serde_json::to_string(&TaskState::Completed).unwrap(),
            "\"TASK_STATE_COMPLETED\""
        );
        assert_eq!(
            serde_json::to_string(&TaskState::Unspecified).unwrap(),
            "\"TASK_STATE_UNSPECIFIED\""
        );
        let s: TaskState = serde_json::from_str("\"TASK_STATE_INPUT_REQUIRED\"").unwrap();
        assert_eq!(s, TaskState::InputRequired);
        let s: TaskState = serde_json::from_str("\"TASK_STATE_UNSPECIFIED\"").unwrap();
        assert_eq!(s, TaskState::Unspecified);
        assert!(TaskState::Completed.terminal());
        assert!(TaskState::Failed.terminal());
        assert!(!TaskState::Working.terminal());
        assert!(!TaskState::InputRequired.terminal());
    }

    #[test]
    fn message_role_wire_strings() {
        assert_eq!(
            serde_json::to_string(&MessageRole::User).unwrap(),
            "\"ROLE_USER\""
        );
        assert_eq!(
            serde_json::to_string(&MessageRole::Agent).unwrap(),
            "\"ROLE_AGENT\""
        );
        assert_eq!(
            serde_json::to_string(&MessageRole::Unspecified).unwrap(),
            "\"ROLE_UNSPECIFIED\""
        );
        let r: MessageRole = serde_json::from_str("\"ROLE_UNSPECIFIED\"").unwrap();
        assert_eq!(r, MessageRole::Unspecified);
    }

    #[test]
    fn part_text_round_trip_flattened() {
        let p = Part::text("hello");
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json, json!({"text": "hello"}));
        let back: Part = serde_json::from_value(json).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.text_content(), "hello");
    }

    #[test]
    fn part_with_filename_and_media_type() {
        let mut p = Part::text("x");
        p.filename = "f.txt".into();
        p.media_type = "text/plain".into();
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(
            json,
            json!({"text": "x", "filename": "f.txt", "mediaType": "text/plain"})
        );
    }

    #[test]
    fn part_raw_is_base64_on_the_wire() {
        let p = Part::raw(b"abc".to_vec());
        let json = serde_json::to_value(&p).unwrap();
        // Go encodes []byte as standard base64 with padding: "YWJj".
        assert_eq!(json, json!({"raw": "YWJj"}));
        let back: Part = serde_json::from_value(json).unwrap();
        assert_eq!(back.content, PartContent::Raw(b"abc".to_vec()));
    }

    #[test]
    fn part_data_round_trip() {
        let p = Part::data(json!({"k": [1, 2, 3]}));
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json, json!({"data": {"k": [1, 2, 3]}}));
        let back: Part = serde_json::from_value(json).unwrap();
        assert_eq!(back.data_content(), json!({"k": [1, 2, 3]}));
    }

    #[test]
    fn part_empty_url_skipped_on_serialize() {
        let p = Part {
            content: PartContent::Url(String::new()),
            ..Default::default()
        };
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json, json!({}));
    }

    #[test]
    fn part_requires_exactly_one_content() {
        let err = serde_json::from_value::<Part>(json!({"text": "a", "data": 1})).unwrap_err();
        assert!(err.to_string().contains("expected exactly one"));
        let err = serde_json::from_value::<Part>(json!({"filename": "x"})).unwrap_err();
        assert!(err.to_string().contains("unknown part content type"));
    }

    #[test]
    fn stream_response_single_key_wrapper() {
        let msg = Message::new(MessageRole::User, vec![Part::text("hi")]);
        let sr = StreamResponse::Message(Box::new(msg.clone()));
        let json = serde_json::to_value(&sr).unwrap();
        assert!(json.as_object().unwrap().len() == 1);
        assert!(json.get("message").is_some());
        let back: StreamResponse = serde_json::from_value(json).unwrap();
        match back {
            StreamResponse::Message(m) => assert_eq!(*m, msg),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn stream_response_rejects_zero_and_two_events() {
        assert!(serde_json::from_value::<StreamResponse>(json!({"nope": 1})).is_err());
        assert!(
            serde_json::from_value::<StreamResponse>(
                json!({"message": {"messageId": "m", "role": "ROLE_USER", "parts": []},
                       "task": {"id": "t", "contextId": "c", "status": {"state": "TASK_STATE_WORKING"}}})
            )
            .is_err()
        );
    }

    #[test]
    fn task_serialization_omits_empty_collections() {
        let t = Task {
            id: "t1".into(),
            context_id: "c1".into(),
            status: TaskStatus {
                state: TaskState::Submitted,
                ..Default::default()
            },
            ..Default::default()
        };
        let json = serde_json::to_value(&t).unwrap();
        assert_eq!(json, json!({"id": "t1", "contextId": "c1", "status": {"state": "TASK_STATE_SUBMITTED"}}));
    }

    #[test]
    fn new_submitted_task_fills_ids() {
        let info = TaskInfo::default();
        let msg = Message::new(MessageRole::User, vec![Part::text("go")]);
        let t = Task::new_submitted(&info, msg.clone());
        assert!(!t.id.is_empty());
        assert!(!t.context_id.is_empty());
        assert_eq!(t.status.state, TaskState::Submitted);
        assert_eq!(t.history.len(), 1);

        let info2 = TaskInfo {
            task_id: "fixed".into(),
            context_id: "ctx".into(),
        };
        let t2 = Task::new_submitted(&info2, msg);
        assert_eq!(t2.id, "fixed");
        assert_eq!(t2.context_id, "ctx");
    }

    #[test]
    fn list_tasks_request_omits_unspecified_status_and_zeroes() {
        let r = ListTasksRequest::default();
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json, json!({}));
        let r2 = ListTasksRequest {
            status: TaskState::Working,
            page_size: 10,
            ..Default::default()
        };
        let json2 = serde_json::to_value(&r2).unwrap();
        assert_eq!(
            json2,
            json!({"status": "TASK_STATE_WORKING", "pageSize": 10})
        );
    }

    #[test]
    fn send_message_request_config_key() {
        let r = SendMessageRequest {
            config: Some(SendMessageConfig {
                return_immediately: true,
                history_length: Some(5),
                ..Default::default()
            }),
            message: Some(Message::new(MessageRole::User, vec![])),
            ..Default::default()
        };
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(
            json["configuration"],
            json!({"returnImmediately": true, "historyLength": 5})
        );
        assert!(json.get("message").is_some());
    }

    #[test]
    fn send_message_result_serializes_as_stream_response() {
        let t = Task {
            id: "t".into(),
            context_id: "c".into(),
            status: TaskStatus {
                state: TaskState::Completed,
                ..Default::default()
            },
            ..Default::default()
        };
        let json = serde_json::to_value(SendMessageResult::from(t)).unwrap();
        assert!(json.get("task").is_some());
    }

    #[test]
    fn push_config_wire_names() {
        let pc = PushConfig {
            tenant: String::new(),
            task_id: "t1".into(),
            id: "cfg1".into(),
            auth: Some(PushAuthInfo {
                credentials: "cred".into(),
                scheme: "Bearer".into(),
            }),
            token: "tok".into(),
            url: "http://example.com/hook".into(),
        };
        let json = serde_json::to_value(&pc).unwrap();
        assert_eq!(
            json,
            json!({
                "taskId": "t1",
                "id": "cfg1",
                "authentication": {"credentials": "cred", "scheme": "Bearer"},
                "token": "tok",
                "url": "http://example.com/hook"
            })
        );
    }

    #[test]
    fn agent_interface_defaults_protocol_version() {
        let i = new_agent_interface(
            "http://localhost:8080/",
            TRANSPORT_PROTOCOL_JSONRPC.to_string(),
        );
        assert_eq!(i.protocol_version, "1.0");
        assert_eq!(i.protocol_binding, "JSONRPC");
        let json = serde_json::to_value(&i).unwrap();
        assert_eq!(
            json,
            json!({
                "url": "http://localhost:8080/",
                "protocolBinding": "JSONRPC",
                "protocolVersion": "1.0"
            })
        );
    }

    #[test]
    fn service_params_lowercases_keys() {
        let sp = ServiceParams::new(vec![("A2A-Version".into(), vec!["1.0".into()])]);
        assert_eq!(sp.get("a2a-version"), Some(&vec!["1.0".to_string()]));
        assert_eq!(sp.get("A2A-VERSION"), Some(&vec!["1.0".to_string()]));
        let merged = sp.with(vec![("X-Other".into(), vec!["v".into()])]);
        assert_eq!(merged.list().count(), 2);
    }

    #[test]
    fn uuid_ids_are_v7_strings() {
        let id = new_task_id();
        assert_eq!(id.len(), 36);
        assert!(uuid::Uuid::parse_str(&id).is_ok());
        assert_eq!(
            uuid::Uuid::parse_str(&id).unwrap().get_version(),
            Some(uuid::Version::SortRand)
        );
    }
}
