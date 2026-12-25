# Port: `crates/platform` — ru-platform-b modules

Owner: ru-platform-b. Covers the modules that were commented out in
`crates/platform/src/lib.rs`: `useragent`, `cache`, `upstream`, `attachment`,
`promptattach`, `hubauth`, `telemetry`, `desktop` (and `js`/`harness` only if
feasible). Sources (docker-agent, read-only): `pkg/<name>` → same-named Rust
module.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/useragent` (`useragent.go`) | `useragent` | done |
| `pkg/cache` (`cache.go`, `lock_unix.go`, `lock_windows.go`) | `cache` | done |
| `pkg/upstream` | pending | |
| `pkg/attachment` | pending | |
| `pkg/promptattach` | pending | |
| `pkg/hubauth` | pending | |
| `pkg/telemetry` | pending | |
| `pkg/desktop` | pending | |

## Tests

| Module | Tests | Notes |
|---|---|---|
| `useragent` | 7 | Go `TestSetIdentity` + desktop-seam/override/replace edges; global provider state under `crate::test_lock` |
| `cache` | 24 | All 16 Go `cache_test.go` tests 1:1 (subtests of `storeMakesSiblingEntriesVisible` split into two) + 5 edge tests (empty file, JSON null/bad shapes, deleted file, trim-before-lower, sibling-key preservation); threads for the concurrency tests; no global state touched, so no `test_lock` needed |

## Deviations

- `useragent`: Go's `Header` package var → `header()` fn (OnceLock, computed
  once). Go's `SetIdentity` is synchronous; the Rust port is async because
  the Desktop version lookup is an HTTP call. `pkg/desktop` is not ported
  yet, so `desktop.GetVersion` goes through a settable `DesktopVersion`
  provider seam (default: none → empty, matching Go when Desktop is down);
  the `desktop` module will install the real provider when it lands.
  GOOS/GOARCH are mapped to Go names (`macos`→`darwin`, `x86_64`→`amd64`,
  `aarch64`→`arm64`) so the header string matches Go byte-for-byte.
  Pre-existing (not touched here): `httpclient::user_agent()` uses
  `CARGO_PKG_VERSION` and raw Rust OS/ARCH consts instead of the injected
  app version — ru-model owns that dir.
- `cache`: Go's `lock_js.go` (wasm no-op lock) not ported — the crate does
  not target wasm; `fs4` covers unix flock + Windows LockFileEx. Go's
  `isTransientSharingViolation` (Windows-only torn-write test tolerance)
  not ported — POSIX renames never make the destination unopenable, so the
  torn-file test only tolerates `NotFound` as on unix Go. JSON files are
  written with sorted keys (BTreeMap) to match Go's `encoding/json` map
  ordering; JSON `null` loads as empty (Go `json.Unmarshal` nil-map
  semantics, via `Option<HashMap>`). API stays synchronous like Go
  (blocking `std::fs` + blocking flock). `New` returning `(nil, nil)` when
  disabled → `Result<Option<Cache>>`.

Validation: `cargo test -p ruagent-platform` (never --workspace).