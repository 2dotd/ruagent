LOGIC: 89/89 Go funcs = 100% (15/15 Go source files: events, session, runtime, toolsets, providers, vertex, cloud, cloud_off, rag, rag_off, small, small_off, small_tags, bridge 19/19, handle 11/11, main 10/10). The runtime-backed session runs on the host (`native`) over ruagent-serve embeddedchat. On wasm32, `entry.rs` ports main/createSessionJS/chatJS/abortJS/runCompatChat and registers `globalThis.dockerAgent` over a `BrowserHost`; the module start registers `NoRuntime`, whose calls reject with ERR_NO_RUNTIME, because runtime/model/platform/configload still do not build for wasm32 (see the audit: Send-bound async_trait over reqwest's !Send wasm futures, no browser executor for tokio time/spawn, mio). So the browser build has the whole JS API but no agent behind it until those crates build there. No by-design N/A items.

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

Also migrated: the session turn lifecycle (`session.rs`, wasm32-clean):
concurrent-send and restarting rejections, abort that keeps the session
usable and emits nothing after it, pending-confirmation tracking by call ID,
confirm/elicitation answers with reject/decline fallback, per-turn usage
sums, idempotent close, and the compat `chat()` flow.

Also migrated (host, `native`): the runtime-backed session. `Host`
audits the YAML, loads the team with the browser toolset registry (remote
MCP, datetime, calculator, think, random, per-session todo/plan/memory,
user_prompt, session_context, fetch, api, model_picker, openapi, rag over
session documents) and the demo providers (OpenAI-compatible, Anthropic,
Google with the Vertex token rules, cloud bedrock/DMR), and drives it through
`ruagent_serve::embeddedchat` as the `ChatSession` backend.

On wasm32, `entry.rs` registers the full `dockerAgent` API over a
`BrowserHost`. The default `NoRuntime` host rejects `createSession`/`chat`
and throws from `parseConfig`/`listAgents`, because the runtime crates and
configload do not build there (see the audit below).

## Module map

| Go | Rust | Builds for wasm32 |
|---|---|---|
| `events.go` (`eventProjector`) | `events.rs` (`Projector`, over wire-JSON runtime events) | yes |
| `handle.go` `parseDecision`, `parseElicitationAnswer` | `answers.rs` | yes |
| `main.go` `parseConfigJS`, `listAgentsJS`; `bridge.go` `configToMap` | `config.rs` (feature `native`) | no (blocked) |
| `main.go` `parseSessionOptions`, `jsDocuments`; `bridge.go` `jsObjectToStringMap`, `boolField` | `options.rs` | yes |
| `runtime.go` `checkBrowserConfig`, `checkHooks`; `toolsets.go` `checkBrowserToolset`, `checkRemoteMCP`, `checkMemory`; `rag.go` `checkRAG`; `small_off.go`/`small.go` `checkOpenAPI`, `browserBuiltinHooks`, profile split | `audit.rs` (feature `native`, `Profile`) | no (needs config) |
| `main.go` JS registration | `bindings.rs` (`EventProjector`, `parseDecision`, `parseElicitationAnswer`) | yes |
| `session.go` `chatSession` (start/run/send, trackConfirmation, confirm, respondToElicitation, abort, restart, close, resumeRequest), `handle.go` `answer`, `main.go` `runCompatChat` | `session.rs` (`ChatSession` over a `Backend` trait, `Handle`, `compat_chat`) | yes |
| `session.go` `openSession`, `runtime.go` `host`/`newSession`/`lifetimeContext`, `small*.go` `browserFeatures`/`configVersions`/`modelsStore`/`profileLoadOpts`, `bridge.go` `jsToMessages`, `main.go` `runCompatChat` (with the session), `httpclient` `parseEgressProxyURL` | `host.rs` (`Host`, `EmbeddedBackend`, `run_compat_chat`, `messages_from_json`) | no (native) |
| `toolsets.go` `browserToolsets`/`browserToolsetCreators`/`browserMemory`/`mcpCreator`, `small_off.go` `registerOpenAPI`/`openapiCreator`, `rag.go` `registerRAG`/`ragCreator` | `toolsets.rs` | no (native) |
| `providers.go`, `vertex.go`, `cloud.go`, `cloud_off.go`, `small*.go` `registerProviders` | `providers.rs` (`demo_providers(profile, cloud)`) | no (native) |
| `bridge.go` JS glue (`throwingError`, `jsError`, `rejectedPromise`, `newPromise`, `promise`, `emit`, `notify`, `warnRejected`, `isThenable`, `awaitGate`/`awaitJS`, `firstArg`, `describe`, `stringifyJS`, `jsToJSON`) | `bridge.rs` | yes (wasm32 only) |
| `handle.go` `sessionHandle` (`newSessionHandle`, `method`, `send`, `emit`, `confirm`, `respondToElicitation`, `restart`, `close`, `closedStubs`) | `handle.rs` (`new_session_handle` over any `Backend`) | yes (wasm32 only) |
| `main.go` `onEventArg` | `bindings.rs` `on_event_arg` | yes |
| `main.go` `createSessionJS`/`chatJS`/`abortJS`/`main`, `runCompatChat` (JS side), `compatState`, `bridge.go` `jsToMessages` | `entry.rs` (`register`/`start`, `BrowserHost`, `NoRuntime`) | yes (wasm32 only); `NoRuntime` rejects until a wasm32 backend exists |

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

## wasm32 audit (why createSession/chat are blocked)

Done (target-gated, native resolution unchanged): `ruagent-support`
(`rusqlite`, `notify`, `libc`, workspace `tokio` moved to
`cfg(not(target_arch = "wasm32"))`; wasm32 gets `tokio`
sync/macros/io-util/rt/time and `getrandom/js`; `gitbranch`, `sqliteutil`,
`profiling`, `programresume` are host-only) and `ruagent-config`
(`httprelay` is host-only). With them `ruagent-core` builds too.
Deviation from the suggested opt-out `native` feature: target cfg needs no
feature plumbing through every inter-crate edge and no root `Cargo.toml`
change, and the restriction is the platform, not a choice.

Still blocked, and not fixable by gating dependencies:

1. reqwest's wasm `Response`/futures hold `web_sys` values and are
   `!Send`; `platform::httpclient` (`Middleware`, `BoxFuture`), every model
   provider and the core `Provider`/`ToolSet` traits are Send-bound
   `async_trait`s (~600 sites in core/platform/model/tools/mcp/runtime/
   teamloader/serve). Needs `?Send` variants on wasm32 or a Send wrapper
   around the HTTP layer, in crates owned by other lanes.
2. tokio time panics on wasm32-unknown-unknown (`Instant::now`) and
   `tokio::spawn` needs a runtime the browser does not have (~280 spawns,
   ~450 timer sites); needs an executor/timer abstraction
   (`wasm-bindgen-futures`, JS timers).
3. C dependencies without a wasm clang here: `ring` (rustls, mcp),
   bundled SQLite (runtime), `tree-sitter` (rag); plus `fs4`, `cap-std`,
   hyper servers (`serve`/`server`/`mcp`), `tokio::process`/`net`/`fs`.
4. `session::Backend` is synchronous; a browser backend must be async.

## Deviations

- `entry.rs`: the session factory is a `BrowserHost` trait (Go: the
  package-level `browserHost`); `chat()`'s thenable replies are awaited on a
  `spawn_local` task bounded by the turn (Go `awaitJS(turnCtx, …)`), and
  the answer reaches the turn through the session `Handle`. `abort()`
  cancels the run before or after the session opens (Go cancels `ctx`).

- Host sessions (`host.rs`): the `Backend` is synchronous, so
  `EmbeddedBackend` drives the async embedded chat through a tokio
  `Handle` (call from outside async code, multi-thread runtime). Abort
  cancels the turn's context through `Responder::abort` (Go `turn.cancel`).
- Rust `embeddedchat::new` only takes a built team, so `Host::new_session`
  loads it with `teamloader::load_with_config` and the browser registries
  (what Go passes as `LoadOpts`). Go's JS `${...}` expander is the
  engine-less env expander; `WithManagedOAuth(false)` has no runtime
  builder option (the redirect URI goes through
  `RuntimeConfig.mcp_oauth_redirect_uri`).
- The egress proxy is validated and stored on the session context
  (`EgressProxy`); like Go's native transports, nothing on the host reads
  it (only Go's browser transports route through it).
- Go build tags `docker_agent_wasm_small` / `_rag` / `_cloud` are runtime
  choices on the host: `Profile` and `Host::browser(profile, cloud)`.
- Cloud bedrock keeps the native credential resolution (Go's js build
  accepts only a bearer token); pass `token_key` /
  `AWS_BEARER_TOKEN_BEDROCK` in the session env.
- The openapi creator re-checks the spec URL against the session env map
  (Go reads the same values through the runtime config's env provider).

- `check_openapi` expands `${env.X}`/`${X}` from the session env before the
  scheme check; Go uses the JavaScript `${...}` expander (goja), which is not ported.

- The Go wasm binary embeds the whole runtime (`createSession`, `chat`);
  the Rust wasm build exports only the portable projector and reply
  parsers until the audit items above land. The JS glue those calls need
  (`bridge.rs`, `handle.rs`) is in place over the `Backend` trait.
- `handle.rs`: the browser runs one thread, so `confirm` and
  `respondToElicitation` apply the answer before returning an already
  settled promise (Go settles them on a goroutine while the turn waits);
  `send` reserves the turn (`ChatSession::reserve`) before the promise
  and runs it in a microtask (`run_reserved`).
- `awaitJS` takes a cancellation future in place of Go's `ctx`; a
  cancelled wait returns `context canceled`. Logging (`slog.Warn`) goes to
  `console.warn`.
- The exported projector and reply parsers now read JS values through
  `jsToJSON` (Go's `JSON.stringify` round trip) instead of
  `serde-wasm-bindgen`, and return plain values.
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
| bridge_test.go (the other 8: compat history/usage/abort, awaitJS, notify/emit) | — | blocked: JS promise glue and the runtime-backed session |
| runtime_test.go TestSendStreamsTextReasoningAndUsage | `session::tests::send_streams_and_sums_usage` | adapted (scripted backend) |
| runtime_test.go TestToolCallAsksForConfirmation, TestConfirmRejectsWhenNothingIsPending | `session::tests::confirmation_is_answered_during_the_turn` | adapted |
| runtime_test.go TestAbortCancelsTurnAndKeepsSessionUsable, TestUnansweredConfirmationDoesNotHangWhenAborted, TestPendingConfirmationClearsWhenTurnIsAborted | `session::tests::abort_cuts_the_turn_and_session_stays_usable` | adapted |
| runtime_test.go TestModelErrorRejectsWithoutFinish | `session::tests::model_error_rejects` | adapted |
| runtime_test.go TestRestartStartsFreshConversation, TestCloseIsIdempotentAndRejectsSend | `session::tests::restart_and_close` | adapted |
| runtime_test.go TestConcurrentSendIsRejected, TestSendIsRejectedWhileRestarting | `session::tests::reentrant_send_and_restart_are_rejected` | adapted |
| runtime_test.go TestResumeRequest | `session::tests::resume_request_maps_decisions` | ported |
| bridge_test.go TestCompatChatDeclinesConfirmationWithoutHandler, TestCompatChatHandlerAnswersConfirmation | `session::tests::compat_chat_answers_from_the_handler_and_closes` | adapted |
| — | `session::tests::{track_confirmation_clears_only_its_call, answer_falls_back_to_reject_and_decline}` | added |
| runtime_test.go (the other 15: tool loops, handoffs, fallback, history, env isolation, tool proxy, hooks running) and runtime_wasm_test.go | — | blocked: need a real runtime-backed session |
| toolsets_test.go (17), providers_test.go (2), vertex_test.go (1), cloud*_test.go (6), rag*_test.go (7), small*_test.go (9) | — | blocked: browser toolset/provider registries and build profiles depend on the runtime crates |

Totals: 27 Go tests ported or adapted, 33 blocked on the wasm32 audit; 26 Rust tests,
plus the `wasm32-unknown-unknown --no-default-features` build and clippy.
