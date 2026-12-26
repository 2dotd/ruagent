//! Filesystem path resolution — port of docker-agent `pkg/acp/filesystem.go`
//! (the pure path functions; the `FilesystemToolset` agent/session layer stays
//! pending) and of the Go standard-library path semantics they rely on:
//!
//! | Go source | Rust |
//! | --- | --- |
//! | `pkg/acp/filesystem.go` `resolvePath` | [`resolve_path`] |
//! | `pkg/acp/filesystem.go` `resolvePathInRoots` | [`resolve_path_in_roots`] |
//! | `pkg/acp/filesystem.go` `pathWithinRoot` | [`path_within_root`] |
//! | `pkg/acp/filesystem.go` `evalSymlinksAllowMissing` | [`eval_symlinks_allow_missing`] |
//! | `path/filepath` `Clean`/`Join`/`Rel`/`Dir`/`Base`/`IsAbs`/`Abs` (via `internal/filepathlite`) | [`clean`], [`join_paths`], [`rel`], [`dir`], [`base`], [`is_abs`], [`abs_path`] |
//! | `path/filepath` `EvalSymlinks` (`walkSymlinks`, `symlink.go`) | [`eval_symlinks`] |
//!
//! The Go `filepath` package is platform-specific; the unix semantics are
//! ported 1:1 (separator `/`, no volume name, `walkSymlinks` via
//! `symlink_metadata`/`read_link`). The windows semantics are ported from
//! `internal/filepathlite/path_windows.go` (volume names, `postClean`,
//! dual separators) but are only construction-verified here — see the
//! deviations noted in docs/port/acp.md.

use std::fmt;

use crate::pathcase::normalize_path_for_comparison;

// ---------------------------------------------------------------------------
// Platform helpers (Go: internal/filepathlite path_unix.go / path_windows.go)
// ---------------------------------------------------------------------------

/// Go `os.PathSeparator` / `filepath.Separator`.
#[cfg(unix)]
fn separator_byte() -> u8 {
    b'/'
}

#[cfg(windows)]
fn separator_byte() -> u8 {
    b'\\'
}

#[cfg(unix)]
fn separator() -> char {
    '/'
}

#[cfg(windows)]
fn separator() -> char {
    '\\'
}

/// Go `filepathlite.IsPathSeparator`.
fn is_path_separator(c: u8) -> bool {
    #[cfg(unix)]
    {
        c == b'/'
    }
    #[cfg(windows)]
    {
        c == b'/' || c == b'\\'
    }
}

/// Go `filepathlite.FromSlash` (identity on unix).
fn from_slash_bytes(bytes: &[u8]) -> Vec<u8> {
    #[cfg(unix)]
    {
        bytes.to_vec()
    }
    #[cfg(windows)]
    {
        bytes
            .iter()
            .map(|c| if *c == b'/' { b'\\' } else { *c })
            .collect()
    }
}

fn from_slash(path: &str) -> String {
    String::from_utf8_lossy(&from_slash_bytes(path.as_bytes())).into_owned()
}

/// Go `filepathlite.VolumeName`.
pub fn volume_name(path: &str) -> String {
    from_slash(&path[..volume_name_len(path)])
}

/// Go `filepathlite.volumeNameLen` — 0 on unix; drive/UNC/local-device rules
/// on windows (path_windows.go).
#[cfg(unix)]
fn volume_name_len(_path: &str) -> usize {
    0
}

/// Go `pathHasPrefixFold` (windows): prefix match ignoring case, separators
/// equivalent; a longer `s` must continue with a separator.
#[cfg(windows)]
fn path_has_prefix_fold(s: &str, prefix: &str) -> bool {
    let sb = s.as_bytes();
    let pb = prefix.as_bytes();
    if sb.len() < pb.len() {
        return false;
    }
    for i in 0..pb.len() {
        if is_path_separator(pb[i]) {
            if !is_path_separator(sb[i]) {
                return false;
            }
        } else if sb[i].to_ascii_uppercase() != pb[i].to_ascii_uppercase() {
            return false;
        }
    }
    if sb.len() > pb.len() && !is_path_separator(sb[pb.len()]) {
        return false;
    }
    true
}

