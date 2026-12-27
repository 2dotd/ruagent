//! Ports of docker-agent `e2e/exec_test.go`: `ruagent run --exec` driven
//! through the real binary against the cassette replay proxy — a local
//! mock OpenAI-compatible server (no real network, no real API keys).
//!
//! Go gates the Gemini tests behind `geminiintegration.Require` (a real API
//! key); the cassettes would make them hermetic, but they stay `#[ignore]`d
//! until the Gemini wire path matches the cassettes (see each test).
//! The tool-call tests are `#[ignore]`d until the builtin toolset registry
//! lands (see each test).

use super::harness;

/// Go `TestExec_OpenAI` (exec_test.go:11).
#[test]
fn exec_openai() {
    let out = harness::run_cli(
        "TestExec_OpenAI",
        "run",
        &["--exec", "testdata/basic.yaml", "What's 2+2?"],
    );
    assert_eq!(out, "2 + 2 equals 4.");
}

/// Go `TestExec_OpenAI_V3Config` (exec_test.go:20): v3 configs work with
/// thinking disabled by default.
#[test]
fn exec_openai_v3_config() {
    let out = harness::run_cli(
        "TestExec_OpenAI_V3Config",
        "run",
        &["--exec", "testdata/basic_v3.yaml", "What's 2+2?"],
    );
    assert_eq!(out, "4");
}

/// Go `TestExec_OpenAI_WithThinkingBudget` (exec_test.go:30): an explicit
/// `thinking_budget` enables thinking, so reasoning is printed first.
#[test]
fn exec_openai_with_thinking_budget() {
    let out = harness::run_cli(
        "TestExec_OpenAI_WithThinkingBudget",
        "run",
        &["--exec", "testdata/basic_with_thinking.yaml", "What's 2+2?"],
    );
    assert!(out.contains("\n\n4"), "{out:?}");
}

/// Go `TestExec_OpenAI_ToolCall` (exec_test.go:37).
#[ignore = "needs builtin toolset registry: Go pkg/teamloader/toolsets DefaultToolsetCreators is not ported yet, so `filesystem`/`write_file` toolsets fail to resolve and are skipped at load (docs/port/teamloader.md)"]
#[test]
fn exec_openai_tool_call() {
    let out = harness::run_cli(
        "TestExec_OpenAI_ToolCall",
        "run",
        &[
            "--exec",
            "testdata/fs_tools.yaml",
            "How many files in testdata/working_dir? Only output the number.",
        ],
    );
    assert_eq!(
        out,
        "\nCalling list_directory(path: \"testdata/working_dir\")\n\nlist_directory response → \"FILE README.me\\n\"\n1"
    );
}

/// Go `TestExec_OpenAI_HideToolCalls` (exec_test.go:44).
#[ignore = "needs builtin toolset registry: Go pkg/teamloader/toolsets DefaultToolsetCreators is not ported yet, so `filesystem`/`write_file` toolsets fail to resolve and are skipped at load (docs/port/teamloader.md)"]
#[test]
fn exec_openai_hide_tool_calls() {
    let out = harness::run_cli(
        "TestExec_OpenAI_HideToolCalls",
        "run",
        &[
            "--exec",
            "testdata/fs_tools.yaml",
            "--hide-tool-calls",
            "How many files in testdata/working_dir? Only output the number.",
        ],
    );
    assert_eq!(out, "1");
}

/// Go `TestExec_OpenAI_gpt5` (exec_test.go:51): reasoning summary may vary.
#[test]
fn exec_openai_gpt5() {
    let out = harness::run_cli(
        "TestExec_OpenAI_gpt5",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=openai/gpt-5",
            "What's 2+2?",
        ],
    );
    assert!(out.contains("4"), "{out:?}");
}

/// Go `TestExec_OpenAI_gpt5_1` (exec_test.go:59).
#[test]
fn exec_openai_gpt5_1() {
    let out = harness::run_cli(
        "TestExec_OpenAI_gpt5_1",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=openai/gpt-5.1",
            "What's 2+2?",
        ],
    );
    assert_eq!(out, "2 + 2 = 4.");
}

/// Go `TestExec_OpenAI_gpt5_codex` (exec_test.go:66).
#[test]
fn exec_openai_gpt5_codex() {
    let out = harness::run_cli(
        "TestExec_OpenAI_gpt5_codex",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=openai/gpt-5-codex",
            "What's 2+2?",
        ],
    );
    assert!(out.contains("4"), "{out:?}");
}

/// Go `TestExec_Anthropic` (exec_test.go:74).
#[test]
fn exec_anthropic() {
    let out = harness::run_cli(
        "TestExec_Anthropic",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=anthropic/claude-sonnet-4-0",
            "What's 2+2?",
        ],
    );
    assert!(out.contains("2 + 2 = 4"), "{out:?}");
}

