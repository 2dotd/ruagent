# ru-hooks (round 2: platform-ext pieces)

You are a fresh session. The previous session died (out-of-memory on this machine) while rewriting `crates/hooks/src/builtins/http_post.rs` with a PowerShell script (replacing the interim copy of `NewSafeClient` with `platform::httpclient::new_safe_client` and `guard_url`). **First step: run `cargo metadata --no-deps` and `cargo check -p ruagent-hooks` and repair anything half-written**, especially `http_post.rs`. The last committed version of that file is on branch `port/wip` if you need to compare (`git show port/wip:crates/hooks/src/builtins/http_post.rs`; read only, no state-changing git).

**Done in round 1:** `crates/hooks` (engine, builtins, 293 tests, `docs/port/hooks.md`), `platform::evaluator` (in `crates/platform/src/evaluator`), `platform-ext::{promptfiles, snapshot}`, core proposal for `ProviderState`/`CompactionResult` (applied by the coordinator).

**Owns:** `crates/hooks/**`, `docs/port/hooks.md`, `docs/port/platform-ext.md` (skills/attachment sections), and these modules: `platform-ext::{promptfiles, snapshot, skills}`, `platform::{evaluator, attachment}`, `support::{shellpath, path}` (approved: new files plus `pub mod` lines in `crates/support/src/lib.rs`, targeted edit). `ru-runtime-loop` owns `content`, `remote`, `protect`, `gateway`: do not touch them.

**Remaining work, in order:**
1. Repair the build (above) and finish switching `http_post` to the shared safe client.
2. `support::shellpath` and `support::path` (IsWithin, ExpandPath, ExpandWorkingDir, ExpandEnvRefs, NormalizeEnvRefs, ExpandHomeDir) with their Go tests; then delete the interim copies in hooks.
3. `platform-ext::skills` (Go `pkg/skills`, 87 tests).
4. `platform::attachment` (Go `pkg/attachment`); `ru-memory-model` has a `DocumentConverter` seam waiting for it; tell it when public.
5. `toolinstall` leftovers, `keepawake`, `evaluator/provider` only if still unported.

**Machine limits:** the machine is overloaded. Set `$env:CARGO_BUILD_JOBS="2"` before any cargo command, build with `-p` only, prefer `cargo check -p` while editing, run the full test suite only at milestones. Out-of-memory ('paging file too small'): wait 2 minutes, retry once with 1 job. Never rewrite source files with PowerShell string surgery; use the edit tools.

**Rules:** see `docs/port/briefs/README.md` (one agent per pane, no sub-agents, no state-changing git, honest ledgers). If your context runs low, stop at a module boundary, write hand-off notes into `docs/port/hooks.md`, and tell the coordinator.
