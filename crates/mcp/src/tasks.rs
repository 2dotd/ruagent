//! Port of `pkg/tools/mcp/tasks.go`: the experimental SEP-2663 Tasks client.
//! A server may answer `tools/call` with a `CreateTaskResult`; the call then
//! drives `tasks/get` polling, answers in-task elicitations through
//! `tasks/update`, and cancels best-effort with `tasks/cancel`.
//!
//! Deviation: Go's SDK decodes every `tools/call` reply as a
//! `CallToolResult`, so `taskTransport`/`taskConnection` (stdio) and
//! `tasks_http.go` (HTTP) intercept raw JSON-RPC responses and smuggle the
//! task handle through `_meta` under a per-client token. rmcp decodes
//! `CreateTaskResult` itself (`CallToolResponse::Task`), so the handle reaches
//! [`TaskClient::wait_for_task`] directly and the interception layer (token
//! store, pending-method tracking) has no counterpart.

use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, SystemTime};

use rmcp::model::{
    CallToolResult, CreateTaskResult, ElicitResult, InputRequest, InputRequests, InputResponses,
    ServerPeerInfo,
};
use rmcp::service::RoleClient;
use rmcp::Peer;
use ruagent_core::Context;
use ruagent_tools::elicitation::ElicitParams;
use ruagent_tools::lifecycle;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session_client::elicit_params;
use crate::skills_protocol::{custom_request, protocol_at_least, server_extension};

pub(crate) const TASKS_EXTENSION: &str = "io.modelcontextprotocol/tasks";
const TASKS_MIN_PROTOCOL_VERSION: &str = "2026-07-28";
const DEFAULT_TASK_POLL_INTERVAL: Duration = Duration::from_secs(1);
const TASK_CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `taskExecutionError`: the failure happened after the server created
/// a task, so the `tools/call` must not be blindly re-issued on reconnect.
#[derive(Debug)]
pub struct TaskExecutionError(pub lifecycle::Error);

impl fmt::Display for TaskExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for TaskExecutionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

fn task_err(e: lifecycle::Error) -> lifecycle::Error {
    lifecycle::Error::foreign(TaskExecutionError(e))
}

fn task_msg(msg: impl Into<String>) -> lifecycle::Error {
    task_err(lifecycle::Error::msg(msg))
}

/// Go `isTaskExecutionError`.
pub(crate) fn is_task_execution_error(e: &lifecycle::Error) -> bool {
    e.find::<TaskExecutionError>().is_some()
}

/// Go `taskData`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskData {
    #[serde(default)]
    task_id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    status_message: String,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    ttl_ms: Option<i64>,
    #[serde(default)]
    poll_interval_ms: Option<i64>,
    #[serde(default)]
    input_requests: Option<InputRequests>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

