//! Port of docker-agent `pkg/runregistry` (`pkg/runregistry/registry.go` +
//! `pid_other.go` + `remove_other.go`).
//!
//! Persists discovery records for running ruagent processes that expose a
//! control plane (see `run --listen`). Records live as per-pid JSON files
//! under `<data dir>/runs` so external tools can enumerate live runs and
//! connect to them.

use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{atomicfile, paths};

// ---------------------------------------------------------------------------
// registry.go — Record
// ---------------------------------------------------------------------------

/// Describes a running ruagent that exposes a control plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub pid: i64,
    #[serde(default)]
    pub addr: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    pub started_at: OffsetDateTime,
}

// ---------------------------------------------------------------------------
// registry.go — errors
// ---------------------------------------------------------------------------

/// Mirrors Go's `ErrNoRun` and the wrapped variants built with `fmt.Errorf`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Go `ErrNoRun`.
    #[error("no live ruagent run found; start one with: ruagent run --listen 127.0.0.1:0")]
    NoRun,
    #[error("no live run with pid {pid}: {source}")]
    NoRunPid {
        pid: i64,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("no live run at {addr}: {source}")]
    NoRunAt {
        addr: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("no live run matches {target:?} (pid, http URL, or session id): {source}")]
    NoRunMatches {
        target: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("ambiguous target {target:?}: matches sessions {ids}")]
    Ambiguous { target: String, ids: String },
    #[error("creating run registry dir: {source}")]
    CreateDir {
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl Error {
    /// Mirrors `errors.Is(err, ErrNoRun)`: true for [`Error::NoRun`] and for
    /// any variant wrapping it.
    pub fn is_no_run(&self) -> bool {
        let mut cur: &dyn std::error::Error = self;
        loop {
            if let Some(e) = cur.downcast_ref::<Error>() {
                if matches!(e, Error::NoRun) {
                    return true;
                }
            }
            match cur.source() {
                Some(next) => cur = next,
                None => return false,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// pid_other.go / pid_windows.go — liveness probes
// ---------------------------------------------------------------------------

/// Mirrors Go's overridable `signalProcess` var: probes liveness of `pid` and
/// maps probe errors the same way, so tests can exercise the
/// permission-denied branch without a process owned by another user.
#[cfg(unix)]
fn pid_alive_with(pid: i64, probe: impl Fn(i64) -> io::Result<()>) -> bool {
    if pid <= 0 {
        return false;
    }
    match probe(pid) {
        Ok(()) => true,
        // EPERM: the process exists but belongs to another user — counting
        // it as dead would delete a live run's record.
        Err(e) => e.raw_os_error() == Some(libc::EPERM),
    }
}

#[cfg(unix)]
fn kill_probe(pid: i64) -> io::Result<()> {
    // SAFETY: signal 0 delivers nothing; it only probes existence/permission.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Reports whether the given pid corresponds to a live process.
#[cfg(unix)]
fn pid_alive(pid: i64) -> bool {
    pid_alive_with(pid, kill_probe)
}

/// Reports whether the given pid corresponds to a live process. Go polls a
/// SYNCHRONIZE process handle (`pid_windows.go`); std has no equivalent
/// without the windows crate. Assume positive pids are alive: wrongly
/// pruning a live run's record is worse than keeping a stale one.
#[cfg(not(unix))]
fn pid_alive(pid: i64) -> bool {
    pid > 0
}

// ---------------------------------------------------------------------------
// remove_other.go / remove_windows.go — transient-retry classification
// ---------------------------------------------------------------------------

/// Reports whether a failed remove may succeed on retry. Unlinking an open
/// file succeeds on Unix, so no failure is transient.
#[cfg(unix)]
fn is_transient_remove_err(_e: &io::Error) -> bool {
    false
}

/// Reports whether a failed remove may succeed on retry. Go checks
/// ERROR_SHARING_VIOLATION / ERROR_ACCESS_DENIED; match the raw Win32 codes
/// (32 / 5) without pulling in the windows crate.
#[cfg(not(unix))]
fn is_transient_remove_err(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_ACCESS_DENIED: i32 = 5;
    matches!(
        e.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION) | Some(ERROR_ACCESS_DENIED)
    )
}

// ---------------------------------------------------------------------------
// registry.go — Registry
// ---------------------------------------------------------------------------

/// Timeout for the remove retry loop (Go `removeRetryTimeout`).
const REMOVE_RETRY_TIMEOUT: Duration = Duration::from_secs(5);

/// Persists and queries run records stored as per-pid JSON files under a
/// single directory. Construct one with [`Registry::new`] or [`Default`];
/// methods carry no shared mutable state, so distinct instances (e.g. one
/// per test) are fully independent and safe to use concurrently.
pub struct Registry {
    dir: PathBuf,
    /// Reports whether a pid is live; overridable so tests need not rely on
    /// real process state.
    alive: Arc<dyn Fn(i64) -> bool + Send + Sync>,
}

impl Registry {
    /// Returns a Registry that stores records under `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            alive: Arc::new(pid_alive),
        }
    }

    /// The directory holding run records.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Atomically persists a record for the current process and returns a
    /// cleanup closure that removes it. Cleanup is safe to call more than
    /// once.
    ///
    /// The registry directory is created with 0o700 so other local users
    /// cannot enumerate live PIDs/addresses by listing it. Individual records
    /// are still written with 0o600 for the same reason. Writes go through a
    /// sibling temp file + rename so concurrent readers never see torn JSON.
    pub fn write(&self, rec: Record) -> Result<Box<dyn Fn()>, Error> {
        fs::create_dir_all(&self.dir).map_err(|e| Error::CreateDir { source: e })?;
        // create_dir_all only applies its mode to directories it creates (and
        // std's default is 0o777&~umask), so an already-existing dir may be
        // group/world-readable. Tighten it explicitly to keep live
        // PIDs/addresses unreadable by other local users. This is best-effort:
        // a dir we don't own (e.g. created by root before dropping privileges)
        // can't be chmod'd, so we log and carry on rather than breaking Write
        // permanently — the directory's existing permissions still apply.
        #[cfg(unix)]
        self.tighten_dir_mode();

        let path = self.dir.join(format!("{}.json", rec.pid));
        let buf = serde_json::to_vec_pretty(&rec)?;
        atomicfile::write(&path, Cursor::new(buf), 0o600)?;

        Ok(Box::new(move || remove_record(&path)))
    }

    #[cfg(unix)]
    fn tighten_dir_mode(&self) {
        use std::os::unix::fs::PermissionsExt;
        match fs::metadata(&self.dir) {
            Err(e) => tracing::warn!(
                dir = %self.dir.display(),
                error = %e,
                "Could not stat run registry dir to verify permissions"
            ),
            Ok(info) => {
                if info.permissions().mode() & 0o777 != 0o700 {
                    // 0700 is owner-only; the execute bit is required.
                    if let Err(e) =
                        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                    {
                        tracing::warn!(
                            dir = %self.dir.display(),
                            error = %e,
                            "Could not tighten run registry dir permissions"
                        );
                    }
                }
            }
        }
    }

    /// Returns every record currently registered. Stale records (whose pid is
    /// no longer alive) are skipped and best-effort removed.
    pub fn list(&self) -> Result<Vec<Record>, Error> {
        let read = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::Io(e)),
            Ok(rd) => rd,
        };
        // Go's os.ReadDir sorts by filename; std's read_dir order is
        // unspecified. Sorting keeps Latest ties and ambiguous-session
        // messages deterministic.
        let mut entries: Vec<fs::DirEntry> = read.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());

        let mut out = Vec::new();
        for e in entries {
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir || !e.file_name().to_string_lossy().ends_with(".json") {
                continue;
            }
            let path = e.path();
            let Ok(buf) = fs::read(&path) else {
                continue;
            };
            let Ok(rec) = serde_json::from_slice::<Record>(&buf) else {
                continue;
            };
            if !(self.alive)(rec.pid) {
                let _ = fs::remove_file(&path);
                continue;
            }
            out.push(rec);
        }
        Ok(out)
    }

    /// Returns the most recently started live record, or `None` when no
    /// records are registered.
    pub fn latest(&self) -> Result<Option<Record>, Error> {
        let records = self.list()?;
        let mut latest: Option<&Record> = records.first();
        // Go uses slices.MaxFunc, which keeps the FIRST maximum on ties;
        // Iterator::max_by keeps the LAST, so fold manually with strict `>`.
        for rec in records.iter().skip(1) {
            let replace = match latest {
                Some(cur) => rec.started_at > cur.started_at,
                None => true,
            };
            if replace {
                latest = Some(rec);
            }
        }
        Ok(latest.cloned())
    }

    /// Resolves a target reference to a single live record.
    ///
    /// An empty target returns the most recently started run. A numeric
    /// target is matched by PID; a target starting with "http://" or
    /// "https://" is matched against record addresses; anything else is
    /// matched as a (possibly partial) session ID. PID and address matches
    /// are exact. Session-ID matching prefers exact equality and only falls
    /// back to substring matching when no record matches exactly; ambiguous
    /// substring matches return an error so callers don't act on the wrong
    /// session.
    pub fn find(&self, target: &str) -> Result<Record, Error> {
        let target = target.trim();
        if target.is_empty() {
            return match self.latest()? {
                Some(rec) => Ok(rec),
                None => Err(Error::NoRun),
            };
        }

        let records = self.list()?;
        if records.is_empty() {
            return Err(Error::NoRun);
        }

        if let Ok(pid) = target.parse::<i64>() {
            for rec in &records {
                if rec.pid == pid {
                    return Ok(rec.clone());
                }
            }
            return Err(Error::NoRunPid {
                pid,
                source: Box::new(Error::NoRun),
            });
        }

        if target.starts_with("http://") || target.starts_with("https://") {
            let want = target.trim_end_matches('/');
            for rec in &records {
                if rec.addr.trim_end_matches('/') == want {
                    return Ok(rec.clone());
                }
            }
            return Err(Error::NoRunAt {
                addr: target.to_string(),
                source: Box::new(Error::NoRun),
            });
        }

        // Prefer an exact session-id match: an unambiguous full id must
        // always resolve, even when other ids contain it as a substring.
        for rec in &records {
            if rec.session_id == target {
                return Ok(rec.clone());
            }
        }
        let matches: Vec<&Record> = records
            .iter()
            .filter(|rec| rec.session_id.contains(target))
            .collect();
        match matches.len() {
            0 => Err(Error::NoRunMatches {
                target: target.to_string(),
                source: Box::new(Error::NoRun),
            }),
            1 => Ok(matches[0].clone()),
            _ => {
                let ids: Vec<&str> = matches
                    .iter()
                    .map(|rec| rec.session_id.as_str())
                    .collect();
                Err(Error::Ambiguous {
                    target: target.to_string(),
                    ids: ids.join(", "),
                })
            }
        }
    }
}

