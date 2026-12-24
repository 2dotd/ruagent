# Porting docker-agent → Rust (ruagent)

Reference (read-only): `../docker-agent` (sibling checkout of https://github.com/docker/docker-agent)
(~359k LOC Go, ~1.9k `*_test.go` files). Coordinator agent: `hl-4e1ea961` (Herdr Link).

## Workspace layout (v2 — acyclic, follows the Go import DAG; see docs/port/INVENTORY.md §1)

Crates follow Go's package DAG; inside a crate every Go package is its own module.
Dependency order (lower never imports higher): support → core → config → platform → fake → model → platform-ext → configload/hooks/memory → tools → mcp → runtime → teamloader → app → cli.

| Crate | Ports (docker-agent) | Owner agent |
|---|---|---|
| `crates/support` | leaf utils (+ `pkg/version`, handed over by ru-cli): `atomicfile`, `concurrent`, `paths`, `path`, `shellpath`, `safety`, `effort`, `modelerrors`, `sqliteutil`, … (INVENTORY §support) | `ru-support` |
| `crates/core` | `pkg/chat`, tool/provider *types & minimal contracts*, embedding/rerank contracts, `rag/types.Document` | coordinator; except `src/schema.rs` (`tools/schema.go`+`schema_order.go`) and `src/elicitation.rs` (ElicitationHandler) + `ToolType`/`WithoutSearchOnly` → `ru-tools` |
| `crates/config` | **schema only**: `config/latest`, `config/types`, `v0…v15`, `legacy`, `hcl`, `httprelay`, `pkg/hooks/events` | `ru-config` |
| `crates/platform` | `src/environment/` (`ru-config`); `src/httpclient/`, `src/chatgpt/`, `src/modelsdev/`, `src/modelinfo/` (`ru-model`) | split by module dir |
| `crates/platform` (part B) | `desktop/**`, `hubauth`, `useragent`, `telemetry/**`, `attachment`, `evaluator`, `js`, `upstream`, `cache`, `harness`, `promptattach`, `userconfig` (module by `ru-cli`) | `ru-platform-b` (own module dirs) |
| `crates/fake` | `pkg/fake` (VCR proxy), `pkg/recording` | `ru-qa-e2e` |
| `crates/platform-ext` | `skills`, `promptfiles`, `toolinstall`, `snapshot`, `worktree`, `workspacemedia`, `gateway`, `content`, `remote`, `protect`, `modelsgateway`, `evaluator/provider` | `ru-platform-b` |
| `crates/model` | `pkg/model/**` (full `provider/contracts` extends core `Provider`), `pkg/rag/types`, `pkg/rag/prompts` | `ru-model` (`provider/catalog` lives in platform, re-exported) |
| `crates/configload` | `pkg/config` root (loader, validation), `config/sources`, `config/ocisource`, `pkg/oci` | `ru-config` |
| `crates/hooks` | `pkg/hooks`, `pkg/hooks/builtins` | `ru-runtime` |
| `crates/memory` | `pkg/memory/**` | `ru-tools` |
| `crates/tools` | `pkg/tools` root (non-MCP), `pkg/tools/builtin/**` except `agent`, `mcpcatalog` & `rag` (→ wave-3 rag crate), `pkg/permissions` | `ru-tools` (except `src/lifecycle/` ← `pkg/tools/lifecycle`, owned by `ru-mcp`) |
| `crates/mcp` | `pkg/tools/mcp`, `pkg/tools/builtin/mcpcatalog` | `ru-mcp` |
| `crates/runtime` | `pkg/runtime`, `pkg/session`, `pkg/agent`, `pkg/team`, `pkg/compaction`, `pkg/toolapproval`, `pkg/tools/builtin/agent`, `pkg/sessiontitle`, `pkg/plans`, `pkg/modelpicker` | `ru-runtime` |
| `crates/teamloader` | `pkg/teamloader`, `pkg/servesafety`, `bootstrap`, `creator`, `embeddedchat`, `codingharness`, `internal/serveteam` | `ru-cli` |
| `crates/app` | wave 5 `pkg/app`; now only `src/cli/` ← `pkg/cli` (runner/printer) | `ru-cli` (src/cli only) |
| `crates/cli` | `cmd/root`, `main.go` (+ `e2e/` tests by `ru-qa-e2e`) | `ru-cli` |
| `docker/`, `crates/*/tests/` QA suites | Docker test env, cross-crate & e2e tests | `ru-qa-unit`, `ru-qa-e2e` |

Deferred to later waves: `pkg/mcp` (serve side → `server` crate, wave 4), rag, sandbox, eval, server/a2a/acp/agui/ahp, app, tui, board, sdk, lint (INVENTORY §2).
Deviation from INVENTORY §1 item 1: `pkg/tools` root stays in `crates/tools`; `core` already holds the tool types `pkg/chat` needs, so no cycle.

## Rules for every agent

1. **Write only inside your own crate dir** and `docs/port/<crate>.md`. Never edit `docker-agent/`, other crates, the root `Cargo.toml`, or `crates/core`. Crate edges must follow the dependency order above — never add a dep on a higher crate.
2. Need a change in `crates/core` or another crate's public API? Send the exact proposal to the coordinator `hl-4e1ea961` via Herdr Link and keep working on something else meanwhile.
3. Add dependencies in **your crate's** `Cargo.toml` with explicit versions (`workspace = true` only for deps already in the root).
4. Build with your own target dir to avoid lock contention: `CARGO_TARGET_DIR=target/<agent-name> cargo test -p ruagent-<crate>`.
5. Research first: read the Go package + its tests, write `docs/port/<crate>.md` (structure, behaviours, edge cases, test list, Go→Rust mapping, what is deferred). Then port.
6. Keep JSON/YAML field names identical to the Go tags (wire/config compatibility).
7. Async = tokio; HTTP = reqwest (rustls); errors = `ruagent_core::Error` / thiserror at crate boundary.

## Design patterns (mandatory: mirror docker-agent)

Keep docker-agent's architecture and patterns; translate idioms, don't redesign.
Before writing code, list in `docs/port/<crate>.md` the patterns your Go packages use and how you map them.

- **Same module boundaries**: one Rust module per Go package/file group, same names (`pkg/model/provider/openai` → `model::provider::openai`).
- **Interfaces → traits**, kept small as in Go (`Provider`, `ToolSet`, startable lifecycle, `Runtime`). Optional Go interfaces checked by type assertion → separate trait + `as_any`/capability method, not one giant trait.
- **Registry / factory** for providers and toolsets (`provider.New`, registry by provider name, toolset type → constructor) — keep it, using a name → constructor map.
- **Functional options** (`options.Opt`, `WithXxx`) → builder or `Opts` struct with `with_xxx` methods; same option names and defaults.
- **Decorators / wrappers** (instrumented provider, router, rule-based, toolset wrappers: filter, named, deferral, approval) stay as wrapper types implementing the same trait.
- **Middleware for per-request behaviour** (e.g. `chatgptAuthMiddleware`, session ID on request context); never bake per-conversation state into client construction.
- **context.Context** → explicit `CancellationToken` (tokio-util) + per-call context struct when Go reads values from ctx.
- **Event stream from runtime** (runtime emits typed events over a channel to TUI/API) → `tokio::sync::mpsc` with an enum mirroring the Go event types.
- **Versioned config**: `v0, v1, … latest` modules, frozen old versions, upgrade chain to latest, same as `pkg/config`.
- **Errors**: Go sentinel/typed errors → enum variants; keep the same wrap/message text where tests assert it.
- Deviation from the Go design is allowed only when Rust forces it (ownership, no nil, generics); record each one with the reason under "Deviations" in `docs/port/<crate>.md`.

## Testing (mandatory, strict)

- Port **every relevant `*_test.go` case** of the packages you own: same scenarios, same expected values. Table-driven Go tests → one Rust test per row or a loop with labelled asserts.
- In `docs/port/<crate>.md` keep a test ledger: Go test name → Rust test name → status (ported / adapted / skipped + reason).
- Add tests for edge cases Go doesn't cover: empty input, malformed JSON/YAML, unicode, cancellation, timeouts, concurrent access, error paths.
- No network or real API keys in tests: mock HTTP (`wiremock`), fake providers, temp dirs (`tempfile`).
- Use `testdata/` fixtures copied from docker-agent where Go uses them.
- A task is **not done** until `cargo test -p <crate>` passes, `cargo clippy -p <crate> --all-targets -- -D warnings` is clean, and `cargo fmt` is applied.

## Reporting

When a milestone is done (or you are blocked), send the coordinator a short Herdr Link message:
`[<agent>] status=<done|blocked|progress> tests=<passed>/<total> notes=<one line>`.
