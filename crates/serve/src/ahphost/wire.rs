//! Port of `pkg/ahphost/internal/wire`: spells host values as the
//! protocol does — file: URIs for native paths, ISO 8601 timestamps,
//! whole UTF-8 sequences.
//!
//! The Go package ships no dedicated `*_test.go`; its behaviour is
//! exercised through the downstream slices (files, trust, terminals,
//! root server). The `#[cfg(test)]` module below adds port-agnostic
//! sanity tests for the trickier helpers (lexical `Clean`, partial-rune
//! trimming, symlink walking) — see `docs/port/serve-ahphost.md`.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use url::Url;

use crate::ahphost::types::{PathStyle, URI};

/// Go `wire.PathStyle`: posix everywhere except Windows.
pub fn path_style() -> PathStyle {
    if cfg!(windows) {
        PathStyle::WINDOWS
    } else {
        PathStyle::POSIX
    }
}

/// Go `wire.FileURI`: absolute native path → `file:` URI.
pub fn file_uri(path: &str) -> URI {
    // filepath.ToSlash: identity on unix, backslashes → slashes on
    // Windows.
    #[cfg(windows)]
    let slashed = path.replace('\\', "/");
    #[cfg(not(windows))]
    let slashed = path.to_string();
    // Windows drive paths become file:///C:/dir (Go prepends "/").
    let slashed = if slashed.starts_with('/') {
        slashed
    } else {
        format!("/{slashed}")
    };
    // url.URL{Scheme: "file", Path: p}.String() percent-encodes as
    // needed; the url crate does the same for absolute paths.
    Url::from_file_path(Path::new(&slashed))
        .map(|u| u.to_string())
        // Only reachable for paths the url crate refuses (e.g. empty);
        // Go would still emit file://<p> — stay faithful instead of
        // panicking.
        .unwrap_or_else(|_| format!("file://{slashed}"))
}

/// Go `wire.FilePath`: local `file:` URI → native absolute path.
pub fn file_path(uri: &str) -> Result<PathBuf, WireError> {
    // Go leaves u.Path empty for a "file:" URI whose remainder is
    // opaque ("file:relative") or whose authority has no path at all
    // ("file:", "file://"); Clean(".") then fails the absolute check.
    // The url crate normalizes those forms to "/", so they are rejected
    // here for Go parity.
    if uri.len() >= 5 && uri[..5].eq_ignore_ascii_case("file:") {
        let rest = &uri[5..];
        if !rest.starts_with('/') {
            return Err(WireError::NotAbsolutePath(uri.to_string()));
        }
        if let Some(after) = rest.strip_prefix("//") {
            if !after.contains('/') {
                return Err(WireError::NotAbsolutePath(uri.to_string()));
            }
        }
    }
    let parsed = Url::parse(uri).map_err(|_| WireError::NotLocalFileUri(uri.to_string()))?;
    // Go: u.Host != "" && u.Host != "localhost" → reject.
    let local_host = matches!(parsed.host_str(), None | Some("") | Some("localhost"));
    if parsed.scheme() != "file" || !local_host {
        return Err(WireError::NotLocalFileUri(uri.to_string()));
    }
    // to_file_path percent-decodes u.Path and builds the platform path
    // (Go: Clean(filepath.FromSlash(u.Path)); FromSlash is identity on
    // unix). Clean is lexical — ".." traversal is resolved here, before
    // the absolute check, exactly like Go.
    let decoded = parsed
        .to_file_path()
        .map_err(|_| WireError::NotLocalFileUri(uri.to_string()))?;
    let cleaned = clean_of(&decoded);
    if !cleaned.is_absolute() {
        return Err(WireError::NotAbsolutePath(uri.to_string()));
    }
    Ok(cleaned)
}

/// Go `wire.LocalDir`: `file:` URI naming an existing directory on this
/// host → native path.
pub fn local_dir(uri: &str) -> Result<PathBuf, WireError> {
    let p = file_path(uri)?;
    let meta = std::fs::metadata(&p).map_err(|e| WireError::LocalDirStat(uri.to_string(), e))?;
    if !meta.is_dir() {
        return Err(WireError::NotDirectory(uri.to_string()));
    }
    Ok(p)
}

