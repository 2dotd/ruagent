# Waves 3–7: agent briefs

Owner: `ru-plan`. Companion to [INVENTORY.md](INVENTORY.md) and PORTING.md (v2 layout). Every brief is launch-ready: scope, what must be ready first, test counts, risks, first steps.

Numbers come from `go list -json` + grep over `docker-agent/` (scripts: `stats.py`, `waves.py`, `wgen.py` in the ru-plan scratchpad). "Must be ready first" lists every Go package the scope imports directly, resolved to its owning crate under PORTING.md v2.

General rules for all wave 3–7 agents (on top of PORTING.md):
- Before you start, check that every crate in your "must be ready first" list exports the Go symbols you use. If one doesn't, send the coordinator the exact signature you need. Don't add a local shim that copies another crate's logic.
- Copy `testdata/` byte-for-byte. `.golden` files are compared byte-exact through the shared golden helper (`UPDATE_GOLDEN=1` rewrites them).
- Wire formats (HTTP API, SSE events, protocol JSON-RPC, on-disk JSON/YAML/SQLite) must stay compatible with Go-produced data. Add at least one round-trip test per wire type, using JSON copied from the Go tests.
- Port synctest tests with `#[tokio::test(start_paused = true)]`. Code under test must use `tokio::time` or an injected clock.

---

## 0. Blockers to resolve before wave 3 launches

Found while resolving the wave 3–7 imports against PORTING.md v2.

### 0.1 28 Go packages have no owner, and wave 1 already needs them

These packages were "platform part B" in INVENTORY §1/§7. PORTING.md v2 lists only `environment`, `httpclient`, `chatgpt`, `modelsdev` and `modelinfo` under `crates/platform`. **Total: 17,762 LOC, 615 test funcs.**

| Package | LOC | Tests | Imported by (non-TUI) |
|---|--:|--:|---|
| `telemetry/genai` | 2,307 | 19 | model/provider (+anthropic, bedrock), hooks, runtime, runtime/toolexec, memory/sqlite, rag, sessiontitle, tools/builtin/{agent,lsp}, codemode, a2a, evaluation |
| `toolinstall` | 1,861 | 102 | tools/builtin/lsp, tools/mcp, sandbox/kit |
| `skills` | 1,761 | 87 | hooks/builtins, tools/builtin/skills, tools/mcp, teamloader, promptfiles, app, sandbox/kit |
| `protect` | 1,406 | 33 | config/ocisource, oci, cmd/root |
| `worktree` | 1,095 | 58 | runtime, tools/builtin/agent, cmd/root |
| `desktop` (+`socket`, `transport`) | 1,378 | 32 | **httpclient, modelsdev** (platform!), environment, model/provider/base, tools/mcp, telemetry, useragent |
| `telemetry` | 1,013 | 16 | runtime, runtime/toolexec, tools/builtin/rag, cmd/root |
| `snapshot` | 815 | 9 | hooks/builtins |
| `evaluator` + `evaluator/provider` | 892 | 56 | agent, team, hooks, runtime, teamloader, evaluation |
| `hubauth` | 770 | 21 | desktop |
| `content`, `remote` | 846 | 26 | config/ocisource, oci |
| `modelsgateway` (+`relay`) | 526 | 17 | runtime/modelcatalog, cmd/root |
| `telemetry/mcp` | 482 | 6 | tools/mcp, pkg/mcp |
| `workspacemedia` | 465 | 24 | runtime, runtime/artifacts |
| `cache` | 411 | 18 | agent, teamloader |
| `attachment` | 361 | 13 | every model provider, runtime, agui |
| `js` | 303 | 16 | tools/builtin/{api,fetch,openapi,openurl,webhook}, tools/mcp, tools/a2a, rag/strategy, teamloader/defaults, upstream |
| `gateway` | 287 | 21 | **config** loader, teamloader, tools/mcp |
| `promptfiles` | 274 | 26 | hooks/builtins, runtime, sandbox/kit |
| `upstream` | 187 | 11 | tools/{a2a,api,openapi,mcp}, server |
| `promptattach` | 171 | 3 | acp, agui, ahphost/chats |
| `harness` | 116 | 0 | runtime, codingharness |
| `useragent` | 35 | 1 | tools/builtin/{api,fetch,openapi,webhook} |

**Recommendation:** treat this as a **wave-2 brief, `ru-platform-b`**, and launch it now, because wave-1 `model`, `tools`, `hooks`, `runtime`, `mcp` and `configload` all import these packages.
- Put `desktop/**`, `hubauth`, `useragent`, `telemetry/**`, `attachment`, `evaluator`, `js`, `upstream`, `cache`, `harness`, `promptattach` in `crates/platform`. These sit below `model`.
- Put `skills`, `promptfiles`, `toolinstall`, `snapshot`, `worktree`, `workspacemedia`, `gateway`, `content`, `remote`, `protect`, `modelsgateway`, `evaluator/provider` in `crates/platform` as well, or in a `crates/platform-ext` placed between `model` and `configload`.
  - `evaluator/provider` imports `model/provider/*`, so it **must** sit above `model`.
  - `modelsgateway` imports `model/provider/base`, so it **must** sit above `model`.
  - The rest import only `support`, `config` and `platform`.
- Interim: wave-1 agents stub behind a trait. They must not inline the logic.

### 0.2 `pkg/userconfig` and `pkg/version` sit in `crates/cli`, which creates Cargo cycles

`docs/port/cli.md` shows that ru-cli ported `pkg/userconfig` and `pkg/version` into `crates/cli`. Lower crates import both:
- `userconfig` ← `environment` (**platform**), `config/sources` (**configload**), `runtime`, `teamloader`, `tools/mcp`, `tools/builtin/mcpcatalog` (**mcp**), `acp`, `board`.
- `version` ← `httpclient` (**platform**), `session` (**runtime**), `hubauth`, `useragent`, `oci`, every server.

Fix:
- Move `version` to `support`. It has no deps.
- Move `userconfig` to `platform`. It depends on `config/latest`, `markdowntransform`, `atomicfile` and `paths`.

ru-cli keeps the code it wrote, but the files move to the new crate dirs.

### 0.3 `pkg/cli` (runner/printer) in `crates/cli` creates a cycle with `app`