/// Go `uncLen` (windows): length of the UNC volume prefix, `prefixLen` being
/// the bytes before the UNC host.
#[cfg(windows)]
fn unc_len(path: &str, prefix_len: usize) -> usize {
    let b = path.as_bytes();
    let mut count = 0;
    for i in prefix_len..b.len() {
        if is_path_separator(b[i]) {
            count += 1;
            if count == 2 {
                return i;
            }
        }
    }
    b.len()
}

/// Go `cutPath` (windows): slice around the first path separator.
#[cfg(windows)]
fn cut_path(path: &str) -> Option<(&str, &str)> {
    for (i, c) in path.bytes().enumerate() {
        if is_path_separator(c) {
            return Some((&path[..i], &path[i + 1..]));
        }
    }
    None
}

#[cfg(windows)]
fn volume_name_len(path: &str) -> usize {
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        // Drive letter prefix (any two chars, per Go's comment).
        return 2;
    }
    if b.is_empty() || !is_path_separator(b[0]) {
        return 0;
    }
    if path_has_prefix_fold(path, r"\\.\UNC") {
        return unc_len(path, r"\\.\UNC\".len());
    }
    if path_has_prefix_fold(path, r"\\.")
        || path_has_prefix_fold(path, r"\\?")
        || path_has_prefix_fold(path, r"\??")
    {
        if path.len() == 3 {
            return 3;
        }
        return match cut_path(&path[4..]) {
            Some((_, rest)) => path.len() - rest.len() - 1,
            None => path.len(),
        };
    }
    if b.len() >= 2 && is_path_separator(b[1]) {
        return unc_len(path, 2);
    }
    0
}

/// Go `filepathlite.postClean` (windows): keep relative paths relative.
#[cfg(windows)]
fn post_clean(out: &mut Vec<u8>) {
    for &c in out.iter() {
        if is_path_separator(c) {
            break;
        }
        if c == b':' {
            let mut prefixed = Vec::with_capacity(out.len() + 2);
            prefixed.push(b'.');
            prefixed.push(separator_byte());
            prefixed.extend_from_slice(out);
            *out = prefixed;
            return;
        }
    }
    if out.len() >= 3 && is_path_separator(out[0]) && out[1] == b'?' && out[2] == b'?' {
        let mut prefixed = Vec::with_capacity(out.len() + 2);
        prefixed.push(separator_byte());
        prefixed.push(b'.');
        prefixed.extend_from_slice(out);
        *out = prefixed;
    }
}

/// Go `sameWord` in `Rel` — byte equality on unix, case folding on windows.
/// Deviation: Go uses `strings.EqualFold` (Unicode); the windows port here
/// folds ASCII only (matters for non-ASCII Windows path comparison alone).
fn same_word(a: &str, b: &str) -> bool {
    #[cfg(unix)]
    {
        a == b
    }
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
}

// ---------------------------------------------------------------------------
// Lexical path operations (Go: path/filepath via internal/filepathlite)
// ---------------------------------------------------------------------------

