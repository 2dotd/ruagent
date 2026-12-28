//! Go `pkg/cli/runner.go`'s message-preparation half: slash-command
//! resolution + `/attach` handling (`PrepareSessionUserMessage`,
//! `ParseAttachCommand`, `CreateUserMessageWithAttachment`) plus the
//! command-lookup/resolve core of `pkg/runtime/commands.go`
//! (`LookupSessionCommand`, `ResolveSessionCommand`, `tokenize`), which
//! `crates/runtime` has not ported yet.
//!
//! Deviations (staged):
//! - Go evaluates `${...}` instruction expressions with a JS engine
//!   (`jscommands` → `pkg/js`, registered in `cli.Run`); `pkg/js` is not
//!   ported, so only positional `${args[N]}` placeholders expand here and
//!   every other `${...}` stays verbatim — Go's no-evaluator degradation
//!   (commands.go:284-287), warning included.
//! - `!tool(...)` command execution (commands.go:424-450) awaits the
//!   runtime's tool machinery; those patterns stay verbatim.
//! - [`SessionCommandLookup`] stands in for Go's `sessionCommandLookup`
//!   interface assertion + `CurrentAgentInfo.Commands` until
//!   `crates/runtime` ports `commands.go`.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use ruagent_config::types::{Command, Commands};
use ruagent_core::chat::{
    detect_mime_type, is_supported_mime_type, is_text_file, process_attachment_with_metadata,
    read_file_for_inline, MessageFile, MessagePart, MessagePartType, MAX_INLINE_FILE_SIZE,
};
use ruagent_core::Context;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::{Message, SharedSession};

/// Go `argsPlaceholderRegex` (commands.go:76): matches `${args...}` —
/// `${args}`, `${args[N]}`, `${args.join(...)}`, `${args.length}`, …
static ARGS_PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{args[^}]*\}").expect("valid regex"));

/// Go's command-table source in `LookupSessionCommand`
/// (commands.go:216-235): with `sess`, the commands of the agent the
/// session's next request starts on (Go `sessionCommandLookup.
/// SessionAgentCommands`); without, the current agent's commands (Go
/// `CurrentAgentInfo(ctx).Commands` — that field lands on `CurrentAgentInfo`
/// when `crates/runtime` ports `commands.go`, and this seam is then replaced
/// by the canonical method).
pub trait SessionCommandLookup {
    fn session_agent_commands(&self, ctx: &Context, sess: Option<&SharedSession>) -> Commands;
}

/// Until `crates/runtime` ports `commands.go`, the seam lives here (orphan
/// rule: local trait, foreign type).
impl SessionCommandLookup for LocalRuntime {
    fn session_agent_commands(&self, _ctx: &Context, sess: Option<&SharedSession>) -> Commands {
        // Go `requestAgent` (commands.go:115): the session's pinned agent,
        // else the runtime's current agent — `resolve_session_agent` already
        // falls back to the current agent when nothing is pinned.
        match sess {
            Some(sess) => self.resolve_session_agent(sess).commands().clone(),
            None => self.current_agent().commands().clone(),
        }
    }
}

/// Go `LookupSessionCommand` (commands.go:216): the remote runtime does not
/// implement `sessionCommandLookup` (its agents live on the server), so the
/// command table falls back to `CurrentAgentInfo(ctx).Commands` — which
/// `RemoteRuntime` fills from the server's agent config.
impl SessionCommandLookup for ruagent_server::remote::RemoteRuntime {
    fn session_agent_commands(&self, ctx: &Context, _sess: Option<&SharedSession>) -> Commands {
        self.current_agent_info(ctx).commands
    }
}

