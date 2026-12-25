//! Subset of Go `pkg/fsx/agentsignore.go`: locating and reading
//! `.agentsignore`, re-exported from the canonical `ruagent_support::fsx`.
//!
//! The canonical `read_agents_ignore_globs` reads lines as bytes and
//! lossy-trims them (Go `bufio.Reader.ReadString` semantics), so an
//! invalid-UTF-8 or over-long line cannot fail the load; the former local
//! copy used `read_to_string`, which errored on invalid UTF-8.

pub use ruagent_support::fsx::{find_agents_ignore, read_agents_ignore_globs, AGENTS_IGNORE_FILE};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
