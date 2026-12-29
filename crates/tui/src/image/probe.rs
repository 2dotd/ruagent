//! Port of docker-agent `pkg/tui/image/probe.go`: detect kitty graphics
//! support by querying the terminal and reading its reply before the TUI
//! starts.
//!
//! DEVIATIONS:
//! - Go takes `*os.File` (stdin/stdout); this takes `&File`. Callers holding
//!   `Stdin`/`Stdout` need a `File` (e.g. reopen `/dev/tty`) — the future
//!   CLI port decides how to bridge that.
//! - Go uses `uv.NewCancelReader` + `time.AfterFunc` to bound the read loop;
//!   this uses `libc::poll` with the same 300 ms deadline (no extra thread).
//! - Raw mode is applied per-fd with `libc::tcgetattr`/`tcsetattr` using the
//!   exact flag set of `charmbracelet/x/term` v0.2.2 `makeRaw` (a faithful
//!   `cfmakeraw(3)` replication); crossterm's raw mode is global-stdin only.

use std::fs::File;
use std::io::IsTerminal;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "probe_tests.rs"]
mod probe_tests;

/// `kittyProbeTimeout`.
const KITTY_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
/// `kittyProbeQuery`.
const KITTY_PROBE_QUERY: &str = "\x1b_Gi=4242,a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\";
/// `kittyProbeOK`. Go keeps this in the production file; nothing there
/// consumes it, only the tests do.
#[cfg(test)]
const KITTY_PROBE_OK: &str = "\x1b_Gi=4242;OK\x1b\\";
// Terminals reply in query order and virtually all answer DA1, so its
// reply ends the probe on terminals that ignore the graphics query.
/// `da1Query`.
const DA1_QUERY: &str = "\x1b[c";

/// `kittyProbeResponse` prefix: `"\x1b_Gi=" + kittyProbeID ("4242") + ";"`.
const KITTY_PROBE_RESPONSE_PREFIX: &[u8] = b"\x1b_Gi=4242;";

/// `SupportsKittyGraphics`: requires exclusive ownership of terminal input.
pub fn supports_kitty_graphics(in_file: &File, out_file: &File) -> bool {
    if !can_probe_kitty_graphics(in_file, out_file) {
        return false;
    }

    let in_fd = in_file.as_raw_fd();
    let Some(saved) = make_raw(in_fd) else {
        return false;
    };
    let _guard = RawModeGuard { fd: in_fd, saved };

    let mut payload = String::with_capacity(KITTY_PROBE_QUERY.len() + DA1_QUERY.len());
    payload.push_str(KITTY_PROBE_QUERY);
    payload.push_str(DA1_QUERY);
    if write_all_fd(out_file.as_raw_fd(), payload.as_bytes()).is_err() {
        return false;
    }

    let deadline = Instant::now() + KITTY_PROBE_TIMEOUT;
    let mut response: Vec<u8> = Vec::with_capacity(128);
    let mut supported = false;
    let mut answered = false;
    let mut buf = [0u8; 128];
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            // Go's cancel-reader timer fires here.
            return supported;
        };
        let mut poll_fd = libc::pollfd {
            fd: in_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as libc::c_int;
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready <= 0 {
            // 0: deadline reached. -1: poll failed; retry on EINTR (Go's
            // runtime retries reads), otherwise treat like a read error.
            if ready < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return supported;
        }
        match read_fd(in_fd, &mut buf) {
            Ok(0) => return supported,
            Ok(n) => {
                response.extend_from_slice(&buf[..n]);
                if !answered {
                    let (probe_supported, probe_answered) = kitty_probe_response(&response);
                    supported = probe_supported;
                    answered = probe_answered;
                }
                // Read through the DA1 reply so it never reaches the TUI as input.
                if da1_answered(&response) {
                    return supported;
                }
                if response.len() > 1024 {
                    response.drain(..response.len() - 512);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return supported,
        }
    }
}

/// `kittyProbeResponse`: scan for the probe reply; `(supported, answered)`.
fn kitty_probe_response(response: &[u8]) -> (bool, bool) {
    let mut response = response;
    loop {
        let Some(start) = find_subslice(response, KITTY_PROBE_RESPONSE_PREFIX) else {
            return (false, false);
        };
        response = &response[start + KITTY_PROBE_RESPONSE_PREFIX.len()..];
        let Some(end) = find_subslice(response, b"\x1b\\") else {
            return (false, false);
        };
        if end > 0 {
            return (response[..end] == *b"OK", true);
        }
        response = &response[end + 2..];
    }
}

/// `da1Answered`: reports whether response holds a complete DA1 reply
/// (CSI ? Ps ; ... c).
fn da1_answered(response: &[u8]) -> bool {
    let mut response = response;
    loop {
        let Some(start) = find_subslice(response, b"\x1b[?") else {
            return false;
        };
        response = &response[start + b"\x1b[?".len()..];
        let mut end = 0;
        while end < response.len() && (response[end] == b';' || response[end].is_ascii_digit()) {
            end += 1;
        }
        if end < response.len() && response[end] == b'c' {
            return true;
        }
    }
}

/// `canProbeKittyGraphics`: reports whether both files are terminals. Go's
/// nil checks are vacuous for references.
fn can_probe_kitty_graphics(in_file: &File, out_file: &File) -> bool {
    in_file.is_terminal() && out_file.is_terminal()
}

/// `bytes.Index`: the first occurrence of `needle` in `haystack`.
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A single `read(2)`; poll has already established readability. Go's
/// runtime retries EINTR reads; the caller does that instead.
fn read_fd(fd: libc::c_int, buf: &mut [u8]) -> std::io::Result<usize> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
    if n < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// `write(2)` loop over EINTR and partial writes. DEVIATION: Go's
/// `WriteString` issues one syscall; this only differs under signals or
/// short writes.
fn write_all_fd(fd: libc::c_int, data: &[u8]) -> std::io::Result<()> {
    let mut offset = 0;
    while offset < data.len() {
        let n = unsafe {
            libc::write(
                fd,
                data[offset..].as_ptr().cast::<libc::c_void>(),
                data.len() - offset,
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        offset += n as usize;
    }
    Ok(())
}

/// `term.MakeRaw` (charmbracelet/x/term v0.2.2): the documented `cfmakeraw(3)`
/// flag set; returns the previous state.
fn make_raw(fd: libc::c_int) -> Option<libc::termios> {
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
        return None;
    }
    let mut raw = saved;
    raw.c_iflag &= !(libc::IGNBRK
        | libc::BRKINT
        | libc::PARMRK
        | libc::ISTRIP
        | libc::INLCR
        | libc::IGNCR
        | libc::ICRNL
        | libc::IXON);
    raw.c_oflag &= !libc::OPOST;
    raw.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN);
    raw.c_cflag &= !(libc::CSIZE | libc::PARENB);
    raw.c_cflag |= libc::CS8;
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
        return None;
    }
    Some(saved)
}

/// `defer term.Restore(...)`: restores the saved termios, ignoring errors
/// (Go does `_ = term.Restore(...)`).
struct RawModeGuard {
    fd: libc::c_int,
    saved: libc::termios,
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved);
        }
    }
}
