//! Port of docker-agent `e2e/exec_command_agent_test.go`.

use super::harness;

/// Go `TestExec_CommandTargetsAgent` (exec_command_agent_test.go:14): a
/// `/command` targeting a sub-agent sends the instructions directly to that
/// agent (the cassette holds a single request carrying the specialist's
/// system prompt, proving no root-agent round-trip). The runner resolves the
/// command and switches agents before the turn runs
/// (`runner::prepare::prepare_session_user_message`).
#[test]
fn exec_command_targets_agent() {
    let out = harness::run_cli(
        "TestExec_CommandTargetsAgent",
        "run",
        &["--exec", "testdata/command_agent.yaml", "/ask What's 2+2?"],
    );
    assert_eq!(out, "SPECIALIST: 4");
}
