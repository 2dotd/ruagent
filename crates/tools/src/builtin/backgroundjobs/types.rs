//! Port of the argument types in `pkg/tools/builtin/backgroundjobs/backgroundjobs.go`.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use crate::support::safety::command_arg;

fn decode<'de, D: Deserializer<'de>>(
    d: D,
    with_recall: bool,
) -> Result<(String, String, bool), D::Error> {
    // Go's `json.Unmarshal("null", …)` is a no-op: the args stay zero.
    let fields: Option<HashMap<String, Value>> = Option::deserialize(d)?;
    let fields = fields.unwrap_or_default();
    let cwd = match fields.get("cwd") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(serde::de::Error::custom("cwd must be a string")),
    };
    let recall = if with_recall {
        match fields.get("recall") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(serde::de::Error::custom("recall must be a boolean")),
        }
    } else {
        false
    };
    let cmd = command_arg(Some(&fields)).unwrap_or_default();
    Ok((cmd, cwd, recall))
}

/// Go `RunBackgroundJobArgs`. Deserialization accepts the `command` alias
/// through the same exact-key resolver the safety classifier uses, so the
/// executed command is always the classified one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunBackgroundJobArgs {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
}

impl<'de> Deserialize<'de> for RunBackgroundJobArgs {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (cmd, cwd, _) = decode(d, false)?;
        Ok(Self { cmd, cwd })
    }
}

/// Go `RunBackgroundJobRecallArgs`: `run_background_job` when recall is enabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunBackgroundJobRecallArgs {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recall: bool,
}

impl<'de> Deserialize<'de> for RunBackgroundJobRecallArgs {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (cmd, cwd, recall) = decode(d, true)?;
        Ok(Self { cmd, cwd, recall })
    }
}

/// Go `ViewBackgroundJobArgs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ViewBackgroundJobArgs {
    #[serde(default)]
    pub job_id: String,
}

/// Go `StopBackgroundJobArgs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct StopBackgroundJobArgs {
    #[serde(default)]
    pub job_id: String,
}

/// Go `WaitBackgroundJobArgs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct WaitBackgroundJobArgs {
    #[serde(default)]
    pub job_id: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Go `runBackgroundJobParams`.
#[derive(Debug, Clone, Default)]
pub struct RunBackgroundJobParams {
    pub cmd: String,
    pub cwd: String,
    pub recall: bool,
}

impl From<RunBackgroundJobArgs> for RunBackgroundJobParams {
    fn from(a: RunBackgroundJobArgs) -> Self {
        Self {
            cmd: a.cmd,
            cwd: a.cwd,
            recall: false,
        }
    }
}

impl From<RunBackgroundJobRecallArgs> for RunBackgroundJobParams {
    fn from(a: RunBackgroundJobRecallArgs) -> Self {
        Self {
            cmd: a.cmd,
            cwd: a.cwd,
            recall: a.recall,
        }
    }
}

/// Go `tools.MustSchemaFor[RunBackgroundJobArgs]`.
pub fn run_background_job_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "cmd": {"type": "string", "description": "Shell command to run in background"},
            "cwd": {"type": "string", "description": "Working directory (default \".\")"}
        },
        "required": ["cmd"]
    })
}

/// Go `tools.MustSchemaFor[RunBackgroundJobRecallArgs]`.
pub fn run_background_job_recall_schema() -> Value {
    let mut schema = run_background_job_schema();
    schema["properties"]["recall"] = json!({
        "type": "boolean",
        "description": "Ask to be recalled with a steering message when the background job finishes"
    });
    schema
}

/// Go `tools.MustSchemaFor[ViewBackgroundJobArgs]` / `[StopBackgroundJobArgs]`.
pub fn job_id_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "job_id": {"type": "string", "description": "Background job ID"}
        },
        "required": ["job_id"]
    })
}

/// Go `tools.MustSchemaFor[WaitBackgroundJobArgs]`.
pub fn wait_background_job_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "job_id": {"type": "string", "description": "Background job ID"},
            "timeout": {"type": "integer", "description": "Maximum seconds to wait (default 60). Returns current output with a timeout notice if the job is still running when the limit is reached."}
        },
        "required": ["job_id"]
    })
}
