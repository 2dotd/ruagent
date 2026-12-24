//! Port of `builtins_test.go`.
//!
//! Go isolates the large-result spill files with `t.Setenv("TMPDIR")`;
//! process-wide env mutation races the parallel Rust test runner, so these
//! tests use per-process session IDs under the real temp dir instead and
//! remove their spill directory on drop.

use std::sync::Arc;

use serde_json::json;

use super::snapshot_test::FakeManager;
use super::support::*;
use crate::builtins::limit_large_tool_results::large_tool_result_dir;
use crate::builtins::*;
use crate::config::{Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND};
use crate::executor::Executor;
use crate::handler::Registry;
use crate::portcullis;
use crate::types::{EventType, Input};

const MAX_TOOL_CALL_RESULT_BYTES: usize = 50 * 1024;
const LARGE_TOOL_CALL_RESULT_TAIL_BYTES: usize = 50 * 1024;

#[test]
fn register_installs_all_builtins() {
    let r = registry();
    for name in [
        ADD_CONTEXT,
        TRANSFORM_JSON,
        ADD_DATE,
        ADD_ENVIRONMENT_INFO,
        ADD_PROMPT_FILES,
        ADD_GIT_STATUS,
        ADD_GIT_DIFF,
        ADD_DIRECTORY_LISTING,
        ADD_USER_INFO,
        ADD_RECENT_COMMITS,
        MAX_ITERATIONS,
        REDACT_SECRETS,
        LIMIT_LARGE_TOOL_RESULTS,
        HTTP_POST,
        UNLOAD,
    ] {
        assert!(r.lookup_builtin(name).is_some(), "builtin {name:?} must be registered");
    }
}

#[tokio::test]
async fn add_date_returns_todays_date() {
    let out = call(&lookup(ADD_DATE), session(""), &[]).await.unwrap().unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::TURN_START,
        "add_date must target turn_start, not session_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    assert_eq!(hso.instruction_context[0].key, "core/date");
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    assert!(hso.instruction_context[0].content.contains(&today));
}

#[tokio::test]
async fn add_environment_info_uses_input_cwd() {
    let cwd = tempfile::tempdir().unwrap();
    let cwd = path_str(cwd.path());
    let out = call(&lookup(ADD_ENVIRONMENT_INFO), session(&cwd), &[]).await.unwrap().unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::SESSION_START,
        "add_environment_info must target session_start, not turn_start"
    );
    assert!(
        hso.additional_context.contains(&cwd),
        "env info must reflect the Input's Cwd, not the process cwd"
    );
}

#[tokio::test]
async fn add_environment_info_no_cwd_is_noop() {
    assert!(call(&lookup(ADD_ENVIRONMENT_INFO), session(""), &[]).await.unwrap().is_none());
    // Go's nil-input call is not representable in Rust.
}

// The add_prompt_files tests run against `support::FsPromptFiles`, a
// minimal stand-in for the unported `pkg/promptfiles`.

#[tokio::test]
async fn add_prompt_files_reads_from_cwd() {
    let dir = tempfile::tempdir().unwrap();
    const BODY: &str = "Project guidelines: prefer Go.";
    write_file(dir.path(), "PROMPT.md", BODY);

    let out = call(&lookup(ADD_PROMPT_FILES), session(&path_str(dir.path())), &["PROMPT.md"])
        .await
        .unwrap()
        .unwrap();
    let hso = out.hook_specific_output.unwrap();
    assert_eq!(
        hso.hook_event_name,
        EventType::TURN_START,
        "add_prompt_files must target turn_start, not session_start"
    );
    assert_eq!(hso.instruction_context.len(), 1);
    let source = &hso.instruction_context[0];
    let path = path_str(&dir.path().join("PROMPT.md"));
    assert!(source.key.contains("core/prompt-file-"));
    assert!(source.complete_group);
    assert!(source.content.contains(&format!("Instructions from: {path}")), "{}", source.content);
    assert!(source.content.contains(BODY));
    assert!(source.changed_content.contains("replace the previous instructions from that file"));
    assert!(source.changed_content.contains(&path));
}

fn nested_prompt_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "PROMPT.md", "root rules");
    let nested = dir.path().join("service");
    std::fs::create_dir(&nested).unwrap();
    write_file(&nested, "PROMPT.md", "service rules");
    dir
}

