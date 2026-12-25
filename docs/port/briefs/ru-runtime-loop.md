# ru-runtime-loop (round 2: platform-ext pieces)

You are a fresh session. The previous session died (out-of-memory on this machine) in the middle of an edit to `crates/platform-ext/Cargo.toml` (adding RustCrypto dependencies). **First step: run `cargo metadata --no-deps` and `cargo check -p ruagent-platform-ext` and repair anything half-written** (invalid Cargo.toml, half-added modules).

**Done in round 1 (on disk, uncommitted or committed by the pusher):** `crates/runtime` (loop, fallback, compaction, approvals, hooks seam wiring, toolapproval, sessiontitle, modelpicker, plans; about 215 tests; see `docs/port/runtime.md` 'Frozen API' and 'Skipped Go runtime tests'), `platform::httpclient::ssrf` (9 tests), `platform-ext::gateway` (12), `platform-ext::content` (11).

**Owns:** `crates/runtime/**` (maintenance only), `docs/port/runtime.md`, `docs/port/platform-ext.md`, and these modules in `crates/platform-ext`: `content`, `remote`, `protect`, `gateway`, plus `crates/platform/src/httpclient` SSRF and redirect policies. `ru-hooks` owns `promptfiles`, `snapshot`, `skills`, `evaluator`, `attachment`: do not touch them.

**Remaining work, in order:**
1. Repair the build (above).
2. `remote` (Go `pkg/remote`) with its tests.
3. `protect` (Go `pkg/protect`): a real crypto port: Ed25519, ECDSA P-256/384/521 + ECIES, RSA-PSS/OAEP, HMAC, HKDF, AES-256-GCM, PEM PKCS1/PKCS8/SEC1 + OpenSSH keys, DSSE/in-toto. Approved crates: rsa 0.9, p256/p384/p521 0.13, ed25519-dalek 2, ssh-key 0.6, hmac, hkdf, aes-gcm, pkcs8/spki/pkcs1. Conditions: no hand-written primitives; port the Go tests and add cross-checks against data produced by Go code; constant-time verification APIs, never `==`, for MACs and tags; note RUSTSEC-2023-0071 (rsa Marvin) under Risks in `docs/port/platform-ext.md`; zeroize key material; never log keys or plaintext; pin versions.
4. Tell `ru-configload` the public APIs of `content`, `remote`, `protect`, `gateway` so it can replace its trait seams.

**Machine limits:** the machine is overloaded. Set `$env:CARGO_BUILD_JOBS="2"` before any cargo command, build with `-p` only, prefer `cargo check -p` while editing, run the full test suite only at milestones. Out-of-memory ('paging file too small'): wait 2 minutes, retry once with 1 job.

**Rules:** see `docs/port/briefs/README.md` (one agent per pane, no sub-agents, no state-changing git, honest ledgers, create `src/lib.rs` with any new crate's Cargo.toml). If your context runs low, stop at a module boundary, write hand-off notes into `docs/port/platform-ext.md`, and tell the coordinator.
