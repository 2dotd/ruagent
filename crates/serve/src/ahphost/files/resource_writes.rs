//! Port of `pkg/ahphost/files/resource_writes.go`.
//!
//! Writes follow workspace trust: anywhere while it is disabled, as the
//! host's agents may, and only in trusted folders once it is enabled.
//! Every write runs on the path that trust allowed, links resolved, and
//! writes from all clients run one at a time, so a check and the write it
//! guards are not interleaved with another.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use base64::Engine as _;

use super::resources::{etag, fs_error, wire_error};
use super::{Empty, Files};
use crate::ahphost::protocol::{errorf, invalid_params, Error};
use crate::ahphost::types::{
    ContentEncoding, PermissionDeniedErrorData, ResourceCopyParams, ResourceDeleteParams,
    ResourceMkdirParams, ResourceMoveParams, ResourceRequestParams, ResourceWriteMode,
    ResourceWriteParams, ERROR_CODE_ALREADY_EXISTS, ERROR_CODE_PERMISSION_DENIED,
    ROOT_RESOURCE_URI,
};
use crate::ahphost::wire::{self, WireError};

/// Go `errorCodeConflict`: the protocol's Conflict error, which the SDK
/// does not declare.
pub(super) const ERROR_CODE_CONFLICT: i32 = -32011;

/// Go `os.FileMode` permission bits.
type Perm = u32;

impl Files {
    /// Go `writablePath`: where a write to what uri leads to goes, links
    /// resolved.
    pub(super) fn writable_path(&self, uri: &str) -> Result<PathBuf, Error> {
        self.authorize(uri, wire::real_path_of, Path::to_path_buf)
    }

    /// Go `writableEntry`: the entry uri names, its directory's links
    /// resolved, for changing the entry itself. The directory holding it is
    /// what changes.
    fn writable_entry(&self, uri: &str) -> Result<PathBuf, Error> {
        self.authorize(uri, wire::real_entry_of, go_dir)
    }

    fn authorize(
        &self,
        uri: &str,
        resolve: fn(&Path) -> PathBuf,
        changed: fn(&Path) -> PathBuf,
    ) -> Result<PathBuf, Error> {
        let path = wire::file_path(uri).map_err(|e| invalid_params(e.to_string()))?;
        let path = resolve(&path);
        if !self.trust.allows(&changed(&path).to_string_lossy()) {
            let data = PermissionDeniedErrorData {
                request: Some(ResourceRequestParams {
                    channel: ROOT_RESOURCE_URI.to_string(),
                    uri: uri.to_string(),
                    write: Some(true),
                    ..Default::default()
                }),
            };
            return Err(errorf(
                ERROR_CODE_PERMISSION_DENIED,
                format!("{uri} is not in a trusted folder"),
            )
            .with_data(serde_json::to_value(data).unwrap_or_default()));
        }
        Ok(path)
    }

    pub(super) fn resource_write(&self, p: ResourceWriteParams) -> Result<Empty, Error> {
        let _writes = self.lock_writes();
        let path = self.writable_path(&p.uri)?;
        let data =
            decode_data(&p.data, &p.encoding).map_err(|e| invalid_params(format!("data: {e}")))?;
        let create_only = p.create_only == Some(true);

        let staged = stage_write(&path, &p, &data)?;
        if let Err(err) = install_file(&staged, &path, create_only) {
            if err.kind() == io::ErrorKind::AlreadyExists {
                return Err(already_exists(&p.uri));
            }
            return Err(fs_error(&p.uri, &err));
        }
        Ok(Empty {})
    }

    pub(super) fn resource_mkdir(&self, p: ResourceMkdirParams) -> Result<Empty, Error> {
        let _writes = self.lock_writes();
        let path = self.writable_path(&p.uri)?;
        if let Err(err) = mkdir_all(&path) {
            if fs::metadata(&path).is_ok_and(|info| !info.is_dir()) {
                return Err(already_exists(&p.uri));
            }
            return Err(fs_error(&p.uri, &err));
        }
        Ok(Empty {})
    }