/// Go `wire.Timestamp`: UTC ISO 8601 with exactly three fractional
/// digits (`2006-01-02T15:04:05.000Z07:00`). The host always converts
/// to UTC first, so the zone is always the literal `Z`.
pub fn timestamp<Tz: TimeZone>(t: DateTime<Tz>) -> String {
    t.with_timezone(&Utc)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// Go `wire.RealPath`: resolve the links of a native path as far as it
/// exists — a path still to create resolves through its existing
/// ancestors.
pub fn real_path(path: &str) -> PathBuf {
    real_path_of(Path::new(path))
}

/// Path-based form of [`real_path`] (the Go API is string-only; the
/// inner form avoids lossy conversions for non-UTF-8 paths).
pub fn real_path_of(path: &Path) -> PathBuf {
    let mut rest = PathBuf::new();
    let mut p = clean_of(path);
    loop {
        if let Ok(resolved) = std::fs::canonicalize(&p) {
            return if rest.as_os_str().is_empty() {
                resolved
            } else {
                clean_of(&resolved.join(&rest))
            };
        }
        let parent = go_dir(&p);
        // filepath.Dir(p) == p: at the root (or ".") — nothing left.
        if parent == p {
            return clean_of(path);
        }
        // rest = filepath.Join(filepath.Base(p), rest); Base is "."
        // for the empty/". " paths Rust's file_name reports as None.
        let base = p
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| OsString::from("."));
        rest = if rest.as_os_str().is_empty() {
            clean_of(Path::new(&base))
        } else {
            clean_of(&PathBuf::from(base).join(&rest))
        };
        p = parent;
    }
}

/// Go `wire.RealEntry`: resolve the links of the directories a path is
/// in, but not of its last element — what removing or renaming the path
/// acts on.
pub fn real_entry(path: &str) -> PathBuf {
    real_entry_of(Path::new(path))
}

/// Path-based form of [`real_entry`].
pub fn real_entry_of(path: &Path) -> PathBuf {
    let p = clean_of(path);
    let dir = real_path_of(&go_dir(&p));
    match p.file_name() {
        Some(name) => dir.join(name),
        // Root ("/"): Go's Join(RealPath("/"), "") = "/".
        None => dir,
    }
}

/// Go `filepath.Dir`: the parent element, `.` for a bare relative name,
/// the root for an absolute root.
fn go_dir(p: &Path) -> PathBuf {
    match p.parent() {
        Some(par) if !par.as_os_str().is_empty() => par.to_path_buf(),
        _ if p.is_absolute() => PathBuf::from("/"),
        _ => PathBuf::from("."),
    }
}

/// Go `filepath.Clean` (lexical): collapse `//`, drop `.`, resolve
/// `..` against real elements, keep a leading root, empty → `.`.
fn clean_of(path: &Path) -> PathBuf {
    let path_str = path.as_os_str();
    if path_str.is_empty() {
        return PathBuf::from(".");
    }
    let mut stack: Vec<OsString> = Vec::new();
    let mut rooted = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => {
                // Windows drive prefix: acts like the root marker.
                stack.push(prefix.as_os_str().to_os_string());
                rooted = true;
            }
            Component::RootDir => {
                stack.push(OsString::from("/"));
                rooted = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // Go: ".." pops a real element, stays against another
                // ".." (relative), and is dropped at the root
                // (Clean("/..") = "/").
                let at_root = rooted && stack.len() == 1;
                match stack.last() {
                    None => stack.push(OsString::from("..")),
                    Some(_) if at_root => {}
                    Some(top) if top.as_os_str() == ".." => {
                        stack.push(OsString::from(".."));
                    }
                    Some(_) => {
                        stack.pop();
                    }
                }
            }
            Component::Normal(name) => stack.push(name.to_os_string()),
        }
    }
    if stack.is_empty() {
        return PathBuf::from(".");
    }
    let mut out = PathBuf::new();
    for part in stack {
        out.push(part);
    }
    out
}

/// Go `utf8.UTFMax`.
const UTF8_MAX: usize = 4;

