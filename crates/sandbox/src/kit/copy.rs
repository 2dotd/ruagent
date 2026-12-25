//! Port of the copy helpers in `pkg/sandbox/kit/kit.go`: confined tree and
//! file copies with secret redaction. Go's `os.Root` maps to `cap-std`
//! `Dir`, which refuses any path (including symlink targets) escaping it.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use ruagent_hooks::portcullis;

use super::Redaction;
use crate::error::{Error, Result};
use crate::paths::{absolute, eval_symlinks, is_local, rel_inside};

pub(crate) fn open_dir(p: &Path) -> std::io::Result<Dir> {
    Dir::open_ambient_dir(p, ambient_authority())
}

/// Go `copyTree`: copies `src` to `dst` redacting text files. Symlinks are
/// followed only when their target stays inside `src`; links escaping it,
/// directory links and a symlinked root are skipped so a skill cannot pull
/// arbitrary host files (e.g. ~/.aws/credentials) into the kit.
pub(crate) fn copy_tree(kit_root: &Path, src: &Path, dst: &Path) -> Result<Vec<Redaction>> {
    let abs = absolute(src)?;
    let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) else {
        return Err(Error::msg(format!("invalid skill directory {:?}", src.display().to_string())));
    };
    let root_path = eval_symlinks(parent)?.join(name);
    if fs::symlink_metadata(&root_path)?.file_type().is_symlink() {
        return Ok(Vec::new());
    }
    let root = open_dir(&root_path)?;
    if fs::symlink_metadata(&root_path)?.file_type().is_symlink() {
        return Err(Error::msg(format!(
            "skill directory {:?} changed while opening",
            src.display().to_string()
        )));
    }
    copy_rooted_tree(kit_root, &root, &root_path, src, dst)
}

/// Go `copyRootedTree`: walks the already opened `root`, so swapping the
/// directory on disk afterwards cannot redirect the copy.
pub(crate) fn copy_rooted_tree(
    kit_root: &Path,
    root: &Dir,
    root_name: &Path,
    src: &Path,
    dst: &Path,
) -> Result<Vec<Redaction>> {
    let destination = open_dir(kit_root)?;
    let dst_rel = rel_inside(kit_root, dst)
        .filter(|r| is_local(r))
        .ok_or_else(|| escapes(dst))?;
    destination.create_dir_all(&dst_rel)?;
    let mut redactions = Vec::new();
    walk(kit_root, &destination, root, root_name, src, dst, &dst_rel, Path::new(""), &mut redactions)?;
    Ok(redactions)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    kit_root: &Path,
    destination: &Dir,
    root: &Dir,
    root_name: &Path,
    src: &Path,
    dst: &Path,
    dst_rel: &Path,
    rel_dir: &Path,
    redactions: &mut Vec<Redaction>,
) -> Result<()> {
    let listing = if rel_dir.as_os_str().is_empty() {
        root.read_dir(".")?
    } else {
        root.read_dir(rel_dir)?
    };
    let mut entries = Vec::new();
    for e in listing {
        let e = e?;
        entries.push((e.file_name().to_string_lossy().into_owned(), e.file_type()?));
    }
    // Go fs.WalkDir visits entries in lexical order.
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, ft) in entries {
        let mut rel = rel_dir.join(&name);
        let out = dst.join(&rel);
        let mut source = src.join(&rel);
        if ft.is_dir() {
            destination.create_dir_all(dst_rel.join(&rel))?;
            walk(kit_root, destination, root, root_name, src, dst, dst_rel, &rel, redactions)?;
            continue;
        }
        if ft.is_symlink() {
            let info = match root.metadata(&rel) {
                Ok(info) => info,
                Err(_) => {
                    let link = root_name.join(&rel);
                    let Ok(real) = eval_symlinks(&link) else {
                        continue;
                    };
                    // Map absolute in-root links to relative names; the
                    // rooted open still enforces confinement.
                    match rel_inside(root_name, &real).filter(|r| is_local(r)) {
                        Some(r) => rel = r,
                        None => {
                            tracing::warn!(link = %link.display(), target = %real.display(), root = %root_name.display(), "kit: skipping symlink that escapes skill root");
                            continue;
                        }
                    }
                    source = real;
                    match root.metadata(&rel) {
                        Ok(info) => info,
                        Err(_) => continue,
                    }
                }
            };
            if info.is_dir() {
                continue;
            }
        }
        if let Some(r) = copy_rooted_file(kit_root, root, &rel, &source, &out)? {
            redactions.push(r);
        }
    }
    Ok(())
}

