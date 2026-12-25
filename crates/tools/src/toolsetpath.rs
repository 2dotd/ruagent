//! Port of `pkg/tools/toolsetpath`.
//!
//! Deviation: Go takes `*config.RuntimeConfig` and reads only `WorkingDir`;
//! `RuntimeConfig` lives above this crate, so the working dir is passed directly.

use std::path::Path;

use crate::support::path::{expand_path, validate_path_in_directory};

/// Go `Resolve`: expands `~`/`${VAR}`, resolves relative paths against the
/// runtime working dir (else `parent_dir`) and rejects traversal outside it.
pub fn resolve(toolset_path: &str, parent_dir: &str, working_dir: &str) -> Result<String, String> {
    let p = expand_path(toolset_path);
    let base = if Path::new(&p).is_absolute() {
        ""
    } else if !working_dir.is_empty() {
        working_dir
    } else {
        parent_dir
    };
    validate_path_in_directory(&p, base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_resolves_and_blocks_traversal() {
        let got = resolve("data/mem.db", "parent", "wd").unwrap();
        assert!(got.ends_with("mem.db"), "{got}");
        assert!(got.contains("wd"), "working dir wins over parent: {got}");
        let got = resolve("data/mem.db", "parent", "").unwrap();
        assert!(got.contains("parent"), "{got}");
        assert!(resolve("../../escape.db", "parent", "wd").is_err());
    }
}
