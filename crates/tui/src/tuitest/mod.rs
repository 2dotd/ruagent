//! Port of `pkg/tui/tuitest`: a black-box harness that drives a [`Model`]
//! through a real headless [`Program`] and asserts on captured frames.
//!
//! ```ignore
//! Driver::new(model, 120, 40)
//!     .type_text("What's 2+2?")
//!     .enter()
//!     .wait_for(&contains("4"))
//!     .assert_golden("basic_math");
//! ```
//!
//! Frames are captured inside the wrapped model's `update` on the program
//! task, so capture is race-free. Failures panic (Go `t.Fatalf`).
//!
//! Debugging (Go flags → environment variables):
//! `RUAGENT_TUITEST_LIVE=1` streams frames to stderr,
//! `RUAGENT_TUITEST_FRAMES=<dir>` dumps them to files,
//! `RUAGENT_TUITEST_UPDATE=1` rewrites goldens.

mod matchers;

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use matchers::*;

use crate::ansi::string_width;
use crate::internal::ansiline::plain_frame;
use crate::tea::{
    msg, Cmd, Key, KeyCode, KeyMod, KeyPressMsg, Model, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg,
    MouseReleaseMsg, Msg, Program, ProgramHandle, ProgramOptions, View, WindowSizeMsg, KEY_ENTER,
};

const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

#[derive(Default)]
struct FrameStore {
    frames: Vec<String>,
    working: bool,
}

type Frames = Arc<Mutex<FrameStore>>;

trait FrameSink: Send {
    fn frame(&mut self, frame: &str);
    fn err(&self) -> Option<String>;
}

type LiveWriter = Arc<Mutex<dyn std::io::Write + Send>>;

/// Driver configuration (Go `Option`s and debug flags).
#[derive(Clone, Default)]
pub struct DriverOptions {
    /// WaitFor deadline (default 10s).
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

struct DebugSink {
    live: Option<LiveWriter>,
    dump_dir: Option<PathBuf>,
    index: usize,
    first_err: Option<String>,
}

impl DebugSink {
    fn new(opts: &DriverOptions) -> Option<DebugSink> {
        if !opts.live && opts.dump_base.is_none() {
            return None;
        }
        let dump_dir = opts.dump_base.as_ref().map(|base| {
            let _ = std::fs::create_dir_all(base);
            let dir = tempfile::Builder::new()
                .prefix("frames-")
                .tempdir_in(base)
                .expect("tuitest: creating frame dump dir")
                .keep();
            eprintln!("tuitest: dumping frames to {}", dir.display());
            dir
        });
        let live = opts.live.then(|| {
            opts.live_writer
                .clone()
                .unwrap_or_else(|| Arc::new(Mutex::new(std::io::stderr())) as LiveWriter)
        });
        Some(DebugSink {
            live,
            dump_dir,
            index: 0,
            first_err: None,
        })
    }
}
impl FrameSink for DebugSink {
    fn frame(&mut self, frame: &str) {
        if self.first_err.is_some() {
            return;
        }
        self.index += 1;
        if let Some(w) = &self.live {
            let r = write!(w.lock().unwrap(), "\x1b[2J\x1b[H--- tuitest frame {:04} ---\n{frame}\n", self.index);
            if let Err(e) = r {
                self.first_err = Some(e.to_string());
                return;
            }
        }
        if let Some(dir) = &self.dump_dir {
            if let Err(e) = std::fs::write(dir.join(format!("{:04}.txt", self.index)), frame) {
                self.first_err = Some(e.to_string());
            }
        }
    }

    fn err(&self) -> Option<String> {
        self.first_err.clone()
    }
}

/// Barrier sentinel: acked by the capture model without touching the inner one.
struct SyncMsg(mpsc::Sender<()>);

struct CaptureModel<M: Model> {
    inner: M,
    frames: Frames,
    sink: Option<Box<dyn FrameSink>>,
}

impl<M: Model> CaptureModel<M> {
    fn record_frame(&mut self) {
        let view = self.inner.view();
        let frame = plain_frame(&view.content);
        // Sink first: the store push is what waiters synchronize on.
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

/// Drives a model and exposes a fluent assertion API.
pub struct Driver {
    handle: ProgramHandle,
    frames: Frames,
    clipboard: Arc<Mutex<Vec<String>>>,
    _restore_clipboard: crate::clipboard::RestoreWriter,
    wait_timeout: Duration,
    dump_dir: Option<PathBuf>,
    golden_dir: PathBuf,
    run: Option<JoinHandle<Option<String>>>,
    done: Arc<Mutex<bool>>,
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
    pub fn with_options<M: Model + 'static>(model: M, width: usize, height: usize, opts: DriverOptions) -> Self {
        let sink = DebugSink::new(&opts);
        let dump_dir = sink.as_ref().and_then(|s| s.dump_dir.clone());
        let frames: Frames = Arc::default();
        let clipboard: Arc<Mutex<Vec<String>>> = Arc::default();
        let c = clipboard.clone();
        let restore = crate::clipboard::set_writer_for_test(move |s| {
            c.lock().unwrap().push(s.to_string());
            Ok(())
        });

        let (handle_tx, handle_rx) = mpsc::channel();
        let done = Arc::new(Mutex::new(false));
        let done_flag = done.clone();
        let f = frames.clone();
        let run = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tuitest: runtime");
            let result = rt.block_on(async move {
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
                let err = capture.sink.as_ref().and_then(|s| s.err());
                capture.inner.shutdown();
                err
            });
            *done_flag.lock().unwrap() = true;
            result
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
            done,
        };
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
        *self.done.lock().unwrap()
    }

