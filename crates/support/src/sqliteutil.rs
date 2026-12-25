//! Port of `pkg/sqliteutil`: open SQLite databases with the pragmas every
//! docker-agent store relies on, plus error classification helpers.
//!
//! Go pools connections through `database/sql` with `MaxOpenConns=1`; the Rust
//! equivalent is a single owned [`Connection`] that callers serialise behind a
//! mutex.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode};

/// Re-exported so dependants use the same rusqlite build.
pub use rusqlite;

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot create database directory {dir:?}: {source}")]
    CreateDir {
        dir: String,
        #[source]
        source: std::io::Error,
    },
    /// Output of [`diagnose_db_open_error`]; message text matches Go.
    #[error("{message}")]
    Diagnosed {
        message: String,
        #[source]
        source: Option<rusqlite::Error>,
    },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// Go `OpenDB`: creates the parent directory (0700), then opens `path` with
/// `busy_timeout=5000`, `journal_mode` from [`journal_mode`] and
/// `foreign_keys=1`.
pub fn open_db(path: impl AsRef<Path>) -> Result<Connection, Error> {
    open_db_with_journal_mode(path.as_ref(), journal_mode())
}

fn open_db_with_journal_mode(path: &Path, mode: &str) -> Result<Connection, Error> {
    let dir = parent_dir(path);
    create_dir_0700(dir).map_err(|source| Error::CreateDir {
        dir: dir.display().to_string(),
        source,
    })?;

    let conn = Connection::open(path).map_err(|e| classify_open_error(path, e))?;
    configure(&conn, mode).map_err(|e| classify_open_error(path, e))?;
    Ok(conn)
}

fn configure(conn: &Connection, mode: &str) -> rusqlite::Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    // journal_mode reports the resulting mode as a row, so it must be queried.
    conn.query_row(&format!("PRAGMA journal_mode={mode}"), [], |_| Ok(()))?;
    conn.execute_batch("PRAGMA foreign_keys=1")
}

fn classify_open_error(path: &Path, err: rusqlite::Error) -> Error {
    if is_cant_open_error(&err) {
        diagnose_db_open_error(path, err)
    } else {
        Error::Sqlite(err)
    }
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn create_dir_0700(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Go `journalMode`: WAL relies on a shared-memory index that is not coherent
/// across the virtiofs bind mount inside a Docker sandbox, where it corrupts
/// the database; DELETE uses only ordinary file locks.
pub fn journal_mode() -> &'static str {
    journal_mode_for(std::env::var("SANDBOX_VM_ID").ok().as_deref())
}

fn journal_mode_for(sandbox_vm_id: Option<&str>) -> &'static str {
    match sandbox_vm_id {
        Some(id) if !id.is_empty() => "DELETE",
        _ => "WAL",
    }
}

/// Go `CloseDB`. Go has to wait for checked-out pool connections; an owned
/// `Connection` cannot be in use while it is being closed, so this only closes.
pub fn close_db(conn: Connection) -> Result<(), Error> {
    conn.close().map_err(|(_, e)| Error::Sqlite(e))
}

/// Go `CheckpointAndClose`: folds the `-wal` file back into the main database
/// before closing. A checkpoint failure is logged and does not stop the close.
pub fn checkpoint_and_close(conn: Connection) -> Result<(), Error> {
    if let Err(err) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
        tracing::warn!(error = %err, "Failed to checkpoint WAL before close");
    }
    close_db(conn)
}

fn sqlite_code(err: &rusqlite::Error) -> Option<ErrorCode> {
    match err {
        rusqlite::Error::SqliteFailure(e, _) => Some(e.code),
        _ => None,
    }
}

/// Go `IsCantOpenError` (SQLITE_CANTOPEN).
pub fn is_cant_open_error(err: &rusqlite::Error) -> bool {
    sqlite_code(err) == Some(ErrorCode::CannotOpen)
}

/// Go `IsTransientError`: a condition a retry would resolve. Go's
/// `context.Canceled`/`DeadlineExceeded` map to an interrupted statement
/// (cancellation goes through `InterruptHandle`) and to `tokio` timeouts;
/// SQLITE_BUSY/LOCKED come from a concurrent writer. rusqlite already folds
/// extended codes (e.g. BUSY_SNAPSHOT) into the primary [`ErrorCode`].
pub fn is_transient_error(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if e.is::<tokio::time::error::Elapsed>() {
            return true;
        }
        // `#[error(transparent)]` hides the wrapped rusqlite error from `source()`.
        let sq = e.downcast_ref::<rusqlite::Error>().or(match e.downcast_ref::<Error>() {
            Some(Error::Sqlite(inner)) => Some(inner),
            _ => None,
        });
        if let Some(sq) = sq {
            if matches!(
                sqlite_code(sq),
                Some(
                    ErrorCode::DatabaseBusy
                        | ErrorCode::DatabaseLocked
                        | ErrorCode::OperationInterrupted
                )
            ) {
                return true;
            }
        }
        cur = e.source();
    }
    false
}