`pkg/app` imports `pkg/cli`, and `cmd/root` imports `pkg/app`. If `pkg/cli` stays in `crates/cli`, then `app → cli → app`. Fix: move `pkg/cli` to `crates/app` (INVENTORY placement), with ru-cli keeping ownership of that module. The other fix is to split the printer into its own crate below `app`.

### 0.4 `pkg/fake` (VCR proxy) gates every e2e suite

ru-cli e2e, ru-qa-e2e and the TUI e2e tests all replay the 47 cassettes through `pkg/fake`. In this plan it belongs to ru-app (wave 5), which is too late. Recommendation: let ru-qa-e2e or ru-support port `pkg/fake` + `pkg/recording` now, inside `crates/app` or a small `crates/fake` that depends only on `support` and `platform::httpclient`.

### 0.5 Freeze points the later waves depend on

| Freeze | Owner | Needed by |
|---|---|---|
| `runtime::Event` enum + serde tags (mirror `runtime/event_registry.go`) | ru-runtime | ru-server (SSE, remote runtime), ru-proto2 (agui/ahp translate), ru-app, all TUI agents, ru-tooling (SDK) |
| `runtime::Runtime` trait | ru-runtime | ru-server (`runtime::remote` implements it), ru-app, ru-proto |
| `session::Store` + SQLite schema/migrations | ru-runtime | ru-eval, ru-proto, ru-proto2, ru-server |
| `teamloader` public API (`load`, `defaults`, toolset registry) | ru-cli | every server agent |
| Toolset wrapping + tool-name constants | ru-tools | ru-proto (ACP fs/shell interception) |
| `EmbeddingProvider` / `RerankingProvider` contracts | coordinator (`core`) / ru-model | ru-rag |

---

## Launch order

```mermaid
flowchart LR
  W12["Wave 1/2 stable<br/>(+ §0 fixes)"] --> rag[ru-rag W3]
  W12 --> eval[ru-eval W3]
  W12 --> server[ru-server W4]
  W12 --> proto[ru-proto W4]
  W12 --> proto2[ru-proto2 W4]
  W12 --> app[ru-app W5]
  app --> tuicore[ru-tui-core W6]
  tuicore --> tuichat[ru-tui-chat W6]
  tuicore --> tuidlg[ru-tui-dialog W6]
  tuichat --> tuidlg
  eval --> tuichat
  server --> tooling[ru-tooling W7]
  tuichat --> tooling
```

| Agent | Wave | Can start when | LOC | Test funcs |
|---|--:|---|--:|--:|
| `ru-rag` | 3 | model contracts + `configload` + `tools` root stable | 7,422 | 140 |
| `ru-eval` | 3 | `runtime::session` store + `configload` + §0.1 (`evaluator`, `skills`, `toolinstall`) | 6,120 | 240 |
| `ru-server` | 4 | Event enum + Runtime trait frozen, `teamloader` API | 9,909 | 426 |
| `ru-proto` | 4 | same as ru-server + ru-tools wrapping API | 9,561 | 491 |
| `ru-proto2` | 4 | Event enum frozen, `teamloader`, `hooks` | 12,768 | 290 |
| `ru-app` | 5 | runtime + mcp + §0.3 (but take `fake` earlier, §0.4) | 7,612 | 218 |
| `ru-tui-core` | 6 | `support`, `core::chat`, `runtime::{session,modelcatalog,plans}` (for `tui/messages`); styles/markdown/mermaid/latex need only `support` | 18,724 | 502 |
| `ru-tui-chat` | 6 | ru-tui-core `styles`/`tuitest`, ru-app, Event enum | 36,537 | 1,405 |
| `ru-tui-dialog` | 6 | ru-tui-core. `board`/`leantui::ui` early, dialogs after ru-tui-chat `editor`/`messages` | 28,641 | 803 |
| `ru-tooling` | 7 | every wire type derives `JsonSchema` (SDK); all crates compile on wasm32 | 11,101 (+2,000 `cmd/wasm`) | 136 |

ru-tui-core's renderers (`styles`, `markdown`, `mermaid`, `latex`, about 10k LOC with 41 goldens) need only `support`. They can be pulled forward to run in parallel with wave 3 if there is spare capacity.

---

## `ru-rag` — wave 3 — crate(s) `crates/rag` (new; `pkg/rag/**` → `rag::*`, `pkg/tools/builtin/rag` → `rag::tools`)

**Size:** 11 Go packages · 7,422 LOC · 32 test files · **140 test funcs to port** · test files using synctest 9, httptest 0, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/rag` | 1,144 | 4 / 21 | — |
| `pkg/rag/chunk` | 195 | 1 / 3 | — |
| `pkg/rag/database` | 55 | 0 / 0 | — |
| `pkg/rag/embed` | 172 | 1 / 1 | — |
| `pkg/rag/fusion` | 399 | 0 / 0 | — |
| `pkg/rag/prompts` | 86 | 0 / 0 | — |
| `pkg/rag/rerank` | 243 | 1 / 4 | — |
| `pkg/rag/strategy` | 4,032 | 13 / 57 | — |
| `pkg/rag/treesitter` | 403 | 2 / 18 | — |
| `pkg/rag/types` | 82 | 1 / 1 | — |
| `pkg/tools/builtin/rag` | 611 | 9 / 35 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `config`: `config/latest`
- `configload`: `config`
- `core`: `chat`
- `model`: `model/provider`, `model/provider/options`
- `platform`: `environment`, `httpclient`, `modelsdev`
- `support`: `fsx`, `modelerrors`, `paths`, `sqliteutil`
- `tools`: `tools`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `js`, `telemetry`, `telemetry/genai`

**Rust crates:** `rusqlite` (bundled; vector + BM25 tables, copy the Go SQL), `notify` (fsnotify re-index), `globset` (doublestar), `tokio::task::JoinSet`/`Semaphore` (errgroup, embed concurrency), `opentelemetry`; code-aware chunking needs a Go parser → `tree-sitter` + `tree-sitter-go`.

**Special risks:**
- **Scope correction:** `pkg/rag/types` is already owned by `crates/model` (PORTING v2), and `pkg/rag/prompts` is imported by `model/provider/{anthropic,gemini,openai}`, so it must also live in `model` (or `core`) — ru-model ports both; they are listed below only for the test count (1 + 0 funcs). ru-rag consumes them.
- `pkg/rag/treesitter` is misnamed: it parses **Go source with `go/ast`/`go/parser`** (no tree-sitter). To reproduce chunk boundaries exactly use `tree-sitter-go` and map node kinds to the Go AST decls used; verify against `treesitter_test.go` expected chunks — record any boundary drift as a deviation.
- BM25 scoring, RRF/max fusion and cosine similarity are asserted numerically — port formulas verbatim (f64, same tokenisation) and compare with tolerance only where Go does.
- `//go:build !js` splits SQLite stores from an in-memory `database_js.go` → `#[cfg(not(target_family = "wasm"))]`; keep the in-memory store for wasm and tests.
- Embedding/rerank go through `model::provider` traits (`EmbeddingProvider`, `BatchEmbeddingProvider`, `RerankingProvider`) — needs those contracts stable in `core`/`model` first; tests use fake providers, never network.
- 9 test files use `testing/synctest` (indexing progress/debounce) → `#[tokio::test(start_paused = true)]`.

