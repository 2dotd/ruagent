LOGIC: 4/16 Go source files fully = 25% (events.go, rag_off.go, cloud_off.go, small_tags.go; 7 more partially: handle.go, main.go, bridge.go, runtime.go, toolsets.go, rag.go, small_off.go/small.go profile tables. Left: session.go, providers.go, cloud.go, vertex.go and the session halves, blocked on wasm32 builds of the runtime crates)

# `crates/wasm` — port of docker-agent `cmd/wasm`

Owner: ru-tooling (wave 7). Package `ruagent-wasm` (`cdylib` + `rlib`,
`publish = false`).

```sh
# browser build (default features off)
cargo build -p ruagent-wasm --target wasm32-unknown-unknown --no-default-features --release
wasm-bindgen --target web --out-dir web target/wasm32-unknown-unknown/release/ruagent_wasm.wasm
# host build/tests (native feature: config parsing)
cargo test -p ruagent-wasm
```

## Migrated vs left out

Migrated: the session options parser with the document caps (1000 docs,
16 MiB), the browser config audit (the security boundary: stdio/catalog MCP,
local-only MCP fields, memory/cache/prompt-file paths, non-http openapi specs,
non-builtin or host-touching hooks, RAG docs/database/VCS) with the default,
small and rag profiles, the event projection the page consumes (every Go event kind,
including the handoff-from-`agent_info` rule), the confirmation and
elicitation reply parsing, and `parseConfig`/`listAgents` (`configToMap`)
on the host, all behind a crate that builds for `wasm32-unknown-unknown`.

Left out (blocked, see the audit below): the in-browser session loop
(`createSession`, `chat`, abort), browser toolset/provider registries, RAG
and the small/cloud build profiles. They need the runtime crates to build
for wasm32.

## Module map

| Go | Rust | Builds for wasm32 |
|---|---|---|
| `events.go` (`eventProjector`) | `events.rs` (`Projector`, over wire-JSON runtime events) | yes |
| `handle.go` `parseDecision`, `parseElicitationAnswer` | `answers.rs` | yes |
| `main.go` `parseConfigJS`, `listAgentsJS`; `bridge.go` `configToMap` | `config.rs` (feature `native`) | no (blocked) |
| `main.go` `parseSessionOptions`, `jsDocuments`; `bridge.go` `jsObjectToStringMap`, `boolField` | `options.rs` | yes |
| `runtime.go` `checkBrowserConfig`, `checkHooks`; `toolsets.go` `checkBrowserToolset`, `checkRemoteMCP`, `checkMemory`; `rag.go` `checkRAG`; `small_off.go`/`small.go` `checkOpenAPI`, `browserBuiltinHooks`, profile split | `audit.rs` (feature `native`, `Profile`) | no (needs config) |
| `main.go` JS registration | `bindings.rs` (`EventProjector`, `parseDecision`, `parseElicitationAnswer`) | yes |
| `runtime.go`, `session.go`, `handle.go` (sessions), `bridge.go` (chat/abort/awaitJS), `providers.go`, `toolsets.go`, `cloud*.go`, `vertex.go`, `rag*.go`, `small*.go` | — | blocked |

## Patterns

- `syscall/js` values → `serde_json::Value` in the portable modules;
  `undefined` arrives as `null`. `bindings.rs` converts with
  `serde-wasm-bindgen` (`json_compatible`, so maps become plain objects).
- Go `embeddedchat.Event{Err, Done, RuntimeEvent, Elicitation}` → `events::Input`.
- The projector reads runtime events in their JSON wire form (`type` tag),
  so it needs no runtime crate and works for any host that streams events
  (the API server SSE stream emits the same shape). Tests build events with
  the real `ruagent_runtime::Event` constructors and serialize them, so the
  field names are checked against the Rust wire types.
- Go build tags (`docker_agent_wasm_small`, `docker_agent_wasm_rag`) →
  Cargo features; only `native` exists so far.

## wasm32 audit (why the session API is blocked)

`cargo check -p ruagent-config --target wasm32-unknown-unknown` fails, so
everything above `support` does too:

1. `ruagent-support` → `rand` → `getrandom 0.2` without the `js` feature.
   Fixable with a wasm-target `getrandom = { features = ["js"] }` dep.
