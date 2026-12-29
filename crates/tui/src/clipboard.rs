//! Clipboard writer hook. In Go it lives in `components/messages`
//! (`SetClipboardWriterForTest`); it is here so `tuitest` can capture copies
//! before that package is ported. Components write through [`write`].

use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use crate::components::notification;
use crate::tea::{self, Cmd};

type Writer = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

static WRITER: RwLock<Option<Writer>> = RwLock::new(None);
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Serializes tests that swap the global clipboard writer.
pub fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Writes `s` to the clipboard via the installed writer (no-op without one).
pub fn write(s: &str) -> Result<(), String> {
    match WRITER.read().unwrap().clone() {
        Some(w) => w(s),
        None => Ok(()),
    }
}

/// Replaces the writer; dropping the guard restores the previous one.
pub fn set_writer_for_test(
    f: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
) -> RestoreWriter {
    let previous = WRITER.write().unwrap().replace(Arc::new(f));
    RestoreWriter(Some(previous))
}

/// Copies text to the system clipboard and confirms with a toast
/// (`messages.CopyTextToClipboard`).
pub fn copy_text_to_clipboard(text: &str) -> Cmd {
    tea::sequence(vec![
        copy_text_to_clipboard_silent(text),
        notification::success_cmd("Text copied to clipboard."),
    ])
}

/// Copies text to the system clipboard without a toast notification
/// (`messages.copyTextToClipboardSilent`).
pub fn copy_text_to_clipboard_silent(text: &str) -> Cmd {
    let owned = text.to_string();
    tea::sequence(vec![
        Cmd::from_fn(move || {
            let _ = write(&owned);
            None
        }),
        tea::set_clipboard(text),
    ])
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
