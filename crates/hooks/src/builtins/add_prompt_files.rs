//! Port of `builtins/add_prompt_files.go` over `platform_ext::promptfiles`.

use ruagent_core::context::Context;
use ruagent_platform_ext::promptfiles;
use sha2::{Digest, Sha256};

use super::BuiltinResult;
use crate::config::{Config, Hook, HOOK_TYPE_BUILTIN};
use crate::types::{EventType, HookSpecificOutput, Input, InstructionContext, Output};

pub const ADD_PROMPT_FILES: &str = "add_prompt_files";
pub use promptfiles::INSTRUCTION_GROUP as PROMPT_FILES_INSTRUCTION_GROUP;

const STRICT_ARG: &str = "--strict";
pub(crate) const DEPTH_ARG_PREFIX: &str = "--depth=";
const INDEX_KEY: &str = "core/prompt-file-index";

/// Go `GuardPromptFiles`: with a prompt_file_guard configured, discovery
/// failures must surface, so add_prompt_files entries gain `--strict`.
pub fn guard_prompt_files(cfg: Option<&Config>) -> Option<Config> {
    let cfg = cfg?;
    let mut guarded = cfg.clone();
    if cfg.prompt_file_guard.is_empty() {
        return Some(guarded);
    }
    let guard = |defs: &mut Vec<Hook>| {
        for h in defs.iter_mut() {
            if h.r#type == HOOK_TYPE_BUILTIN && h.command == ADD_PROMPT_FILES && !h.args.iter().any(|a| a == STRICT_ARG) {
                h.args.push(STRICT_ARG.into());
            }
        }
    };
    guard(&mut guarded.session_start);
    guard(&mut guarded.turn_start);
    Some(guarded)
}

fn output(sources: Vec<InstructionContext>) -> Output {
    Output {
        hook_specific_output: Some(HookSpecificOutput {
            hook_event_name: EventType::TURN_START,
            instruction_context: sources,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn unavailable() -> BuiltinResult {
    Ok(Some(output(vec![InstructionContext {
        group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
        unavailable: true,
        set_marker: true,
        ..Default::default()
    }])))
}

/// Go `parsePromptFileArgs`: names plus the optional nested-scan depth.
pub(crate) fn parse_prompt_file_args(args: &[String]) -> (Vec<String>, i64) {
    let mut names = Vec::new();
    let mut depth = 0;
    for arg in args {
        if arg == STRICT_ARG {
            continue;
        }
        let Some(raw) = arg.strip_prefix(DEPTH_ARG_PREFIX) else {
            names.push(arg.clone());
            continue;
        };
        match raw.parse::<i64>() {
            Ok(n) if n >= 0 => depth = n,
            _ => tracing::warn!(arg, "ignoring invalid add_prompt_files depth"),
        }
    }
    (names, depth)
}

pub(crate) fn prompt_file_key(path: &str) -> String {
    format!("core/prompt-file-{}", hex::encode(Sha256::digest(path.as_bytes())))
}

/// Reads each named prompt file into independently diffable context; with
/// `--depth=N` also lists nested copies by path.
pub(crate) fn add_prompt_files(ctx: &Context, input: &Input, args: &[String]) -> BuiltinResult {
    if input.cwd.is_empty() || args.is_empty() {
        return Ok(None);
    }
    let strict = args.iter().any(|a| a == STRICT_ARG);
    let (names, depth) = parse_prompt_file_args(args);
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_default();
    let kit = std::env::var(promptfiles::KIT_DIR_ENV).unwrap_or_default();
    let mut sources = Vec::new();
    let mut loaded = Vec::new();
    for name in &names {
        // Like Go, partial matches survive a non-strict discovery error.
        let (paths, err) = promptfiles::paths_with_error(&input.cwd, &home, &kit, name);
        if let Some(e) = err {
            if strict {
                tracing::warn!(error = %e, "discovering prompt files");
                return unavailable();
            }
            tracing::debug!(error = %e, "discovering prompt files");
        }
        for path in paths {
            let content = match std::fs::read_to_string(&path) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(path, error = %e, "reading prompt file");
                    return unavailable();
                }
            };
            let rendered = format!("Instructions from: {path}\n{content}");
            sources.push(InstructionContext {
                key: prompt_file_key(&path),
                path: path.clone(),
                group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
                label: format!("instructions from {path}"),
                changed_content: format!("The instructions from {path} have changed and replace the previous instructions from that file.\n\n{rendered}"),
                removed_content: format!("The previously loaded instructions from {path} no longer apply."),
                content: rendered,
                ..Default::default()
            });
            loaded.push(path);
        }
    }
    let note = promptfiles::index(ctx, &input.cwd, &names, depth, &loaded);
    if !note.is_empty() {
        let cwd = &input.cwd;
        sources.push(InstructionContext {
            key: INDEX_KEY.into(),
            group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
            label: format!("prompt files below {cwd}"),
            changed_content: format!("The list of prompt files below {cwd} has changed and replaces the previous list.\n\n{note}"),
            removed_content: format!("No prompt files remain below {cwd}; the previously listed ones no longer apply."),
            content: note,
            ..Default::default()
        });
    }
    match sources.first_mut() {
        Some(first) => first.complete_group = true,
        None => sources.push(InstructionContext {
            group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
            complete_group: true,
            set_marker: true,
            ..Default::default()
        }),
    }
    Ok(Some(output(sources)))
}
