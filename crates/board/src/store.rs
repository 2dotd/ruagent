//! Port of `pkg/board/store.go`: the JSON card store under the data dir.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};

use crate::model::{Card, CardStatus};
use crate::paths::{contract_home, expand_home};
use crate::BoardError;

/// Persists the board's cards as a JSON file under the data directory. All
/// methods are safe for concurrent use and return copies, so callers and
/// background watchers can never alias the same [`Card`].
///
/// The mutex guards `cards` and is held for the whole of every operation,
/// including the file save — like the Go original — so a reader can never
/// observe a half-updated board.
pub struct Store {
    mu: Mutex<Vec<Card>>,
    path: PathBuf,
}

/// Returns the file the board persists its cards to.
pub fn state_path() -> PathBuf {
    ruagent_support::paths::get_data_dir()
        .join("board")
        .join("cards.json")
}

/// Loads the card store from path, starting empty when the file does not
/// exist yet.
pub fn open_store(path: impl AsRef<Path>) -> Result<Arc<Store>> {
    let path = path.as_ref();
    let mut cards: Vec<Card> = Vec::new();

    match std::fs::read(path) {
        Ok(data) => {
            // Drop null entries (hand-edited or corrupted file) rather than
            // fail; they carry no data worth preserving.
            let mut loaded: Vec<Option<Card>> = serde_json::from_slice(&data)
                .with_context(|| format!("parse board state {}", path.display()))?;
            loaded.retain(|c| c.is_some());
            cards = loaded.into_iter().flatten().collect();
            for c in &mut cards {
                c.repo_path = expand_home(&c.repo_path);
                c.worktree = expand_home(&c.worktree);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(anyhow!(e)).with_context(|| "read board state".to_string());
        }
    }
    Ok(Arc::new(Store {
        mu: Mutex::new(cards),
        path: path.to_path_buf(),
    }))
}

/// Persists the cards. Callers must hold the store mutex. Paths under the
/// current home are written ~-contracted so the state file stays valid
/// across environments whose home differs (host vs. docker sandbox).
fn save(cards: &[Card], path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_dir_private(dir, 0o750)?;
    }
    let contracted: Vec<Card> = cards
        .iter()
        .map(|c| {
            let mut clone = c.clone();
            clone.repo_path = contract_home(&clone.repo_path);
            clone.worktree = contract_home(&clone.worktree);
            clone
        })
        .collect();
    let data = serde_json::to_string_pretty(&contracted).context("marshal board state")?;
    ruagent_support::atomicfile::write(path, data.as_bytes(), 0o644)
        .with_context(|| format!("write board state {}", path.display()))?;
    Ok(())
}

impl Store {
    /// Returns all cards in board order.
    pub fn list_cards(&self) -> Vec<Card> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Returns the card with the given id.
    pub fn get_card(&self, id: &str) -> Result<Card> {
        let cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        match cards.iter().position(|c| c.id == id) {
            None => Err(anyhow!(BoardError::CardNotFound(id.to_string()))),
            Some(i) => Ok(cards[i].clone()),
        }
    }

    /// Appends a card to the board.
    pub fn insert_card(&self, card: &Card) -> Result<()> {
        let mut cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        cards.push(card.clone());
        save(&cards, &self.path)
    }

