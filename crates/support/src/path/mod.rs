//! Port of `pkg/path`: path expansion (`~`, `$VAR`, `${env.VAR}`),
//! containment checks and display helpers. Paths are strings, as in Go.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::paths;

#[cfg(test)]
mod tests;

fn s(p: impl AsRef<Path>) -> String {
    p.as_ref().to_string_lossy().into_owned()
}

/// Go `filepath.Clean` on a string.
fn clean(p: &str) -> String {
    s(paths::clean(p))
}

/// Go `filepath.Abs`.
fn abs(p: &str) -> std::io::Result<String> {
    std::path::absolute(p).map(|a| clean(&s(a)))
}

/// Go `filepath.Rel` for two cleaned paths of the same kind; `None` when
/// no relative path exists (different volumes or roots).
pub(crate) fn rel(base: &str, target: &str) -> Option<String> {
    let b: Vec<Component<'_>> = Path::new(base).components().collect();
    let t: Vec<Component<'_>> = Path::new(target).components().collect();
    fn anchored<'a>(c: &[Component<'a>]) -> Vec<Component<'a>> {
        c.iter()
            .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
            .copied()
            .collect()
    }
    let eq = |a: &Component<'_>, b: &Component<'_>| {
        if cfg!(windows) {
            a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
        } else {
            a == b
        }
    };
    let (ba, ta) = (anchored(&b), anchored(&t));
    if ba.len() != ta.len() || !ba.iter().zip(&ta).all(|(x, y)| eq(x, y)) {
        return None;
    }
    let mut i = 0;
    while i < b.len() && i < t.len() && eq(&b[i], &t[i]) {
        i += 1;
    }
    if b[i..].iter().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in i..b.len() {
        out.push("..");
    }
    for c in &t[i..] {
        out.push(c.as_os_str());
    }
    Some(if out.as_os_str().is_empty() { ".".into() } else { s(out) })
}

static JS_ENV_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{\s*env\.([A-Za-z_][A-Za-z0-9_]*)\s*\}").unwrap());

/// Go `NormalizeEnvRefs`: rewrites `${env.VAR}` to `${VAR}`.
pub fn normalize_env_refs(s: &str) -> String {
    JS_ENV_REF.replace_all(s, "$${$1}").into_owned()
}

/// Go `ExpandEnvRefs`: resolves only `${env.VAR}` (unset becomes ""),
/// leaving `$VAR` and `${VAR}` literal.
pub fn expand_env_refs(s: &str) -> String {
    if !s.contains("${") {
        return s.to_string();
    }
    JS_ENV_REF
        .replace_all(s, |c: &regex::Captures<'_>| match std::env::var(&c[1]) {
            Ok(v) => v,
            Err(_) => {
                tracing::debug!(
                    variable = &c[1],
                    see = "https://github.com/docker/docker-agent/issues/2615",
                    "${{env.X}} reference resolves to an empty string: variable is unset"
                );
                String::new()
            }
        })
        .into_owned()
}

/// Go `os.ExpandEnv`: `$VAR` and `${VAR}`; unset expands to "".
pub fn expand_env(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        if b[i] != b'$' || i + 1 >= b.len() {
            i += 1;
            continue;
        }
        out.push_str(&s[last..i]);
        let (name, width) = if b[i + 1] == b'{' {
            match s[i + 2..].find('}') {
                Some(end) => (&s[i + 2..i + 2 + end], end + 3),
                // Go: a bad `${` consumes the `$` and yields "".
                None => ("", 2),
            }
        } else {
            let n = s[i + 1..]
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count();
            if n == 0 {
                // Go leaves a `$` not followed by a name untouched.
                out.push('$');
                i += 1;
                last = i;
                continue;
            }
            (&s[i + 1..i + 1 + n], n + 1)
        };
        if !name.is_empty() {
            out.push_str(&std::env::var(name).unwrap_or_default());
        }
        i += width;
        last = i;
    }
    out.push_str(&s[last..]);
    out
}

fn user_home_dir() -> Option<String> {
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| paths::user_home_dir().map(s))
}

fn is_home_dir_path(p: &str) -> bool {
    p == "~" || p.starts_with("~/") || (cfg!(windows) && p.starts_with("~\\"))
}

