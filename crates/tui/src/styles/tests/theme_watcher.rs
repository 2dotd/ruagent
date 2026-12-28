//! Port of `theme_watcher_test.go`. `testing/synctest` → tokio paused time;
//! fake fsnotify watchers → an mpsc channel fed into `watch_loop`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::styles::theme_watcher::{Op, WatchEvent};
use crate::styles::{ThemeWatcher, DEFAULT_THEME_REF};

fn channel_watcher(dir: &std::path::Path) -> (ThemeWatcher, mpsc::UnboundedReceiver<String>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let watcher = ThemeWatcher::new(move |_, r| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(r);
        }
    })
    .with_themes_dir(dir);
    (watcher, rx)
}

struct Running {
    cancel: CancellationToken,
    done: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn run_watcher(watcher: &ThemeWatcher, theme_ref: &str) -> Running {
    let cancel = CancellationToken::new();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
    let w = watcher.clone();
    let r = theme_ref.to_string();
    let c = cancel.clone();
    let done = tokio::spawn(async move {
        w.run(c, &r, Some(Box::new(move || {
            let _ = ready_tx.send(());
        })))
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), ready_rx)
        .await
        .expect("theme watcher did not attach")
        .expect("ready dropped");
    Running { cancel, done }
}

async fn stop(r: Running) {
    r.cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), r.done)
        .await
        .expect("theme watcher did not return")
        .unwrap()
        .unwrap();
}

async fn recv_within(rx: &mut mpsc::UnboundedReceiver<String>, secs: u64) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await.ok().flatten()
}

#[tokio::test]
async fn run_noop() {
    for r in [DEFAULT_THEME_REF, "missing", "user:missing"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("default.yaml"), "ignored").unwrap();
        let watcher = ThemeWatcher::new(|_, _| async { panic!("unexpected theme change") }).with_themes_dir(dir.path());
        let ready = Arc::new(Mutex::new(false));
        let flag = ready.clone();
        let res = watcher
            .run(CancellationToken::new(), r, Some(Box::new(move || *flag.lock().unwrap() = true)))
            .await;
        assert!(res.is_ok());
        assert!(!*ready.lock().unwrap(), "{r}: no-op run must not signal ready");
    }
}

#[tokio::test]
async fn run_canceled_context() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("test.yaml"), "").unwrap();
    let watcher = ThemeWatcher::default().with_themes_dir(dir.path());
    let cancel = CancellationToken::new();
    cancel.cancel();
    watcher
        .run(cancel, "test", Some(Box::new(|| panic!("canceled watcher became ready"))))
        .await
        .unwrap();
}

#[tokio::test]
async fn run_file_changes() {
    for (name, r, file) in [
        ("user theme", "user:test", "test.yaml"),
        ("yml extension", "test", "test.yml"),
        ("builtin override", "tokyo-night", "tokyo-night.yaml"),
        ("explicit user default", "user:default", "default.yaml"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file);
        std::fs::write(&path, "initial").unwrap();
        let (watcher, mut rx) = channel_watcher(dir.path());
        let running = run_watcher(&watcher, r).await;
        std::fs::write(&path, "this is: [not: valid yaml").unwrap();
        assert_eq!(recv_within(&mut rx, 5).await.as_deref(), Some(r), "{name}");
        stop(running).await;
    }
}

#[tokio::test]
async fn concurrent_runs() {
    for same_theme in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.yaml");
        let second = dir.path().join("second.yaml");
        std::fs::write(&first, "").unwrap();
        std::fs::write(&second, "").unwrap();
        let second_ref = if same_theme { "first" } else { "second" };
        let (watcher, mut rx) = channel_watcher(dir.path());
        let run1 = run_watcher(&watcher, "first").await;
        let run2 = run_watcher(&watcher, second_ref).await;

        let mut seen = std::collections::HashMap::<String, usize>::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, "second").unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Some(r)) => {
                    *seen.entry(r).or_default() += 1;
                    while let Ok(r) = rx.try_recv() {
                        *seen.entry(r).or_default() += 1;
                    }
                }
                Ok(None) => panic!("channel closed"),
                Err(_) => {
                    std::fs::write(&first, "first").unwrap();
                    std::fs::write(&second, "second").unwrap();
                }
            }
            let ok = if same_theme {
                seen.get("first").copied().unwrap_or(0) >= 2
            } else {
                seen.contains_key("first") && seen.contains_key("second")
            };
            if ok {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "same_theme={same_theme}: {seen:?}");
        }

        stop(run1).await;
        assert!(!run2.done.is_finished(), "canceling the first run stopped the second");
        while rx.try_recv().is_ok() {}
        let remaining = if same_theme { &first } else { &second };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        std::fs::write(remaining, "still watching").unwrap();
        let got = loop {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Some(r)) => break r,
                Ok(None) => panic!("channel closed"),
                Err(_) => {
                    std::fs::write(remaining, "still watching").unwrap();
                }
            }
            assert!(tokio::time::Instant::now() < deadline);
        };
        assert_eq!(got, second_ref);
        stop(run2).await;
    }
}