**Start with:** `chunk`→`database`→`fusion`→`embed`→`rerank`→`strategy` (BM25 first, then vector) → `rag` manager → `tools::rag`; port tests per module as you go.

**Done when:** all 140 Go test funcs ledgered; `teamloader::toolsets` can register the `rag` toolset type (coordinate with ru-cli).


---

## `ru-eval` — wave 3 — crate(s) `crates/eval` (`pkg/evaluation` → `eval::evaluation`), `crates/sandbox` (`pkg/sandbox`, `sandbox/kit`)

**Size:** 3 Go packages · 6,120 LOC · 38 test files · **240 test funcs to port** · test files using synctest 2, httptest 2, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/evaluation` | 3,669 | 24 / 157 | cli×1 |
| `pkg/sandbox` | 1,305 | 10 / 42 | cli×1 |
| `pkg/sandbox/kit` | 1,146 | 4 / 41 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `version`
- `config`: `config/latest`, `config/legacy`
- `configload`: `config`, `config/sources`
- `core`: `chat`
- `model`: `model/provider`, `model/provider/options`
- `platform`: `environment`
- `runtime`: `session`, `session/sqlitestore`
- `support`: `atomicfile`, `concurrent`, `path`, `paths`
- `tools`: `tools`, `tools/builtin/structuredoutput`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `evaluator`, `evaluator/provider`, `promptfiles`, `skills`, `telemetry/genai`, `toolinstall`

**Rust crates:** `tokio::process::Command` (docker/sbx CLIs), `oci-client` (go-containerregistry: default agent image refs), `semver`, `owo-colors` + `std::io::IsTerminal` (report output), `serde_yaml_ng`, `tokio::task::JoinSet` (parallel evals).

**Special risks:**
- Both packages **shell out**: evaluation runs `docker build -q -f- .`, `docker image inspect`, `docker run …` (`build.go:122,146`, `eval.go:500`); sandbox runs the standalone **`sbx` CLI** (`backend.go:14,78`). Put every invocation behind a `CommandRunner` trait and assert argv in tests — no Docker in unit tests (ru-qa-e2e may add a gated Docker suite).
- `pkg/docker/portcullis` (GitHub-token broker) has no Rust equivalent — stub behind a trait; `pkg/internal/portcullistest` shows the expected contract.
- Evaluation scores sessions via `evaluator/provider` (judge LLM) and replays recorded sessions — depends on unassigned `evaluator`, `telemetry/genai`, `skills`, `promptfiles`, `toolinstall` (sandbox/kit) — see §0.
- `sandbox/kit` stages files on the host (skills, prompt files, tool binaries) → tests must use `tempfile` dirs and `paths` overrides only.
- Eval result JSON / report format is consumed by users' CI — keep field names and ordering identical (golden-compare the Go `testdata/` outputs).

**Start with:** `sandbox` (smaller, argv-level tests) → `sandbox::kit` → `evaluation` (build, run, judge, report).

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-server` — wave 4 — crate(s) `crates/server` (`pkg/api`, `pkg/server`, `pkg/chatserver`, `pkg/runtime/remote`, `pkg/runtime/wire`, `pkg/mcp` serve side). Note: `pkg/servesafety` (listed below for counts) must live in `crates/runtime` or `crates/teamloader`, because `internal/serveteam` (teamloader) imports it. ru-server consumes it

