LOGIC: 32/32 Go funcs = 100% (pkg/memory/database, inmemory, sqlite; lock_unix/lock_windows via fs4). N/A by design: lock_js.go (3 funcs, js/wasm build has no file locks).

# Port: `crates/memory` (owner: ru-memory-model)

Source (docker-agent, read-only): `pkg/memory/database/**`. SQLite helpers come from `ruagent_support::sqliteutil` (port of `pkg/sqliteutil`, added by ru-memory-model with coordinator approval).

## 1. Go structure → Rust modules

| Go file | Rust | Status |
|---|---|---|
| `database/database.go` (`UserMemory`, `Database`, `ErrEmptyID`, `ErrMemoryNotFound`) | `database` (`mod.rs`) | ported |
| `database/lock.go`, `lock_unix.go`, `lock_windows.go`, `lock_js.go` | `database::lock` (`FileLock`, `lock_path_for_database`) | ported; OS locking via `fs4` (flock / LockFileEx). js/wasm build not applicable |
| `database/inmemory/inmemory.go` | `database::inmemory::Database` | ported |
| `database/sqlite/sqlite.go` | `database::sqlite::MemoryDatabase` | ported |
| `pkg/sqliteutil/sqlite.go` | `ruagent_support::sqliteutil` | ported (see support notes below) |

## 2. Design patterns and how they map

