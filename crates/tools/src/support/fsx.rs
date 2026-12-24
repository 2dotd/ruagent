//! Subset of Go `pkg/fsx/agentsignore.go`: locating and reading `.agentsignore`.

use std::path::{Path, PathBuf};

pub const AGENTS_IGNORE_FILE: &str = ".agentsignore";

/// Go `FindAgentsIgnore`: nearest `.agentsignore` walking up from `start_dir`.
pub fn find_agents_ignore(start_dir: &Path) -> Option<PathBuf> {
    let mut dir = std::path::absolute(start_dir).ok()?;
    loop {
        let candidate = dir.join(AGENTS_IGNORE_FILE);
        if candidate.metadata().is_ok_and(|m| !m.is_dir()) {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Go `ReadAgentsIgnoreGlobs`: non-empty, non-comment trimmed lines; missing file → empty.
pub fn read_agents_ignore_globs(path: &Path) -> std::io::Result<Vec<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(s
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_in_parent() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(AGENTS_IGNORE_FILE), "a\n# c\n\n  b  \n").unwrap();
        let sub = d.path().join("x/y");
        std::fs::create_dir_all(&sub).unwrap();
        let found = find_agents_ignore(&sub).unwrap();
        assert_eq!(read_agents_ignore_globs(&found).unwrap(), ["a", "b"]);
    }

    #[test]
    fn directory_named_like_file_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(AGENTS_IGNORE_FILE)).unwrap();
        let found = find_agents_ignore(d.path());
        assert!(found.is_none_or(|p| p.parent() != Some(d.path())));
    }

    #[test]
    fn missing_file_reads_empty() {
        assert!(
            read_agents_ignore_globs(Path::new("/nonexistent/.agentsignore"))
                .unwrap()
                .is_empty()
        );
    }
}
