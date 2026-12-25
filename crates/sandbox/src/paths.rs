//! Port of `pkg/sandbox/paths.go` (+ `paths_other.go`) and the small
//! `pkg/path` / `path/filepath` helpers the sandbox needs.
//!
//! `storedPathCase` is the identity everywhere: on Windows and macOS
//! `std::fs::canonicalize` already returns the on-disk casing, so the
//! darwin cgo/nocgo variants have no Rust counterpart.

use std::io;
use std::path::{Component, Path, PathBuf};

use ruagent_support::paths::clean;

use crate::error::{Error, Result};

/// Go `filepath.Abs`.
pub fn absolute(p: impl AsRef<Path>) -> io::Result<PathBuf> {
    let p = p.as_ref();
    if p.is_absolute() {
        return Ok(clean(p));
    }
    Ok(clean(std::env::current_dir()?.join(p)))
}

/// Go `filepath.EvalSymlinks` on an existing path, without the Windows
/// verbatim (`\\?\`) prefix.
pub fn eval_symlinks(p: impl AsRef<Path>) -> io::Result<PathBuf> {
    dunce::canonicalize(p)
}

/// Go `CanonicalPath`: resolves links and stored casing, including the
/// existing parent of a path that will be created later. Mounts and guest
/// paths must agree.
pub fn canonical_path(path: impl AsRef<Path>) -> Result<PathBuf> {
    let abs = absolute(path)?;
    canonical(&abs)
}

fn canonical(path: &Path) -> Result<PathBuf> {
    let err = match eval_symlinks(path) {
        Ok(resolved) => return Ok(resolved),
        Err(e) => e,
    };
    if err.kind() != io::ErrorKind::NotFound {
        return Err(err.into());
    }
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.file_type().is_symlink() => {
            return Err(Error::msg(format!(
                "refusing dangling symlink {}",
                path.display()
            )));
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let (Some(parent), Some(base)) = (path.parent(), path.file_name()) else {
        return Err(err.into());
    };
    Ok(canonical(parent)?.join(base))
}

/// Go `CanonicalFilePath`: preserves the final symlink so config-relative
/// files resolve beside the named YAML, not beside its link target.
pub fn canonical_file_path(path: impl AsRef<Path>) -> Result<PathBuf> {
    let abs = absolute(path)?;
    let parent = abs.parent().unwrap_or(&abs);
    let parent = canonical_path(parent)?;
    Ok(match abs.file_name() {
        Some(base) => parent.join(base),
        None => parent,
    })
}

fn same_component(a: &Component<'_>, b: &Component<'_>) -> bool {
    if cfg!(windows) {
        // Go's filepath.Rel compares case-insensitively on Windows.
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

/// Go `filepath.Rel(base, target)` followed by the "not `..` and not
/// `../…`" check: whether the cleaned `target` is `base` or inside it.
pub fn is_contained(base: &Path, target: &Path) -> bool {
    let base = clean(base);
    let target = clean(target);
    if base.is_absolute() != target.is_absolute() {
        return false;
    }
    let mut t = target.components();
    for b in base.components() {
        match t.next() {
            Some(c) if same_component(&b, &c) => {}
            _ => return false,
        }
    }
    true
}

/// Go `pkg/path.IsWithin`.
pub fn is_within(p: &Path, dir: &Path) -> bool {
    if p.as_os_str().is_empty() || dir.as_os_str().is_empty() {
        return false;
    }
    is_contained(dir, p)
}

/// Lexical `filepath.Rel(base, target)` for a target inside base.
pub(crate) fn rel_inside(base: &Path, target: &Path) -> Option<PathBuf> {
    if !is_contained(base, target) {
        return None;
    }
    let base = clean(base);
    let target = clean(target);
    let n = base.components().count();
    let rel: PathBuf = target.components().skip(n).collect();
    Some(if rel.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel
    })
}

/// Go `filepath.IsLocal`.
pub fn is_local(p: &Path) -> bool {
    if p.as_os_str().is_empty() || p.has_root() {
        return false;
    }
    let mut depth = 0i32;
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => return false,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::Normal(n) => {
                if cfg!(windows) && is_reserved_windows_name(&n.to_string_lossy()) {
                    return false;
                }
                depth += 1;
            }
        }
    }
    true
}

fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
        || name.contains(':')
}

