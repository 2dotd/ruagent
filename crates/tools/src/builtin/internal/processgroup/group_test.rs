//! Port of `group_test.go`. `group_windows_test.go` exercises job objects,
//! which are not ported.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{configure, reap_spawned_child};

#[cfg(unix)]
#[tokio::test]
async fn test_reap_spawned_child() {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 60"]);
    configure(&mut cmd);
    let mut child = cmd.spawn().unwrap();

    let start = Instant::now();
    reap_spawned_child(&mut child).await;
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_secs(3),
        "reap_spawned_child should return promptly after kill"
    );
    // Go asserts ProcessState != nil, i.e. Wait() reaped the child; tokio
    // clears the pid once the child has been reaped.
    assert!(
        child.id().is_none(),
        "child must be reaped - wait() was not called"
    );
}

/// Reaping a process that has already exited is a no-op (does not block,
/// does not panic).
#[cfg(unix)]
#[tokio::test]
async fn test_reap_spawned_child_handles_already_exited() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // EOF on stdout means the child has exited (its fds are closed on exit).
    let mut out = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut out)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), reap_spawned_child(&mut child))
        .await
        .expect("reap_spawned_child hung on an already-exited process");
    assert!(child.id().is_none(), "process must have been reaped");
}
