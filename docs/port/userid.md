# ruagent-support::userid port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/userid/userid.go` | `src/userid.rs` (`Resolver`, `get`) | done |
| `pkg/userid/userid_test.go` | `src/userid.rs` tests | done (5 Go tests + 1 extra format test) |

## Patterns

- Go `sync.Mutex` + cached string → `Mutex<Option<String>>` (lock held across file I/O, same as Go).
- Go package-level `Get()` with lazy default resolver → `LazyLock<Resolver>` resolving via `paths::get_config_dir`.
- Go `uuid.NewV4().String()` → hand-rolled v4 generator with `rand` (version/variant bits set per RFC 4122).
- Go `validStoredUUID` (former-Google-parser leniency) → byte-level checker: 38-char strings strip one wrapping char each side, 45-char `urn:uuid:` (case-insensitive) prefix stripped, remainder must be loose 36-char hyphenated or 32-char bare hex.
- `save` mirrors Go: create parent dir 0700 (only when newly created, MkdirAll semantics), write file 0600 via `OpenOptionsExt::mode`.

## Deviations

- No `uuid` crate dependency: validation and generation are hand-rolled to exactly match the Go test-pinned lenient format acceptance (google/uuid's `parse_str` rejects forms like `x<uuid>y` that Go accepts via the 38-char strip).
- Go `os.MkdirAll(dir, 0700)` applies mode to created dirs only; Rust `create_dir_all` + explicit `set_permissions(0o700)` on newly created dirs only (pre-existing dirs untouched, matching Go).
- `Resolver::new` takes `impl Into<PathBuf>` instead of Go's `string`.

## Test coverage

All 5 Go test functions ported 1:1 (subtest tables kept as loops):
GeneratesAndPersistsUUID (incl. v4 version byte + RFC 4122 variant byte),
ReturnsExistingUUID (9 stored formats, no rewrite), RegeneratesOnEmptyFile,
CachesAcrossCalls, RegeneratesOnInvalidUUID (4 invalid formats).
Plus `test_valid_stored_uuid_formats` pinning the lenient parser directly.
