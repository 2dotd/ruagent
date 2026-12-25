//! Go `a2astore/private_unix.go`: make the store directory owner-only before
//! SQLite touches it.
//!
//! The database holds webhook callback tokens and credentials in plaintext,
//! so dir is made private to the current user (0700) and the database is
//! pre-created as 0600: SQLite creates its journal, WAL and SHM files with
//! the main file's mode.
//!
//! Deviation: Go ships `private_windows.go`; this port targets unix only.

use std::fs;
use std::io::{Error, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

extern "C" {
    fn geteuid() -> u32;
}

// O_NOFOLLOW per platform (differs between Darwin and Linux).
#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0000_0100;
#[cfg(not(target_os = "macos"))]
const O_NOFOLLOW: i32 = 0o200_000;

/// Go `preparePrivate(dir, dbPath)`.
pub fn prepare_private(dir: &Path, db_path: &Path) -> Result<(), Error> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // Lstat: a symlinked dir must be rejected, not followed.
    let info = fs::symlink_metadata(dir)?;
    if !info.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{} is not a directory", dir.display()),
        ));
    }
    let euid = unsafe { geteuid() };
    if info.uid() != euid {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("{} is not owned by the current user", dir.display()),
        ));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

    // Pre-create the database 0600 with O_NOFOLLOW so a planted symlink
    // cannot redirect SQLite's writes.
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(db_path)?;

    for p in sqlite_files(db_path) {
        match fs::set_permissions(&p, fs::Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Go `sqliteFiles`: the database and every sidecar SQLite may create for it.
pub fn sqlite_files(db_path: &Path) -> Vec<PathBuf> {
    let mut files = vec![db_path.to_path_buf()];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut p = db_path.as_os_str().to_owned();
        p.push(suffix);
        files.push(PathBuf::from(p));
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_private_tightens_permissions() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("a2a");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let db = dir.join("a2a.db");
        fs::write(&db, []).unwrap();
        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();

        prepare_private(&dir, &db).unwrap();

        let info = fs::symlink_metadata(&dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(info.permissions().mode() & 0o777, 0o700);
        let info = fs::symlink_metadata(&db).unwrap();
        assert_eq!(info.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn prepare_private_rejects_symlinked_dir() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("target");
        fs::create_dir(&target).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(prepare_private(&link, &link.join("a2a.db")).is_err());
    }

    #[test]
    fn sqlite_files_lists_sidecars() {
        let files = sqlite_files(Path::new("/x/a2a.db"));
        assert_eq!(files.len(), 4);
        assert_eq!(files[1], PathBuf::from("/x/a2a.db-wal"));
        assert_eq!(files[3], PathBuf::from("/x/a2a.db-journal"));
    }
}
