//! Port of docker-agent `pkg/workspacemedia/writer.go`.
//!
//! Deviations:
//! - Go confines every operation through `os.Root` (openat-based). Rust std
//!   has no rooted handle, so [`Root`] canonicalizes the workspace root and
//!   resolves each directory component itself, following symlinks only
//!   while they stay inside the root (absolute link targets count as
//!   escapes, like the crate's other `os.Root` emulations). The check and
//!   the later open are separate syscalls, so a directory swapped for an
//!   escaping symlink in between is not caught the way openat would.
//! - `mime.ExtensionsByType` also consults the OS mime database; this port
//!   only knows Go's builtin table ([`BUILTIN_MIME_TYPES`]), which already
//!   covers every type generated media uses.
//! - Go's sentinel errors become [`Error`] variants; `errors.Is` becomes
//!   [`Error::is_path_escape`] / [`Error::is_name_exhausted`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};

use rand::distributions::{Alphanumeric, DistString};

/// Go `ErrPathEscape` message.
pub const ERR_PATH_ESCAPE: &str = "path escapes the workspace or has invalid segments";

/// Go `ErrNameExhausted` message.
pub const ERR_NAME_EXHAUSTED: &str = "no free filename after exhausting collision suffixes";

/// Kernel symlink-chain limit; openat-based `os.Root` inherits it.
const MAX_SYMLINK_HOPS: usize = 40;

/// Errors returned by [`write`].
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Go `escapeError`: wraps `ErrPathEscape`. The requested path was
    /// absolute, contained "..", an empty/invalid/Windows-reserved segment,
    /// or resolved outside the workspace root through a symlinked parent.
    /// Callers can redirect refused targets to a safe workspace basename.
    #[error("{ERR_PATH_ESCAPE}: {requested:?}: {cause}")]
    PathEscape { requested: String, cause: String },
    /// Go `ErrNameExhausted`: every candidate name up to the attempt limit
    /// already exists.
    #[error("{ERR_NAME_EXHAUSTED}: {path:?} after {attempts} attempts")]
    NameExhausted { path: String, attempts: usize },
    /// Any other failure (unwritable directory, full disk, ...), with Go's
    /// `fmt.Errorf("<context>: %w", err)` context.
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
}

impl Error {
    /// Go `errors.Is(err, ErrPathEscape)`.
    pub fn is_path_escape(&self) -> bool {
        matches!(self, Error::PathEscape { .. })
    }

    /// Go `errors.Is(err, ErrNameExhausted)`.
    pub fn is_name_exhausted(&self) -> bool {
        matches!(self, Error::NameExhausted { .. })
    }

    /// The underlying OS error, if any (Go `errors.Is(err, fs.ErrX)`).
    pub fn io_error(&self) -> Option<&io::Error> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }

    fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }
}

/// Go `Result`: describes a completed write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteResult {
    /// Exact final path written, relative to the workspace root and
    /// slash-separated. Persist this verbatim.
    pub rel_path: String,
    /// The requested filename's extension conflicted with the MIME-derived
    /// one and was replaced; callers should surface a notice.
    /// `requested_extension` holds the original, with leading dot.
    pub extension_corrected: bool,
    pub requested_extension: String,
}

/// Go `maxNameAttempts`: bounds the dash-suffix collision retry so a
/// pathological directory cannot loop forever.
const MAX_NAME_ATTEMPTS: usize = 10000;

/// Go `Write`: stores `data` under `workspace_root` at `requested_path`,
/// sanitized and collision-avoided per the module contract, and returns the
/// exact workspace-relative path written. Prompt-directed subdirectories
/// are created as needed.
pub fn write(
    workspace_root: &str,
    requested_path: &str,
    data: &[u8],
    mime_type: &str,
) -> Result<WriteResult, Error> {
    write_from(workspace_root, requested_path, data, mime_type)
}

/// Go `write`: [`write`] over an arbitrary reader (tests inject failures).
pub(super) fn write_from(
    workspace_root: &str,
    requested_path: &str,
    r: impl Read,
    mime_type: &str,
) -> Result<WriteResult, Error> {
    let (dir, base, requested_ext) = split_requested_path(requested_path)?;
    let (ext, corrected) = final_extension(&requested_ext, mime_type);

    let root = Root::open(workspace_root).map_err(|e| Error::io("open workspace root", e))?;

    if !dir.is_empty() {
        root.mkdir_all(&dir, requested_path)?;
    }

    let rel = claim_and_publish(&root, &dir, &base, &ext, r, MAX_NAME_ATTEMPTS)?;
    let mut res = WriteResult {
        rel_path: rel,
        ..Default::default()
    };
    if corrected {
        res.extension_corrected = true;
        res.requested_extension = requested_ext;
    }
    Ok(res)
}