2. Workspace `tokio = { features = ["full"] }` pulls `mio` with `net`, which
   has no `wasm32-unknown-unknown` backend (hard `compile_error!`). Every
   crate inherits the workspace tokio, so this needs a root-level change
   (tokio features per crate, `rt`/`sync`/`macros`/`time` only on wasm).
3. `ruagent-support` links `rusqlite` (`bundled` C SQLite), `notify`,
   `ignore`, `libc` unconditionally; these need `cfg(not(target_arch =
   "wasm32"))` gating or a feature, in the support crate.
4. Runtime/tools/model use `reqwest` (works on wasm via fetch, but with a
   different feature set), process spawning and the filesystem.

Items 2–4 are not additive one-line changes in other crates (they change
every crate's dependency set), so per the coordinator policy they are
**blocked** and ledgered here instead of attempted. Proposal for the
coordinator: make `tokio` features per crate, then put sqlite/notify/fs
watchers in `ruagent-support` behind a default `native` feature.

## Deviations

- `check_openapi` expands `${env.X}`/`${X}` from the session env before the
  scheme check; Go uses the JavaScript `${...}` expander (goja), which is not ported.

- The Go wasm binary embeds the whole runtime (`createSession`, `chat`);
  the Rust wasm build exports only the portable projector and reply
  parsers until the audit items above land.
- `parseConfig`/`listAgents` work on the host (`native` feature) with the
  same output shape and error prefixes; they are not exported to JS yet.
- Rust `Event::ElicitationRequest` has no `meta` field (Go has one); the
  projector forwards `meta` when present on the wire and `null` otherwise.

## Test ledger (Go: 60 funcs, `js && wasm` only)

| Go test | Rust test | Status |
|---|---|---|
| events_test.go TestProjectContentAndControlEvents | `events::tests::project_content_and_control_events` | ported |
| TestProjectToolEvents | `project_tool_events` | ported (`js.ValueOf` check dropped: no JS in host tests) |
| TestProjectHandoffsFromAgentInfo | `project_handoffs_from_agent_info` | ported |
| TestProjectFallbackUsageAndElicitation | `project_fallback_usage_and_elicitation` | ported (elicitation built as wire JSON: Rust event lacks `meta`) |
| TestReasoningResetAndDeltaMessageIdentity | `reasoning_reset_and_delta_message_identity` | ported |
| bridge_test.go TestParseDecisionAndElicitationAnswer | `answers::tests::parse_decision_and_elicitation_answer` | ported |
| runtime_test.go TestOpenSessionRejectsUnsupportedConfig | `audit::tests::rejects_host_only_config` | adapted (key rows, on the audit directly) |
| runtime_test.go TestOpenSessionAcceptsRemoteMCPAndBuiltinHooks | `audit::tests::accepts_remote_mcp_and_browser_hooks` | adapted |
| runtime_test.go TestCheckRemoteMCPRejectsMissingURL | `audit::tests::rejects_host_only_config` (bare-struct assert) | ported |
| rag_test.go (key rows) | `audit::tests::rag_requires_session_documents_and_no_persistence` | adapted |
| bridge_test.go TestJSDocuments | `options::tests::documents_enforce_types_and_limits` | adapted |
| — | `options::tests::parses_options`, `audit::tests::unknown_agent_and_errors_are_joined` | added |
| — | `config::tests::{parse_config_maps_agents_and_models, list_agents_keeps_declaration_order, errors_are_prefixed, legacy_versions_are_upgraded}` | added (Go has no direct test) |
| bridge_test.go (12 others: compat chat, awaitJS, jsDocuments, notify/emit) | — | blocked: need `chat`/session in wasm |
| runtime_test.go (28), runtime_wasm_test.go (1) | — | blocked: embedded session loop |
| toolsets_test.go (17), providers_test.go (2), vertex_test.go (1), cloud*_test.go (6), rag*_test.go (7), small*_test.go (9) | — | blocked: browser toolset/provider registries and build profiles depend on the runtime crates |

Totals: 6 Go tests ported, 54 blocked on the wasm32 audit; 10 Rust tests,
plus the `wasm32-unknown-unknown --no-default-features` build and clippy.