/// Go `filepath.Clean` (`internal/filepathlite.Clean`): collapses separators,
/// resolves `.` and lexical `..` pairs, keeps a leading rooted slash, turns
/// the empty string into `.`.
pub fn clean(path: &str) -> String {
    let original = path;
    let vol_len = volume_name_len(path);
    let path = &path[vol_len..];
    if path.is_empty() {
        #[cfg(windows)]
        {
            let ob = original.as_bytes();
            if vol_len > 1 && is_path_separator(ob[0]) && is_path_separator(ob[1]) {
                // UNC volume with no remainder: keep as-is.
                return from_slash(original);
            }
        }
        let mut s = String::with_capacity(original.len() + 1);
        s.push_str(original);
        s.push('.');
        return s;
    }
    let rooted = is_path_separator(path.as_bytes()[0]);

    let mut out: Vec<u8> = Vec::with_capacity(path.len() + 1);
    let mut r = 0usize;
    // Index in `out` where a `..` must stop: the leading slash (rooted) or
    // the leading `../../..` prefix (relative).
    let mut dotdot = 0usize;
    if rooted {
        out.push(separator_byte());
        r = 1;
        dotdot = 1;
    }

    let b = path.as_bytes();
    let n = b.len();
    while r < n {
        if is_path_separator(b[r]) {
            // Empty path element.
            r += 1;
        } else if b[r] == b'.' && (r + 1 == n || is_path_separator(b[r + 1])) {
            // "." element: skip.
            r += 1;
        } else if b[r] == b'.' && b[r + 1] == b'.' && (r + 2 == n || is_path_separator(b[r + 2]))
        {
            // ".." element: remove to last separator.
            r += 2;
            if out.len() > dotdot {
                // Can backtrack: Go pops one byte, then keeps popping while
                // the *popped* byte is not a separator (out.index(out.w)
                // after out.w--).
                let mut popped = out.pop().unwrap();
                while out.len() > dotdot && !is_path_separator(popped) {
                    popped = out.pop().unwrap();
                }
            } else if !rooted {
                // Cannot backtrack, but not rooted: keep the ".." element.
                if !out.is_empty() {
                    out.push(separator_byte());
                }
                out.push(b'.');
                out.push(b'.');
                dotdot = out.len();
            }
        } else {
            // Real path element.
            if (rooted && out.len() != 1) || (!rooted && !out.is_empty()) {
                out.push(separator_byte());
            }
            while r < n && !is_path_separator(b[r]) {
                out.push(b[r]);
                r += 1;
            }
        }
    }

    if out.is_empty() {
        out.push(b'.');
    }
    #[cfg(windows)]
    if vol_len == 0 {
        post_clean(&mut out);
    }

    let mut result = Vec::with_capacity(vol_len + out.len());
    result.extend_from_slice(&original.as_bytes()[..vol_len]);
    result.extend_from_slice(&out);
    String::from_utf8_lossy(&from_slash_bytes(&result)).into_owned()
}

/// Go `filepath.Join`: skip leading empty elements, join the rest with the
/// separator, then [`clean`]. All-empty yields `""`.
pub fn join_paths(elems: &[&str]) -> String {
    for (i, e) in elems.iter().enumerate() {
        if !e.is_empty() {
            let mut joined = String::new();
            for (j, el) in elems[i..].iter().enumerate() {
                if j > 0 {
                    joined.push(separator());
                }
                joined.push_str(el);
            }
            return clean(&joined);
        }
    }
    String::new()
}

/// Go `filepath.IsAbs`.
pub fn is_abs(path: &str) -> bool {
    #[cfg(unix)]
    {
        path.starts_with('/')
    }
    #[cfg(windows)]
    {
        let l = volume_name_len(path);
        if l == 0 {
            return false;
        }
        let b = path.as_bytes();
        // A double-slash volume is absolute (UNC).
        if b.len() >= 2 && is_path_separator(b[0]) && is_path_separator(b[1]) {
            return true;
        }
        let rest = &path[l..];
        !rest.is_empty() && is_path_separator(rest.as_bytes()[0])
    }
}

/// Go `filepath.Base`: final element, `""` → `.`, separator-only → separator.
pub fn base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    // Strip trailing separators.
    let mut p = path;
    while !p.is_empty() && is_path_separator(p.as_bytes()[p.len() - 1]) {
        p = &p[..p.len() - 1];
    }
    // Throw away the volume name, then find the last element.
    let vol = volume_name(p);
    p = &p[vol.len()..];
    let mut i = p.len();
    while i > 0 && !is_path_separator(p.as_bytes()[i - 1]) {
        i -= 1;
    }
    if i > 0 {
        p = &p[i..];
    }
    if p.is_empty() {
        // Only separators remained.
        return separator().to_string();
    }
    p.to_string()
}