    /// Rewrites the project name on every card that references `old_name`,
    /// so a project rename keeps its cards attached. Saves only when a card
    /// actually changed.
    pub fn rename_project(&self, old_name: &str, new_name: &str) -> Result<()> {
        let mut cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        for c in cards.iter_mut() {
            if c.project == old_name {
                c.project = new_name.to_string();
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        save(&cards, &self.path)
    }

    /// Persists only the status field of a card, so background watchers
    /// holding a stale snapshot of the card cannot revert concurrent edits.
    /// Returns whether the status actually changed.
    pub fn update_card_status(&self, id: &str, status: CardStatus) -> Result<bool> {
        self.update_field(id, |c| {
            if c.status == status {
                return false;
            }
            c.status = status;
            true
        })
    }

    /// Persists only the title field of a card. Same rationale as
    /// [`Store::update_card_status`]. Returns whether the title actually
    /// changed.
    pub fn update_card_title(&self, id: &str, title: &str) -> Result<bool> {
        self.update_field(id, |c| {
            if c.title == title {
                return false;
            }
            c.title = title.to_string();
            true
        })
    }

    fn update_field(&self, id: &str, update: impl FnOnce(&mut Card) -> bool) -> Result<bool> {
        let mut cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        match cards.iter().position(|c| c.id == id) {
            None => Err(anyhow!(BoardError::CardNotFound(id.to_string()))),
            Some(i) => {
                if !update(&mut cards[i]) {
                    return Ok(false);
                }
                save(&cards, &self.path)?;
                Ok(true)
            }
        }
    }

    /// Removes a card. Deleting a missing card is a no-op.
    pub fn delete_card(&self, id: &str) -> Result<()> {
        let mut cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        match cards.iter().position(|c| c.id == id) {
            None => Ok(()),
            Some(i) => {
                cards.remove(i);
                save(&cards, &self.path)
            }
        }
    }

    /// Atomically moves a card to the given column and re-inserts it at the
    /// end of the board order. The card is re-read under the lock so the
    /// move preserves the current status; when `require_idle` is set, a card
    /// whose watcher concurrently flipped it to busy is rejected with
    /// [`BoardError::CardBusy`]. The updated card is returned.
    pub fn move_card(&self, id: &str, column: &str, require_idle: bool) -> Result<Card> {
        let mut cards = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let i = match cards.iter().position(|c| c.id == id) {
            None => return Err(anyhow!(BoardError::CardNotFound(id.to_string()))),
            Some(i) => i,
        };
        if require_idle && cards[i].status.busy() {
            return Err(anyhow!(BoardError::CardBusy));
        }
        let mut card = cards.remove(i);
        card.column = column.to_string();
        cards.push(card.clone());
        save(&cards, &self.path)?;
        Ok(card)
    }
}

/// `os.MkdirAll` with an explicit mode (Go passes 0o750).
fn create_dir_private(dir: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(dir)
            .with_context(|| format!("create {}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::lock;

    fn test_store(dir: &Path) -> Arc<Store> {
        open_store(dir.join("cards.json")).unwrap()
    }

    fn card(id: &str, column: &str, status: CardStatus) -> Card {
        Card {
            id: id.into(),
            title: "Task".into(),
            column: column.into(),
            status,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn store_round_trip() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        let s = open_store(&path).unwrap();

        let card = Card {
            id: "c1".into(),
            title: "Task".into(),
            column: "dev".into(),
            status: CardStatus::starting(),
            ..Default::default()
        };
        s.insert_card(&card).unwrap();

        // Reopen from disk.
        let s2 = open_store(&path).unwrap();
        let got = s2.get_card("c1").unwrap();
        assert_eq!(got, card);
    }

    #[tokio::test]
    async fn store_returns_copies() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let s = test_store(dir.path());
        s.insert_card(&card("c1", "dev", CardStatus::default()))
            .unwrap();

        let mut got = s.get_card("c1").unwrap();
        got.title = "mutated".into();

        let fresh = s.get_card("c1").unwrap();
        assert_eq!(fresh.title, "Task");
    }

    #[tokio::test]
    async fn store_update_fields() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let s = test_store(dir.path());
        s.insert_card(&card("c1", "dev", CardStatus::starting()))
            .unwrap();

        let changed = s.update_card_status("c1", CardStatus::running()).unwrap();
        assert!(changed);

        // No-op update reports unchanged.
        let changed = s.update_card_status("c1", CardStatus::running()).unwrap();
        assert!(!changed);

        let changed = s.update_card_title("c1", "Renamed").unwrap();
        assert!(changed);

        let got = s.get_card("c1").unwrap();
        assert_eq!(got.status, CardStatus::running());
        assert_eq!(got.title, "Renamed");

        let err = s
            .update_card_status("missing", CardStatus::running())
            .unwrap_err();
        assert!(err.is::<BoardError>(), "{err:#}");
    }

    #[tokio::test]
    async fn store_move_card() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let s = test_store(dir.path());
        s.insert_card(&card("c1", "dev", CardStatus::waiting()))
            .unwrap();
        s.insert_card(&card("c2", "dev", CardStatus::running()))
            .unwrap();

        // Moving re-inserts the card at the end of the board order.
        let moved = s.move_card("c1", "review", true).unwrap();
        assert_eq!(moved.column, "review");
        assert_eq!(moved.status, CardStatus::waiting());

        let cards = s.list_cards();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].id, "c2");
        assert_eq!(cards[1].id, "c1");

        // A busy card cannot move forward.
        let err = s.move_card("c2", "review", true).unwrap_err();
        assert!(err.is::<BoardError>(), "{err:#}");

        // But it can move backward (require_idle false).
        let moved = s.move_card("c2", "done", false).unwrap();
        assert_eq!(moved.column, "done");
    }

    #[tokio::test]
    async fn store_delete_card() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let s = test_store(dir.path());
        s.insert_card(&card("c1", "dev", CardStatus::default()))
            .unwrap();

        s.delete_card("c1").unwrap();
        let err = s.get_card("c1").unwrap_err();
        assert!(err.is::<BoardError>(), "{err:#}");

        // Deleting a missing card is a no-op.
        s.delete_card("c1").unwrap();
    }

    // Proves a hand-edited or corrupted state file containing null entries
    // loads instead of panicking.
    #[tokio::test]
    async fn open_store_skips_null_cards() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        std::fs::write(&path, r#"[null, {"id": "c1", "column": "dev"}]"#).unwrap();

        let s = open_store(&path).unwrap();
        let cards = s.list_cards();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, "c1");
    }

    // Proves card paths under home are persisted ~-contracted (so shared
    // state files work across environments with different home directories)
    // and expanded again on load.
    #[tokio::test]
    async fn store_portable_paths() {
        let _g = lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        let s = open_store(&path).unwrap();

        let home = ruagent_support::paths::get_home_dir();
        let card = Card {
            id: "c1".into(),
            column: "dev".into(),
            repo_path: home.join("src").join("repo").to_string_lossy().into_owned(),
            worktree: home
                .join(".cagent")
                .join("worktrees")
                .join("board-abc")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        };
        s.insert_card(&card).unwrap();

        let data = std::fs::read_to_string(&path).unwrap();
        assert!(data.contains(r#""~/src/repo""#), "{data}");
        assert!(data.contains(r#""~/.cagent/worktrees/board-abc""#), "{data}");

        let s2 = open_store(&path).unwrap();
        let got = s2.get_card("c1").unwrap();
        assert_eq!(got.repo_path, card.repo_path);
        assert_eq!(got.worktree, card.worktree);
    }
}
