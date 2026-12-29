//! Port of docker-agent `main.go`.

use std::process::ExitCode;

use ruagent_core::Context;

fn main() -> ExitCode {
    let context = signal_context();
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let mut io = ruagent_cli::Io {
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    match ruagent_cli::execute_with_context(context, std::env::args().skip(1), &mut io) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // cobra prints "Error: <msg>" for every returned error, except
            // the ones a command already rendered (SilenceErrors).
            if !e.is_reported() {
                eprintln!("Error: {e}");
            }
            ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(1))
        }
    }
}

/// Go `signal.NotifyContext`: cancel the root context on SIGINT or SIGTERM.
fn signal_context() -> Context {
    let context = Context::background();
    let signal_context = context.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);

    std::thread::Builder::new()
        .name("signal-handler".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .expect("build signal runtime");
            runtime.block_on(async move {
                #[cfg(unix)]
                {
                    use tokio::signal::unix::{signal, SignalKind};

                    let mut interrupt =
                        signal(SignalKind::interrupt()).expect("install SIGINT handler");
                    let mut terminate =
                        signal(SignalKind::terminate()).expect("install SIGTERM handler");
                    let _ = ready_tx.send(());
                    tokio::select! {
                        _ = interrupt.recv() => {}
                        _ = terminate.recv() => {}
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = ready_tx.send(());
                    let _ = tokio::signal::ctrl_c().await;
                }
                signal_context.cancel.cancel();
            });
        })
        .expect("spawn signal handler");
    let _ = ready_rx.recv();
    context
}
