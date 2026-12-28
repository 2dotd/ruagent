//! Port of `pkg/cli/runner.go`: drives a runtime without the TUI (`run
//! --exec`, or `run` when stdout is not a terminal).
//!
//! Deviations (staged): confirmations read a line instead of a raw key, and
//! command `${...}` expressions expand only the positional `${args[N]}` form
//! (Go's JS evaluator — `pkg/js` — is not ported; other `${...}` stay
//! verbatim, and `!tool(...)` execution awaits the runtime's tool machinery).
//! See `prepare` for details.

pub mod last;
pub mod prepare;
pub mod printer;

use std::io::BufRead;

use ruagent_core::Context;
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest, Runtime};
use ruagent_runtime::session::{SafetyPolicy, SharedSession};

use last::LastResponse;
use prepare::SessionCommandLookup;
use printer::{Confirmation, Printer};

/// Go `maxAutoExtensions`.
const MAX_AUTO_EXTENSIONS: i32 = 5;

/// Go `cli.Config`.
#[derive(Debug, Clone, Default)]
pub struct Config {
    pub app_name: String,
    /// Go `cli.Config.AttachmentPath` (the `--attach` flag).
    pub attachment_path: String,
    pub auto_approve: bool,
    pub hide_tool_calls: bool,
    pub output_json: bool,
    pub last: bool,
}

/// Go `RuntimeError`: the agent failed; printed once by the command layer.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0}")]
    Runtime(String),
    #[error("{0}")]
    Usage(String),
}

/// User input for the run: the reader the confirmations use, and whether it
/// is a terminal (Go `isatty.IsTerminal(os.Stdin.Fd())`).
pub struct Input<'a> {
    pub reader: &'a mut dyn BufRead,
    pub is_tty: bool,
}

enum MaxIter {
    Continue,
    Stop,
    Prompt,
}

/// Go `handleMaxIterationsAutoApprove`.
fn handle_max_iterations_auto_approve(auto_approve: bool, extensions: &mut i32) -> MaxIter {
    if !auto_approve {
        return MaxIter::Prompt;
    }
    *extensions += 1;
    if *extensions <= MAX_AUTO_EXTENSIONS {
        MaxIter::Continue
    } else {
        MaxIter::Stop
    }
}