| Go | Rust |
|---|---|
| `Database` interface | `#[async_trait] trait Database: Send + Sync`, every method takes `&ruagent_core::Context` |
| Sentinel errors + `fmt.Errorf("%w: %s", Err…, id)` | `database::Error` variants (`EmptyId`, `MemoryNotFound(id)`, `DuplicateId(id)`, `Cancelled`, lock/sqlite variants) with the same message text; `From<Error> for ruagent_core::Error` (`Cancelled` → `Cancelled`) |
| `context.Context` cancellation | `Context::cancel`. Checked before work, while waiting for the file/process lock, and while a statement runs (cancellation calls rusqlite's `InterruptHandle`, the analogue of `ExecContext`) |
| `database/sql` pool with `MaxOpenConns=1` | one `rusqlite::Connection` behind `Arc<std::sync::Mutex>`, run on `spawn_blocking` |
| Lazy `ensureDB` under `m.mu` | `tokio::sync::Mutex<Option<Conn>>`; open + migration run under the `FileLock`, as in Go |
| `withWriteLock` | `MemoryDatabase::with_write_lock`: ensure DB, take `FileLock`, run closure, unlock |
| `processLocks sync.Map` of 1-slot channels | global `HashMap<PathBuf, Arc<Semaphore(1)>>` keyed by absolute path |
| `defer lock.Unlock()` | explicit `unlock().await`; the held state also releases on drop, covering futures dropped mid-call |
| OTel spans `memory.{op}` and `retrieval memory` | `tracing` debug spans with the same names/attributes (`cagent.memory.op`, `gen_ai.data_source.id`, `cagent.memory.category`, result count) |

## 3. Behaviours preserved

- Schema and SQL are byte-identical: `CREATE TABLE IF NOT EXISTS memories (id TEXT PRIMARY KEY, created_at TEXT, memory TEXT)` then `ALTER TABLE memories ADD COLUMN category TEXT DEFAULT ''`, ignoring only "duplicate column name". Existing Go databases open unchanged (test `schema_is_identical_to_go`, `migration_upgrades_legacy_schema`).
- Constructor never touches the filesystem. The DB opens on first use.
- Lock file `memory.lock` sits next to the DB, is created 0600 in a 0700 dir and is never deleted. Retry interval 10 ms.
- Search: whitespace-split words AND-ed with `LOWER(memory) LIKE LOWER(?) ESCAPE '\'`, `\ % _` escaped, so they match literally; category compared with `LOWER(category) = LOWER(?)`; empty query/category disables the filter. sqlite `LOWER` folds ASCII only, inmemory folds Unicode (documented in Go too).
- Update keeps `created_at`; zero rows → `memory not found: <id>`. Delete of a missing ID is not an error. Empty ID → `memory ID cannot be empty` (add/update).
- Inmemory: insertion order, returns copies, duplicate ID → `memory ID already exists: <id>`.
- `Close` runs `PRAGMA wal_checkpoint(TRUNCATE)` then closes; calling it twice is fine, and the DB reopens lazily after close.

## 4. Deviations

1. **Empty results are an empty `Vec`**, not Go's nil slice.
2. **Duplicate ID in sqlite** is the raw sqlite `UNIQUE constraint failed` error, same as Go (only inmemory has `DuplicateId`).
3. **`Close` is async** (`close().await`): the connection slot is a tokio mutex, as `ensure_db` awaits the file lock while holding it. If an in-flight call still holds the connection, `close` checkpoints and the handle closes when that call finishes (Go `CloseDB` waits up to 5 s).
4. **No conversation-id baggage on spans**: `pkg/telemetry/genai` is not ported; span names and other attributes match.
5. **`FileLock::unlock` is async** because the held state is behind a tokio mutex (Go holds `l.mu` across the whole wait in `Lock`).

### sqliteutil notes (`crates/support/src/sqliteutil.rs`)
- `open_db(path) -> Connection`: mkdir 0700, `busy_timeout=5000`, `journal_mode` WAL (DELETE when `SANDBOX_VM_ID` is set), `foreign_keys=1`. CANTOPEN goes through `diagnose_db_open_error` with Go's message text. Re-exports `rusqlite` so dependants share one build.
- `close_db`: Go waits for checked-out pool connections; an owned `Connection` cannot be in use while closed, so it just closes. `TestCloseDB_WaitsForInFlightConnection` is therefore skipped.
- `is_transient_error`: Go's `context.Canceled/DeadlineExceeded` map to SQLITE_INTERRUPT (cancellation via `InterruptHandle`) and `tokio::time::error::Elapsed`; plus SQLITE_BUSY/LOCKED. Walks `source()` chains and unwraps `sqliteutil::Error::Sqlite`.
- Env-dependent tests call an internal `open_db_with_journal_mode` instead of mutating `SANDBOX_VM_ID` (env mutation races with parallel tests).

## 5. Deferred

Nothing in `pkg/memory`. Telemetry baggage waits on a `genai` port.

## 6. Test ledger

### database/lock_test.go
| Go | Rust | Status |
|---|---|---|
| TestFileLockRoundTripPersistsLockFile | database::lock::tests::file_lock_round_trip_persists_lock_file | ported |
| TestFileLockSerializesAcrossProcesses (+ TestFileLockHelperProcess) | …::file_lock_serializes_across_processes (+ file_lock_helper_process) | ported (re-exec test binary with `--exact`) |
| — | lock_serializes_within_process, lock_wait_honours_cancellation, lock_with_cancelled_ctx_fails_fast, lock_is_reentrant_and_unlock_idempotent, dropping_held_lock_releases_it, creates_missing_lock_dir, lock_path_for_database_is_sibling | new |

### database/inmemory/inmemory_test.go
| Go | Rust | Status |
|---|---|---|
| TestAddMemory | database::inmemory::tests::test_add_memory | ported |
| TestGetMemories | …::test_get_memories | ported |
| TestDeleteMemory | …::test_delete_memory | ported |
| TestSearchMemories (13 rows) | …::test_search_memories | ported (labelled loop) |
| TestUpdateMemory (3 subtests) | …::test_update_memory | ported |
| TestDatabaseOperationsWithCanceledContext | …::test_database_operations_with_canceled_context | ported |
| TestConcurrentAddsPreserveAllRows | …::test_concurrent_adds_preserve_all_rows | ported (tokio multi-thread) |
| TestConcurrentReadsDuringWrites | …::test_concurrent_reads_during_writes | ported |
| — | …::unicode_search_folds_case | new |

### database/sqlite/sqlite_test.go
| Go | Rust | Status |
|---|---|---|
| TestNewMemoryDatabase | database::sqlite::tests::test_new_memory_database | adapted: invalid path is "under a regular file" instead of `/:invalid:path`, which succeeds as root |
| TestAddMemory | …::test_add_memory | ported |
| TestAddMemoryWithCategory | …::test_add_memory_with_category | ported |
| TestGetMemories | …::test_get_memories | ported (also asserts order) |
| TestDeleteMemory | …::test_delete_memory | ported |
| TestSearchMemories (8 subtests) | …::test_search_memories | ported, reuses the inmemory 13-row table (superset) |
| TestUpdateMemory | …::test_update_memory | ported |
| TestMigrationAddsCategory | …::test_migration_adds_category | ported |
| TestDatabaseOperationsWithCanceledContext | …::test_database_operations_with_canceled_context | ported |
| TestMemoryDatabaseUsesWALAndBusyTimeout | …::test_memory_database_uses_wal_and_busy_timeout | adapted: expectation derived from `SANDBOX_VM_ID` instead of setting it |
| TestDatabaseWithMultipleInstances | …::test_database_with_multiple_instances | ported |
| TestConcurrentAddsPreserveAllRows | …::test_concurrent_adds_preserve_all_rows | ported (8 instances, one file) |
| TestConcurrentReadsDuringWrites | …::test_concurrent_reads_during_writes | ported |
| TestWriteCreatesPersistentLockFile | …::test_write_creates_persistent_lock_file | ported |
| — | migration_upgrades_legacy_schema, schema_is_identical_to_go, search_statement_matches_go, search_backslash_is_literal, search_lower_folds_ascii_only, canceled_context_after_open_still_fails, close_is_idempotent_and_reopens_lazily, unicode_and_quotes_round_trip | new |
| — | database::tests::{user_memory_json_tags_match_go, missing_category_deserializes_empty, sentinel_messages_match_go, cancelled_maps_to_core_cancelled} | new |

### pkg/sqliteutil/sqlite_test.go → `ruagent_support::sqliteutil::tests`
| Go | Rust | Status |
|---|---|---|
| TestOpenDB_UsesWALOnHost | open_db_uses_wal_on_host | adapted (no env mutation) |
| TestOpenDB_UsesDeleteJournalInSandbox | open_db_uses_delete_journal_in_sandbox | adapted (no env mutation) |
| TestOpenDB_ConvertsExistingWALInSandbox | open_db_converts_existing_wal_in_sandbox | adapted (no env mutation) |
| TestIsTransientError | is_transient_error_basic, is_transient_error_timeout | adapted (cancel → SQLITE_INTERRUPT, deadline → tokio Elapsed) |
| TestIsTransientError_SQLiteBusy | is_transient_error_sqlite_busy | ported |
| TestCloseDB_WaitsForInFlightConnection | — | skipped: an owned `Connection` cannot be closed while in use (ownership enforces it) |
| TestCloseDB_IdleReturnsImmediately | close_db_idle_returns_immediately | ported |
| — | journal_mode_selection, open_db_sets_busy_timeout_and_foreign_keys, open_db_creates_missing_parent_dirs, open_db_parent_is_a_file_fails, checkpoint_and_close_removes_wal, diagnose_missing_dir, diagnose_not_a_directory, diagnose_existing_dir_keeps_original | new |

## 7. Validation

- `cargo test -p ruagent-memory`: 45/45 pass. `cargo test -p ruagent-support --lib`: sqliteutil 15/15 pass.
- clippy/fmt not run (not installed on this machine's toolchain; coordinator informed).
