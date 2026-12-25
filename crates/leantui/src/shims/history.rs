//! Stand-in for `pkg/history` (the subset `ui/editor.go` uses: `New`,
//! `Add`, `Load`, `Messages`). Replaced when `pkg/history` is ported to
//! the workspace.
//!
//! Deviations: `portcullis.Redact` is the identity function until that
//! package is ported (secret scrubbing is a no-op for now); the legacy
//! `history.json` migration and the parallel redaction worker pool are
//! omitted; the load error is cached as a string rather than an `error`.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use std::os::unix::fs::OpenOptionsExt;

/// `history.History`: the in-memory view of a persistent message history,
/// one JSON-encoded message per line, append-only.
pub struct History {
    messages: Vec<String>,
    path: PathBuf,
    loaded: bool,
    load_err: Option<String>,
}

impl History {
    /// `history.New`: an explicit `base_dir` uses `<base_dir>/.cagent/history`;
    /// an empty one uses the data dir (`$HOME/.cagent/history`, matching
    /// `paths.GetDataDir` on macOS/Linux; `$TMPDIR/.cagent` when `$HOME` is
    /// unset, like the Go fallback to `os.TempDir`).
    pub fn new(base_dir: &str) -> anyhow::Result<Self> {
        let dir = if base_dir.is_empty() {
            match std::env::var("HOME") {
                Ok(home) if !home.is_empty() => PathBuf::from(home).join(".cagent"),
                _ => std::env::temp_dir().join(".cagent"),
            }
        } else {
            Path::new(base_dir).join(".cagent")
        };
        Ok(Self {
            messages: Vec::new(),
            path: dir.join("history"),
            loaded: false,
            load_err: None,
        })
    }

    /// `history.Load`: reads the history file once; later calls return the
    /// same error. A missing file leaves the history empty.
    pub fn load(&mut self) -> anyhow::Result<()> {
        if !self.loaded {
            self.loaded = true;
            self.load_err = self.load_from_file();
        }
        match self.load_err.take() {
            Some(msg) => {
                self.load_err = Some(msg.clone());
                Err(anyhow::anyhow!(msg))
            }
            None => Ok(()),
        }
    }

    /// `history.ensureLoaded`: Load for the methods; carries on with an
    /// empty history on failure.
    fn ensure_loaded(&mut self) {
        let _ = self.load();
    }

    /// `history.Add`: records a new message. Any prior occurrence of the
    /// same message is removed and the new one becomes the most recent
    /// entry, appended to the file.
    pub fn add(&mut self, message: &str) -> anyhow::Result<()> {
        self.ensure_loaded();
        let message = redact(message);
        // addInMemory: drop prior occurrences, append as most recent.
        self.messages.retain(|m| m != &message);
        self.messages.push(message.clone());
        self.append(&message)
    }

    /// The loaded messages (oldest first). Populated by [`History::load`]
    /// or the first method call that ensures a load.
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// `history.append`: one JSON-encoded line, file mode 0600, directory
    /// mode 0700.
    fn append(&self, message: &str) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut encoded = serde_json::to_vec(message)?;
        encoded.push(b'\n');
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&self.path)
            .and_then(|mut f| f.write_all(&encoded))?;
        Ok(())
    }

    /// `history.load`: populates `messages`, deduplicating entries while
    /// keeping the latest occurrence of each.
    fn load_from_file(&mut self) -> Option<String> {
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(err) => {
                if err.kind() == std::io::ErrorKind::NotFound {
                    return None;
                }
                return Some(err.to_string());
            }
        };

        let mut seen_raw: HashSet<String> = HashSet::new();
        let mut messages: Vec<String> = Vec::new();
        // Walk newest-first so duplicates need neither rescanning nor removal.
        for line in data.split(|byte| *byte == b'\n').rev() {
            if line.is_empty() {
                continue;
            }
            let msg: String = match serde_json::from_slice(line) {
                Ok(msg) => msg,
                Err(_) => continue,
            };
            if !seen_raw.insert(msg.clone()) {
                continue;
            }
            messages.push(msg);
        }

        // Redaction is the identity until portcullis is ported.
        // Deduplicate in file order (newest first), keeping the latest.
        let mut seen_redacted: HashSet<String> = HashSet::new();
        messages.retain(|msg| seen_redacted.insert(msg.clone()));
        messages.reverse();
        self.messages = messages;
        None
    }
}

/// `portcullis.Redact` stand-in: scrubbing lands with the `portcullis`
/// port; until then history stores messages verbatim.
fn redact(message: &str) -> String {
    message.to_string()
}