/// Go `filepath.Dir`: everything up to (and including) the last separator,
/// cleaned; `""` → `.`.
pub fn dir(path: &str) -> String {
    let vol = volume_name(path);
    let pb = path.as_bytes();
    let mut i = pb.len();
    while i > vol.len() && !is_path_separator(pb[i - 1]) {
        i -= 1;
    }
    let d = clean(&path[vol.len()..i]);
    #[cfg(windows)]
    if d == "." && vol.len() > 2 {
        // UNC volume with no remainder.
        return vol;
    }
    let mut out = String::with_capacity(vol.len() + d.len());
    out.push_str(&vol);
    out.push_str(&d);
    out
}

/// Go `filepath.Rel`: lexical relative path from `base_path` to `targ_path`.
/// `Err` carries Go's message (`Rel: can't make ... relative to ...`).
pub fn rel(base_path: &str, targ_path: &str) -> Result<String, String> {
    let base_vol = volume_name(base_path);
    let targ_vol = volume_name(targ_path);
    let mut base = clean(base_path);
    let mut targ = clean(targ_path);
    if same_word(&targ, &base) {
        return Ok(".".to_string());
    }
    base = base[base_vol.len()..].to_string();
    targ = targ[targ_vol.len()..].to_string();
    if base == "." {
        base.clear();
    }
    #[cfg(windows)]
    if base.is_empty() && base_vol.len() > 2 {
        // UNC basePath: treat as rooted.
        base.push(separator());
    }
    let sep = separator_byte();
    let base_slashed = base.as_bytes().first() == Some(&sep);
    let targ_slashed = targ.as_bytes().first() == Some(&sep);
    if base_slashed != targ_slashed || !same_word(&base_vol, &targ_vol) {
        return Err(format!("Rel: can't make {targ_path} relative to {base_path}"));
    }
    // Position base[b0..bi] and targ[t0..ti] at the first differing elements.
    let bl = base.len();
    let tl = targ.len();
    let (mut b0, mut bi, mut t0, mut ti) = (0usize, 0usize, 0usize, 0usize);
    loop {
        while bi < bl && base.as_bytes()[bi] != sep {
            bi += 1;
        }
        while ti < tl && targ.as_bytes()[ti] != sep {
            ti += 1;
        }
        if !same_word(&targ[t0..ti], &base[b0..bi]) {
            break;
        }
        if bi < bl {
            bi += 1;
        }
        if ti < tl {
            ti += 1;
        }
        b0 = bi;
        t0 = ti;
    }
    if &base[b0..bi] == ".." {
        return Err(format!("Rel: can't make {targ_path} relative to {base_path}"));
    }
    if b0 != bl {
        // Base elements left: go up before going down.
        let seps = base.as_bytes()[b0..bl]
            .iter()
            .filter(|c| **c == sep)
            .count();
        let mut buf = String::with_capacity(2 + seps * 3 + (tl - t0) + 1);
        buf.push_str("..");
        for _ in 0..seps {
            buf.push(separator());
            buf.push_str("..");
        }
        if t0 != tl {
            buf.push(separator());
            buf.push_str(&targ[t0..]);
        }
        return Ok(clean(&buf));
    }
    Ok(targ[t0..].to_string())
}

/// Go `filepath.Abs` (`unixAbs`): absolute + cleaned. Relative paths are
/// joined onto the current directory. Deviation: Go's `os.Getwd` prefers a
/// matching `$PWD`; [`std::env::current_dir`] always asks the OS — same
/// result unless `$PWD` lies.
pub fn abs_path(path: &str) -> Result<String, std::io::Error> {
    if is_abs(path) {
        return Ok(clean(path));
    }
    let wd = std::env::current_dir()?;
    let wd = wd.to_string_lossy();
    Ok(join_paths(&[wd.as_ref(), path]))
}

// ---------------------------------------------------------------------------
// Symlink resolution (Go: path/filepath EvalSymlinks / walkSymlinks)
// ---------------------------------------------------------------------------