/// Go `os.Root` stand-in: a canonical workspace root plus rooted directory
/// resolution. See the module deviation note.
pub(super) struct Root {
    path: PathBuf,
}

fn not_a_directory() -> io::Error {
    io::Error::other("not a directory")
}

/// Go's `os.Root` escape message ("path escapes from parent").
fn escapes_from_parent() -> io::Error {
    io::Error::other("path escapes from parent")
}

impl Root {
    /// Go `os.OpenRoot`.
    pub(super) fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let path = fs::canonicalize(dir)?;
        if !fs::metadata(&path)?.is_dir() {
            return Err(not_a_directory());
        }
        Ok(Self { path })
    }

    /// Follows `p` while it is a symlink, failing when the chain leaves the
    /// root. Returns the resolved (existing or missing) path.
    fn follow(&self, mut p: PathBuf) -> io::Result<PathBuf> {
        let mut hops = 0;
        while let Ok(meta) = fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() {
                break;
            }
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return Err(io::Error::other("too many levels of symbolic links"));
            }
            let target = fs::read_link(&p)?;
            if target.is_absolute() {
                return Err(escapes_from_parent());
            }
            let parent = p.parent().unwrap_or(&self.path).to_path_buf();
            let joined = parent.join(&target);
            // Canonicalize what exists so relative ".." targets are judged
            // by where they really land.
            p = match fs::canonicalize(&joined) {
                Ok(c) => c,
                Err(_) => joined,
            };
            if !p.starts_with(&self.path) {
                return Err(escapes_from_parent());
            }
        }
        Ok(p)
    }

    /// Resolves an existing slash-separated directory `dir` inside the root.
    fn resolve_dir(&self, dir: &str) -> io::Result<PathBuf> {
        let mut cur = self.path.clone();
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            cur = self.follow(cur.join(seg))?;
            if !fs::metadata(&cur)?.is_dir() {
                return Err(not_a_directory());
            }
        }
        Ok(cur)
    }

    /// Go `root.MkdirAll(dir, 0o755)` with the escape classification `write`
    /// applies to its result.
    fn mkdir_all(&self, dir: &str, requested: &str) -> Result<(), Error> {
        let classify = |e: io::Error| {
            if is_path_escape(&e) {
                escape_error(requested, e)
            } else {
                Error::io(format!("create directory {dir:?}"), e)
            }
        };
        let mut cur = self.path.clone();
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            let next = self.follow(cur.join(seg)).map_err(classify)?;
            match fs::metadata(&next) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(classify(not_a_directory())),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if let Err(e) = create_dir(&next) {
                        if e.kind() != io::ErrorKind::AlreadyExists {
                            return Err(classify(e));
                        }
                    }
                }
                Err(e) => return Err(classify(e)),
            }
            cur = next;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn create_dir(p: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o755).create(p)
}

#[cfg(not(unix))]
fn create_dir(p: &Path) -> io::Result<()> {
    fs::create_dir(p)
}

/// Go `claimAndPublish`: links a fully written sibling temp into the first
/// free candidate. Hard-link creation is the no-replace boundary: unlike
/// rename, it cannot replace a destination created between collision
/// checks.
pub(super) fn claim_and_publish(
    root: &Root,
    dir: &str,
    base: &str,
    ext: &str,
    r: impl Read,
    max_attempts: usize,
) -> Result<String, Error> {
    let tmp = write_temp(root, dir, r)?;
    // Go `defer root.Remove(tmp)`.
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let tmp = RemoveOnDrop(tmp);
    let dir_path = tmp
        .0
        .parent()
        .expect("temp lives in a directory")
        .to_path_buf();

    for n in 0..max_attempts {
        let name = if n > 0 {
            format!("{base}-{n}{ext}")
        } else {
            format!("{base}{ext}")
        };
        let rel = path_join(dir, &name);
        match fs::hard_link(&tmp.0, dir_path.join(&name)) {
            Ok(()) => return Ok(rel),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) if is_path_escape(&e) => return Err(escape_error(&rel, e)),
            Err(e) => {
                return Err(Error::io(
                    format!("publish {rel:?} with atomic no-replace hard link"),
                    e,
                ))
            }
        }
    }
    Err(Error::NameExhausted {
        path: path_join(dir, &format!("{base}{ext}")),
        attempts: max_attempts,
    })
}

