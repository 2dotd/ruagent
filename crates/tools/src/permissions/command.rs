//! Port of `pkg/permissions/command.go`: shell-command prefix grants must not
//! cover chained/redirected commands.

use super::{parse_pattern, Args};
use crate::support::safety::{command_arg, contains_shell_metacharacter, is_command_tool};

/// Go `CommandAllowCoversCall`.
pub fn command_allow_covers_call(
    tool_name: &str,
    allow_patterns: &[String],
    args: Option<&Args>,
) -> bool {
    let Some(cmd) = command_arg(args) else {
        return false;
    };
    if contains_shell_metacharacter(&cmd) {
        return false;
    }
    allow_patterns
        .iter()
        .any(|p| command_grant_matches(tool_name, p, &cmd))
}

fn command_grant_matches(tool_name: &str, pattern: &str, cmd: &str) -> bool {
    if pattern == tool_name {
        return true;
    }
    let Some(cond) = pattern.strip_prefix(&format!("{tool_name}:cmd=")) else {
        return false;
    };
    let (literal, had_star) = match cond.strip_suffix('*') {
        Some(l) => (l, true),
        None => (cond, false),
    };
    if literal.contains(['*', '?', '[', '\\', ':']) {
        return false;
    }
    let c = cmd.to_lowercase();
    let p = literal.to_lowercase();
    if !had_star {
        return c == p;
    }
    match c.strip_prefix(&p) {
        Some(rest) => rest.is_empty() || rest.starts_with([' ', '\t']),
        None => false,
    }
}

/// Go `commandAllowMatches`: a `cmd=prefix*` allow on a command tool covers
/// only simple commands whose first word is the prefix.
pub(crate) fn command_allow_matches(tool_name: &str, pattern: &str, args: Option<&Args>) -> bool {
    if !is_command_tool(tool_name) {
        return true;
    }
    let (_, arg_patterns) = parse_pattern(pattern);
    let Some(cmd_pattern) = arg_patterns.get("cmd") else {
        return true;
    };
    let Some(literal) = cmd_pattern.strip_suffix('*') else {
        return true;
    };
    if literal.is_empty() || literal.contains(['*', '?', '[', '\\']) {
        return true;
    }
    let Some(cmd) = command_arg(args) else {
        return false;
    };
    if contains_shell_metacharacter(&cmd) {
        return false;
    }
    let mut quote: Option<char> = None;
    for ch in literal.trim_start_matches([' ', '\t']).chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            // Literal spans past the executable: generic glob semantics apply.
            ' ' | '\t' => return true,
            _ => {}
        }
    }
    if quote.is_some() {
        return false;
    }
    match cmd.to_lowercase().strip_prefix(&literal.to_lowercase()) {
        Some(rest) => rest.is_empty() || rest.starts_with([' ', '\t']),
        None => false,
    }
}
