//! `tui.Run` with the live model wrapped before it starts (Go
//! `cmd/root/run.go` `runTUIWrapped`, used by `--record`'s test recorder).
//! The wrapper reaches the model through a shared forwarder, so exit cleanup
//! still runs on the real model once the program stops.

use std::sync::{Arc, Mutex};

use ruagent_core::Context;

use super::model::{new, AppModel, TuiOption};
use super::TuiApp;
use crate::service::supervisor::{CleanupFn, SessionSpawner};
use crate::tea::{Cmd, Model, Msg, ProgramHandle, View};

/// Forwards every `tea.Model` call to the shared [`AppModel`].
struct Shared(Arc<Mutex<AppModel>>);

impl Model for Shared {
    fn init(&mut self) -> Cmd {
        self.0.lock().unwrap().init()
    }
    fn update(&mut self, msg: Msg) -> Cmd {
        self.0.lock().unwrap().update(msg)
    }
    fn view(&mut self) -> View {
        self.0.lock().unwrap().view()
    }
    fn set_program(&mut self, program: ProgramHandle) {
        self.0.lock().unwrap().set_program(program)
    }
    fn shutdown(&mut self) {
        self.0.lock().unwrap().shutdown()
    }
}

/// Like [`super::run`], with `wrap` applied to the model; returns the
/// wrapper after the program stops.
pub async fn run_wrapped<W: Model + 'static>(
    ctx: &Context,
    spawner: Option<SessionSpawner>,
    initial_app: Arc<dyn TuiApp>,
    initial_working_dir: impl Into<String>,
    cleanup: Option<CleanupFn>,
    opts: Vec<TuiOption>,
    wrap: impl FnOnce(Box<dyn Model>) -> W,
) -> anyhow::Result<W> {
    let model = Arc::new(Mutex::new(new(
        ctx,
        spawner,
        initial_app,
        initial_working_dir,
        cleanup,
        opts,
    )));
    let wrapped = wrap(Box::new(Shared(Arc::clone(&model))));
    let wrapped = super::terminal::run_terminal(wrapped).await?;
    model.lock().unwrap().cleanup_on_exit();
    Ok(wrapped)
}
