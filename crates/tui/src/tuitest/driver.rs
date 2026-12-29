//! Port of `tuitest/driver.go`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::clipboard::{new_clipboard_store, ClipboardStore};
use super::debug::{DebugSink, FrameSink, LiveWriter};
use super::Matcher;
use crate::clipboard::RestoreWriter;
use crate::internal::ansiline::plain_frame;
use crate::tea::{
    msg, Cmd, Key, KeyCode, KeyMod, KeyPressMsg, Model, Msg, Program, ProgramHandle,
    ProgramOptions, View, WindowSizeMsg, KEY_ENTER,
};

/// Bounds WaitFor polling. Generous because cassette replay still streams
/// chunk-by-chunk through the runtime.
pub(super) const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often WaitFor re-checks the latest frame.
pub(super) const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// ANSI-stripped frames captured on the program task, read from the test
/// thread.
#[derive(Default)]
struct FrameStore {
    frames: Vec<String>,
    working: bool,
}

type Frames = Arc<Mutex<FrameStore>>;

/// Driver configuration (Go `Option`s and debug flags).
#[derive(Clone, Default)]
pub struct DriverOptions {
    /// WaitFor deadline (Go `WithTimeout`, default 10s).
    pub wait_timeout: Option<Duration>,
    /// Stream frames live (Go `-tuitest.live`).
    pub live: bool,
    /// Writer for live frames (default stderr).
    pub live_writer: Option<LiveWriter>,
    /// Dump frames into a fresh `frames-*` dir under this base (Go `-tuitest.frames`).
    pub dump_base: Option<PathBuf>,
}

impl DriverOptions {
    /// Reads `RUAGENT_TUITEST_LIVE` and `RUAGENT_TUITEST_FRAMES`.
    pub fn from_env() -> Self {
        DriverOptions {
            live: std::env::var_os("RUAGENT_TUITEST_LIVE").is_some(),
            dump_base: std::env::var_os("RUAGENT_TUITEST_FRAMES").map(PathBuf::from),
            ..Default::default()
        }
    }
}

/// Barrier sentinel: acked by the capture model without touching the inner one.
struct SyncMsg(mpsc::Sender<()>);

/// Wraps the real model and records each frame after update. Runs on the
/// program task; [`FrameStore`] guards cross-thread reads.
struct CaptureModel<M: Model> {
    inner: M,
    frames: Frames,
    sink: Option<Box<dyn FrameSink>>,
}

impl<M: Model> CaptureModel<M> {
    fn record_frame(&mut self) {
        let view = self.inner.view();
        let frame = plain_frame(&view.content);
        // Sink first: the store push is what waiters synchronize on, so any
        // sink side effect must be complete once a test observes the frame.
        if let Some(s) = self.sink.as_mut() {
            s.frame(&frame);
        }
        let mut st = self.frames.lock().unwrap();
        st.frames.push(frame);
        st.working = view.progress_bar.is_some();
    }
}

impl<M: Model> Model for CaptureModel<M> {
    fn init(&mut self) -> Cmd {
        let cmd = self.inner.init();
        self.record_frame();
        cmd
    }

    fn update(&mut self, m: Msg) -> Cmd {
        let m = match m.downcast::<SyncMsg>() {
            Ok(s) => {
                let _ = s.0.send(());
                return Cmd::none();
            }
            Err(m) => m,
        };
        let cmd = self.inner.update(m);
        self.record_frame();
        cmd
    }

    fn view(&mut self) -> View {
        self.inner.view()
    }
}

/// Drives a model and exposes a fluent assertion API. Failures panic (Go
/// `t.Fatalf`).
pub struct Driver {
    handle: ProgramHandle,
    frames: Frames,
    pub(super) clipboard: ClipboardStore,
    _restore_clipboard: RestoreWriter,
    pub(super) wait_timeout: Duration,
    dump_dir: Option<PathBuf>,
    pub(super) golden_dir: PathBuf,
    run: Option<JoinHandle<Option<String>>>,
    /// Set once the program loop returned (Go `runDone`), before the
    /// model's `shutdown` runs.
    pub(super) run_done: Arc<AtomicBool>,
}