impl TaskData {
    pub(crate) fn from_create(r: &CreateTaskResult) -> Self {
        serde_json::to_value(r)
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// A JSON-RPC error object as Go's `WireError.Error()` (its message).
    fn error_text(&self) -> Option<String> {
        self.error.as_ref().map(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskIdParams<'a> {
    task_id: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskUpdateParams<'a> {
    task_id: &'a str,
    input_responses: &'a InputResponses,
}

#[derive(Deserialize)]
struct Ack {}

/// Go `taskDeadline`: `createdAt + ttlMs`, when both are usable.
fn task_deadline(task: &TaskData) -> Option<SystemTime> {
    let ttl = task.ttl_ms.filter(|t| *t > 0)?;
    if task.created_at.is_empty() {
        return None;
    }
    let created = chrono::DateTime::parse_from_rfc3339(&task.created_at).ok()?;
    let created: SystemTime = created.with_timezone(&chrono::Utc).into();
    Some(created + Duration::from_millis(ttl as u64))
}

fn remaining(deadline: SystemTime) -> Duration {
    deadline
        .duration_since(SystemTime::now())
        .unwrap_or_default()
}

fn expired(task: &TaskData) -> lifecycle::Error {
    task_msg(format!("MCP task {:?} expired after TTL", task.task_id))
}

/// Go `tasksSupported`.
pub(crate) fn tasks_supported(init: Option<&ServerPeerInfo>) -> bool {
    init.is_some_and(|i| {
        protocol_at_least(i, TASKS_MIN_PROTOCOL_VERSION)
            && server_extension(i, TASKS_EXTENSION).is_some()
    })
}

/// Outcome of a TTL-bounded operation: `Err(None)` = the TTL expired.
async fn with_task_deadline<T>(
    task: &TaskData,
    fut: impl std::future::Future<Output = lifecycle::Result<T>>,
) -> Result<T, Option<lifecycle::Error>> {
    match task_deadline(task) {
        Some(d) => match tokio::time::timeout(remaining(d), fut).await {
            Ok(r) => r.map_err(Some),
            Err(_) => Err(None),
        },
        None => fut.await.map_err(Some),
    }
}

/// Go `taskClient`.
#[derive(Debug, Default)]
pub struct TaskClient {
    pub(crate) default_poll_interval: Duration,
}

impl TaskClient {
    /// Go `newTaskClient`.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Go `pollDelay`.
    fn poll_delay(&self, task: &TaskData) -> Duration {
        match task.poll_interval_ms {
            Some(ms) if ms > 0 => Duration::from_millis(ms as u64),
            _ if !self.default_poll_interval.is_zero() => self.default_poll_interval,
            _ => DEFAULT_TASK_POLL_INTERVAL,
        }
    }

    /// Go `cancelBestEffort`: detached from `ctx`'s cancellation, bounded by 5s.
    async fn cancel_best_effort(&self, peer: &Peer<RoleClient>, task_id: &str) {
        let ctx = Context::background();
        let params = TaskIdParams { task_id };
        let fut = custom_request::<_, Ack>(peer, &ctx, "tasks/cancel", &params);
        match tokio::time::timeout(TASK_CANCEL_TIMEOUT, fut).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tracing::debug!(task_id, error = %e, "Best-effort MCP tasks/cancel failed")
            }
            Err(_) => tracing::debug!(task_id, "Best-effort MCP tasks/cancel failed: timeout"),
        }
    }

    /// Go `waitForTask`: drives a created task to its final `CallToolResult`.
    pub(crate) async fn wait_for_task<E, F>(
        &self,
        ctx: &Context,
        peer: &Peer<RoleClient>,
        initial: TaskData,
        elicit: E,
    ) -> lifecycle::Result<CallToolResult>
    where
        E: Fn(Context, ElicitParams) -> F,
        F: std::future::Future<Output = ruagent_core::Result<ElicitResult>>,
    {
        if !tasks_supported(peer.peer_info().as_deref()) {
            return Err(task_msg(
                "MCP server returned a task result without negotiating io.modelcontextprotocol/tasks",
            ));
        }
        let initial_id = initial.task_id.clone();
        let mut current = initial;
        let mut from_poll = false;
        let mut answered: BTreeSet<String> = BTreeSet::new();

        loop {
            let mut skip_sleep = false;
            match current.status.as_str() {
                "completed" => {
                    match &current.result {
                        Some(v) if !v.is_null() => {
                            return serde_json::from_value::<CallToolResult>(v.clone()).map_err(
                                |e| {
                                    task_msg(format!(
                                        "decoding completed MCP task {:?} result: {e}",
                                        current.task_id
                                    ))
                                },
                            );
                        }
                        _ if from_poll => {
                            return Err(task_msg(format!(
                                "MCP task {:?} completed without a result",
                                current.task_id
                            )));
                        }
                        // A CreateTaskResult has no payload: poll right away.
                        _ => skip_sleep = true,
                    }
                }
                s @ ("failed" | "cancelled") => {
                    if let Some(m) = current.error_text() {
                        return Err(task_msg(m));
                    }
                    if from_poll {
                        let what = if s == "failed" {
                            "failed"
                        } else {
                            "was cancelled"
                        };
                        return Err(task_msg(if current.status_message.is_empty() {
                            format!("MCP task {:?} {what}", current.task_id)
                        } else {
                            format!(
                                "MCP task {:?} {what}: {}",
                                current.task_id, current.status_message
                            )
                        }));
                    }
                    skip_sleep = true;
                }
                "input_required" => {
                    let requests = current.input_requests.clone().unwrap_or_default();
                    if !from_poll && requests.is_empty() {
                        skip_sleep = true;
                    } else if !requests.is_empty() {
                        let pending: Vec<String> = requests
                            .keys()
                            .filter(|k| !answered.contains(*k))
                            .cloned()
                            .collect();
                        if !pending.is_empty() {
                            self.answer(ctx, peer, &current, &requests, &pending, &elicit)
                                .await?;
                            answered.extend(pending);
                        }
                    }
                }
                "working" => {}
                other => {
                    return Err(task_msg(format!(
                        "MCP task {:?} returned unknown status {other:?}",
                        current.task_id
                    )));
                }
            }

            let deadline = task_deadline(&current);
            if deadline.is_some_and(|d| SystemTime::now() >= d) {
                return Err(expired(&current));
            }
            if !skip_sleep {
                let mut delay = self.poll_delay(&current);
                if let Some(d) = deadline {
                    let left = remaining(d);
                    if left.is_zero() {
                        return Err(expired(&current));
                    }
                    delay = delay.min(left);
                }
                tokio::select! {
                    _ = ctx.cancelled() => {
                        self.cancel_best_effort(peer, &current.task_id).await;
                        return Err(lifecycle::Error::canceled());
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            if ctx.is_cancelled() {
                self.cancel_best_effort(peer, &current.task_id).await;
                return Err(lifecycle::Error::canceled());
            }
            if task_deadline(&current).is_some_and(|d| SystemTime::now() >= d) {
                return Err(expired(&current));
            }

            let params = TaskIdParams {
                task_id: &current.task_id,
            };
            let poll = custom_request::<_, TaskData>(peer, ctx, "tasks/get", &params);
            match with_task_deadline(&current, poll).await {
                Ok(mut next) => {
                    if next.task_id.is_empty() {
                        next.task_id = initial_id.clone();
                    }
                    current = next;
                    from_poll = true;
                }
                Err(e) => {
                    if ctx.is_cancelled() {
                        self.cancel_best_effort(peer, &current.task_id).await;
                        return Err(lifecycle::Error::canceled());
                    }
                    return Err(match e {
                        None => expired(&current),
                        Some(e) => task_err(e),
                    });
                }
            }
        }
    }

    /// The `input_required` branch of Go `waitForTask`: elicit every pending
    /// request (sorted by key) and deliver the answers with `tasks/update`.
    async fn answer<E, F>(
        &self,
        ctx: &Context,
        peer: &Peer<RoleClient>,
        current: &TaskData,
        requests: &InputRequests,
        pending: &[String],
        elicit: &E,
    ) -> lifecycle::Result<()>
    where
        E: Fn(Context, ElicitParams) -> F,
        F: std::future::Future<Output = ruagent_core::Result<ElicitResult>>,
    {
        let id = current.task_id.as_str();
        let mut responses = InputResponses::new();
        for key in pending {
            let Some(InputRequest::Elicitation(req)) = requests.get(key) else {
                self.cancel_best_effort(peer, id).await;
                return Err(task_msg(format!(
                    "unsupported input request type for MCP task {id:?}"
                )));
            };
            let op = async {
                elicit(ctx.clone(), elicit_params(&req.params))
                    .await
                    .map_err(|e| lifecycle::Error::msg(e.to_string()))
            };
            match with_task_deadline(current, op).await {
                Ok(resp) => {
                    responses.insert(
                        key.clone(),
                        serde_json::to_value(resp).map_err(lifecycle::Error::foreign)?,
                    );
                }
                Err(e) => {
                    if ctx.is_cancelled() {
                        self.cancel_best_effort(peer, id).await;
                        return Err(lifecycle::Error::canceled());
                    }
                    let Some(e) = e else {
                        return Err(expired(current));
                    };
                    self.cancel_best_effort(peer, id).await;
                    return Err(task_msg(format!(
                        "fulfilling input request {key:?} for MCP task {id:?}: {e}"
                    )));
                }
            }
        }
        let params = TaskUpdateParams {
            task_id: id,
            input_responses: &responses,
        };
        let update = custom_request::<_, Ack>(peer, ctx, "tasks/update", &params);
        match with_task_deadline(current, update).await {
            Ok(_) => Ok(()),
            Err(e) => {
                if ctx.is_cancelled() {
                    self.cancel_best_effort(peer, id).await;
                    return Err(lifecycle::Error::canceled());
                }
                Err(match e {
                    None => expired(current),
                    Some(e) => task_err(e),
                })
            }
        }
    }
}
