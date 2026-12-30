//! Port of docker-agent `pkg/history`: the user's message history in an
//! append-only file (one JSON string per line) with cursor navigation and
//! search.
//!
//! Deviation: Go calls `portcullis.Redact` directly. portcullis lives in
//! `ruagent-hooks`, above this crate, so callers pass the redactor in
//! (`ruagent_hooks::portcullis::redact`).

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::paths;

/// Scrubs secret material from a message before it is stored.
pub type Redactor = fn(&str) -> String;

/// Go `history.History`. The cursor stays in `[0, len(messages)]`, where
/// `len(messages)` means "past the most recent entry".
#[derive(Debug, Clone)]
pub struct History {
    /// Go `Messages`: populated by [`History::load`] or the first method call.
    pub messages: Vec<String>,
    path: PathBuf,
    current: usize,
    redact: Redactor,
    /// Go `loadOnce`: false once loaded (or for [`History::new_at_dir`]).
    pending_load: bool,
    load_err: Option<io::ErrorKind>,
    load_err_msg: String,
}

impl History {
    /// Go `New`: `paths::get_data_dir()/history` when `base_dir` is empty,
    /// otherwise `base_dir/.cagent/history`. The file is read on first use;
    /// legacy `history.json` is imported before returning.
    pub fn new(base_dir: &str, redact: Redactor) -> io::Result<Self> {
        let dir = if base_dir.is_empty() {
            paths::get_data_dir()
        } else {
            // Go history.go:44 disables the cop too: an explicit base dir keeps
            // the caller-supplied root layout.
            Path::new(base_dir).join(".cagent") // lint:allow(Lint/StatePathViaPathsPackage)
        };
        let h = Self {
            messages: Vec::new(),
            path: dir.join("history"),
            current: 0,
            redact,
            pending_load: true,
            load_err: None,
            load_err_msg: String::new(),
        };
        h.migrate_old_history(&dir)?;
        Ok(h)
    }

