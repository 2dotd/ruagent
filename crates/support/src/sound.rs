//! Port of docker-agent `pkg/sound` (`pkg/sound/sound.go`).
//!
//! Cross-platform sound notification support: plays system sounds
//! asynchronously (Success: task completed, Failure: task failed) to notify
//! users. Playback is fire-and-forget — if the sound cannot be played, the
//! error is logged at debug level and silently ignored.

use std::io;
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// Represents the type of sound to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Played when a task completes successfully.
    Success,
    /// Played when a task fails.
    Failure,
}

/// Plays a notification sound for the given event in the background.
/// Non-blocking and safe to call from any thread. If the sound cannot be
/// played, the error is logged and silently ignored.
pub fn play(event: Event) {
    std::thread::spawn(move || {
        if let Err(e) = play_sound(event) {
            tracing::debug!(event = ?event, error = %e, "Failed to play sound");
        }
    });
}

fn play_sound(event: Event) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        play_darwin(event)
    }
    #[cfg(target_os = "linux")]
    {
        play_linux(event)
    }
    #[cfg(target_os = "windows")]
    {
        play_windows(event)
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    )))]
    {
        let _ = event;
        Ok(())
    }
}

/// Executes a command for fire-and-forget audio playback. The process is
/// short-lived and not tied to caller cancellation (Go: `exec.CommandContext`
/// with a `context.WithoutCancel` ctx).
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", target_os = "windows")),
    allow(dead_code)
)]
fn run_detached(name: &str, args: &[&str]) -> io::Result<()> {
    // Go's nil Stdin/Stdout/Stderr connect to /dev/null (os/exec), and Run()
    // waits for the process, returning *ExitError on nonzero exit.
    let status = Command::new(name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{name} exited with {status}")))
    }
}

#[cfg(target_os = "macos")]
fn play_darwin(event: Event) -> io::Result<()> {
    // Use macOS built-in system sounds via afplay
    let sound_file = match event {
        Event::Success => "/System/Library/Sounds/Glass.aiff",
        Event::Failure => "/System/Library/Sounds/Basso.aiff",
    };
    run_detached("afplay", &[sound_file])
}

#[cfg(target_os = "linux")]
fn play_linux(event: Event) -> io::Result<()> {
    // Try paplay (PulseAudio) first, then fall back to terminal bell
    let sound_file = match event {
        Event::Success => "/usr/share/sounds/freedesktop/stereo/complete.oga",
        Event::Failure => "/usr/share/sounds/freedesktop/stereo/dialog-error.oga",
    };

    if let Some(path) = look_path("paplay") {
        return run_detached(&path.to_string_lossy(), &[sound_file]);
    }

    // Fallback: terminal bell via printf
    run_detached("printf", &[r"\a"])
}

/// Mirrors `exec.LookPath` for a simple (slash-free) name: scan PATH for the
/// first non-directory entry with any executable bit set.
#[cfg(target_os = "linux")]
fn look_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| {
            fs::metadata(path)
                .map(|md| !md.is_dir() && md.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

#[cfg(target_os = "windows")]
fn play_windows(event: Event) -> io::Result<()> {
    // Use PowerShell to play system sounds
    let script = match event {
        Event::Success => "[System.Media.SystemSounds]::Asterisk.Play()",
        Event::Failure => "[System.Media.SystemSounds]::Hand.Play()",
    };
    run_detached(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go ships no test file for pkg/sound (0 `func Test`); these are
    // additions pinning run_detached/look_path semantics without playing
    // audio (play() itself is not tested — it would emit real sounds).

    #[cfg(unix)]
    #[test]
    fn test_run_detached_success() {
        assert!(run_detached("true", &[]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn test_run_detached_nonzero_exit() {
        // Go's Run returns *ExitError on nonzero exit; play logs it at debug
        // level and ignores it.
        assert!(run_detached("false", &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_run_detached_missing_command() {
        assert!(run_detached("ruagent-sound-no-such-command", &[]).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_look_path_finds_and_missing() {
        assert!(look_path("sh").is_some());
        assert!(look_path("ruagent-sound-no-such-command").is_none());
    }
}