/// Go `ExpandHomeDir`: expands `~`, `~/...` (and `~\...` on Windows).
pub fn expand_home_dir(p: &str) -> Result<String, String> {
    if !is_home_dir_path(p) {
        return Ok(p.to_string());
    }
    let home = user_home_dir().ok_or("failed to get user home directory")?;
    if p == "~" {
        return Ok(clean(&home));
    }
    Ok(clean(&s(Path::new(&home).join(&p[2..]))))
}

/// Go `ExpandPath`: env refs (incl. `${env.VAR}`), then `~`, then Clean.
pub fn expand_path(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let p = expand_env(&normalize_env_refs(p));
    if p.is_empty() {
        return p;
    }
    let p = expand_home_dir(&p).unwrap_or(p);
    clean(&p)
}

/// Go `ExpandWorkingDir`: [`expand_path`] that warns when a non-empty value
/// expands to empty (typically an unset variable).
pub fn expand_working_dir(field: &str, p: &str) -> String {
    let expanded = expand_path(p);
    if !p.is_empty() && expanded.is_empty() {
        tracing::warn!(
            field,
            value = p,
            see = "https://github.com/docker/docker-agent/issues/2615",
            "working_dir expanded to an empty string; falling back to the default directory"
        );
    }
    expanded
}

/// Go `RelativeTo`: `p` relative to `base_dir` when both are absolute.
pub fn relative_to(p: &str, base_dir: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let p = clean(p);
    if base_dir.is_empty() || !Path::new(&p).is_absolute() || !Path::new(base_dir).is_absolute() {
        return p;
    }
    rel(&clean(base_dir), &p).unwrap_or(p)
}

/// Go `ShortenHome`.
pub fn shorten_home(p: &str) -> String {
    shorten_home_dir(p, &s(paths::get_home_dir()))
}

/// Go `ShortenHomeDir`: replaces a leading `home_dir` with `~`.
pub fn shorten_home_dir(p: &str, home_dir: &str) -> String {
    if p.is_empty() || home_dir.is_empty() {
        return p.to_string();
    }
    let (p, home) = (clean(p), clean(home_dir));
    if !is_within(&p, &home) {
        return p;
    }
    match rel(&home, &p) {
        Some(r) if r == "." => "~".into(),
        Some(r) => s(Path::new("~").join(r)),
        None => p,
    }
}

/// Go `IsWithin`: `p` equals or is contained by `dir`.
pub fn is_within(p: &str, dir: &str) -> bool {
    if p.is_empty() || dir.is_empty() {
        return false;
    }
    let sep = std::path::MAIN_SEPARATOR;
    matches!(rel(&clean(dir), &clean(p)), Some(r) if r != ".." && !r.starts_with(&format!("..{sep}")))
}

fn has_parent_segment(p: &str) -> bool {
    p.split(|c| c == '/' || c == std::path::MAIN_SEPARATOR).any(|seg| seg == "..")
}

/// Go `ValidatePathInDirectory`: the cleaned path, made absolute under
/// `allowed_dir` when given, rejecting traversal outside it.
pub fn validate_path_in_directory(p: &str, allowed_dir: &str) -> Result<String, String> {
    if p.is_empty() {
        return Err("empty path".into());
    }
    let cp = clean(p);
    if cp.is_empty() || cp == "." {
        return Err("empty or invalid path".into());
    }
    if allowed_dir.is_empty() {
        let check = if Path::new(&cp).is_absolute() { p } else { &cp };
        if has_parent_segment(check) {
            return Err("path contains directory traversal sequences".into());
        }
        return Ok(cp);
    }
    let allowed = abs(&clean(allowed_dir)).map_err(|e| format!("invalid allowed directory: {e}"))?;
    let target = if Path::new(&cp).is_absolute() {
        cp
    } else {
        s(Path::new(&allowed).join(&cp))
    };
    let target = abs(&target).map_err(|e| format!("invalid path: {e}"))?;
    let r = rel(&allowed, &target).ok_or("cannot determine relative path")?;
    if has_parent_segment(&r) {
        return Err(format!("path outside allowed directory: {p}"));
    }
    Ok(target)
}
