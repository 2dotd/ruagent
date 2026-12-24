//! Port of `pkg/safety`: the runtime's canonical tool-call safety taxonomy.
//! A pure classifier that attaches a [`Label`] to every tool call; the
//! (safety mode × label) table in the runtime does the gating. Failures
//! degrade to [`Class::Unknown`] — a labeller must never block a call.

mod classify;

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use classify::{classify_command, contains_shell_metacharacter};

/// Three-value safety taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    /// Positively recognised as read-only (safe-list command or ReadOnlyHint).
    Safe,
    /// Positively recognised as destructive (pattern or DestructiveHint).
    Destructive,
    /// No positive knowledge.
    Unknown,
}

impl Class {
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Safe => "safe",
            Class::Destructive => "destructive",
            Class::Unknown => "unknown",
        }
    }
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a [`Label`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// MCP annotations (ReadOnlyHint / DestructiveHint).
    Annotation,
    /// Shell-command pattern taxonomy.
    Classifier,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Annotation => "annotation",
            Origin::Classifier => "classifier",
        }
    }
}

/// Metadata keys on tool-call confirmation events.
pub const META_SAFETY_LABEL: &str = "safety_label";
pub const META_BLAST_RADIUS: &str = "blast_radius";
pub const META_CATEGORY: &str = "category";
pub const META_REASON: &str = "reason";

/// Safety sticker attached to a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub class: Class,
    pub origin: Origin,
    /// safe | low | medium | high | unknown; empty when nothing to say.
    pub blast_radius: String,
    /// Taxonomy category of the matched pattern; empty when none matched.
    pub category: String,
    pub reason: String,
}

impl Label {
    pub fn new(class: Class, origin: Origin) -> Self {
        Self {
            class,
            origin,
            blast_radius: String::new(),
            category: String::new(),
            reason: String::new(),
        }
    }

    /// Confirmation-event metadata. Empty fields are omitted; the reason
    /// only for safe/destructive, so unknown's boilerplate can't clobber a
    /// hook's more specific reason.
    pub fn metadata(&self) -> HashMap<String, String> {
        let mut meta = HashMap::from([(META_SAFETY_LABEL.to_string(), self.class.to_string())]);
        if !self.blast_radius.is_empty() {
            meta.insert(META_BLAST_RADIUS.into(), self.blast_radius.clone());
        }
        if !self.category.is_empty() {
            meta.insert(META_CATEGORY.into(), self.category.clone());
        }
        if !self.reason.is_empty() && self.class != Class::Unknown {
            meta.insert(META_REASON.into(), self.reason.clone());
        }
        meta
    }
}

/// Builtin tools that run the shell command in their `cmd` argument.
/// Literals so this crate needn't depend on the tools crate; names are
/// wire protocol, renames are caught by tests on both sides.
pub const SHELL_TOOL_NAME: &str = "shell";
pub const BACKGROUND_JOB_TOOL_NAME: &str = "run_background_job";

/// Whether `tool_name` must be classified by command text, not hints.
pub fn is_command_tool(tool_name: &str) -> bool {
    tool_name == SHELL_TOOL_NAME || tool_name == BACKGROUND_JOB_TOOL_NAME
}

/// Labels a tool call: command tools by command text, others by hints.
pub fn label_tool_call(
    tool_name: &str,
    args: &Map<String, Value>,
    read_only_hint: bool,
    destructive_hint: bool,
) -> Label {
    if is_command_tool(tool_name) {
        let (cmd, _) = command_arg(args);
        return classify_command(&cmd);
    }
    label_for_hints(read_only_hint, destructive_hint)
}

/// DestructiveHint wins over ReadOnlyHint; neither yields Unknown.
pub fn label_for_hints(read_only_hint: bool, destructive_hint: bool) -> Label {
    if destructive_hint {
        Label {
            blast_radius: "high".into(),
            ..Label::new(Class::Destructive, Origin::Annotation)
        }
    } else if read_only_hint {
        Label {
            blast_radius: "safe".into(),
            ..Label::new(Class::Safe, Origin::Annotation)
        }
    } else {
        Label::new(Class::Unknown, Origin::Annotation)
    }
}

/// The shell command with the handlers' precedence: a non-blank `cmd`
/// wins, else the `command` alias. Returns `(command, present)`.
pub fn command_arg(input: &Map<String, Value>) -> (String, bool) {
    let cmd = input.get("cmd").and_then(Value::as_str);
    if let Some(c) = cmd {
        if !c.trim().is_empty() {
            return (c.to_string(), true);
        }
    }
    if let Some(v) = input.get("command").and_then(Value::as_str) {
        return (v.to_string(), true);
    }
    match cmd {
        Some(c) => (c.to_string(), true),
        None => (String::new(), false),
    }
}

#[cfg(test)]
mod tests;
