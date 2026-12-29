//! Port of docker-agent `pkg/tui/image/probe_test.go` (`//go:build
//! !windows` → the parent module is `#[cfg(unix)]`).

use std::fs::File;
use std::io::{Read, Write as _};
use std::os::fd::{FromRawFd, IntoRawFd};
use std::time::{Duration, Instant};

use nix::pty::{openpty, Winsize};
use nix::sys::termios::Termios;

use super::*;

const DA1_REPLY: &str = "\x1b[?62;4c";

/// Go `pty.Open()`: a master/slave pty pair as owned files.
fn open_pty() -> (File, File) {
    let opened = openpty(None::<&Winsize>, None::<&Termios>).expect("openpty");
    // MSRV 1.80 predates `impl From<OwnedFd> for File`; transfer ownership
    // through the raw fd (no close, no leak).
    let master_fd = opened.master.into_raw_fd();
    let slave_fd = opened.slave.into_raw_fd();
    let master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    (master, slave)
}

/// Go `answerKittyProbe`: read until the probe query arrives, then answer.
fn answer_kitty_probe(terminal: &mut File, response: &str) {
    let query = format!("{KITTY_PROBE_QUERY}{DA1_QUERY}");
    let mut seen: Vec<u8> = Vec::new();
    let mut buf = [0u8; 128];
    loop {
        match terminal.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                seen.extend_from_slice(&buf[..n]);
                if find_subslice(&seen, query.as_bytes()).is_some() {
                    let _ = terminal.write_all(response.as_bytes());
                    return;
                }
            }
        }
    }
}

/// Go `TestSupportsKittyGraphics/non-terminal`.
#[test]
fn test_supports_kitty_graphics_non_terminal() {
    let file = File::open("/dev/null").expect("open /dev/null");

    let start = Instant::now();
    assert!(!supports_kitty_graphics(&file, &file));
    assert!(start.elapsed() < KITTY_PROBE_TIMEOUT);
}

/// Go `TestSupportsKittyGraphics/supported`.
#[test]
fn test_supports_kitty_graphics_supported() {
    let (master, tty) = open_pty();
    let master_for_thread = master.try_clone().expect("try clone");
    let response = format!("{KITTY_PROBE_OK}{DA1_REPLY}");
    std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &response);
    });

    assert!(supports_kitty_graphics(&tty, &tty));
}

/// Go `TestSupportsKittyGraphics/unsupported`.
#[test]
fn test_supports_kitty_graphics_unsupported() {
    let (master, tty) = open_pty();
    let master_for_thread = master.try_clone().expect("try clone");
    let response = format!("\x1b_Gi=4242;ENOTSUP\x1b\\{DA1_REPLY}");
    std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &response);
    });

    let start = Instant::now();
    assert!(!supports_kitty_graphics(&tty, &tty));
    assert!(start.elapsed() < KITTY_PROBE_TIMEOUT);
}

/// Go `TestSupportsKittyGraphics/graphics query ignored`: tmux and most
/// terminals ignore the graphics query but answer DA1.
#[test]
fn test_supports_kitty_graphics_graphics_query_ignored() {
    let (master, tty) = open_pty();
    let master_for_thread = master.try_clone().expect("try clone");
    let response = DA1_REPLY.to_string();
    std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &response);
    });

    let start = Instant::now();
    assert!(!supports_kitty_graphics(&tty, &tty));
    assert!(start.elapsed() < KITTY_PROBE_TIMEOUT);
}

/// Go `TestSupportsKittyGraphics/supported without DA1 reply`.
#[test]
fn test_supports_kitty_graphics_supported_without_da1_reply() {
    let (master, tty) = open_pty();
    let master_for_thread = master.try_clone().expect("try clone");
    let response = KITTY_PROBE_OK.to_string();
    std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &response);
    });

    assert!(supports_kitty_graphics(&tty, &tty));
}

/// Go `TestSupportsKittyGraphics/silent terminal`.
#[test]
fn test_supports_kitty_graphics_silent_terminal() {
    let (_master, tty) = open_pty();

    assert!(!supports_kitty_graphics(&tty, &tty));
}

/// Go `TestSupportsKittyGraphicsConsumesReplies` (table of 2 → shared helper;
/// a reply left unread would reach the TUI as keystrokes).
#[test]
fn test_supports_kitty_graphics_consumes_replies_supported() {
    consumes_replies(&[KITTY_PROBE_OK, DA1_REPLY]);
}

