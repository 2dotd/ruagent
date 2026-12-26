//! Port of `pkg/worktree/include.go` (+ `include_unix.go`,
//! `include_other.go`): after `git worktree add` creates the checkout, copy
//! the files matched by `.worktreeinclude` from the user's working directory
//! into the new worktree — git never carries untracked or ignored files
//! (.env, local config) over, so this restores them, with symlink, nested-
//! repository, and unsafe-path defenses.
//!
//! Git plumbing uses NUL delimiters to preserve arbitrary names. File I/O
//! is synchronous (mirroring Go's os calls); the git probes are the only
//! awaits.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use ruagent_core::context::Context;
use ruagent_support::fsx::{AgentsIgnoreMatcher, AGENTS_IGNORE_FILE};
use ruagent_support::paths::clean;

use super::{git_run, Error, GitRun};

const WORKTREE_INCLUDE: &str = ".worktreeinclude";
pub(super) const MAX_INCLUDE_WARNINGS: usize = 20;
pub(super) const MAX_INCLUDE_WARNING_BYTES: usize = 512;
pub(super) const MAX_DESTINATION_CHECKS: usize = 64;

/// Go `checkDestinationPaths` takes the ignore-check function as a parameter
/// (only ever `checkIgnoredPaths`); the port keeps that seam as a trait
/// object so the include tests can inject counting or failing checks 1:1
/// (Go: the `check` func value). The boxed future borrows the check,
/// context, dir, and the NUL-separated paths for the duration of the call.
pub(super) type CheckFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<HashMap<String, bool>, Error>> + Send + 'a>,
>;

pub(super) trait IgnoreCheck {
    fn check<'a>(&'a self, ctx: &'a Context, dir: &'a Path, paths: &'a [u8]) -> CheckFuture<'a>;
}

/// Production check: Go `checkIgnoredPaths`.
pub(super) struct IgnoredPathsCheck;

impl IgnoreCheck for IgnoredPathsCheck {
    fn check<'a>(&'a self, ctx: &'a Context, dir: &'a Path, paths: &'a [u8]) -> CheckFuture<'a> {
        Box::pin(async move { check_ignored_paths(ctx, dir, paths).await })
    }
}

/// Go `includeWarnings`: collects copy warnings under a fixed budget.
pub(super) struct IncludeWarnings {
    pub(super) entries: Vec<String>,
    omitted: usize,
    pub(super) protected: usize,
    pub(super) cancelled: String,
    pub(super) check_limit: String,
}

impl IncludeWarnings {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
            omitted: 0,
            protected: 0,
            cancelled: String::new(),
            check_limit: String::new(),
        }
    }

    /// Go `add`: count messages beyond the budget (3 slots are reserved for
    /// the summary lines `result` appends).
    pub(super) fn add(&mut self, message: String) {
        if self.entries.len() >= MAX_INCLUDE_WARNINGS - 3 {
            self.omitted += 1;
            return;
        }
        self.entries.push(truncate_include_warning(&message));
    }

    /// Go's `warn` closure: prefix the worktree-include label and produce
    /// the final result.
    fn warn(&mut self, detail: impl std::fmt::Display) -> Vec<String> {
        self.add(format!("{WORKTREE_INCLUDE}: {detail}"));
        self.result()
    }

    /// Go's `cancelled` closure: record the cancellation and report whether
    /// the context is done.
    fn note_cancelled(&mut self, ctx: &Context) -> bool {
        if ctx.is_cancelled() {
            self.cancelled = format!(
                "{WORKTREE_INCLUDE}: copying cancelled: {}",
                Error::Cancelled
            );
            return true;
        }
        false
    }

    /// Go `result`: append the summary lines (protected / cancelled /
    /// check-limit / omitted) within the entry budget.
    pub(super) fn result(&mut self) -> Vec<String> {
        if !self.check_limit.is_empty() && self.entries.len() == MAX_INCLUDE_WARNINGS - 3 {
            self.entries.pop();
            self.omitted += 1;
        }
        if self.protected == 1 {
            self.entries.push(format!(
                "{WORKTREE_INCLUDE}: skipped a file protected by {AGENTS_IGNORE_FILE}"
            ));
        } else if self.protected > 1 {
            self.entries.push(format!(
                "{WORKTREE_INCLUDE}: skipped {} files protected by {AGENTS_IGNORE_FILE}",
                self.protected
            ));
        }
        if !self.cancelled.is_empty() {
            self.entries.push(self.cancelled.clone());
        }
        if !self.check_limit.is_empty() {
            self.entries
                .push(truncate_include_warning(&self.check_limit));
        }
        if self.omitted > 0 {
            self.entries.push(format!(
                "{WORKTREE_INCLUDE}: {} additional warnings omitted",
                self.omitted
            ));
        }
        self.entries.clone()
    }
}