    pub(super) fn resource_delete(&self, p: ResourceDeleteParams) -> Result<Empty, Error> {
        let _writes = self.lock_writes();
        let path = self.writable_entry(&p.uri)?;
        let info = fs::symlink_metadata(&path).map_err(|e| fs_error(&p.uri, &e))?;
        let result = if p.recursive == Some(true) {
            remove_all(&path, &info)
        } else {
            remove(&path, &info)
        };
        result.map_err(|e| fs_error(&p.uri, &e))?;
        Ok(Empty {})
    }

    /// Go `resourceMove`: changes both entries — the source leaves, the
    /// destination takes its place.
    pub(super) fn resource_move(&self, p: ResourceMoveParams) -> Result<Empty, Error> {
        let _writes = self.lock_writes();
        let src = self.writable_entry(&p.source)?;
        let dst = self.writable_entry(&p.destination)?;
        check_transfer(&src, &dst, &p.source, &p.destination, p.fail_if_exists)?;
        fs::rename(&src, &dst).map_err(|e| fs_error(&p.source, &e))?;
        Ok(Empty {})
    }

    /// Go `resourceCopy`: reads its source, which reads allow anywhere, and
    /// writes only its destination.
    pub(super) fn resource_copy(&self, p: ResourceCopyParams) -> Result<Empty, Error> {
        let _writes = self.lock_writes();
        let src = wire::file_path(&p.source).map_err(|e| invalid_params(e.to_string()))?;
        let dst = self.writable_entry(&p.destination)?;
        check_transfer(&src, &dst, &p.source, &p.destination, p.fail_if_exists)?;
        let info = fs::metadata(&src).map_err(|e| fs_error(&p.source, &e))?;
        let result = if info.is_dir() {
            self.copy_tree(&src, &dst)
        } else {
            copy_file(&src, &dst, perm_of(&info)).map_err(CopyError::Io)
        };
        result.map_err(|e| match e {
            CopyError::Rpc(e) => e,
            CopyError::Io(e) => fs_error(&p.destination, &e),
        })?;
        Ok(Empty {})
    }

    /// Go `copyTree`: copies the directory src into dst, replacing the files
    /// dst already has. Each entry it writes is checked as a write of its
    /// own, so a link inside dst cannot lead the copy out of the trusted
    /// folders.
    fn copy_tree(&self, src: &Path, dst: &Path) -> Result<(), CopyError> {
        if wire::real_path_of(dst)
            .strip_prefix(wire::real_path_of(src))
            .is_ok()
        {
            return Err(CopyError::Rpc(invalid_params(
                "a directory cannot be copied into itself",
            )));
        }
        self.copy_walk(src, src, dst)
    }

    /// Go `filepath.WalkDir` over src, in lexical order, links not followed.
    fn copy_walk(&self, root: &Path, path: &Path, dst: &Path) -> Result<(), CopyError> {
        let rel = path.strip_prefix(root).unwrap_or(Path::new(""));
        let target = dst.join(rel);
        let uri = wire::file_uri(&target.to_string_lossy());
        let info = fs::symlink_metadata(path)?;
        let kind = info.file_type();
        if kind.is_dir() {
            let dir = self.writable_path(&uri).map_err(CopyError::Rpc)?;
            mkdir_all(&dir)?;
            let mut names: Vec<_> = fs::read_dir(path)?
                .map(|e| e.map(|e| e.file_name()))
                .collect::<io::Result<_>>()?;
            names.sort();
            for name in names {
                self.copy_walk(root, &path.join(name), dst)?;
            }
            Ok(())
        } else if kind.is_file() {
            let file = self.writable_entry(&uri).map_err(CopyError::Rpc)?;
            copy_file(path, &file, perm_of(&info))?;
            Ok(())
        } else {
            // Like os.CopyFS: links and special files are not copied.
            Err(CopyError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("copy {}: invalid argument", path.display()),
            )))
        }
    }
}

/// A copy fails with a protocol error (trust, copying into itself) or a
/// file system error, which Go tells apart through `fsError`'s fallthrough.
enum CopyError {
    Rpc(Error),
    Io(io::Error),
}

impl From<io::Error> for CopyError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn already_exists(uri: &str) -> Error {
    errorf(ERROR_CODE_ALREADY_EXISTS, format!("{uri} already exists"))
}

