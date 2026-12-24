# ru-configload

**Owns:** `crates/configload/**`, `docs/port/configload.md`.

**Port (Go, `../docker-agent/pkg/`):** `config` root (loader, validation, env/defaults, `config/sources`), `config/ocisource`, `oci`.
Schema types already live in `crates/config`; do not redo them.

**Reuse, don't duplicate:** `crates/config` (schema, versions, upgrade chain), `crates/platform-ext` (`content`, `remote`, `protect`, `gateway`), `crates/platform` (`environment`, `httpclient`, `userconfig`), `crates/support` (`paths`, `atomicfile`).

**Start with:** read `crates/configload/src/lib.rs` (empty stub), `pkg/config/*.go` and their tests. Port in this order: sources (file, URL, OCI), loader (version detect, upgrade, parse), validation, then `ocisource` + `oci`.

**Tests:** port every `*_test.go` in `pkg/config` root, `sources`, `ocisource`, `oci`. Copy `testdata/` byte for byte. Mock HTTP with `wiremock`, no real registries.

**Done when:** `ruagent-configload` exposes the loader API that `crates/teamloader` needs (`load`, sources, validation); the test ledger is complete; tests, clippy and fmt are clean. Report the public API to the coordinator.