/// Go `truncateIncludeWarning`: cap a warning at 512 bytes, cutting back to
/// a UTF-8 boundary and appending "...".
fn truncate_include_warning(message: &str) -> String {
    if message.len() <= MAX_INCLUDE_WARNING_BYTES {
        return message.to_owned();
    }
    let mut end = MAX_INCLUDE_WARNING_BYTES - 3;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = message[..end].to_owned();
    out.push_str("...");
    out
}

/// Go `filepath.IsLocal` (unix): a relative path that stays local after
/// Clean — rejects empty, absolute, and anything escaping upward (".." or
/// a "../…" prefix once cleaned).
#[cfg(not(windows))]
fn is_local(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') {
        return false;
    }
    let has_dots = path.split('/').any(|part| part == "." || part == "..");
    let cleaned = if has_dots {
        clean(Path::new(path)).to_string_lossy().into_owned()
    } else {
        path.to_owned()
    };
    !(cleaned == ".." || cleaned.starts_with("../"))
}

/// Go `filepath.IsLocal` (windows): rejects rooted paths, any colon,
/// reserved device names, and upward escapes. Deviation: Go consults
/// `RtlIsDosDeviceName_U` for "reserved name + extension" (e.g. "CON.txt");
/// this port treats those as non-reserved, which matches Windows 11+
/// semantics anyway.
#[cfg(windows)]
fn is_local(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if path.contains(':') {
        return false;
    }
    let mut has_dots = false;
    for part in path.split(['/', '\\']) {
        if part == "." || part == ".." {
            has_dots = true;
        }
        if is_reserved_name(part) {
            return false;
        }
    }
    let cleaned = if has_dots {
        clean(Path::new(path)).to_string_lossy().into_owned()
    } else {
        path.to_owned()
    };
    !(cleaned == ".." || cleaned.starts_with("..\\") || cleaned.starts_with("../"))
}

/// Go `isReservedName` (windows): device names may carry arbitrary trailing
/// characters after a dot or colon.
#[cfg(windows)]
fn is_reserved_name(name: &str) -> bool {
    let cut = name.find([':', '.']).unwrap_or(name.len());
    let mut base = &name[..cut];
    // Trailing spaces in the last path element are ignored.
    while base.ends_with(' ') {
        base = &base[..base.len() - 1];
    }
    if !is_reserved_base_name(base) {
        return false;
    }
    if base.len() == name.len() {
        return true;
    }
    // Go additionally asks the OS (RtlIsDosDeviceName_U) whether
    // "reserved<sep>extension" is still reserved; see the is_local note.
    false
}

/// Go `isReservedBaseName` (windows): CON/PRN/AUX/NUL, COM1-9/LPT1-9 (ASCII
/// digits or superscripts), CONIN$/CONOUT$.
#[cfg(windows)]
fn is_reserved_base_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if name.len() == 3 {
        return matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL");
    }
    if name.len() >= 4 && (upper.starts_with("COM") || upper.starts_with("LPT")) {
        let rest = &name[3..];
        if name.len() == 4 {
            let b = rest.as_bytes()[0];
            return b'1' <= b && b <= b'9';
        }
        return matches!(rest, "\u{00b2}" | "\u{00b3}" | "\u{00b9}");
    }
    if name.len() == 6 && upper == "CONIN$" {
        return true;
    }
    if name.len() == 7 && upper == "CONOUT$" {
        return true;
    }
    false
}

/// Go `filepath.FromSlash`: on Windows convert '/' to the native separator.
/// Deviation: names are UTF-8-lossy (Go strings hold arbitrary bytes);
/// non-UTF-8 file names round-trip through replacement characters.
fn from_slash(name: &[u8]) -> String {
    let s = String::from_utf8_lossy(name).into_owned();
    #[cfg(windows)]
    let s = s.replace('/', "\\");
    s
}

