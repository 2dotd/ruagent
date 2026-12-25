//! Test helpers: serialise tests that touch the process-global
//! `support::paths` overrides and point them at temp dirs.

use std::path::Path;

use tokio::sync::{Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::const_new(());

pub async fn lock_paths() -> MutexGuard<'static, ()> {
    LOCK.lock().await
}

/// Points the cache dir at a fresh temp dir until dropped.
pub struct CacheDirGuard(tempfile::TempDir);

impl CacheDirGuard {
    pub fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        ruagent_support::paths::set_cache_dir(d.path());
        Self(d)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for CacheDirGuard {
    fn drop(&mut self) {
        ruagent_support::paths::set_cache_dir("");
    }
}

/// Points the config dir at a fresh temp dir until dropped.
pub struct ConfigDirGuard(tempfile::TempDir);

impl ConfigDirGuard {
    pub fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        ruagent_support::paths::set_config_dir(d.path());
        Self(d)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for ConfigDirGuard {
    fn drop(&mut self) {
        ruagent_support::paths::set_config_dir("");
    }
}

/// Creates a symlink; `false` when the platform refuses (Windows without
/// developer mode), so the caller can skip like Go's `t.Skip`.
pub fn try_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
        true
    }
    #[cfg(windows)]
    {
        let abs = if target.is_absolute() {
            target.to_path_buf()
        } else {
            link.parent().unwrap().join(target)
        };
        let r = if abs.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        };
        r.is_ok()
    }
}

/// Test alias lookup: reads `aliases.<name>.path` from
/// `<config dir>/config.yaml` on every call, like `userconfig.Load`.
pub struct YamlAliases;

impl crate::source::AliasLookup for YamlAliases {
    fn alias_path(&self, name: &str) -> Result<Option<String>, String> {
        let p = ruagent_support::paths::get_config_dir().join("config.yaml");
        let data = match std::fs::read(&p) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let v: serde_yaml::Value = serde_yaml::from_slice(&data).map_err(|e| e.to_string())?;
        Ok(v.get("aliases")
            .and_then(|a| a.get(name))
            .and_then(|a| a.get("path"))
            .and_then(|p| p.as_str())
            .map(str::to_string))
    }
}
