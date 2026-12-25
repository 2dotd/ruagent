//! Ports of `progress_test.go` and `progress_lifecycle_test.go`. Go's
//! `testing/synctest` virtual time becomes `#[tokio::test(start_paused)]`;
//! blocking writers run on a multi-threaded runtime.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_platform::environment::Provider as EnvProvider;
use tokio::sync::{mpsc, Semaphore};
use tokio_util::sync::CancellationToken;

use super::support::*;
use crate::evaluation::build::ImageKey;
use crate::evaluation::progress::ProgressBar;
use crate::evaluation::*;

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn test_progress_run_cancellation() {
    for tty in [false, true] {
        let out = Buf::new();
        let progress = Arc::new(ProgressBar::new(out.shared(), out.shared(), 0, 2, tty));
        let stop = CancellationToken::new();
        let task = tokio::spawn({
            let (p, s) = (progress.clone(), stop.clone());
            async move { p.run(s).await }
        });
        settle().await;
        assert!(!task.is_finished(), "progress returned before cancellation");

        tokio::time::sleep(Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(!out.text().is_empty(), tty, "only TTY output is rendered periodically");

        progress.complete("first", true);
        progress.print_result(&CaseResult { title: "first".into(), ..Default::default() });
        progress.complete("second", false);
        progress.print_result(&CaseResult { title: "second".into(), error: "failed".into(), ..Default::default() });
        stop.cancel();
        task.await.unwrap();

        let output = out.text();
        assert!(output.contains("100% (2/2)"), "{output}");
        assert!(output.ends_with('\n'));
        assert!(output.find("second").unwrap() < output.rfind("100% (2/2)").unwrap());
        assert_eq!(output.matches("100% (2/2)").count(), 1);

        let len = output.len();
        tokio::time::sleep(Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(out.text().len(), len, "no writes after run returns");
    }
}

#[tokio::test]
async fn test_progress_run_already_canceled() {
    let out = Buf::new();
    let progress = ProgressBar::new(Arc::new(Discard), out.shared(), 0, 0, false);
    let stop = CancellationToken::new();
    stop.cancel();
    progress.run(stop).await;
    assert!(out.text().contains("0% (0/0)"));
    assert_eq!(out.text().matches('\n').count(), 1);
}

#[tokio::test(start_paused = true)]
async fn test_progress_run_independent_lifetimes() {
    let out = Buf::new();
    let progress = Arc::new(ProgressBar::new(Arc::new(Discard), out.shared(), 0, 1, false));
    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let spawn = |t: CancellationToken| {
        let p = progress.clone();
        tokio::spawn(async move { p.run(t).await })
    };
    let (first_task, second_task) = (spawn(first.clone()), spawn(second.clone()));
    settle().await;

    first.cancel();
    first_task.await.unwrap();
    settle().await;
    assert!(!second_task.is_finished(), "canceling one run stopped another");
    assert_eq!(out.text().matches('\n').count(), 1);

    progress.complete("result", true);
    second.cancel();
    second_task.await.unwrap();
    assert!(out.text().contains("100% (1/1)"));
    assert_eq!(out.text().matches('\n').count(), 2);
}

#[tokio::test(start_paused = true)]
async fn test_progress_run_concurrent_results() {
    const COUNT: usize = 20;
    let out = Buf::new();
    let progress = Arc::new(ProgressBar::new(out.shared(), out.shared(), 0, COUNT, true));
    let stop = CancellationToken::new();
    let task = tokio::spawn({
        let (p, s) = (progress.clone(), stop.clone());
        async move { p.run(s).await }
    });
    let finish = Arc::new(Semaphore::new(0));
    let workers: Vec<_> = (0..COUNT)
        .map(|i| {
            let (p, finish) = (progress.clone(), finish.clone());
            tokio::spawn(async move {
                let title = format!("result-{i}");
                p.set_running(&title);
                finish.acquire().await.unwrap().forget();
                p.complete(&title, true);
                p.print_result(&CaseResult { title, ..Default::default() });
            })
        })
        .collect();
    settle().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    settle().await;
    assert!(out.text().contains("+19 more"), "render while every worker is active");
    finish.add_permits(COUNT);
    for w in workers {
        w.await.unwrap();
    }
    stop.cancel();
    task.await.unwrap();
    let text = out.text();
    assert!(text.contains("100% (20/20)"));
    assert_eq!(text.matches("$0.000000").count(), COUNT);
    assert_eq!(text.matches("100% (20/20)").count(), 1);
}

#[test]
fn render_layout_matches_go() {
    let out = Buf::new();
    let p = ProgressBar::new(out.shared(), out.shared(), 0, 4, false);
    p.complete("a", true);
    p.print_result(&CaseResult { title: "a".into(), ..Default::default() });
    p.complete("b", false);
    p.print_result(&CaseResult { title: "b".into(), size_expected: "M".into(), size: "S".into(), ..Default::default() });
    p.set_running("a very long running evaluation name");
    p.render(true);
    let last = out.text().lines().last().unwrap().to_string();
    // Go sizes the name budget with len(status) in bytes.
    assert_eq!(last, "[█████░░░░░]  50% (2/4) ✓1 ✗1 (size ✗1) | a ve…");
}

/// Go `progressResultWriter`: cancels when the "Running " line is written.
struct CancelOnRunning {
    buf: Buf,
    cancel: Option<CancellationToken>,
}

impl Writer for CancelOnRunning {
    fn write_str(&self, s: &str) {
        if s.starts_with("Running ") {
            if let Some(c) = &self.cancel {
                c.cancel();
            }
        }
        self.buf.write_str(s);
    }
}

fn cached_runner(dir: &std::path::Path, rc: RuntimeConfig, cfg: Config) -> Runner {
    let runner = Runner::new(Some(FileSource::new(path_str(&dir.join("agent.yaml")))), Some(&rc), cfg);
    // Exercise the real worker path without building images.
    runner.image_cache.lock().unwrap().insert(ImageKey::default(), "cached-image".into());
    runner
}

#[tokio::test]
async fn test_runner_progress_final_output() {
    for (name, count, cancel) in [("empty", 0, false), ("worker errors", 2, false), ("cancellation", 2, true)] {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..count {
            std::fs::write(dir.path().join(format!("eval-{i}.json")), "{}").unwrap();
        }
        let fake = FakeRunner::new(|_| Err(CommandError::Start(std::io::Error::new(std::io::ErrorKind::NotFound, "missing-runtime: not found"))));
        let runner = cached_runner(
            dir.path(),
            run_config(&fake),
            Config { evals_dir: path_str(dir.path()), concurrency: 2, ..Default::default() },
        );
        let ctx = Context::background();
        let out = Arc::new(CancelOnRunning { buf: Buf::new(), cancel: cancel.then(|| ctx.cancel.clone()) });
        let (results, err) = runner.run(&ctx, Arc::new(Discard), out.clone(), false).await;
        if cancel {
            assert!(err.unwrap_err().is_canceled(), "{name}");
        } else {
            err.unwrap();
        }
        assert_eq!(results.len(), count, "{name}");
        let completed = if cancel { 0 } else { count };
        let text = out.buf.text();
        let last = text.trim().lines().last().unwrap();
        assert!(last.contains(&format!("({completed}/{count})")), "{name}: final progress must be written before Run returns: {text}");
        if !cancel {
            assert!(results.iter().all(|r| !r.error.is_empty()), "{name}");
        }
    }
}

/// Go `progressGateEnvironment`: blocks the worker inside its env lookup.
struct GateEnv {
    entered: mpsc::UnboundedSender<()>,
    release: Arc<Semaphore>,
}

#[async_trait]
impl EnvProvider for GateEnv {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        if name == "PROGRESS_TEST_BARRIER" {
            let _ = self.entered.send(());
            self.release.acquire().await.unwrap().forget();
        }
        None
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_runner_progress_cancellation_waits_for_worker() {
    for tty in [false, true] {
        let dir = temp_dir_with(&[("eval.json", "{}")]);
        let (tx, mut entered) = mpsc::unbounded_channel();
        let release = Arc::new(Semaphore::new(0));
        let fake = FakeRunner::new(|_| Err(CommandError::Canceled));
        let rc = RuntimeConfig {
            env_provider: Some(Arc::new(GateEnv { entered: tx, release: release.clone() })),
            command_runner: Some(fake.arc()),
            ..Default::default()
        };
        let runner = Arc::new(cached_runner(
            dir.path(),
            rc,
            Config {
                evals_dir: path_str(dir.path()),
                concurrency: 1,
                env_vars: strings(&["PROGRESS_TEST_BARRIER"]),
                ..Default::default()
            },
        ));
        let ctx = Context::background();
        let (out, terminal) = (Buf::new(), Buf::new());
        let task = tokio::spawn({
            let (runner, ctx, out, terminal) = (runner.clone(), ctx.clone(), out.clone(), terminal.clone());
            async move { runner.run(&ctx, terminal.shared(), out.shared(), tty).await }
        });
        entered.recv().await.unwrap();
        ctx.cancel.cancel();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // TTY refreshes may show 0/1, but only the final render adds a newline.
        assert!(!terminal.text().contains('\n'));
        assert!(!out.text().contains("(0/1)"), "parent cancellation must not trigger a premature final render");
        assert!(!task.is_finished(), "Run returned before its worker stopped");

        release.add_permits(1);
        let (results, err) = task.await.unwrap();
        assert!(err.unwrap_err().is_canceled());
        assert_eq!(results.len(), 1);
        assert!(!results[0].error.is_empty());
        let output = if tty {
            assert!(!out.text().contains("(1/1)"));
            let t = terminal.text();
            assert_eq!(t.matches('\n').count(), 1);
            t
        } else {
            assert!(terminal.text().is_empty());
            let o = out.text();
            assert!(o.find("starting ").unwrap() < o.rfind("100% (1/1)").unwrap(), "the worker error must precede final progress");
            o
        };
        assert!(output.contains("100% (1/1)"));
        assert_eq!(output.matches("100% (1/1)").count(), 1);
    }
}

/// Go `progressFinalWriter`: blocks the final "(0/0)" write until released.
struct BlockingFinal {
    buf: Buf,
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Writer for BlockingFinal {
    fn write_str(&self, s: &str) {
        if s.contains("(0/0)") {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = self.release.lock().unwrap().recv();
        }
        self.buf.write_str(s);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_runner_progress_joins_final_write() {
    let dir = tempfile::tempdir().unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let out = Arc::new(BlockingFinal { buf: Buf::new(), entered: Mutex::new(Some(entered_tx)), release: Mutex::new(release_rx) });
    let runner = Arc::new(Runner::new(None, None, Config { evals_dir: path_str(dir.path()), concurrency: 1, ..Default::default() }));
    let task = tokio::spawn({
        let (runner, out) = (runner.clone(), out.clone());
        async move { runner.run(&Context::background(), Arc::new(Discard), out, false).await }
    });
    tokio::task::spawn_blocking(move || entered_rx.recv().unwrap()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!task.is_finished(), "Run returned before the final write completed");
    release_tx.send(()).unwrap();
    let (_, err) = task.await.unwrap();
    err.unwrap();
    assert!(out.buf.text().ends_with('\n'));
    assert_eq!(out.buf.text().matches("(0/0)").count(), 1);
}