/// Go `filepath.Base` for a relative path: the last element after the native
/// separators (git emits '/' paths; from_slash native-ises them). Deviation:
/// Go strings hold arbitrary bytes; names round-trip UTF-8-lossy.
fn base_name(rel: &str) -> &str {
    #[cfg(unix)]
    let seps = ['/'];
    #[cfg(windows)]
    let seps = ['/', '\\'];
    let trimmed = rel.trim_end_matches(seps);
    if trimmed.is_empty() {
        // Go Base returns "/"; only reachable for all-separator input,
        // which the callers' is_local checks already rejected.
        return rel;
    }
    match trimmed.rfind(seps) {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// Go `gitBytes`' failure message: `git <subcommand>: <err>: <stderr>`,
/// where <err> is "exit status N" ("signal: …" when signalled) and <stderr>
/// is appended only when non-empty — Go checks `stderr.Len() > 0` (raw, not
/// trimmed) but trims when rendering.
fn command_error(subcommand: &str, run: &GitRun) -> Error {
    let base = match (run.code, run.signal) {
        (Some(code), _) => format!("exit status {code}"),
        (None, Some(sig)) => format!("signal: {sig}"),
        (None, None) => "exit status unknown".to_owned(),
    };
    if run.stderr.is_empty() {
        Error::Git(format!("git {subcommand}: {base}"))
    } else {
        Error::Git(format!("git {subcommand}: {}: {}", base, run.stderr.trim()))
    }
}

/// Go `checkIgnoredPaths`: which of the NUL-separated `paths` git reports as
/// ignored in `dir`. Exit status 1 ("nothing ignored") is success with an
/// empty set — gitBytes discards stdout on any error, so exit 1 yields none.
pub(super) async fn check_ignored_paths(
    ctx: &Context,
    dir: &Path,
    paths: &[u8],
) -> Result<HashMap<String, bool>, Error> {
    let mut input: Vec<u8> = Vec::new();
    for name in paths.split(|b| *b == 0) {
        if !name.is_empty() {
            // A leading colon would otherwise have Git pathspec-magic
            // semantics.
            input.extend_from_slice(b"./");
            input.extend_from_slice(name);
            input.push(0);
        }
    }
    let run = git_run(ctx, dir, &["check-ignore", "-z", "--stdin"], Some(&input)).await?;
    if run.code != Some(0) && run.code != Some(1) {
        return Err(command_error("check-ignore", &run));
    }
    let mut ignored = HashMap::new();
    if run.code == Some(0) {
        for name in run.stdout.split(|b| *b == 0) {
            if let Some(trimmed) = name.strip_prefix(b"./".as_slice()) {
                ignored.insert(String::from_utf8_lossy(trimmed).into_owned(), true);
            }
        }
    }
    Ok(ignored)
}

/// Go `checkDestinationPaths`: check large NUL-separated path lists against
/// `dir` in bounded batches (at most `MAX_DESTINATION_CHECKS` git calls).
/// Failing batches are bisected; a single-name batch that still fails is
/// marked `failed`. The first failing batch first inspects each name's
/// destination ancestors for symlinks / non-directories. Go takes the check
/// function as a parameter (only ever `checkIgnoredPaths`); the port keeps
/// that seam as [`IgnoreCheck`] so the tests inject fakes 1:1.
pub(super) async fn check_destination_paths(
    ctx: &Context,
    dir: &Path,
    paths: &[u8],
    check: &(dyn IgnoreCheck + Sync),
    warnings: &mut IncludeWarnings,
) -> (HashSet<String>, HashSet<String>) {
    let mut ignored: HashSet<String> = HashSet::new();
    let mut failed: HashSet<String> = HashSet::new();
    if paths.is_empty() {
        return (ignored, failed);
    }

    struct PendingBatch {
        names: Vec<Vec<u8>>,
        err: Option<String>,
    }

    // Go: bytes.Split(bytes.TrimSuffix(paths, NUL), NUL)
    let trimmed = paths.strip_suffix(&[0u8][..]).unwrap_or(paths);
    let names: Vec<Vec<u8>> = trimmed.split(|b| *b == 0).map(|n| n.to_vec()).collect();
    let mut queue: VecDeque<PendingBatch> = VecDeque::from(vec![PendingBatch { names, err: None }]);

    let mut calls = 0usize;
    let mut inspect_ancestors = true;
    while !queue.is_empty() && calls < MAX_DESTINATION_CHECKS && !ctx.is_cancelled() {
        let batch = queue.pop_front().expect("loop guard");
        let mut input: Vec<u8> = Vec::new();
        for n in &batch.names {
            input.extend_from_slice(n);
            input.push(0);
        }
        calls += 1;
        let checked = check.check(ctx, dir, &input).await;
        if ctx.is_cancelled() {
            return (ignored, failed);
        }
        match checked {
            Ok(map) => {
                // Go merges only the true-valued entries.
                for (name, is_ignored) in map {
                    if is_ignored {
                        ignored.insert(name);
                    }
                }
                continue;
            }
            Err(err) => {
                if batch.names.len() == 1 {
                    let name = String::from_utf8_lossy(&batch.names[0]).into_owned();
                    warnings.add(format!(
                        "{WORKTREE_INCLUDE}: {name:?}: checking destination ignore rules: {err}"
                    ));
                    failed.insert(name);
                    continue;
                }
                if inspect_ancestors {
                    inspect_ancestors = false;
                    if let Ok(root) = Dir::open_ambient_dir(dir, cap_std::ambient_authority()) {
                        let mut ancestors: HashMap<String, Option<String>> = HashMap::new();
                        let mut remaining: Vec<Vec<u8>> = Vec::new();
                        for name in &batch.names {
                            if ctx.is_cancelled() {
                                return (ignored, failed);
                            }
                            let name_str = String::from_utf8_lossy(name).into_owned();
                            let rel = from_slash(name);
                            match destination_ancestor_error(&root, &rel, &mut ancestors) {
                                Some(ancestor_err) => {
                                    warnings.add(format!(
                                        "{WORKTREE_INCLUDE}: {name_str:?}: checking destination ignore rules: {ancestor_err}"
                                    ));
                                    failed.insert(name_str);
                                }
                                None => remaining.push(name.clone()),
                            }
                        }
                        if remaining.len() != batch.names.len() {
                            if !remaining.is_empty() {
                                queue.push_back(PendingBatch {
                                    names: remaining,
                                    err: Some(err.to_string()),
                                });
                            }
                            continue;
                        }
                    }
                }
                let mid = batch.names.len() / 2;
                queue.push_back(PendingBatch {
                    names: batch.names[..mid].to_vec(),
                    err: Some(err.to_string()),
                });
                queue.push_back(PendingBatch {
                    names: batch.names[mid..].to_vec(),
                    err: Some(err.to_string()),
                });
            }
        }
    }
    if !queue.is_empty() && !ctx.is_cancelled() {
        let mut skipped = 0usize;
        for batch in &queue {
            for name in &batch.names {
                failed.insert(String::from_utf8_lossy(name).into_owned());
                skipped += 1;
            }
        }
        let err_text = queue[0].err.as_deref().unwrap_or("<nil>");
        warnings.check_limit = format!(
            "{WORKTREE_INCLUDE}: destination ignore check limit reached; {skipped} files skipped without verification: {err_text}"
        );
    }
    (ignored, failed)
}

/// Go `destinationAncestorError`: the first ancestor of `name` (relative to
/// `root`) that is not a real directory; a missing ancestor is fine (the
/// batch will create it) and is not cached.
fn destination_ancestor_error(
    root: &Dir,
    name: &str,
    cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    #[cfg(unix)]
    let separator = '/';
    #[cfg(windows)]
    let separator = '\\';
    let parts: Vec<&str> = name.split(separator).collect();
    let mut parent = ".".to_owned();
    for part in &parts[..parts.len() - 1] {
        parent = clean(Path::new(&parent).join(part))
            .to_string_lossy()
            .into_owned();
        match cache.get(&parent) {
            Some(Some(err)) => return Some(err.clone()),
            Some(None) => continue,
            None => {
                let outcome = match root.symlink_metadata(&parent) {
                    Ok(info) => {
                        if !info.is_dir() || info.file_type().is_symlink() {
                            Some(format!("directory {parent:?} is not a real directory"))
                        } else {
                            None
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        // Go returns nil here without caching.
                        return None;
                    }
                    Err(e) => Some(e.to_string()),
                };
                cache.insert(parent.clone(), outcome.clone());
                if outcome.is_some() {
                    return outcome;
                }
            }
        }
    }
    None
}

/// Go `parentTraverse`: the accumulated "other-execute" permission bits of
/// every ancestor of `path` (after symlink resolution) up to the filesystem
/// root.
fn parent_traverse(path: &Path) -> io::Result<u32> {
    // Go: EvalSymlinks then Abs — canonicalize already yields an absolute
    // path, and a failed EvalSymlinks is an error here too.
    let resolved = std::fs::canonicalize(path)?;
    let mut traverse = 0o011u32;
    // Go's first step is filepath.Dir(path); for the filesystem root that
    // is the root itself.
    let mut current: PathBuf = resolved
        .parent()
        .map_or_else(|| resolved.clone(), Path::to_path_buf);
    loop {
        let info = std::fs::metadata(&current)?;
        traverse &= std_perm_bits(&info) & 0o011;
        match current.parent() {
            Some(p) if p != current => current = p.to_path_buf(),
            _ => break,
        }
    }
    Ok(traverse)
}

/// Permission bits (Go `Mode().Perm()`) of a cap-std Metadata.
#[cfg(unix)]
fn perm_bits(meta: &cap_std::fs::Metadata) -> u32 {
    use cap_std::fs::MetadataExt as _;
    meta.mode() & 0o777
}

/// Permission bits (Go `Mode().Perm()`) of a std Metadata.
#[cfg(unix)]
fn std_perm_bits(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt as _;
    meta.mode() & 0o777
}

/// Deviation (documented): Go's Windows FileMode.Perm() reflects the
/// read-only attribute; cap-std exposes only that bit, so approximate it.
#[cfg(not(unix))]
fn perm_bits(meta: &cap_std::fs::Metadata) -> u32 {
    if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

/// Deviation (documented): see `perm_bits`.
#[cfg(not(unix))]
fn std_perm_bits(meta: &std::fs::Metadata) -> u32 {
    if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

/// Go `os.SameFile`: the same underlying file. Unix compares device+inode;
/// other platforms lack the identity hook here (deviation: assume same, so
/// the TOCTOU check degrades to a type check only).
#[cfg(unix)]
fn same_file(a: &cap_std::fs::Metadata, b: &cap_std::fs::Metadata) -> bool {
    use cap_std::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Deviation (documented): see `same_file`.
#[cfg(not(unix))]
fn same_file(_a: &cap_std::fs::Metadata, _b: &cap_std::fs::Metadata) -> bool {
    true
}

/// Go `openDirectory`: walk `parts` from `root`, opening each component as
/// a real directory (rejecting symlinks and non-directories), creating
/// missing ones with mode 0700 when `create`, and returning the accumulated
/// "other" traverse permission bits (Go: the 0o011 mask).
fn open_directory(root: &Dir, parts: &[&str], create: bool) -> io::Result<(Dir, u32)> {
    let mut current = root.open_dir(".")?;
    let info = current.dir_metadata()?;
    let mut traverse = perm_bits(&info) & 0o011;
    for part in parts {
        let part_info = match current.symlink_metadata(part) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                let mut builder = DirBuilder::new();
                #[cfg(unix)]
                {
                    use cap_std::fs::DirBuilderExt as _;
                    builder.mode(0o700);
                }
                match current.create_dir_with(part, &builder) {
                    Ok(()) => {}
                    // Go tolerates ErrExist, then re-Lstats.
                    Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e2) => return Err(e2),
                }
                current.symlink_metadata(part)?
            }
            Err(e) => return Err(e),
        };
        if !part_info.is_dir() || part_info.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("directory {part:?} is not a real directory"),
            ));
        }
        let next = current.open_dir(part)?;
        let opened = next.dir_metadata()?;
        let same = same_file(&part_info, &opened);
        // Go closes `current` here; Rust drops it when it is reassigned.
        if !same {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("directory {part:?} changed while opening"),
            ));
        }
        traverse &= perm_bits(&opened) & 0o011;
        current = next;
    }
    Ok((current, traverse))
}

