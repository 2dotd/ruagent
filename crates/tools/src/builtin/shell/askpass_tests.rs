//! Port of `askpass_test.go`, 1:1. Go's `t.Setenv` of the bridge vars
//! becomes [`run_askpass_client_with`] so tests stay parallel-safe; the
//! sync client runs on a blocking thread.

use std::sync::Arc;

use super::*;
use crate::capabilities::Elicitable;
use crate::elicitation::{ElicitationAction, ElicitationHandler, ElicitationResult};

fn handler(f: impl Fn(Context) -> ElicitationResult + Send + Sync + 'static) -> ElicitationHandler {
    let f = Arc::new(f);
    Arc::new(move |ctx, _| {
        let f = f.clone();
        Box::pin(async move { Ok(f(ctx)) })
    })
}

fn accept(password: &str) -> ElicitationResult {
    ElicitationResult {
        action: ElicitationAction::Accept,
        content: [("password".to_string(), serde_json::json!(password))].into(),
    }
}

use ruagent_core::context::Context;

#[cfg(unix)]
fn source(h: ElicitationHandler) -> server::HandlerSource {
    Arc::new(move || Some(h.clone()))
}

#[cfg(unix)]
async fn client(socket: &str, token: &str, prompt: &str) -> (Result<(), String>, String) {
    let (socket, token, prompt) = (socket.to_string(), token.to_string(), prompt.to_string());
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let r = run_askpass_client_with(&socket, &token, &prompt, &mut out);
        (r, String::from_utf8(out).unwrap())
    })
    .await
    .unwrap()
}

/// Go `TestAskpass_RoundTrip`.
#[cfg(unix)]
#[tokio::test]
async fn askpass_round_trip() {
    let srv = AskpassServer::start(
        &Context::background(),
        source(handler(|_| accept("hunter2"))),
    )
    .unwrap();
    let (r, out) = client(&srv.socket, &srv.token, "[sudo] password for user:").await;
    r.unwrap();
    assert_eq!(out, "hunter2\n");
}

/// Go `TestAskpass_Decline`.
#[cfg(unix)]
#[tokio::test]
async fn askpass_decline() {
    let srv = AskpassServer::start(
        &Context::background(),
        source(handler(|_| ElicitationResult {
            action: ElicitationAction::Decline,
            ..Default::default()
        })),
    )
    .unwrap();
    let (r, out) = client(&srv.socket, &srv.token, "prompt").await;
    assert!(r.is_err());
    assert!(out.is_empty());
}

/// Go `TestAskpass_BadToken`.
#[cfg(unix)]
#[tokio::test]
async fn askpass_bad_token() {
    let srv = AskpassServer::start(
        &Context::background(),
        source(handler(|_| accept("hunter2"))),
    )
    .unwrap();
    let (r, out) = client(&srv.socket, "wrong-token", "prompt").await;
    assert!(r.is_err());
    assert!(out.is_empty());
}

/// Go `TestAskpass_MissingEnv`.
#[test]
fn askpass_missing_env() {
    let mut out = Vec::new();
    assert!(run_askpass_client_with("", "", "prompt", &mut out).is_err());
}

/// Go `TestShQuote`.
#[test]
fn sh_quote_cases() {
    assert_eq!(sh_quote("/usr/bin/docker-agent"), "'/usr/bin/docker-agent'");
    assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    assert_eq!(
        sh_quote("/tmp/x$(touch pwned)/a"),
        "'/tmp/x$(touch pwned)/a'"
    );
}

/// Go `TestAskpass_CancelledWhenHelperDies`.
#[cfg(unix)]
#[tokio::test]
async fn askpass_cancelled_when_helper_dies() {
    use tokio::io::AsyncWriteExt;

    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (cancelled_tx, cancelled_rx) = tokio::sync::oneshot::channel::<()>();
    let started = Arc::new(std::sync::Mutex::new(Some(started_tx)));
    let cancelled = Arc::new(std::sync::Mutex::new(Some(cancelled_tx)));
    let h: ElicitationHandler = Arc::new(move |ctx: Context, _| {
        let (started, cancelled) = (started.clone(), cancelled.clone());
        Box::pin(async move {
            let _ = started.lock().unwrap().take().unwrap().send(());
            ctx.cancelled().await;
            let _ = cancelled.lock().unwrap().take().unwrap().send(());
            Err(ruagent_core::Error::Cancelled)
        })
    });
    let srv = AskpassServer::start(&Context::background(), source(h)).unwrap();

    let mut conn = tokio::net::UnixStream::connect(&srv.socket).await.unwrap();
    let mut req = serde_json::to_vec(&AskpassRequest {
        token: srv.token.clone(),
        prompt: "p".into(),
    })
    .unwrap();
    req.push(b'\n');
    conn.write_all(&req).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("prompt did not start")
        .unwrap();
    // Simulate the helper dying (killed with its command's process group).
    drop(conn);
    tokio::time::timeout(Duration::from_secs(5), cancelled_rx)
        .await
        .expect("prompt was not cancelled after the helper connection closed")
        .unwrap();
}

/// Go `TestCommandInvokesSudo`.
#[test]
fn command_invokes_sudo_cases() {
    assert!(command_invokes_sudo("sudo apt update"));
    assert!(command_invokes_sudo("echo x && sudo ls"));
    assert!(!command_invokes_sudo("echo pseudo"));
    assert!(!command_invokes_sudo("ls /etc/sudoers"));
    assert!(!command_invokes_sudo("play sudoku"));
    assert!(!command_invokes_sudo("ls -la"));
}

