//! Port of `pkg/testutil/home.go`: run a suite with the home directory and
//! the effective cache root inside an empty temporary directory, so tests
//! neither read nor write the developer's configuration, data or cache.
//!
//! Rust tests have no `TestMain`; call [`run_with_temp_home`] from a custom
//! harness (`harness = false`) or a helper binary before any test thread
//! starts, because it mutates the process environment.

use std::path::{Component, Path};

use crate::paths;

/// Go `tempHomeEnv`: marks a process tree that already runs with a temporary home.
const TEMP_HOME_ENV: &str = "TESTUTIL_TEMP_HOME";

/// Go `RunWithTempHome`.
pub fn run_with_temp_home(run: impl FnOnce() -> i32) -> i32 {
    // A re-executed helper keeps the home its parent gave it: helpers often
    // exit without returning, which would leak their own.
    if std::env::var_os(TEMP_HOME_ENV).is_some_and(|v| !v.is_empty()) {
        return run();
    }
    let dir = tempfile::Builder::new()
        .prefix("docker-agent-test-home-")
        .tempdir()
        .expect("create temporary home");
    // A relative TMPDIR yields a relative home; the cache root must be absolute.
    let home = std::path::absolute(dir.path()).expect("absolute temporary home");
    let home_str = home.to_string_lossy().into_owned();

    let mut restores = vec![setenv(TEMP_HOME_ENV, &home_str)];
    let cur_home = std::env::var("HOME").unwrap_or_default();
    for name in home_variables(std::env::consts::OS, &cur_home) {
        restores.push(setenv(name, &home_str));
    }
    for (name, value) in cache_variables(std::env::consts::OS, &home) {
        restores.push(setenv(name, &value));
    }
    let code = run();
    for restore in restores {
        restore();
    }
    drop(dir);
    code
}

/// Go `RequireTempHome`: panics unless running under [`run_with_temp_home`]
/// and the effective cache directory stays inside the temporary home.
pub fn require_temp_home() {
    let home = std::env::var(TEMP_HOME_ENV).unwrap_or_default();
    assert!(
        !home.is_empty(),
        "tests must run with testutil::run_with_temp_home"
    );
    let cache = paths::get_cache_dir();
    assert!(
        within_dir(Path::new(&home), &cache),
        "cache directory {cache:?} is outside the temporary home {home:?}: testutil::run_with_temp_home must isolate the effective cache root, not just HOME"
    );
}

/// Go `homeVariables`: the variables locating the home directory.
fn home_variables(os: &str, home: &str) -> Vec<&'static str> {
    match () {
        _ if os != "windows" => vec!["HOME"],
        // Introducing HOME would shadow the USERPROFILE tests set on Windows.
        _ if home.is_empty() => vec!["USERPROFILE"],
        _ => vec!["USERPROFILE", "HOME"],
    }
}

/// Go `cacheVariables`: the variables locating the platform cache root, with
/// values that keep it inside `home`. macOS caches live under `$HOME`.
fn cache_variables(os: &str, home: &Path) -> Vec<(&'static str, String)> {
    match os {
        "windows" => vec![(
            "LocalAppData",
            home.join("AppData")
                .join("Local")
                .to_string_lossy()
                .into_owned(),
        )],
        "macos" | "ios" => Vec::new(),
        _ => vec![(
            "XDG_CACHE_HOME",
            home.join(".cache").to_string_lossy().into_owned(),
        )],
    }
}

/// Go `withinDir`: `path` is `dir` or one of its descendants.
fn within_dir(dir: &Path, path: &Path) -> bool {
    match path.strip_prefix(dir) {
        Ok(rel) => rel
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        Err(_) => false,
    }
}

/// Go `setenv`: sets a variable and returns its restore function.
fn setenv(name: &'static str, value: &str) -> Box<dyn FnOnce()> {
    let previous = std::env::var_os(name);
    std::env::set_var(name, value);
    Box::new(move || match previous {
        Some(p) => std::env::set_var(name, p),
        None => std::env::remove_var(name),
    })
}