/// Go `copyIncludedFile`: copy one regular file from the source root into
/// the destination root, rejecting symlinks and non-directories along the
/// way and masking mode bits the source's parents do not traverse-permit.
/// `src_path` is the path `src` was opened from (Go: `src.Name()`).
pub(super) async fn copy_included_file(
    ctx: &Context,
    src: &Dir,
    src_path: &Path,
    dst: &Dir,
    rel: &str,
) -> io::Result<()> {
    if !is_local(rel) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsafe path {rel:?}"),
        ));
    }
    #[cfg(unix)]
    let separator = '/';
    #[cfg(windows)]
    let separator = '\\';
    let parts: Vec<&str> = rel.split(separator).collect();
    let name = parts[parts.len() - 1];

    let mut src_traverse = parent_traverse(src_path)?;
    let (src_dir, src_inside) = open_directory(src, &parts[..parts.len() - 1], false)?;
    let info = src_dir.symlink_metadata(name)?;
    if !info.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    // Go: O_RDONLY|nonblockFlag — O_NONBLOCK keeps a FIFO in the tree from
    // blocking the open. cap-std exposes it through the same hidden wrapper
    // cap-fs-ext uses (no cap-fs-ext dependency needed).
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options._cap_fs_ext_nonblock(true);
    let mut src_file = src_dir.open_with(name, &options)?;
    let opened = src_file.metadata()?;
    if !opened.is_file() || !same_file(&info, &opened) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source changed while opening",
        ));
    }

    let (dst_dir, _dst_inside) = open_directory(dst, &parts[..parts.len() - 1], true)?;
    src_traverse &= src_inside;

    // Go: O_WRONLY|O_CREATE|O_EXCL, 0o600 (umask still applies).
    let mut create = OpenOptions::new();
    create.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt as _;
        create.mode(0o600);
    }
    let mut out = dst_dir.open_with(name, &create)?;

    // Go: io.Copy(struct{ io.Writer }{out}, &contextReader{check: ctx.Err,
    // reader: in}) — a cancellation check between reads.
    let mut copy_err: Option<io::Error> = None;
    let mut buf = vec![0u8; 32 * 1024];
    #[cfg(test)]
    let mut chunks_done = 0usize;
    loop {
        if ctx.is_cancelled() {
            copy_err = Some(context_canceled());
            break;
        }
        let n = match std::io::Read::read(&mut src_file, &mut buf) {
            Ok(0) => break, // EOF (Go: io.Copy stops on io.EOF)
            Ok(n) => n,
            Err(e) => {
                copy_err = Some(e);
                break;
            }
        };
        if let Err(e) = std::io::Write::write_all(&mut out, &buf[..n]) {
            copy_err = Some(e);
            break;
        }
        // Go: contextReader checks ctx.Err() between reads — the test seam
        // fires from the same between-chunk position.
        #[cfg(test)]
        {
            chunks_done += 1;
            let dest_len = out.metadata().map(|m| m.len()).unwrap_or(0);
            copy_trigger::between_chunks(ctx, rel, chunks_done, dest_len);
        }
    }
    if copy_err.is_none() && ctx.is_cancelled() {
        copy_err = Some(context_canceled());
    }
    if copy_err.is_none() {
        // Go: Chmod with the source mode masked by what the source's
        // parents traverse-permit. Deviation (documented): only reproduced
        // on unix — cap-std's non-unix Permissions expose just the
        // read-only bit, so Windows keeps the 0o600 creation mode.
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt as _;
            let mut mode = perm_bits(&info);
            if src_traverse & 0o010 == 0 {
                mode &= !0o070;
            }
            if src_traverse & 0o001 == 0 {
                mode &= !0o007;
            }
            if let Err(e) = out.set_permissions(cap_std::fs::Permissions::from_mode(mode)) {
                copy_err = Some(e);
            }
        }
    }
    // Go checks out.Close()'s error; cap-std's File closes on drop without
    // surfacing it (documented deviation).
    if let Some(e) = copy_err {
        let _ = dst_dir.remove_file(name);
        return Err(e);
    }
    // Test seam: Go's contextReader keeps consulting ctx.Err() after the
    // copy loop, so between-files tests observe a completed copy before the
    // next loop check cancels.
    #[cfg(test)]
    {
        let dest_len = out.metadata().map(|m| m.len()).unwrap_or(0);
        copy_trigger::completed(ctx, rel, dest_len);
    }
    Ok(())
}

