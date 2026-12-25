# ruagent-support::runregistry port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/runregistry/registry.go` (`Record`) | `src/runregistry.rs` (`Record`) | done |
| `pkg/runregistry/registry.go` (`ErrNoRun` + wrapped `fmt.Errorf` variants) | `src/runregistry.rs` (`Error`, `Error::is_no_run`) | done |
| `pkg/runregistry/registry.go` (`Registry`, `New`, `Default`, `Dir`, `Write`, `List`, `Latest`, `Find`) | `src/runregistry.rs` (`Registry::new`, `Default`, `dir`, `write`, `list`, `latest`, `find`) | done |
| `pkg/runregistry/registry.go` (`removeRecord`, `removeRetryTimeout`) | `src/runregistry.rs` (`remove_record`, `REMOVE_RETRY_TIMEOUT`) | done |
| `pkg/runregistry/pid_other.go` (`pidAlive`, `signalProcess`) | `src/runregistry.rs` (`pid_alive`, `pid_alive_with`, `kill_probe`) | done |
| `pkg/runregistry/pid_windows.go` (`pidAlive` via SYNCHRONIZE handle) | `src/runregistry.rs` (`#[cfg(not(unix))] pid_alive` stub) | stub (see Deviations) |
| `pkg/runregistry/remove_other.go` (`isTransientRemoveErr` = false) | `src/runregistry.rs` (`#[cfg(unix)] is_transient_remove_err`) | done |
| `pkg/runregistry/remove_windows.go` (`isTransientRemoveErr` via Win32 codes) | `src/runregistry.rs` (`#[cfg(not(unix))] is_transient_remove_err`, raw Win32 codes 32/5) | done (std-only) |
| `pkg/runregistry/registry_test.go` | `src/runregistry.rs` tests | done (10/10 funcs; `TestFind`'s 8 subcases as 8 tests) |
| `pkg/runregistry/pid_other_test.go` | `src/runregistry.rs` tests | done (2/2, `cfg(unix)`) |
| `pkg/runregistry/pid_windows_test.go` | — | not ported (Windows-only, see Deviations) |
| `pkg/runregistry/remove_windows_test.go` | — | not ported (Windows-only, see Deviations) |

## Dependencies added

- `time = { version = "0.3", features = ["serde-human-readable"] }` — Go `time.Time` for `Record.StartedAt`. `serde-human-readable` (implies `serde` + `formatting` + `parsing`) makes JSON serialize `OffsetDateTime` as an RFC3339 **string**, matching Go's `time.Time` JSON; plain `serde` would emit a 9-element tuple instead. Already locked in the workspace tree (via `boa_engine` ← platform) at 0.3.55; `serde_core` (needed by time's serde support) is likewise already locked. Adding it as a direct dep pulls **zero new packages** (`formatting`/`parsing` forward only to `time-macros` when the unused `macros` feature is on).
- `libc = "0.2"` — `kill(pid, 0)` liveness probe (Go `syscall.Kill`). Already locked at 0.2.192; plain (non-target-specific) dep matches repo precedent (`crates/cli`, `crates/eval`, `crates/platform`, `crates/sandbox`). `libc::` references are inside `cfg(unix)` blocks only.

## Patterns

- `atomicfile.Write(path, bytes.NewReader(buf), 0o600)` → `atomicfile::write(path, Cursor::new(buf), 0o600)` (same crate, `src/atomicfile.rs`).
- `os.MkdirAll(dir, 0o700)` → `fs::create_dir_all` + immediate `tighten_dir_mode` (stat + chmod-to-0700, best-effort with `tracing::warn` on failure) — mirrors Go's stat/chmod block statement-for-statement. Go's `MkdirAll` applies 0700 at creation; std's `create_dir_all` uses 0777&~umask, so the tighten step always runs for freshly created dirs too (final state identical: 0700).
- `os.ReadDir` (sorted) → `fs::read_dir` collected then `sort_by_key(file_name)` — std's iteration order is unspecified; sorting keeps `Latest` ties and ambiguous-session message order deterministic (Go relies on ReadDir's sort for both).
- Go `slices.MaxFunc` keeps the FIRST maximum on ties (`Iterator::max_by` keeps the LAST) → manual fold with strict `>` in `latest`.
- Go `strconv.Atoi` → `str::parse::<i64>` (same overflow/`+`/`-` semantics; overflow falls through to http/session matching, same as Go).
- Go `errors.Is(err, ErrNoRun)` → `Error::is_no_run()` walking the `source()` chain; wrapped variants (`NoRunPid`/`NoRunAt`/`NoRunMatches`) carry `Box<dyn Error>` = `Error::NoRun` as source, mirroring `fmt.Errorf("...: %w", ErrNoRun)`.
- Go's overridable `signalProcess` var → `pid_alive_with(pid, probe)` injectable probe (tests pass an `EPERM` error directly instead of mutating a global).
- `Registry.alive` is a private `Arc<dyn Fn(i64) -> bool + Send + Sync>` field; same-module tests override it (`Arc::new(|_| true)`), mirroring Go's `r.alive = func(int) bool { return true }`.
- Go `(Record, bool, error)` from `Latest` → `Result<Option<Record>, Error>` (`None` = empty registry, `Err` = io error).
- Go `Write` returning `(func(), error)` → `Result<Box<dyn Fn()>, Error>`; the closure calls `remove_record`, which is idempotent (`NotFound` → return), so "safe to call more than once" holds.
- `removeRecord` retry loop: 5s deadline, 10ms→250ms doubling backoff, `Instant`-based deadline (Go `time.Now().After(deadline)`).

