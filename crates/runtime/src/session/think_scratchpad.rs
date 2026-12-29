//! Port of docker-agent `pkg/session/think_scratchpad.go`: conversation-scoped
//! think scratchpads, retained under (and deleted with) their root session.
//!
//! Deviations:
//! - Go callers type-assert `session.Store` to `ThinkScratchpadStore`; Rust
//!   exposes the same capability check as `Store::think_scratchpad_store`
//!   (default `None`), like the generated-media manifest.
//! - `ErrScratchpadOwner` is a message constant plus [`is_scratchpad_owner`],
//!   the crate's flattened-error pattern (cf. `store::is_not_found`).
//! - Go migration 031 creates `think_scratchpad`; the Rust schema creates it
//!   with `CREATE TABLE IF NOT EXISTS` on every open (see store.rs module
//!   docs), so an upgraded database gains the table on its next open.

use std::collections::HashMap;

use async_trait::async_trait;
use ruagent_core::{Context, Error as CoreError, Result};
use rusqlite::params;

use super::store::{err_empty_id, sql_err, InMemorySessionStore, SqliteSessionStore};

/// Go `ErrScratchpadOwner`.
pub const ERR_SCRATCHPAD_OWNER: &str = "think scratchpad root missing or ownership inconsistent";

/// Whether an error is Go's `ErrScratchpadOwner`.
pub fn is_scratchpad_owner(e: &CoreError) -> bool {
    e.to_string().contains(ERR_SCRATCHPAD_OWNER)
}

fn err_scratchpad_owner() -> CoreError {
    CoreError::Other(anyhow::anyhow!(ERR_SCRATCHPAD_OWNER))
}

/// Go `ScratchpadKey`: separates conversations, callers and configured
/// think instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ScratchpadKey {
    pub session_id: String,
    pub agent_name: String,
    pub toolset_key: String,
}

/// Go `ThinkScratchpadStore`: atomically appends a thought and returns an
/// independent ordered snapshot. `root_id` owns cleanup, not the
/// scratchpad's sharing identity.
#[async_trait]
pub trait ThinkScratchpadStore: Send + Sync {
    async fn append_thought(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &ScratchpadKey,
        thought: &str,
    ) -> Result<Vec<String>>;
}

/// Go `validateScratchpadKey`.
fn validate_scratchpad_key(root_id: &str, key: &ScratchpadKey) -> Result<()> {
    if root_id.is_empty() || key.session_id.is_empty() {
        return Err(err_empty_id());
    }
    if key.agent_name.is_empty() || key.toolset_key.is_empty() {
        return Err(err_scratchpad_owner());
    }
    Ok(())
}

/// Go `InMemorySessionStore.scratchpads` / `scratchpadOwners`, guarded by
/// one lock (Go `scratchpadMu`). Lock order: scratchpad, then sessions.
#[derive(Default)]
pub(super) struct ScratchpadState {
    pub(super) scratchpads: HashMap<String, HashMap<ScratchpadKey, Vec<String>>>,
    pub(super) owners: HashMap<String, String>,
}

impl ScratchpadState {
    /// The scratchpad tail of Go `InMemorySessionStore.DeleteSession`:
    /// drop every scratchpad rooted at, or keyed by, a deleted session.
    pub(super) fn prune(&mut self, deleted: &std::collections::HashSet<String>) {
        self.scratchpads.retain(|root_id, entries| {
            if deleted.contains(root_id) {
                return false;
            }
            entries.retain(|key, _| !deleted.contains(&key.session_id));
            true
        });
        self.owners.retain(|session_id, root_id| {
            !deleted.contains(session_id) && !deleted.contains(root_id)
        });
    }
}

#[async_trait]
impl ThinkScratchpadStore for InMemorySessionStore {
    async fn append_thought(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &ScratchpadKey,
        thought: &str,
    ) -> Result<Vec<String>> {
        validate_scratchpad_key(root_id, key)?;
        let mut pad = self.scratchpad.lock().unwrap();
        if ctx.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        if !self.is_root_session(root_id) {
            return Err(err_scratchpad_owner());
        }
        if pad
            .owners
            .get(&key.session_id)
            .is_some_and(|owner| owner != root_id)
        {
            return Err(err_scratchpad_owner());
        }
        let thoughts = pad
            .scratchpads
            .entry(root_id.to_string())
            .or_default()
            .entry(key.clone())
            .or_default();
        thoughts.push(thought.to_string());
        let snapshot = thoughts.clone();
        pad.owners
            .insert(key.session_id.clone(), root_id.to_string());
        Ok(snapshot)
    }
}

#[async_trait]
impl ThinkScratchpadStore for SqliteSessionStore {
    async fn append_thought(
        &self,
        ctx: &Context,
        root_id: &str,
        key: &ScratchpadKey,
        thought: &str,
    ) -> Result<Vec<String>> {
        validate_scratchpad_key(root_id, key)?;
        if ctx.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        self.run(|c| {
            let tx = c.transaction().map_err(|e| {
                CoreError::Other(anyhow::anyhow!("begin think append: {e}"))
            })?;
            // Acquire the write lock before reading: independently loaded
            // sessions must not upgrade stale read transactions or allocate
            // the same sequence.
            let n = tx
                .execute(
                    "INSERT INTO think_scratchpad (root_id, session_id, agent_name, toolset_key, seq, thought)
                     SELECT ?1, ?2, ?3, ?4, COALESCE((
                         SELECT MAX(seq) FROM think_scratchpad
                         WHERE session_id = ?2 AND agent_name = ?3 AND toolset_key = ?4
                     ), 0) + 1, ?5
                     WHERE EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND (parent_id IS NULL OR parent_id = ''))
                     AND NOT EXISTS (
                         SELECT 1 FROM think_scratchpad WHERE session_id = ?2 AND root_id != ?1
                     )",
                    params![root_id, key.session_id, key.agent_name, key.toolset_key, thought],
                )
                .map_err(|e| CoreError::Other(anyhow::anyhow!("append think thought: {e}")))?;
            if n != 1 {
                return Err(err_scratchpad_owner());
            }
            let thoughts = tx
                .prepare(
                    "SELECT thought FROM think_scratchpad
                     WHERE session_id = ?1 AND agent_name = ?2 AND toolset_key = ?3 ORDER BY seq",
                )
                .map_err(sql_err)?
                .query_map(
                    params![key.session_id, key.agent_name, key.toolset_key],
                    |r| r.get::<_, String>(0),
                )
                .map_err(sql_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sql_err)?;
            tx.commit()
                .map_err(|e| CoreError::Other(anyhow::anyhow!("commit think thought: {e}")))?;
            Ok(thoughts)
        })
    }
}

#[cfg(test)]
#[path = "think_scratchpad_test.rs"]
mod think_scratchpad_test;