/// Go's `ctx.Err()` (context.Canceled) rendered as an io::Error.
fn context_canceled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "context canceled")
}

/// Go `copyIncludedFiles`: returns warnings rather than failing after Git
/// has created the checkout.
pub(crate) async fn copy_included_files(
    ctx: &Context,
    source: &Path,
    working_dir: &Path,
    dest: &Path,
) -> Vec<String> {
    let mut warnings = IncludeWarnings::new();

    // Go: os.OpenRoot(source)
    let src = match Dir::open_ambient_dir(source, cap_std::ambient_authority()) {
        Ok(d) => d,
        Err(e) => return warnings.warn(e),
    };

    // Go: src.Lstat(worktreeInclude) — no config file is not an error.
    let info = match src.symlink_metadata(WORKTREE_INCLUDE) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => return warnings.warn(e),
    };
    if !info.is_file() {
        return warnings.warn("configuration must be a regular file");
    }
    if warnings.note_cancelled(ctx) {
        return warnings.result();
    }

    // Go: fsx.NewAgentsIgnoreMatcher over workingDir and source; a nil
    // matcher (no .agentsignore) blocks nothing.
    let mut matchers = Vec::with_capacity(2);
    for dir in [working_dir, source] {
        match AgentsIgnoreMatcher::new(dir) {
            Ok(Some(m)) => matchers.push(m),
            Ok(None) => {}
            Err(e) => {
                return warnings.warn(format!("reading {AGENTS_IGNORE_FILE}: {e}"));
            }
        }
    }

    // Go: gitBytes(source, nil, "ls-files", "-z", "-o", "-i",
    //     "--exclude-from=.worktreeinclude")
    let exclude_arg = format!("--exclude-from={WORKTREE_INCLUDE}");
    let candidates = match git_run(
        ctx,
        source,
        &["ls-files", "-z", "-o", "-i", &exclude_arg],
        Some(&[]),
    )
    .await
    {
        Ok(run) => run.stdout,
        Err(_) => {
            if warnings.note_cancelled(ctx) {
                return warnings.result();
            }
            return warnings.warn("could not enumerate included files");
        }
    };

    // Filter unsafe and .agentsignore-protected paths, keep the eligible
    // ones as a NUL-separated list.
    let mut eligible: Vec<u8> = Vec::new();
    for name in candidates.split(|b| *b == 0) {
        if warnings.note_cancelled(ctx) {
            return warnings.result();
        }
        if name.is_empty() {
            continue;
        }
        let rel = from_slash(name);
        if !is_local(&rel) {
            warnings.add(format!("{WORKTREE_INCLUDE}: unsafe path {rel:?}"));
            continue;
        }
        let mut blocked = base_name(&rel).eq_ignore_ascii_case(AGENTS_IGNORE_FILE);
        for matcher in &matchers {
            if matcher.matches(&source.join(&rel)) {
                blocked = true;
            }
        }
        if blocked {
            warnings.protected += 1;
            continue;
        }
        eligible.extend_from_slice(name);
        eligible.push(0);
    }
    if eligible.is_empty() {
        return warnings.result();
    }

    // Go: checkIgnoredPaths(source, eligible)
    let ignored_in_source = match check_ignored_paths(ctx, source, &eligible).await {
        Ok(map) => map,
        Err(e) => {
            if warnings.note_cancelled(ctx) {
                return warnings.result();
            }
            return warnings.warn(e);
        }
    };

    let mut ignored: Vec<u8> = Vec::new();
    for name in eligible.split(|b| *b == 0) {
        let key = String::from_utf8_lossy(name).into_owned();
        if ignored_in_source.get(&key).copied().unwrap_or(false) {
            ignored.extend_from_slice(name);
            ignored.push(0);
        }
    }
    if ignored.is_empty() {
        return warnings.result();
    }

    let (ignored_in_dest, failed_in_dest) =
        check_destination_paths(ctx, dest, &ignored, &IgnoredPathsCheck, &mut warnings).await;
    if warnings.note_cancelled(ctx) {
        return warnings.result();
    }

    // Go: os.OpenRoot(dest)
    let dst = match Dir::open_ambient_dir(dest, cap_std::ambient_authority()) {
        Ok(d) => d,
        Err(e) => return warnings.warn(e),
    };

    for name in ignored.split(|b| *b == 0) {
        if warnings.note_cancelled(ctx) {
            break;
        }
        if name.is_empty() {
            continue;
        }
        let rel = from_slash(name);
        #[cfg(unix)]
        let separator = '/';
        #[cfg(windows)]
        let separator = '\\';
        if rel.ends_with(separator) {
            warnings.add(format!(
                "{WORKTREE_INCLUDE}: skipped nested repository {rel:?}"
            ));
            continue;
        }
        let leaf = base_name(&rel);
        if leaf.eq_ignore_ascii_case(".gitignore") || leaf.eq_ignore_ascii_case(".gitattributes") {
            warnings.add(format!(
                "{WORKTREE_INCLUDE}: {rel:?}: Git control files are not copied"
            ));
            continue;
        }
        let key = String::from_utf8_lossy(name).into_owned();
        if failed_in_dest.contains(&key) {
            continue;
        }
        if !ignored_in_dest.contains(&key) {
            warnings.add(format!(
                "{WORKTREE_INCLUDE}: {rel:?}: not ignored in destination; skipped"
            ));
            continue;
        }
        if let Err(e) = copy_included_file(ctx, &src, source, &dst, &rel).await {
            if warnings.note_cancelled(ctx) {
                break;
            }
            warnings.add(format!("{WORKTREE_INCLUDE}: {rel:?}: {e}"));
        }
    }
    warnings.result()
}

