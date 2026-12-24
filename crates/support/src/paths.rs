//! Port of `pkg/paths`: config/data/cache directory resolution with
//! process-wide overrides.

use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

/// Optional directory override. `None` means "use the default".
struct Overridable(RwLock<Option<PathBuf>>);

impl Overridable {
    const fn new() -> Self {
        Self(RwLock::new(None))
    }

    fn set(&self, dir: &Path) {
        let v = if dir.as_os_str().is_empty() {
            None
        } else {
            Some(dir.to_path_buf())
        };
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = v;
    }

    fn get(&self, default_fn: impl FnOnce() -> PathBuf) -> PathBuf {
        let guard = self.0.read().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(p) => clean(p),
            None => default_fn(),
        }
    }
}

static CACHE_DIR_OVERRIDE: Overridable = Overridable::new();
static CONFIG_DIR_OVERRIDE: Overridable = Overridable::new();
static DATA_DIR_OVERRIDE: Overridable = Overridable::new();

/// Overrides [`get_cache_dir`]. An empty path restores the default.
pub fn set_cache_dir(dir: impl AsRef<Path>) {
    CACHE_DIR_OVERRIDE.set(dir.as_ref());
}

/// Overrides [`get_config_dir`]. An empty path restores the default.
pub fn set_config_dir(dir: impl AsRef<Path>) {
    CONFIG_DIR_OVERRIDE.set(dir.as_ref());
}

/// Overrides [`get_data_dir`]. An empty path restores the default.
pub fn set_data_dir(dir: impl AsRef<Path>) {
    DATA_DIR_OVERRIDE.set(dir.as_ref());
}

/// Re-homes all state under `root` (`data`, `config`, `cache` subdirs).
/// An empty root restores the per-directory defaults.
pub fn set_root(root: impl AsRef<Path>) {
    let root = root.as_ref();
    if root.as_os_str().is_empty() {
        set_data_dir("");
        set_config_dir("");
        set_cache_dir("");
        return;
    }
    set_data_dir(root.join("data"));
    set_config_dir(root.join("config"));
    set_cache_dir(root.join("cache"));
}

/// The cache directory for docker agent (`<user cache dir>/cagent`), or
/// `<tmp>/.cagent-cache` when the user cache dir cannot be determined.
pub fn get_cache_dir() -> PathBuf {
    CACHE_DIR_OVERRIDE.get(|| match user_cache_dir() {
        Some(dir) => clean(dir.join("cagent")),
        None => clean(std::env::temp_dir().join(".cagent-cache")),
    })
}

/// The config directory (`~/.config/cagent`), or `<tmp>/.cagent-config`
/// when home is unknown (best effort, not a security boundary).
pub fn get_config_dir() -> PathBuf {
    CONFIG_DIR_OVERRIDE.get(|| match user_home_dir() {
        Some(home) => clean(home.join(".config").join("cagent")),
        None => clean(std::env::temp_dir().join(".cagent-config")),
    })
}

/// The data directory (`~/.cagent`), or `<tmp>/.cagent` when home is unknown.
pub fn get_data_dir() -> PathBuf {
    DATA_DIR_OVERRIDE.get(|| match user_home_dir() {
        Some(home) => clean(home.join(".cagent")),
        None => clean(std::env::temp_dir().join(".cagent")),
    })
}

/// The user's home directory, or an empty path when it cannot be determined.
pub fn get_home_dir() -> PathBuf {
    user_home_dir().map(clean).unwrap_or_default()
}

fn non_empty_env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Mirrors Go's `os.UserHomeDir`: platform-native variable only.
pub fn user_home_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        non_empty_env("USERPROFILE")
    } else {
        non_empty_env("HOME")
    }
}

/// Mirrors Go's `os.UserCacheDir`.
pub fn user_cache_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        non_empty_env("LocalAppData")
    } else if cfg!(target_os = "macos") {
        non_empty_env("HOME").map(|h| h.join("Library").join("Caches"))
    } else {
        match non_empty_env("XDG_CACHE_HOME") {
            Some(dir) if dir.is_absolute() => Some(dir),
            Some(_) => None,
            None => non_empty_env("HOME").map(|h| h.join(".cache")),
        }
    }
}