/// Errors of the symlink-resolution layer (Go returns raw `*PathError` /
/// `syscall.Errno` values; the Rust port keeps a typed surface so callers can
/// branch on `is_not_found` like Go's `os.IsNotExist`).
#[derive(Debug)]
pub enum FsSymlinkError {
    /// A component of the path does not exist (Go `ENOENT`).
    NotFound(String),
    /// A non-directory component has trailing components (Go `ENOTDIR`,
    /// raised by `walkSymlinks` itself).
    NotDirectory,
    /// More than 255 symlinks walked (Go `EvalSymlinks: too many links`).
    TooManyLinks,
    /// The path is (under) a dangling symlink: its target may be created
    /// later, so this is not treated as missing (Go's
    /// `evalSymlinksAllowMissing` guard).
    CannotResolveSymlink(String, Box<FsSymlinkError>),
    /// Any other I/O failure.
    Io(std::io::Error),
}

impl FsSymlinkError {
    /// Go `os.IsNotExist`.
    fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }
}

impl fmt::Display for FsSymlinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "no such file or directory: {p}"),
            Self::NotDirectory => write!(f, "not a directory"),
            Self::TooManyLinks => write!(f, "EvalSymlinks: too many links"),
            Self::CannotResolveSymlink(p, e) => {
                write!(f, "cannot resolve symlink {p:?}: {e}")
            }
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FsSymlinkError {}

fn io_to_symlink_err(e: std::io::Error, path: &str) -> FsSymlinkError {
    if e.kind() == std::io::ErrorKind::NotFound {
        FsSymlinkError::NotFound(path.to_string())
    } else {
        FsSymlinkError::Io(e)
    }
}

/// Go `filepath.EvalSymlinks` (unix: `walkSymlinks` in `path/filepath/symlink.go`):
/// walk components, resolving symlinks (absolute or relative targets replace
/// the walk state), stopping after 255 links. Returns the cleaned resolved
/// path; fails if any component is missing.
///
/// Deviation (windows): Go uses `GetFinalPathNameByHandle`-based resolution;
/// the windows port here falls back to [`std::fs::canonicalize`] (verbatim
/// `\\?\` prefix differences possible) — untested on this platform.
#[cfg(unix)]
pub fn eval_symlinks(path: &str) -> Result<String, FsSymlinkError> {
    let mut path = path.to_string();
    // Go: volLen includes any leading slash; vol/dest start there. `vol` is
    // kept separately because a relative symlink with no component to
    // replace resets dest to the volume, not to the empty string.
    let mut vol_len = 0usize;
    if !path.is_empty() && path.as_bytes()[0] == separator_byte() {
        vol_len = 1;
    }
    let mut vol = path[..vol_len].to_string();
    let mut dest = vol.clone();
    let mut links_walked = 0u32;
    let mut start = vol_len;
    loop {
        while start < path.len() && path.as_bytes()[start] == separator_byte() {
            start += 1;
        }
        let mut end = start;
        while end < path.len() && path.as_bytes()[end] != separator_byte() {
            end += 1;
        }
        if end == start {
            // No more path components.
            break;
        }
        let comp = &path[start..end];
        if comp == "." {
            // Ignore "." (the windows "." -symlink special case is unix-irrelevant).
            // Go's loop post-statement (`start = end`) runs on every
            // iteration, `continue` included.
            start = end;
            continue;
        }
        if comp == ".." {
            // Back up to the previous component if possible.
            let mut r = None;
            let mut i = dest.len();
            while i > vol_len {
                i -= 1;
                if dest.as_bytes()[i] == separator_byte() {
                    r = Some(i);
                    break;
                }
            }
            match r {
                // No slash (empty or volume-only) or dest ends in a kept "..".
                None => {
                    if dest.len() > vol_len {
                        dest.push(separator());
                    }
                    dest.push_str("..");
                }
                Some(ri) => {
                    if &dest[ri + 1..] == ".." {
                        if dest.len() > vol_len {
                            dest.push(separator());
                        }
                        dest.push_str("..");
                    } else {
                        // Discard everything since the last slash.
                        dest.truncate(ri);
                    }
                }
            }
            start = end;
            continue;
        }

        // Ordinary path component: add it to dest, then resolve symlinks.
        if !dest.is_empty() && !dest.ends_with(separator()) {
            dest.push(separator());
        }
        dest.push_str(comp);

        let md = std::fs::symlink_metadata(&dest)
            .map_err(|e| io_to_symlink_err(e, &dest))?;
        if !md.file_type().is_symlink() {
            if !md.is_dir() && end < path.len() {
                return Err(FsSymlinkError::NotDirectory);
            }
            start = end;
            continue;
        }

        // Found symlink.
        links_walked += 1;
        if links_walked > 255 {
            return Err(FsSymlinkError::TooManyLinks);
        }
        let link = std::fs::read_link(&dest)
            .map_err(|e| io_to_symlink_err(e, &dest))?;
        // Deviation: Go's readlink handles arbitrary bytes; lossy conversion
        // is used here (non-UTF-8 link targets are exotic).
        let link = link.to_string_lossy().into_owned();

        let rest = &path[end..];
        path = format!("{link}{rest}");
        if !link.is_empty() && link.starts_with(separator()) {
            // Symlink to an absolute path: restart the walk at the target.
            vol.clear();
            vol.push(separator());
            dest = vol.clone();
            vol_len = 1;
            start = 1;
        } else {
            // Symlink to a relative path: replace the last component in dest.
            let mut r = None;
            let mut i = dest.len();
            while i > vol_len {
                i -= 1;
                if dest.as_bytes()[i] == separator_byte() {
                    r = Some(i);
                    break;
                }
            }
            match r {
                // No slash left: dest resets to the volume (Go: dest = vol).
                None => dest = vol.clone(),
                Some(ri) => dest.truncate(ri),
            }
            start = 0;
        }
    }
    Ok(clean(&dest))
}

