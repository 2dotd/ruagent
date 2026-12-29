//! Port of `tuitest/driver_test.go`. Go's package-level debug flags are
//! `DriverOptions` fields here, so the debug tests need no global state.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::debug::{DebugSink, FrameSink};
use super::driver::DEFAULT_WAIT_TIMEOUT;
use super::*;
use crate::tea::{
    msg, tick, Cmd, KeyMod, KeyPressMsg, Model, MouseClickMsg, MouseMotionMsg, Msg, ProgramHandle,
    ProgressBar, View, KEY_ENTER,
};

#[derive(Default)]
struct Echo {
    buf: String,
    delayed: String,
    working: bool,
}

struct Delayed(&'static str);

impl Echo {
    fn handle(&mut self, m: Msg) -> Cmd {
        if let Some(k) = m.downcast_ref::<KeyPressMsg>() {
            match k.0.code {
                KEY_ENTER => self.buf.clear(),
                c if c == 'x' as u32 => {
                    self.working = true;
                    return tick(Duration::from_millis(20), |_| msg(Delayed("later")));
                }
                _ => self.buf.push_str(&k.0.text),
            }
        } else if let Some(d) = m.downcast_ref::<Delayed>() {
            self.working = false;
            self.delayed = d.0.to_string();
        } else if m.is::<MouseClickMsg>() {
            self.buf = "clicked".into();
        } else if m.is::<MouseMotionMsg>() {
            self.delayed = "moved".into();
        }
        Cmd::none()
    }

    fn render(&self) -> View {
        let mut v = View::new(format!("echo: {} {}", self.buf, self.delayed));
        if self.working {
            v.progress_bar = Some(ProgressBar::default());
        }
        v
    }
}

impl Model for Echo {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, m: Msg) -> Cmd {
        self.handle(m)
    }
    fn view(&mut self) -> View {
        self.render()
    }
}

fn opts(timeout: Duration) -> DriverOptions {
    DriverOptions {
        wait_timeout: Some(timeout),
        ..Default::default()
    }
}

#[test]
fn type_and_assert() {
    let _g = crate::clipboard::test_lock();
    Driver::with_options(Echo::default(), 80, 24, opts(DEFAULT_WAIT_TIMEOUT))
        .type_text("hi")
        .assert(&*contains("echo: hi"));
}

#[test]
fn enter_clears_buffer() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(Echo::default(), 80, 24, DriverOptions::default());
    d.type_text("hello")
        .assert(&*contains("hello"))
        .enter()
        .assert(&*absent("hello"));
}

#[test]
fn wait_for_polls_async_frames() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(Echo::default(), 80, 24, opts(Duration::from_secs(2)));
    d.press('x' as u32, KeyMod::NONE)
        .wait_for(&*contains("later"));
}

#[test]
fn wait_for_idle() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(Echo::default(), 80, 24, DriverOptions::default());
    d.press('x' as u32, KeyMod::NONE)
        .wait_for_idle()
        .assert(&*contains("later"));
}

struct QuitModel(Echo);

impl Model for QuitModel {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, m: Msg) -> Cmd {
        if m.downcast_ref::<KeyPressMsg>()
            .is_some_and(|k| k.0.code == 'q' as u32)
        {
            return crate::tea::quit();
        }
        self.0.handle(m)
    }
    fn view(&mut self) -> View {
        self.0.render()
    }
}

#[test]
fn send_sync_returns_when_message_quits_program() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(
        QuitModel(Echo::default()),
        80,
        24,
        opts(Duration::from_secs(2)),
    );
    d.press('q' as u32, KeyMod::NONE);
}

struct ShutdownModel {
    echo: Echo,
    calls: Arc<AtomicUsize>,
    handle_seen: Arc<AtomicBool>,
    program_done: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    program_was_done: Arc<AtomicBool>,
}