**Size:** 7 Go packages · 9,909 LOC · 73 test files · **426 test funcs to port** · test files using synctest 9, httptest 27, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/api` | 395 | 0 / 0 | — |
| `pkg/chatserver` | 1,522 | 14 / 75 | .yaml×1 |
| `pkg/mcp` | 541 | 4 / 25 | .yaml×2 |
| `pkg/runtime/remote` | 2,537 | 16 / 55 | — |
| `pkg/runtime/wire` | 123 | 1 / 6 | — |
| `pkg/server` | 4,721 | 37 / 262 | .yaml×4 |
| `pkg/servesafety` | 70 | 1 / 3 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `version`
- `config`: `config/latest`, `config/legacy`
- `configload`: `config`, `config/sources`
- `core`: `chat`
- `mcp`: `tools/mcp`, `tools/mcp/oauthflow`
- `platform`: `modelsdev/embedded`
- `runtime`: `agent`, `runtime`, `runtime/eventmerge`, `runtime/modelcatalog`, `session`, `sessiontitle`, `team`
- `support`: `concurrent`, `echolog`, `effort`, `httpsec`
- `teamloader`: `internal/serveteam`, `teamloader`, `teamloader/defaults`
- `tools`: `tools`, `tools/builtin/skills`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `telemetry/mcp`, `upstream`

**Rust crates:** `axum` + `tower-http` (echo + middleware), `axum::response::sse` (event stream), `rmcp` server (serve mcp), `reqwest` + `eventsource-stream` (remote runtime client), `opentelemetry-http`, `oauth2` (remote auth).

**Special risks:**
- **Wire compatibility**: `pkg/api` types and the SSE event stream are consumed by the TS SDK, the remote runtime and third-party clients — JSON field names, `type` discriminators (`runtime/event_registry.go`) and SSE framing must be byte-compatible. Add round-trip tests against JSON copied from Go tests.
- `pkg/runtime/remote` implements the full `Runtime` trait over HTTP → needs `runtime::Runtime` and the `Event` enum frozen first; any later change to the event enum breaks this crate.
- `chatserver` is an OpenAI-compatible endpoint: streaming chunk shapes must match `openai-go` expectations (tests decode with the OpenAI SDK — use `async-openai` types or raw JSON fixtures in Rust tests).
- Security preflight (`httpsec`, `servesafety`, loopback/auth token checks) already partly ported by ru-cli in `cmd::root::serve` — reuse, don't duplicate; error messages are asserted.
- 27 test files use `httptest`, 9 use synctest (session manager timeouts) → `tower::ServiceExt::oneshot` + paused tokio time.

**Start with:** `servesafety` → `api` types (+ serde round-trip tests) → `server` (session manager, routes, SSE) → `runtime::remote` client against the in-process server → `chatserver` → `mcp` serve.

**Done when:** all 426 test funcs ledgered; `ruagent serve api|chat|mcp` work end-to-end in ru-cli's e2e with the fake proxy.


---

## `ru-proto` — wave 4 — crate(s) `crates/a2a` (`pkg/a2a/**`; `pkg/tools/a2a` client toolset goes in `crates/tools` — coordinate with ru-tools), `crates/acp` (`pkg/acp`)

**Size:** 5 Go packages · 9,561 LOC · 65 test files · **491 test funcs to port** · test files using synctest 20, httptest 13, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/a2a` | 1,643 | 12 / 79 | .yaml×4 |
| `pkg/a2a/a2astore` | 761 | 5 / 20 | — |
| `pkg/a2a/pushsender` | 433 | 1 / 15 | — |
| `pkg/acp` | 6,163 | 40 / 355 | — |
| `pkg/tools/a2a` | 561 | 7 / 22 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `userconfig`, `version`
- `config`: `config/latest`, `config/types`
- `configload`: `config`, `config/sources`
- `core`: `chat`
- `mcp`: `tools/mcp`
- `platform`: `environment`, `httpclient`, `modelsdev/embedded`
- `runtime`: `agent`, `runtime`, `runtime/modelcatalog`, `session`, `session/sqlitestore`, `team`, `toolapproval`
- `support`: `effort`, `elicitationform`, `httpsec`, `modelerrors`, `path`, `sqliteutil`
- `teamloader`: `internal/serveteam`, `teamloader`, `teamloader/defaults`, `teamloader/toolsets`
- `tools`: `permissions`, `tools`, `tools/builtin/environment`, `tools/builtin/filesystem`, `tools/builtin/filesystem/types`, `tools/builtin/shell`, `tools/builtin/todo`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `js`, `promptattach`, `telemetry/genai`, `upstream`
- `ru-server` (same wave / earlier agent): `servesafety`

**Rust crates:** `agent-client-protocol` (Zed's official ACP crate — verify version matches `coder/acp-go-sdk` protocol rev), A2A: check crates.io for a maintained `a2a` crate, else hand-rolled serde JSON-RPC types + `axum`; `rusqlite` (a2astore), `uuid`, `opentelemetry` propagation.

**Special risks:**
- **ACP has 355 test funcs in 40 files, 20 of them synctest** — the heaviest concurrency suite outside runtime (prompt cancellation, permission requests, fs/terminal delegation round-trips). Use `tokio::io::duplex` for stdio transport in tests and paused time.
- ACP delegates fs/terminal to the client: `pkg/acp/filesystem.go:37-78` embeds `filesystem.ToolSet` and intercepts `read_file`/`read_multiple_files`/`write_file`… by tool-name constant (same for shell) → needs ru-tools to export the tool-name constants and make toolsets wrappable (decorator over `Arc<dyn ToolSet>`).
- A2A uses `a2a-go` v2 incl. `a2acompat/a2av0` (v0 compat) and push notifications (`pushsender`, `a2astore`); Go tests also pull `google.golang.org/adk` as a peer client — replace with JSON fixtures recorded from the Go tests.
- Protocol versions move fast upstream: pin the exact protocol revision the Go SDKs implement and note it in `docs/port/acp.md` / `a2a.md`.
- `pkg/a2a/testdata/*.yaml` agent configs → copy verbatim.

**Start with:** ACP first (bigger, clearer spec, official Rust crate) → A2A server → a2astore/pushsender → `tools::a2a` client toolset.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-proto2` — wave 4 — crate(s) `crates/agui` (`pkg/agui`), `crates/ahp` (`pkg/ahphost/**`)

**Size:** 12 Go packages · 12,768 LOC · 30 test files · **290 test funcs to port** · test files using synctest 0, httptest 6, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/agui` | 4,928 | 15 / 230 | .yaml×1 |
| `pkg/ahphost` | 126 | 1 / 1 | — |
| `pkg/ahphost/agents` | 349 | 0 / 0 | — |
| `pkg/ahphost/chats` | 3,312 | 6 / 30 | — |
| `pkg/ahphost/files` | 869 | 2 / 9 | — |
| `pkg/ahphost/internal/ahptest` | 127 | 0 / 0 | — |
| `pkg/ahphost/internal/wire` | 126 | 0 / 0 | — |
| `pkg/ahphost/protocol` | 1,106 | 1 / 10 | — |
| `pkg/ahphost/telemetry` | 313 | 1 / 1 | — |
| `pkg/ahphost/terminals` | 568 | 2 / 2 | — |
| `pkg/ahphost/translate` | 782 | 1 / 5 | — |
| `pkg/ahphost/trust` | 162 | 1 / 2 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `version`
- `config`: `config/latest`
- `configload`: `config`, `config/sources`
- `core`: `chat`
- `hooks`: `hooks`
- `platform`: `modelsdev`, `modelsdev/embedded`
- `runtime`: `agent`, `runtime`, `runtime/modelcatalog`, `runtime/toolexec`, `session`, `session/sqlitestore`, `team`, `toolapproval`
- `support`: `concurrent`, `echolog`, `elicitationform`, `httpsec`, `jsonpatch`, `path`, `shellpath`
- `teamloader`: `internal/serveteam`, `teamloader`, `teamloader/defaults`
- `tools`: `permissions`, `tools`, `tools/builtin/structuredoutput`, `tools/lifecycle`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `attachment`, `promptattach`
- `ru-server` (same wave / earlier agent): `servesafety`

**Rust crates:** AG-UI: `axum` SSE + serde event types (no maintained Rust SDK; mirror `ag-ui/sdks/community/go` types), JSON Patch via `support::jsonpatch`; AHP: `tokio-tungstenite` (WebSocket JSON-RPC), `portable-pty` (terminals), `notify` (resource watches), `schemars`/`jsonschema` (elicitation), `opentelemetry-otlp` + `prost` (AHP telemetry relays OTLP protobuf).

**Special risks:**
- AHP's wire types come from `github.com/microsoft/agent-host-protocol/clients/go/{ahp,ahptypes,ahpws}` — there is no Rust client; generate serde types from the upstream schema (prefer codegen from the JSON schema over hand-typing) and pin the protocol revision.
- AHP `terminals` spawns real PTYs and `files` watches the FS — abstract both behind traits; real-PTY tests only on unix and gated.
- `ahphost/translate` maps runtime events ↔ AHP chat content and `agui` maps them ↔ AG-UI events: both break whenever the runtime `Event` enum changes — schedule after the enum is frozen.
- `agui` applies RFC 6902 patches with strict semantics (`jsonpatch` testdata in support) and streams state deltas — compare against Go test fixtures exactly.
- AHP has only 60 test funcs for 7.8k LOC → add Rust tests for the JSON-RPC engine (`protocol`) beyond the Go ledger (malformed frames, reconnect, concurrent channels).

**Start with:** `agui` (single package, 230 tests) → `ahp::protocol` + `internal::wire` → `trust`, `files`, `terminals` → `chats`/`translate` → `agents` → `ahphost` root.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-app` — wave 5 — crate(s) `crates/app` (`pkg/app/**`, `tui/messages` moved here, `programstatus`, `programresume`, `fake`, `recording`, `replay`, `runregistry`, `selfupdate`)

**Size:** 11 Go packages · 7,612 LOC · 37 test files · **218 test funcs to port** · test files using synctest 10, httptest 3, golden 1

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/app` | 2,596 | 15 / 84 | — |
| `pkg/app/export` | 529 | 1 / 3 | — |
| `pkg/app/transcript` | 165 | 1 / 8 | .golden×7 |
| `pkg/fake` | 1,004 | 3 / 29 | — |
| `pkg/programresume` | 772 | 7 / 17 | — |
| `pkg/programstatus` | 296 | 2 / 15 | — |
| `pkg/recording` | 74 | 0 / 0 | — |
| `pkg/replay` | 306 | 1 / 13 | — |
| `pkg/runregistry` | 284 | 4 / 14 | — |
| `pkg/selfupdate` | 786 | 1 / 30 | — |
| `pkg/tui/messages` | 800 | 2 / 5 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `cli`, `version`
- `config`: `config/types`
- `core`: `chat`, `model/provider/contracts`
- `hooks`: `hooks/builtins`
- `mcp`: `tools/mcp`
- `platform`: `environment`, `httpclient`
- `runtime`: `agent`, `plans`, `runtime`, `runtime/artifacts`, `runtime/eventmerge`, `runtime/inspection`, `runtime/modelcatalog`, `session`, `sessiontitle`
- `support`: `atomicfile`, `effort`, `paths`, `shellpath`
- `tools`: `tools`, `tools/builtin/skills`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `skills`

**Rust crates:** `axum` (fake VCR proxy), `serde_yaml_ng` (go-vcr cassette v2 format), `reqwest` (recording mode), `pulldown-cmark` (HTML export), `semver` + `sha2` (selfupdate), `tokio::sync::broadcast/mpsc` (event subscribers).

**Special risks:**
- **`pkg/fake` blocks everyone's e2e** (ru-cli, ru-qa-e2e, TUI e2e): port it first and hand it over early, even before the rest of app. Cassette matching (`DefaultMatcher`, evaluator body canonicalisation, header removal) must accept all 47 existing cassettes unchanged.
- `pkg/cli` (runner/printer) was already taken by ru-cli into `crates/cli`, but `pkg/app` imports it → `app → cli` is a **Cargo cycle** (cli depends on app). Either move `pkg/cli` back to `app` or ru-cli exposes the printer from a lower crate — decide before starting (§0).
- `programstatus` (OSC 7501) / `programresume` (authenticated OSC 7577 + per-instance secrets) write escape sequences to the terminal: byte-exact golden tests; HMAC/secret handling must match Go.
- `selfupdate` downloads and replaces the running binary (Windows-specific `exec_windows.go`): fail-safe semantics are tested (30 funcs) — use `tempfile` and a mock HTTP server, never the real release endpoint.
- `app/transcript` has 7 `.golden` files — copy and compare byte-exact.
- 10 test files use synctest (event subscriber timing).

**Start with:** `fake` + `recording` (hand to ru-qa-e2e) → `tui::messages` → `app` core (subscriber, session lifecycle) → `export`/`transcript` → `replay`, `runregistry`, `programstatus/resume`, `selfupdate`.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-tui-core` — wave 6 — crate(s) `crates/tui` (shared with ru-tui-chat / ru-tui-dialog; this agent owns `styles`, `core/**`, `animation/**`, `internal/**`, `image`, `types`, `input`, `streamcontent`, `banner`, `recorder`, `tuitest` and the leaf components)

**Size:** 29 Go packages · 18,724 LOC · 68 test files · **502 test funcs to port** · test files using synctest 4, httptest 0, golden 3

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/tui/animation` | 974 | 5 / 37 | — |
| `pkg/tui/animation/animationtest` | 51 | 0 / 0 | — |
| `pkg/tui/banner` | 898 | 7 / 28 | — |
| `pkg/tui/components/completion` | 612 | 3 / 16 | — |
| `pkg/tui/components/contextbar` | 219 | 1 / 6 | — |
| `pkg/tui/components/latex` | 522 | 1 / 3 | .golden×7 |
| `pkg/tui/components/markdown` | 4,014 | 9 / 150 | .md×1 |
| `pkg/tui/components/mermaid` | 1,025 | 3 / 6 | .golden×34 |
| `pkg/tui/components/notification` | 715 | 1 / 27 | — |
| `pkg/tui/components/scrollbar` | 242 | 1 / 2 | — |
| `pkg/tui/components/scrollview` | 734 | 5 / 15 | — |
| `pkg/tui/components/spinner` | 229 | 2 / 8 | — |
| `pkg/tui/components/statusbar` | 204 | 1 / 3 | — |
| `pkg/tui/components/tab` | 23 | 0 / 0 | — |
| `pkg/tui/components/tabbar` | 954 | 1 / 4 | — |
| `pkg/tui/core` | 420 | 2 / 15 | — |
| `pkg/tui/core/input` | 245 | 1 / 2 | — |
| `pkg/tui/core/layout` | 42 | 0 / 0 | — |
| `pkg/tui/image` | 1,014 | 3 / 30 | — |
| `pkg/tui/input` | 83 | 0 / 0 | — |
| `pkg/tui/internal/ansiline` | 173 | 3 / 3 | — |
| `pkg/tui/internal/editorname` | 126 | 1 / 3 | — |
| `pkg/tui/internal/resizegrip` | 160 | 1 / 3 | — |
| `pkg/tui/internal/termfeatures` | 19 | 1 / 1 | — |
| `pkg/tui/recorder` | 548 | 3 / 21 | — |
| `pkg/tui/streamcontent` | 59 | 1 / 1 | — |
| `pkg/tui/styles` | 3,437 | 10 / 103 | .yaml×1 |
| `pkg/tui/tuitest` | 753 | 1 / 13 | — |
| `pkg/tui/types` | 229 | 1 / 2 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `userconfig`
- `core`: `chat`
- `platform`: `httpclient`
- `runtime`: `compaction`
- `support`: `concurrent`, `lrucache`, `mermaid`, `paths`
- `tools`: `tools`
- `ru-app` (same wave / earlier agent): `tui/messages`
- `ru-tui-chat` (same wave / earlier agent): `tui/components/messages`

**Rust crates:** `ratatui` + `crossterm` (bubbletea/lipgloss/bubbles), `pulldown-cmark` (goldmark/glamour), `syntect` (chroma), `unicode-width` + `unicode-segmentation` (runewidth/uniseg), `nucleo-matcher` (fzf completion), `image` + kitty/iTerm2/sixel encoders (`ratatui-image` if it matches), `notify` (theme hot-reload).

**Special risks:**
- **Golden frames**: 34 mermaid + 7 latex `.golden` files plus the `tuitest` frame goldens used by e2e/tui. Rendering must be cell-exact (widths, wrapping, ANSI styles). Build the golden helper and `tuitest::Driver` (`Resize/Type/Press/Enter/Send/Frame/WaitFor/WaitForIdle/WaitForStable/Assert/AssertGolden`) **first** so the other two TUI agents can test.
- Upward edges inside the scope: `components/scrollview`, `components/tabbar`, `input` import `tui/messages` (which imports `runtime::session`, `runtime::modelcatalog`, `plans`, `tools` and lives in `crates/app`, see INVENTORY §1.8); `styles` imports `compaction`; `image` imports `platform::httpclient`; **`tuitest` imports `components/messages`** (ru-tui-chat). So: port `tui/messages` yourself into `crates/app` (agree with ru-app), build the golden helper + `tuitest` API skeleton first, and finish `tuitest::Driver` once ru-tui-chat lands the root model.
- lipgloss styles → ratatui `Style` is not 1:1 (borders, padding, adaptive colours, colour profiles): define a `styles` layer that reproduces lipgloss output and test it against Go-rendered strings before porting components.
- Markdown renderer (4k LOC, 150 tests) is custom on goldmark, not glamour defaults — port the renderer logic, use pulldown-cmark only as the parser; check table/code-block/link output against Go tests.
- Image protocols (`tui/image`: probe + writer for kitty/iTerm2/sixel) depend on terminal probing — mock the terminal in tests.
- `internal/ansiline` edits ANSI-styled lines by cell — use `vte` parsing; off-by-one width bugs are the main risk with emoji/CJK.

**Start with:** `styles` → `core`/`types` → golden helper + `tuitest` skeleton → `tui/messages` (in `crates/app`) → `markdown`, `mermaid`, `latex` (goldens) → small widgets → `image`, `banner`, `recorder` → finish `tuitest::Driver`.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-tui-chat` — wave 6 — crate(s) `crates/tui` (owns root `pkg/tui`, `page/chat`, `service/**`, `commands/**`, `components/{messages,message,editor,sidebar,reasoningblock,workblock,transcript,toolcommon,toolconfirm,tool/**,tour}`)

**Size:** 37 Go packages · 36,537 LOC · 237 test files · **1405 test funcs to port** · test files using synctest 21, httptest 1, golden 0

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/tui` | 8,655 | 70 / 395 | — |
| `pkg/tui/commands` | 96 | 1 / 1 | — |
| `pkg/tui/commands/defaults` | 854 | 4 / 31 | — |
| `pkg/tui/components/editor` | 3,230 | 17 / 92 | — |
| `pkg/tui/components/editor/completions` | 249 | 2 / 10 | — |
| `pkg/tui/components/message` | 1,166 | 5 / 48 | — |
| `pkg/tui/components/messages` | 6,373 | 39 / 239 | — |
| `pkg/tui/components/reasoningblock` | 986 | 2 / 25 | — |
| `pkg/tui/components/sidebar` | 3,641 | 26 / 196 | — |
| `pkg/tui/components/tool` | 179 | 1 / 6 | — |
| `pkg/tui/components/tool/api` | 101 | 0 / 0 | — |
| `pkg/tui/components/tool/codemode` | 33 | 1 / 3 | — |
| `pkg/tui/components/tool/defaults` | 66 | 1 / 3 | — |
| `pkg/tui/components/tool/defaulttool` | 176 | 1 / 8 | — |
| `pkg/tui/components/tool/directorytree` | 49 | 0 / 0 | — |
| `pkg/tui/components/tool/editfile` | 1,263 | 4 / 22 | — |
| `pkg/tui/components/tool/handoff` | 30 | 1 / 1 | — |
| `pkg/tui/components/tool/listdirectory` | 51 | 1 / 3 | — |
| `pkg/tui/components/tool/plantool` | 74 | 1 / 5 | — |
| `pkg/tui/components/tool/readfile` | 35 | 0 / 0 | — |
| `pkg/tui/components/tool/readmultiplefiles` | 138 | 0 / 0 | — |
| `pkg/tui/components/tool/searchfilescontent` | 58 | 1 / 3 | — |
| `pkg/tui/components/tool/shell` | 218 | 2 / 6 | — |
| `pkg/tui/components/tool/todotool` | 203 | 1 / 6 | — |
| `pkg/tui/components/tool/transfertask` | 92 | 1 / 3 | — |
| `pkg/tui/components/tool/userprompt` | 13 | 0 / 0 | — |
| `pkg/tui/components/tool/writefile` | 16 | 1 / 1 | — |
| `pkg/tui/components/toolcommon` | 1,211 | 8 / 31 | — |
| `pkg/tui/components/toolconfirm` | 207 | 1 / 6 | — |
| `pkg/tui/components/tour` | 367 | 1 / 17 | — |
| `pkg/tui/components/transcript` | 276 | 1 / 15 | — |
| `pkg/tui/components/workblock` | 1,130 | 7 / 31 | — |
| `pkg/tui/page/chat` | 3,991 | 30 / 164 | — |
| `pkg/tui/service` | 397 | 3 / 7 | — |
| `pkg/tui/service/supervisor` | 412 | 1 / 9 | — |
| `pkg/tui/service/tabstate` | 189 | 1 / 8 | — |
| `pkg/tui/service/tuistate` | 312 | 1 / 10 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `userconfig`, `version`
- `config`: `config/types`
- `core`: `chat`, `model/provider/contracts`
- `platform`: `chatgpt`, `environment`, `modelinfo`
- `runtime`: `plans`, `runtime`, `runtime/artifacts`, `runtime/inspection`, `session`
- `support`: `browser`, `concurrent`, `effort`, `feedback`, `fsx`, `gitbranch`, `history`, `lrucache`, `markdowntransform`, `path`, `paths`, `shellpath`, `sound`, `sqliteutil`, `tour`
- `tools`: `permissions`, `tools`, `tools/builtin/fetch/types`, `tools/builtin/filesystem/types`, `tools/builtin/handoff/types`, `tools/builtin/plan`, `tools/builtin/plan/types`, `tools/builtin/shell`, `tools/builtin/shell/types`, `tools/builtin/todo/types`, `tools/builtin/transfertask/types`, `tools/builtin/userprompt/types`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `harness`
- `ru-app` (same wave / earlier agent): `app`, `programstatus`, `tui/messages`
- `ru-eval` (same wave / earlier agent): `evaluation`
- `ru-tui-core` (same wave / earlier agent): `tui/animation`, `tui/banner`, `tui/components/completion`, `tui/components/contextbar`, `tui/components/markdown`, `tui/components/notification`, `tui/components/scrollbar`, `tui/components/scrollview`, `tui/components/spinner`, `tui/components/statusbar`, `tui/components/tab`, `tui/components/tabbar`, `tui/core`, `tui/core/input`, `tui/core/layout`, `tui/image`, `tui/internal/ansiline`, `tui/internal/editorname`, `tui/internal/resizegrip`, `tui/internal/termfeatures`, `tui/streamcontent`, `tui/styles`, `tui/types`
- `ru-tui-dialog` (same wave / earlier agent): `tui/dialog`

**Rust crates:** `ratatui` + `crossterm`, `arboard` (clipboard), `similar` (udiff for edit-file renderer), `syntect`, `bytesize`, `unicode-width/segmentation`.

**Special risks:**
- **Largest unit: 36.5k LOC, 1,405 test funcs** — consider splitting into two agents: (a) `components/messages` + `message` + `tool/**` renderers + `toolcommon` (~13k), (b) `editor`, `sidebar`, `page/chat`, `service/**`, root `tui`, `commands`.
- Elm architecture: bubbletea `Model/Update/View` + `tea.Cmd` batches → explicit `Msg` enum + `update() -> Vec<Cmd>` + pure `view()`; lint cops `tui_view_purity`, `tui_key_bindings`, `tui_animation_duration` encode invariants — turn them into Rust tests.
- Streaming message list (`components/messages`, 239 tests) depends on `runtime` events + `eventmerge` delta coalescing → needs the Event enum frozen; renders tool calls via the renderer `Registry` (`tool/factory.go`) — keep registry keys identical to tool names.
- 21 test files use synctest (spinners, debounce, streaming) → paused tokio time; the TUI loop must take an injectable clock.
- Depends on `ru-tui-core` widgets/styles/tuitest and on `ru-app` (`app`, `tui/messages`) and `ru-eval` (`evaluation` for the eval page).

**Start with:** `tool/**` renderers + `toolcommon` (pure functions, easy wins) → `message`/`messages` → `editor` → `sidebar` → `service/**` → `page/chat` → root `tui` (tabs, supervisor).

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-tui-dialog` — wave 6 — crate(s) `crates/tui` (`dialog/**`, `elicitform`), `crates/leantui` (`pkg/leantui/**`), `crates/board` (`pkg/board/**`)

**Size:** 9 Go packages · 28,641 LOC · 100 test files · **803 test funcs to port** · test files using synctest 5, httptest 1, golden 1

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `pkg/board` | 2,522 | 9 / 61 | — |
| `pkg/board/tui` | 2,882 | 7 / 46 | — |
| `pkg/leantui` | 2,419 | 20 / 132 | — |
| `pkg/leantui/ui` | 3,727 | 19 / 106 | — |
| `pkg/tui/dialog` | 14,714 | 34 / 374 | .golden×9 |
| `pkg/tui/dialog/common` | 1,154 | 4 / 53 | — |
| `pkg/tui/dialog/internal/testutil` | 92 | 0 / 0 | — |
| `pkg/tui/dialog/toolconfirmation` | 642 | 4 / 23 | — |
| `pkg/tui/elicitform` | 489 | 3 / 8 | — |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `cli`: `userconfig`
- `core`: `chat`
- `runtime`: `modelpicker`, `plans`, `runtime`, `runtime/inspection`, `runtime/modelcatalog`, `session`
- `support`: `atomicfile`, `browser`, `effort`, `fsx`, `gitbranch`, `gitroot`, `history`, `markdowntransform`, `path`, `paths`, `shellpath`, `sound`
- `tools`: `tools`, `tools/builtin/filesystem/types`, `tools/builtin/shell`, `tools/lifecycle`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `harness`, `skills`
- `ru-app` (same wave / earlier agent): `app`, `programstatus`, `tui/messages`
- `ru-tui-chat` (same wave / earlier agent): `tui/commands`, `tui/components/editor`, `tui/components/editor/completions`, `tui/components/messages`, `tui/components/tool`, `tui/components/tool/defaults`, `tui/components/toolcommon`, `tui/components/toolconfirm`, `tui/service`, `tui/service/tuistate`
- `ru-tui-core` (same wave / earlier agent): `tui/animation`, `tui/banner`, `tui/components/completion`, `tui/components/markdown`, `tui/components/notification`, `tui/components/scrollbar`, `tui/components/scrollview`, `tui/components/spinner`, `tui/core`, `tui/core/input`, `tui/core/layout`, `tui/image`, `tui/streamcontent`, `tui/styles`, `tui/types`

**Rust crates:** `ratatui` + `crossterm`, `arboard`, `schemars`/`serde_json` (elicitation forms from MCP JSON schema).

**Special risks:**
- `tui/dialog` alone is 14.7k LOC / 374 tests with 9 `.golden` layouts (settings dialog) — byte-exact goldens via ru-tui-core's helper.
- `leantui` is a separate scrollback-friendly UI (no alt-screen) with its own `ui` layer — must not depend on full-screen assumptions; it is the default in some terminals, so it is user-visible early.
- `board` (Kanban orchestrator) persists state with `atomicfile` and drives agents — keep the on-disk JSON format identical (users upgrade in place).
- `elicitform` turns MCP elicitation JSON schemas into form fields — share schema handling with `support::elicitationform`; validate against the Go test schemas.
- Depends on most of ru-tui-chat (`editor`, `messages`, `tool` registry, `service/tuistate`) — start after those APIs exist; `leantui` and `board` can start earlier against ru-tui-core only.

**Start with:** `board` (model, then `board/tui`) and `leantui/ui` in parallel with ru-tui-chat → `dialog/common` → `toolconfirmation` → remaining dialogs → `elicitform`.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.


---

## `ru-tooling` — wave 7 — crate(s) `crates/wasm` (`cmd/wasm`, wasm32 target), `crates/sdk-gen` (`sdk/typescript/gen`), `xtask` (`scripts/*`), arch tests from `lint/`, `examples/` (cargo examples)

**Size:** 16 Go packages · 11,101 LOC · 34 test files · **136 test funcs to port** · test files using synctest 0, httptest 0, golden 1

| Go package | LOC | test files / funcs | testdata |
|---|--:|--:|---|
| `examples/chat` | 174 | 0 / 0 | — |
| `examples/golibrary/builtintool` | 68 | 0 / 0 | — |
| `examples/golibrary/leanapi` | 71 | 0 / 0 | — |
| `examples/golibrary/multi` | 69 | 0 / 0 | — |
| `examples/golibrary/renderer` | 238 | 1 / 1 | — |
| `examples/golibrary/simple` | 64 | 0 / 0 | — |
| `examples/golibrary/stream` | 76 | 0 / 0 | — |
| `examples/golibrary/tool` | 90 | 0 / 0 | — |
| `examples/golibrary/yamlstrict` | 100 | 0 / 0 | — |
| `examples/mcp-events` | 316 | 0 / 0 | — |
| `examples/mcp-skills` | 171 | 0 / 0 | — |
| `lint` | 5,781 | 25 / 95 | — |
| `scripts/gotestreport` | 291 | 1 / 9 | — |
| `scripts/wasmpack` | 577 | 1 / 6 | — |
| `scripts/wasmsmall` | 625 | 2 / 3 | — |
| `sdk/typescript/gen` | 2,390 | 4 / 22 | .golden×1 |

**Must be ready first** (Go imports outside this scope → owning crate/agent):

- `config`: `config/latest`
- `configload`: `config`, `config/ocisource`
- `core`: `chat`
- `hooks`: `hooks`
- `mcp`: `tools/builtin/mcpcatalog`, `tools/mcp`
- `memory`: `memory/database/inmemory`
- `model`: `model/provider`, `model/provider/anthropic`, `model/provider/gemini`, `model/provider/openai`
- `platform`: `environment`
- `runtime`: `agent`, `runtime`, `runtime/modelcatalog`, `session`, `team`
- `teamloader`: `embeddedchat`, `teamloader`, `teamloader/toolsets`
- `tools`: `tools`, `tools/builtin/api`, `tools/builtin/api/client`, `tools/builtin/deferred`, `tools/builtin/fetch`, `tools/builtin/handoff`, `tools/builtin/lsp`, `tools/builtin/memory`, `tools/builtin/shell`, `tools/builtin/skills`, `tools/builtin/tasks`, `tools/builtin/think`, `tools/builtin/transfertask`
- ⚠️ **UNASSIGNED** (no owner yet — §0): `skills`
- `ru-app` (same wave / earlier agent): `app`
- `ru-server` (same wave / earlier agent): `api`
- `ru-tui-chat` (same wave / earlier agent): `tui`, `tui/components/tool`, `tui/components/toolcommon`, `tui/service`
- `ru-tui-core` (same wave / earlier agent): `tui/animation`, `tui/components/spinner`, `tui/core/layout`, `tui/styles`, `tui/types`

**Rust crates:** `wasm-bindgen` + `wasm-pack` (cmd/wasm + scripts/wasmpack/wasmsmall), `schemars` + `ts-rs` or a custom emitter (TS SDK types/JSON Schemas), `syn` (arch-lint tests), `cargo xtask` pattern.

**Special risks:**
- **SDK generator reflects over Go types** (`sdk/typescript/gen` imports api, runtime events, config/latest, toolset arg structs…) and emits TS + JSON Schema with one golden (`sample.ts.golden`). In Rust the source of truth becomes serde types: derive `schemars::JsonSchema` everywhere that is on the wire — this needs buy-in from every crate owner (propose to coordinator early). Output must stay compatible with the published `sdk/typescript` package.
- WASM: Go has 23 `js && wasm` files + `docker_agent_wasm_small` / `docker_agent_wasm_rag` profiles; Rust crates must compile for `wasm32-unknown-unknown` with features off (no sqlite, no process spawning) — audit `#[cfg]` coverage across crates; tokio on wasm is limited (use `wasm-bindgen-futures`).
- `lint/` is 5.8k LOC of rubocop-go cops (95 tests): many are Go-concurrency specific (channel direction, goroutine lifetime) → drop with a ledger reason; port the repo-structure cops (config versions registered, hook builtins documented/registered, toolset schema ↔ registry sync, state paths via `paths`) as unit tests in the owning crates.
- `examples/golibrary/*` show the embedding API — they define the Rust library surface users will expect; port as `examples/*.rs` compiled in CI.

**Start with:** examples (cheap, validates public API) → lint cop triage ledger → sdk-gen → wasm.

**Done when:** all ledgered Go tests ported/adapted; `cargo test`, `clippy -D warnings`, `fmt` clean; `docs/port/<crate>.md` has patterns, deviations and test ledger.