/// Go `cli.Run`.
///
/// `event_hooks` is this staged port's stand-in for the App fan-out the Go
/// `--on-event` hooks subscribe to (`cmd/root/run_event_hooks.go`): it is
/// called for every event before the runner handles it.
#[allow(clippy::too_many_arguments)] // Go's 7 + the staged event_hooks observer
pub async fn run<R: Runtime + SessionCommandLookup + ?Sized>(
    ctx: &Context,
    out: &mut Printer<'_>,
    cfg: &Config,
    rt: &R,
    sess: SharedSession,
    user_messages: &[String],
    input: Input<'_>,
    event_hooks: Option<&(dyn Fn(&Event) + '_)>,
) -> Result<(), RunError> {
    let ctx = ctx.child();
    sess.write().unwrap().set_title("Running agent");
    let Input { reader, is_tty } = input;

    // Go keeps the --last answer across turns (reset per turn inside
    // one_loop) and prints it once, at the very end.
    let mut last = LastResponse::default();

    let read_stdin = user_messages.len() == 1 && user_messages[0] == "-";
    if read_stdin || (user_messages.is_empty() && !is_tty) {
        let mut buf = String::new();
        reader
            .read_to_string(&mut buf)
            .map_err(|e| RunError::Usage(format!("failed to read from stdin: {e}")))?;
        if buf.trim().is_empty() {
            return Err(RunError::Usage(if read_stdin {
                r#"no message received on stdin: with "-" the prompt is read from stdin, e.g. echo "Hello" | ruagent run <agent> -"#.into()
            } else {
                r#"no message provided and stdin is not a terminal: pass a message (ruagent run <agent> "<message>"), pipe one on stdin, or run from an interactive terminal"#.into()
            }));
        }
        one_loop(
            &ctx,
            out,
            cfg,
            rt,
            &sess,
            &buf,
            reader,
            &mut last,
            event_hooks,
        )
        .await?;
    } else if !user_messages.is_empty() {
        for msg in user_messages {
            one_loop(
                &ctx,
                out,
                cfg,
                rt,
                &sess,
                msg,
                reader,
                &mut last,
                event_hooks,
            )
            .await?;
        }
    } else {
        // Go: --last has no interactive loop to attach to.
        if cfg.last {
            return Err(RunError::Usage(
                "--last requires a message argument or piped input".into(),
            ));
        }
        out.print_welcome_message(&cfg.app_name);
        let mut first = true;
        loop {
            if !first {
                out.println("");
                out.println("");
            }
            out.print("> ");
            first = false;
            let Some(line) = printer::read_line(reader) else {
                break;
            };
            one_loop(
                &ctx,
                out,
                cfg,
                rt,
                &sess,
                &line,
                reader,
                &mut last,
                event_hooks,
            )
            .await?;
        }
    }

    if cfg.last {
        // Go checks ctx.Err() before printing; a cancelled run has no answer.
        if ctx.is_cancelled() {
            return Err(RunError::Runtime("context canceled".into()));
        }
        return last
            .print(out.writer(), cfg.output_json)
            .map_err(RunError::Runtime);
    }
    Ok(())
}

/// One user turn (Go `oneLoop`). The parameter list mirrors Go's, which
/// passes each dependency separately; grouping them would obscure the port.
#[allow(clippy::too_many_arguments)] // Go's 7 + the staged event_hooks observer + the --last tracker
async fn one_loop<R: Runtime + SessionCommandLookup + ?Sized>(
    ctx: &Context,
    out: &mut Printer<'_>,
    cfg: &Config,
    rt: &R,
    sess: &SharedSession,
    text: &str,
    reader: &mut dyn BufRead,
    last: &mut LastResponse,
    event_hooks: Option<&(dyn Fn(&Event) + '_)>,
) -> Result<(), RunError> {
    let user_input = text.trim();
    if user_input.is_empty() {
        return Ok(());
    }

    // Go oneLoop: resolve /commands and /attach before the turn runs.
    let (user_msg, attached_path) = match prepare::prepare_session_user_message(
        ctx,
        rt,
        Some(sess),
        user_input,
        &cfg.attachment_path,
    ) {
        Ok(prepared) => prepared,
        Err(e) => return Err(RunError::Runtime(format!("failed to prepare message: {e}"))),
    };
    let Some(user_msg) = user_msg else {
        // Agent-only command with no content - agent switched but no message
        // to send.
        return Ok(());
    };

    if cfg.last {
        // Reset per turn: only the final turn's answer prints (Go
        // TestRunLastOnlyPrintsFinalTurn).
        *last = LastResponse::new(sess.read().unwrap().id.clone());
    }
    {
        let mut session = sess.write().unwrap();
        session.add_message(user_msg);
        session.add_attached_file(&attached_path);
    }

    let run_ctx = ctx.child();
    let mut events = rt.run_stream(&run_ctx, sess.clone());
    let mut extensions = 0;
    let mut last_err: Option<String> = None;

    if cfg.output_json || cfg.last {
        while let Some(event) = events.recv().await {
            // Go: the App fan-out delivers every event to the --on-event
            // hooks before the UI handles it.
            if let Some(hooks) = event_hooks {
                hooks(&event);
            }
            if cfg.last {
                last.observe(&event);
            }
            match &event {
                // JSON mode has no user at stdin: reject unconditionally.
                Event::ToolCallConfirmation { .. } => {
                    rt.resume(&run_ctx, ResumeRequest::reject(""))
                }
                Event::ElicitationRequest { elicitation_id, .. } => {
                    let _ = rt.resume_elicitation(
                        &run_ctx,
                        ElicitationAction::Decline,
                        Default::default(),
                        Some(elicitation_id),
                    );
                }
                Event::MaxIterationsReached { .. } => {
                    match handle_max_iterations_auto_approve(cfg.auto_approve, &mut extensions) {
                        MaxIter::Continue => rt.resume(&run_ctx, ResumeRequest::approve()),
                        _ => {
                            rt.resume(&run_ctx, ResumeRequest::reject(""));
                            if cfg.last {
                                return Err(RunError::Runtime(
                                    "agent produced no final answer: max iterations reached".into(),
                                ));
                            }
                            return Ok(());
                        }
                    }
                }
                Event::Error { error, .. } => return Err(RunError::Runtime(error.clone())),
                _ => {}
            }
            if cfg.last {
                continue;
            }
            let line =
                serde_json::to_string(&event).map_err(|e| RunError::Runtime(e.to_string()))?;
            out.println(&line);
        }
        if cfg.last {
            return last.validate().map_err(RunError::Runtime);
        }
        return Ok(());
    }

    let mut first = true;
    let mut last_agent = rt.current_agent_name(ctx);
    let mut last_confirmed_id = String::new();
    let mut printing_reasoning = false;
    while let Some(event) = events.recv().await {
        // Go: the App fan-out delivers every event to the --on-event hooks
        // before the UI handles it.
        if let Some(hooks) = event_hooks {
            hooks(&event);
        }
        let agent_name = event.agent_name().to_string();
        if !agent_name.is_empty() && (first || last_agent != agent_name) {
            if !first {
                out.println("");
                printing_reasoning = false;
            }
            out.print_agent_name(&agent_name);
            first = false;
            last_agent = agent_name;
        }
        match event {
            Event::AgentChoice { content, .. } if !content.is_empty() => {
                if printing_reasoning {
                    out.print("\n\n");
                }
                out.print(&content);
                printing_reasoning = false;
            }
            Event::AgentChoiceReasoning { content, .. } if !content.is_empty() => {
                out.print(&content);
                printing_reasoning = true;
            }
            Event::ToolCallConfirmation { tool_call, .. } => {
                printing_reasoning = false;
                let result = out.print_tool_call_with_confirmation(&tool_call, reader);
                if ctx.is_cancelled() {
                    continue;
                }
                last_confirmed_id = tool_call.id.clone();
                match result {
                    Confirmation::Approve => rt.resume(&run_ctx, ResumeRequest::approve()),
                    Confirmation::ApproveBalanced => {
                        sess.write()
                            .unwrap()
                            .set_safety_policy(SafetyPolicy::Balanced);
                        rt.resume(&run_ctx, ResumeRequest::approve_balanced());
                    }
                    Confirmation::ApproveSession => {
                        sess.write()
                            .unwrap()
                            .set_safety_policy(SafetyPolicy::Autonomous);
                        rt.resume(&run_ctx, ResumeRequest::approve_autonomous());
                    }
                    Confirmation::Reject => {
                        rt.resume(&run_ctx, ResumeRequest::reject(""));
                        last_confirmed_id.clear();
                    }
                    Confirmation::Abort => {
                        run_ctx.cancel.cancel();
                        continue;
                    }
                }
            }
            Event::ToolCall { tool_call, .. } => {
                if cfg.hide_tool_calls {
                    continue;
                }
                if tool_call.id != last_confirmed_id {
                    out.print_tool_call(&tool_call);
                    printing_reasoning = false;
                }
            }
            Event::ToolCallResponse {
                tool_call_id,
                tool_definition,
                response,
                ..
            } => {
                if cfg.hide_tool_calls {
                    continue;
                }
                out.print_tool_call_response(&tool_definition.name, &response);
                printing_reasoning = false;
                if tool_call_id == last_confirmed_id {
                    last_confirmed_id.clear();
                }
            }
            Event::Warning { message, .. } => {
                out.print_warning(&message);
                printing_reasoning = false;
            }
            Event::Error { error, .. } => {
                // Ctrl+C cancellations are not errors.
                if error.to_lowercase().contains("context cancel") && ctx.is_cancelled() {
                    last_err = None;
                } else {
                    last_err = Some(error);
                }
            }
            Event::MaxIterationsReached { max_iterations } => {
                match handle_max_iterations_auto_approve(cfg.auto_approve, &mut extensions) {
                    MaxIter::Continue => rt.resume(&run_ctx, ResumeRequest::approve()),
                    MaxIter::Stop => {
                        rt.resume(&run_ctx, ResumeRequest::reject(""));
                        return Ok(());
                    }
                    MaxIter::Prompt => {
                        printing_reasoning = false;
                        match out.prompt_max_iterations_continue(max_iterations, reader) {
                            Confirmation::Approve => rt.resume(&run_ctx, ResumeRequest::approve()),
                            _ => rt.resume(&run_ctx, ResumeRequest::reject("")),
                        }
                    }
                }
            }
            Event::ElicitationRequest {
                elicitation_id,
                message,
                ..
            } => {
                // No form support outside the TUI (Go also declines unless the
                // request is an OAuth authorization, which is not ported yet).
                tracing::warn!(%message, "Declining elicitation without form support in CLI mode");
                let _ = rt.resume_elicitation(
                    &run_ctx,
                    ElicitationAction::Decline,
                    Default::default(),
                    Some(&elicitation_id),
                );
            }
            _ => {}
        }
    }

    match last_err {
        Some(e) => Err(RunError::Runtime(e)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
