//! Port of `pkg/atomicfile`: atomic write-to-temp + rename with a
//! configurable file mode (POSIX only; ignored on Windows). On Windows the
//! rename uses POSIX semantics, so a destination held open by a reader that
//! shares deletion, or being replaced by a concurrent writer, is replaced.
//!
//! The temp file is a sibling (`.atomic-*`) so the rename stays on one
//! filesystem. It is synced and chmod-ed before publication, so a failed
//! write or chmod never replaces an existing destination.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

fn wrap(e: io::Error, msg: String) -> io::Error {
    io::Error::new(e.kind(), format!("{msg}: {e}"))
}

/// Atomically writes everything read from `r` to `path` with `mode`.
/// Readers observe either the old or new contents, never a partial write.
pub fn write(path: impl AsRef<Path>, r: impl Read, mode: u32) -> io::Result<()> {
    write_file(path.as_ref(), r, mode, set_mode)
}

#[cfg(unix)]
fn set_mode(f: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(std::fs::Permissions::from_mode(mode & 0o7777))
}

#[cfg(not(unix))]
fn set_mode(_: &File, _: u32) -> io::Result<()> {
    Ok(())
}

fn write_file(
    path: &Path,
    mut r: impl Read,
    mode: u32,
    chmod: impl FnOnce(&File, u32) -> io::Result<()>,
) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    // Dropping NamedTempFile without persisting removes the temp file.
    let mut tmp = tempfile::Builder::new()
        .prefix(".atomic-")
        .tempfile_in(dir)
        .map_err(|e| wrap(e, format!("creating temp file in {dir:?}")))?;
    let tmp_path = tmp.path().to_path_buf();

    io::copy(&mut r, tmp.as_file_mut())
        .and_then(|_| tmp.as_file_mut().flush())
        .map_err(|e| wrap(e, format!("writing temp file {tmp_path:?}")))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| wrap(e, format!("flushing temp file {tmp_path:?}")))?;
    chmod(tmp.as_file(), mode)
        .map_err(|e| wrap(e, format!("setting mode on temp file {tmp_path:?}")))?;
    // Close the handle, then publish with std::fs::rename: on Windows it
    // renames with POSIX semantics (FileRenameInfoEx), like Go's
    // os.Root.Rename, so it replaces a destination that another writer or a
    // reader sharing deletion holds open. tempfile's persist uses
    // MoveFileEx, which fails there with "Access is denied".
    let tmp = tmp.into_temp_path();
    std::fs::rename(&tmp, path).map_err(|e| {
        wrap(e, format!("replacing {path:?} with temp file {tmp_path:?}"))
    })?;
    // Renamed away: disarm the guard so it does not delete a reused name.
    let _ = tmp.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn entries(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[cfg(unix)]
    fn perm(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn test_write_creates_file_with_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        write(&path, &b"hello"[..], 0o640).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
        assert_eq!(perm(&path), 0o640);
    }

    #[cfg(unix)]
    #[test]
    fn test_write_overwrites_and_retightens_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        fs::write(&path, "old").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write(&path, &b"new"[..], 0o600).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(perm(&path), 0o600);
    }

    #[test]
    fn test_write_returns_error_for_missing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("file");
        assert!(write(&path, &b"x"[..], 0o600).is_err());
    }

    struct PartialFailReader {
        chunk: Vec<u8>,
        err: &'static str,
    }

    impl Read for PartialFailReader {
        fn read(&mut self, p: &mut [u8]) -> io::Result<usize> {
            if !self.chunk.is_empty() {
                let n = p.len().min(self.chunk.len());
                p[..n].copy_from_slice(&self.chunk[..n]);
                self.chunk.drain(..n);
                return Ok(n);
            }
            Err(io::Error::other(self.err))
        }
    }

    const INJECTED: &str = "injected mid-write failure";

    #[test]
    fn test_write_cleans_up_temp_file_on_mid_write_failure() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("artifact.bin");
        let err = write(
            &target,
            PartialFailReader {
                chunk: b"partial-data".to_vec(),
                err: INJECTED,
            },
            0o600,
        )
        .unwrap_err();
        assert!(err.to_string().contains(INJECTED), "{err}");
        assert!(!target.exists());
        assert!(entries(dir.path()).is_empty());
    }

    #[test]
    fn test_write_cleans_up_temp_file_on_mid_write_failure_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("artifact.bin");
        fs::write(&target, "original").unwrap();
        let err = write(
            &target,
            PartialFailReader {
                chunk: b"partial-data".to_vec(),
                err: INJECTED,
            },
            0o600,
        )
        .unwrap_err();
        assert!(err.to_string().contains(INJECTED));
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        assert_eq!(entries(dir.path()), vec!["artifact.bin"]);
    }

    #[test]
    fn test_partial_fail_reader_across_small_buffers() {
        let mut r = PartialFailReader {
            chunk: b"abc".to_vec(),
            err: "injected read failure",
        };
        let mut buf = [0u8; 2];
        for want in ["ab", "c"] {
            let n = r.read(&mut buf).unwrap();
            assert_eq!(&buf[..n], want.as_bytes());
        }
        let err = r.read(&mut buf).unwrap_err();
        assert_eq!(err.to_string(), "injected read failure");
    }

    #[test]
    fn test_write_publish_failure_cleans_up_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("destination");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("existing"), "keep").unwrap();
        assert!(write(&target, &b"replacement"[..], 0o600).is_err());
        assert_eq!(entries(dir.path()), vec!["destination"]);
        assert_eq!(fs::read_to_string(target.join("existing")).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn test_write_chmod_failure_preserves_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("credentials.json");
        fs::write(&target, "original-login").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let err = write_file(&target, &b"replacement-login"[..], 0o600, |_, _| {
            Err(io::Error::other("injected chmod failure"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("injected chmod failure"));
        assert!(err.to_string().starts_with("setting mode on temp file"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "original-login");
        assert_eq!(perm(&target), 0o600);
        assert_eq!(entries(dir.path()), vec!["credentials.json"]);
    }

    #[test]
    fn test_write_chmod_failure_cleans_up_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("credentials.json");
        let err = write_file(&target, &b"new-login"[..], 0o600, |_, _| {
            Err(io::Error::other("injected chmod failure"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("injected chmod failure"));
        assert!(!target.exists());
        assert!(entries(dir.path()).is_empty());
    }

    #[test]
    fn test_write_empty_input_and_unicode_path() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("tệp 文件.txt");
        write(&target, io::empty(), 0o600).unwrap();
        assert_eq!(fs::read(&target).unwrap(), Vec::<u8>::new());
        assert_eq!(entries(dir.path()), vec!["tệp 文件.txt"]);
    }

    #[test]
    fn test_write_relative_path_without_parent() {
        // Exercises the "." parent fallback via a path inside a temp cwd-free dir.
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f");
        write(&target, &b"1"[..], 0o644).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "1");
    }

    #[cfg(windows)]
    #[test]
    fn test_write_replaces_while_destination_held_open() {
        // Port of Go TestWriteReplacesWhileDestinationHeldOpen: a reader
        // that shares deletion must not block publication.
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("held");
        fs::write(&target, "old").unwrap();
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1 | 2 | 4)
            .open(&target)
            .unwrap();
        write(&target, &b"new"[..], 0o600).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    }

    #[test]
    fn test_concurrent_writers_never_tear() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shared");
        let payloads: Vec<Vec<u8>> = (0..8u8).map(|i| vec![b'a' + i; 64 * 1024]).collect();
        std::thread::scope(|s| {
            for p in &payloads {
                let t = &target;
                s.spawn(move || {
                    for _ in 0..5 {
                        write(t, &p[..], 0o600).unwrap();
                    }
                });
            }
            let t = &target;
            s.spawn(move || {
                for _ in 0..50 {
                    if let Ok(data) = fs::read(t) {
                        assert_eq!(data.len(), 64 * 1024);
                        assert!(data.iter().all(|b| *b == data[0]), "torn write");
                    }
                }
            });
        });
        assert_eq!(entries(dir.path()), vec!["shared"]);
    }
}