/// Go `TestExec_Anthropic_ToolCall` (exec_test.go:82).
#[ignore = "needs builtin toolset registry: Go pkg/teamloader/toolsets DefaultToolsetCreators is not ported yet, so `filesystem`/`write_file` toolsets fail to resolve and are skipped at load (docs/port/teamloader.md)"]
#[test]
fn exec_anthropic_tool_call() {
    let out = harness::run_cli(
        "TestExec_Anthropic_ToolCall",
        "run",
        &[
            "--exec",
            "testdata/fs_tools.yaml",
            "--model=anthropic/claude-sonnet-4-0",
            "How many files in testdata/working_dir? Only output the number.",
        ],
    );
    assert!(
        out.contains("Calling list_directory(path: \"testdata/working_dir\")"),
        "{out:?}"
    );
    assert!(
        out.contains("list_directory response → \"FILE README.me\\n\""),
        "{out:?}"
    );
    assert!(
        out.ends_with('1'),
        "response should end with '1': {out:?}"
    );
}

/// Go `TestExec_Anthropic_AgentsMd` (exec_test.go:93).
#[test]
fn exec_anthropic_agents_md() {
    let out = harness::run_cli(
        "TestExec_Anthropic_AgentsMd",
        "run",
        &[
            "--exec",
            "testdata/agents-md.yaml",
            "--model=anthropic/claude-sonnet-4-0",
            "What's 2+2?",
        ],
    );
    assert!(out.contains("2 + 2 = 4"), "{out:?}");
}

/// Go `TestExec_Gemini` (exec_test.go:101). Go skips without a Gemini API
/// key; the cassette replay needs none, so this would run hermetically.
#[ignore = "needs gemini gateway wire path: cassette targets streamGenerateContent, ported Rust client POSTs {base}/v1beta/interactions (genai SDK not ported)"]
#[test]
fn exec_gemini() {
    let out = harness::run_cli(
        "TestExec_Gemini",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=google/gemini-2.5-flash",
            "What's 2+2?",
        ],
    );
    assert!(out.contains("4"), "{out:?}");
}

/// Go `TestExec_Gemini_ToolCall` (exec_test.go:111), same hermetic note and
/// same ignore reason as `exec_gemini`.
#[ignore = "needs gemini gateway wire path: cassette targets streamGenerateContent, ported Rust client POSTs {base}/v1beta/interactions (genai SDK not ported)"]
#[test]
fn exec_gemini_tool_call() {
    let out = harness::run_cli(
        "TestExec_Gemini_ToolCall",
        "run",
        &[
            "--exec",
            "testdata/fs_tools.yaml",
            "--model=google/gemini-2.5-flash",
            "How many files in testdata/working_dir? Only output the number.",
        ],
    );
    assert!(
        out.contains("Calling list_directory(path: \"testdata/working_dir\")"),
        "{out:?}"
    );
    assert!(
        out.contains("list_directory response → \"FILE README.me\\n\""),
        "{out:?}"
    );
    assert!(out.ends_with('1'), "response should end with '1': {out:?}");
}

/// Go `TestExec_Mistral` (exec_test.go:123).
#[test]
fn exec_mistral() {
    let out = harness::run_cli(
        "TestExec_Mistral",
        "run",
        &[
            "--exec",
            "testdata/basic.yaml",
            "--model=mistral/mistral-small",
            "What's 2+2?",
        ],
    );
    assert_eq!(out, "The sum of 2 + 2 is 4.");
}

/// Go `TestExec_Mistral_ToolCall` (exec_test.go:130).
#[ignore = "needs builtin toolset registry: Go pkg/teamloader/toolsets DefaultToolsetCreators is not ported yet, so `filesystem`/`write_file` toolsets fail to resolve and are skipped at load (docs/port/teamloader.md)"]
#[test]
fn exec_mistral_tool_call() {
    let out = harness::run_cli(
        "TestExec_Mistral_ToolCall",
        "run",
        &[
            "--exec",
            "testdata/fs_tools.yaml",
            "--model=mistral/mistral-small",
            "How many files in testdata/working_dir? Only output the number.",
        ],
    );
    assert_eq!(
        out,
        "\nCalling list_directory(path: \"testdata/working_dir\")\n\nlist_directory response → \"FILE README.me\\n\"\n1"
    );
}

/// Go `TestExec_ToolCallsNeedAcceptance` (exec_test.go:137): without a
/// terminal the confirmation prompt is still printed, then rejected.
#[ignore = "needs builtin toolset registry: Go pkg/teamloader/toolsets DefaultToolsetCreators is not ported yet, so `filesystem`/`write_file` toolsets fail to resolve and are skipped at load (docs/port/teamloader.md)"]
#[test]
fn exec_tool_calls_need_acceptance() {
    let out = harness::run_cli(
        "TestExec_ToolCallsNeedAcceptance",
        "run",
        &[
            "--exec",
            "testdata/file_writer.yaml",
            "Create a hello.txt file with \"Hello, World!\" content. Try only once. On error, exit without further message.",
        ],
    );
    assert!(
        out.contains("Can I run this tool? ([y]es/[b]alanced/[a]ll/[n]o)"),
        "{out:?}"
    );
}