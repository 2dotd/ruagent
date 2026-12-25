//! Clipboard writer hook. In Go it lives in `components/messages`
//! (`SetClipboardWriterForTest`); it is here so `tuitest` can capture copies
//! before that package is ported. Components write through [`write`].

use std::sync::{Arc, RwLock};

type Writer = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

static WRITER: RwLock<Option<Writer>> = RwLock::new(None);

/// Writes `s` to the clipboard via the installed writer (no-op without one).
pub fn write(s: &str) -> Result<(), String> {
    match WRITER.read().unwrap().clone() {
        Some(w) => w(s),
        None => Ok(()),
    }
}

/// Replaces the writer; dropping the guard restores the previous one.
pub fn set_writer_for_test(f: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) -> RestoreWriter {
    let previous = WRITER.write().unwrap().replace(Arc::new(f));
    RestoreWriter(Some(previous))
}

/// Restores the previous clipboard writer on drop.
pub struct RestoreWriter(Option<Option<Writer>>);

impl Drop for RestoreWriter {
    fn drop(&mut self) {
        if let Some(prev) = self.0.take() {
            *WRITER.write().unwrap() = prev;
        }
    }
}
