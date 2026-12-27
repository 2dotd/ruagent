//! Port of docker-agent `pkg/acp/run_test.go`.

use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Context;
use tokio::io::AsyncWriteExt;

use crate::run::run;

/// Go run_test.go:12 `TestRunMalformedInput`: 100 lines of non-JSON on
/// stdin, `io.Discard` stdout, the "minimal" builtin agent and a `:memory:`
/// session DB. The connection logs the parse errors and finishes when the
/// peer disconnects (EOF), so Run returns no error.
///
/// Deviation: Go feeds a `strings.Reader`; the tokio-util `SyncIoBridge` in
/// this workspace bridges the other direction (async→sync), so the stdin
/// half of a duplex stream is written by a helper task and shut down —
/// same content, same EOF-ends-the-run behavior.
#[tokio::test]
async fn run_malformed_input() {
    // Go: strings.NewReader(strings.Repeat("not JSON\n", 100))
    let garbage = vec![b"not JSON\n".to_vec(); 100].concat();
    let (mut writer, stdin) = tokio::io::duplex(2048);
    tokio::spawn(async move {
        writer.write_all(&garbage).await.expect("write garbage");
        writer.shutdown().await.expect("shutdown after EOF");
    });
    // Go: io.Discard
    let stdout = tokio::io::sink();
    run(
        Context::background(),
        "minimal",
        stdin,
        stdout,
        RuntimeConfig::default(),
        ":memory:",
    )
    .await
    .expect("Run should finish cleanly on malformed input");
}