/// Go `TestAskpass_PromptsSerialized`.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn askpass_prompts_serialized() {
    use std::sync::atomic::{AtomicI32, Ordering};

    let active = Arc::new(AtomicI32::new(0));
    let max_active = Arc::new(AtomicI32::new(0));
    let release = tokio_util::sync::CancellationToken::new();
    let h: ElicitationHandler = {
        let (active, max_active, release) = (active.clone(), max_active.clone(), release.clone());
        Arc::new(move |_, _| {
            let (active, max_active, release) =
                (active.clone(), max_active.clone(), release.clone());
            Box::pin(async move {
                let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(n, Ordering::SeqCst);
                release.cancelled().await;
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(accept("pw"))
            })
        })
    };
    let srv = AskpassServer::start(&Context::background(), source(h)).unwrap();

    let a = tokio::spawn(client_owned(srv.socket.clone(), srv.token.clone()));
    let b = tokio::spawn(client_owned(srv.socket.clone(), srv.token.clone()));
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while srv.prompt_arrivals() != 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "both askpass requests should reach ask_user"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    release.cancel();
    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();
    assert_eq!(
        max_active.load(Ordering::SeqCst),
        1,
        "prompts must be serialized to one at a time"
    );
}

#[cfg(unix)]
async fn client_owned(socket: String, token: String) -> Result<(), String> {
    client(&socket, &token, "p").await.0
}

/// Go `TestWrapSudoCommand`.
#[test]
fn wrap_sudo_command_cases() {
    let got = wrap_sudo_command("sudo apt update", "/bin/bash");
    assert!(got.contains(r#"sudo() { command sudo -A "$@"; }"#));
    assert!(got.contains("sudo apt update"));
    assert_eq!(wrap_sudo_command("ls -la", "/bin/bash"), "ls -la");
    assert_eq!(
        wrap_sudo_command("sudo apt update", "/usr/bin/fish"),
        "sudo apt update"
    );
}

/// Go `TestShellToolSet_ElicitableThroughWrappers`.
#[test]
fn shell_tool_set_elicitable_through_wrappers() {
    let dir = tempfile::tempdir().unwrap();
    let ts = super::super::ShellToolSet::new(vec![], dir.path());
    let started = crate::startable::StartableToolSet::new(
        ts.clone() as Arc<dyn ruagent_core::tools::ToolSet>,
        crate::startable::StartableOpts::default(),
    );
    let wrapped = crate::named::with_name(started, "shell");
    let e = crate::graph::as_::<dyn Elicitable>(&wrapped)
        .expect("shell toolset must be discoverable as Elicitable through its wrappers");
    e.set_elicitation_handler(Some(handler(|_| ElicitationResult::default())));
    assert!(
        ts.current_elicitation_handler().is_some(),
        "handler must reach the inner shell handler"
    );
}

/// Go `TestAskpassActive`.
#[test]
fn askpass_active() {
    let dir = tempfile::tempdir().unwrap();
    let build = |enabled| {
        super::super::ShellToolSet::build(
            "/bin/sh".into(),
            vec!["-c".into()],
            vec![],
            dir.path().into(),
            enabled,
        )
    };
    let h = build(true);
    assert!(!h.askpass_active());
    h.set_elicitation_handler(Some(handler(|_| ElicitationResult {
        action: ElicitationAction::Decline,
        ..Default::default()
    })));
    assert_eq!(h.askpass_active(), askpass_supported());

    let h = build(false);
    h.set_elicitation_handler(Some(handler(|_| ElicitationResult::default())));
    assert!(!h.askpass_active());
}

/// Port-side: a sudo command under an active flow gets the bridge env and
/// the wrapper script; a plain command gets neither.
#[cfg(unix)]
#[tokio::test]
async fn run_shell_wires_bridge_only_for_sudo() {
    let dir = tempfile::tempdir().unwrap();
    let ts = super::super::ShellToolSet::build(
        "/bin/sh".into(),
        vec!["-c".into()],
        vec![],
        dir.path().into(),
        true,
    );
    ts.set_elicitation_handler(Some(handler(|_| accept("pw"))));
    let rt = ruagent_core::tools::NoopRuntime;
    let run = |cmd: &str| super::super::RunShellArgs {
        cmd: cmd.into(),
        ..Default::default()
    };
    let probe = r#"printf '%s' "$SUDO_ASKPASS""#;
    let out = ts
        .run_shell(&Context::background(), run(probe), &rt)
        .await
        .unwrap();
    assert_eq!(out.output, "<no output>");

    let out = ts
        .run_shell(
            &Context::background(),
            run(&format!("type sudo >/dev/null; {probe}")),
            &rt,
        )
        .await
        .unwrap();
    assert!(out.output.ends_with("askpass.sh"), "{}", out.output);
    assert!(std::path::Path::new(&out.output).exists());
    ruagent_tools_stop(&ts).await;
    assert!(
        !std::path::Path::new(&out.output).exists(),
        "stop removes the wrapper"
    );
}

#[cfg(unix)]
async fn ruagent_tools_stop(ts: &super::super::ShellToolSet) {
    use crate::capabilities::Startable;
    ts.stop(&Context::background()).await.unwrap();
}