#[tokio::test]
async fn add_prompt_files_lists_nested_files() {
    let dir = nested_prompt_dir();
    let out = call(
        &lookup(ADD_PROMPT_FILES),
        session(&path_str(dir.path())),
        &["--depth=1", "PROMPT.md"],
    )
    .await
    .unwrap()
    .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 2);
    assert!(ics[0].content.contains("root rules"));
    assert!(ics[0].complete_group);
    assert_eq!(ics[1].key, "core/prompt-file-index");
    assert!(ics[1].content.contains("service/PROMPT.md"), "{}", ics[1].content);
    assert!(!ics[1].content.contains("service rules"), "nested files are listed, not read");
}

#[tokio::test]
async fn add_prompt_files_depth_arg_is_not_a_filename() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "PROMPT.md", "root rules");
    let out = call(
        &lookup(ADD_PROMPT_FILES),
        session(&path_str(dir.path())),
        &["--depth=1", "PROMPT.md"],
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        out.hook_specific_output.unwrap().instruction_context.len(),
        1,
        "only PROMPT.md resolves; --depth=1 is an option and nothing is nested"
    );
}

#[tokio::test]
async fn add_prompt_files_unusable_depth_is_ignored() {
    let dir = nested_prompt_dir();
    let f = lookup(ADD_PROMPT_FILES);
    for arg in ["--depth=-1", "--depth=deep", "--depth="] {
        let out = call(&f, session(&path_str(dir.path())), &[arg, "PROMPT.md"])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.hook_specific_output.unwrap().instruction_context.len(), 1, "{arg}");
    }
}

#[tokio::test]
async fn add_prompt_files_missing_file_is_tolerated() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "OK.md", "still here");
    let f = lookup(ADD_PROMPT_FILES);

    let out = call(&f, session(&path_str(dir.path())), &["MISSING.md", "OK.md"])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].content.contains("still here"));

    let out = call(&f, session(&path_str(dir.path())), &["MISSING.md"])
        .await
        .unwrap()
        .unwrap();
    let ics = out.hook_specific_output.unwrap().instruction_context;
    assert_eq!(ics.len(), 1);
    assert!(ics[0].set_marker);
    assert!(ics[0].complete_group);
}

#[tokio::test]
async fn add_prompt_files_no_args_is_noop() {
    let f = lookup(ADD_PROMPT_FILES);
    let tmp = tempfile::tempdir().unwrap();
    // Go row "nil input" is not representable in Rust.
    let cases: [(&str, Input, &[&str]); 2] = [
        ("empty cwd", session(""), &["PROMPT.md"]),
        ("empty args", session(&path_str(tmp.path())), &[]),
    ];
    for (name, input, args) in cases {
        assert!(call(&f, input, args).await.unwrap().is_none(), "{name}");
    }
}

#[test]
fn apply_agent_defaults_always_injects_large_result_limiter() {
    let cfg = apply_agent_defaults(None, &AgentDefaults::default()).unwrap();
    assert_eq!(cfg.tool_response_transform.len(), 1);
    assert_eq!(cfg.tool_response_transform[0].matcher, "*");
    let hooks = &cfg.tool_response_transform[0].hooks;
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].command, LIMIT_LARGE_TOOL_RESULTS);
    assert_eq!(hooks[0].r#type, HOOK_TYPE_BUILTIN);
    assert_eq!(cfg.session_end.len(), 1);
    assert_eq!(cfg.session_end[0].command, LIMIT_LARGE_TOOL_RESULTS);
}

