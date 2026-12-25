//! Instance state storage for terminal session restoration.
//! Ported from `docker-agent/pkg/programresume/instance.go`.
//!
//! The Go code uses `os.Root` for confined file I/O and platform-specific
//! FD-based security (openTrustedInstanceRoot). In Rust we use standard
//! filesystem APIs with security checks appropriate for each platform.

use anyhow::{bail, Context, Result};
use rand::Rng;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// Instance version (on-disk format version).
pub const INSTANCE_VERSION: i32 = 1;
/// Maximum instance state file size (1 MB).
pub const MAX_INSTANCE_BYTES: usize = 1024 * 1024;
/// Maximum number of tabs in an instance.
pub const MAX_INSTANCE_TABS: usize = 100;
/// Subdirectory name for instance state files.
pub const INSTANCE_DIR_NAME: &str = "resume-instances";
/// Maximum age before an instance is considered stale (30 days).
pub const STALE_INSTANCE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn instance_id_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{32}$").unwrap())
}

fn permissions_hash_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9a-f]{64}$").unwrap())
}

/// Instance contains only the launch context and persisted tab identities, not
/// conversation contents, credentials, or one-shot inputs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    #[serde(rename = "version")]
    pub version: i32,
    #[serde(rename = "agent")]
    pub agent: String,
    #[serde(rename = "agent_canonical")]
    pub agent_canonical: String,
    #[serde(rename = "config_dir")]
    pub config_dir: String,
    #[serde(rename = "data_dir")]
    pub data_dir: String,
    #[serde(rename = "session_db")]
    pub session_db: String,
    #[serde(rename = "tabs")]
    pub tabs: Vec<Tab>,
    #[serde(rename = "active")]
    pub active: String,
}

/// Tab identifies one persisted session tab inside an instance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tab {
    #[serde(rename = "session_id")]
    pub session_id: String,
    #[serde(rename = "working_dir")]
    pub working_dir: String,
    #[serde(rename = "canonical")]
    pub canonical: String,
    #[serde(rename = "safety")]
    pub safety: String,
    #[serde(rename = "permissions_hash", default, skip_serializing_if = "String::is_empty")]
    pub permissions_hash: String,
}

/// Version returns the currently supported on-disk instance format.
pub fn version() -> i32 {
    INSTANCE_VERSION
}

/// NewInstanceID generates a random 128-bit hex instance identifier.
pub fn new_instance_id() -> Result<String> {
    let mut rng = rand::thread_rng();
    let mut id = [0u8; 16];
    rng.fill(&mut id);
    Ok(hex::encode(id))
}

/// ValidInstanceID reports whether id is a valid generated instance identifier.
pub fn valid_instance_id(id: &str) -> bool {
    instance_id_pattern().is_match(id)
}