fn spawn_loop(
    watcher: ThemeWatcher,
    cancel: CancellationToken,
    theme_ref: &'static str,
    path: PathBuf,
) -> (mpsc::UnboundedSender<WatchEvent>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move { watcher.watch_loop(cancel, theme_ref, &path, rx).await });
    (tx, handle)
}

#[tokio::test(start_paused = true)]
async fn debounce() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.yaml");
    std::fs::write(&path, "").unwrap();
    let (watcher, mut rx) = channel_watcher(dir.path());
    let cancel = CancellationToken::new();
    let (events, handle) = spawn_loop(watcher, cancel.clone(), "user:test", path.clone());

    for _ in 0..3 {
        events.send(WatchEvent { name: path.clone(), op: Op::Write }).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(rx.try_recv().is_err());
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::task::yield_now().await;
    assert_eq!(rx.recv().await.as_deref(), Some("user:test"));
    assert!(rx.try_recv().is_err());

    events.send(WatchEvent { name: path.clone(), op: Op::Write }).unwrap();
    tokio::task::yield_now().await;
    cancel.cancel();
    handle.await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(rx.try_recv().is_err(), "pending debounce must not outlive cancellation");
}

#[tokio::test(start_paused = true)]
async fn events_table() {
    for (name, op, other, deleted, signal) in [
        ("write", Op::Write, false, false, true),
        ("atomic save", Op::Create, false, false, true),
        ("rename", Op::Rename, false, false, true),
        ("delete and recreate", Op::Remove, false, false, true),
        ("deleted", Op::Remove, false, true, false),
        ("unrelated file", Op::Write, true, false, false),
        ("unrelated creation", Op::Create, true, false, false),
        ("chmod", Op::Chmod, false, false, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.yaml");
        if !deleted {
            std::fs::write(&path, "").unwrap();
        }
        let (watcher, mut rx) = channel_watcher(dir.path());
        let cancel = CancellationToken::new();
        let (events, handle) = spawn_loop(watcher, cancel.clone(), "test", path.clone());
        let event_path = if other { dir.path().join("other.yaml") } else { path.clone() };
        events.send(WatchEvent { name: event_path, op }).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        let got: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        if signal {
            assert_eq!(got, vec!["test".to_string()], "{name}");
        } else {
            assert!(got.is_empty(), "{name}: {got:?}");
        }
        cancel.cancel();
        handle.await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn cancel_blocked_notification() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.yaml");
    std::fs::write(&path, "").unwrap();
    let cancel = CancellationToken::new();
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
    let expected = cancel.clone();
    let watcher = ThemeWatcher::new(move |run_cancel: CancellationToken, _| {
        let entered_tx = entered_tx.clone();
        let expected = expected.clone();
        async move {
            // Same token as the run (Go asserts the same context).
            assert!(!run_cancel.is_cancelled() && !expected.is_cancelled());
            let _ = entered_tx.send(());
            run_cancel.cancelled().await;
        }
    });
    let (events, handle) = spawn_loop(watcher, cancel.clone(), "test", path.clone());
    events.send(WatchEvent { name: path, op: Op::Write }).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    entered_rx.recv().await.unwrap();
    cancel.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn noop_does_not_signal_ready() {
    let dir = tempfile::tempdir().unwrap();
    let watcher = ThemeWatcher::default().with_themes_dir(dir.path());
    for r in [DEFAULT_THEME_REF, "missing"] {
        watcher
            .run(CancellationToken::new(), r, Some(Box::new(|| panic!("no-op watcher became ready"))))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn file_replacement() {
    for atomic_save in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.yaml");
        std::fs::write(&path, "initial").unwrap();
        let (watcher, mut rx) = channel_watcher(dir.path());
        let running = run_watcher(&watcher, "test").await;
        if atomic_save {
            let tmp = dir.path().join("replacement.yaml");
            std::fs::write(&tmp, "replacement").unwrap();
            std::fs::rename(&tmp, &path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, "replacement").unwrap();
        }
        for i in 0..2 {
            if i > 0 {
                std::fs::write(&path, "updated again").unwrap();
            }
            assert_eq!(
                recv_within(&mut rx, 5).await.as_deref(),
                Some("test"),
                "atomic_save={atomic_save} round {i}"
            );
        }
        stop(running).await;
    }
}
