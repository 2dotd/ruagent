//! Go has no tests for `pkg/desktop/socket`; these pin the scheme handling
//! and the Unix dial path.

use super::*;

#[test]
fn strip_unix_scheme_only_removes_prefix() {
    assert_eq!(
        strip_unix_scheme("unix:///var/run/x.sock"),
        "/var/run/x.sock"
    );
    assert_eq!(strip_unix_scheme("/var/run/x.sock"), "/var/run/x.sock");
    assert_eq!(
        strip_unix_scheme(r"\\.\pipe\dockerDesktop"),
        r"\\.\pipe\dockerDesktop"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn dial_unix_connects_with_and_without_scheme() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let path = sock.to_str().unwrap().to_string();

    let accept = tokio::spawn(async move {
        for _ in 0..2 {
            listener.accept().await.unwrap();
        }
    });
    dial_unix(&path).await.unwrap();
    dial_unix(&format!("unix://{path}")).await.unwrap();
    accept.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn dial_unix_missing_socket_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.sock");
    assert!(dial_unix(path.to_str().unwrap()).await.is_err());
}
