# Remaining work (single finisher agent)

Written by the coordinator after stopping the 8 port agents and the pusher on 2026-12-25. One agent (`ru-finisher`) does everything below, in order. **No new migration**: do not port any Go package, module or feature that is not already started. Items marked "not started" are listed only so they are not forgotten.

## Ground rules

- Every cargo command goes through `powershell -NoProfile -File scripts/cargo-gate.ps1 <cargo args>`. Never run bare `cargo`. Use `-p <crate>`, never `--workspace`.
- Clippy and rustfmt are not installed (Chocolatey Rust 1.97.1, no rustup). Gate = `check` + `test`, zero `rustc` warnings. Write "clippy/fmt not run" in commit bodies.
- Reference Go code: `../docker-agent` (read only).
- You are the only agent: you edit any crate and you run git. Commit per crate with Conventional Commits, push to `origin port/wip` only, never force, never push `main`.
- Do not commit the stray empty file `pipeline_test.rs` at the repo root. Delete it.
- Edit files with the edit tools. Never rewrite source files with PowerShell string surgery.

## State at handover

- `origin/port/wip` = local `HEAD` = `b439851` (12 commits). `origin/main` = `69487f1` ("chore: stop tracking build artifacts"), which is not in `port/wip`.
- Working tree: ~110 uncommitted paths. Whole new crates never committed: `crates/{tui,rag,eval,sandbox,server,acp}`. Uncommitted changes in `hooks`, `tools`, `model`, `platform`, `platform-ext`, `configload`, `mcp`, `support`, `teamloader`, `core`, `docs/port`, `scripts/cargo-gate.ps1`, `Cargo.lock`.
- **The workspace does not build**: `crates/model/src/provider/oaistream/adapter.rs:118` gives `E0063: missing fields start_usage and usage_attempts in initializer of MessageStreamResponse`. Everything that depends on `ruagent-model` fails with it.
- The last pusher round produced no commits because its test run waited 50 min for a cargo slot and timed out. If `cargo-gate.ps1` hangs, check for orphaned `cargo`/`rustc` processes holding a slot.
- Only `docs/port/hooks.md` has a `## Remaining work` section. The other agents stopped without writing one; the items below come from their ledgers and last reports.

## Step 1: make the workspace build

1. Fix `MessageStreamResponse` literals for the new core fields `usage_attempts` and `start_usage` (`crates/core/src/chat.rs` ~L470). Add `..Default::default()` where the literal lists every field. Candidates: `model` `provider/oaistream/adapter.rs:100,112,118`, `oaistream/adapter/tests.rs:24`, `anthropic/adapter.rs:369`, `openai/responses.rs:736`, `openai/responses/tests.rs:17,375`; `runtime` `testutil.rs:33-34`, `runtime/streaming/tests.rs:178,291`; `rag` `manager/tests.rs:488`; `eval` `evaluation/tests/support.rs:168`.
2. Same check for `Message.turn_scoped` and `MessageDelta.server_fallback` if they were added to core (grep `crates/core/src/chat.rs`).
3. `check -p <crate> --tests` for every crate, bottom-up in the dependency order of `PORTING.md`: support, core, config, platform, fake, model, platform-ext, configload, hooks, memory, tools, mcp, runtime, rag, teamloader, eval, sandbox, server, acp, tui, app, cli. Fix compile errors only; no new features.

## Step 2: finish partial work, per crate

Finish only what is listed. When a test is pending because its Go dependency is not ported, leave it pending in the ledger.

### hooks (`docs/port/hooks.md` "Remaining work")
- Round 1+2 edits never compiled: `builtins/{http_post,add_prompt_files,snapshot,redact_secrets,add_environment_info,mod}.rs`, `evaluator.rs`, `handler.rs`, `lib.rs`, deleted `interim.rs`, tests under `builtins/tests/` and `tests/`. Make them compile and pass. Expect fixes where tests still use the removed `Options::with_prompt_files`/`FsPromptFiles`, and in `redact_secrets` leg counts. Update ledger rows AddPromptFiles, redact_meta, redact_secrets Scrubs*.
- `support::path` / `support::shellpath` exist. Check them against `pkg/path/*_test.go` and `pkg/shellpath/shellpath_test.go`. Then replace the duplicate copies in `crates/tools/src/support/{path,shellpath}.rs`, `crates/platform/src/environment/{expand,path_util}.rs`, `crates/cli/src/compat/path.rs` with re-exports, if the behaviour matches (keep a copy where it differs and note why).
- Keep interim seams `builtins::unload::unload_url` and the `keep_awake` no-op.

