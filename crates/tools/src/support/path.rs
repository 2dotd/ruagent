//! Subset of Go `pkg/path`: `ExpandPath`, `ExpandHomeDir`, `ValidatePathInDirectory`.

use std::path::{Component, Path, PathBuf};

use regex::Regex;

/// Lexical `filepath.Clean` (no filesystem access).
pub fn clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (abs, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

fn js_env_ref() -> &'static Regex {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| Regex::new(r"\$\{\s*env\.([A-Za-z_][A-Za-z0-9_]*)\s*\}").unwrap())
}

/// Go `NormalizeEnvRefs`: `${env.X}` → `${X}`.
pub fn normalize_env_refs(s: &str) -> String {
    js_env_ref().replace_all(s, "$${$1}").into_owned()
}

/// Go `os.ExpandEnv`: `$VAR` / `${VAR}`; unset expands to "".
pub fn expand_env(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' || i + 1 >= b.len() {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b[i + 1] == b'{' {
            if let Some(end) = s[i + 2..].find('}') {
                let name = &s[i + 2..i + 2 + end];
                out.push_str(&std::env::var(name).unwrap_or_default());
                i += end + 3;
                continue;
            }
            // Go drops a lone "${" with no closing brace.
            i += 2;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        if j == start {
            // Go special-cases single-char names like $1, $@, $*; treat as literal "$".
            if b[start].is_ascii_punctuation() && b"*#$@!?-".contains(&b[start]) {
                out.push_str(&std::env::var(&s[start..start + 1]).unwrap_or_default());
                i = start + 1;
                continue;
            }
            out.push('$');
            i += 1;
            continue;
        }
        out.push_str(&std::env::var(&s[start..j]).unwrap_or_default());
        i = j;
    }
    out
}

fn home_dir() -> Option<String> {
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()))
}

/// Go `ExpandHomeDir`.
pub fn expand_home_dir(path: &str) -> Result<String, String> {
    if !(path == "~" || path.starts_with("~/")) {
        return Ok(path.to_string());
    }
    let home = home_dir().ok_or_else(|| "failed to get user home directory".to_string())?;
    if path == "~" {
        return Ok(clean(&home));
    }
    Ok(clean(&format!("{home}/{}", &path[2..])))
}

/// Go `ExpandPath`: env refs, `$VAR`, `~`, then `Clean`.
pub fn expand_path(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let p = expand_env(&normalize_env_refs(p));
    if p.is_empty() {
        return String::new();
    }
    let p = expand_home_dir(&p).unwrap_or(p);
    clean(&p)
}

fn has_parent_segment(p: &str) -> bool {
    p.split(['/', std::path::MAIN_SEPARATOR]).any(|s| s == "..")
}

fn abs(p: &str) -> Result<String, String> {
    if p.starts_with('/') {
        return Ok(clean(p));
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    Ok(clean(&format!("{}/{p}", cwd.to_string_lossy())))
}

fn rel(base: &str, target: &str) -> Option<String> {
    let b: Vec<Component> = Path::new(base).components().collect();
    let t: Vec<Component> = Path::new(target).components().collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &t[common..] {
        out.push(c.as_os_str());
    }
    let s = out.to_string_lossy().into_owned();
    Some(if s.is_empty() { ".".into() } else { s })
}

/// Go `ValidatePathInDirectory`: rejects traversal outside `allowed_dir`.
pub fn validate_path_in_directory(path: &str, allowed_dir: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("empty path".into());
    }
    let clean_path = clean(path);
    if clean_path == "." {
        return Err("empty or invalid path".into());
    }
    let is_abs = clean_path.starts_with('/');
    if allowed_dir.is_empty() {
        let check = if is_abs { path } else { clean_path.as_str() };
        if has_parent_segment(check) {
            return Err("path contains directory traversal sequences".into());
        }
        return Ok(clean_path);
    }
    let abs_allowed =
        abs(&clean(allowed_dir)).map_err(|e| format!("invalid allowed directory: {e}"))?;
    let target = if is_abs {
        clean_path
    } else {
        format!("{abs_allowed}/{clean_path}")
    };
    let abs_target = abs(&target).map_err(|e| format!("invalid path: {e}"))?;
    let r = rel(&abs_allowed, &abs_target)
        .ok_or_else(|| "cannot determine relative path".to_string())?;
    if has_parent_segment(&r) {
        return Err(format!("path outside allowed directory: {path}"));
    }
    Ok(abs_target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_cases() {
        for (i, o) in [
            ("", "."),
            ("a/../b", "b"),
            ("/../x", "/x"),
            ("../a", "../a"),
            ("a//b/./c/", "a/b/c"),
            ("/", "/"),
        ] {
            assert_eq!(clean(i), o, "{i}");
        }
    }

    #[test]
    fn validate_rows() {
        assert_eq!(
            validate_path_in_directory("", "/x").unwrap_err(),
            "empty path"
        );
        assert_eq!(
            validate_path_in_directory(".", "/x").unwrap_err(),
            "empty or invalid path"
        );
        assert_eq!(
            validate_path_in_directory("/etc/passwd", "").unwrap(),
            "/etc/passwd"
        );
        assert!(validate_path_in_directory("/a/../etc", "").is_err());
        assert!(validate_path_in_directory("../x", "").is_err());
        assert_eq!(
            validate_path_in_directory("data/m.db", "/base").unwrap(),
            "/base/data/m.db"
        );
        assert_eq!(
            validate_path_in_directory("../evil", "/base").unwrap_err(),
            "path outside allowed directory: ../evil"
        );
        assert!(validate_path_in_directory("/other/x", "/base").is_err());
        assert_eq!(
            validate_path_in_directory("/base/x", "/base").unwrap(),
            "/base/x"
        );
        assert_eq!(
            validate_path_in_directory("a/../b", "/base").unwrap(),
            "/base/b"
        );
    }

    #[test]
    fn expand_env_rows() {
        std::env::set_var("RU_TOOLS_T", "v");
        assert_eq!(expand_env("$RU_TOOLS_T/${RU_TOOLS_T}x"), "v/vx");
        assert_eq!(expand_env("${RU_TOOLS_UNSET_ZZ}a"), "a");
        assert_eq!(expand_env("cost $"), "cost $");
        assert_eq!(normalize_env_refs("${ env.HOME }/x"), "${HOME}/x");
        assert_eq!(expand_env("ünï$RU_TOOLS_T"), "ünïv");
    }

    #[test]
    fn expand_path_home() {
        let home = home_dir().unwrap();
        assert_eq!(expand_path("~"), clean(&home));
        assert_eq!(expand_path("~/a/../b"), clean(&format!("{home}/b")));
        assert_eq!(expand_path(""), "");
        assert_eq!(expand_path("${RU_TOOLS_UNSET_ZZ}"), "");
    }
}
