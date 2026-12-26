//! Port of `cmd/root/run_event_hooks_test.go` plus Rust-only edge cases.
//!
//! `TestParseOnEventFlags` / `TestParseOnEventFlags_BadFormat` are ported in
//! `run::tests` (the parsing half lives in `super::super::run`; see
//! docs/port/cli.md).

use super::*;
use crate::test_support::{lock, EnvGuard};

/// Go `TestBoundedWriter_CapsAtMaxHookOutput`.
#[test]
fn bounded_writer_caps_at_max_hook_output() {
    let b = BoundedWriter::default();

    let almost = vec![b'a'; MAX_HOOK_OUTPUT - 3];
    assert_eq!(b.write(&almost), MAX_HOOK_OUTPUT - 3);

    // A write that straddles the cap is fully accepted from the caller's
    // perspective (so a copy loop doesn't error) but only the bytes up to
    // the cap are retained.
    assert_eq!(b.write(b"bbbbbb"), 6);

    // Subsequent writes past the cap are silently discarded.
    assert_eq!(b.write(b"ccccc"), 5);

    let got = b.string();
    assert_eq!(got.len(), MAX_HOOK_OUTPUT);
    assert!(got.starts_with(&"a".repeat(MAX_HOOK_OUTPUT - 3)));
    assert!(got.ends_with("bbb"));
}

/// Rust-only: an empty write changes nothing.
#[test]
fn bounded_writer_empty_write_is_noop() {
    let b = BoundedWriter::default();
    assert_eq!(b.write(b""), 0);
    assert!(b.string().is_empty());
}

/// Rust-only: a single write larger than the cap keeps only its first
/// MAX_HOOK_OUTPUT bytes.
#[test]
fn bounded_writer_single_oversized_write() {
    let b = BoundedWriter::default();
    let huge = vec![b'x'; MAX_HOOK_OUTPUT * 2];
    assert_eq!(b.write(&huge), huge.len());
    let got = b.string();
    assert_eq!(got.len(), MAX_HOOK_OUTPUT);
    assert!(got.bytes().all(|c| c == b'x'));
}

/// Rust-only: the two exec copy streams writing concurrently stay within
/// the soft cap (Go: at most one in-flight chunk per stream may slip past).
#[test]
fn bounded_writer_concurrent_streams_stay_bounded() {
    let b = Arc::new(BoundedWriter::default());
    let mut handles = Vec::new();
    for _ in 0..2 {
        let b = Arc::clone(&b);
        handles.push(std::thread::spawn(move || {
            for _ in 0..128 {
                b.write(&[b'y'; 512]);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let len = b.string().len();
    assert!(len >= MAX_HOOK_OUTPUT, "{len} under cap");
    assert!(len <= MAX_HOOK_OUTPUT + 2 * 512, "{len} over soft cap");
}

/// Go's match rule: `*` matches every event type.
#[test]
fn matching_star_matches_any_type() {
    let hooks = EventHooks::new(vec![OnEventHook {
        event_type: "*".into(),
        command: "cat".into(),
    }])
    .unwrap();
    assert_eq!(hooks.matching("stream_stopped").count(), 1);
    assert_eq!(hooks.matching("warning").count(), 1);
}

/// A typed hook matches only its own event type.
#[test]
fn matching_by_event_type() {
    let hooks = EventHooks::new(vec![
        OnEventHook {
            event_type: "stream_stopped".into(),
            command: "a".into(),
        },
        OnEventHook {
            event_type: "warning".into(),
            command: "b".into(),
        },
    ])
    .unwrap();
    let matched: Vec<&str> = hooks
        .matching("stream_stopped")
        .map(|h| h.command.as_str())
        .collect();
    assert_eq!(matched, ["a"]);
    assert!(hooks.matching("stream_started").next().is_none());
}

/// Go `withEventHooks` returns nil when no hooks are configured.
#[test]
fn event_hooks_new_is_none_when_empty() {
    assert!(EventHooks::new(vec![]).is_none());
    assert!(EventHooks::new(vec![OnEventHook {
        event_type: "*".into(),
        command: "x".into(),
    }])
    .is_some());
}

/// Rust-only: the event JSON is piped to the hook command's stdin, and the
/// command runs to completion before `run_event_hook` returns.
#[cfg(unix)]
#[test]
fn run_event_hook_pipes_payload_to_stdin() {
    let _g = lock();
    let _e = EnvGuard::set("SHELL", "/bin/sh");
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("payload");
    run_event_hook(&format!("cat > '{}'", target.display()), b"hello hook");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "hello hook");
}

/// Rust-only: a hook that exits non-zero is logged, never propagated or
/// panicked on (Go: slog.Warn).
#[cfg(unix)]
#[test]
fn run_event_hook_failure_is_only_logged() {
    let _g = lock();
    let _e = EnvGuard::set("SHELL", "/bin/sh");
    run_event_hook("echo boom >&2; exit 3", b"payload");
    // Reaching this line is the assertion: no error, no panic.
}

/// Rust-only: `dispatch` runs every matching hook with the event's JSON on
/// stdin; a non-matching typed hook never runs.
#[cfg(unix)]
#[test]
fn dispatch_runs_matching_hooks() {
    let _g = lock();
    let _e = EnvGuard::set("SHELL", "/bin/sh");
    let dir = tempfile::tempdir().unwrap();
    let all = dir.path().join("all.log");
    let warning = dir.path().join("warning.log");
    let error = dir.path().join("error.log");
    let hooks = EventHooks::new(vec![
        OnEventHook {
            event_type: "*".into(),
            command: format!("cat > '{}'", all.display()),
        },
        OnEventHook {
            event_type: "warning".into(),
            command: format!("cat > '{}'", warning.display()),
        },
        OnEventHook {
            event_type: "error".into(),
            command: format!("cat > '{}'", error.display()),
        },
    ])
    .unwrap();
    hooks.dispatch(&Event::warning("careful", "root"));

    // Hooks run detached (Go: `go runEventHook(...)`); wait for the files
    // the matching hooks create.
    for path in [&all, &warning] {
        for _ in 0..100 {
            if path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    assert!(all.exists(), "the * hook never ran");
    assert!(warning.exists(), "the warning hook never ran");
    assert!(!error.exists(), "the error hook must not fire for a warning");
    let content = std::fs::read_to_string(all).unwrap();
    assert!(content.contains(r#""type":"warning""#), "{content}");
}