fn conflict(uri: &str) -> Error {
    errorf(
        ERROR_CODE_CONFLICT,
        format!("{uri} changed since it was read"),
    )
}

/// Go `stageWrite`: checks a write against the file at path, then stages
/// what the file holds once written.
fn stage_write(path: &Path, p: &ResourceWriteParams, data: &[u8]) -> Result<PathBuf, Error> {
    let mut current: Option<File> = None;
    let mut size = 0;
    // The mode of the file the write replaces; a new file gets the default.
    let mut keep: Option<Perm> = None;
    match wire::open_regular(path) {
        Err(WireError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound => {
            if p.if_match.is_some() {
                return Err(conflict(&p.uri));
            }
        }
        Err(e) => return Err(wire_error(&p.uri, e)),
        Ok(f) => {
            let info = f.metadata().map_err(|e| fs_error(&p.uri, &e))?;
            if p.create_only == Some(true) {
                return Err(already_exists(&p.uri));
            }
            if p.if_match.as_deref().is_some_and(|m| m != etag(&info)) {
                return Err(conflict(&p.uri));
            }
            size = info.len() as i64;
            keep = Some(perm_of(&info));
            current = Some(f);
        }
    }

    let content: Box<dyn Read + '_> = match &current {
        Some(f) => place_data(f, size, data, p.mode.as_ref(), p.position.unwrap_or(0)),
        None => place_data(
            &[][..],
            size,
            data,
            p.mode.as_ref(),
            p.position.unwrap_or(0),
        ),
    }
    .map_err(invalid_params)?;
    stage_file(path, keep, content).map_err(|e| fs_error(&p.uri, &e))
}

/// Go `io.ReaderAt`.
pub(super) trait ReaderAt {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
}

impl ReaderAt for File {
    #[cfg(unix)]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(self, buf, offset)
    }

    #[cfg(windows)]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(self, buf, offset)
    }
}

impl ReaderAt for [u8] {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let start = (offset as usize).min(self.len());
        let n = buf.len().min(self.len() - start);
        buf[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

/// Go `io.NewSectionReader`.
struct SectionReader<'a, R: ReaderAt + ?Sized> {
    r: &'a R,
    off: u64,
    limit: u64,
}

impl<R: ReaderAt + ?Sized> Read for SectionReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.off >= self.limit {
            return Ok(0);
        }
        let max = ((self.limit - self.off) as usize).min(buf.len());
        let n = self.r.read_at(&mut buf[..max], self.off)?;
        self.off += n as u64;
        Ok(n)
    }
}

/// Go `placeData`: current, of size bytes, with data written in as mode
/// says, position counting as the protocol defines for each mode.
pub(super) fn place_data<'a, R: ReaderAt + ?Sized>(
    current: &'a R,
    size: i64,
    data: &'a [u8],
    mode: Option<&ResourceWriteMode>,
    position: i64,
) -> Result<Box<dyn Read + 'a>, String> {
    if position < 0 || position > size {
        return Err(format!("position {position} is outside the file"));
    }
    let (head, tail) = match mode.unwrap_or(&ResourceWriteMode::Truncate) {
        ResourceWriteMode::Truncate => (position, size),
        ResourceWriteMode::Append => (size - position, size - position),
        ResourceWriteMode::Insert => (position, position),
        ResourceWriteMode::Unknown(m) => return Err(format!("unknown write mode {m:?}")),
    };
    let section = |off: i64, limit: i64| SectionReader {
        r: current,
        off: off as u64,
        limit: limit as u64,
    };
    Ok(Box::new(
        section(0, head).chain(data).chain(section(tail, size)),
    ))
}

/// Go `stageFile`: writes content to a new file beside path, for
/// [`install_file`] to move into place. keep, when set, is the mode the
/// file takes.
fn stage_file(path: &Path, keep: Option<Perm>, mut content: impl Read) -> io::Result<PathBuf> {
    let (mut tmp, name) = create_staged(path, keep)?;
    let mut result = io::copy(&mut content, &mut tmp).map(|_| ());
    if let (Some(perm), Ok(())) = (keep, &result) {
        result = set_perm(&tmp, perm);
    }
    if result.is_ok() {
        result = tmp.sync_all();
    }
    drop(tmp);
    if let Err(e) = result {
        let _ = fs::remove_file(&name);
        return Err(e);
    }
    Ok(name)
}