/// Test seam (cfg(test)): Go instruments the copy loop through a
/// `contextReader` that calls `ctx.Err()` between reads, letting tests
/// observe the partial destination and cancel mid-copy. Rust's
/// [`Context::is_cancelled`] has no hook, so this counter-based trigger
/// arms per fixture and fires from the same between-chunk / after-success
/// positions. Production builds contain none of it.
///
/// Deviation from Go: the seam is global static state (Rust tests share a
/// process and run in parallel; Go's `contextReader` wrappers are per-test
/// values), so several triggers may be armed at once and each guard removes
/// only its own entry. Tests must arm unique `rel` values or their copies
/// cross-fire.
#[cfg(test)]
pub(in crate::worktree) mod copy_trigger {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

    use ruagent_core::context::Context;

    struct Trigger {
        id: usize,
        /// Only fire for copies of this relative path.
        rel: String,
        /// Fire once this many chunks are written; `usize::MAX` restricts
        /// firing to the completion hook.
        after_chunks: usize,
        fired: bool,
    }

    type Slot = Mutex<Vec<Trigger>>;

    fn slot() -> &'static Slot {
        static SLOT: OnceLock<Slot> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(Vec::new()))
    }

    fn lock() -> MutexGuard<'static, Vec<Trigger>> {
        slot().lock().unwrap_or_else(PoisonError::into_inner)
    }

    static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
    static OBSERVED: AtomicUsize = AtomicUsize::new(0);

    /// Arms the trigger for copies of `rel`; the guard disarms on drop
    /// (Go: the test's cancel func, restored by t.Cleanup).
    pub(in crate::worktree) fn arm(rel: &str, after_chunks: usize) -> Guard {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        lock().push(Trigger {
            id,
            rel: rel.to_owned(),
            after_chunks,
            fired: false,
        });
        Guard { id }
    }

    pub(in crate::worktree) struct Guard {
        id: usize,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            lock().retain(|trigger| trigger.id != self.id);
        }
    }

    /// Destination bytes written when the trigger fired. With several
    /// triggers armed at once this is last-writer-wins (Go asserts per
    /// test); the ports that read it fire at most one trigger each.
    pub(in crate::worktree) fn observed() -> usize {
        OBSERVED.load(Ordering::Acquire)
    }

    fn maybe_fire(ctx: &Context, rel: &str, dest_len: u64, cond: impl Fn(&Trigger) -> bool) {
        let mut guard = lock();
        let Some(trigger) = guard
            .iter_mut()
            .find(|t| t.rel == rel && !t.fired && cond(t))
        else {
            return;
        };
        trigger.fired = true;
        drop(guard);
        OBSERVED.store(dest_len as usize, Ordering::Release);
        ctx.cancel.cancel();
    }

    /// Between-chunk hook: fires once `chunks_done >= after_chunks`.
    pub(super) fn between_chunks(ctx: &Context, rel: &str, chunks_done: usize, dest_len: u64) {
        maybe_fire(ctx, rel, dest_len, |t| chunks_done >= t.after_chunks);
    }

    /// After-success hook: fires when a copy of `rel` completes cleanly.
    pub(super) fn completed(ctx: &Context, rel: &str, dest_len: u64) {
        maybe_fire(ctx, rel, dest_len, |_| true);
    }
}