/// Go `pkg/path.ShortenHomeDir`.
pub fn shorten_home_dir(p: &Path, home: &Path) -> String {
    if p.as_os_str().is_empty() || home.as_os_str().is_empty() {
        return p.display().to_string();
    }
    let p = clean(p);
    match rel_inside(home, &p) {
        None => p.display().to_string(),
        Some(rel) if rel == Path::new(".") => "~".into(),
        Some(rel) => Path::new("~").join(rel).display().to_string(),
    }
}

/// Go `pkg/path.ShortenHome`.
pub fn shorten_home(p: &Path) -> String {
    shorten_home_dir(p, &ruagent_support::paths::get_home_dir())
}

/// Go `encoding/json` string encoding (HTML-safe escaping included), used
/// where hashed JSON must stay byte-identical to docker-agent's.
pub(crate) fn go_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::try_symlink;

    #[test]
    fn canonical_file_path_preserves_leaf_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("real.yaml"), "config").unwrap();
        if !try_symlink(Path::new("sub/real.yaml"), &dir.path().join("agent.yaml")) {
            return;
        }
        let parent = canonical_path(dir.path()).unwrap();
        let got = canonical_file_path(dir.path().join("agent.yaml")).unwrap();
        assert_eq!(got, parent.join("agent.yaml"));
    }

    #[test]
    fn canonical_path_rejects_dangling_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        if !try_symlink(&other.path().join("missing"), &dir.path().join("state")) {
            return;
        }
        for p in [dir.path().join("state"), dir.path().join("state").join("cache")] {
            let err = canonical_path(&p).unwrap_err();
            assert!(err.to_string().contains("dangling symlink"), "{err}");
        }
    }

    #[test]
    fn canonical_path_of_missing_tail_joins_existing_parent() {
        let dir = tempfile::tempdir().unwrap();
        let want = canonical_path(dir.path()).unwrap().join("new").join("cache");
        let got = canonical_path(dir.path().join("new").join("cache")).unwrap();
        assert_eq!(got, want);
    }

    #[cfg(windows)]
    #[test]
    fn canonical_path_stored_case_windows() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        let want = canonical_path(dir.path().join("work")).unwrap();
        let got = canonical_path(dir.path().join("WORK")).unwrap();
        assert_eq!(got, want);
        let got = canonical_path(dir.path().join("WORK").join("new")).unwrap();
        assert_eq!(got, want.join("new"));
    }

    #[test]
    fn containment() {
        let base = if cfg!(windows) { r"C:\work" } else { "/work" };
        let b = Path::new(base);
        assert!(is_contained(b, b));
        assert!(is_contained(b, &b.join("a").join("b")));
        assert!(!is_contained(b, &b.join("..").join("work2")));
        assert!(!is_contained(&b.join("a"), b));
        assert!(!is_within(Path::new(""), b));
        assert_eq!(rel_inside(b, &b.join("x")).unwrap(), PathBuf::from("x"));
    }

    #[test]
    fn is_local_cases() {
        assert!(is_local(Path::new("AGENTS.md")));
        assert!(is_local(Path::new("a/../b")));
        assert!(is_local(Path::new(".")));
        assert!(!is_local(Path::new("")));
        assert!(!is_local(Path::new("../AGENTS.md")));
        assert!(!is_local(Path::new("a/../../b")));
        assert!(!is_local(&std::env::temp_dir().join("x")));
    }

    #[test]
    fn shorten_home_cases() {
        let home = std::env::temp_dir().join("home");
        assert_eq!(shorten_home_dir(&home, &home), "~");
        assert_eq!(
            shorten_home_dir(&home.join(".agents"), &home),
            Path::new("~").join(".agents").display().to_string()
        );
        let other = std::env::temp_dir().join("other");
        assert_eq!(shorten_home_dir(&other, &home), other.display().to_string());
        assert_eq!(shorten_home_dir(&other, Path::new("")), other.display().to_string());
    }

    #[test]
    fn go_json_string_escapes_like_go() {
        assert_eq!(go_json_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(go_json_string("<&>"), r#""\u003c\u0026\u003e""#);
        assert_eq!(go_json_string("\u{1}\n"), r#""\u0001\n""#);
        assert_eq!(go_json_string("héllo"), "\"héllo\"");
    }
}