/// Go `filepath.EvalSymlinks`, windows fallback (documented deviation).
#[cfg(windows)]
pub fn eval_symlinks(path: &str) -> Result<String, FsSymlinkError> {
    std::fs::canonicalize(path).map_err(|e| io_to_symlink_err(e, path))
}

/// Go `evalSymlinksAllowMissing` (filesystem.go): resolve symlinks for a path
/// that may not exist yet — walk up to the nearest existing ancestor, resolve
/// symlinks there, then re-append the remaining components. A dangling
/// symlink is an error, not a missing path (its target may be created later).
pub fn eval_symlinks_allow_missing(path: &str) -> Result<String, FsSymlinkError> {
    match eval_symlinks(path) {
        Ok(resolved) => Ok(resolved),
        Err(err) if err.is_not_found() => {
            // A dangling symlink is not a missing path: the client might
            // create its target.
            match std::fs::symlink_metadata(path) {
                Ok(md) if md.file_type().is_symlink() => {
                    return Err(FsSymlinkError::CannotResolveSymlink(
                        path.to_string(),
                        Box::new(err),
                    ));
                }
                Ok(_) => {}
                Err(stat_err) => {
                    if stat_err.kind() != std::io::ErrorKind::NotFound {
                        return Err(FsSymlinkError::Io(stat_err));
                    }
                }
            }

            // Walk up to find the nearest existing ancestor.
            let parent = dir(path);
            if parent == path {
                // Reached the filesystem root without an existing path.
                return Ok(path.to_string());
            }
            let real_parent = eval_symlinks_allow_missing(&parent)?;
            Ok(join_paths(&[&real_parent, &base(path)]))
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// Working-directory containment (Go: filesystem.go)
// ---------------------------------------------------------------------------

/// Go `pathWithinRoot`: is `path` at or below `root`? Both sides are cleaned
/// and case-normalized for comparison (macOS/windows case-insensitivity),
/// then [`rel`] decides containment (a sibling like `/ab` vs root `/a` is
/// rejected because `rel` yields `../ab`).
pub fn path_within_root(path: &str, root: &str) -> bool {
    let norm_path = normalize_path_for_comparison(&clean(path));
    let norm_root = normalize_path_for_comparison(&clean(root));
    if norm_path == norm_root {
        return true;
    }
    let rel = match rel(&norm_root, &norm_path) {
        Ok(r) => r,
        Err(_) => return false,
    };
    rel != ".."
        && !rel.starts_with(&format!("..{}", separator()))
        && !is_abs(&rel)
}

/// Errors of [`resolve_path_in_roots`] / [`resolve_path`]; `Display` mirrors
/// the Go `fmt.Errorf` messages (tests assert on substrings).
#[derive(Debug)]
pub enum FsPathError {
    /// Go: `errors.New("working directory is not configured")`.
    WorkingDirNotConfigured,
    /// Go: `fmt.Errorf("failed to resolve path: %w", err)`.
    ResolvePath(std::io::Error),
    /// Go: `fmt.Errorf("failed to evaluate symlinks: %w", err)`.
    EvalSymlinks(FsSymlinkError),
    /// Go: `fmt.Errorf("failed to resolve working directory: %w", err)`.
    ResolveWorkingDirectory(std::io::Error),
    /// Go: `fmt.Errorf("failed to evaluate symlinks for working directory: %w", err)`.
    EvalWorkingDirectorySymlinks(FsSymlinkError),
    /// Go: `fmt.Errorf("path %q escapes the working directory", userPath)`.
    EscapesWorkingDir(String),
}

impl fmt::Display for FsPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkingDirNotConfigured => {
                write!(f, "working directory is not configured")
            }
            Self::ResolvePath(e) => write!(f, "failed to resolve path: {e}"),
            Self::EvalSymlinks(e) => write!(f, "failed to evaluate symlinks: {e}"),
            Self::ResolveWorkingDirectory(e) => {
                write!(f, "failed to resolve working directory: {e}")
            }
            Self::EvalWorkingDirectorySymlinks(e) => {
                write!(f, "failed to evaluate symlinks for working directory: {e}")
            }
            Self::EscapesWorkingDir(p) => {
                write!(f, "path {p:?} escapes the working directory")
            }
        }
    }
}

