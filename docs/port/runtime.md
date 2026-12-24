# ruagent-runtime port

Owner: `ru-runtime`. Crate: `crates/runtime` (also owns `crates/hooks`, still pending).
Deps: core, support, config (+ later model, hooks, tools, mcp).

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/compaction` | `compaction` | done |
| `pkg/session/session.go`, truncate, cap | `session` | done |
| `pkg/session/store.go` | `session::store` (trait, InMemory, SQLite) | trait done; schema not yet Go-identical |
| `pkg/agent` | `agent` (builder `with_*`) | core done |
| `pkg/team/team.go` | `team` | done (permissions/evaluators deferred) |
| `pkg/modelerrors`, `pkg/backoff` | `modelerrors` → adapter over `ruagent_support` | done |
| `pkg/runtime/event.go`, `event_registry.go` | `runtime::event` | done (all 49 registry types) |
| `pkg/runtime/streaming.go`, `xml_tool_calls.go` | `runtime::streaming` | done |
| `pkg/runtime/resume.go`, `toolexec.ResumeRequest` | `runtime::resume` | done |
| `pkg/runtime/runtime.go` `Runtime` interface | `runtime::Runtime` trait | done (subset, see below) |
| `fallback.go`, `loop.go`, `loop_steps.go`, LocalRuntime | — | TODO |
| `pkg/hooks`, `pkg/hooks/builtins` | `crates/hooks` | TODO |
| toolapproval, tools/builtin/agent, sessiontitle, plans, modelpicker | — | TODO |

## Patterns

- Interfaces become traits: `Runtime`, `session::store::Store` (async_trait).
- Functional options become builders: `Agent::builder(..).with_*()` and `Session::new().with_*()`.
- `context.Context` becomes `ruagent_core::Context`, with cancellation via `ctx.cancelled()`.
- The event stream uses `EventSink` over `tokio::sync::mpsc::unbounded_channel`, carrying the `Event` enum.
- Typed Go errors become `Error::Other(anyhow)`. Classification walks the source chain using `ruagent_support::modelerrors`.

## Public API (frozen)

1. **`runtime::Event`** (`pkg/runtime/event.go`, `event_registry.go`, `routing.go`, `mcp_apps.go`, `evaluator_usage.go`)
   - The enum is serde-tagged by `type`, and each variant flattens `AgentContext{agent_name (omitempty), timestamp}`.
   - `EVENT_TYPES` lists all 49 registry tags, and a test round-trips every one.
   - Field names match the Go JSON tags.
   - Payloads whose packages are not ported yet are kept opaque as `serde_json::Value`: budget `stop_message`/`budgets`, `evaluation`, `decision`, elicitation `schema`, MCP app `tool`/`result`.
   - `MessageAdded.message` is `serde(skip)`, matching Go `json:"-"`.
2. **`runtime::Runtime`** (`pkg/runtime/runtime.go:52`)
   - Methods: current_agent_info/name, set_current_agent, current_agent_tools, restart_toolset, emit_startup_info, emit_agent_info, reset_startup_info, run_stream (returns `UnboundedReceiver<Event>`), run, resume(`ResumeRequest`), resume_elicitation, session_store, summarize, update_session_title.
   - Deferred: toolset statuses (→ `ruagent_tools::lifecycle`), PermissionsInfo, skills, and MCP prompts. These will be added later as default methods, which is non-breaking.
3. **`session::store::Store`** (`pkg/session/store.go`)
   - Methods: add/get/get_sessions/get_session_summaries/delete/update_session, set_session_starred, add_message→i64, update_message, add_sub_session, add_summary, persist_compaction, add_error, add_termination, update_session_tokens, update_session_title, close.
   - Not yet included: GetSessionByOrigin, AddEvaluation, AddRoutingDecision, UpdateTitleState.
   - **Open:** the SQLite store currently creates a simplified current-state schema. Go replays 34 migrations from `pkg/session/migrations.go`, including the `UpFunc` `migrateMessagesToSessionItems`. Porting those migrations verbatim, so that Go databases open unchanged, is the next store task.

## Deviations

- Session is shared as `Arc<RwLock<Session>>`, and no lock is held across `.await`.
- Agent parents are held as `Weak` because of the Arc graph.
- Core has no Media, OpenAIResponse, ProviderState, ThoughtSignature, ServerFallback or UsageAttempts. `handle_stream` skips those, along with the media-file markers and answer-draft checkpointing; the related Go tests are skipped.
- The Go reader goroutine is replaced by `select!` on `stream.next()`, and the idle watchdog uses `tokio::time::timeout`. Dropping the stream stands in for Go's `cancelStream`.
- `reported_message_tokens` in compaction keeps reasoning tokens only for stored `reasoning_content`, because there is no OpenAIResponse.

## Test ledger (114 passing)

| Go test file | Rust | Status |
|---|---|---|
| compaction_test.go | compaction/tests.rs (24) | ported (document-text case skipped) |
| session_test.go, truncate_test.go, add_message_tool_result_cap_test.go, last_message_content tests | session/tests.rs | ported |
| store_test.go, store_memory_test.go (core cases) | session/store.rs tests (both stores) | partial: branch, resolve-ref and migration tests pending |
| team tests | team.rs | ported |
| streaming_test.go | runtime/streaming/tests.rs | ported, media/marker cases skipped |
| xml_tool_calls_test.go | streaming tests | ported |
| event tests | runtime/event.rs | registry round-trip |
| runtime_test.go, fallback_test.go, loop tests, hooks (53 files) | — | TODO |

Edge cases already covered: out-of-order and interleaved tool-call deltas, an empty or whitespace assistant turn, a provider error mid-stream and before any data, cancellation mid-stream, idle-timeout boundaries, typed errors surviving wrapping, and concurrent store writes.
Still to add, once the loop exists: a tool error, cancellation during a tool run, concurrent sessions, and compaction thresholds in the loop.