impl Driver {
    /// Starts `model` in a headless program on its own runtime thread and
    /// sends the initial window size. If the model uses `set_program`, it
    /// receives the program handle. The program is stopped on drop, then the
    /// model's `shutdown` runs.
    pub fn new<M: Model + 'static>(model: M, width: usize, height: usize) -> Self {
        Self::with_options(model, width, height, DriverOptions::from_env())
    }

    /// Like [Driver::new] with explicit options.
    pub fn with_options<M: Model + 'static>(
        model: M,
        width: usize,
        height: usize,
        opts: DriverOptions,
    ) -> Self {
        let sink = DebugSink::new(&opts);
        let dump_dir = sink.as_ref().and_then(|s| s.dump_dir.clone());
        let frames: Frames = Arc::default();
        let (clipboard, restore) = new_clipboard_store();

        let (handle_tx, handle_rx) = mpsc::channel();
        let run_done = Arc::new(AtomicBool::new(false));
        let done_flag = run_done.clone();
        let f = frames.clone();
        let run = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tuitest: runtime");
            rt.block_on(async move {
                let mut p = Program::new(
                    CaptureModel {
                        inner: model,
                        frames: f,
                        sink: sink.map(|s| Box::new(s) as Box<dyn FrameSink>),
                    },
                    ProgramOptions::default(),
                );
                let h = p.handle();
                p.model_mut().inner.set_program(h.clone());
                let _ = handle_tx.send(h);
                let mut capture = p.run().await;
                done_flag.store(true, Ordering::SeqCst);
                let err = capture.sink.as_ref().and_then(|s| s.err());
                // Release resources that outlive the program (Go `Shutdown`).
                capture.inner.shutdown();
                err
            })
        });
        let handle = handle_rx.recv().expect("tuitest: program did not start");
        let d = Driver {
            handle,
            frames,
            clipboard,
            _restore_clipboard: restore,
            wait_timeout: opts.wait_timeout.unwrap_or(DEFAULT_WAIT_TIMEOUT),
            dump_dir,
            golden_dir: PathBuf::from("testdata"),
            run: Some(run),
            run_done,
        };
        // The window size also flips the model to its ready state.
        d.send_sync(msg(WindowSizeMsg { width, height }));
        d
    }

    /// Overrides the wait deadline (Go `WithTimeout`).
    pub fn with_timeout(mut self, d: Duration) -> Self {
        self.wait_timeout = d;
        self
    }

    /// Directory holding `<name>.golden` files (default `testdata`).
    pub fn with_golden_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.golden_dir = dir.into();
        self
    }

    /// Directory frames are dumped to, when dumping is enabled.
    pub fn dump_dir(&self) -> Option<&std::path::Path> {
        self.dump_dir.as_deref()
    }

    /// The running program (for wiring routed events).
    pub fn program(&self) -> &ProgramHandle {
        &self.handle
    }

    fn finished(&self) -> bool {
        self.run_done.load(Ordering::SeqCst)
    }

    /// Delivers `m` and blocks until it was processed. Relies on the FIFO
    /// message loop: the barrier sent after `m` is only handled once `m`'s
    /// update (and frame capture) completed. Commands returned by `m` still
    /// complete asynchronously; use `wait_for` for their effects.
    pub(super) fn send_sync(&self, m: Msg) {
        self.handle.send(m);
        let (tx, rx) = mpsc::channel();
        self.handle.send(msg(SyncMsg(tx)));
        let deadline = Instant::now() + self.wait_timeout;
        loop {
            match rx.recv_timeout(POLL_INTERVAL) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // The program terminated before the barrier: no later frame.
                    if self.finished() {
                        return;
                    }
                    if Instant::now() > deadline {
                        panic!(
                            "tuitest: timed out after {:?} waiting for a message to be processed",
                            self.wait_timeout
                        );
                    }
                }
            }
        }
    }

    /// Sends a new terminal size.
    pub fn resize(&self, width: usize, height: usize) -> &Self {
        self.send_sync(msg(WindowSizeMsg { width, height }));
        self
    }

    /// Sends `s` one key press at a time, mirroring real typing.
    pub fn type_text(&self, s: &str) -> &Self {
        for c in s.chars() {
            self.send_sync(msg(KeyPressMsg(Key::rune(c))));
        }
        self
    }

    /// Sends one key by code with modifiers.
    pub fn press(&self, code: KeyCode, mods: KeyMod) -> &Self {
        self.send_sync(msg(KeyPressMsg::new(code, mods)));
        self
    }

    /// Shorthand for `press(KEY_ENTER, KeyMod::NONE)`.
    pub fn enter(&self) -> &Self {
        self.press(KEY_ENTER, KeyMod::NONE)
    }

    /// Delivers an arbitrary message.
    pub fn send<T: std::any::Any + Send>(&self, value: T) -> &Self {
        self.send_sync(msg(value));
        self
    }

    /// The latest ANSI-stripped frame.
    pub fn frame(&self) -> String {
        self.frames
            .lock()
            .unwrap()
            .frames
            .last()
            .cloned()
            .unwrap_or_default()
    }

    fn frame_count(&self) -> usize {
        self.frames.lock().unwrap().frames.len()
    }

    fn wait(&self, description: &str, ready: impl Fn() -> bool) -> &Self {
        let deadline = Instant::now() + self.wait_timeout;
        while !ready() {
            if Instant::now() > deadline {
                panic!(
                    "tuitest: timed out after {:?} waiting for {description}\n--- last frame ---\n{}",
                    self.wait_timeout,
                    self.frame()
                );
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        self
    }

    /// Polls the latest frame until `m` passes.
    pub fn wait_for(&self, m: &dyn Matcher) -> &Self {
        self.wait(&m.describe(), || m.matches(&self.frame()))
    }

    /// Waits for the terminal progress indicator to clear. Wait for visible
    /// output first so the initial idle frame cannot satisfy the wait.
    pub fn wait_for_idle(&self) -> &Self {
        self.wait("the terminal progress indicator to clear", || {
            let st = self.frames.lock().unwrap();
            !st.frames.is_empty() && !st.working
        })
    }

    /// Returns once no frame was captured for `quiet` (bounded by the timeout).
    pub fn wait_for_stable(&self, quiet: Duration) -> &Self {
        let deadline = Instant::now() + self.wait_timeout;
        let mut last = self.frame_count();
        let mut since = Instant::now();
        while Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
            let n = self.frame_count();
            if n != last {
                last = n;
                since = Instant::now();
                continue;
            }
            if since.elapsed() >= quiet {
                break;
            }
        }
        self
    }

    /// Immediately checks `m` against the latest frame.
    pub fn assert(&self, m: &dyn Matcher) -> &Self {
        let f = self.frame();
        assert!(
            m.matches(&f),
            "tuitest: assertion failed: {}\n--- frame ---\n{f}",
            m.describe()
        );
        self
    }

    /// Quits the program and waits for it (also done on drop).
    pub fn stop(&mut self) {
        self.handle.quit();
        let Some(run) = self.run.take() else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !run.is_finished() {
            if Instant::now() > deadline {
                eprintln!("tuitest: program did not shut down within 5s");
                return;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        if let Ok(Some(err)) = run.join() {
            if !std::thread::panicking() {
                panic!("tuitest: debug frame output failed: {err}");
            }
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
    }
}
