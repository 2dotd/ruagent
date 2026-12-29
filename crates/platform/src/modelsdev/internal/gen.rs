//! Port of `pkg/modelsdev/internal/gen` (Go `package main`): refreshes the
//! models.dev snapshot embedded by [`crate::modelsdev::embedded`].
//!
//! Fetches the catalogue, re-marshals it through the trimmed
//! [`Provider`] type (dropping fields docker-agent never reads) and writes
//! `snapshot.json` plus `snapshot_date.txt`. Best-effort: when models.dev is
//! unreachable the existing snapshot is kept so offline builds still work.
//! Run with `cargo run -p ruagent-platform --bin modelsdev-gen` (Go:
//! `go generate ./pkg/modelsdev/...`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::modelsdev::types::Provider;

/// Go `modelsdev.ModelsDevAPIURL` (store.go, not ported yet).
const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
/// The snapshot directory relative to the workspace root (Go
/// `pkg/modelsdev/embedded`).
const EMBEDDED_DIR: &str = "crates/platform/src/modelsdev/embedded";

/// Go `main`: never fails the build because models.dev is down.
pub async fn main() {
    if let Err(e) = run().await {
        eprintln!("warning: keeping existing models.dev snapshot: {e}");
    }
}

async fn run() -> Result<(), String> {
    let wd = std::env::current_dir().map_err(|e| e.to_string())?;
    let out_dir = snapshot_dir(&wd)?;

    let providers = tokio::time::timeout(Duration::from_secs(60), fetch())
        .await
        .map_err(|_| "context deadline exceeded".to_string())??;
    if providers.is_empty() {
        return Err("models.dev returned an empty catalog".into());
    }

    // Compact JSON keeps the embedded blob, and the binary, small.
    let mut data = serde_json::to_vec(&providers).map_err(|e| format!("marshal snapshot: {e}"))?;
    data.push(b'\n');
    let snapshot_path = out_dir.join("snapshot.json");
    std::fs::write(&snapshot_path, data)
        .map_err(|e| format!("write {}: {e}", snapshot_path.display()))?;

    let date_path = out_dir.join("snapshot_date.txt");
    let date = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    std::fs::write(&date_path, format!("{date}\n"))
        .map_err(|e| format!("write {}: {e}", date_path.display()))?;

    println!(
        "Wrote {} providers to {} ({date})",
        providers.len(),
        snapshot_path.display()
    );
    Ok(())
}

async fn fetch() -> Result<BTreeMap<String, Provider>, String> {
    let resp = reqwest::get(MODELS_DEV_API_URL)
        .await
        .map_err(|e| format!("fetch {MODELS_DEV_API_URL}: {e}"))?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "models.dev returned status {}",
            resp.status().as_u16()
        ));
    }
    let body = resp.bytes().await.map_err(|e| format!("read body: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("decode catalog: {e}"))
}

/// Go `snapshotDir`: the embedded directory from the workspace root (`cargo
/// run`) or from inside it. Takes `wd` instead of reading the process cwd.
pub(crate) fn snapshot_dir(wd: &Path) -> Result<PathBuf, String> {
    let candidate = wd.join(EMBEDDED_DIR);
    if candidate.exists() {
        return Ok(candidate);
    }
    if wd.join("snapshot.json").exists() {
        return Ok(wd.to_path_buf());
    }
    Err(format!(
        "could not locate {EMBEDDED_DIR} from {}",
        wd.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestSnapshotDir`. Adapted: `wd` is passed in instead of
    /// `t.Chdir`, so the test does not mutate the process cwd.
    #[test]
    fn snapshot_dir_cases() {
        let root = tempfile::tempdir().unwrap();
        let embedded = root.path().join(EMBEDDED_DIR);
        std::fs::create_dir_all(&embedded).unwrap();
        std::fs::write(embedded.join("snapshot.json"), "{}").unwrap();

        // "module root"
        assert_eq!(snapshot_dir(root.path()).unwrap(), embedded);
        // "go generate package"
        assert_eq!(snapshot_dir(&embedded).unwrap(), embedded);
        // "unrelated directory"
        let other = tempfile::tempdir().unwrap();
        let err = snapshot_dir(other.path()).unwrap_err();
        assert!(
            err.contains(&format!("could not locate {EMBEDDED_DIR}")),
            "{err}"
        );
    }
}