### model (`docs/port/model.md`, section 7 and Dev 20-24)
- The provider_state helper move into core (`VisibleContentHash`, `AttachProviderState`, `ReplayableProviderState`, `ActiveToolLoopStart` from `model::provider::provider_state`) may be half done. Finish it with a re-export from the old path so callers compile, or revert to the model-only version. Pick whichever compiles with fewer changes.
- `ErrSchemaEnforcementFailed` sentinel in `crates/support/src/modelerrors.rs`: finish if started.
- Not started (do not do): rulebased, base/catalog gaps, gemini, vertexai, bedrock, dmr, models gateway, ChatGPT auth, attachments.

### runtime (`docs/port/runtime.md`)
- Seal assistant messages with `attach_provider_state` was queued, likely not started; do it only if the core helper exists after step 2/model, with one test.
- Ledger rows marked `partial` (store_test, dispatcher/approval/tool_cancel) stay partial.

### platform-ext (`docs/port/platform-ext.md`)
- `protect` (crypto: Ed25519, ECDSA P-256/384/521 + ECIES, RSA-PSS/OAEP, HMAC, HKDF, AES-256-GCM, PEM/OpenSSH keys, DSSE) was in progress when stopped. Check what exists in `crates/platform-ext/src/protect/`. If it compiles and its tests pass, keep it. If it is half-written, cut it back to the parts that are complete and tested and mark the rest pending. Conditions that still apply: no hand-written primitives, constant-time verify APIs, note RUSTSEC-2023-0071 (rsa Marvin) under Risks, never log keys.
- `content`, `remote`, `gateway`, `httpclient::ssrf`: done.

### configload (`docs/port/configload.md`)
- RuntimeConfig / gather / userconfig were next; check what exists. `platform::userconfig` is commented out in `crates/platform/src/lib.rs`: if the module compiles when enabled, enable it; otherwise leave it.
- Replace the `content`/`remote`/`gateway` trait seams with the real `platform-ext` modules only if it is a small wiring change.

### tools + mcp (`docs/port/tools.md`, `docs/port/mcp.md`)
- Last known: `tools` 412 tests (filesystem, shell, plan builtins), `mcp` 66 tests (core toolset, stdio, remote). `mcp creator` + gateway seam was in progress: finish or cut back to compiling.
- mcp ledger rows 17-22 still say "in progress" although the code landed: correct them.

### rag + server (`docs/port/rag.md`, `docs/port/server.md`)
- rag: done (168 tests); 4 pending tests wait for teamloader.
- server: api types (12 round-trip tests), `teamloader::servesafety` (3), `eventlog` (12) done. Session manager / routes / SSE were next; finish only a module that already has code and cut the rest to pending.

### eval + sandbox + acp (`docs/port/eval.md`, `sandbox.md`, `acp.md`)
- eval (181 tests) and sandbox (115) done.
- acp: crate started from the pinned schema (acp-go-sdk v0.13.5, protocol 1), most of the 355 Go tests pending. Make what exists compile and pass; leave the rest pending.

### tui (`docs/port/tui.md`)
- styles, markdown, latex, mermaid done (279 tests). `tui::tea` (bubbletea subset) and `bubbles::{key,help}` were in progress: finish to compiling with tests, or cut back.

## Step 3: commit and push

For each crate, once `test -p` passes: `git add -- crates/<name>`, then `git commit -m "feat(<name>): ..."` with "clippy/fmt not run" in the body. Then `docs(port): ...`, then `chore: update Cargo.lock` and `scripts/cargo-gate.ps1`. Push to `origin port/wip` after every few commits. Scan staged files for secrets before each commit (keys, tokens, passwords, JWT-like strings); never commit `.env` or `.mcp.json`.

A crate that cannot be made green without new migration: commit it anyway only if it compiles, with the failing test names in the commit body and in its ledger.

## Step 4: report

Write a short `## Status` section at the top of this file: crates pushed with test counts, crates not pushed and why, last pushed sha. Then tell the coordinator.
