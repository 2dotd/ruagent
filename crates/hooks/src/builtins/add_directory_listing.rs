//! Port of `builtins/add_directory_listing.go`.

use std::fmt::Write as _;

use ruagent_core::context::Context;

use super::BuiltinResult;
use crate::types::{EventType, Input, InstructionContext, Output};

pub const ADD_DIRECTORY_LISTING: &str = "add_directory_listing";

/// Caps the listed top-level entries so a huge root cannot dominate prompts.
const MAX_DIRECTORY_ENTRIES: usize = 100;
const KEY: &str = "core/directory-listing";
const REMOVED: &str = "The working directory no longer has visible top-level entries.";

/// Sorted visible top-level entries of the cwd as session_start context.
pub(crate) fn add_directory_listing(_: &Context, input: &Input, _: &[String]) -> BuiltinResult {
    if input.cwd.is_empty() {
        return Ok(None);
    }
    let ctx = |ic: InstructionContext| Ok(Some(Output::instruction_context(EventType::SESSION_START, ic)));
    let entries = match std::fs::read_dir(&input.cwd) {
        Ok(e) => e,
        Err(e) => {
            tracing::debug!(cwd = %input.cwd, error = %e, "add_directory_listing: read dir failed; skipping");
            return ctx(InstructionContext {
                key: KEY.into(),
                unavailable: true,
                ..Default::default()
            });
        }
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let dir = e.file_type().is_ok_and(|t| t.is_dir());
            Some(if dir { name + "/" } else { name })
        })
        .collect();
    if names.is_empty() {
        return ctx(InstructionContext {
            key: KEY.into(),
            removed: true,
            removed_content: REMOVED.into(),
            ..Default::default()
        });
    }
    names.sort();
    let truncated = names.len().saturating_sub(MAX_DIRECTORY_ENTRIES);
    names.truncate(MAX_DIRECTORY_ENTRIES);

    let mut b = format!("Top-level entries in {}:\n\n", input.cwd);
    for n in &names {
        let _ = writeln!(b, "- {n}");
    }
    if truncated > 0 {
        let _ = writeln!(b, "... and {truncated} more");
    }
    let listing = b.trim_end_matches('\n').to_string();
    ctx(InstructionContext {
        key: KEY.into(),
        label: "top-level directory entries".into(),
        changed_content: format!("The working-directory listing is now:\n\n{listing}"),
        content: listing,
        removed_content: REMOVED.into(),
        ..Default::default()
    })
}
