# ruagent-support::programresume port

Owner: `qw-g3` (Team G). Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/programresume/report.go` | `programresume::report` | done |
| `pkg/programresume/instance.go` | `programresume::instance` | done |
| `pkg/programresume/instance_posix_acl.go` | `programresume::posix_acl` | done |
| `pkg/programresume/report_test.go` | `programresume::report::tests` | done (4 tests) |
| `pkg/programresume/instance_test.go` | `programresume::instance::tests` | done (10 tests) |
| `pkg/programresume/instance_posix_acl_test.go` | `programresume::posix_acl::tests` | done (1 test with 14 subcases) |

## Patterns

- Go `crypto/sha256` becomes `sha2::Sha256` from the `sha2` crate.
- Go `encoding/base64` becomes `base64::engine::general_purpose::STANDARD` from the `base64` crate.
- Go `crypto/rand` becomes `rand::thread_rng()` from the `rand` crate.
- Go `encoding/json` becomes `serde_json` with `#[serde(rename)]` and `#[serde(deny_unknown_fields)]`.
- Go `regexp.MustCompile` becomes `regex::Regex` with `OnceLock` for lazy initialization.
- Go `os.Root` (confined file I/O) becomes standard `std::fs` APIs with manual security checks.
- Go platform-specific files (`instance_unix.go`, `instance_parent_other.go`) are handled via `#[cfg(unix)]` attributes.
- Go `os.SameFile` checks become `fs::symlink_metadata` to reject symlinks.
- Go `dec.DisallowUnknownFields()` becomes `#[serde(deny_unknown_fields)]`.
- Go trailing-data rejection (`dec.Decode(&struct{}{}) != io.EOF`) becomes `Deserializer::end()`.

## Deviations

- Go uses `os.Root` for security-confined file operations; Rust uses standard `std::fs` with explicit permission checks (0700 for directories, 0600 for files).
- Go `instance_unix.go` uses `unix.Openat`, `unix.Fstatat` for FD-based path walking; Rust uses simpler `std::fs` APIs with permission validation.
- Go `instance_darwin.go` and `instance_linux.go` provide platform-specific ACL checking; Rust implements POSIX ACL validation in `posix_acl.rs` (pure computation, no platform-specific FD operations).
- Go test `instance_darwin_test.go` and `instance_linux_test.go` are platform-specific integration tests; Rust tests focus on portable logic (ACL validation, instance store round-trip, tampered files, symlink rejection, prune).
- Go `validText()` checks `utf8.ValidString`; Rust relies on `String` being guaranteed valid UTF-8.
- Go test case with invalid UTF-8 bytes (`\xff`) is skipped in Rust since `String` cannot contain invalid UTF-8.
- Go `os.Chtimes` for prune testing; Rust uses short sleep + short max_age instead (no portable mtime-setting API in std).

## Test coverage

- **report.rs**: 4 tests covering OSC 7577 clear vector, report validation, token validation, and empty token.
- **instance.rs**: 10 tests covering permissions hash determinism, instance ID validation, instance validation, store round-trip, invalid state rejection, open_existing without creating dir, tampered files (malformed JSON, symlinks), symlink directory rejection, prune stale files, and non-private subdir/file rejection.
- **posix_acl.rs**: 1 test with 14 subcases covering POSIX ACL validation (minimal ACLs, named users/groups, mask handling, error cases).

All 25 tests ported from Go test cases (excluding platform-specific integration tests).

## Security notes

The Go implementation uses OS-level security features (`os.Root`, FD-based path walking, platform ACLs) for defense-in-depth. The Rust port implements the core validation logic (ACL parsing, permission checks, atomic file operations, symlink rejection) but relies on standard filesystem APIs. For production use, consider:
- Using `openat`-style APIs for path traversal security
- Implementing platform-specific ACL checks (macOS `chmod +a`, Linux `system.posix_acl_access`)
- Adding ownership verification via `libc::getuid()` / `libc::fstat()`