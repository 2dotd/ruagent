//! Port of `dmr/pull.go`: `docker model pull` with corrupted-partial
//! recovery and user-facing error guidance.
//!
//! Two RU seams replace Go's process/terminal plumbing (ledger deviations):
//! - the Docker CLI goes through the committed `dmrmodels::DockerCli`
//!   context seam instead of Go's PATH shims + `DMR_ARGS_FILE`; the seam
//!   captures stdout/stderr instead of streaming live, so the failure path
//!   writes the captured stderr to the caller's writer before building the
//!   error and the CLI's stdout is lost on failure;
//! - `term.IsTerminal` + `input.ReadLine` become the context-injectable
//!   [`PullPrompt`] seam (default: real stdin), like `DockerCli`.

use std::io::{IsTerminal, Write};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::{Context, Error, Result};
use tokio::sync::Mutex;

use crate::provider::dmr::dmrmodels::{
    docker_cli, docker_command_args, has_docker_connection,
};

/// Go `WithPullOutput` redirects automatic model-pull diagnostics and
/// progress: the `pullOutputKey{}` context value.
pub type PullOutput = Arc<Mutex<dyn Write + Send + Sync>>;

/// Go `WithPullOutput`.
pub fn with_pull_output(ctx: &Context, out: PullOutput) -> Context {
    ctx.with_value(out)
}

/// RU seam for Go's `term.IsTerminal(int(os.Stdin.Fd()))` +
/// `input.ReadLine(ctx, os.Stdin)` pair. Go has no injectable seam here; RU
/// keeps the same context-injection shape as `dmrmodels::DockerCli`.
#[async_trait]
pub trait PullPrompt: Send + Sync {
    /// Go `term.IsTerminal(int(os.Stdin.Fd()))`.
    fn is_terminal(&self) -> bool;
    /// Go `input.ReadLine`: waits for a line or cancellation; cancellation
    /// cannot interrupt the read itself. The returned line keeps its
    /// trailing newline, as Go's `bufio.ReadString` does.
    async fn read_line(&self, ctx: &Context) -> std::io::Result<String>;
}

/// The default prompt: the real stdin terminal.
pub struct StdinPrompt;

#[async_trait]
impl PullPrompt for StdinPrompt {
    fn is_terminal(&self) -> bool {
        std::io::stdin().is_terminal()
    }

    async fn read_line(&self, ctx: &Context) -> std::io::Result<String> {
        // Go races the read against ctx.Done() in a goroutine; the blocking
        // read itself cannot be interrupted either way.
        let read = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            Ok(line)
        });
        tokio::select! {
            _ = ctx.cancelled() => Err(std::io::Error::other("context canceled")),
            joined = read => match joined {
                Ok(inner) => inner,
                Err(e) => Err(std::io::Error::other(e.to_string())),
            },
        }
    }
}

/// Inject a pull prompt into a context; absent means [`StdinPrompt`].
pub fn with_pull_prompt(ctx: &Context, prompt: Arc<dyn PullPrompt>) -> Context {
    ctx.with_value(prompt)
}

/// The prompt for this context.
pub fn pull_prompt(ctx: &Context) -> Arc<dyn PullPrompt> {
    ctx.value::<Arc<dyn PullPrompt>>()
        .cloned()
        .unwrap_or_else(|| Arc::new(StdinPrompt))
}

/// Go `pullDockerModelIfNeeded`: the run-path pull — confirm interactively
/// (or automatically when non-interactive), then pull with recovery.
pub(crate) async fn pull_docker_model_if_needed(ctx: &Context, model: &str) -> Result<()> {
    if model_exists(ctx, model).await {
        tracing::debug!(model, "Model already exists, skipping pull");
        return Ok(());
    }

    let out: PullOutput = ctx
        .value::<PullOutput>()
        .cloned()
        .unwrap_or_else(|| Arc::new(Mutex::new(std::io::stdout())));
    let mut guard = out.lock().await;
    confirm_model_pull(ctx, model, &mut *guard).await?;

    let mut stderr = std::io::stderr();
    pull_with_recovery(ctx, model, &mut *guard, &mut stderr).await
}

