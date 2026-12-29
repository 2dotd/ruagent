//! Port of the pure helpers of docker-agent `pkg/acp/commands.go`
//! (lines 20-48, 67-95): `supportedCommand`, `commandInput`,
//! `availableCommands`, `slashCommand`/`parseSlashCommand`.
//!
//! The dispatch layer (`dispatchCommand`, `isCommand`, `showUsage`,
//! `compactSession`, commands.go:97-238) is ported as [`Agent`] methods;
//! `emitUsage`/`emitAvailableCommands`/`refreshCommands` live in prompt.rs.
//!
//! Dispatch deviation: Go's `Summarize` takes a synchronous `EventSink`
//! callback; the Rust sink is a channel, so the compaction events are
//! consumed concurrently with `summarize` (same per-event handling and
//! cancel-on-first-error).
//!
//! Deviations:
//! - Go's `executableCommand` regexp `!([a-zA-Z0-9_]+\(|`)` is a
//!   hand-rolled scan (no regex dependency).
//! - `availableCommands(ctx, rt)` takes the configured-commands map
//!   directly; Go's map iteration + `slices.Sort` becomes `BTreeMap` key
//!   order (identical output).
//! - `types.Command.DisplayText` (pkg/config/types/commands.go:64) is not
//!   public in `ruagent_config`; it is ported here as a local
//!   [`display_text`] helper — deviation: dedupe once config exposes it.
//! - Go `unicode.IsSpace` ↔ Rust `char::is_whitespace` (same Unicode
//!   White_Space set); the rune width comes from `char::len_utf8` instead
//!   of `utf8.DecodeRuneInString`.
//! - `parseSlashCommand`'s `(slashCommand, bool)` collapses to
//!   `Option<SlashCommand>`.

use std::collections::BTreeMap;

use ruagent_config::types::Command;
use ruagent_core::Context;
use ruagent_runtime::runtime::event::Event;
use ruagent_runtime::runtime::EventSink;

use crate::agent::{Agent, Session};
use crate::outcome::runtime_prompt_error;
use crate::sdk::errors::RequestError;
use crate::sdk::helpers::{text_block, update_agent_message_text};
use crate::sdk::types_gen::{
    AvailableCommand, AvailableCommandInput, ContentBlock, UnstructuredCommandInput,
};

/// Go `executableCommand` (commands.go:20): `!([a-zA-Z0-9_]+\(|`)` —
/// `!` followed either immediately by a backtick, or by at least one
/// `[a-zA-Z0-9_]` byte and `(`.
fn executable_command(instruction: &str) -> bool {
    let bytes = instruction.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'!' {
            continue;
        }
        if bytes.get(i + 1) == Some(&b'`') {
            return true;
        }
        let mut j = i + 1;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        if j > i + 1 && bytes.get(j) == Some(&b'(') {
            return true;
        }
    }
    false
}

/// Go `supportedCommand` (commands.go:22).
pub fn supported_command(cmd: &Command) -> bool {
    cmd.url.is_empty() && !cmd.instruction.contains("${") && !executable_command(&cmd.instruction)
}

/// Go `commandInput` (commands.go:26): the unstructured-hint input form.
pub fn command_input(hint: &str) -> AvailableCommandInput {
    AvailableCommandInput::Unstructured(UnstructuredCommandInput {
        meta: None,
        hint: hint.to_string(),
    })
}

/// Go `types.Command.DisplayText` (pkg/config/types/commands.go:64): the
/// completion-dialog text — Description, else Instruction, else an
/// "Open <url>" / "Switch to <agent>" hint, else "".
pub fn display_text(cmd: &Command) -> String {
    if !cmd.description.is_empty() {
        return cmd.description.clone();
    }
    if !cmd.instruction.is_empty() {
        return cmd.instruction.clone();
    }
    if !cmd.url.is_empty() {
        return format!("Open {}", cmd.url);
    }
    if !cmd.agent.is_empty() {
        return format!("Switch to {}", cmd.agent);
    }
    String::new()
}

/// Go `availableCommands` (commands.go:30) — the builtins plus the
/// filtered configured commands. Go's `rt.CurrentAgentInfo(ctx).Commands`
/// becomes the `configured` argument; `BTreeMap` iteration is in key order,
/// matching Go's `slices.Sort(names)`.
pub fn available_commands(configured: &BTreeMap<String, Command>) -> Vec<AvailableCommand> {
    let mut commands = vec![
        AvailableCommand {
            meta: None,
            name: "compact".into(),
            description: "Summarize and compact session history".into(),
            input: Some(command_input("Optional compaction instructions")),
        },
        AvailableCommand {
            meta: None,
            name: "usage".into(),
            description: "Display current context token usage and session cost".into(),
            // Go leaves the usage builtin's Input nil.
            input: None,
        },
    ];
    for (name, cmd) in configured {
        if name.is_empty()
            || name.contains('/')
            || name.chars().any(char::is_whitespace)
            || name == "new"
            || name == "compact"
            || name == "usage"
            || !supported_command(cmd)
        {
            continue;
        }
        commands.push(AvailableCommand {
            meta: None,
            name: name.clone(),
            description: display_text(cmd),
            input: Some(command_input("Optional arguments")),
        });
    }
    commands
}

