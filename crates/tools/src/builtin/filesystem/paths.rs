//! Port of `filesystem_paths.go`: allow/deny root sets.

use std::path::{Path, PathBuf};

use crate::support::ignore::{eval_symlinks, lexical_abs};

/// Go `pathRootSet`.
pub struct PathRootSet {
    entries: Vec<PathRoot>,
}

struct PathRoot {
    /// What the user wrote, for messages.
    raw: String,
    /// Absolute, symlink-resolved.
    real: PathBuf,
}

impl PathRootSet {
    /// Go `newPathRootSet`: `Ok(None)` for no tokens.
    pub fn new(working_dir: &Path, tokens: &[String]) -> Result<Option<Self>, String> {
        if tokens.is_empty() {
            return Ok(None);
        }
        let mut entries: Vec<PathRoot> = Vec::new();
        for t in tokens {
            let expanded = expand_path_token(working_dir, t).map_err(|e| format!("{t}: {e}"))?;
            let real = resolve_real_path(&lexical_abs(&expanded)).map_err(|e| format!("resolving {t:?}: {e}"))?;
            if entries.iter().any(|e| e.real == real) {
                continue;
            }
            entries.push(PathRoot { raw: t.clone(), real });
        }
        Ok(Some(Self { entries }))
    }

    /// `real` must be absolute and symlink-resolved.
    pub fn contains(&self, real: &Path) -> bool {
        self.entries.iter().any(|e| real.starts_with(&e.real))
    }

    pub fn describe(&self) -> String {
        self.entries.iter().map(|e| e.raw.as_str()).collect::<Vec<_>>().join(", ")
    }
}

/// Go `expandPathToken`: `.`, `~`, `$VAR`/`${env.VAR}`; an entry that
/// expands to nothing is an error (an unset variable must not widen a list).
pub fn expand_path_token(working_dir: &Path, token: &str) -> Result<PathBuf, String> {
    let original = token.trim();
    if original.is_empty() {
        return Err("path entry must not be empty".into());
    }
    let t = crate::support::path::expand_env(&crate::support::path::normalize_env_refs(original));
    if t.trim().is_empty() {
        return Err(format!("path entry {original:?} expands to an empty string (undefined environment variable?)"));
    }
    if t == "~" || t.starts_with("~/") {
        return crate::support::path::expand_home_dir(&t).map(PathBuf::from);
    }
    let p = Path::new(&t);
    Ok(if t == "." {
        if working_dir.as_os_str().is_empty() {
            std::env::current_dir().map_err(|e| e.to_string())?
        } else {
            working_dir.to_path_buf()
        }
    } else if p.is_absolute() || working_dir.as_os_str().is_empty() {
        p.to_path_buf()
    } else {
        working_dir.join(p)
    })
}

/// Go `resolveRealPath`: symlinks resolved on the nearest existing ancestor;
/// a dangling symlink is an error (a write could create its target).
pub fn resolve_real_path(p: &Path) -> Result<PathBuf, String> {
    let abs = lexical_abs(p);
    match eval_symlinks(&abs) {
        Ok(r) => return Ok(r),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        Err(_) => {}
    }
    if let Ok(m) = std::fs::symlink_metadata(&abs) {
        if m.file_type().is_symlink() {
            return Err(format!("cannot resolve symlink {abs:?}"));
        }
    }
    match (abs.parent(), abs.file_name()) {
        (Some(parent), Some(name)) => Ok(resolve_real_path(parent)?.join(name)),
        _ => Ok(abs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_expand_and_dedupe() {
        let wd = tempfile::tempdir().unwrap();
        let set = PathRootSet::new(wd.path(), &[".".into(), "./".into(), "sub".into()]).unwrap().unwrap();
        assert_eq!(set.describe(), "., sub");
        let real_wd = eval_symlinks(wd.path()).unwrap();
        assert!(set.contains(&real_wd.join("a.txt")));
        assert!(set.contains(&real_wd.join("sub").join("x")));
        assert!(!set.contains(&real_wd.parent().unwrap().join("other")));
        assert!(PathRootSet::new(wd.path(), &[]).unwrap().is_none());
    }

    #[test]
    fn empty_and_unset_entries_are_errors() {
        let wd = tempfile::tempdir().unwrap();
        assert!(expand_path_token(wd.path(), "  ").unwrap_err().contains("must not be empty"));
        assert!(expand_path_token(wd.path(), "$RUAGENT_SURELY_UNSET_VAR").unwrap_err().contains("expands to an empty string"));
    }

    #[test]
    fn missing_paths_resolve_through_existing_ancestor() {
        let wd = tempfile::tempdir().unwrap();
        let real = eval_symlinks(wd.path()).unwrap();
        assert_eq!(resolve_real_path(&wd.path().join("new").join("f")).unwrap(), real.join("new").join("f"));
    }
}