/// Go `Pull`: pulls via `docker model pull`, streaming progress to the
/// terminal. Unlike the run-path pull it never asks for confirmation, so
/// callers that already obtained consent (e.g. the setup wizard) can invoke
/// it directly. It skips the pull when the model is already available
/// locally and returns a [`PullFailedError`] on failure.
///
/// The RU setup flow (the only Go consumer) is not ported yet.
#[allow(dead_code)]
pub(crate) async fn pull(ctx: &Context, model: &str) -> Result<()> {
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    pull_to(ctx, model, &mut stdout, &mut stderr).await
}

/// Go `PullTo`: `pull` with caller-controlled output streams.
///
/// The RU setup flow (the only Go consumer) is not ported yet.
#[allow(dead_code)]
pub(crate) async fn pull_to(
    ctx: &Context,
    model: &str,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> Result<()> {
    if model_exists(ctx, model).await {
        tracing::debug!(model, "Model already exists, skipping pull");
        return Ok(());
    }
    pull_with_recovery(ctx, model, stdout, stderr).await
}

/// Go `pullWithRecovery`: runs the pull and recovers once from a corrupted
/// partial download.
async fn pull_with_recovery(
    ctx: &Context,
    model: &str,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> Result<()> {
    let pfe = match run_model_pull(ctx, model, stdout, stderr).await {
        Ok(()) => return Ok(()),
        Err(pfe) => pfe,
    };

    // A 416 (Requested Range Not Satisfiable) means Docker Model Runner
    // resumed from a corrupted partial: a leftover ".incomplete" blob larger
    // than the remote object, so the resume Range is unsatisfiable and the
    // pull loops on the same error forever. Offer to remove the exact file
    // (parsed from the failure) and retry once.
    //
    // An injected connection may use a remote runner or another config
    // directory; its content store cannot safely be inferred from the local
    // environment.
    if has_docker_connection(ctx) {
        return Err(Error::Other(pfe.into()));
    }
    let mut pfe = pfe;
    if let Some((path, size)) = corrupt_partial(&pfe.detail) {
        pfe.corrupt_partial = path.clone();
        if confirm_remove_corrupt_partial(ctx, stdout, &path, size).await {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    tracing::info!(path, model, "Removed corrupted partial download, retrying pull");
                    let _ = writeln!(stdout, "Removed corrupted partial download. Retrying...");
                    return run_model_pull(ctx, model, stdout, stderr)
                        .await
                        .map_err(|retry| Error::Other(retry.into()));
                }
                Err(rm_err) => {
                    tracing::warn!(path, error = %rm_err, "Failed to remove corrupted partial download");
                }
            }
        }
    }
    Err(Error::Other(pfe.into()))
}