/// Lexical path cleaning equivalent to Go's `filepath.Clean`: collapses
/// separators, removes `.`, resolves `..` against preceding elements, and
/// returns `.` for an empty result.
pub fn clean(p: impl AsRef<Path>) -> PathBuf {
    let p = p.as_ref();
    let mut out: Vec<Component<'_>> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // `/..` is `/`
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(c),
            },
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return PathBuf::from(".");
    }
    out.iter().collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Serialises tests that touch process-wide overrides or env vars.
    pub(crate) static GLOBAL_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
        GLOBAL_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn test_overrides() {
        let _g = lock();
        type Setter = fn(&str);
        type Getter = fn() -> PathBuf;
        let cases: [(&str, Setter, Getter, &str); 3] = [
            (
                "CacheDir",
                |d| set_cache_dir(d),
                get_cache_dir,
                "/custom/cache",
            ),
            (
                "ConfigDir",
                |d| set_config_dir(d),
                get_config_dir,
                "/custom/config",
            ),
            ("DataDir", |d| set_data_dir(d), get_data_dir, "/custom/data"),
        ];
        for (name, set, get, custom) in cases {
            let original = get();
            assert!(!original.as_os_str().is_empty(), "{name}");
            set(custom);
            assert_eq!(get(), clean(custom), "{name}");
            set("");
            assert_eq!(get(), clean(&original), "{name}");
        }
    }

    #[test]
    fn test_override_is_cleaned() {
        let _g = lock();
        set_data_dir("/a//b/./c/../d/");
        assert_eq!(get_data_dir(), PathBuf::from("/a/b/d"));
        set_data_dir("");
    }

    #[test]
    fn test_get_home_dir() {
        let _g = lock();
        assert!(!get_home_dir().as_os_str().is_empty());
    }

    #[test]
    fn test_get_home_dir_uses_platform_native_home() {
        let _g = lock();
        let home = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let old_home = std::env::var_os("HOME");
        let old_profile = std::env::var_os("USERPROFILE");
        std::env::set_var("HOME", home.path());
        std::env::set_var("USERPROFILE", profile.path());

        let native = user_home_dir().unwrap();
        assert_eq!(get_home_dir(), clean(&native));
        assert_eq!(get_config_dir(), native.join(".config").join("cagent"));
        assert_eq!(get_data_dir(), native.join(".cagent"));

        restore("HOME", old_home);
        restore("USERPROFILE", old_profile);
    }

    #[test]
    fn test_unicode_home() {
        let _g = lock();
        let base = tempfile::tempdir().unwrap();
        let home = base.path().join("ngườidùng 用户");
        let old = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        std::env::set_var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home);
        assert_eq!(get_data_dir(), home.join(".cagent"));
        restore(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, old);
    }

    #[cfg(unix)]
    #[test]
    fn test_missing_home_falls_back_to_temp() {
        let _g = lock();
        let old = std::env::var_os("HOME");
        std::env::remove_var("HOME");
        assert_eq!(get_home_dir(), PathBuf::new());
        assert_eq!(get_data_dir(), clean(std::env::temp_dir().join(".cagent")));
        assert_eq!(
            get_config_dir(),
            clean(std::env::temp_dir().join(".cagent-config"))
        );
        restore("HOME", old);
    }

    pub(crate) fn restore(key: &str, v: Option<std::ffi::OsString>) {
        match v {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn test_set_root() {
        let _g = lock();
        let default_data = get_data_dir();
        let default_config = get_config_dir();
        let default_cache = get_cache_dir();

        set_root("/custom/root");
        assert_eq!(get_data_dir(), clean("/custom/root/data"));
        assert_eq!(get_config_dir(), clean("/custom/root/config"));
        assert_eq!(get_cache_dir(), clean("/custom/root/cache"));

        set_root("");
        assert_eq!(get_data_dir(), default_data);
        assert_eq!(get_config_dir(), default_config);
        assert_eq!(get_cache_dir(), default_cache);
    }

    #[cfg(unix)]
    #[test]
    fn test_clean() {
        for (input, want) in [
            ("", "."),
            (".", "."),
            ("a/b/../c", "a/c"),
            ("/../a", "/a"),
            ("../a", "../a"),
            ("a/../..", ".."),
            ("//a///b/", "/a/b"),
            ("./a/./b", "a/b"),
        ] {
            assert_eq!(clean(input), PathBuf::from(want), "{input:?}");
        }
    }

    #[test]
    fn test_concurrent_overrides() {
        let _g = lock();
        let handles: Vec<_> = (0..8)
            .map(|i| {
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        set_cache_dir(format!("/c/{i}"));
                        let got = get_cache_dir();
                        assert!(got.starts_with("/c") || !got.as_os_str().is_empty());
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        set_cache_dir("");
    }
}
