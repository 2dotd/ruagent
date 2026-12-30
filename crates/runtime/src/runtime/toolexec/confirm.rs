//! Port of docker-agent `pkg/runtime/toolexec/confirm.go`.
//!
//! [`Gate`] approves and runs an action that is not a tool call of its own —
//! today a shell command embedded in a skill body, which the skills toolset
//! has to run on the user's machine to expand the skill. Skill bodies are
//! untrusted data, so such a command must never run unannounced.
//!
//! The action is presented as a tool call: it goes through the same safety
//! classification, hooks, permission rules and confirmation prompt as a real
//! call, and shows up in the transcript with its output. Nothing is recorded
//! in the conversation though — the requesting tool call owns that slot, so
//! a denial is reported to the caller instead of to the model.
//!
//! Deviations from Go:
//! - Go's `Gate.Mu` (confirmation mutex) is replaced by the shared
//!   [`ResumeChannel`]: the internal receiver mutex serialises prompts
//!   exactly like Go's mutex, and the channel carries the decisions.
//! - Go's `PrepareConfirmation func()` is the channel's [`arm`](super::dispatcher::ResumeChannel::arm)
//!   step, folded into `askUser` (drop stale decisions before prompting).
//! - Go's `Permissions func(*session.Session) []NamedChecker` is the
//!   dispatcher's static checker vector; the session tier is always built
//!   from the session inside [`Call`], so a grant made while the gate waits
//!   is seen the same way.
//! - Go's `StopRunError.AbortExpansion()` marker method has no Rust
//!   counterpart; the type itself carries the signal.
//! - Go wraps `ErrConfirmationDenied` with the last error text via `%w`;
//!   the core [`Error`] enum has no wrap chain, so the detail rides in a
//!   downcastable [`ConfirmationDeniedError`] payload instead. The bare
//!   denial stays [`Error::ConfirmationDenied`].

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

use ruagent_core::tools::{ConfirmedExec, ConfirmedRun, Tool, ToolCall, ToolCallResult};
use ruagent_core::{Context, Error, Result};
use ruagent_support::safety;

use super::dispatcher::{Approval, Call, Dispatcher, Emitter, ResumeChannel};
use super::permissions::{NamedChecker, parse_tool_input};
use crate::agent::Agent;
use crate::runtime::hooks::HookDispatcher;
use crate::session::SharedSession;

/// Go `StopRunError`: reports that a nested action's post_tool_use hook
/// requested termination of the parent tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRunError {
    pub message: String,
}

impl std::fmt::Display for StopRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "post_tool_use hook stopped the skill command: {}",
            self.message
        )
    }
}

impl std::error::Error for StopRunError {}

/// Downcast an [`Error::Other`] payload to [`StopRunError`] (Go:
/// `errors.As(err, &*StopRunError)`).
pub(crate) fn stop_run_from(err: &Error) -> Option<StopRunError> {
    match err {
        Error::Other(a) => a.downcast_ref::<StopRunError>().cloned(),
        _ => None,
    }
}

/// Go `actionError`: the action ran but failed; the displayed message is the
/// (hook-transformed) output, the cause is the original error.
#[derive(Debug)]
pub struct ActionError {
    pub message: String,
    pub cause: Box<dyn std::error::Error + Send + Sync>,
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ActionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.cause)
    }
}

/// Go `fmt.Errorf("%w: %s", tools.ErrConfirmationDenied, lastError)`: the
/// denial carries the dispatcher's last error text. The core enum has no
/// wrap chain, so the detail rides in this downcastable payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationDeniedError {
    pub detail: String,
}

impl std::fmt::Display for ConfirmationDeniedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "action was not approved: {}", self.detail)
    }
}

impl std::error::Error for ConfirmationDeniedError {}

/// Go `Gate`. Built per call by [`Call::gate`](super::dispatcher::Call).
pub struct Gate {
    /// Identifies who the action is attributed to. Required.
    pub sess: SharedSession,
    pub agent: std::sync::Arc<Agent>,
    /// Publishes the confirmation and the resulting tool-call item.
    pub emitter: std::sync::Arc<dyn Emitter>,
    /// Carries the user's confirmation response (and serialises prompts).
    pub resume: std::sync::Arc<ResumeChannel>,
    pub hooks: Option<std::sync::Arc<dyn HookDispatcher>>,
    /// Team-tier checkers; the session tier is built from the session.
    pub permissions: Vec<NamedChecker>,
    pub approval: Option<std::sync::Arc<dyn Approval>>,
}