/// Go `runModelPull`: shells out to `docker model pull`, capturing stderr so
/// a failure carries the real cause. Returns a [`PullFailedError`] on
/// failure so callers can inspect the captured output. Go tees the CLI
/// stderr live to `stderr` while capturing it; the RU `DockerCli` seam
/// captures both streams, so the captured stderr is written to `stderr`
/// here (ledger deviation: no live streaming, CLI stdout lost on failure).
async fn run_model_pull(
    ctx: &Context,
    model: &str,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> std::result::Result<(), PullFailedError> {
    tracing::info!(model, "Pulling DMR model");
    let _ = writeln!(stdout, "Pulling model {model}...");

    let cli = docker_cli(ctx);
    let args = docker_command_args(ctx, &["model", "pull", model]);
    match cli.run(ctx, &args).await {
        Ok(out) => {
            let _ = write!(stdout, "{out}");
            tracing::info!(model, "Model pulled successfully");
            let _ = writeln!(stdout, "Model {model} pulled successfully.");
            Ok(())
        }
        Err(e) => {
            // Tee stand-in: the live pull output still reaches the caller's
            // stderr writer even though the seam captured it.
            let _ = write!(stderr, "{}", e.stderr);
            Err(PullFailedError {
                model: model.to_string(),
                detail: clean_pull_stderr(&e.stderr),
                cause: Some(e.exit),
                corrupt_partial: String::new(),
            })
        }
    }
}

/// Go `confirmModelPull`: asks for user confirmation in interactive mode.
/// In non-interactive mode (e.g. devcontainers, CI), it proceeds
/// automatically.
async fn confirm_model_pull(ctx: &Context, model: &str, out: &mut (dyn Write + Send)) -> Result<()> {
    let prompt = pull_prompt(ctx);
    if !prompt.is_terminal() {
        tracing::info!(
            model,
            "Model not found locally, pulling automatically (non-interactive mode)"
        );
        return Ok(());
    }

    let _ = write!(out, "\nModel {model} not found locally.\n");
    let _ = write!(out, "Do you want to pull it now? ([y]es/[n]o): ");

    let response = prompt
        .read_line(ctx)
        .await
        .map_err(|e| anyhow::anyhow!("failed to read user input: {e}"))?;

    let response = response.trim().to_lowercase();
    if response != "y" && response != "yes" {
        return Err(anyhow::anyhow!("model pull declined by user").into());
    }

    Ok(())
}

/// Go `modelExists`: `docker model inspect` — stdout discarded, stderr kept
/// for the debug log.
async fn model_exists(ctx: &Context, model: &str) -> bool {
    let cli = docker_cli(ctx);
    let args = docker_command_args(ctx, &["model", "inspect", model]);
    match cli.run(ctx, &args).await {
        Ok(_) => true,
        Err(e) => {
            tracing::debug!(
                model,
                error = %e.stderr.trim_end(),
                "Model does not exist"
            );
            false
        }
    }
}

/// Go `PullFailedError`: returned when `docker model pull` fails. It carries
/// the model name and the captured pull output so callers (and the user) get
/// an actionable message instead of a bare "exit status 1". teamloader
/// surfaces it unwrapped, so its Display is what the user sees.
#[derive(Debug, thiserror::Error)]
#[error(
    "{}",
    build_pull_error_message(&self.model, &self.detail, &self.corrupt_partial, self.cause.as_deref())
)]
pub struct PullFailedError {
    pub model: String,
    /// Cleaned stderr from `docker model pull`.
    pub detail: String,
    /// Go `Cause error` — the `*exec.ExitError` text ("exit status N");
    /// `None` mirrors Go's nil cause.
    pub cause: Option<String>,
    /// Path to a leftover ".incomplete" blob that caused a 416 on resume,
    /// when one was identified. When set, the remediation names the exact
    /// file to remove.
    pub corrupt_partial: String,
}

impl PullFailedError {
    /// Go `ModelPullErrorSummary`: a concise one-liner used when this error
    /// is nested as the cause of another error (e.g.
    /// `config.AutoModelFallbackError`), so the full multi-line guidance is
    /// not duplicated.
    pub fn model_pull_error_summary(&self) -> String {
        format!("failed to pull model {}", self.model)
    }
}

/// Bounds how many trailing stderr lines are embedded in the error so
/// progress-bar spam doesn't bury the real message. Go
/// `maxPullStderrLines`.
const MAX_PULL_STDERR_LINES: usize = 5;

/// Go `cleanPullStderr`: normalizes captured `docker model pull` stderr for
/// embedding in an error message: it strips ANSI escapes, collapses
/// carriage-return progress rewrites to the final state of each line, drops
/// blank lines, and keeps only the last few lines (where the actual failure
/// reason lives).
pub(crate) fn clean_pull_stderr(raw: &str) -> String {
    let raw = strip_ansi_escapes(raw);

    let mut lines: Vec<String> = Vec::new();
    for line in raw.split('\n') {
        // Progress bars rewrite a line in place with '\r'; keep the last
        // state (Go strings.CutLast).
        let line = match line.rsplit_once('\r') {
            Some((_, after)) => after,
            None => line,
        };
        let line = line.trim_end_matches([' ', '\t']);
        if line.trim().is_empty() {
            continue;
        }
        lines.push(line.to_string());
    }

    if lines.len() > MAX_PULL_STDERR_LINES {
        let start = lines.len() - MAX_PULL_STDERR_LINES;
        lines = lines[start..].to_vec();
    }
    lines.join("\n")
}