/// Go `DiagnoseDBOpenError`: explains why SQLite could not open `path`.
pub fn diagnose_db_open_error(path: &Path, original: rusqlite::Error) -> Error {
    let dir = parent_dir(path);
    let (p, d) = (path.display().to_string(), dir.display().to_string());
    let message = match std::fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            format!("cannot create database at {p:?}: directory {d:?} does not exist")
        }
        Err(e) => format!("cannot create database at {p:?}: {e}"),
        Ok(info) if !info.is_dir() => {
            format!("cannot create database at {p:?}: {d:?} is not a directory")
        }
        Ok(_) => format!(
            "cannot create database at {p:?}: permission denied or file cannot be created in {d:?} (original error: {original})"
        ),
    };
    Error::Diagnosed {
        message,
        source: Some(original),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_journal_mode(path: &Path, mode: &str) -> String {
        let conn = open_db_with_journal_mode(path, mode).unwrap();
        conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn journal_mode_selection() {
        assert_eq!(journal_mode_for(None), "WAL");
        assert_eq!(journal_mode_for(Some("")), "WAL");
        assert_eq!(journal_mode_for(Some("vm-1")), "DELETE");
    }

    #[test]
    fn open_db_uses_wal_on_host() {
        let d = tempfile::tempdir().unwrap();
        let mode = query_journal_mode(&d.path().join("host.db"), journal_mode_for(Some("")));
        assert_eq!(mode, "wal");
    }

    #[test]
    fn open_db_uses_delete_journal_in_sandbox() {
        let d = tempfile::tempdir().unwrap();
        let mode = query_journal_mode(
            &d.path().join("sandbox.db"),
            journal_mode_for(Some("vm-1")),
        );
        assert_eq!(mode, "delete");
    }

    #[test]
    fn open_db_converts_existing_wal_in_sandbox() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("session.db");

        let host = open_db_with_journal_mode(&path, "WAL").unwrap();
        host.execute_batch("CREATE TABLE t (id INTEGER); INSERT INTO t VALUES (42)")
            .unwrap();
        close_db(host).unwrap();

        let sandbox = open_db_with_journal_mode(&path, "DELETE").unwrap();
        let mode: String = sandbox
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        let id: i64 = sandbox.query_row("SELECT id FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(id, 42);
        let mut wal = path.clone().into_os_string();
        wal.push("-wal");
        assert!(!Path::new(&wal).exists());
    }

    #[test]
    fn open_db_sets_busy_timeout_and_foreign_keys() {
        let d = tempfile::tempdir().unwrap();
        let conn = open_db(d.path().join("p.db")).unwrap();
        let busy: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 5000);
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn open_db_creates_missing_parent_dirs() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("a").join("b").join("x.db");
        let conn = open_db(&path).unwrap();
        close_db(conn).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn open_db_parent_is_a_file_fails() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let err = open_db(file.join("x.db")).unwrap_err();
        assert!(matches!(err, Error::CreateDir { .. }), "{err}");
        assert!(err.to_string().starts_with("cannot create database directory"));
    }

    #[test]
    fn is_transient_error_basic() {
        let boom = std::io::Error::other("boom");
        assert!(!is_transient_error(&boom));

        let interrupted = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
            None,
        );
        assert!(is_transient_error(&interrupted));

        let wrapped = Error::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
            None,
        ));
        assert!(is_transient_error(&wrapped), "wrapped error is unwrapped");
    }

    #[tokio::test]
    async fn is_transient_error_timeout() {
        let elapsed = tokio::time::timeout(Duration::from_millis(1), std::future::pending::<()>())
            .await
            .unwrap_err();
        assert!(is_transient_error(&elapsed));
    }

    #[test]
    fn is_transient_error_sqlite_busy() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("busy.db");
        let open = || {
            let c = Connection::open(&path).unwrap();
            c.busy_timeout(Duration::ZERO).unwrap();
            c.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).unwrap();
            c
        };

        let writer = open();
        writer.execute_batch("BEGIN; CREATE TABLE t (id INTEGER);").unwrap();

        let blocked = open();
        let err = blocked
            .execute_batch("CREATE TABLE u (id INTEGER)")
            .unwrap_err();
        assert!(is_transient_error(&err), "SQLITE_BUSY should be transient: {err}");
        assert!(!is_cant_open_error(&err));
        writer.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn close_db_idle_returns_immediately() {
        let d = tempfile::tempdir().unwrap();
        let conn = open_db(d.path().join("idle.db")).unwrap();
        let start = std::time::Instant::now();
        close_db(conn).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn checkpoint_and_close_removes_wal() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("ck.db");
        let conn = open_db_with_journal_mode(&path, "WAL").unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER); INSERT INTO t VALUES (1)")
            .unwrap();
        checkpoint_and_close(conn).unwrap();
        let mut wal = path.into_os_string();
        wal.push("-wal");
        let len = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        assert_eq!(len, 0, "TRUNCATE checkpoint leaves no WAL content");
    }

    #[test]
    fn diagnose_missing_dir() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("nope").join("x.db");
        let orig = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            None,
        );
        assert!(is_cant_open_error(&orig));
        let msg = diagnose_db_open_error(&path, orig).to_string();
        assert!(msg.contains("does not exist"), "{msg}");
    }

    #[test]
    fn diagnose_not_a_directory() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let orig = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            None,
        );
        let msg = diagnose_db_open_error(&file.join("x.db"), orig).to_string();
        assert!(msg.contains("is not a directory"), "{msg}");
    }

    #[test]
    fn diagnose_existing_dir_keeps_original() {
        let d = tempfile::tempdir().unwrap();
        let orig = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
            Some("unable to open".into()),
        );
        let msg = diagnose_db_open_error(&d.path().join("x.db"), orig).to_string();
        assert!(msg.contains("permission denied or file cannot be created"), "{msg}");
        assert!(msg.contains("original error: unable to open"), "{msg}");
    }
}
