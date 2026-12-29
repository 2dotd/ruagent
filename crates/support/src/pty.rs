//! The subset of `github.com/creack/pty` docker-agent uses
//! (`pkg/ahphost/terminals`): start a command on a new pseudo-terminal,
//! resize it, and stop what runs on it.
//!
//! Platforms without ptys report [`std::io::ErrorKind::Unsupported`]
//! (creack `ErrUnsupported`), so callers fall back to pipes.

use std::fs::File;
use std::io;
use std::process::{Child, Command};

/// Go `pty.StartWithSize`: starts `cmd` with its stdio on a new pty of the
/// given size, as the leader of a new session with the pty as its
/// controlling terminal. Returns the child and the pty's master end.
#[cfg(unix)]
pub fn start_with_size(cmd: &mut Command, cols: u16, rows: u16) -> io::Result<(Child, File)> {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let mut size = winsize(cols, rows);
    // SAFETY: out-pointers are valid; name and termios may be null.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty returned two fresh descriptors we now own.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // The shell must not inherit the master: it would keep the pty open.
    set_cloexec(&master)?;
    set_cloexec(&slave)?;

    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // The parent's slave copies are dropped with `cmd`'s stdio once
    // spawned: only the shell holds the pty open afterwards.
    let child = cmd.spawn()?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok((child, File::from(master)))
}

#[cfg(not(unix))]
pub fn start_with_size(_cmd: &mut Command, _cols: u16, _rows: u16) -> io::Result<(Child, File)> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Go `pty.Setsize`.
#[cfg(unix)]
pub fn set_size(master: &File, cols: u16, rows: u16) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let size = winsize(cols, rows);
    // SAFETY: TIOCSWINSZ reads one winsize from a valid pointer.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn set_size(_master: &File, _cols: u16, _rows: u16) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Kills the process group led by `pid` (a pty's session leader, or a
/// child started in its own group). What the shell left running dies with
/// it, so its end of the pty or pipe closes.
#[cfg(unix)]
pub fn kill_group(pid: u32) -> io::Result<()> {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    // SAFETY: plain syscall.
    if unsafe { libc::kill(-pid, libc::SIGKILL) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn kill_group(_pid: u32) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(unix)]
fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

#[cfg(unix)]
fn set_cloexec(fd: &std::os::fd::OwnedFd) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: plain fcntl on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFD);
        if flags == -1 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) == -1
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn runs_a_command_on_a_sized_pty() {
        let mut cmd = Command::new("/bin/sh");
        let (mut child, master) = start_with_size(&mut cmd, 100, 30).unwrap();
        let mut input = master.try_clone().unwrap();
        input
            .write_all(b"stty size; tty -s && echo on-tty; exit 7\n")
            .unwrap();
        let mut out = Vec::new();
        let mut reader = master;
        let mut buf = [0u8; 1024];
        // The master reports EIO once the shell closed the slave.
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("30 100"), "{text:?}");
        assert!(text.contains("on-tty"), "{text:?}");
        assert_eq!(child.wait().unwrap().code(), Some(7));
    }

    #[test]
    fn set_size_and_kill_group() {
        let mut cmd = Command::new("/bin/sh");
        let (mut child, master) = start_with_size(&mut cmd, 80, 24).unwrap();
        set_size(&master, 120, 40).unwrap();
        kill_group(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), None, "killed by a signal");
    }
}