/// Go `slashCommand` (commands.go:67).
#[derive(Debug, Clone, PartialEq)]
pub struct SlashCommand {
    pub name: String,
    pub args: String,
    pub attachments: Vec<ContentBlock>,
}

/// Go `parseSlashCommand` (commands.go:74): only interprets directly
/// supplied leading text, never attached resource contents. Collects the
/// leading text blocks, strips the leading `/`, splits the name at the
/// first Unicode whitespace rune (the args keep everything after that
/// rune), and keeps the remaining blocks as attachments.
pub fn parse_slash_command(prompt: &[ContentBlock]) -> Option<SlashCommand> {
    let mut leading = String::new();
    let mut count = 0;
    for block in prompt {
        match block {
            ContentBlock::Text(text) => {
                leading.push_str(&text.text);
                count += 1;
            }
            _ => break,
        }
    }
    let rest = leading.strip_prefix('/')?;
    let (name, args) = match rest.char_indices().find(|(_, c)| c.is_whitespace()) {
        Some((i, c)) => (&rest[..i], &rest[i + c.len_utf8()..]),
        None => (rest, ""),
    };
    Some(SlashCommand {
        name: name.to_string(),
        args: args.to_string(),
        attachments: prompt[count..].to_vec(),
    })
}

/// Go `isCommand` (commands.go:98): the prompt names a builtin or a
/// configured command of the current agent.
pub(crate) fn is_command(ctx: &Context, s: &Session, prompt: &[ContentBlock]) -> bool {
    let Some(parsed) = parse_slash_command(prompt) else {
        return false;
    };
    if matches!(parsed.name.as_str(), "new" | "usage" | "compact") {
        return true;
    }
    s.runtime.as_ref().is_some_and(|rt| {
        rt.current_agent_info(ctx)
            .commands
            .0
            .contains_key(&parsed.name)
    })
}

/// The outcome of Go `dispatchCommand` (commands.go:111): the prompt to
/// run (possibly rewritten), or a command handled without a model turn.
pub(crate) enum Dispatch {
    Prompt(Vec<ContentBlock>),
    Handled,
}

fn invalid_params(msg: String) -> RequestError {
    RequestError::invalid_params(Some(serde_json::json!(msg)))
}

impl Agent {
    /// Go `(*Agent).dispatchCommand` (commands.go:111-157).
    pub(crate) async fn dispatch_command(
        &self,
        ctx: &Context,
        s: &Session,
        prompt: Vec<ContentBlock>,
    ) -> Result<Dispatch, RequestError> {
        let Some(parsed) = parse_slash_command(&prompt) else {
            return Ok(Dispatch::Prompt(prompt));
        };
        let SlashCommand {
            name,
            args,
            attachments,
        } = parsed;
        match name.as_str() {
            "new" => {
                return Err(invalid_params(
                    "/new is not supported; use session/new to start a new conversation".into(),
                ))
            }
            "usage" | "compact" => {
                if !attachments.is_empty() || (name == "usage" && !args.trim().is_empty()) {
                    return Err(invalid_params(format!(
                        "/{name} does not accept attachments or these arguments"
                    )));
                }
                self.refresh_commands(ctx, s).await;
                if name == "usage" {
                    self.show_usage(ctx, s).await?;
                } else {
                    self.compact_session(ctx, s, args.trim()).await?;
                }
                return Ok(Dispatch::Handled);
            }
            _ => {}
        }
        let Some(rt) = s.runtime.as_ref() else {
            return Ok(Dispatch::Prompt(prompt));
        };
        let Some(cmd) = rt.current_agent_info(ctx).commands.0.get(&name).cloned() else {
            return Ok(Dispatch::Prompt(prompt));
        };
        if !supported_command(&cmd) {
            return Err(invalid_params(
                "this command requires URL opening or dynamic expansion, which ACP does not support"
                    .into(),
            ));
        }
        let mut resolved = cmd.instruction.clone();
        if !args.is_empty() {
            if !resolved.is_empty() {
                resolved.push(' ');
            }
            resolved.push_str(&args);
        }
        if !cmd.agent.is_empty() {
            rt.set_current_agent(ctx, &cmd.agent)
                .map_err(|e| invalid_params(format!("cannot switch agent: {e}")))?;
            self.refresh_commands(ctx, s).await;
            self.refresh_configuration(ctx, s).await;
        }
        if resolved.is_empty() && attachments.is_empty() {
            return Ok(Dispatch::Handled);
        }
        let mut result = Vec::with_capacity(1 + attachments.len());
        if !resolved.is_empty() {
            result.push(text_block(resolved));
        }
        result.extend(attachments);
        Ok(Dispatch::Prompt(result))
    }