/// Go `createStaged`: creates a file beside path to stage its content in,
/// with the kept mode, or, like a new file written in place, the default
/// mode less the umask.
fn create_staged(path: &Path, keep: Option<Perm>) -> io::Result<(File, PathBuf)> {
    // Private content must never sit in a file others may open.
    let perm = keep.unwrap_or(0o666);
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    loop {
        let suffix = base36(uuid::Uuid::new_v4().as_u64_pair().0);
        let name = go_dir(path).join(format!(".{base}.{suffix}"));
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, perm);
        #[cfg(not(unix))]
        let _ = perm;
        match opts.open(&name) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
            Ok(f) => return Ok((f, name)),
        }
    }
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Go `installFile`: moves a staged file to path, so no reader sees a
/// partial file. With create_only, an existing path is left alone and the
/// error is `AlreadyExists`.
fn install_file(staged: &Path, path: &Path, create_only: bool) -> io::Result<()> {
    let result = if create_only {
        fs::hard_link(staged, path)
    } else {
        fs::rename(staged, path)
    };
    let _ = fs::remove_file(staged);
    result
}

/// Go `decodeData`.
fn decode_data(data: &str, encoding: &ContentEncoding) -> Result<Vec<u8>, String> {
    match encoding {
        ContentEncoding::Base64 => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string()),
        ContentEncoding::Utf8 => Ok(data.as_bytes().to_vec()),
        ContentEncoding::Unknown(e) if e.is_empty() => Ok(data.as_bytes().to_vec()),
        ContentEncoding::Unknown(e) => Err(format!("unknown encoding {e:?}")),
    }
}

/// Go `checkTransfer`: a move or copy has a source, and a free destination
/// when it must not replace one.
fn check_transfer(
    src: &Path,
    dst: &Path,
    source: &str,
    destination: &str,
    fail_if_exists: Option<bool>,
) -> Result<(), Error> {
    fs::symlink_metadata(src).map_err(|e| fs_error(source, &e))?;
    if fail_if_exists == Some(true) && fs::symlink_metadata(dst).is_ok() {
        return Err(already_exists(destination));
    }
    Ok(())
}

/// Go `copyFile`.
fn copy_file(src: &Path, dst: &Path, perm: Perm) -> io::Result<()> {
    let input = wire::open_regular(src).map_err(|e| match e {
        WireError::Io(_, e) => e,
        other => io::Error::new(io::ErrorKind::InvalidInput, other.to_string()),
    })?;
    mkdir_all(&go_dir(dst))?;
    let staged = stage_file(dst, Some(perm), input)?;
    install_file(&staged, dst, false)
}

/// Go `os.MkdirAll(path, 0o750)`.
fn mkdir_all(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    builder.create(path)
}

/// Go `os.Remove`: a file, a link, or an empty directory.
fn remove(path: &Path, info: &Metadata) -> io::Result<()> {
    if info.is_dir() {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// Go `os.RemoveAll`.
fn remove_all(path: &Path, info: &Metadata) -> io::Result<()> {
    if info.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(unix)]
fn perm_of(info: &Metadata) -> Perm {
    std::os::unix::fs::PermissionsExt::mode(&info.permissions()) & 0o777
}

#[cfg(not(unix))]
fn perm_of(info: &Metadata) -> Perm {
    if info.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

#[cfg(unix)]
fn set_perm(f: &File, perm: Perm) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(fs::Permissions::from_mode(perm))
}

#[cfg(not(unix))]
fn set_perm(f: &File, perm: Perm) -> io::Result<()> {
    let mut p = f.metadata()?.permissions();
    p.set_readonly(perm & 0o222 == 0);
    f.set_permissions(p)
}

/// Go `filepath.Dir`.
fn go_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        Some(_) => PathBuf::from("."),
        None => path.to_path_buf(),
    }
}