impl std::error::Error for FsPathError {}

/// Go `FilesystemToolset.resolvePath` (filesystem.go): resolve against a
/// single root — the working directory itself.
pub fn resolve_path(user_path: &str, working_dir: &str) -> Result<String, FsPathError> {
    resolve_path_in_roots(user_path, working_dir, &[working_dir])
}

/// Go `resolvePathInRoots` (filesystem.go): resolve `user_path` (relative to
/// `working_dir` when not absolute), follow symlinks, and require the result
/// to land inside one of `roots` (also symlink-resolved). Empty roots are
/// skipped; an empty `working_dir` is an error.
pub fn resolve_path_in_roots(
    user_path: &str,
    working_dir: &str,
    roots: &[&str],
) -> Result<String, FsPathError> {
    if working_dir.is_empty() {
        return Err(FsPathError::WorkingDirNotConfigured);
    }

    let resolved = if is_abs(user_path) {
        clean(user_path)
    } else {
        join_paths(&[working_dir, user_path])
    };

    let abs_resolved = abs_path(&resolved).map_err(FsPathError::ResolvePath)?;

    // Resolve symlinks; for paths that don't exist yet (e.g. a new file being
    // created), walk up to the nearest existing ancestor.
    let real_resolved =
        eval_symlinks_allow_missing(&abs_resolved).map_err(FsPathError::EvalSymlinks)?;

    for root in roots {
        if root.is_empty() {
            continue;
        }
        let abs_root = abs_path(root).map_err(FsPathError::ResolveWorkingDirectory)?;
        let real_root =
            eval_symlinks(&abs_root).map_err(FsPathError::EvalWorkingDirectorySymlinks)?;
        if path_within_root(&real_resolved, &real_root) {
            return Ok(real_resolved);
        }
    }

    Err(FsPathError::EscapesWorkingDir(user_path.to_string()))
}

#[cfg(test)]
#[path = "filesystem_tests.rs"]
mod filesystem_tests;
