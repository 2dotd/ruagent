//! Shared helpers for tests touching process-global state (env vars, cwd,
//! `paths` overrides). Go marks such tests "not parallel"; here they take a
//! global lock instead.

/// Shared with the userconfig tests so the `paths` overrides never race.
/// The lock is the crate-wide tokio mutex in `crate::test_lock` (see lib.rs);
/// plain `#[test]`s use the blocking entry point via userconfig's shim.
pub fn lock() -> tokio::sync::MutexGuard<'static, ()> {
    crate::userconfig::test_lock::lock()
}

/// Sets (or unsets, with an empty value) an env var and restores it on drop.
pub struct EnvGuard {
    name: String,
    prev: Option<String>,
}

impl EnvGuard {
    pub fn set(name: &str, value: &str) -> Self {
        let prev = std::env::var(name).ok();
        if value.is_empty() {
            std::env::remove_var(name);
        } else {
            std::env::set_var(name, value);
        }
        Self {
            name: name.into(),
            prev,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(&self.name, v),
            None => std::env::remove_var(&self.name),
        }
    }
}

/// Points the config/data/cache dirs at a temp root for the guard's lifetime.
pub struct DirsGuard {
    pub root: tempfile::TempDir,
}

impl DirsGuard {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        crate::compat::paths::set_config_dir(root.path().join("config").to_str().unwrap());
        crate::compat::paths::set_data_dir(root.path().join("data").to_str().unwrap());
        crate::compat::paths::set_cache_dir(root.path().join("cache").to_str().unwrap());
        Self { root }
    }
}

impl Drop for DirsGuard {
    fn drop(&mut self) {
        crate::compat::paths::set_config_dir("");
        crate::compat::paths::set_data_dir("");
        crate::compat::paths::set_cache_dir("");
    }
}

/// Restores the working directory on drop.
pub struct CwdGuard(std::path::PathBuf);

impl CwdGuard {
    pub fn new() -> Self {
        Self(std::env::current_dir().unwrap())
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}