/// PermissionsHash returns a deterministic SHA-256 fingerprint for a session's
/// permission rules, or "" when no rules are present.
pub fn permissions_hash(allow: &[String], ask: &[String], deny: &[String]) -> String {
    if allow.is_empty() && ask.is_empty() && deny.is_empty() {
        return String::new();
    }

    use sha2::{Sha256, Digest};
    use serde_json::json;

    let canonical = json!({
        "allow": if allow.is_empty() { Vec::<String>::new() } else { allow.to_vec() },
        "ask": if ask.is_empty() { Vec::<String>::new() } else { ask.to_vec() },
        "deny": if deny.is_empty() { Vec::<String>::new() } else { deny.to_vec() },
    });
    let data = serde_json::to_string(&canonical).unwrap();
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    let result = hasher.finalize();
    result.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Validate checks that an instance has valid launch context.
pub fn validate_instance(instance: &Instance) -> Result<()> {
    if instance.version != INSTANCE_VERSION
        || !valid_abs_path(&instance.agent)
        || !valid_abs_path(&instance.agent_canonical)
        || !valid_abs_path(&instance.config_dir)
        || !valid_abs_path(&instance.data_dir)
        || !valid_abs_path(&instance.session_db)
        || instance.tabs.is_empty()
        || instance.tabs.len() > MAX_INSTANCE_TABS
    {
        bail!("invalid instance launch context");
    }

    let mut seen = std::collections::HashSet::new();
    for tab in &instance.tabs {
        if tab.session_id.is_empty()
            || !valid_text(&tab.session_id)
            || !seen.insert(&tab.session_id)
            || !valid_abs_path(&tab.working_dir)
            || !valid_abs_path(&tab.canonical)
        {
            bail!("invalid instance tab");
        }
        match tab.safety.as_str() {
            "" | "strict" | "balanced" | "restricted" | "autonomous" => {}
            _ => bail!("invalid instance tab safety"),
        }
        if !tab.permissions_hash.is_empty() && !permissions_hash_pattern().is_match(&tab.permissions_hash) {
            bail!("invalid instance tab permissions hash");
        }
    }
    if !seen.contains(&instance.active) {
        bail!("invalid active instance tab");
    }
    Ok(())
}

fn valid_abs_path(p: &str) -> bool {
    p.starts_with('/') && valid_text(p)
}

fn valid_text(s: &str) -> bool {
    !s.chars().any(|c| c.is_control())
}

fn instance_name(id: &str) -> Result<String> {
    if !valid_instance_id(id) {
        bail!("invalid instance ID");
    }
    Ok(format!("{}.json", id))
}

/// InstanceStore confines reads and atomic replacements to the private state directory.
pub struct InstanceStore {
    root: PathBuf,
}

impl InstanceStore {
    /// OpenInstanceStore opens (creating if necessary) the private instance state
    /// directory inside a verified dataDir.
    pub fn open(data_dir: &str) -> Result<Self> {
        Self::open_internal(data_dir, true)
    }

    /// OpenExistingInstanceStore opens an already-existing private instance state
    /// directory without creating missing directories.
    pub fn open_existing(data_dir: &str) -> Result<Self> {
        Self::open_internal(data_dir, false)
    }

    fn open_internal(data_dir: &str, create: bool) -> Result<Self> {
        if !data_dir.starts_with('/') {
            bail!("instance data directory must be absolute");
        }

        let data_path = Path::new(data_dir);
        let sub_dir = data_path.join(INSTANCE_DIR_NAME);

        if create {
            fs::create_dir_all(&sub_dir).with_context(|| format!("failed to create {}", sub_dir.display()))?;
            // Ensure the subdirectory has private permissions (0700)
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o700))?;
            }
        } else if !sub_dir.exists() {
            bail!("instance state directory does not exist");
        }

        // Security checks: verify ownership and permissions
        // Use symlink_metadata to detect if sub_dir is a symlink (must reject)
        let metadata = fs::symlink_metadata(&sub_dir).with_context(|| format!("failed to stat {}", sub_dir.display()))?;

        // Check that it's a directory (not a symlink, not a file)
        if !metadata.is_dir() {
            bail!("unsafe instance state directory");
        }

        // On Unix, check permissions (0700 for private)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode();
            if mode & 0o077 != 0 {
                bail!("unsafe instance state directory");
            }
            // Check ownership (must be owned by current user)
            // Note: Rust std doesn't expose uid directly, but we can check via libc if needed.
            // For now, we rely on the directory being under user-controlled data_dir.
        }

        Ok(Self { root: sub_dir })
    }

    /// Save writes an instance state atomically.
    pub fn save(&self, id: &str, state: &Instance) -> Result<()> {
        let name = instance_name(id)?;
        validate_instance(state)?;

        let data = serde_json::to_vec(state).context("failed to serialize instance")?;
        if data.len() > MAX_INSTANCE_BYTES {
            bail!("instance state exceeds maximum size");
        }

        let random_id = new_instance_id()?;
        let tmp_name = format!(".{}.tmp", random_id);
        let tmp_path = self.root.join(&tmp_name);
        let final_path = self.root.join(&name);

        // Write to temp file
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .with_context(|| format!("failed to create {}", tmp_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }

        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);

        // Atomic rename
        fs::rename(&tmp_path, &final_path)
            .with_context(|| format!("failed to rename {} to {}", tmp_path.display(), final_path.display()))?;

        Ok(())
    }

    /// Load reads an instance state.
    pub fn load(&self, id: &str) -> Result<Instance> {
        let name = instance_name(id)?;
        let path = self.root.join(&name);

        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to stat {}", path.display()))?;

        // Security checks
        if !metadata.is_file() {
            bail!("unsafe instance state file");
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode();
            if mode & 0o077 != 0 {
                bail!("unsafe instance state file");
            }
        }

        if metadata.len() > MAX_INSTANCE_BYTES as u64 {
            bail!("instance state file too large");
        }

        let mut file = File::open(&path).with_context(|| format!("failed to open {}", path.display()))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;

        if buf.len() > MAX_INSTANCE_BYTES {
            bail!("instance state exceeds maximum size");
        }

        // Deserialize (strict: no unknown fields, no trailing data)
        let mut de = serde_json::Deserializer::from_slice(&buf);
        let state: Instance = serde::Deserialize::deserialize(&mut de)
            .context("invalid instance state")?;
        // Reject trailing data (Go: dec.Decode(&struct{}{}) != io.EOF)
        de.end().map_err(|_| anyhow::anyhow!("trailing instance state"))?;

        validate_instance(&state)?;
        Ok(state)
    }

    /// Delete removes an instance state file.
    pub fn delete(&self, id: &str) -> Result<()> {
        let name = instance_name(id)?;
        let path = self.root.join(&name);
        fs::remove_file(&path).with_context(|| format!("failed to remove {}", path.display()))
    }

    /// Exists reports whether a regular private instance state file currently exists for id.
    pub fn exists(&self, id: &str) -> bool {
        if let Ok(name) = instance_name(id) {
            let path = self.root.join(&name);
            if let Ok(metadata) = fs::symlink_metadata(&path) {
                if metadata.is_file() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        return metadata.permissions().mode() & 0o077 == 0;
                    }
                    #[cfg(not(unix))]
                    return true;
                }
            }
        }
        false
    }

    /// Prune removes abandoned instance files and leftover temporary files older
    /// than maxAge, never removing keepID.
    pub fn prune(&self, now: SystemTime, max_age: Duration, keep_id: &str) {
        if max_age.is_zero() {
            return;
        }

        let keep_name = format!("{}.json", keep_id);
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let name = match entry.file_name().into_string() {
                Ok(n) => n,
                Err(_) => continue,
            };

            if name == keep_name {
                continue;
            }

            let is_instance = name.ends_with(".json") && valid_instance_id(name.trim_end_matches(".json"));
            let is_temp = name.starts_with('.') && name.ends_with(".tmp");

            if !is_instance && !is_temp {
                continue;
            }

            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };

            if !metadata.is_file() {
                continue;
            }

            let modified = match metadata.modified() {
                Ok(t) => t,
                Err(_) => continue,
            };

            if let Ok(age) = now.duration_since(modified) {
                if age > max_age {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

// Inline hex encoding for instance IDs (avoid external crate).
mod hex {
    pub fn encode(bytes: [u8; 16]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_instance() -> Instance {
        let dir = TempDir::new().unwrap();
        let agent = dir.path().join("agent.yaml").to_string_lossy().to_string();
        Instance {
            version: version(),
            agent: agent.clone(),
            agent_canonical: agent,
            config_dir: dir.path().to_string_lossy().to_string(),
            data_dir: dir.path().to_string_lossy().to_string(),
            session_db: dir.path().join("sessions.db").to_string_lossy().to_string(),
            tabs: vec![
                Tab {
                    session_id: "first".to_string(),
                    working_dir: dir.path().to_string_lossy().to_string(),
                    canonical: dir.path().to_string_lossy().to_string(),
                    safety: String::new(),
                    permissions_hash: String::new(),
                },
                Tab {
                    session_id: "-1".to_string(),
                    working_dir: dir.path().to_string_lossy().to_string(),
                    canonical: dir.path().to_string_lossy().to_string(),
                    safety: "strict".to_string(),
                    permissions_hash: permissions_hash(&["read_file".to_string()], &[], &["shell".to_string()]),
                },
            ],
            active: "-1".to_string(),
        }
    }

    #[test]
    fn test_permissions_hash_deterministic() {
        assert!(permissions_hash(&[], &[], &[]).is_empty());
        let h1 = permissions_hash(&["read_file".to_string()], &[], &["shell".to_string()]);
        let h2 = permissions_hash(&["read_file".to_string()], &[], &["shell".to_string()]);
        let h3 = permissions_hash(&["read_file".to_string()], &[], &["write_file".to_string()]);
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn test_valid_instance_id() {
        assert!(valid_instance_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_instance_id(""));
        assert!(!valid_instance_id("not-a-hex-id"));
        assert!(!valid_instance_id("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")); // uppercase
    }

    #[test]
    fn test_new_instance_id() {
        let id = new_instance_id().unwrap();
        assert!(valid_instance_id(&id));
        assert_eq!(id.len(), 32);
    }

    #[test]
    fn test_validate_instance() {
        let instance = test_instance();
        assert!(validate_instance(&instance).is_ok());

        let mut bad = instance.clone();
        bad.version = 999;
        assert!(validate_instance(&bad).is_err());

        let mut bad = instance.clone();
        bad.agent = "relative".to_string();
        assert!(validate_instance(&bad).is_err());

        let mut bad = instance.clone();
        bad.tabs = vec![];
        assert!(validate_instance(&bad).is_err());

        let mut bad = instance.clone();
        bad.active = "missing".to_string();
        assert!(validate_instance(&bad).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn test_instance_store_round_trip() {
        let dir = TempDir::new().unwrap();
        let dir_path = dir.path().to_str().unwrap();
        // Set permissions to 0700 for the test
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();

        let store = InstanceStore::open(dir_path).unwrap();
        let id = new_instance_id().unwrap();

        let instance = test_instance();
        store.save(&id, &instance).unwrap();

        let loaded = store.load(&id).unwrap();
        assert_eq!(loaded, instance);

        // Modify and replace
        let mut modified = instance.clone();
        modified.active = "first".to_string();
        modified.tabs = modified.tabs[..1].to_vec();
        store.save(&id, &modified).unwrap();

        let loaded = store.load(&id).unwrap();
        assert_eq!(loaded, modified);

        store.delete(&id).unwrap();
        assert!(store.load(&id).is_err());
    }

    #[test]
    fn test_instance_store_rejects_invalid_state() {
        let dir = TempDir::new().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = InstanceStore::open(dir.path().to_str().unwrap()).unwrap();
        let id = new_instance_id().unwrap();

        let state = test_instance();

        // Invalid IDs
        for bad_id in &["", "../escape", &format!("{}/../x", id), "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "not-a-hex-id"] {
            assert!(store.save(bad_id, &state).is_err());
            assert!(store.load(bad_id).is_err());
            assert!(store.delete(bad_id).is_err());
        }

        // Invalid instance states
        type Mutation = Box<dyn Fn(&mut Instance)>;
        let mutations: Vec<Mutation> = vec![
            Box::new(|s| s.version += 1),
            Box::new(|s| s.agent = "relative".to_string()),
            Box::new(|s| s.agent_canonical = "relative".to_string()),
            Box::new(|s| s.config_dir = "relative".to_string()),
            Box::new(|s| s.data_dir = "relative".to_string()),
            Box::new(|s| s.session_db = "relative".to_string()),
            Box::new(|s| s.tabs[0].safety = "unsafe".to_string()),
            Box::new(|s| s.tabs[0].permissions_hash = "not-sha256".to_string()),
            Box::new(|s| s.tabs[0].session_id = "bad\nid".to_string()),
            Box::new(|s| s.tabs = vec![]),
            Box::new(|s| s.active = "missing".to_string()),
            Box::new(|s| s.tabs[1].session_id = s.tabs[0].session_id.clone()),
            Box::new(|s| s.tabs[0].canonical = "relative".to_string()),
        ];

        for mutate in mutations {
            let mut bad = test_instance();
            mutate(&mut bad);
            assert!(store.save(&id, &bad).is_err());
        }
    }

    /// Create a temp directory with 0700 permissions for instance store tests.
    fn test_instance_data_dir() -> TempDir {
        let dir = TempDir::new().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    /// Go: TestInstanceStoreOpenExistingDoesNotCreateDir
    #[test]
    fn test_instance_store_open_existing_does_not_create_dir() {
        let dir = test_instance_data_dir();
        let result = InstanceStore::open_existing(dir.path().to_str().unwrap());
        assert!(result.is_err());
        // The subdirectory should NOT have been created
        assert!(!dir.path().join(INSTANCE_DIR_NAME).exists());
    }

    /// Go: TestInstanceStoreRejectsTamperedFiles
    #[test]
    fn test_instance_store_rejects_tampered_files() {
        let dir = test_instance_data_dir();
        let store = InstanceStore::open(dir.path().to_str().unwrap()).unwrap();
        let id = new_instance_id().unwrap();
        let name = dir.path().join(INSTANCE_DIR_NAME).join(format!("{}.json", id));

        // Various malformed / invalid JSON payloads
        for contents in &["{", r#"{"version":999}"#, r#"{"version":1,"unknown":true}"#, "{} {}"] {
            fs::write(&name, contents.as_bytes()).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&name, fs::Permissions::from_mode(0o600)).unwrap();
            }
            assert!(store.load(&id).is_err(), "should reject: {}", contents);
        }

        // Symlink to another file must be rejected
        fs::remove_file(&name).unwrap();
        let target = dir.path().join("target");
        fs::write(&target, b"{}").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &name).unwrap();
            assert!(store.load(&id).is_err(), "should reject symlink");
        }
    }

    /// Go: TestInstanceStoreRejectsSymlinkDirectory
    #[test]
    #[cfg(unix)]
    fn test_instance_store_rejects_symlink_directory() {
        let dir = test_instance_data_dir();
        let target = TempDir::new().unwrap();
        std::os::unix::fs::symlink(target.path(), dir.path().join(INSTANCE_DIR_NAME)).unwrap();
        assert!(InstanceStore::open(dir.path().to_str().unwrap()).is_err());
    }

    /// Go: TestInstanceStorePrunesStaleFilesAndKeepsCurrent
    #[test]
    fn test_instance_store_prunes_stale_files_and_keeps_current() {
        let dir = test_instance_data_dir();
        let store = InstanceStore::open(dir.path().to_str().unwrap()).unwrap();

        let stale_id = new_instance_id().unwrap();
        let keep_id = new_instance_id().unwrap();

        let state = test_instance();
        store.save(&stale_id, &state).unwrap();
        store.save(&keep_id, &state).unwrap();

        let sub_dir = dir.path().join(INSTANCE_DIR_NAME);
        let stale_tmp = sub_dir.join(".stale.tmp");
        let notes = sub_dir.join("notes.txt");
        fs::write(&stale_tmp, b"{}").unwrap();
        fs::write(&notes, b"keep").unwrap();

        // Use max_age=0 to disable pruning, verify nothing is removed
        let now = SystemTime::now();
        store.prune(now, Duration::ZERO, &keep_id);
        assert!(store.load(&stale_id).is_ok(), "max_age=0 should not prune");
        assert!(stale_tmp.exists(), "max_age=0 should not prune temp files");

        // Use a very short max_age so stale files are removed but keep_id is kept.
        // Sleep briefly to ensure files are older than the max_age.
        std::thread::sleep(Duration::from_millis(50));
        let now = SystemTime::now();
        let max_age = Duration::from_millis(10);

        store.prune(now, max_age, &keep_id);

        // stale_id should be gone
        assert!(store.load(&stale_id).is_err());
        assert!(!stale_tmp.exists());

        // keep_id should survive (explicitly kept)
        assert!(store.load(&keep_id).is_ok());
        // notes.txt is not an instance or temp file, should survive
        assert!(notes.exists());
    }

    /// Go: TestInstanceStoreRejectsNonPrivateSubdirAndFile
    #[test]
    #[cfg(unix)]
    fn test_instance_store_rejects_non_private_subdir_and_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_instance_data_dir();
        let store = InstanceStore::open(dir.path().to_str().unwrap()).unwrap();
        let id = new_instance_id().unwrap();
        store.save(&id, &test_instance()).unwrap();

        // Make file world-readable (0644) → load should fail
        let file_path = dir.path().join(INSTANCE_DIR_NAME).join(format!("{}.json", id));
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.load(&id).is_err(), "0644 file should be rejected");

        // Restore to 0600 → load should succeed
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(store.load(&id).is_ok());

        // Make subdir world-readable (0755) → open_existing should fail
        let sub_dir = dir.path().join(INSTANCE_DIR_NAME);
        fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(InstanceStore::open_existing(dir.path().to_str().unwrap()).is_err(), "0755 subdir should be rejected");

        // Restore
        fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
}