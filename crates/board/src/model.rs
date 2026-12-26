//! Port of `pkg/board/model.go`: columns, cards, statuses and the id/path
//! helpers derived from them.

use std::path::PathBuf;

use rand::RngCore;
use ruagent_platform::userconfig::BoardColumn;
use serde::{Deserialize, Serialize};

use crate::tmux::socket_dir;

/// One kanban column with the prompt sent to a card's agent when the card
/// moves forward into it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Column {
    pub id: String,
    pub name: String,
    pub emoji: String,
    pub prompt: String,
}

/// The pipeline used when the user config defines none. Cloned per call:
/// the caller may edit the pipeline in place.
pub fn default_columns() -> Vec<Column> {
    vec![
        Column {
            id: "dev".into(),
            name: "Dev".into(),
            emoji: "🔨".into(),
            prompt: String::new(),
        },
        Column {
            id: "review".into(),
            name: "Review".into(),
            emoji: "🔍".into(),
            prompt: "Review the local changes. Look for bugs, security issues, and code quality problems. Fix any issues you find.".into(),
        },
        Column {
            id: "push".into(),
            name: "Push".into(),
            emoji: "🚀".into(),
            prompt: "Start by committing any remaining uncommitted files. Then rebase on top of the upstream default branch and fix any test failures and linter issues. Finally, squash all commits on this branch into a single commit with a clear and concise commit message. Push the branch to your fork (or the appropriate remote). Then use gh to open a pull request.".into(),
        },
        Column {
            id: "done".into(),
            name: "Done".into(),
            emoji: "✅".into(),
            ..Default::default()
        },
    ]
}

/// Maps user-configured columns to board columns, falling back to
/// [`default_columns`] when none are configured. The config file is
/// hand-editable, so entries are normalized instead of trusted: a missing id
/// is derived from the name (hashed when the name slugs to nothing, e.g.
/// non-ASCII, so the id stays stable across restarts), an id-less and
/// nameless entry is dropped, and a duplicate id is dropped (card moves
/// address columns by id, so duplicates would be ambiguous).
pub fn columns_from_config(cols: &[BoardColumn]) -> Vec<Column> {
    let mut out: Vec<Column> = Vec::with_capacity(cols.len());
    let mut seen = std::collections::HashSet::with_capacity(cols.len());
    for c in cols {
        let mut id = c.id.trim().to_string();
        let mut name = collapse_space(&c.name);
        if id.is_empty() {
            id = column_id(&name);
        }
        if id.is_empty() && !name.is_empty() {
            id = fallback_column_id(&name);
        }
        if id.is_empty() || seen.contains(&id) {
            continue;
        }
        seen.insert(id.clone());
        if name.is_empty() {
            name = id.clone();
        }
        out.push(Column {
            id,
            name,
            emoji: collapse_space(&c.emoji),
            prompt: c.prompt.clone(),
        });
    }
    if out.is_empty() {
        return default_columns();
    }
    out
}

/// Derives a column id from its display name: lowercased, with runs of
/// separators collapsed to a dash and anything else non-alphanumeric
/// dropped. Names that slug to nothing (e.g. emoji-only) yield `""`.
pub(crate) fn column_id(name: &str) -> String {
    let mut b = String::new();
    for r in name.trim().to_lowercase().chars() {
        match r {
            'a'..='z' | '0'..='9' => b.push(r),
            ' ' | '-' | '_' if !b.is_empty() && !b.ends_with('-') => b.push('-'),
            _ => {}
        }
    }
    // TrimSuffix(b, "-")
    if b.ends_with('-') {
        b.pop();
    }
    b
}

/// Returns a stable id for a name [`column_id`] slugs to nothing (e.g.
/// non-ASCII or emoji-only): an FNV-1a hash of the name, so the id stays
/// the same across restarts and cards stay attached to their column.
pub(crate) fn fallback_column_id(name: &str) -> String {
    let mut h: u32 = 2166136261; // FNV-32a offset basis
    for byte in name.as_bytes() {
        h ^= *byte as u32;
        h = h.wrapping_mul(16777619); // FNV-32a prime
    }
    format!("col-{h:08x}")
}