#[test]
fn test_supports_kitty_graphics_consumes_replies_graphics_query_ignored() {
    consumes_replies(&[DA1_REPLY]);
}

fn consumes_replies(replies: &[&str]) {
    let (mut master, mut tty) = open_pty();

    // Raw mode, so the read below is not line-buffered.
    let tty_fd = tty.as_raw_fd();
    let saved = make_raw(tty_fd).expect("make raw");
    let _guard = RawModeGuard { fd: tty_fd, saved };

    let master_for_thread = master.try_clone().expect("try clone");
    let replies: Vec<String> = replies.iter().map(|r| r.to_string()).collect();
    let responder = std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &replies[0]);
        for reply in &replies[1..] {
            std::thread::sleep(Duration::from_millis(10)); // Deliver each reply in its own terminal read.
            let _ = terminal.write_all(reply.as_bytes());
        }
    });
    supports_kitty_graphics(&tty, &tty);
    responder.join().expect("responder thread");

    master.write_all(b"x").expect("write x");
    let mut buf = [0u8; 64];
    let n = tty.read(&mut buf).expect("read x");
    assert_eq!(std::str::from_utf8(&buf[..n]).expect("utf-8"), "x");
}

/// Go `TestDA1Answered` (table-driven in Go; looped here).
#[test]
fn test_da1_answered() {
    let after_graphics = format!("{KITTY_PROBE_OK}{DA1_REPLY}");
    let after_private = format!("\x1b[?2026;2$y{DA1_REPLY}");
    for (response, expected) in [
        (DA1_REPLY, true),
        ("\x1b[?6c", true),
        (after_graphics.as_str(), true),
        (after_private.as_str(), true),
        ("\x1b[?62;4", false),
        ("\x1b[?2026;2$y", false),
        (KITTY_PROBE_OK, false),
        ("", false),
    ] {
        assert_eq!(da1_answered(response.as_bytes()), expected, "{response:?}");
    }
}

/// Go `TestKittyProbeResponse` (table-driven in Go; looped here).
#[test]
fn test_kitty_probe_response() {
    let enotsup = "\x1b_Gi=4242;ENOTSUP\x1b\\";
    let einval = "\x1b_Gi=4242;EINVAL: invalid query\x1b\\";
    let wrong_id = "\x1b_Gi=42;OK\x1b\\";
    let unrelated = format!("{wrong_id}{KITTY_PROBE_OK}");
    for (response, expected_supported, expected_answered) in [
        (KITTY_PROBE_OK, true, true),
        (enotsup, false, true),
        (einval, false, true),
        (wrong_id, false, false),
        ("\x1b_Gi=4242;\x1b\\", false, false),
        ("\x1b_Gi=4242;OK\x1b", false, false),
        ("", false, false),
        (unrelated.as_str(), true, true),
    ] {
        let (supported, answered) = kitty_probe_response(response.as_bytes());
        assert_eq!(
            (supported, answered),
            (expected_supported, expected_answered),
            "{response:?}"
        );
    }
}

/// Go `TestKittyProbeResponseFragmented`.
#[test]
fn test_kitty_probe_response_fragmented() {
    for response in [KITTY_PROBE_OK, "\x1b_Gi=4242;ENOTSUP\x1b\\"] {
        for end in 0..response.len() {
            let (_, answered) = kitty_probe_response(&response.as_bytes()[..end]);
            assert!(!answered, "partial reply {response:?}");
        }
        let (_, answered) = kitty_probe_response(response.as_bytes());
        assert!(answered);
    }
}

/// Go `TestSupportsKittyGraphicsFragmentedReply` (2 subtests → 2 fns).
#[test]
fn test_supports_kitty_graphics_fragmented_reply_ok() {
    fragmented_reply("OK", true);
}

#[test]
fn test_supports_kitty_graphics_fragmented_reply_enotsup() {
    fragmented_reply("ENOTSUP", false);
}

fn fragmented_reply(payload: &str, expected: bool) {
    let (master, tty) = open_pty();
    let master_for_thread = master.try_clone().expect("try clone");
    let payload = payload.to_string();
    std::thread::spawn(move || {
        let mut terminal = master_for_thread;
        answer_kitty_probe(&mut terminal, &format!("\x1b_Gi=4242;{payload}\x1b"));
        std::thread::sleep(Duration::from_millis(10)); // Force the ST terminator across actual terminal reads.
        let _ = terminal.write_all(format!("\\{DA1_REPLY}").as_bytes());
    });

    assert_eq!(supports_kitty_graphics(&tty, &tty), expected);
}