impl Gate {
    /// Go `Gate.ConfirmAndRun`.
    pub(crate) async fn confirm_and_run(
        &self,
        ctx: &Context,
        run: ConfirmedRun,
        exec: ConfirmedExec,
    ) -> Result<String> {
        let (tc, tool) = synthetic_call(&run);
        let d = Dispatcher {
            agent: self.agent.clone(),
            emitter: self.emitter.clone(),
            hooks: self.hooks.clone(),
            permissions: self.permissions.clone(),
            approval: self.approval.clone(),
            handlers: HashMap::new(),
            resume: self.resume.clone(),
            // Go: `PrepareConfirmation: g.PrepareConfirmation`; the gate is
            // built without one.
            prepare_confirmation: None,
            todo_lists: None,
            todo_order: Default::default(),
            append_thought: None,
            recall: None,
        };
        let cause = StdMutex::new(None);
        let mut c = Call::new(&d, &self.sess, tc, tool.clone(), true, true, &cause);

        let outcome = c
            .approve_and_run(ctx, super::dispatcher::Approved::Mark)
            .await;
        if !c.approved {
            if outcome.canceled && ctx.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if !c.last_error.is_empty() {
                return Err(Error::Other(anyhow::Error::new(ConfirmationDeniedError {
                    detail: c.last_error.clone(),
                })));
            }
            return Err(Error::ConfirmationDenied);
        }

        // Input hooks may rewrite the action. For skill command expansion,
        // execute the approved command rather than the original closure's
        // command.
        let approved_run = ConfirmedRun {
            tool_name: run.tool_name.clone(),
            args: parse_tool_input(&c.tc.function.arguments)
                .into_iter()
                .collect::<HashMap<_, _>>(),
            metadata: run.metadata.clone(),
        };

        c.start_out_of_band();
        let (output, exec_err) = match exec(ctx.clone(), approved_run).await {
            Ok(o) => (o, None),
            Err(e) => (e.to_string(), Some(e)),
        };
        let is_error = exec_err.is_some();
        let mut res = ToolCallResult {
            output,
            is_error,
            ..Default::default()
        };
        res.output = c
            .apply_tool_response_transform(ctx, res.output.clone(), is_error)
            .await;
        self.emit_response(&c.tc, &tool, &res);
        if let (true, message) = c.post_hook(ctx, &res).await {
            return Err(Error::Other(anyhow::Error::new(StopRunError { message })));
        }
        if let Some(e) = exec_err {
            return Err(Error::Other(anyhow::Error::new(ActionError {
                message: res.output.clone(),
                cause: Box::new(e),
            })));
        }
        Ok(res.output)
    }

    /// Go `Gate.emitResponse`.
    fn emit_response(&self, tc: &ToolCall, tool: &Tool, res: &ToolCallResult) {
        self.emitter.emit_tool_call_response(
            &tc.id,
            tool.clone(),
            Some(res.clone()),
            &res.output,
            self.agent.name(),
        );
    }
}

/// Go `syntheticCall`: renders an out-of-band action as the tool call it is
/// presented as. The generated ID ties the confirmation, the running item
/// and the result together in the transcript; it is never sent to the model.
fn synthetic_call(run: &ConfirmedRun) -> (ToolCall, Tool) {
    let args = serde_json::to_string(&run.args).unwrap_or_else(|_| "{}".into());
    let tc = ToolCall::function(
        format!("confirm_{}", uuid::Uuid::new_v4()),
        &run.tool_name,
        args,
    );
    let mut tool = Tool {
        name: run.tool_name.clone(),
        metadata: run
            .metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        ..Default::default()
    };
    if run.tool_name == safety::SHELL_TOOL_NAME {
        tool.category = "shell".into();
    }
    (tc, tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go confirm.go: syntheticCall IDs and the shell category.
    #[test]
    fn synthetic_call_ids_and_shell_category() {
        let run = ConfirmedRun {
            tool_name: safety::SHELL_TOOL_NAME.into(),
            args: HashMap::from([("cmd".into(), "ls".into())]),
            metadata: HashMap::new(),
        };
        let (tc, tool) = synthetic_call(&run);
        assert!(tc.id.starts_with("confirm_"));
        assert_eq!(tc.function.name, safety::SHELL_TOOL_NAME);
        assert_eq!(tool.category, "shell");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&tc.function.arguments).unwrap()["cmd"],
            "ls"
        );

        let plain = ConfirmedRun {
            tool_name: "read_file".into(),
            ..Default::default()
        };
        let (tc2, tool2) = synthetic_call(&plain);
        assert_ne!(tc.id, tc2.id);
        assert_eq!(tool2.category, "");
    }

    #[test]
    fn stop_run_error_message_matches_go() {
        let e = StopRunError {
            message: "stop now".into(),
        };
        assert_eq!(
            e.to_string(),
            "post_tool_use hook stopped the skill command: stop now"
        );
    }
}
