//! Port of `tuitest/debug.go`. Go's `-tuitest.live` / `-tuitest.frames`
//! flags are [`DriverOptions`](super::DriverOptions) fields, seeded from
//! `RUAGENT_TUITEST_LIVE` / `RUAGENT_TUITEST_FRAMES`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::DriverOptions;

/// Writer for live frames (Go `liveWriter`).
pub type LiveWriter = Arc<Mutex<dyn std::io::Write + Send>>;

/// Receives captured frames for optional debugging side effects.
pub(super) trait FrameSink: Send {
    fn frame(&mut self, frame: &str);
    fn err(&self) -> Option<String>;
}

pub(super) struct DebugSink {
    live: Option<LiveWriter>,
    pub(super) dump_dir: Option<PathBuf>,
    index: usize,
    first_err: Option<String>,
}

impl DebugSink {
    pub(super) fn new(opts: &DriverOptions) -> Option<DebugSink> {
        if !opts.live && opts.dump_base.is_none() {
            return None;
        }
        let dump_dir = opts.dump_base.as_ref().map(|base| {
            let _ = std::fs::create_dir_all(base);
            // A test can create multiple drivers; keep their frame sequences separate.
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
            // Clear screen + home cursor so an attached terminal shows the
            // current frame while logs stay plain enough to inspect.
            let r = write!(
                w.lock().unwrap(),
                "\x1b[2J\x1b[H--- tuitest frame {:04} ---\n{frame}\n",
                self.index
            );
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