/// Trims a string and collapses inner whitespace (including newlines) to
/// single spaces. Column names and emoji are rendered on single-line
/// headers whose mouse hitboxes are computed arithmetically, so an embedded
/// newline from a hand-edited config would break the layout.
pub(crate) fn collapse_space(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Tracks what a card's agent is doing. A string newtype (Go
/// `type CardStatus string`) so hand-edited state files keep arbitrary
/// values and the zero value is the empty status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CardStatus(String);

impl CardStatus {
    /// Go `StatusStarting`: the tmux session is created and the agent
    /// process is booting; it has not created the card's worktree yet.
    pub fn starting() -> Self {
        Self("starting".into())
    }
    /// Go `StatusLoading`: the worktree exists, so the agent is loading its
    /// configuration, models, and tools.
    pub fn loading() -> Self {
        Self("loading".into())
    }
    /// Go `StatusAttaching`: the control-plane socket is bound; the board
    /// is waiting for the agent to answer its first snapshot.
    pub fn attaching() -> Self {
        Self("attaching".into())
    }
    /// Go `StatusRunning`.
    pub fn running() -> Self {
        Self("running".into())
    }
    /// Go `StatusWaiting`.
    pub fn waiting() -> Self {
        Self("waiting".into())
    }
    /// Go `StatusPaused`: marks a card whose turn is blocked on /pause. It
    /// lasts until the runtime emits events again (resume) or the turn ends.
    pub fn paused() -> Self {
        Self("paused".into())
    }
    /// Go `StatusError`: marks a card whose last turn failed. It is sticky:
    /// the watcher keeps it until the next turn starts.
    pub fn error() -> Self {
        Self("error".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reports whether the card is in a startup phase: its agent was
    /// launched but its control plane has not answered yet.
    pub fn starting_up(&self) -> bool {
        *self == Self::starting() || *self == Self::loading() || *self == Self::attaching()
    }

    /// Reports whether the card's agent cannot accept a prompt right now:
    /// it is either still starting or in the middle of a turn.
    pub fn busy(&self) -> bool {
        self.starting_up() || *self == Self::running()
    }
}

/// One task on the board.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub column: String,
    pub status: CardStatus,
    pub project: String,
    pub agent: String,
    #[serde(rename = "repoPath")]
    pub repo_path: String,
    pub branch: String,
    pub worktree: String,
    pub session: String,
    /// The docker-agent conversation ID the card owns. It is passed to
    /// `docker agent run --session` on every launch, so a session recreated
    /// after the agent (or tmux) dies resumes the same conversation instead
    /// of starting over.
    #[serde(rename = "agentSession")]
    pub agent_session: String,
}

/// 8 random bytes, hex-encoded (Go `newID`, crypto/rand).
pub(crate) fn new_id() -> String {
    let mut b = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Returns a unique worktree name for a card. docker-agent derives the
/// worktree directory (`<data>/worktrees/<name>`) and branch
/// (`worktree-<name>`) from it, so the name must be a single path segment.
pub(crate) fn new_worktree_name() -> String {
    format!("board-{}", new_id())
}

/// Returns a unique tmux session name for a card.
pub(crate) fn new_session_name() -> String {
    let id = new_id();
    format!("board-{}", &id[..8])
}

/// Returns the unix socket a card's agent control plane listens on. It is
/// derived from the (unique) docker-agent session id, so it is stable
/// across board restarts and needs no extra storage. The socket lives in
/// the board's per-user socket dir (see [`socket_dir`]) — not under the
/// data dir, whose bind mount into a docker sandbox cannot host unix
/// sockets: the agent would die at startup failing to bind --listen. Kept
/// short to stay under the ~104-byte unix sun_path limit.
pub(crate) fn socket_path(agent_session: &str) -> PathBuf {
    let dir = socket_dir().unwrap_or_else(|_| std::env::temp_dir());
    dir.join(format!("{agent_session}.sock"))
}

/// Returns the directory docker-agent creates for a worktree of the given
/// name, mirroring its --worktree convention so the board can locate the
/// worktree for diffs and cleanup.
pub(crate) fn worktree_dir(name: &str) -> PathBuf {
    ruagent_support::paths::get_data_dir()
        .join("worktrees")
        .join(name)
}

/// Returns the branch docker-agent checks out for a worktree of the given
/// name.
pub(crate) fn worktree_branch(name: &str) -> String {
    format!("worktree-{name}")
}

/// The short temporary title shown until the agent emits its
/// session_title event. It is the prompt's first line, trimmed and cut to
/// a few words so a long prompt never becomes an unwieldy card title.
pub(crate) fn placeholder_title(prompt: &str) -> String {
    let mut title = prompt;
    if let Some(i) = title.find('\n') {
        title = &title[..i];
    }
    let title = title.trim();

    const MAX_LEN: usize = 40;
    let runes: Vec<char> = title.chars().collect();
    if runes.len() <= MAX_LEN {
        return title.to_string();
    }

    let mut cut: String = runes[..MAX_LEN].iter().collect();
    // Prefer a word boundary so the title does not end mid-word.
    if let Some(i) = cut.rfind(' ') {
        if i > 0 {
            cut.truncate(i);
        }
    }
    format!("{}…", cut.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::lock;

    // The data dir (~/.cagent) may be bind-mounted into a docker sandbox,
    // where unix sockets cannot be bound: an agent whose --listen socket
    // lived there would die at startup. Control-plane sockets must live in
    // the board's local, per-user socket dir instead.
    #[tokio::test]
    async fn socket_path_outside_data_dir() {
        let _g = lock().await;
        let sock = socket_path("abc123");
        let data = ruagent_support::paths::get_data_dir();
        assert!(!sock.starts_with(data.as_os_str()));

        let dir = socket_dir().unwrap();
        assert_eq!(sock, dir.join("abc123.sock"));
    }

    #[test]
    fn placeholder_title_cases() {
        assert_eq!(placeholder_title("Fix the bug"), "Fix the bug");
        assert_eq!(placeholder_title("First line\nsecond line"), "First line");
        assert_eq!(placeholder_title("  Trimmed  "), "Trimmed");

        let long = placeholder_title(&"word ".repeat(20));
        assert!(long.chars().count() <= 41);
        assert!(long.ends_with('…'));

        // A long word without boundaries is cut mid-word.
        assert!(placeholder_title(&"a".repeat(50)).ends_with('…'));
    }

    #[test]
    fn columns_from_config_normalization() {
        assert_eq!(columns_from_config(&[]), default_columns());

        let cols = columns_from_config(&[BoardColumn {
            id: "todo".into(),
            name: "Todo".into(),
            emoji: "📝".into(),
            prompt: "do it".into(),
        }]);
        assert_eq!(
            cols,
            vec![Column {
                id: "todo".into(),
                name: "Todo".into(),
                emoji: "📝".into(),
                prompt: "do it".into(),
            }]
        );

        // Hand-edited configs are normalized: a missing id is derived from
        // the name, duplicate ids and unusable entries are dropped, a
        // missing name falls back to the id, and whitespace (including
        // newlines, which would break the single-line headers) collapses to
        // single spaces.
        let cols = columns_from_config(&[
            BoardColumn {
                name: "In\nReview".into(),
                emoji: " 🔍 ".into(),
                ..Default::default()
            },
            BoardColumn {
                id: "in-review".into(),
                name: "Dup".into(),
                ..Default::default()
            },
            BoardColumn {
                emoji: "🚧".into(),
                ..Default::default()
            },
            BoardColumn {
                id: " done ".into(),
                ..Default::default()
            },
        ]);
        assert_eq!(
            cols,
            vec![
                Column {
                    id: "in-review".into(),
                    name: "In Review".into(),
                    emoji: "🔍".into(),
                    ..Default::default()
                },
                Column {
                    id: "done".into(),
                    name: "done".into(),
                    ..Default::default()
                },
            ]
        );

        // A name that slugs to nothing (non-ASCII) still gets an id, hashed
        // from the name so cards stay attached across restarts.
        let hashed = columns_from_config(&[BoardColumn {
            name: "レビュー".into(),
            ..Default::default()
        }]);
        assert_eq!(hashed.len(), 1);
        assert!(!hashed[0].id.is_empty());
        assert_eq!(hashed[0].name, "レビュー");
        assert_eq!(
            hashed,
            columns_from_config(&[BoardColumn {
                name: "レビュー".into(),
                ..Default::default()
            }])
        );

        // An entirely unusable config falls back to the defaults.
        assert_eq!(
            columns_from_config(&[BoardColumn {
                emoji: "🚧".into(),
                ..Default::default()
            }]),
            default_columns()
        );
    }

    #[test]
    fn column_id_cases() {
        assert_eq!(column_id("  QA   Check "), "qa-check");
        assert_eq!(column_id("Fix_2"), "fix-2");
        assert_eq!(column_id("🚧"), "");
        assert_eq!(column_id("  "), "");
    }

    #[test]
    fn card_status_busy_flags() {
        assert!(CardStatus::starting().busy());
        assert!(CardStatus::loading().busy());
        assert!(CardStatus::attaching().busy());
        assert!(CardStatus::running().busy());
        assert!(!CardStatus::waiting().busy());
        assert!(!CardStatus::paused().busy());
        assert!(!CardStatus::error().busy());
    }

    #[test]
    fn card_status_starting_up_flags() {
        assert!(CardStatus::starting().starting_up());
        assert!(CardStatus::loading().starting_up());
        assert!(CardStatus::attaching().starting_up());
        assert!(!CardStatus::running().starting_up());
        assert!(!CardStatus::waiting().starting_up());
        assert!(!CardStatus::paused().starting_up());
        assert!(!CardStatus::error().starting_up());
    }

    #[test]
    fn new_worktree_name_unique() {
        let name = new_worktree_name();
        assert!(name.starts_with("board-"));
        assert!(!name.contains('/'));
        assert_ne!(name, new_worktree_name());
    }

    #[test]
    fn card_json_round_trip() {
        // Field names must match the Go json tags exactly.
        let card = Card {
            id: "c1".into(),
            title: "Task".into(),
            column: "dev".into(),
            status: CardStatus::starting(),
            repo_path: "/repo".into(),
            agent_session: "s1".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&card).unwrap();
        assert!(json.contains(r#""repoPath":"/repo""#), "{json}");
        assert!(json.contains(r#""agentSession":"s1""#), "{json}");
        let back: Card = serde_json::from_str(&json).unwrap();
        assert_eq!(back, card);

        // Hand-edited files may omit fields; the zero value is "".
        let partial: Card = serde_json::from_str(r#"{"id":"c1","column":"dev"}"#).unwrap();
        assert_eq!(partial.id, "c1");
        assert_eq!(partial.status, CardStatus::default());
    }
}
