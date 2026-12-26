# ahptypes generator (development tool — not compiled by cargo)

`gen_ahptypes.py` generates the `gen_*.rs` wire types in the parent
directory from the Go `ahptypes` package (agent-host-protocol go client
v1.1.0). It is vendored so the port is reproducible and auditable; it is
never run by the build.

Inputs:

- Go source: `$AHPTYPES_DIR` (default: the go module cache at
  `~/go/pkg/mod/github.com/microsoft/agent-host-protocol/clients/go@v1.1.0/ahptypes`).
- `used_symbols.txt`: the transitive-closure seeds — every `ahptypes`
  symbol referenced by `docker-agent/pkg/ahphost` (extracted by grepping
  the Go host package), plus the `FORCE_INCLUDE` set baked into the
  script (corpus decode types + JsonRpc family).
- Round-trip corpus: vendored under `crates/serve/testdata/ahphost/types-round-trips/`
  (repo testdata convention — outside `src/`) from the version-matched `v1.1.0`
  tag tarball
  (`https://codeload.github.com/microsoft/agent-host-protocol/tar.gz/refs/tags/v1.1.0`,
  `types/test-cases/round-trips/`, 113 fixtures + KNOWN-FIDELITY-GAPS.md;
  MIT License, Copyright (c) Microsoft Corporation).
  The `main`-branch corpus has drifted past the v1.1.0 harness (5 extra
  types it cannot decode) — do not refresh from `main` without also
  extending `decode_and_reencode` in `../tests.rs`.

Run: `python3 gen_ahptypes.py` from anywhere; output lands in the parent
`types/` dir. Hand-written files (`common.rs`, `jsonrpc.rs`, `version.rs`,
`mod.rs`, `tests.rs`) are never overwritten.

Policies encoded in the script (see `docs/port/serve-ahphost.md` for the
rationale): open string enums get `Unknown(String)`; lenient unions get
`Unknown(Value)` + `Default = Unknown(Value::Null)`; strict unions get a
`Null` variant (Go nil-interface state: `Default`, marshals `null`,
unreachable from wire input — decode of `null`/missing/unknown disc
errors); every field is `#[serde(default)]` (Go decode is lenient —
`unknown_members.go`); `json.RawMessage` + omitempty →
`Option<serde_json::Value>`; `Extra` → `#[serde(flatten)] BTreeMap<String,
Value>`; the 4 variant-level forced-discriminator structs marshal through
a `…Wire` mirror (`FORCE_DISC`); Rust-keyword field names are `r#`-escaped
(incl. permanently-reserved `final` etc.); generated union enums carry
`#[allow(clippy::large_enum_variant)]` with a justifying comment (boxing
deferred to a perf pass). Output order is deterministic (`sorted(seen)`;
no set-iteration order leaks into emitted files).