/// Go `utf8.RuneStart`: a byte that is not a UTF-8 continuation byte.
fn rune_start(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// Go `utf8.FullRune`: does `s` begin with a complete, valid encoding
/// of exactly one rune? Bytes after a complete first rune are ignored
/// (matching Go, which only decodes the leading rune).
fn full_rune(s: &[u8]) -> bool {
    let Some(&first) = s.first() else {
        return false;
    };
    let expect = if first < 0x80 {
        1
    } else if (0xC2..=0xDF).contains(&first) {
        2
    } else if (0xE0..=0xEF).contains(&first) {
        3
    } else if (0xF0..=0xF4).contains(&first) {
        4
    } else {
        // 0x80..=0xC1, 0xF5..=0xFF: never a valid start byte.
        return false;
    };
    if s.len() < expect {
        return false;
    }
    // Validate the leading rune only: overlong forms, surrogates and
    // out-of-range code points all fail, like Go's Decode.
    std::str::from_utf8(&s[..expect]).is_ok()
}

/// Go `wire.TrimPartialRune`: drop an incomplete UTF-8 sequence at the
/// end of data (e.g. a chunk boundary mid-rune).
pub fn trim_partial_rune(data: &[u8]) -> &[u8] {
    // Go: for i := 1; i < utf8.UTFMax && i <= len(data); i++
    let mut i = 1;
    while i < UTF8_MAX && i <= data.len() {
        let b = data[data.len() - i];
        if rune_start(b) {
            if !full_rune(&data[data.len() - i..]) {
                return &data[..data.len() - i];
            }
            break;
        }
        i += 1;
    }
    data
}

/// Go `wire.ErrNotRegular` — the message OpenRegular rejects with.
pub const ERR_NOT_REGULAR: &str = "not a regular file";

/// Errors of the `wire` helpers; messages mirror the Go originals.
#[derive(Debug)]
pub enum WireError {
    /// Go FilePath: `"%s is not a local file: URI"`.
    NotLocalFileUri(String),
    /// Go FilePath: `"%s is not an absolute path"`.
    NotAbsolutePath(String),
    /// Go LocalDir stat failure: `"%s: %w"`.
    LocalDirStat(String, std::io::Error),
    /// Go LocalDir: `"%s is not a directory"`.
    NotDirectory(String),
    /// Go OpenRegular: `fs.PathError{Op: "open", Err: ErrNotRegular}` —
    /// `"open %s: not a regular file"`.
    NotRegular(PathBuf),
    /// Bare stat/open failure from OpenRegular (Go returns it unwrapped).
    Io(PathBuf, std::io::Error),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotLocalFileUri(uri) => write!(f, "{uri} is not a local file: URI"),
            Self::NotAbsolutePath(uri) => write!(f, "{uri} is not an absolute path"),
            Self::LocalDirStat(uri, err) => write!(f, "{uri}: {err}"),
            Self::NotDirectory(uri) => write!(f, "{uri} is not a directory"),
            Self::NotRegular(path) => {
                write!(f, "open {}: {ERR_NOT_REGULAR}", path.display())
            }
            Self::Io(path, err) => write!(f, "{}: {err}", path.display()),
        }
    }
}

impl std::error::Error for WireError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::LocalDirStat(_, err) | Self::Io(_, err) => Some(err),
            _ => None,
        }
    }
}

