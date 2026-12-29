//! Go has no tests for `pkg/profiling`; these pin the file and listener
//! semantics kept by the port.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::{start, start_pprof_server};

#[test]
fn start_with_no_paths_is_a_noop() {
    let stop = start("", "").unwrap();
    stop().unwrap();
}

#[test]
fn start_creates_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let cpu = dir.path().join("cpu.prof");
    let mem = dir.path().join("mem.prof");
    let stop = start(cpu.to_str().unwrap(), mem.to_str().unwrap()).unwrap();
    assert!(cpu.exists(), "CPU profile is created when profiling starts");
    assert!(!mem.exists(), "memory profile is written on stop");
    stop().unwrap();
    assert!(mem.exists());
}

#[test]
fn start_bad_cpu_path_errors() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("missing").join("cpu.prof");
    let err = start(bad.to_str().unwrap(), "").err().unwrap();
    assert!(err
        .to_string()
        .starts_with("failed to create CPU profile: "));
}

#[test]
fn stop_reports_memory_profile_errors() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("missing").join("mem.prof");
    let stop = start("", bad.to_str().unwrap()).unwrap();
    let err = stop().unwrap_err();
    assert!(err
        .to_string()
        .starts_with("failed to create memory profile: "));
}

#[tokio::test]
async fn pprof_server_binds_serves_and_shuts_down() {
    let cancel = CancellationToken::new();
    let addr = start_pprof_server(cancel.clone(), "127.0.0.1:0")
        .await
        .unwrap();

    let mut conn = tokio::net::TcpStream::connect(addr).await.unwrap();
    conn.write_all(b"GET /debug/pprof/ HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut resp = String::new();
    conn.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 501"), "{resp}");

    cancel.cancel();
    // The listener is dropped once the accept loop observes cancellation.
    let mut closed = false;
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(addr).await.is_err() {
            closed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(closed, "server must stop listening after cancellation");
}

#[tokio::test]
async fn pprof_server_listen_error_is_synchronous() {
    let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = taken.local_addr().unwrap().to_string();
    let err = start_pprof_server(CancellationToken::new(), &addr)
        .await
        .unwrap_err();
    assert!(err
        .to_string()
        .starts_with(&format!("pprof: listen on {addr}: ")));
}
