//! `ruagent_support::paths` with the short names used across the CLI.
//! The overrides are process-global and shared with `userconfig`.

use std::path::PathBuf;

pub use ruagent_support::paths::clean;

pub fn set_cache_dir(dir: &str) {
    ruagent_support::paths::set_cache_dir(dir)
}
pub fn set_config_dir(dir: &str) {
    ruagent_support::paths::set_config_dir(dir)
}
pub fn set_data_dir(dir: &str) {
    ruagent_support::paths::set_data_dir(dir)
}
pub fn cache_dir() -> PathBuf {
    ruagent_support::paths::get_cache_dir()
}
pub fn config_dir() -> PathBuf {
    ruagent_support::paths::get_config_dir()
}
pub fn data_dir() -> PathBuf {
    ruagent_support::paths::get_data_dir()
}
pub fn home_dir() -> Option<PathBuf> {
    ruagent_support::paths::user_home_dir()
}