#[test]
fn apply_agent_defaults_prompt_files_depth() {
    let cfg = apply_agent_defaults(
        None,
        &AgentDefaults {
            add_prompt_files: vec!["PROMPT.md".into()],
            add_prompt_files_depth: 2,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cfg.turn_start.len(), 1);
    assert_eq!(cfg.turn_start[0].args, vec!["--depth=2", "PROMPT.md"]);
}

#[test]
fn apply_agent_defaults_injects_expected_events() {
    let cfg = apply_agent_defaults(
        None,
        &AgentDefaults {
            add_date: true,
            add_environment_info: true,
            add_prompt_files: vec!["PROMPT.md".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(cfg.turn_start.len(), 2, "add_date and add_prompt_files must inject turn_start hooks");
    assert_eq!(cfg.turn_start[0].command, ADD_DATE);
    assert_eq!(cfg.turn_start[0].r#type, HOOK_TYPE_BUILTIN);
    assert_eq!(cfg.turn_start[1].command, ADD_PROMPT_FILES);
    assert_eq!(cfg.turn_start[1].args, vec!["PROMPT.md"]);

    assert_eq!(cfg.session_start.len(), 1, "add_environment_info must inject a session_start hook");
    assert_eq!(cfg.session_start[0].command, ADD_ENVIRONMENT_INFO);

    assert_eq!(cfg.tool_response_transform.len(), 1, "large-result limiter must always be injected");
    assert_eq!(cfg.tool_response_transform[0].hooks.len(), 1);
    assert_eq!(cfg.tool_response_transform[0].hooks[0].command, LIMIT_LARGE_TOOL_RESULTS);
    assert_eq!(cfg.session_end.len(), 1, "large-result cleanup must always be injected");
    assert_eq!(cfg.session_end[0].command, LIMIT_LARGE_TOOL_RESULTS);
}

/// Unique per-process session ID whose spill directory is removed on drop.
pub(super) struct SpillSession(pub String);

impl SpillSession {
    pub(super) fn new(name: &str) -> Self {
        let s = SpillSession(format!("{name}-{}", std::process::id()));
        s.cleanup();
        s
    }
    fn cleanup(&self) {
        let _ = std::fs::remove_dir_all(large_tool_result_dir(&self.0));
        let _ = std::fs::remove_file(large_tool_result_dir(&self.0));
    }
}

impl Drop for SpillSession {
    fn drop(&mut self) {
        self.cleanup();
    }
}

pub(super) fn transform_input(session: &str, category: &str, name: &str, response: &str) -> Input {
    Input {
        session_id: session.into(),
        hook_event_name: EventType::TOOL_RESPONSE_TRANSFORM,
        tool_category: category.into(),
        tool_name: name.into(),
        tool_response: Some(json!(response)),
        ..Default::default()
    }
}

pub(super) async fn limit(input: Input) -> Option<String> {
    call(&lookup(LIMIT_LARGE_TOOL_RESULTS), input, &[])
        .await
        .unwrap()
        .map(|o| o.hook_specific_output.unwrap().updated_tool_response.unwrap())
}

fn numbered_lines(prefix: &str) -> String {
    (0..3000).map(|i| format!("{prefix} line {i}\n")).collect()
}

/// Go `extractLargeResultPath`.
pub(super) fn extract_large_result_path(response: &str) -> String {
    const MARKER: &str = "The full result is available in a file: ";
    let start = response.find(MARKER).expect("spill path marker") + MARKER.len();
    let end = response[start..].find('\n').expect("path terminator");
    response[start..start + end].to_string()
}

/// Go `extractShownExcerpt`.
fn extract_shown_excerpt(response: &str) -> &str {
    const SEP: &str = ":\n\n";
    let idx = response.find(SEP).expect("excerpt separator");
    &response[idx + SEP.len()..]
}

#[tokio::test]
async fn limit_large_tool_results_stores_full_output_and_returns_tail_notice() {
    let s = SpillSession::new("tail-notice-session");
    let original = numbered_lines(&"x".repeat(600));
    let updated = limit(transform_input(&s.0, "filesystem", "", &original)).await.unwrap();
    assert!(updated.contains("Tool call result was too large"));
    assert!(updated.contains("The full result is available in a file:"));
    assert!(updated.contains("Showing the last"));
    assert!(!updated.contains(&format!("{} line 0\n", "x".repeat(600))));
    assert!(updated.contains(" line 2999\n"));
    let stored = std::fs::read_to_string(extract_large_result_path(&updated)).unwrap();
    assert_eq!(original, stored);
}

#[tokio::test]
async fn limit_large_tool_results_preserves_utf8_tail() {
    let s = SpillSession::new("utf8-session");
    let n = MAX_TOOL_CALL_RESULT_BYTES / "世".len() + LARGE_TOOL_CALL_RESULT_TAIL_BYTES / "世".len() + 10;
    let updated = limit(transform_input(&s.0, "shell", "", &"世".repeat(n))).await.unwrap();
    // Rust strings are valid UTF-8 by construction; the lossy decode in the
    // builtin would surface a cut rune as U+FFFD.
    assert!(updated.contains('世'));
    assert!(!updated.contains('\u{FFFD}'));
}

#[tokio::test]
async fn limit_large_tool_results_cleans_session_temp_dir() {
    let s = SpillSession::new("cleanup/session");
    let f = lookup(LIMIT_LARGE_TOOL_RESULTS);
    let input = transform_input(&s.0, "filesystem", "", &"x".repeat(MAX_TOOL_CALL_RESULT_BYTES + 1));
    let out = call(&f, input, &[]).await.unwrap().unwrap();
    let path = extract_large_result_path(&out.hook_specific_output.unwrap().updated_tool_response.unwrap());
    assert!(std::path::Path::new(&path).exists());

    let end = Input {
        session_id: s.0.clone(),
        hook_event_name: EventType::SESSION_END,
        ..Default::default()
    };
    call(&f, end, &[]).await.unwrap();
    assert!(
        !std::path::Path::new(&path).exists(),
        "session_end must clean up large-result temp files"
    );
}

#[tokio::test]
async fn limit_large_tool_results_noops_for_internal_category() {
    let input = transform_input("", "memory", "", &"x".repeat(MAX_TOOL_CALL_RESULT_BYTES + 1));
    assert!(limit(input).await.is_none());
}

#[tokio::test]
async fn limit_large_tool_results_caps_external_tool_categories() {
    for category in ["filesystem", "shell", "mcp", "a2a", "background_jobs"] {
        let s = SpillSession::new(&format!("{category}-session"));
        let input = transform_input(&s.0, category, "", &"x".repeat(MAX_TOOL_CALL_RESULT_BYTES + 1));
        let updated = limit(input).await.unwrap_or_else(|| panic!("{category}: want rewrite"));
        assert!(updated.contains("Tool call result was too large"), "{category}");
    }
}

#[tokio::test]
async fn limit_large_tool_results_triggers_on_line_count() {
    let s = SpillSession::new("line-count-session");
    let payload = "x\n".repeat(2001);
    assert!(payload.len() <= MAX_TOOL_CALL_RESULT_BYTES);
    let updated = limit(transform_input(&s.0, "shell", "", &payload)).await.unwrap();
    assert!(updated.contains("Tool call result was too large"));
    assert!(!updated.contains(&payload));
    assert!(updated.contains("2001 lines; limit 2000 lines"), "{updated}");
    assert!(updated.len() <= MAX_TOOL_CALL_RESULT_BYTES);
}

#[tokio::test]
async fn limit_large_tool_results_noops_for_small_output() {
    assert!(limit(transform_input("", "shell", "", "small output")).await.is_none());
}

#[tokio::test]
async fn limit_large_tool_results_read_file_keeps_head_with_ranged_read_notice() {
    let s = SpillSession::new("read-file-head-session");
    let original = numbered_lines(&"x".repeat(600));
    let mut input = transform_input(&s.0, "filesystem", "read_file", &original);
    input.tool_input = obj(json!({"path": "big.txt"}));
    let updated = limit(input).await.unwrap();
    assert!(updated.contains("Tool call result was too large"));
    assert!(updated.contains("Showing the first"));
    assert!(updated.contains("call read_file again"));
    assert!(updated.contains("\"limit\""));

    let head = extract_shown_excerpt(&updated);
    assert!(updated.len() <= MAX_TOOL_CALL_RESULT_BYTES);
    assert!(
        head.starts_with(&format!("{} line 0\n", "x".repeat(600))),
        "head excerpt must start at the beginning of the result"
    );
    assert!(!updated.contains(" line 2999\n"));
    assert!(updated.contains(&format!("\"line\": {}", 1 + head.matches('\n').count())));

    let stored = std::fs::read_to_string(extract_large_result_path(&updated)).unwrap();
    assert_eq!(original, stored);
}

#[tokio::test]
async fn limit_large_tool_results_read_file_continuation_respects_requested_start_line() {
    let s = SpillSession::new("read-file-offset-session");
    let payload = format!("{}\n", "y".repeat(600)).repeat(3000);
    let mut input = transform_input(&s.0, "filesystem", "read_file", &payload);
    input.tool_input = obj(json!({"path": "big.txt", "line": 101.0}));
    let updated = limit(input).await.unwrap();
    let head = extract_shown_excerpt(&updated);
    assert!(updated.contains(&format!("\"line\": {}", 101 + head.matches('\n').count())));
}

#[tokio::test]
async fn limit_large_tool_results_read_file_single_long_line_does_not_suggest_looping_read() {
    let s = SpillSession::new("read-file-long-line-session");
    let original = format!(
        "line1-start {}",
        "z".repeat(MAX_TOOL_CALL_RESULT_BYTES + LARGE_TOOL_CALL_RESULT_TAIL_BYTES)
    );
    assert!(!original.contains('\n'), "payload must be a single line");
    let mut input = transform_input(&s.0, "filesystem", "read_file", &original);
    input.tool_input = obj(json!({"path": "big.txt"}));
    let updated = limit(input).await.unwrap();
    assert!(updated.contains("Tool call result was too large"));
    assert!(updated.contains("Showing the first"));
    assert!(updated.len() <= MAX_TOOL_CALL_RESULT_BYTES);
    assert!(!updated.contains("\"line\":"));
    assert!(!updated.contains("call read_file again"));
    assert!(updated.contains("first line"));
    assert!(updated.contains("cannot advance"));

    let head = extract_shown_excerpt(&updated);
    assert_eq!(&original[..head.len()], head);

    let stored = std::fs::read_to_string(extract_large_result_path(&updated)).unwrap();
    assert_eq!(original, stored);
}

#[tokio::test]
async fn limit_large_tool_results_read_file_head_preserves_utf8() {
    let s = SpillSession::new("read-file-utf8-session");
    let n = MAX_TOOL_CALL_RESULT_BYTES / "世".len() + LARGE_TOOL_CALL_RESULT_TAIL_BYTES / "世".len() + 10;
    let updated = limit(transform_input(&s.0, "filesystem", "read_file", &"世".repeat(n)))
        .await
        .unwrap();
    assert!(updated.contains('世'));
    assert!(!updated.contains('\u{FFFD}'));
}

#[tokio::test]
async fn limit_large_tool_results_shell_keeps_tail() {
    let s = SpillSession::new("shell-tail-session");
    let updated = limit(transform_input(&s.0, "shell", "shell", &numbered_lines(&"x".repeat(600))))
        .await
        .unwrap();
    assert!(updated.contains("Showing the last"));
    assert!(updated.contains(" line 2999\n"));
    assert!(!updated.contains(" line 0\n"));
}

#[tokio::test]
async fn limit_large_tool_results_mcp_read_file_keeps_tail() {
    let s = SpillSession::new("mcp-read-file-session");
    let updated = limit(transform_input(&s.0, "mcp", "read_file", &numbered_lines(&"x".repeat(600))))
        .await
        .unwrap();
    assert!(updated.contains("Showing the last"));
    assert!(updated.contains(" line 2999\n"));
    assert!(!updated.contains(" line 0\n"));
    assert!(!updated.contains("Showing the first"));
    assert!(!updated.contains("call read_file again"));
    assert!(!updated.contains("\"line\":"));
}

#[test]
fn register_snapshot_installs_builtin() {
    let r = Registry::new();
    let ctrl = register_snapshot(&r, true, Arc::new(FakeManager::default())).unwrap();
    assert!(ctrl.enabled());
    assert!(
        r.lookup_builtin(SNAPSHOT).is_some(),
        "snapshot must be registered by register_snapshot"
    );
}

#[test]
fn register_snapshot_disabled_still_exposes_controller() {
    let r = Registry::new();
    let ctrl = register_snapshot(&r, false, Arc::new(FakeManager::default())).unwrap();
    assert!(!ctrl.enabled());
    assert!(r.lookup_builtin(SNAPSHOT).is_some());
}

#[test]
fn snapshot_controller_auto_inject_wires_four_events() {
    let r = Registry::new();
    let ctrl = register_snapshot(&r, true, Arc::new(FakeManager::default())).unwrap();
    let mut cfg = Config::default();
    ctrl.auto_inject(&mut cfg);
    assert_eq!(cfg.session_start.len(), 1);
    assert_eq!(cfg.turn_start.len(), 1);
    assert_eq!(cfg.turn_end.len(), 1);
    assert_eq!(cfg.session_end.len(), 1);
    assert_eq!(cfg.session_start[0].command, SNAPSHOT);
    assert_eq!(cfg.turn_start[0].command, SNAPSHOT);
    assert_eq!(cfg.turn_end[0].command, SNAPSHOT);
    assert_eq!(cfg.session_end[0].command, SNAPSHOT);
}

#[test]
fn snapshot_controller_auto_inject_disabled_is_noop() {
    let r = Registry::new();
    let ctrl = register_snapshot(&r, false, Arc::new(FakeManager::default())).unwrap();
    let mut cfg = Config::default();
    ctrl.auto_inject(&mut cfg);
    assert!(Config::is_empty(Some(&cfg)), "disabled controller must not inject any hooks");
}

#[test]
fn apply_agent_defaults_appends_to_user_hooks() {
    let user = Hook {
        r#type: HOOK_TYPE_COMMAND.into(),
        command: "echo hi".into(),
        ..Default::default()
    };
    let cfg = Config {
        turn_start: vec![user.clone()].into(),
        ..Default::default()
    };
    let got = apply_agent_defaults(
        Some(cfg),
        &AgentDefaults {
            add_date: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(got.turn_start.len(), 2);
    assert_eq!(got.turn_start[0], user);
    assert_eq!(got.turn_start[1].command, ADD_DATE);
}

fn builtin_matcher(matcher: &str, command: &str) -> MatcherConfig {
    MatcherConfig {
        matcher: matcher.into(),
        hooks: vec![Hook {
            r#type: HOOK_TYPE_BUILTIN.into(),
            command: command.into(),
            ..Default::default()
        }]
        .into(),
        ..Default::default()
    }
}

#[test]
fn apply_agent_defaults_orders_transforms_around_redaction() {
    let cases: [(&str, bool, bool, Vec<&str>); 3] = [
        ("no redaction", false, true, vec!["custom", LIMIT_LARGE_TOOL_RESULTS]),
        (
            "redaction brackets configured transforms",
            true,
            true,
            vec![REDACT_SECRETS, "custom", REDACT_SECRETS, LIMIT_LARGE_TOOL_RESULTS],
        ),
        (
            "redaction without configured transforms needs one pass",
            true,
            false,
            vec![REDACT_SECRETS, LIMIT_LARGE_TOOL_RESULTS],
        ),
    ];
    for (name, redact, configured, want) in cases {
        let mut cfg = Config::default();
        if configured {
            cfg.tool_response_transform = vec![builtin_matcher("", "custom")].into();
        }
        let cfg = apply_agent_defaults(
            Some(cfg),
            &AgentDefaults {
                redact_secrets: redact,
                ..Default::default()
            },
        )
        .unwrap();
        let trt = &cfg.tool_response_transform;
        let names: Vec<&str> = trt.iter().flat_map(|m| m.hooks.iter()).map(|h| h.command.as_str()).collect();
        assert_eq!(names, want, "{name}");
        assert_eq!(trt.last().unwrap().hooks.len(), 1, "{name}: the large-result limiter always runs last");

        if redact && configured {
            let leading = &trt[0].hooks[0];
            let trailing = &trt[trt.len() - 2].hooks[0];
            assert!(leading.auto_injected, "{name}: the pre-hook pass needs the internal identity");
            assert!(trailing.auto_injected, "{name}: the final pass needs the internal identity");
            assert!(!leading.name.is_empty(), "{name}: the pre-hook pass keeps a readable label");
            assert!(!trailing.name.is_empty(), "{name}: the final pass keeps a readable label");
            assert_ne!(leading.name, trailing.name, "{name}: distinct labels");
        } else if redact {
            assert!(!trt[0].hooks[0].auto_injected, "{name}: lone pass keeps its historical identity");
            assert!(trt[0].hooks[0].name.is_empty(), "{name}: lone pass keeps its historical identity");
        }
    }
}

#[tokio::test]
async fn transform_pipeline_redacts_before_spilling_large_output() {
    let secret = portcullis::fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
    let original = format!("{secret}\n{}{secret}\n", "safe output\n".repeat(6000));
    for manual in [false, true] {
        let s = SpillSession::new(&format!("redaction-pipeline-{manual}"));
        let mut cfg = Config::default();
        if manual {
            cfg.tool_response_transform = vec![builtin_matcher("", REDACT_SECRETS)].into();
        }
        let cfg = apply_agent_defaults(
            Some(cfg),
            &AgentDefaults {
                redact_secrets: !manual,
                ..Default::default()
            },
        );
        let wd = tempfile::tempdir().unwrap();
        let exec = Executor::with_registry(cfg.as_ref(), &path_str(wd.path()), None, Some(Arc::new(registry())));
        let mut input = Input {
            session_id: s.0.clone(),
            tool_name: "shell".into(),
            tool_category: "shell".into(),
            tool_response: Some(json!(original)),
            ..Default::default()
        };
        let result = exec
            .dispatch(&ctx(), &EventType::TOOL_RESPONSE_TRANSFORM, &mut input)
            .await
            .unwrap();
        let updated = result.updated_tool_response.expect("rewrite");
        assert!(updated.contains("Tool call result was too large"), "manual={manual}");
        assert!(!updated.contains(&secret), "manual={manual}");
        assert!(updated.contains(portcullis::MARKER), "manual={manual}");

        let stored = std::fs::read_to_string(extract_large_result_path(&updated)).unwrap();
        assert_eq!(portcullis::redact(&original), stored, "manual={manual}");
    }
}