## Deviations

- **User-facing `ErrNoRun` text adapted**: Go says "no live **docker-agent** run found; start one with: **docker-agent** run --listen 127.0.0.1:0"; Rust says "ruagent" (matches the `ruagent run` CLI naming in `crates/cli/src/cmd/root/alias.rs`). The variant prefixes asserted by Go tests ("no live run with pid", "no live run at", "no live run matches", "ambiguous") are unchanged.
- **`Record` serde strictness**: Go `json.Unmarshal` tolerates a missing `pid`/`started_at` (zero values); Rust requires both (serde `default` is on `addr`/`session_id`/`agent` only — `OffsetDateTime` has no zero value). A record missing `pid`/`started_at` is skipped by `list` instead of being kept with zero values. Not observable in any Go test.
- **Windows `pid_alive` is a stub**: Go polls a `SYNCHRONIZE` process handle (`pid_windows.go`); std cannot open/wait arbitrary process handles without the `windows` crate (not a workspace dep, not compile-verifiable on this host). The stub assumes positive pids are alive — the safe direction (wrongly pruning a live run's record is worse than keeping a stale one; `List` never prunes live pids).
- **Windows-only Go tests not ported** (platform stubs, per mgr-g):
  - `TestPidAliveAccessDenied` (`pid_windows_test.go`) — needs `windows::OpenProcess` + `ERROR_ACCESS_DENIED`; the Rust probe is injectable (`pid_alive_with`) but the EPERM branch is the only probe-error path exercised on this host.
  - `TestWriteCleanupRetriesWhileRecordIsHeld` (`remove_windows_test.go`) — needs a real Windows sharing violation (an open descriptor without `FILE_SHARE_DELETE` blocking `DeleteFile`); on Unix, unlinking an open file succeeds, so `is_transient_remove_err` is `false` and there is nothing to retry. The retry loop itself (deadline + doubling backoff) is ported and compiles on all platforms.
- **Unix dir-mode window**: Go creates the registry dir with mode 0700 directly; Rust's `create_dir_all` creates it 0777&~umask (typically 0755) and the `tighten_dir_mode` chmod follows immediately. Final permissions identical (0700); a microsecond-wide window differs.
- **`Latest` tie-breaking**: documented above (first-max fold); Go's `slices.MaxFunc` semantics preserved exactly.

## Test coverage — Go `func Test` count ↔ Rust tests (gate step)

`registry_test.go`: **10** `func Test`, of which `TestFind` has **8** `t.Run` subcases → 17 Rust tests:

| Go | Rust |
|---|---|
| `TestWriteAndList_RoundTrip` | `test_write_and_list_round_trip` |
| `TestWrite_RestrictsDirectoryPermissions` | `test_write_restricts_directory_permissions` (`cfg(unix)`) |
| `TestWrite_TightensExistingDirectoryPermissions` | `test_write_tightens_existing_directory_permissions` (`cfg(unix)`) |
| `TestList_DropsStaleRecords` | `test_list_drops_stale_records` |
| `TestList_RealLiveness` | `test_list_real_liveness` |
| `TestLatest_PicksMostRecent` | `test_latest_picks_most_recent` |
| `TestFind`/`empty target returns latest` | `test_find_empty_target_returns_latest` |
| `TestFind`/`by pid` | `test_find_by_pid` |
| `TestFind`/`by addr` | `test_find_by_addr` |
| `TestFind`/`by addr trims trailing slash` | `test_find_by_addr_trims_trailing_slash` |
| `TestFind`/`by session id exact` | `test_find_by_session_id_exact` |
| `TestFind`/`unknown pid errors` | `test_find_unknown_pid_errors` |
| `TestFind`/`unknown addr errors` | `test_find_unknown_addr_errors` |
| `TestFind`/`unknown session id errors` | `test_find_unknown_session_id_errors` |
| `TestFind_AmbiguousSessionID` | `test_find_ambiguous_session_id` |
| `TestFind_ExactMatchBeatsSubstring` | `test_find_exact_match_beats_substring` |
| `TestFind_EmptyRegistry` | `test_find_empty_registry` |

`pid_other_test.go`: **2** `func Test`, no subcases → 2 Rust tests (`cfg(unix)`):

| Go | Rust |
|---|---|
| `TestPidAlivePermissionDenied` | `test_pid_alive_permission_denied` |
| `TestPidAliveRejectsNonPositive` | `test_pid_alive_rejects_non_positive` |

Windows-only (not ported, documented above): `pid_windows_test.go` **1** (`TestPidAliveAccessDenied`), `remove_windows_test.go` **1** (`TestWriteCleanupRetriesWhileRecordIsHeld`).

Unix-applicable total: **12** Go `func Test` + **8** `TestFind` subcases = 20 test units → **19** Rust `#[test]` fns (the 8 subcases are 8 separate fns; `TestFind`'s shared setup lives in `find_registry`).