/// Go `copyRootedFile`.
pub(crate) fn copy_rooted_file(
    kit_root: &Path,
    root: &Dir,
    name: &Path,
    src: &Path,
    dst: &Path,
) -> Result<Option<Redaction>> {
    let file = root.open(name)?.into_std();
    copy_opened_file(kit_root, file, src, dst)
}

/// Go `copyFile`.
pub(crate) fn copy_file(kit_root: &Path, src: &Path, dst: &Path) -> Result<Option<Redaction>> {
    copy_opened_file(kit_root, fs::File::open(src)?, src, dst)
}

/// Go `copyOpenedFile`: copies the opened file's content (redacted when
/// text) to `dst` inside the kit with the source's user permission bits.
/// The returned redaction's target is kit-relative so the on-disk manifest
/// never leaks the kit's absolute host path.
pub(crate) fn copy_opened_file(
    kit_root: &Path,
    mut file: fs::File,
    src: &Path,
    dst: &Path,
) -> Result<Option<Redaction>> {
    let rel = rel_inside(kit_root, dst)
        .filter(|r| is_local(r))
        .ok_or_else(|| escapes(dst))?;
    let root = open_dir(kit_root)?;
    let src_info = file.metadata()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    if let Some(parent) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
        root.create_dir_all(parent)?;
    }

    let mut redaction = None;
    if is_text(&data) {
        let original = String::from_utf8_lossy(&data).into_owned();
        let scrubbed = portcullis::redact(&original);
        if scrubbed != original {
            data = scrubbed.into_bytes();
            redaction = Some(Redaction {
                source: src.to_path_buf(),
                target: rel.clone(),
            });
        }
    }
    write_with_mode(&root, &rel, &data, &src_info)?;
    Ok(redaction)
}

#[cfg(unix)]
fn write_with_mode(root: &Dir, rel: &Path, data: &[u8], src: &fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut mode = src.permissions().mode() & 0o700;
    if mode == 0 {
        mode = 0o600;
    }
    root.write(rel, data)?;
    root.set_permissions(
        rel,
        cap_std::fs::Permissions::from_std(fs::Permissions::from_mode(mode)),
    )
}

#[cfg(not(unix))]
fn write_with_mode(root: &Dir, rel: &Path, data: &[u8], _: &fs::Metadata) -> std::io::Result<()> {
    root.write(rel, data)
}

fn escapes(dst: &Path) -> Error {
    Error::msg(format!(
        "destination {:?} escapes kit directory",
        dst.display().to_string()
    ))
}

/// Go `isText`: NUL byte or invalid UTF-8 means binary (a UTF-8 BOM is
/// allowed), so the redactor never sees non-text input.
pub(crate) fn is_text(b: &[u8]) -> bool {
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    !b.contains(&0) && std::str::from_utf8(b).is_ok()
}

/// Go `sanitise`: replaces separators in a skill name so it is one
/// directory entry under `<kit>/skills/`.
pub(crate) fn sanitise(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' | '\\' => out.push('_'),
            '.' if chars.peek() == Some(&'.') => {
                chars.next();
                out.push('_');
            }
            c => out.push(c),
        }
    }
    out
}

/// Go `resolveAbs`: absolute, symlink-free path; for a missing path the
/// deepest existing ancestor is resolved and the tail re-appended (macOS
/// /var vs /private/var).
pub(crate) fn resolve_abs(p: &Path) -> Option<PathBuf> {
    let abs = absolute(p).ok()?;
    if let Ok(r) = eval_symlinks(&abs) {
        return Some(r);
    }
    let mut tail = PathBuf::new();
    let mut current = abs.clone();
    loop {
        let (Some(parent), Some(base)) = (current.parent(), current.file_name()) else {
            return Some(abs);
        };
        tail = Path::new(base).join(tail);
        if let Ok(r) = eval_symlinks(parent) {
            return Some(r.join(tail));
        }
        current = parent.to_path_buf();
    }
}

/// Go `isUnder`: containment after resolving symlinks on both sides.
pub(crate) fn is_under(path: &Path, base: &Path) -> bool {
    if base.as_os_str().is_empty() {
        return false;
    }
    match (resolve_abs(base), resolve_abs(path)) {
        (Some(b), Some(p)) => crate::paths::is_contained(&b, &p),
        _ => false,
    }
}
