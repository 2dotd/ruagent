//! Headless `tea.Program`: a single-task message loop that feeds messages
//! to the model and runs returned commands on the tokio runtime. A terminal
//! renderer plugs in through [`ProgramOptions::on_frame`].
//!
//! Command execution mirrors Go's `eventLoop` / `execBatchMsg` /
//! `execSequenceMsg`: a batch or sequence delivered to the loop runs in its
//! own task, and nested batches/sequences complete inside that task (only
//! leaf messages are sent back to the loop), so a sequence followed by
//! `quit` is deterministic.

use tokio::sync::mpsc;

use super::{msg, BatchMsg, Cmd, Model, Msg, QuitMsg, RawMsg, SequenceMsg, View};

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

    /// Runs `cmd` and delivers its message (Go `handleCommands`: the
    /// result goes back to the event loop, which special-cases batches and
    /// sequences).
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

/// Hook types (boxed to keep [`ProgramOptions`] object-safe and simple).
pub type FrameHook = Box<dyn FnMut(&View) + Send>;
pub type RawHook = Box<dyn FnMut(&RawMsg) + Send>;

/// Program options (Go `tea.ProgramOption` subset).
#[derive(Default)]
pub struct ProgramOptions {
    /// Called with each view after `init` and every `update`.
    pub on_frame: Option<FrameHook>,
    /// Called for each [`RawMsg`] before the model sees it (Go's
    /// `p.execute(fmt.Sprint(msg.Msg))` writes the raw string to the
    /// terminal; a headless program hands it to this hook instead).
    pub on_raw: Option<RawHook>,
}

/// Go `execSequenceMsg`: commands run one at a time, in order; nested
/// batches/sequences run to completion inside this call.
async fn exec_sequence(handle: ProgramHandle, cmds: Vec<Cmd>) {
    for c in cmds {
        if let Some(m) = c.run().await {
            dispatch_cmd_msg(handle.clone(), m).await;
        }
    }
}

/// Go `execBatchMsg`: commands run concurrently (each in its own task);
/// nested batches/sequences complete before the batch returns.
async fn exec_batch(handle: ProgramHandle, cmds: Vec<Cmd>) {
    let mut tasks = Vec::with_capacity(cmds.len());
    for c in cmds {
        let h = handle.clone();
        tasks.push(tokio::spawn(async move {
            if let Some(m) = c.run().await {
                dispatch_cmd_msg(h, m).await;
            }
        }));
    }
    for t in tasks {
        // A panicking task cancels the join; the program keeps running
        // (Go recovers panics per goroutine and continues).
        let _ = t.await;
    }
}

/// A command result from inside a batch/sequence: nested container messages
/// are executed here, everything else goes back to the event loop.
///
/// Boxed because the container execution recurses through this function
/// (batch → sequence → batch …), and an unbounded async recursion cannot
/// be proven `Send` without it.
fn dispatch_cmd_msg(
    handle: ProgramHandle,
    m: Msg,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        if m.is::<BatchMsg>() {
            let b = m.downcast::<BatchMsg>().unwrap();
            exec_batch(handle, b.0).await;
        } else if m.is::<SequenceMsg>() {
            let s = m.downcast::<SequenceMsg>().unwrap();
            exec_sequence(handle, s.0).await;
        } else {
            handle.send(m);
        }
    })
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
        Program {
            model,
            tx,
            rx,
            opts,
        }
    }

    /// The model before [`Program::run`] (e.g. to wire the program handle
    /// in, like docker-agent's `tuitest` driver does).
    pub fn model_mut(&mut self) -> &mut M {
        &mut self.model
    }

    pub fn handle(&self) -> ProgramHandle {
        ProgramHandle {
            tx: self.tx.clone(),
        }
    }

    fn frame(&mut self) {
        // The headless program renders only through the hook; tuitest
        // records frames in its CaptureModel wrapper instead.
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
                    let h = handle.clone();
                    tokio::spawn(exec_batch(h, b.0));
                    continue;
                }
                Err(m) => m,
            };
            let m = match m.downcast::<SequenceMsg>() {
                Ok(s) => {
                    let h = handle.clone();
                    tokio::spawn(exec_sequence(h, s.0));
                    continue;
                }
                Err(m) => m,
            };
            // Go's event loop writes RawMsg to the terminal and still runs
            // update with it; a headless program hands it to the hook.
            if let Some(raw) = m.downcast_ref::<RawMsg>() {
                if let Some(f) = self.opts.on_raw.as_mut() {
                    f(raw);
                }
            }
            let cmd = self.model.update(m);
            handle.exec(cmd);
            self.frame();
        }
        self.model
    }
}