    /// Delivers `m` and blocks until it was processed (FIFO barrier).
    fn send_sync(&self, m: Msg) {
        self.handle.send(m);
        let (tx, rx) = mpsc::channel();
        self.handle.send(msg(SyncMsg(tx)));
        let deadline = Instant::now() + self.wait_timeout;
        loop {
            match rx.recv_timeout(POLL_INTERVAL) {
                Ok(()) => return,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.finished() {
                        return;
                    }
                    if Instant::now() > deadline {
                        panic!("tuitest: timed out after {:?} waiting for a message to be processed", self.wait_timeout);
                    }
                }
            }
        }
    }

    pub fn resize(&self, width: usize, height: usize) -> &Self {
        self.send_sync(msg(WindowSizeMsg { width, height }));
        self
    }

    /// Sends `s` one key press at a time.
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
        self.frames.lock().unwrap().frames.last().cloned().unwrap_or_default()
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

    /// Waits for the terminal progress indicator to clear.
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

    pub fn assert(&self, m: &dyn Matcher) -> &Self {
        let f = self.frame();
        assert!(m.matches(&f), "tuitest: assertion failed: {}\n--- frame ---\n{f}", m.describe());
        self
    }

    /// Compares the latest frame with `<golden_dir>/<name>.golden`.
    pub fn assert_golden(&self, name: &str) -> &Self {
        assert_golden(&self.golden_dir, name, &self.frame());
        self
    }

    pub fn clipboard(&self) -> String {
        self.clipboard.lock().unwrap().last().cloned().unwrap_or_default()
    }

    pub fn wait_for_clipboard(&self, substr: &str) -> &Self {
        let deadline = Instant::now() + self.wait_timeout;
        while Instant::now() < deadline {
            if self.clipboard().contains(substr) {
                return self;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        panic!(
            "tuitest: timed out after {:?} waiting for clipboard to contain {substr:?}\n--- clipboard ---\n{}",
            self.wait_timeout,
            self.clipboard()
        );
    }

    pub fn assert_clipboard(&self, m: &dyn Matcher) -> &Self {
        let c = self.clipboard();
        assert!(m.matches(&c), "tuitest: clipboard assertion failed: {}\n--- clipboard ---\n{c}", m.describe());
        self
    }

    pub fn move_mouse(&self, x: i32, y: i32) -> &Self {
        self.send_sync(msg(MouseMotionMsg(Mouse::at(x, y, MouseButton::None))));
        self
    }

    pub fn click(&self, x: i32, y: i32) -> &Self {
        self.send_sync(msg(MouseClickMsg(Mouse::at(x, y, MouseButton::Left))));
        self.send_sync(msg(MouseReleaseMsg(Mouse::at(x, y, MouseButton::Left))));
        self
    }

    pub fn drag(&self, from_x: i32, from_y: i32, to_x: i32, to_y: i32) -> &Self {
        self.send_sync(msg(MouseClickMsg(Mouse::at(from_x, from_y, MouseButton::Left))));
        self.send_sync(msg(MouseMotionMsg(Mouse::at(
            (from_x + to_x) / 2,
            (from_y + to_y) / 2,
            MouseButton::Left,
        ))));
        self.send_sync(msg(MouseMotionMsg(Mouse::at(to_x, to_y, MouseButton::Left))));
        self.send_sync(msg(MouseReleaseMsg(Mouse::at(to_x, to_y, MouseButton::Left))));
        self
    }

    /// Cell position of the first occurrence of `text` in the frame.
    pub fn find_text(&self, text: &str) -> Option<(i32, i32)> {
        if text.is_empty() {
            return None;
        }
        self.frame()
            .split('\n')
            .enumerate()
            .find_map(|(y, l)| l.find(text).map(|i| (string_width(&l[..i]) as i32, y as i32)))
    }

    pub fn must_find_text(&self, text: &str) -> (i32, i32) {
        self.find_text(text)
            .unwrap_or_else(|| panic!("tuitest: could not find {text:?} in frame\n--- frame ---\n{}", self.frame()))
    }

    pub fn click_text(&self, text: &str) -> &Self {
        let (x, y) = self.must_find_text(text);
        self.click(x, y)
    }

    pub fn move_mouse_to_text(&self, text: &str) -> &Self {
        let (x, y) = self.must_find_text(text);
        self.move_mouse(x, y)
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

/// Compares `actual` with `<dir>/<name>.golden`, or rewrites it when
/// `RUAGENT_TUITEST_UPDATE` is set.
pub fn assert_golden(dir: &std::path::Path, name: &str, actual: &str) {
    let path = dir.join(format!("{name}.golden"));
    if std::env::var_os("RUAGENT_TUITEST_UPDATE").is_some() {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).expect("tuitest: creating golden dir");
        }
        std::fs::write(&path, actual).expect("tuitest: writing golden");
        eprintln!("tuitest: wrote golden {}", path.display());
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "tuitest: reading golden {}: {e}\nrun with RUAGENT_TUITEST_UPDATE=1 to create it",
            path.display()
        )
    });
    assert!(
        want == actual,
        "tuitest: frame does not match golden {}\nrun with RUAGENT_TUITEST_UPDATE=1 to accept the change\n--- want ---\n{want}\n--- got ---\n{actual}",
        path.display()
    );
}

#[cfg(test)]
mod tests;