fn write_temp(root: &Root, dir: &str, mut r: impl Read) -> Result<PathBuf, Error> {
    let (tmp, mut f) = create_temp(root, dir)?;
    let result = (|| {
        io::copy(&mut r, &mut f).map_err(|e| Error::io(format!("write {tmp:?}"), e))?;
        // Publication must not expose bytes that have not reached stable
        // storage.
        f.sync_all()
            .map_err(|e| Error::io(format!("flush {tmp:?}"), e))?;
        f.flush()
            .map_err(|e| Error::io(format!("close {tmp:?}"), e))
    })();
    drop(f);
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// Go `createTemp`: `os.CreateTemp` confined to the root. The random name
/// never collides in practice; the small retry is only for completeness.
fn create_temp(root: &Root, dir: &str) -> Result<(PathBuf, File), Error> {
    let dir_path = root.resolve_dir(dir).map_err(|e| {
        if is_path_escape(&e) {
            escape_error(&path_join(dir, ".media-*.tmp"), e)
        } else {
            Error::io("create temp file", e)
        }
    })?;
    for _ in 0..3 {
        let name = format!(
            ".media-{}.tmp",
            Alphanumeric.sample_string(&mut rand::thread_rng(), 26)
        );
        let p = dir_path.join(name);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o644);
        }
        match opts.open(&p) {
            Ok(f) => return Ok((p, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(Error::io("create temp file", e)),
        }
    }
    Err(Error::io(
        "create temp file",
        io::Error::other("name collisions"),
    ))
}

/// Go `path.Join` for already-clean, slash-separated segments.
fn path_join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// Go `splitRequestedPath`: validates and sanitizes the requested path,
/// returning the slash-joined parent directory (possibly ""), the filename
/// without extension, and the requested extension (with leading dot,
/// possibly "").
pub(super) fn split_requested_path(requested: &str) -> Result<(String, String, String), Error> {
    if is_absolute_path(requested) {
        return Err(escape_error(requested, "absolute path"));
    }
    let mut cleaned: Vec<String> = Vec::new();
    for seg in super::classify::split_path_segments(requested) {
        match seg {
            "." => continue,
            ".." => return Err(escape_error(requested, r#"".." segment"#)),
            _ => {}
        }
        let s = sanitize_segment(seg);
        if s.is_empty() {
            return Err(escape_error(requested, format!("invalid segment {seg:?}")));
        }
        if is_reserved_name(&s) {
            return Err(escape_error(requested, format!("reserved name {s:?}")));
        }
        cleaned.push(s);
    }
    let Some(last) = cleaned.pop() else {
        return Err(escape_error(requested, "empty path"));
    };

    let dir = cleaned.join("/");
    let mut ext = path_ext(&last).to_string();
    if ext == last {
        // Dotfile-style name (".name"): the whole segment is the base.
        ext.clear();
    }
    let base = last[..last.len() - ext.len()].to_string();
    // Re-trim: stripping the extension can expose trailing dots/spaces
    // ("photo..png" -> "photo."), which Windows silently drops.
    let base = base.trim_end_matches(['.', ' ']).to_string();
    if base.is_empty() {
        return Err(escape_error(requested, "empty filename"));
    }
    Ok((dir, base, ext))
}

/// Go `path.Ext`: the suffix from the final '.' of the last element.
fn path_ext(p: &str) -> &str {
    let last = p.rsplit('/').next().unwrap_or(p);
    match last.rfind('.') {
        Some(i) => &last[i..],
        None => "",
    }
}

/// Go `isAbsolutePath`: detects rooted paths without `filepath.IsAbs`,
/// which only recognizes drive-letter paths when compiled for Windows.
pub(super) fn is_absolute_path(p: &str) -> bool {
    if p.starts_with('/') || p.starts_with('\\') {
        return true;
    }
    let b = p.as_bytes();
    b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()
}

/// Go `sanitizeSegment`: replaces characters unrepresentable in Windows
/// file names (and control characters) with '-', and trims trailing dots
/// and spaces, which Windows silently strips (that would break the "exact
/// final path" contract).
fn sanitize_segment(seg: &str) -> String {
    let s: String = seg
        .chars()
        .map(|r| {
            if (r as u32) < 0x20 || "<>:\"|?*".contains(r) {
                '-'
            } else {
                r
            }
        })
        .collect();
    s.trim_end_matches(['.', ' '])
        .trim_start_matches(' ')
        .to_string()
}

/// Go `windowsReservedNames`: device names Windows refuses as file names,
/// with or without an extension. Rejected on every platform so a generated
/// tree stays usable on Windows checkouts.
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_reserved_name(segment: &str) -> bool {
    let name = segment.split('.').next().unwrap_or(segment);
    WINDOWS_RESERVED_NAMES.contains(&name.to_uppercase().as_str())
}

/// Go `finalExtension`: the MIME-derived extension when the type is known,
/// otherwise the requested one (".bin" when neither exists). `corrected` is
/// true only when a requested extension conflicted with the MIME type and
/// was replaced.
fn final_extension(requested_ext: &str, mime_type: &str) -> (String, bool) {
    let mime_type = parse_media_type(mime_type).unwrap_or_else(|| mime_type.to_string());
    let actual = extension_for_mime(&mime_type);
    if actual.is_empty() {
        if requested_ext.is_empty() {
            return (".bin".to_string(), false);
        }
        return (requested_ext.to_string(), false);
    }
    if requested_ext.is_empty() {
        return (actual, false);
    }
    if extension_matches_mime(requested_ext, &mime_type, &actual) {
        return (requested_ext.to_string(), false);
    }
    (actual, true)
}

/// Go `knownExtensions`: pinned extensions for MIME types generated media
/// commonly uses (the system mime database can be surprising, e.g. ".jfif"
/// for image/jpeg).
fn known_extension(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "image/png" => Some(".png"),
        "image/jpeg" => Some(".jpg"),
        "image/webp" => Some(".webp"),
        "image/gif" => Some(".gif"),
        _ => None,
    }
}

/// Go `mime` package's builtin extension table (`builtinTypesLower`).
const BUILTIN_MIME_TYPES: &[(&str, &str)] = &[
    (".avif", "image/avif"),
    (".css", "text/css; charset=utf-8"),
    (".gif", "image/gif"),
    (".htm", "text/html; charset=utf-8"),
    (".html", "text/html; charset=utf-8"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".js", "text/javascript; charset=utf-8"),
    (".json", "application/json"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".pdf", "application/pdf"),
    (".png", "image/png"),
    (".svg", "image/svg+xml"),
    (".wasm", "application/wasm"),
    (".webp", "image/webp"),
    (".xml", "text/xml; charset=utf-8"),
];

/// Go `mime.ExtensionsByType` over [`BUILTIN_MIME_TYPES`]: sorted
/// extensions for the bare media type, `None` when it does not parse.
fn extensions_by_type(typ: &str) -> Option<Vec<&'static str>> {
    let just_type = parse_media_type(typ)?;
    let mut exts: Vec<&'static str> = BUILTIN_MIME_TYPES
        .iter()
        .filter(|(_, t)| t.split(';').next().unwrap_or(t) == just_type)
        .map(|(e, _)| *e)
        .collect();
    exts.sort_unstable();
    Some(exts)
}

/// Go `mime.ParseMediaType` (media type only): the lowercased bare
/// `type/subtype`, `None` when the value or its parameters are malformed.
fn parse_media_type(v: &str) -> Option<String> {
    let mut parts = v.split(';');
    let media = parts.next().unwrap_or("").trim();
    let is_token = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_graphic() && !"()<>@,;:\\\"/[]?=".contains(c))
    };
    let (typ, sub) = media.split_once('/')?;
    if !is_token(typ) || !is_token(sub) {
        return None;
    }
    for p in parts {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let (k, _) = p.split_once('=')?;
        if !is_token(k.trim()) {
            return None;
        }
    }
    Some(media.to_ascii_lowercase())
}