    /// Go `NewAtDir`: loads `dir/history` without the `.cagent` segment, for
    /// embedders that keep agent state under their own layout.
    pub fn new_at_dir(dir: impl AsRef<Path>, redact: Redactor) -> io::Result<Self> {
        let mut h = Self {
            messages: Vec::new(),
            path: dir.as_ref().join("history"),
            current: 0,
            redact,
            pending_load: false,
            load_err: None,
            load_err_msg: String::new(),
        };
        match h.read() {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        h.current = h.messages.len();
        Ok(h)
    }

    /// Go `Load`: reads the file once; later calls return the same error.
    pub fn load(&mut self) -> io::Result<()> {
        if self.pending_load {
            self.pending_load = false;
            if let Err(e) = self.read() {
                if e.kind() != io::ErrorKind::NotFound {
                    self.load_err = Some(e.kind());
                    self.load_err_msg = e.to_string();
                }
            }
            self.current = self.messages.len();
        }
        match self.load_err {
            Some(kind) => Err(io::Error::new(kind, self.load_err_msg.clone())),
            None => Ok(()),
        }
    }

    /// Go `ensureLoaded`: methods carry on with an empty history on error.
    fn ensure_loaded(&mut self) {
        let _ = self.load();
    }

    /// Go `Add`: redacts, moves the message to the most recent slot and
    /// appends it to the file.
    pub fn add(&mut self, message: &str) -> io::Result<()> {
        self.ensure_loaded();
        let message = (self.redact)(message);
        self.add_in_memory(message.clone());
        self.current = self.messages.len();
        self.append(&message)
    }

    /// Go `Len`.
    pub fn len(&mut self) -> usize {
        self.ensure_loaded();
        self.messages.len()
    }

    pub fn is_empty(&mut self) -> bool {
        self.len() == 0
    }

    /// Go `Previous`: steps the cursor back; "" when empty.
    pub fn previous(&mut self) -> String {
        self.ensure_loaded();
        if self.messages.is_empty() {
            return String::new();
        }
        if self.current > 0 {
            self.current -= 1;
        }
        self.messages[self.current].clone()
    }

    /// Go `Next`: steps the cursor forward; "" past the most recent entry.
    #[allow(clippy::should_implement_trait)] // Go name; not an iterator
    pub fn next(&mut self) -> String {
        self.ensure_loaded();
        if self.current + 1 >= self.messages.len() {
            self.current = self.messages.len();
            return String::new();
        }
        self.current += 1;
        self.messages[self.current].clone()
    }

    /// Go `SetCurrent`: clamps `i` to `[0, len]`.
    pub fn set_current(&mut self, i: isize) {
        self.ensure_loaded();
        self.current = usize::try_from(i).unwrap_or(0).min(self.messages.len());
    }

    /// Go `LatestMatch`: the newest message strictly longer than `prefix`
    /// that starts with it, or "".
    pub fn latest_match(&mut self, prefix: &str) -> String {
        self.ensure_loaded();
        self.messages
            .iter()
            .rev()
            .find(|m| m.len() > prefix.len() && m.starts_with(prefix))
            .cloned()
            .unwrap_or_default()
    }

    /// Go `FindPrevContains`: searches backward from `from - 1`.
    pub fn find_prev_contains(&mut self, query: &str, from: isize) -> Option<(String, usize)> {
        self.ensure_loaded();
        let q = query.to_lowercase();
        let start = from.min(self.messages.len() as isize) - 1;
        (0..=start)
            .rev()
            .filter_map(|i| usize::try_from(i).ok())
            .find(|&i| q.is_empty() || self.messages[i].to_lowercase().contains(&q))
            .map(|i| (self.messages[i].clone(), i))
    }

    /// Go `FindNextContains`: searches forward from `from + 1`.
    pub fn find_next_contains(&mut self, query: &str, from: isize) -> Option<(String, usize)> {
        self.ensure_loaded();
        let q = query.to_lowercase();
        let start = usize::try_from(from.saturating_add(1).max(0)).unwrap_or(0);
        (start..self.messages.len())
            .find(|&i| q.is_empty() || self.messages[i].to_lowercase().contains(&q))
            .map(|i| (self.messages[i].clone(), i))
    }

    /// Go `addInMemory`.
    fn add_in_memory(&mut self, message: String) {
        self.messages.retain(|m| *m != message);
        self.messages.push(message);
    }

    /// Go `append`: one JSON-encoded line, file 0600 in a 0700 dir.
    fn append(&self, message: &str) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.create(parent)?;
        }
        let mut encoded = serde_json::to_vec(message).map_err(io::Error::other)?;
        encoded.push(b'\n');
        let mut opts = std::fs::OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        opts.open(&self.path)?.write_all(&encoded)
    }

    /// Go `load`: dedups keeping the latest occurrence, redacts, then dedups
    /// again since redaction can make distinct entries equal.
    fn read(&mut self) -> io::Result<()> {
        let data = std::fs::read(&self.path)?;
        let mut seen_raw = HashSet::new();
        let mut messages = Vec::new();
        // Newest first so duplicates need neither rescanning nor removal.
        for line in data.split(|b| *b == b'\n').rev() {
            if line.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_slice::<String>(line) else {
                continue;
            };
            if seen_raw.insert(msg.clone()) {
                messages.push(msg);
            }
        }
        redact_messages(&mut messages, self.redact);
        let mut seen_redacted = HashSet::new();
        messages.retain(|m| seen_redacted.insert(m.clone()));
        messages.reverse();
        self.messages = messages;
        Ok(())
    }

    /// Go `migrateOldHistory`: imports legacy `history.json` into the line
    /// format and removes it.
    fn migrate_old_history(&self, dir: &Path) -> io::Result<()> {
        #[derive(serde::Deserialize)]
        struct Old {
            #[serde(default)]
            messages: Vec<String>,
        }
        let old_path = dir.join("history.json");
        let data = match std::fs::read(&old_path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let old: Old = serde_json::from_slice(&data).map_err(io::Error::other)?;
        for msg in &old.messages {
            self.append(&(self.redact)(msg))?;
        }
        std::fs::remove_file(old_path)
    }
}

/// Go `redactMessages`: redacts in place, spread over the available CPUs.
fn redact_messages(messages: &mut [String], redact: Redactor) {
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(messages.len());
    if workers <= 1 {
        for m in messages.iter_mut() {
            *m = redact(m);
        }
        return;
    }
    let chunk = messages.len().div_ceil(workers);
    std::thread::scope(|s| {
        for part in messages.chunks_mut(chunk) {
            s.spawn(move || {
                for m in part {
                    *m = redact(m);
                }
            });
        }
    });
}
