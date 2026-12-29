//! Port of `tuitest/clipboard.go`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::{Driver, Matcher, POLL_INTERVAL};
use crate::clipboard::{set_writer_for_test, RestoreWriter};

#[derive(Clone, Default)]
pub(super) struct ClipboardStore {
    pub(super) values: Arc<Mutex<Vec<String>>>,
}

/// Installs a spy writer so tests never touch the real system clipboard.
/// Dropping the returned guard restores the previous writer.
pub(super) fn new_clipboard_store() -> (ClipboardStore, RestoreWriter) {
    let store = ClipboardStore::default();
    let values = store.values.clone();
    let restore = set_writer_for_test(move |s| {
        values.lock().unwrap().push(s.to_string());
        Ok(())
    });
    (store, restore)
}

impl ClipboardStore {
    pub(super) fn latest(&self) -> String {
        self.values
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

impl Driver {
    /// The latest text copied through the TUI's clipboard path.
    pub fn clipboard(&self) -> String {
        self.clipboard.latest()
    }

    /// Polls until the latest copied text contains `substr`.
    pub fn wait_for_clipboard(&self, substr: &str) -> &Self {
        let deadline = Instant::now() + self.wait_timeout;
        while Instant::now() < deadline {
            if self.clipboard.latest().contains(substr) {
                return self;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        panic!(
            "tuitest: timed out after {:?} waiting for clipboard to contain {substr:?}\n--- clipboard ---\n{}",
            self.wait_timeout,
            self.clipboard.latest()
        );
    }

    /// Immediately checks the latest copied text with `m`.
    pub fn assert_clipboard(&self, m: &dyn Matcher) -> &Self {
        let c = self.clipboard.latest();
        assert!(
            m.matches(&c),
            "tuitest: clipboard assertion failed: {}\n--- clipboard ---\n{c}",
            m.describe()
        );
        self
    }
}