/// Go `extensionForMIME`: a normalized MIME type's extension (with leading
/// dot), or "" when the type is empty or unknown.
fn extension_for_mime(mime_type: &str) -> String {
    if let Some(ext) = known_extension(mime_type) {
        return ext.to_string();
    }
    if mime_type.is_empty() {
        return String::new();
    }
    match extensions_by_type(mime_type) {
        Some(exts) if !exts.is_empty() => exts[0].to_string(),
        _ => String::new(),
    }
}

/// Go `extensionMatchesMIME`: whether `requested_ext` is an acceptable
/// spelling for `mime_type` (e.g. ".jpeg" for image/jpeg), so valid variants
/// are kept as requested instead of being noisily "corrected".
fn extension_matches_mime(requested_ext: &str, mime_type: &str, actual: &str) -> bool {
    let req = requested_ext.to_lowercase();
    if req == actual {
        return true;
    }
    extensions_by_type(mime_type).is_some_and(|exts| exts.contains(&req.as_str()))
}

fn escape_error(requested: &str, cause: impl std::fmt::Display) -> Error {
    Error::PathEscape {
        requested: requested.to_string(),
        cause: cause.to_string(),
    }
}

/// Go `isPathEscape`: whether an I/O error is the rooted resolver refusing
/// a path that resolves outside its root via a symlink (the one escape
/// vector the lexical checks cannot see).
fn is_path_escape(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::Other && e.to_string() == "path escapes from parent"
}
