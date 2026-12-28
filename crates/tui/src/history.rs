//! Port of `docker-agent/pkg/history` (persistent message history).

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

/// Persistent message history, one JSON-encoded message per line, append-only (`history.History`).
#[derive(Debug, Clone)]
pub struct History {
    messages: Vec<String>,
    current: Option<usize>,
    path: PathBuf,
    loaded: bool,
    load_err: Option<String>,
}

impl History {
    /// Creates a history store at `<base_dir>/.cagent/history` (or `$HOME/.cagent/history` when empty).
    pub fn new(base_dir: &str) -> Result<Self, String> {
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
            current: None,
            path: dir.join("history"),
            loaded: false,
            load_err: None,
        })
    }

    /// Reads the history file once; a missing file leaves the history empty (`Load`).
    pub fn load(&mut self) -> Result<(), String> {
        if !self.loaded {
            self.loaded = true;
            self.load_err = self.load_from_file();
        }
        match self.load_err.as_ref() {
            Some(msg) => Err(msg.clone()),
            None => Ok(()),
        }
    }

    fn ensure_loaded(&mut self) {
        let _ = self.load();
    }

    /// Records a new message, deduplicating prior occurrences (`Add`).
    pub fn add(&mut self, message: &str) -> Result<(), String> {
        self.ensure_loaded();
        let message = message.to_string();
        self.messages.retain(|m| m != &message);
        self.messages.push(message.clone());
        self.current = None;
        self.append(&message)
    }

    pub fn len(&mut self) -> usize {
        self.ensure_loaded();
        self.messages.len()
    }

    pub fn is_empty(&mut self) -> bool {
        self.len() == 0
    }

    pub fn set_current(&mut self, idx: usize) {
        if idx < self.messages.len() {
            self.current = Some(idx);
        }
    }

    pub fn previous(&mut self) -> String {
        self.ensure_loaded();
        if self.messages.is_empty() {
            return String::new();
        }
        let next = match self.current {
            None => self.messages.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.current = Some(next);
        self.messages[next].clone()
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> String {
        self.ensure_loaded();
        let Some(cur) = self.current else {
            return String::new();
        };
        if cur + 1 >= self.messages.len() {
            self.current = None;
            return String::new();
        }
        let next = cur + 1;
        self.current = Some(next);
        self.messages[next].clone()
    }

    pub fn latest_match(&mut self, prefix: &str) -> String {
        self.ensure_loaded();
        if prefix.is_empty() {
            return String::new();
        }
        self.messages
            .iter()
            .rev()
            .find(|m| m.starts_with(prefix))
            .cloned()
            .unwrap_or_default()
    }

    pub fn find_prev_contains(&mut self, query: &str, from: isize) -> Option<(String, usize)> {
        self.ensure_loaded();
        if query.is_empty() || self.messages.is_empty() {
            return None;
        }
        let q = query.to_lowercase();
        let start = (from - 1).min(self.messages.len() as isize - 1);
        if start < 0 {
            return None;
        }
        for i in (0..=start as usize).rev() {
            if self.messages[i].to_lowercase().contains(&q) {
                return Some((self.messages[i].clone(), i));
            }
        }
        None
    }

    pub fn find_next_contains(&mut self, query: &str, from: isize) -> Option<(String, usize)> {
        self.ensure_loaded();
        if query.is_empty() || self.messages.is_empty() {
            return None;
        }
        let q = query.to_lowercase();
        let start = (from + 1).max(0) as usize;
        for i in start..self.messages.len() {
            if self.messages[i].to_lowercase().contains(&q) {
                return Some((self.messages[i].clone(), i));
            }
        }
        None
    }

    /// Returns the loaded messages, oldest first (`Messages`).
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Returns the most recent message, if any (`Latest`).
    pub fn latest(&self) -> Option<&str> {
        self.messages.last().map(String::as_str)
    }

    fn append(&self, message: &str) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut encoded = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        encoded.push(b'\n');
        let mut opts = std::fs::OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        opts.mode(0o600);
        opts.open(&self.path)
            .and_then(|mut f| f.write_all(&encoded))
            .map_err(|e| e.to_string())
    }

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

        let mut seen = HashSet::new();
        let mut messages = Vec::new();
        for line in data.split(|byte| *byte == b'\n').rev() {
            if line.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_slice::<String>(line) else {
                continue;
            };
            if seen.insert(msg.clone()) {
                messages.push(msg);
            }
        }
        messages.reverse();
        self.messages = messages;
        None
    }
}