    /// Go `(*Agent).showUsage` (commands.go:159-173).
    async fn show_usage(&self, ctx: &Context, s: &Session) -> Result<(), RequestError> {
        let agent_name = s
            .runtime
            .as_ref()
            .map(|rt| rt.current_agent_name(ctx))
            .unwrap_or_default();
        let usage = {
            let sess = s.shared_session.read().unwrap();
            s.usage.lock().unwrap().current_usage(&sess, &agent_name)
        };
        self.emit_usage(ctx, &s.id, &usage).await?;
        let capacity = if usage.context_limit > 0 {
            format!("last reported limit {}", usage.context_limit)
        } else {
            "context limit unknown".to_string()
        };
        self.send_update(
            ctx,
            &s.id,
            update_agent_message_text(format!(
                "Current context: {} tokens ({capacity}). Session cost: ${:.6} USD.",
                usage.context_length, usage.cost
            )),
        )
        .await
    }

    /// Go `(*Agent).compactSession` (commands.go:186-238).
    async fn compact_session(
        &self,
        ctx: &Context,
        s: &Session,
        instruction: &str,
    ) -> Result<(), RequestError> {
        let Some(rt) = s.runtime.clone() else {
            return Ok(());
        };
        let compact_ctx = ctx.child();
        let root_id = s.shared_session.read().unwrap().id.clone();
        let (sink, mut events) = EventSink::channel();
        let summarize = {
            let ctx = compact_ctx.clone();
            let shared = s.shared_session.clone();
            let instruction = instruction.to_string();
            async move {
                rt.summarize(&ctx, &shared, &instruction, &sink).await;
                drop(sink);
            }
        };
        let consume = async {
            let mut result: Result<(), RequestError> = Ok(());
            let mut outcome = "skipped".to_string();
            while let Some(event) = events.recv().await {
                let usage = match &event {
                    Event::TokenUsage { .. } => {
                        let sess = s.shared_session.read().unwrap();
                        s.usage.lock().unwrap().record_usage(&event, Some(&sess))
                    }
                    _ => None,
                };
                if result.is_err() || compact_ctx.is_cancelled() {
                    continue;
                }
                // Untagged events are root-scoped by convention.
                let scoped = match &event {
                    Event::Error { session_id, .. }
                    | Event::Warning { session_id, .. }
                    | Event::TokenUsage { session_id, .. }
                    | Event::SessionCompaction { session_id, .. } => session_id.as_str(),
                    _ => "",
                };
                if !scoped.is_empty() && scoped != root_id {
                    continue;
                }
                let step = match &event {
                    Event::Error { error, .. } => {
                        Err(runtime_prompt_error(&root_id, "compaction_failed", error))
                    }
                    Event::SessionCompaction {
                        status, outcome: o, ..
                    } => {
                        if status == "completed" {
                            outcome = o.clone();
                        }
                        Ok(())
                    }
                    Event::TokenUsage { .. } => match &usage {
                        Some(usage) => self.emit_usage(&compact_ctx, &s.id, usage).await,
                        None => Ok(()),
                    },
                    Event::Warning { message, .. } => {
                        self.send_update(
                            &compact_ctx,
                            &s.id,
                            update_agent_message_text(format!("Warning: {message}")),
                        )
                        .await
                    }
                    _ => Ok(()),
                };
                if step.is_err() {
                    result = step;
                    compact_ctx.cancel.cancel();
                }
            }
            (result, outcome)
        };
        let ((), (result, outcome)) = tokio::join!(summarize, consume);
        result?;
        if ctx.is_cancelled() {
            return Err(crate::prompt::cancel_error());
        }
        let message = match outcome.as_str() {
            "applied" | "" => "Session history compacted.",
            "failed" => {
                return Err(runtime_prompt_error(
                    &root_id,
                    "compaction_failed",
                    "Session compaction failed",
                ))
            }
            _ => "Compaction skipped.",
        };
        self.send_update(ctx, &s.id, update_agent_message_text(message))
            .await
    }
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod commands_tests;