impl Model for ShutdownModel {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, m: Msg) -> Cmd {
        self.echo.handle(m)
    }
    fn view(&mut self) -> View {
        self.echo.render()
    }
    fn set_program(&mut self, _program: ProgramHandle) {
        self.handle_seen.store(true, Ordering::SeqCst);
    }
    fn shutdown(&mut self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(done) = self.program_done.lock().unwrap().as_ref() {
            self.program_was_done
                .store(done.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }
}

#[test]
fn cleanup_shuts_down_model_after_program_stops() {
    let _g = crate::clipboard::test_lock();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(AtomicBool::new(false));
    let program_done: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::default();
    let was_done = Arc::new(AtomicBool::new(false));
    {
        let d = Driver::with_options(
            ShutdownModel {
                echo: Echo::default(),
                calls: calls.clone(),
                handle_seen: seen.clone(),
                program_done: program_done.clone(),
                program_was_done: was_done.clone(),
            },
            80,
            24,
            DriverOptions::default(),
        );
        *program_done.lock().unwrap() = Some(d.run_done.clone());
        d.type_text("hi").assert(&*contains("echo: hi"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
    // Dropping the driver stops the program, then runs `shutdown`.
    assert_eq!(calls.load(Ordering::SeqCst), 1, "shutdown called once");
    assert!(
        was_done.load(Ordering::SeqCst),
        "shutdown ran before the program had stopped"
    );
    assert!(seen.load(Ordering::SeqCst), "set_program wires the handle");
}

#[test]
fn mouse_helpers() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(Echo::default(), 80, 24, DriverOptions::default());
    d.type_text("target");
    assert_eq!(d.must_find_text("target"), ("echo: ".len() as i32, 0));
    assert_eq!(d.find_text(""), None);
    d.move_mouse_to_text("target").wait_for(&*contains("moved"));
    d.click_text("target").wait_for(&*contains("clicked"));
    d.drag(0, 0, 4, 0);
}

#[test]
fn clipboard_assertions() {
    let _g = crate::clipboard::test_lock();
    let d = Driver::with_options(Echo::default(), 80, 24, DriverOptions::default());
    d.clipboard
        .values
        .lock()
        .unwrap()
        .push("hello clipboard".into());
    d.wait_for_clipboard("clipboard")
        .assert_clipboard(&*contains("hello"));
    crate::clipboard::write("via hook").unwrap();
    assert_eq!(d.clipboard(), "via hook");
}

#[test]
fn matchers_table() {
    let frame = "the quick brown fox";
    for (name, m, want) in [
        ("contains hit", contains("quick"), true),
        ("contains miss", contains("slow"), false),
        ("containsAll hit", contains_all(&["quick", "fox"]), true),
        ("containsAll miss", contains_all(&["quick", "cat"]), false),
        ("absent hit", absent("cat"), true),
        ("absent miss", absent("fox"), false),
        ("matches hit", matches("br[ow]+n"), true),
        ("matches miss", matches("^fox"), false),
        ("not inverts", not(contains("cat")), true),
    ] {
        assert_eq!(m.matches(frame), want, "{name}: {}", m.describe());
    }
    assert_eq!(not(contains("x")).describe(), "NOT frame to contain \"x\"");
}

#[test]
fn debug_frames_dump() {
    let _g = crate::clipboard::test_lock();
    let base = tempfile::tempdir().unwrap();
    let mut d = Driver::with_options(
        Echo::default(),
        80,
        24,
        DriverOptions {
            dump_base: Some(base.path().to_path_buf()),
            ..Default::default()
        },
    );
    d.type_text("x").wait_for(&*contains("later"));
    let dir = d.dump_dir().unwrap().to_path_buf();
    d.stop();
    assert_eq!(dir.parent().unwrap(), base.path());
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    assert!(!entries.is_empty());
    let last = std::fs::read_to_string(entries.last().unwrap()).unwrap();
    assert!(last.contains("later"), "{last:?}");
}

#[test]
fn debug_live_frames() {
    let _g = crate::clipboard::test_lock();
    let out: Arc<Mutex<Vec<u8>>> = Arc::default();
    let writer: Arc<Mutex<dyn std::io::Write + Send>> =
        Arc::new(Mutex::new(SharedBuf(out.clone())));
    let d = Driver::with_options(
        Echo::default(),
        80,
        24,
        DriverOptions {
            live: true,
            live_writer: Some(writer),
            ..Default::default()
        },
    );
    d.type_text("hi");
    let got = String::from_utf8(out.lock().unwrap().clone()).unwrap();
    assert!(got.contains("--- tuitest frame"));
    assert!(got.contains("echo: hi"));
}

struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn debug_frame_dumps_are_isolated() {
    let base = tempfile::tempdir().unwrap();
    let other = base.path().join("other.txt");
    std::fs::write(&other, "keep").unwrap();
    let o = DriverOptions {
        dump_base: Some(base.path().to_path_buf()),
        ..Default::default()
    };
    let mut first = DebugSink::new(&o).unwrap();
    first.frame("first frame");
    assert!(first.err().is_none());
    let mut second = DebugSink::new(&o).unwrap();
    second.frame("second frame");
    let (d1, d2) = (
        first.dump_dir.clone().unwrap(),
        second.dump_dir.clone().unwrap(),
    );
    assert_ne!(d1, d2);
    assert_eq!(d1.parent().unwrap(), base.path());
    assert_eq!(std::fs::read_to_string(other).unwrap(), "keep");
    assert_eq!(
        std::fs::read_to_string(d1.join("0001.txt")).unwrap(),
        "first frame"
    );
    assert_eq!(
        std::fs::read_to_string(d2.join("0001.txt")).unwrap(),
        "second frame"
    );
}

/// Go `TestAssertGolden_UpdateThenCompare`: with the update flag set the
/// golden is (re)written; afterward comparison succeeds for the same frame
/// and fails for a different one.
#[test]
fn assert_golden_update_then_compare() {
    struct RestoreUpdate(Option<std::ffi::OsString>);

    impl Drop for RestoreUpdate {
        fn drop(&mut self) {
            match &self.0 {
                Some(value) => std::env::set_var("RUAGENT_TUITEST_UPDATE", value),
                None => std::env::remove_var("RUAGENT_TUITEST_UPDATE"),
            }
        }
    }

    let _restore = RestoreUpdate(std::env::var_os("RUAGENT_TUITEST_UPDATE"));
    let dir = tempfile::tempdir().unwrap();
    let name = "unit_golden";
    let path = dir.path().join(format!("{name}.golden"));

    std::env::set_var("RUAGENT_TUITEST_UPDATE", "1");
    assert_golden(dir.path(), name, "frame-A");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "frame-A");

    std::env::remove_var("RUAGENT_TUITEST_UPDATE");
    assert_golden(dir.path(), name, "frame-A"); // matches -> no failure
    let mismatch = std::panic::catch_unwind(|| assert_golden(dir.path(), name, "frame-B"));
    assert!(mismatch.is_err());
    let missing = std::panic::catch_unwind(|| assert_golden(dir.path(), "missing", "x"));
    assert!(missing.is_err());
}