/// Go `wire.OpenRegular`: open a regular file for reading. Opening
/// anything else — a FIFO without a writer, say — could block, so the
/// file type is checked first.
pub fn open_regular(path: &Path) -> Result<std::fs::File, WireError> {
    let meta =
        std::fs::metadata(path).map_err(|e| WireError::Io(path.to_path_buf(), e))?;
    if !meta.is_file() {
        return Err(WireError::NotRegular(path.to_path_buf()));
    }
    std::fs::File::open(path).map_err(|e| WireError::Io(path.to_path_buf(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port-agnostic additions (the Go wire package has no test file);
    // the helpers are exercised for real by the files/trust/terminals
    // slices downstream.

    #[test]
    fn path_style_is_posix_off_windows() {
        assert_eq!(
            path_style(),
            if cfg!(windows) {
                PathStyle::WINDOWS
            } else {
                PathStyle::POSIX
            }
        );
    }

    #[test]
    fn file_uri_round_trips_through_file_path() {
        let uri = file_uri("/work/dir one");
        assert!(uri.starts_with("file:///"), "got {uri}");
        assert_eq!(file_path(&uri).expect("file_path"), PathBuf::from("/work/dir one"));
    }

    #[test]
    fn file_uri_prepends_root_for_bare_paths() {
        // Go prepends "/" (Windows drive paths become file:///C:/dir).
        assert_eq!(file_uri("a/b"), "file:///a/b");
    }

    #[test]
    fn file_path_rejects_non_local_uris() {
        assert!(matches!(
            file_path("https://example.com/x"),
            Err(WireError::NotLocalFileUri(_))
        ));
        assert!(matches!(
            file_path("file://example.com/x"),
            Err(WireError::NotLocalFileUri(_))
        ));
        assert!(matches!(
            file_path("garbage%%%"),
            Err(WireError::NotLocalFileUri(_))
        ));
    }

    #[test]
    fn file_path_rejects_relative_results() {
        // Go leaves Path empty for these forms; Clean(".") is not
        // absolute (the url crate would normalize them to "/").
        assert!(matches!(
            file_path("file:"),
            Err(WireError::NotAbsolutePath(_))
        ));
        assert!(matches!(
            file_path("file:relative"),
            Err(WireError::NotAbsolutePath(_))
        ));
        assert!(matches!(
            file_path("file://"),
            Err(WireError::NotAbsolutePath(_))
        ));
        assert!(matches!(
            file_path("file://localhost"),
            Err(WireError::NotAbsolutePath(_))
        ));
        assert_eq!(
            file_path("file:///work/../work").expect("cleaned"),
            PathBuf::from("/work")
        );
    }

    #[test]
    fn file_path_accepts_localhost_host() {
        assert_eq!(
            file_path("file://localhost/work").expect("localhost"),
            PathBuf::from("/work")
        );
    }

    #[test]
    fn local_dir_accepts_directories_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let uri = file_uri(dir.path().to_str().expect("utf-8 path"));
        // FilePath does not resolve symlinks, so the unresolved tempdir
        // path comes back unchanged.
        assert_eq!(local_dir(&uri).expect("local_dir"), dir.path());

        let file = dir.path().join("f.txt");
        std::fs::write(&file, b"x").expect("write");
        let uri = file_uri(file.to_str().expect("utf-8 path"));
        assert!(matches!(local_dir(&uri), Err(WireError::NotDirectory(_))));
    }

    #[test]
    fn local_dir_reports_missing_as_stat_error() {
        let uri = file_uri("/definitely/not/a/real/dir");
        assert!(matches!(local_dir(&uri), Err(WireError::LocalDirStat(_, _))));
    }

    #[test]
    fn timestamp_is_utc_iso8601_with_millis() {
        let t =
            chrono::DateTime::parse_from_rfc3339("2024-03-04T05:06:07.5+02:00").expect("rfc3339");
        assert_eq!(timestamp(t), "2024-03-04T03:06:07.500Z");
    }

    #[test]
    fn clean_matches_filepath_clean() {
        assert_eq!(clean_of(Path::new("/a//b/")), PathBuf::from("/a/b"));
        assert_eq!(clean_of(Path::new("/a/../b")), PathBuf::from("/b"));
        assert_eq!(clean_of(Path::new("/..")), PathBuf::from("/"));
        assert_eq!(clean_of(Path::new("a/..")), PathBuf::from("."));
        assert_eq!(clean_of(Path::new("")), PathBuf::from("."));
        assert_eq!(clean_of(Path::new("./a/./b")), PathBuf::from("a/b"));
        assert_eq!(clean_of(Path::new("../..")), PathBuf::from("../.."));
    }

    #[test]
    fn real_path_resolves_existing_ancestors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().canonicalize().expect("canonicalize");
        // A path that does not exist yet resolves through its ancestors.
        let missing = real.join("sub").join("file.txt");
        assert_eq!(
            real_path_of(&missing),
            missing,
            "missing tail must survive ancestor resolution"
        );
        // real_entry resolves the directories but keeps the last element.
        assert_eq!(real_entry_of(&missing), missing);
    }

    #[test]
    #[cfg(unix)]
    fn real_path_follows_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().canonicalize().expect("canonicalize");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(real_path_of(&link.join("x")), real.join("x"));
        assert_eq!(real_path_of(&link), real);
    }

    #[test]
    fn trim_partial_rune_drops_incomplete_tail() {
        let hello = "héllo".as_bytes(); // ends with a full rune
        assert_eq!(trim_partial_rune(hello), hello);

        // [0xC3] alone: start byte with a missing continuation.
        assert!(trim_partial_rune(&[0xC3]).is_empty(), "lone start byte must trim");
        // Three bytes of a four-byte rune: whole tail is incomplete.
        let g_clef = "𝄞".as_bytes();
        assert!(trim_partial_rune(&g_clef[..3]).is_empty());
        assert!(trim_partial_rune(&g_clef[..2]).is_empty());
        // Complete four-byte rune plus ASCII tail: untouched.
        let data = "𝄞x".as_bytes();
        assert_eq!(trim_partial_rune(data), data);
        // Orphan continuation byte with no start within reach: untouched.
        let orphan = [0x80u8];
        assert_eq!(trim_partial_rune(&orphan), orphan.as_slice());
        // Invalid (overlong) lead: treated as incomplete, trimmed.
        assert_eq!(trim_partial_rune(&[0x61, 0xE0, 0x80]), &[0x61][..]);
    }

    #[test]
    fn open_regular_rejects_non_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("f.txt");
        std::fs::write(&file, b"x").expect("write");
        let mut opened = open_regular(&file).expect("open regular");
        let mut buf = [0u8; 1];
        use std::io::Read;
        opened.read_exact(&mut buf).expect("read");
        assert_eq!(buf, *b"x");

        let missing = dir.path().join("missing");
        assert!(matches!(open_regular(&missing), Err(WireError::Io(_, _))));
        // A directory is not a regular file.
        assert!(matches!(open_regular(dir.path()), Err(WireError::NotRegular(_))));
    }
}
