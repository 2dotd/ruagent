//! Headless `tea.Program`: a single-task message loop that feeds messages
//! to the model and runs returned commands on the tokio runtime. A terminal
//! renderer plugs in through [`ProgramOptions::on_frame`].

use tokio::sync::mpsc;

use super::{msg, BatchMsg, Cmd, Model, Msg, QuitMsg, SequenceMsg, View};

/// Sends messages into a running [`Program`] (Go `p.Send` / `p.Quit`).
#[derive(Clone, Debug)]
pub struct ProgramHandle {
    tx: mpsc::UnboundedSender<Msg>,
}

impl ProgramHandle {
    /// Delivers `m`; dropped silently once the program stopped (like Go).
    pub fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
    }

    pub fn send_value<T: std::any::Any + Send>(&self, value: T) {
        self.send(msg(value));
    }

    pub fn quit(&self) {
        self.send(msg(QuitMsg));
    }

    /// Runs `cmd` and delivers its message (used for nested batches).
    pub fn exec(&self, cmd: Cmd) {
        let Some(fut) = cmd.0 else {
            return;
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Some(m) = fut.await {
                let _ = tx.send(m);
            }
        });
    }
}

/// Program options (Go `tea.ProgramOption` subset).
#[derive(Default)]
pub struct ProgramOptions {
    /// Called with each view after `init` and every `update`.
    pub on_frame: Option<Box<dyn FnMut(&View) + Send>>,
}

pub struct Program<M: Model> {
    model: M,
    tx: mpsc::UnboundedSender<Msg>,
    rx: mpsc::UnboundedReceiver<Msg>,
    opts: ProgramOptions,
}

impl<M: Model + 'static> Program<M> {
    pub fn new(model: M, opts: ProgramOptions) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Program { model, tx, rx, opts }
    }

    /// The model before [`Program::run`] (e.g. to wire the program handle in).
    pub fn model_mut(&mut self) -> &mut M {
        &mut self.model
    }

    pub fn handle(&self) -> ProgramHandle {
        ProgramHandle { tx: self.tx.clone() }
    }

    fn frame(&mut self) {
        if let Some(f) = self.opts.on_frame.as_mut() {
            let v = self.model.view();
            f(&v);
        }
    }

    /// Runs until a [`QuitMsg`] (or every handle is dropped) and returns the
    /// final model.
    pub async fn run(mut self) -> M {
        let handle = self.handle();
        let cmd = self.model.init();
        handle.exec(cmd);
        self.frame();
        while let Some(m) = self.rx.recv().await {
            if m.is::<QuitMsg>() {
                break;
            }
            let m = match m.downcast::<BatchMsg>() {
                Ok(b) => {
                    for c in b.0 {
                        handle.exec(c);
                    }
                    continue;
                }
                Err(m) => m,
            };
            let m = match m.downcast::<SequenceMsg>() {
                Ok(s) => {
                    let h = handle.clone();
                    tokio::spawn(async move {
                        for c in s.0 {
                            if let Some(m) = c.run().await {
                                h.send(m);
                            }
                        }
                    });
                    continue;
                }
                Err(m) => m,
            };
            let cmd = self.model.update(m);
            handle.exec(cmd);
            self.frame();
        }
        self.model
    }
}