/// Go `PrepareSessionUserMessage` (runner.go:407): resolves any `/command`
/// to its prompt text BEFORE switching agents (so the lookup sees the
/// original agent's command table), switches the active agent when the
/// command targets one, then parses `/attach` lines. Returns the prepared
/// message (`None` for an agent-only command with no content) plus the
/// absolute path of the file actually attached (empty when none), or the
/// agent-switch error. Callers pass the attached path to
/// `Session::add_attached_file` so sub-agents inherit the file context.
pub fn prepare_session_user_message<R>(
    ctx: &Context,
    rt: &R,
    sess: Option<&SharedSession>,
    user_input: &str,
    global_attach_path: &str,
) -> Result<(Option<Message>, String), anyhow::Error>
where
    R: Runtime + SessionCommandLookup + ?Sized,
{
    // Resolve any /command to its prompt text BEFORE switching agents.
    // This ensures the command is looked up in the original agent's command
    // table.
    let resolved_content = resolve_session_command(ctx, rt, sess, user_input);

    // Switch the active agent if the /command targets a sub-agent.
    // This must happen before the message is added to the session so the
    // next runtime turn runs on the right agent.
    if let Some((cmd, _)) = lookup_session_command(ctx, rt, sess, user_input) {
        if !cmd.agent.is_empty() {
            if let Err(e) = rt.set_current_agent(ctx, &cmd.agent) {
                tracing::warn!(agent = %cmd.agent, error = %e, "Failed to switch agent for /command");
                return Err(anyhow::anyhow!("switch agent {:?}: {e}", cmd.agent));
            }
            // Agent-only command with no trailing args: switch but send no message.
            if resolved_content.is_empty() {
                return Ok((None, String::new()));
            }
        }
    }

    // Parse for /attach commands in the message.
    let (message_text, attach_path) = parse_attach_command(&resolved_content);

    // Use either the per-message attachment or the global one (Go cmp.Or).
    let final_attach_path = if attach_path.is_empty() {
        global_attach_path.to_string()
    } else {
        attach_path
    };

    let (msg, attached_path) =
        create_user_message_with_attachment(ctx, &message_text, &final_attach_path);
    Ok((Some(msg), attached_path))
}

/// Go `PrepareUserMessage` (runner.go:400): the nil-session wrapper.
pub fn prepare_user_message<R>(
    ctx: &Context,
    rt: &R,
    user_input: &str,
    global_attach_path: &str,
) -> Result<(Option<Message>, String), anyhow::Error>
where
    R: Runtime + SessionCommandLookup + ?Sized,
{
    prepare_session_user_message(ctx, rt, None, user_input, global_attach_path)
}

/// Go `LookupSessionCommand` (commands.go:216): parses `user_input` as a
/// `/command` invocation; returns the matched command plus the input after
/// it. `None` when the input doesn't start with `/` or matches no configured
/// command.
pub(crate) fn lookup_session_command<R>(
    ctx: &Context,
    rt: &R,
    sess: Option<&SharedSession>,
    user_input: &str,
) -> Option<(Command, String)>
where
    R: Runtime + SessionCommandLookup + ?Sized,
{
    if !user_input.starts_with('/') {
        return None;
    }

    // Go strings.Cut on the first space: without one, the whole input is the
    // head and the rest is empty.
    let (head, tail) = match user_input.split_once(' ') {
        Some((head, tail)) => (head, tail),
        None => (user_input, ""),
    };
    let command_name = &head[1..];

    let commands = rt.session_agent_commands(ctx, sess);
    commands
        .0
        .get(command_name)
        .cloned()
        .map(|command| (command, tail.to_string()))
}

/// Go `ResolveSessionCommand` (commands.go:259), minus `!tool(...)` execution
/// and full `${...}` JS evaluation (module header): positional `${args[N]}`
/// expands locally; an unmatched command echoes the input; agent-only
/// commands forward the trailing args verbatim; trailing text is appended
/// when the instruction uses no `${args...}` placeholder.
pub(crate) fn resolve_session_command<R>(
    ctx: &Context,
    rt: &R,
    sess: Option<&SharedSession>,
    user_input: &str,
) -> String
where
    R: Runtime + SessionCommandLookup + ?Sized,
{
    let Some((command, rest)) = lookup_session_command(ctx, rt, sess, user_input) else {
        return user_input.to_string();
    };

    let instruction = &command.instruction;

    // Agent-only commands (no instruction): forward the trailing args
    // verbatim so the target sub-agent receives the user's original prompt.
    if instruction.is_empty() {
        return rest;
    }

    let args = tokenize(&rest);

    // ${...} expressions run before !tool commands in Go (so tool output is
    // never evaluated as JS); only the positional form expands here.
    let resolved = expand_args_placeholders(instruction, &args);

    // Go's no-evaluator degradation (commands.go:284-287): warn when a
    // ${...} expression could not be evaluated. The port keeps that signal
    // for the non-positional forms that remain after expansion.
    if resolved.contains("${") {
        tracing::warn!(
            "No JS evaluator ported; ${{...}} expressions left unexpanded (only positional ${{args[N]}} expands)"
        );
    }

    // Append remaining text if no placeholders were used. Go tests the
    // ORIGINAL instruction for ${args...} placeholders.
    if !rest.is_empty() && !ARGS_PLACEHOLDER.is_match(instruction) {
        format!("{resolved} {rest}")
    } else {
        resolved
    }
}

