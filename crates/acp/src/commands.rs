//! Port of the pure helpers of docker-agent `pkg/acp/commands.go`
//! (lines 20-48, 67-95): `supportedCommand`, `commandInput`,
//! `availableCommands`, `slashCommand`/`parseSlashCommand`.
//!
//! The dispatch layer (`dispatchCommand`, `isCommand`, `showUsage`,
//! `compactSession`) and the session wiring (`refreshCommands`) stay
//! pending on the Agent/Session/runtime layer. (`emitUsage` and
//! `emitAvailableCommands` landed as `Agent` methods in prompt.rs.)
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
pub(crate) fn is_command(
    ctx: &ruagent_core::Context,
    s: &crate::agent::Session,
    prompt: &[ContentBlock],
) -> bool {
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

#[cfg(test)]
#[path = "commands_tests.rs"]
mod commands_tests;
