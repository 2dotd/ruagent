//! Port of `pkg/modelsdev/embedded`: the build-time models.dev catalogue
//! snapshot, the last-resort fallback when neither the in-memory catalogue,
//! the on-disk cache nor a live fetch is available. Refreshed by
//! [`super::internal::gen`].

use std::sync::OnceLock;

use chrono::{DateTime, Utc};

use super::types::{Database, Provider};

/// Go `snapshotJSON` (`//go:embed snapshot.json`).
const SNAPSHOT_JSON: &str = include_str!("embedded/snapshot.json");
/// Go `snapshotDateRaw` (`//go:embed snapshot_date.txt`).
const SNAPSHOT_DATE_RAW: &str = include_str!("embedded/snapshot_date.txt");

/// Go `embeddedSnapshot`: parsed once. A malformed snapshot yields an empty
/// database (logged) instead of a panic, so a bad embed degrades to
/// "provider not found".
fn embedded_snapshot() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| parse_snapshot(SNAPSHOT_JSON))
}

fn parse_snapshot(json: &str) -> Database {
    match serde_json::from_str::<std::collections::BTreeMap<String, Provider>>(json) {
        Ok(providers) => Database { providers },
        Err(e) => {
            tracing::warn!(error = %e, "embedded models.dev snapshot is malformed; context-window limits will be wrong");
            Database::default()
        }
    }
}

/// Go `Snapshot`: the catalogue committed at
/// `crates/platform/src/modelsdev/embedded/snapshot.json`. Never touches the
/// network or the cache, so hermetic tests validate against exactly what is
/// checked in. A shared, read-only process-wide singleton.
pub fn snapshot() -> &'static Database {
    embedded_snapshot()
}

/// Go `SnapshotDate`: when the snapshot was generated; `None` (Go's zero
/// time) when the recorded date does not parse.
pub fn snapshot_date() -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(SNAPSHOT_DATE_RAW.trim())
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
#[path = "embedded/tests.rs"]
mod tests;