impl Default for Registry {
    /// Returns a Registry rooted at the user's data dir (`<data dir>/runs`),
    /// mirroring Go's `Default()`.
    fn default() -> Self {
        Self::new(paths::get_data_dir().join("runs"))
    }
}

/// Deletes `path`, retrying transient failures. A record left behind by a
/// live pid is never pruned by [`Registry::list`], so a single failed attempt
/// would advertise a dead control plane until the process exits.
fn remove_record(path: &Path) {
    let mut delay = Duration::from_millis(10);
    let deadline = Instant::now() + REMOVE_RETRY_TIMEOUT;
    loop {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(ref e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => {
                if !is_transient_remove_err(&e) || Instant::now() > deadline {
                    tracing::warn!(
                        path = %path.display(),
                        error = %e,
                        "Could not remove run registry record"
                    );
                    return;
                }
                std::thread::sleep(delay);
                delay = std::cmp::min(delay * 2, Duration::from_millis(250));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Returns an isolated temp dir plus a Registry rooted at `<tmp>/runs`
    /// whose pids are all considered alive (mirrors Go's newTestRegistry
    /// override). The TempDir must outlive the Registry.
    fn test_registry() -> (TempDir, Registry) {
        let tmp = TempDir::new().unwrap();
        let mut r = Registry::new(tmp.path().join("runs"));
        r.alive = Arc::new(|_| true);
        (tmp, r)
    }

    /// Registry with the two records the Go `TestFind` setup writes (alpha /
    /// 1111 an hour old, beta / 2222 current).
    fn find_registry() -> (TempDir, Registry) {
        let (tmp, r) = test_registry();
        write_record(
            &r,
            "1111.json",
            &Record {
                pid: 1111,
                addr: "http://127.0.0.1:1111".to_string(),
                session_id: "alpha".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc() - Duration::from_secs(3600),
            },
        );
        write_record(
            &r,
            "2222.json",
            &Record {
                pid: 2222,
                addr: "http://127.0.0.1:2222".to_string(),
                session_id: "beta".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );
        (tmp, r)
    }

    /// Mirrors Go's writeRecord helper: writes the record JSON directly into
    /// the registry dir (bypassing Registry::write).
    fn write_record(r: &Registry, name: &str, rec: &Record) {
        fs::create_dir_all(r.dir()).unwrap();
        let buf = serde_json::to_vec(rec).unwrap();
        fs::write(r.dir().join(name), buf).unwrap();
    }

    /// Spawns a child that exits immediately (dead-pid stand-in for Go's
    /// `os.Args[0] -test.run=^$` re-exec).
    #[cfg(unix)]
    fn spawn_exiting_child() -> std::process::Child {
        std::process::Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .unwrap()
    }

    #[cfg(not(unix))]
    fn spawn_exiting_child() -> std::process::Child {
        std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .unwrap()
    }

    // registry_test.go — TestWriteAndList_RoundTrip

    #[test]
    fn test_write_and_list_round_trip() {
        let (_tmp, r) = test_registry();

        let rec = Record {
            pid: 1234,
            addr: "http://127.0.0.1:1234".to_string(),
            session_id: "sess-1".to_string(),
            agent: "root".to_string(),
            started_at: OffsetDateTime::now_utc(),
        };
        let cleanup = r.write(rec.clone()).unwrap();

        // Unix mode bits are not enforced on Windows.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let info = fs::metadata(r.dir().join("1234.json")).unwrap();
            assert_eq!(
                info.permissions().mode() & 0o777,
                0o600,
                "record must not be group- or world-readable"
            );
        }

        let records = r.list().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session_id, rec.session_id);
        assert_eq!(records[0].addr, rec.addr);

        cleanup();
        cleanup(); // safe to call twice

        let records = r.list().unwrap();
        assert!(records.is_empty());
    }

    // registry_test.go — TestWrite_RestrictsDirectoryPermissions

    #[cfg(unix)]
    #[test]
    fn test_write_restricts_directory_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, r) = test_registry();

        let cleanup = r
            .write(Record {
                pid: 1,
                addr: "http://127.0.0.1:1".to_string(),
                session_id: "s".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            })
            .unwrap();

        let info = fs::metadata(r.dir()).unwrap();
        assert_eq!(
            info.permissions().mode() & 0o777,
            0o700,
            "registry dir must not be world- or group-readable"
        );
        cleanup();
    }

    // registry_test.go — TestWrite_TightensExistingDirectoryPermissions

    #[cfg(unix)]
    #[test]
    fn test_write_tightens_existing_directory_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, r) = test_registry();
        fs::create_dir_all(r.dir()).unwrap();
        fs::set_permissions(r.dir(), fs::Permissions::from_mode(0o755)).unwrap();

        let cleanup = r
            .write(Record {
                pid: 1,
                addr: "http://127.0.0.1:1".to_string(),
                session_id: "s".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            })
            .unwrap();

        let info = fs::metadata(r.dir()).unwrap();
        assert_eq!(
            info.permissions().mode() & 0o777,
            0o700,
            "registry dir must be tightened to 0o700"
        );
        cleanup();
    }

    // registry_test.go — TestList_DropsStaleRecords

    #[test]
    fn test_list_drops_stale_records() {
        let (_tmp, mut r) = test_registry();
        r.alive = Arc::new(|pid| pid != 999999);

        write_record(
            &r,
            "999999.json",
            &Record {
                pid: 999999,
                addr: "x".to_string(),
                session_id: "y".to_string(),
                agent: String::new(),
                // 2024-01-01T00:00:00Z (Go time.Date(2024, 1, 1, ...UTC)).
                started_at: OffsetDateTime::from_unix_timestamp(1_704_067_200).unwrap(),
            },
        );

        let records = r.list().unwrap();
        assert!(records.is_empty());

        let err = fs::metadata(r.dir().join("999999.json")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    // registry_test.go — TestList_RealLiveness

    #[test]
    fn test_list_real_liveness() {
        let tmp = TempDir::new().unwrap();
        let r = Registry::new(tmp.path().join("runs"));

        let mut child = spawn_exiting_child();
        let dead_pid = i64::from(child.id());
        child.wait().unwrap();

        let live_pid = i64::from(std::process::id());
        write_record(
            &r,
            &format!("{live_pid}.json"),
            &Record {
                pid: live_pid,
                addr: "http://live".to_string(),
                session_id: "live".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );
        write_record(
            &r,
            &format!("{dead_pid}.json"),
            &Record {
                pid: dead_pid,
                addr: "http://dead".to_string(),
                session_id: "dead".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );

        let records = r.list().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session_id, "live");
    }

    // registry_test.go — TestLatest_PicksMostRecent

    #[test]
    fn test_latest_picks_most_recent() {
        let (_tmp, r) = test_registry();

        write_record(
            &r,
            "1.json",
            &Record {
                pid: 1,
                addr: "http://a".to_string(),
                session_id: "old".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc() - Duration::from_secs(3600),
            },
        );
        write_record(
            &r,
            "2.json",
            &Record {
                pid: 2,
                addr: "http://b".to_string(),
                session_id: "new".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );

        let rec = r.latest().unwrap().expect("a registered record");
        assert_eq!(rec.session_id, "new");
    }

    // registry_test.go — TestFind subcases

    #[test]
    fn test_find_empty_target_returns_latest() {
        let (_tmp, r) = find_registry();
        let rec = r.find("").unwrap();
        assert_eq!(rec.session_id, "beta");
    }

    #[test]
    fn test_find_by_pid() {
        let (_tmp, r) = find_registry();
        let rec = r.find("1111").unwrap();
        assert_eq!(rec.pid, 1111);
    }

    #[test]
    fn test_find_by_addr() {
        let (_tmp, r) = find_registry();
        let rec = r.find("http://127.0.0.1:1111").unwrap();
        assert_eq!(rec.session_id, "alpha");
    }

    #[test]
    fn test_find_by_addr_trims_trailing_slash() {
        let (_tmp, r) = find_registry();
        let rec = r.find("http://127.0.0.1:2222/").unwrap();
        assert_eq!(rec.session_id, "beta");
    }

    #[test]
    fn test_find_by_session_id_exact() {
        let (_tmp, r) = find_registry();
        let rec = r.find("alpha").unwrap();
        assert_eq!(rec.session_id, "alpha");
    }

    #[test]
    fn test_find_unknown_pid_errors() {
        let (_tmp, r) = find_registry();
        let err = r.find("999999999").unwrap_err();
        assert!(err.to_string().contains("no live run with pid"));
        assert!(err.is_no_run());
    }

    #[test]
    fn test_find_unknown_addr_errors() {
        let (_tmp, r) = find_registry();
        let err = r.find("http://nope").unwrap_err();
        assert!(err.to_string().contains("no live run at"));
        assert!(err.is_no_run());
    }

    #[test]
    fn test_find_unknown_session_id_errors() {
        let (_tmp, r) = find_registry();
        let err = r.find("zzz").unwrap_err();
        assert!(err.to_string().contains("no live run matches"));
        assert!(err.is_no_run());
    }

    // registry_test.go — TestFind_AmbiguousSessionID

    #[test]
    fn test_find_ambiguous_session_id() {
        let (_tmp, r) = test_registry();
        write_record(
            &r,
            "1.json",
            &Record {
                pid: 1,
                addr: "http://a".to_string(),
                session_id: "shared-1".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );
        write_record(
            &r,
            "2.json",
            &Record {
                pid: 2,
                addr: "http://b".to_string(),
                session_id: "shared-2".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );

        let err = r.find("shared").unwrap_err();
        assert!(err.to_string().contains("ambiguous"));
    }

    // registry_test.go — TestFind_ExactMatchBeatsSubstring

    #[test]
    fn test_find_exact_match_beats_substring() {
        let (_tmp, r) = test_registry();
        write_record(
            &r,
            "1.json",
            &Record {
                pid: 1,
                addr: "http://a".to_string(),
                session_id: "abc".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );
        write_record(
            &r,
            "2.json",
            &Record {
                pid: 2,
                addr: "http://b".to_string(),
                session_id: "abcd".to_string(),
                agent: String::new(),
                started_at: OffsetDateTime::now_utc(),
            },
        );

        let rec = r.find("abc").unwrap();
        assert_eq!(rec.session_id, "abc");
    }

    // registry_test.go — TestFind_EmptyRegistry

    #[test]
    fn test_find_empty_registry() {
        let (_tmp, r) = test_registry();

        let err = r.find("").unwrap_err();
        assert!(err.is_no_run());

        let err = r.find("123").unwrap_err();
        assert!(err.is_no_run());
    }

    // pid_other_test.go — TestPidAlivePermissionDenied

    #[cfg(unix)]
    #[test]
    fn test_pid_alive_permission_denied() {
        // Go overrides the signalProcess var to return EPERM (which needs a
        // process owned by another user); pass the probe error directly.
        assert!(
            pid_alive_with(1234, |_| Err(io::Error::from_raw_os_error(libc::EPERM))),
            "pid_alive must treat EPERM as alive"
        );
    }

    // pid_other_test.go — TestPidAliveRejectsNonPositive

    #[cfg(unix)]
    #[test]
    fn test_pid_alive_rejects_non_positive() {
        for pid in [0, -1] {
            assert!(!pid_alive(pid), "pid_alive({pid}) must be false");
        }
    }
}