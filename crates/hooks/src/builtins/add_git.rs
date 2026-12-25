//! Port of `builtins/git.go`, `add_git_status.go`, `add_git_diff.go` and
//! `add_recent_commits.go`.

use anyhow::bail;
use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::handler::env_from_context;
use crate::types::{EventType, Input, InstructionContext, Output};

pub const ADD_GIT_STATUS: &str = "add_git_status";
pub const ADD_GIT_DIFF: &str = "add_git_diff";
pub const ADD_RECENT_COMMITS: &str = "add_recent_commits";

/// Caps captured git output: builtins inject it into every model call.
pub(crate) const MAX_GIT_OUTPUT_BYTES: usize = 4096;
const DEFAULT_RECENT_COMMITS_LIMIT: i64 = 10;

/// Go `gitOutput`: `git -C dir args...`, trimmed and capped, with the
/// hook's resolved env (inherits the process env when none).
pub(crate) async fn git_output(ctx: &Context, dir: &str, args: &[&str]) -> anyhow::Result<String> {
    if dir.is_empty() {
        bail!("empty working directory");
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).kill_on_drop(true);
    cmd.stdin(std::process::Stdio::null());
    if let Some(env) = env_from_context(ctx) {
        cmd.env_clear();
        for e in env {
            if let Some((k, v)) = e.split_once('=') {
                cmd.env(k, v);
            }
        }
    }
    let out = tokio::select! {
        out = cmd.output() => out?,
        _ = ctx.cancelled() => bail!("context canceled"),
    };
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), out.status);
    }
    Ok(cap_git_output(String::from_utf8_lossy(&out.stdout).trim()))
}

pub(crate) fn cap_git_output(s: &str) -> String {
    if s.len() <= MAX_GIT_OUTPUT_BYTES {
        return s.to_string();
    }
    let mut end = MAX_GIT_OUTPUT_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... (truncated)", &s[..end])
}

fn removed(event: EventType, key: &str, content: &str) -> BuiltinResult {
    Ok(Some(Output::instruction_context(
        event,
        InstructionContext {
            key: key.into(),
            removed: true,
            removed_content: content.into(),
            ..Default::default()
        },
    )))
}

/// `git status --short --branch` as turn_start context.
pub(crate) async fn add_git_status(ctx: Context, input: Input, _: Vec<String>) -> BuiltinResult {
    if input.cwd.is_empty() {
        return Ok(None);
    }
    const REMOVED: &str = "Previously reported git status no longer applies.";
    let out = match git_output(&ctx, &input.cwd, &["status", "--short", "--branch"]).await {
        Ok(o) => o,
        Err(e) => {
            tracing::debug!(cwd = %input.cwd, error = %e, "add_git_status: git status failed; skipping");
            return removed(EventType::TURN_START, "core/git-status", REMOVED);
        }
    };
    Ok(Some(Output::instruction_context(
        EventType::TURN_START,
        InstructionContext {
            key: "core/git-status".into(),
            label: "git status".into(),
            content: format!("Current git status:\n\n{out}"),
            changed_content: format!("The current git status is now:\n\n{out}"),
            removed_content: REMOVED.into(),
            ..Default::default()
        },
    )))
}

/// `git diff --stat` (or the full diff with arg `full`) as turn_start context.
pub(crate) async fn add_git_diff(ctx: Context, input: Input, args: Vec<String>) -> BuiltinResult {
    if input.cwd.is_empty() {
        return Ok(None);
    }
    let full = args.first().is_some_and(|a| a == "full");
    let (git_args, header): (&[&str], &str) = if full {
        (&["diff"], "Current working-tree diff:\n\n")
    } else {
        (&["diff", "--stat"], "Current working-tree diff (stat):\n\n")
    };
    const NO_DIFF: &str = "The working tree no longer has a diff.";
    let out = match git_output(&ctx, &input.cwd, git_args).await {
        Ok(o) => o,
        Err(e) => {
            tracing::debug!(cwd = %input.cwd, error = %e, "add_git_diff: git diff failed; skipping");
            return removed(
                EventType::TURN_START,
                "core/git-diff",
                "The previously reported working-tree diff no longer applies.",
            );
        }
    };
    if out.is_empty() {
        return removed(EventType::TURN_START, "core/git-diff", NO_DIFF);
    }
    Ok(Some(Output::instruction_context(
        EventType::TURN_START,
        InstructionContext {
            key: "core/git-diff".into(),
            label: "working-tree diff".into(),
            content: format!("{header}{out}"),
            changed_content: format!("The current working-tree diff is now:\n\n{out}"),
            removed_content: NO_DIFF.into(),
            ..Default::default()
        },
    )))
}

/// `git log --oneline -n N` (default 10, `args[0]` overrides) as session_start context.
pub(crate) async fn add_recent_commits(ctx: Context, input: Input, args: Vec<String>) -> BuiltinResult {
    if input.cwd.is_empty() {
        return Ok(None);
    }
    let mut limit = DEFAULT_RECENT_COMMITS_LIMIT;
    if let Some(a) = args.first() {
        match a.parse::<i64>() {
            Ok(n) if n > 0 => limit = n,
            _ => tracing::debug!(arg = %a, "add_recent_commits: ignoring invalid limit arg"),
        }
    }
    const REMOVED: &str = "Previously reported recent commits no longer apply.";
    let n = limit.to_string();
    let out = match git_output(&ctx, &input.cwd, &["log", "--oneline", "-n", &n]).await {
        Ok(o) if !o.is_empty() => o,
        Ok(_) => return removed(EventType::SESSION_START, "core/recent-commits", REMOVED),
        Err(e) => {
            tracing::debug!(cwd = %input.cwd, error = %e, "add_recent_commits: git log failed; skipping");
            return removed(EventType::SESSION_START, "core/recent-commits", REMOVED);
        }
    };
    Ok(Some(Output::instruction_context(
        EventType::SESSION_START,
        InstructionContext {
            key: "core/recent-commits".into(),
            label: "recent commits".into(),
            content: format!("Recent commits:\n\n{out}"),
            changed_content: format!("The recent commits are now:\n\n{out}"),
            removed_content: REMOVED.into(),
            ..Default::default()
        },
    )))
}