/// Go's `ansiEscape` regexp `\x1b\[[0-9;?]*[a-zA-Z]` as a manual scanner (no
/// regex crate in this crate's deps): drop CSI sequences — ESC '[' followed
/// by parameter bytes then an ASCII letter — and keep everything else,
/// including unmatched ESC bytes, exactly as `ReplaceAllString` does.
fn strip_ansi_escapes(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\u{1b}' && chars.get(i + 1) == Some(&'[') {
            let mut j = i + 2;
            while j < chars.len() && matches!(chars[j], '0'..='9' | ';' | '?') {
                j += 1;
            }
            if j < chars.len() && chars[j].is_ascii_alphabetic() {
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Go `buildPullErrorMessage`: renders the user-facing message for a failed
/// model pull. When a corrupted partial download is identified, it names the
/// exact file to remove; otherwise it gives generic, actionable
/// remediation.
pub(crate) fn build_pull_error_message(
    model: &str,
    detail: &str,
    corrupt_partial: &str,
    cause: Option<&str>,
) -> String {
    let mut b = String::new();
    b.push_str(&format!("failed to pull model {model}"));

    // Never produce a contentless message: fall back to the underlying cause
    // when no stderr was captured.
    let mut detail = detail;
    let cause_text;
    if detail.is_empty() {
        if let Some(c) = cause {
            cause_text = c.trim().to_string();
            detail = &cause_text;
        }
    }
    if !detail.is_empty() {
        b.push_str("\n\ndocker model pull reported:\n");
        for line in detail.split('\n') {
            b.push_str(&format!("    {line}\n"));
        }
    } else {
        b.push('\n');
    }

    b.push_str("\nTo resolve this, you can:\n");
    if !corrupt_partial.is_empty() {
        // A leftover partial blob larger than the remote object makes the
        // resume Range unsatisfiable (HTTP 416); removing it forces a clean
        // re-download.
        b.push_str(&format!(
            "  - Remove the corrupted partial download and pull again:\n      rm {corrupt_partial}\n      docker model pull {model}\n"
        ));
        b.push_str("  - Or choose a model that is already available (see `docker model ls`).");
        return b;
    }
    b.push_str(&format!(
        "  - Check the model name is correct and pull it manually:\n      docker model pull {model}\n"
    ));
    b.push_str(&format!(
        "  - If a previous pull was interrupted or the copy is corrupted, remove it and retry:\n      docker model rm {model}\n      docker model pull {model}\n"
    ));
    b.push_str("  - Or choose a model that is already available (see `docker model ls`).");
    b
}

/// Go `corruptPartial`: reports the path and size of a leftover
/// ".incomplete" blob in the Model Runner content store when a pull failed
/// with HTTP 416 (Requested Range Not Satisfiable). That status means the
/// puller resumed from a partial larger than the remote object, so the file
/// is corrupt and must be removed. Returns `None` when the failure is not a
/// 416, the digest cannot be parsed, or no matching ".incomplete" file
/// exists.
pub(crate) fn corrupt_partial(detail: &str) -> Option<(String, i64)> {
    if !detail.contains("416")
        && !detail.to_lowercase().contains("requested range not satisfiable")
    {
        return None;
    }
    let digest = find_blob_digest(detail)?;
    let dir = model_store_dir()?;
    let p = std::path::PathBuf::from(dir)
        .join("blobs")
        .join("sha256")
        .join(format!("{digest}.incomplete"));
    let fi = std::fs::metadata(&p).ok()?;
    if fi.is_dir() {
        return None;
    }
    Some((p.to_string_lossy().into_owned(), fi.len() as i64))
}

/// Go `blobDigestRe` = `blobs/sha256/[0-9a-f]{2}/([0-9a-f]{64})` as a manual
/// scanner (no regex crate in this crate's deps): the leftmost occurrence of
/// the literal prefix whose capture group is 64 hex chars. Returns the
/// captured digest.
fn find_blob_digest(detail: &str) -> Option<String> {
    const PREFIX: &str = "blobs/sha256/";
    let mut search_from = 0;
    while let Some(idx) = detail[search_from..].find(PREFIX) {
        let abs = search_from + idx;
        let rest = &detail[abs + PREFIX.len()..];
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 + 1 + 64
            && bytes[0].is_ascii_hexdigit()
            && bytes[1].is_ascii_hexdigit()
            && bytes[2] == b'/'
        {
            let digest = &rest[3..3 + 64];
            if digest.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                return Some(digest.to_string());
            }
        }
        // Go's regexp engine advances to the next start position on a
        // failed match; same here (allowing overlapping prefixes).
        search_from = abs + 1;
    }
    None
}

/// Go `modelStoreDir`: the Docker Model Runner content store directory,
/// honoring DOCKER_CONFIG and otherwise defaulting to ~/.docker/models.
fn model_store_dir() -> Option<String> {
    if let Ok(dc) = std::env::var("DOCKER_CONFIG") {
        if !dc.is_empty() {
            return Some(
                std::path::PathBuf::from(dc)
                    .join("models")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    // Go os.UserHomeDir reads $HOME on unix.
    let home = std::env::var("HOME").ok()?;
    Some(
        std::path::PathBuf::from(home)
            .join(".docker")
            .join("models")
            .to_string_lossy()
            .into_owned(),
    )
}

/// Go `confirmRemoveCorruptPartial`: asks, in interactive mode, whether to
/// delete a corrupted partial download. In non-interactive mode it returns
/// false so files are never removed without explicit consent.
async fn confirm_remove_corrupt_partial(
    ctx: &Context,
    out: &mut (dyn Write + Send),
    path: &str,
    size: i64,
) -> bool {
    let prompt = pull_prompt(ctx);
    if !prompt.is_terminal() {
        return false;
    }
    let _ = write!(
        out,
        "\nThe pull failed because a partially downloaded copy is corrupted:\n  {path} ({})\n",
        humanize_bytes(size)
    );
    let _ = write!(out, "Remove it and retry the pull? ([y]es/[n]o): ");
    let response = match prompt.read_line(ctx).await {
        Ok(response) => response,
        Err(_) => return false,
    };
    let response = response.trim().to_lowercase();
    response == "y" || response == "yes"
}

/// Go `humanizeBytes`: formats a byte count using binary (IEC) units.
pub(crate) fn humanize_bytes(n: i64) -> String {
    const UNIT: i64 = 1024;
    if n < UNIT {
        return format!("{n} B");
    }
    let mut div = UNIT;
    let mut exp = 0usize;
    let mut v = n / UNIT;
    while v >= UNIT {
        v /= UNIT;
        div *= UNIT;
        exp += 1;
    }
    // Go indexes "KMGTPE"[exp] and would panic past EiB; RU degrades to '?'.
    let unit_char = "KMGTPE".chars().nth(exp).unwrap_or('?');
    format!("{:.1} {unit_char}iB", n as f64 / div as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::dmr::dmrmodels::{
        context_with_docker_connection, with_docker_cli, DockerCli, DockerCliError,
    };
    use crate::provider::dmr::testutil::{env_lock, EnvGuard};
    use ruagent_core::Error;

    /// Go `testQwenBlobURL` (pull_test.go).
    const TEST_QWEN_BLOB_URL: &str = "https://production.cloudfront.docker.com/registry-v2/docker/registry/v2/blobs/sha256/b5/b505f0cf69207567fdc6acec5a6d36303673a7da8cddf030f041677c85681729/data?Expires=1&Signature=x";
    const DIGEST: &str = "b505f0cf69207567fdc6acec5a6d36303673a7da8cddf030f041677c85681729";

    /// Go's shell `docker` shim, replaced by an injectable fake (same
    /// adaptation as the dmrmodels CLI tests): records every invocation and
    /// fails/succeeds per the Go script's behavior.
    struct FakeCli {
        calls: Mutex<Vec<Vec<String>>>,
        /// When set, every invocation fails with this stderr (Go's 416 shim).
        fail_with: Option<String>,
        /// stdout returned by successful non-inspect invocations (Go's
        /// `printf 'download progress\n'`).
        success_stdout: String,
    }

    impl FakeCli {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                fail_with: None,
                success_stdout: String::new(),
            })
        }

        /// Every invocation fails with this stderr (Go's 416 shim).
        fn failing(stderr: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                fail_with: Some(stderr.into()),
                success_stdout: String::new(),
            })
        }

        /// Successful non-inspect invocations return this stdout (Go's
        /// `printf 'download progress\n'`).
        fn with_stdout(stdout: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                fail_with: None,
                success_stdout: stdout.into(),
            })
        }
    }

    #[async_trait]
    impl DockerCli for FakeCli {
        async fn run(
            &self,
            _ctx: &Context,
            args: &[String],
        ) -> std::result::Result<String, DockerCliError> {
            self.calls.lock().await.push(args.to_vec());
            if let Some(stderr) = &self.fail_with {
                return Err(DockerCliError {
                    args: args.to_vec(),
                    stderr: stderr.clone(),
                    exit: "exit status 1".to_string(),
                });
            }
            // Go shim: `[ "$3" = "inspect" ] && exit 1` (or `$2` without a
            // connection arg) — inspect fails so the model is "not pulled".
            if args.iter().any(|a| a == "inspect") {
                return Err(DockerCliError {
                    args: args.to_vec(),
                    stderr: String::new(),
                    exit: "exit status 1".to_string(),
                });
            }
            Ok(self.success_stdout.clone())
        }
    }

    /// Test output sink that keeps the written bytes readable (Go's
    /// `bytes.Buffer` stand-in for the redirected pull output).
    #[derive(Clone, Default)]
    struct TestBuf(Arc<std::sync::Mutex<Vec<u8>>>);

    impl TestBuf {
        fn contents(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).expect("utf8")
        }
    }

    impl Write for TestBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Non-terminal by default (Go's piped-stdin trick makes
    /// `term.IsTerminal` false so the pull proceeds automatically).
    struct FakePrompt {
        terminal: bool,
        lines: Mutex<std::collections::VecDeque<String>>,
    }

    impl FakePrompt {
        fn non_terminal() -> Arc<Self> {
            Arc::new(Self {
                terminal: false,
                lines: Mutex::new(std::collections::VecDeque::new()),
            })
        }
    }

    #[async_trait]
    impl PullPrompt for FakePrompt {
        fn is_terminal(&self) -> bool {
            self.terminal
        }

        async fn read_line(&self, _ctx: &Context) -> std::io::Result<String> {
            self.lines
                .lock()
                .await
                .pop_front()
                .ok_or_else(|| std::io::Error::other("no more input"))
        }
    }

    /// Port of `TestCorruptPartial` (pull_test.go): 3 Go subcases inline.
    /// Go's `t.Setenv("DOCKER_CONFIG", ...)` → `EnvGuard` under `env_lock`.
    #[test]
    fn corrupt_partial_detection() {
        // "non-416 failure is ignored"
        assert!(corrupt_partial("Error: MANIFEST_UNKNOWN - Model not found").is_none());

        let _lock = env_lock();

        // "416 but no matching incomplete file"
        let cfg = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set("DOCKER_CONFIG", cfg.path().to_str().expect("utf8"));
        let detail = format!("writing blob: ... GET {TEST_QWEN_BLOB_URL}: 416 Requested Range Not Satisfiable");
        assert!(corrupt_partial(&detail).is_none());

        // "416 with a matching incomplete file is detected"
        let cfg = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set("DOCKER_CONFIG", cfg.path().to_str().expect("utf8"));
        let blob_dir = cfg.path().join("models").join("blobs").join("sha256");
        std::fs::create_dir_all(&blob_dir).expect("mkdir");
        let partial = blob_dir.join(format!("{DIGEST}.incomplete"));
        std::fs::write(&partial, b"0123456789").expect("write");

        let detail = format!(
            "writing blob: read first byte: ... GET {TEST_QWEN_BLOB_URL}: 416 Requested Range Not Satisfiable"
        );
        let (path, size) = corrupt_partial(&detail).expect("detected");
        assert_eq!(path, partial.to_string_lossy());
        assert_eq!(size, 10);
    }

    /// Port of `TestBuildPullErrorMessage_CorruptPartial` (pull_test.go).
    #[test]
    fn build_pull_error_message_corrupt_partial() {
        let partial = "/home/u/.docker/models/blobs/sha256/b505f0cf.incomplete";
        let msg = build_pull_error_message(
            "ai/qwen3",
            "... 416 Requested Range Not Satisfiable",
            partial,
            Some("exit status 1"),
        );

        assert!(msg.contains("Remove the corrupted partial download"));
        assert!(msg.contains(&format!("rm {partial}")));
        assert!(msg.contains("docker model pull ai/qwen3"));
        // The generic "docker model rm" hint is replaced by the targeted one.
        assert!(!msg.contains("docker model rm ai/qwen3"));
    }

    /// Port of `TestHumanizeBytes` (pull_test.go).
    #[test]
    fn humanize_bytes_formats() {
        assert_eq!(humanize_bytes(512), "512 B");
        assert_eq!(humanize_bytes(1024), "1.0 KiB");
        assert_eq!(humanize_bytes(6677640642), "6.2 GiB");
    }

    /// Port of `TestCleanPullStderr` (pull_test.go): 5 Go subcases inline.
    #[test]
    fn clean_pull_stderr_normalizes() {
        // "empty input"
        assert_eq!(clean_pull_stderr(""), "");
        assert_eq!(clean_pull_stderr("   \n\n  \n"), "");

        // "keeps the 416 failure line"
        let raw = "Downloaded 90.68MB of 91.74MB\nFailed to pull model: Error: writing blob: ... 416 Requested Range Not Satisfiable\n";
        let got = clean_pull_stderr(raw);
        assert!(got.contains("416 Requested Range Not Satisfiable"));

        // "collapses carriage-return progress rewrites"
        let raw = "Downloaded 1MB\rDownloaded 50MB\rDownloaded 91MB";
        let got = clean_pull_stderr(raw);
        assert_eq!(got, "Downloaded 91MB");
        assert!(!got.contains("Downloaded 1MB"));
        assert!(!got.contains("Downloaded 50MB"));

        // "strips ANSI escape sequences"
        let raw = "\u{1b}[32mpulling\u{1b}[0m\n\u{1b}[1mError:\u{1b}[0m boom";
        let got = clean_pull_stderr(raw);
        assert!(!got.contains('\u{1b}'));
        assert!(got.contains("Error: boom"));

        // "keeps only the last few lines"
        let lines: Vec<String> = (0..25).map(|i| format!("line-{i:02}")).collect();
        let got = clean_pull_stderr(&lines.join("\n"));
        assert!(got.split('\n').count() <= MAX_PULL_STDERR_LINES);
        // The last line survives, early lines are dropped.
        assert!(got.contains("line-24"));
        assert!(!got.contains("line-00"));
        assert!(!got.contains("line-19"));
    }

    /// Port of `TestPullFailedError` (pull_test.go): 5 Go subcases inline.
    /// The "errors.As matches and Unwrap returns the cause" subcase becomes
    /// an `Error::Other` round-trip: RU has no errors.As, but the typed
    /// error must survive the anyhow wrap and its cause text stay reachable.
    #[test]
    fn pull_failed_error_renders_and_unwraps() {
        // "renders model, detail and remediation"
        let err = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: "Error: writing blob: ... 416 Requested Range Not Satisfiable".to_string(),
            cause: Some("exit status 1".to_string()),
            corrupt_partial: String::new(),
        };
        let msg = err.to_string();

        assert!(msg.contains("failed to pull model ai/qwen3"));
        assert!(msg.contains("416 Requested Range Not Satisfiable"));
        assert!(msg.contains("docker model rm ai/qwen3"));
        assert!(msg.contains("docker model pull ai/qwen3"));
        assert!(msg.contains("docker model ls"));
        // The new message must not reintroduce the old opaque wrapper.
        assert!(!msg.contains("failed to get models:"));

        // "empty detail falls back to the cause and stays actionable"
        let err = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: String::new(),
            cause: Some("exit status 1".to_string()),
            corrupt_partial: String::new(),
        };
        let msg = err.to_string();

        assert!(msg.contains("failed to pull model ai/qwen3"));
        assert!(msg.contains("exit status 1"));
        assert!(msg.contains("docker model rm ai/qwen3"));
        assert!(!msg.trim().is_empty());

        // "empty detail and nil cause is still non-empty"
        let err = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: String::new(),
            cause: None,
            corrupt_partial: String::new(),
        };
        let msg = err.to_string();
        assert!(msg.contains("failed to pull model ai/qwen3"));
        assert!(msg.contains("docker model rm ai/qwen3"));

        // "errors.As matches and Unwrap returns the cause" (adapted)
        let cause = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: String::new(),
            cause: Some("exit status 1".to_string()),
            corrupt_partial: String::new(),
        };
        let wrapped: Error = Error::Other(cause.into());
        let pfe = match &wrapped {
            Error::Other(e) => e
                .downcast_ref::<PullFailedError>()
                .expect("PullFailedError survives the wrap"),
            other => panic!("expected Error::Other, got {other:?}"),
        };
        assert_eq!(pfe.model, "ai/qwen3");
        assert_eq!(pfe.cause.as_deref(), Some("exit status 1"));

        // "summary is a concise one-liner"
        let err = PullFailedError {
            model: "ai/qwen3".to_string(),
            detail: "noisy\nmultiline\ndetail".to_string(),
            cause: None,
            corrupt_partial: String::new(),
        };
        let summary = err.model_pull_error_summary();
        assert_eq!(summary, "failed to pull model ai/qwen3");
        assert!(!summary.contains('\n'));
    }

    /// Adapted port of `TestPullUsesSelectedDockerConnection`
    /// (pull_test.go). Go drives a shell `docker` shim via PATH +
    /// `DMR_ARGS_FILE` and asserts the recorded argv file; the RU fake CLI
    /// records the same argv lists, and the expected joined form matches
    /// Go's `"--context=desktop-test model inspect ai/test\n..."`.
    #[tokio::test]
    async fn pull_uses_selected_docker_connection() {
        let cli = FakeCli::new();
        let ctx = context_with_docker_connection(
            &Context::background(),
            vec!["--context=desktop-test".to_string()],
            None,
        );
        let ctx = with_docker_cli(&ctx, cli.clone());

        let mut out = std::io::sink();
        let mut err_sink = std::io::sink();
        pull_to(&ctx, "ai/test", &mut out, &mut err_sink)
            .await
            .expect("no error");

        let calls = cli.calls.lock().await;
        assert_eq!(
            calls.len(),
            2,
            "inspect then pull: {calls:?}"
        );
        assert_eq!(
            calls[0],
            vec!["--context=desktop-test", "model", "inspect", "ai/test"]
        );
        assert_eq!(
            calls[1],
            vec!["--context=desktop-test", "model", "pull", "ai/test"]
        );
    }

    /// Adapted port of `TestPullSelectedConnectionDoesNotRecoverLocalPartial`
    /// (pull_test.go): 2 Go loop variants inline. An injected connection may
    /// point at a remote runner or another config dir, so the local
    /// ".incomplete" file must NOT be touched even though it matches the 416
    /// digest.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // serializes env mutation across awaits; matches the dmrmodels env tests
    async fn pull_selected_connection_does_not_recover_local_partial() {
        let _lock = env_lock();
        let local_config = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(
            "DOCKER_CONFIG",
            local_config.path().to_str().expect("utf8"),
        );
        let blob_dir = local_config
            .path()
            .join("models")
            .join("blobs")
            .join("sha256");
        std::fs::create_dir_all(&blob_dir).expect("mkdir");
        let partial = blob_dir.join(format!("{DIGEST}.incomplete"));
        std::fs::write(&partial, b"unrelated download").expect("write");

        let fail_stderr =
            format!("{TEST_QWEN_BLOB_URL}: 416 Requested Range Not Satisfiable");
        let variants: Vec<Vec<String>> = vec![
            vec!["--context=remote-desktop".to_string()],
            vec![
                "--context=desktop-linux".to_string(),
                format!("--config={}", tempfile::tempdir().expect("tempdir").path().display()),
            ],
        ];
        for args in variants {
            let cli = FakeCli::failing(fail_stderr.clone());
            let ctx = context_with_docker_connection(&Context::background(), args, None);
            let ctx = with_docker_cli(&ctx, cli);

            let mut out = std::io::sink();
            let mut err_sink = std::io::sink();
            let err = pull_to(&ctx, "ai/test", &mut out, &mut err_sink)
                .await
                .expect_err("pull must fail");
            let failure = match &err {
                Error::Other(e) => e
                    .downcast_ref::<PullFailedError>()
                    .expect("PullFailedError"),
                other => panic!("{other:?}"),
            };
            assert!(failure.corrupt_partial.is_empty());
            assert!(!err.to_string().contains(partial.to_string_lossy().as_ref()));
            let data = std::fs::read(&partial).expect("read");
            assert_eq!(data, b"unrelated download");
        }
    }

    /// Adapted port of `TestAutomaticPullOutputCanBeRedirected`
    /// (pull_test.go). Go swaps `os.Stdin` for a pipe (non-terminal) and
    /// redirects pull output into a buffer via `WithPullOutput`; RU injects
    /// the non-terminal [`FakePrompt`] and a [`PullOutput`] buffer instead.
    #[tokio::test]
    async fn automatic_pull_output_can_be_redirected() {
        let cli = FakeCli::with_stdout("download progress\n");
        let prompt = FakePrompt::non_terminal();
        let buf = TestBuf::default();
        let out: PullOutput = Arc::new(Mutex::new(buf.clone()));

        let ctx = Context::background();
        let ctx = with_docker_cli(&ctx, cli);
        let ctx = with_pull_prompt(&ctx, prompt);
        let ctx = with_pull_output(&ctx, out);

        pull_docker_model_if_needed(&ctx, "ai/test")
            .await
            .expect("no error");

        let diagnostics = buf.contents();
        assert!(diagnostics.contains("Pulling model ai/test"));
        assert!(diagnostics.contains("download progress"));
        assert!(diagnostics.contains("pulled successfully"));
    }
}