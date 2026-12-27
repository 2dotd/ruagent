//! Port of docker-agent `e2e/exec_command_agent_test.go`.

use super::harness;

/// Go `TestExec_CommandTargetsAgent` (exec_command_agent_test.go:14): a
/// `/command` targeting a sub-agent sends the instructions directly to that
/// agent (the cassette holds a single request carrying the specialist's
/// system prompt, proving no root-agent round-trip).
///
/// Ignored: the Rust runner's staged deviation sends slash commands as plain
/// text (Go `PrepareSessionUserMessage` resolves them), so the root agent
/// would answer "ROOT" and the request could never match the cassette.
#[test]
#[ignore = "needs slash command resolution (PrepareSessionUserMessage) in exec mode"]
fn exec_command_targets_agent() {
    let out = harness::run_cli(
        "TestExec_CommandTargetsAgent",
        "run",
        &["--exec", "testdata/command_agent.yaml", "/ask What's 2+2?"],
    );
    assert_eq!(out, "SPECIALIST: 4");
}