/// Go `tokenize` (commands.go:307): splits on unquoted spaces; matching
/// `"`/`'` quotes are stripped from the tokens.
pub(crate) fn tokenize(input: &str) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }

    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote_char: Option<char> = None;

    for r in input.chars() {
        match quote_char {
            None => match r {
                '"' | '\'' => quote_char = Some(r),
                ' ' => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(r),
            },
            Some(quote) => {
                if r == quote {
                    quote_char = None;
                } else {
                    current.push(r);
                }
            }
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Expands positional `${args[N]}` placeholders (module header: why this is
/// not a full JS evaluator). Out-of-range indices expand to "" (goja would
/// yield "undefined"); any other `${args...}` form stays verbatim.
fn expand_args_placeholders(instruction: &str, args: &[String]) -> String {
    if !instruction.contains("${args[") {
        return instruction.to_string();
    }
    let mut out = String::with_capacity(instruction.len());
    let mut rest = instruction;
    while let Some(start) = rest.find("${args[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "${args[".len()..];
        let Some(close) = after.find('}') else {
            // Unclosed placeholder: keep from the placeholder on verbatim.
            out.push_str(&rest[start..]);
            return out;
        };
        let inside = &after[..close];
        match inside.strip_suffix(']') {
            Some(index) if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) => {
                let index: usize = index.parse().unwrap();
                out.push_str(args.get(index).map(String::as_str).unwrap_or(""));
            }
            // Not the positional form (`${args.join(...)}`, …): verbatim.
            _ => {
                out.push_str("${args[");
                out.push_str(inside);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Go `ParseAttachCommand` (runner.go:436): pulls `/attach <path>` tokens
/// out of each line, keeping the surrounding text; later lines overwrite the
/// path. Returns the rebuilt message text (trimmed) and the attach path
/// (empty when none).
pub fn parse_attach_command(user_input: &str) -> (String, String) {
    let mut message_lines: Vec<String> = Vec::new();
    let mut attach_path = String::new();

    for line in user_input.split('\n') {
        // Look for /attach anywhere in the line.
        if let Some(attach_index) = line.find("/attach ") {
            // The part before /attach.
            let before_attach = &line[..attach_index];

            // The part after "/attach " (8 chars).
            let after_attach_start = attach_index + "/attach ".len();
            if after_attach_start < line.len() {
                // Split on spaces: file path (first token) + remaining text.
                let tokens: Vec<&str> = line[after_attach_start..].split_whitespace().collect();
                if let Some((first, rest_tokens)) = tokens.split_first() {
                    attach_path = first.to_string();

                    // Reconstruct the line with /attach and file path removed.
                    let remaining_text = if !rest_tokens.is_empty() {
                        rest_tokens.join(" ")
                    } else {
                        String::new()
                    };

                    // Combine the text before /attach and any text after the
                    // file path.
                    let mut parts: Vec<String> = Vec::new();
                    if !before_attach.trim().is_empty() {
                        parts.push(before_attach.trim().to_string());
                    }
                    if !remaining_text.is_empty() {
                        parts.push(remaining_text);
                    }
                    let reconstructed_line = parts.join(" ");
                    if !reconstructed_line.is_empty() {
                        message_lines.push(reconstructed_line);
                    }
                }
            }
        } else {
            // Keep lines without /attach commands.
            message_lines.push(line.to_string());
        }
    }

    // Join the message lines back together.
    let message_text = message_lines.join("\n").trim().to_string();
    (message_text, attach_path)
}

/// Go `CreateUserMessageWithAttachment` (runner.go:497): builds the user
/// message with the optional file attachment inlined. All attachment
/// processing (MIME detection, image resize, text inlining) is delegated to
/// [`process_attachment_with_metadata`], which runs once at
/// message-assembly time.
///
/// Returns the prepared message and the absolute path of the file actually
/// attached; the path is empty when no attachment was produced (no path
/// supplied, file unreadable, type unsupported, file too large to inline,
/// …). Callers record successful attachments via
/// `Session::add_attached_file` so sub-agents inherit the file context.
pub fn create_user_message_with_attachment(
    _ctx: &Context,
    user_content: &str,
    attachment_path: &str,
) -> (Message, String) {
    // noAttachment returns the message without any attachment.
    let no_attachment = || Message::user(user_content);

    if attachment_path.is_empty() {
        return (no_attachment(), String::new());
    }

    let Some(abs_path) = absolute_path(attachment_path) else {
        // Go filepath.Abs failure (Getwd).
        tracing::warn!(
            path = attachment_path,
            "Failed to get absolute path for attachment"
        );
        return (no_attachment(), String::new());
    };

    let meta = match std::fs::metadata(&abs_path) {
        Err(e) => {
            tracing::warn!(path = %abs_path, error = %e, "Attachment file not accessible");
            return (no_attachment(), String::new());
        }
        Ok(meta) => meta,
    };

    // Ensure we have some text content when attaching a file (Go cmp.Or).
    let text_content = {
        let trimmed = user_content.trim();
        if trimmed.is_empty() {
            "Please analyze this attached file."
        } else {
            trimmed
        }
    };

    let mut multi_content = vec![text_part(text_content)];

    if is_text_file(&abs_path) {
        // Text files are inlined directly as text content.
        if meta.len() > MAX_INLINE_FILE_SIZE as u64 {
            tracing::warn!(
                path = %abs_path,
                size = meta.len(),
                "Attachment text file too large to inline"
            );
            return (no_attachment(), String::new());
        }
        match read_file_for_inline(&abs_path) {
            Err(e) => {
                tracing::warn!(path = %abs_path, error = %e, "Failed to read attachment file");
                return (no_attachment(), String::new());
            }
            Ok(content) => multi_content.push(text_part(&content)),
        }
    } else {
        // Binary files (images, PDFs, etc.) — delegate to
        // process_attachment_with_metadata.
        let mime_type = detect_mime_type(&abs_path);
        if !is_supported_mime_type(&mime_type) {
            tracing::warn!(path = %abs_path, "Unsupported attachment file type");
            return (no_attachment(), String::new());
        }
        let file_part = MessagePart {
            kind: Some(MessagePartType::File),
            text: String::new(),
            image_url: None,
            file: Some(MessageFile {
                path: abs_path.clone(),
                ..MessageFile::default()
            }),
            document: None,
        };
        match process_attachment_with_metadata(&file_part) {
            Err(e) => {
                tracing::warn!(path = %abs_path, error = %e, "Failed to process attachment");
                return (no_attachment(), String::new());
            }
            Ok((doc, _)) => multi_content.push(MessagePart {
                kind: Some(MessagePartType::Document),
                text: String::new(),
                image_url: None,
                file: None,
                document: Some(doc),
            }),
        }
    }

    let mut msg = Message::user(text_content);
    msg.message.multi_content = multi_content;
    (msg, abs_path)
}

/// Go `chat.MessagePart{Type: MessagePartTypeText, Text: …}`.
fn text_part(text: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        image_url: None,
        file: None,
        document: None,
    }
}

/// Go `filepath.Abs` (runner.go:507): absolute paths pass through (cleaned),
/// relative ones join the cwd; then `Clean` either way. `None` only when the
/// cwd is unavailable.
fn absolute_path(path: &str) -> Option<String> {
    let p = Path::new(path);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(p)
    };
    Some(
        ruagent_support::paths::clean(joined)
            .to_string_lossy()
            .into_owned(),
    )
}
