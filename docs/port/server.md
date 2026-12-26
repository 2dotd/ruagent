# Port: `crates/server` (owner: ru-rag, taking over the `ru-server` brief)

Sources (docker-agent, read-only): `pkg/api`, `pkg/server`, `pkg/chatserver`, `pkg/runtime/remote`, `pkg/runtime/wire`, `pkg/mcp` (serve side).
`pkg/servesafety` is ported in `crates/teamloader/src/servesafety.rs` (coordinator decision; 3 Go tests ported: resolve_cases, resolve_rejects_invalid_yaml, resume_ceiling_cases).
Frozen inputs: `ruagent_runtime::runtime::{Event, Runtime}` (docs/port/runtime.md "Frozen API").

## 1. Go structure → Rust modules

| Go | Rust | Status |
|---|---|---|
| `pkg/api/types.go` | `api` | ported (wire types + 12 round-trip tests) |
| `pkg/server` `server.go` (routes, handlers, auth/security middleware) | `server::{routes, handlers, security}` | in progress (security: url/mime/csrf/middleware + tests ported; routes/handlers todo) |
| `pkg/httpsec` | `ruagent_support::httpsec` (qw-c3) | NOT owned here — coordinator decision: `LoopbackHost`/`ValidateListenerAuth`/`BearerAuth`/`ParseOrigins` come from `ruagent_support`; the routes/listen modules wire them through a seam |
| `pkg/server` `session_manager.go`, `session_release.go` | `server::{session_manager, session_release, seams}` | in progress — slice 1 ported (manager core: event-log lifecycle, attach/detach, delete chain, recall, persistence; release: await_stream_idle/release_runtime/dispose_team; 6 seam traits). Slice 2a CreateSession + 2b ForkSession landed; 2c seams/team refactor landed; title jobs (`startAutoTitle`/`runAutoTitle`) landed; RunSession + remaining model/safety mutators in progress (parts blocked on qw-a1 teamloader + qw-d1 safety APIs) |
| `pkg/server` seams (`eventmerge`, `sessiontitle`, `teamloader`, `newRuntime`, recall/elicitation-sink type assertions) | `server::seams` | seam traits + defaults (see §5); real impls land in their owning crates |
| `pkg/server` `idempotency.go` | `server::idempotency` | ported (3 Go tests 1:1 + 4 edge cases = 7) |
| `pkg/server` `eventlog.go` (per-session sequenced event log + replay) | `server::eventlog` | ported (12 tests) |
| `pkg/server` `listen*.go` (TCP, unix socket, fd) | `server::listen` | todo |
| `pkg/server` `source_loader.go` | `server::source_loader` | ported (11 of 12 Go tests; teamloader-seam test pending) |
| `pkg/server` `mcp_apps.go` | `server::mcp_apps` | todo |
| `pkg/runtime/wire` | `wire` | todo |
| `pkg/runtime/remote` | `remote` (`RemoteRuntime: Runtime` over HTTP + SSE) | todo |
| `pkg/chatserver` | `chatserver` (OpenAI-compatible chat completions) | todo |
| `pkg/mcp` serve side | `mcp` (rmcp server) | todo |

## 2. Wire formats

- **JSON**: every `api` type keeps the Go tag names, including the camelCase agent-management responses (`originalPath`, `zipPath`, `filePath`, …). Go `omitempty` → `skip_serializing_if`; Go slices/maps/pointers without `omitempty` keep their `null` (`SessionSnapshotResponse.messages`, `ResumeElicitationRequest.content`, `UpdateSessionPermissionsRequest.permissions`) via `Option`.
- **Times**: `time.Time` → `chrono::DateTime<Utc>` (RFC 3339).
- **Events**: the SSE payload of `/api/sessions/:id/events` and of `run_agent` streams is a `runtime::Event` serialized with its `type` tag (frozen registry).
- **SSE framing** (to verify against `server.go` when the routes are ported): `id: <seq>` + `data: <json>` + blank line; `Last-Event-ID` header or `?since=` replays from the event log; heartbeat comments keep idle connections open.
- **Errors**: `ErrorResponse { code?, message }`; `code = "unknown_session"` distinguishes an unknown session from a missing route.

## 3. Routes (`pkg/server/server.go`)

Unauthenticated: `GET /health`, `GET /ready`.
Under `/api` (auth token + security middleware; `requireJSON` on bodies):

| Method | Path | Handler |
|---|---|---|
| GET | /agents, /agents/:id, /agents/:id/:agent_name/tools/count | agents |
| GET | /sessions, /sessions/:id, /sessions/:id/status, /sessions/:id/snapshot, /sessions/:id/models, /sessions/:id/queue, /sessions/:id/recovery | session reads |
| GET | /sessions/:id/events | SSE event stream (`Last-Event-ID`, `since`) |
| POST | /sessions, /sessions/:id/fork | create / fork |
| DELETE | /sessions/:id | delete |
| POST | /sessions/:id/agent/:agent[/:agent_name] | run agent (streams events) |
| POST | /sessions/:id/resume, /elicitation, /steer, /followup (`Idempotency-Key`), /tools/toggle | runtime control |
| PATCH | /sessions/:id/safety-policy, /permissions, /title, /tokens, /starred | session updates |
| POST/PATCH | /sessions/:id/messages, /messages/:msg_id, /summaries | message edits |
| GET/POST | /sessions/:id/mcp-apps/:app_id/resource, /tools/call (`X-MCP-Apps: 1`) | MCP apps |
| POST | /sessions/batch/delete, /sessions/batch/export | batch |
| POST | /mcp-oauth/callback | OAuth callback |
| GET | /ping, /ready (sessions group) | liveness |

## 4. Patterns

| Go | Rust |
|---|---|
| echo router + middleware | axum `Router` + tower layers |
| `httptest.NewRecorder`/`NewServer` | `tower::ServiceExt::oneshot`; in-process `axum::serve` on 127.0.0.1:0 for the remote client |
| synctest timeouts in the session manager | `#[tokio::test(start_paused = true)]` |
| `Runtime` interface | frozen `ruagent_runtime::runtime::Runtime` trait; remote runtime implements it |
| team loading (`teamloader`, `serveteam`) | `TeamLoader` seam trait until ru-configload publishes teamloader |

## 5. Deviations

- `source_loader`: Go stores the `error` value; `configload::Error` is not `Clone`, so the rendered text is kept and re-rendered via `Error::Message` (round-trips exactly for message errors).
- `source_loader`: Go `TestTeamloaderAdoptsEncryptedConfigThroughSourceLoader` is pending the teamloader `LoadWithConfig` seam (ru-teamloader has not landed it); the decorator-side capability passthrough is covered by `loader_forwards_encrypted_config` + `encrypted_config_follows_refresh` + `encrypted_config_absent`.
- `security/url`: faithful `net/url` port. Non-UTF-8 host bytes are representable internally but `parse_host` (String wrapper) fails closed; `parse_host_bytes` keeps the raw bytes for the byte-exact Origin==Host comparison (Go semantics). netip error texts are approximations; zoned IPv6 literals (`fe80::1%eth0`) are rejected (Go accepts zones in `ParseIP`, but docker-agent never feeds them and `httpsec.LoopbackHost` rejects zones via its own checks).
- `security/mime`: full `ParseMediaType`/`FormatMediaType` port, every output cross-verified empirically against go1.26.1. Boundary deviation: Go operates on bytes, so non-UTF-8 parameters pass through lossily; the Rust port takes `&str` (UTF-8 by construction) and is lossy only at that boundary. `ContentLength = -1` (Go test's "unknown length" case) is not reproduced — `requireJSON` never reads the body, so the decision is identical.
- `security` middleware: non-UTF-8 `Host` header reads as absent (fail-closed); Go's transport rejects such Host headers earlier with 400 (`httpguts.ValidHostHeader`), so reachable-request decisions are unchanged. `localhost` comparison is ASCII-insensitive (Go `strings.EqualFold` is Unicode-aware; non-ASCII "localhost" variants are not a realistic Host-header vector). echo's `DefaultHTTPErrorHandler` shape is reproduced: `{"message": msg}` JSON, and HEAD → status with no body (echo Issue #608).
- axum layer order: the LAST `.layer()` is the outermost service (runs first). Pinned by `cross_origin_routes_force_post_check` (attacker origin + valid bearer must be 403, not 401 — CSRF before bearer, matching Go's middleware order).
- `session_manager` locks: Go's `sync.Mutex` guards split by usage — `sm.mux`/`modelSwitch` are Tokio mutexes (held across async store I/O), `eventLogsMu`/`snapshotBoundary`/`titleMu` stay std mutexes (leaf, sync-only), and the `streaming` guard — which Go only ever acquires through TryLock in the manager — is an atomic `TryMutex`; its blocking `Lock` (external attachment holders only) yield-spins instead of parking an OS thread. Go's bare `rt.session`/`rt.cancel` fields (mutated under `modelSwitch`) are `StdMutex` slots on the Arc-shared `activeRuntimes` entry — same discipline, enforced by the type system; critical sections never await.
- `session_manager`: `WaitReady`/`WaitStopped` report Go `ctx.Err()` as `ruagent_core::Error::Cancelled` (ruagent has no per-context error text); `WaitStopped`'s timeout keeps Go's exact text `timeout waiting for session %s to stop`. ruagent's `Store` trait is ctx-free, so manager methods that thread ctx in Go (`GetSession`, `deleteSession`, `updateActiveSession`) keep the parameter for API parity but do not pass it to the store.
- `session_manager` recall pump: std lock guards are not `Send`, so the store update reads a snapshot clone of the live session (identical content); Go passes the live `*Session` pointer. The recall marker IS stamped and persisted: `recalled.message.recall = msg.recall` (Go `recalled.Message.Recall = msg.Recall`, session_manager.go:1696 — qw-d1 landed `ChatMessage.recall` in 6263bfa, closing the earlier gap); the context flag rides qw-d1's `runtime/message_queue.rs` helpers (`with_recall`/`is_recall`, re-exported through `seams`), matching Go `runtime.WithRecall`/`IsRecall`.
- `session_release`: Go's `defer recover()` around `rt.Close()` becomes a nested `tokio::spawn` whose JoinError panic branch logs the same way; `Close` runs in `spawn_blocking` (sync and may block on background agents) under `tokio::time::timeout` — on timeout the blocking task is detached and keeps running, exactly like Go's goroutine outliving the select. Tests use the real Tokio clock (Go's `Eventually` is wall-clock too; `spawn_blocking` is not governed by paused clocks).
- `dispose_team`: Go also walks `t.linkedAgents`, `a.ForceHandoff()` and `a.ownedToolsets` (via `Agent.DisposableToolSets`); ruagent's `Agent`/`Team` do not expose those yet (qw-d1), so only the available agent/sub-agent/handoff graph is disposed. Rust `dispose` stops ALL leaf toolsets regardless of started state, so the Go test's `started == 1` assertion (Rust `Agent::tools()` does not start toolsets) is dropped; `stopped == 1` is still pinned.
- `seams`: `RuntimeFactory` default fails closed ("not wired") — Go's nil `newRuntime` falls back to `runtime.New`, whose ruagent equivalent needs the teamloader pipeline (qw-a1) and elicitation/recall wiring (qw-d1). `EventMerger` default is identity passthrough (Go `eventmerge` not landed; `DEFAULT_COALESCE_WINDOW = 50ms` matches `eventmerge.DefaultWindow`). `TitlePlanner` default reports no eligible title (Go `sessiontitle.Prepare` → nil). `CommandResolver` default has no commands (Go `LookupSessionCommand` miss). `ServerRuntime::set_recall_handler` takes a future-returning handler (Go's `RecallHandler` is sync; recall delivery persists through the async store before the run starts). `mirrors_elicitation_on_run_stream` moved to the frozen `Runtime` trait (commit 0828298; Go's `elicitationSinkMirror` assertion now resolves on `Runtime` itself).
- `session_manager` `create_session`: `ErrInvalidWorkingDir` rides as `SessionError::InvalidWorkingDir(String)` (Go's `fmt.Errorf("%w: detail", …)` detail after the sentinel text); the enum compares by discriminant only (manual `PartialEq`, mirroring `errors.Is` — a derived compare would demand payload equality). `abs_path`'s `getwd` failure wraps the `io::Error` instead of surfacing Go's verbatim text (unreachable in practice on a running daemon).
- `session_manager` `fork_session`: `ErrForkOutOfRange`/`ErrForkInSubSession` ride as `SessionError::ForkOutOfRange(i64)`/`ForkInSubSession(i64)` (the offending ordinal is the payload; the rendered text keeps Go's `: %d` / ` at ordinal %d` shape). Go's `TestForkSession_ConcurrentWithLiveSessionMutation` pins a data race (#3590) that is structurally absent in Rust — `InMemorySessionStore::get_session` returns an OWNED CLONE, not Go's live shared `*Session` — so the ported test runs under a multi-thread runtime and pins the weaker property that concurrent forks serialise under the manager `mux`, all succeed while the stored session is mutated through `Store::add_message`, and none deadlock. Go's `userMessageOrdinalToItemIndex` walks a `MessagesSnapshot` for the same reason; the Rust helper walks the owned `parent.messages` directly.
- `session_manager` tests: Go's `t.TempDir()`/`symlinkOrSkip`/`t.Chdir` become `tempfile::TempDir` (drop-cleaned), a `symlink_or_skip` helper returning false on Windows (skip semantics; unix failure is a test error like Go's `t.Fatalf`), and a process-wide `set_current_dir` under a restoring `CwdGuard` (Go's chdir is test-scoped; the single relative-path test is the only cwd consumer, all others use absolute temp paths).
- `session_manager` RunSession event plumbing: Go's `streamChan` is an UNBUFFERED channel — `sendStreamEvent` returns only when a receiver actually receives (session_manager.go:1409,1499); tokio mpsc has no unbuffered mode, so a capacity-1 buffer is paired with a 0-permit semaphore as a rendezvous (the receiver grants a permit right before each `recv`; the sender acquires one before sending — at most one event in flight, a send blocks until the receiver is ready, and the held permit guarantees the buffer slot is free so `send` itself never suspends). Go's `select { case events <- event; case <-ctx.Done() }` maps to a `tokio::select!` over the permit acquisition and `ctx.cancel.cancelled()`; the Rust version also returns `false` when the receive half is gone (Go would block forever there; RunSession cancels the stream ctx at teardown, so `false` is the closest reachable outcome). Go's `titleEvents := make(chan runtime.Event, 2)` (:1414) is a plain buffered `mpsc(2)` — the same shape, no rendezvous. `StreamRecv::recv` takes `&mut self` (mpsc's `Receiver::recv` mutates the slot; Go's chan read needs no mutation). The ported cancellation test keeps Go's 2s wall-clock guard; Go runs it under synctest virtual time, the Rust port uses the real clock (success path is immediate either way). Go's `runtime.SessionTitle("session", "title")` constructor helper is not landed — the test fills the `Event::SessionTitle` variant fields directly (version 0 / empty source are the helper's zero values).
- `session_manager` `apply_run_model_override`/`apply_stored_overrides`: `ErrModelSwitchingNotSupported` (session_manager.go:2469) rides as `SessionError::ModelSwitchingNotSupported`. Go's `undo func(context.Context)` becomes the `UndoModelSwitch` newtype (FnOnce — it consumes the captured model-state snapshot; the Debug wrapper exists only so `Result` stays unwrappable in tests). Go's `applyRunModelOverride` is a SessionManager method that never touches the receiver; both helpers are free fns in Rust, matching `applyStoredOverrides`'s Go shape. `rs.session` is cloned out via `session_handle` (never holding the StdMutex across a runtime call — Go reads the bare field under `modelSwitch`). Test adaptation: Go's "unsupported" fake (`fakeRuntime`) simply lacks `SetAgentModel` (compile-time no-call guarantee); the Rust `ModelSwitchingRuntime` fake carries a `supports_switching` flag and records `set_agent_model` calls, pinning the same no-call property at runtime. Go's `modelSwitchingRuntime` channel machinery (`availableModelsCalled`/`*Delay`, for lock-contention tests) is dropped — not needed by these cases.
- `session_manager` `apply_agent_switch_commands`: the `CommandResolver` seam signature takes `(ctx, rt: &dyn ServerRuntime, sess: Option<&SharedSession>, input)` — Go's `LookupSessionCommand`/`ResolveSessionCommand` take the narrow `commandLookup`/`commandSource` interfaces plus a nil-able `*Session`; `ServerRuntime` is a superset (carries `current_agent_info`), and dyn-trait upcasting is unavailable, so the wider type is the closest equivalent (deviation from Go's narrower lookup). Rust's `CurrentAgentInfo` has no `Commands` field yet (config types land later), so command tables ride the injected resolver (selected by `rt.current_agent_name` — the same table Go's lookup reads) instead of the runtime; the default `NoCommandResolver` keeps Go's "agent declares no commands" miss/echo behavior. Error wrapping: Go `fmt.Errorf("switch agent to %q: %w", …)` + `errors.Is` becomes `Error::Other(anyhow)` with the Go rendered text pinned in tests — anyhow flattens the cause into the message, so there is no typed error left to compare against. Go's JS/tool-expansion path for instruction commands is not reproduced (no server test reaches it through `applyAgentSwitchCommands` — those commands carry no agent and are skipped before resolve).
- `session_manager` title jobs (`startAutoTitle`/`runAutoTitle`, session_manager.go:1894-1964): Go's package-level `sessiontitle.Prepare` becomes the `TitlePlanner` seam — the closure owns the `TitleAttempt` (Go's `Attempt.Generate` is a method on the package type); the default `NoTitlePlanner` reports no eligible title, exactly like Go's `Prepare` → nil. `rootStarted <-chan struct{}` maps to `Option<oneshot::Receiver<()>>` (Go's nil channel → `None`: the initial job's wait then ends only on ctx cancellation); Go's `events chan<- runtime.Event` maps to `Option<mpsc::Sender<Event>>` with `try_send` — matching Go's non-blocking `select { case events <- event; default: }` (a full/absent side channel drops the live copy; the replay log has it). Go's `context.WithoutCancel(ctx)` maps to `Context::without_cancel` (the job ctx survives parent cancellation; only `cancelTitleJob`'s token ends it). Deviation: Go runs the `SaveAutoTitle` store transaction on the live `*Session` and merges the committed state under `sess.mu`; ruagent's `SharedSession` guard is a std `RwLock` guard — not `Send` across the await — so the store transaction runs on a snapshot clone (identical content: the model-switch lock is held, so no other title writer can interleave) and the committed state is merged back into the live session under a short write guard. The seam's generate returns `Result` (Go's `Attempt.Generate` swallows provider errors into `(claim, "")`); an `Err` maps to the default state + empty title — the store transaction then rejects the save, the closest reachable outcome to a failed generate. Go's `runtime.SessionTitleVersioned`/`SessionTitle` constructor helpers are not landed — `session_title_event` fills the `Event::SessionTitle` variant directly; Go embeds a zero `AgentContext`, ruagent's requires a timestamp, so the helper uses `AgentContext::new("")` (empty agent name, current time).

## 6. Test ledger

`pkg/api` has no Go tests; `api::tests` (12) are new round-trip/omitempty tests built from the Go tags.
Ported so far (all verified with `cargo test --offline -p ruagent-server`, 151 passing total):

| Module | Rust tests | Go source |
|---|---|---|
| `api` | 12 | — (new, from Go tags) |
| `eventlog` | 12 | `eventlog_test.go` (11 Go tests → 12 Rust) |
| `idempotency` | 7 | `idempotency_test.go` (3) + 4 edge cases |
| `source_loader` | 11 | `source_loader_test.go` (11 of 12; 1 pending teamloader seam) |
| `session_release` | 8 | `session_release_test.go` (8 of 9; `TestRunSession_RecordsTeamForRelease` pending RunSession, slice 2) |
| `session_manager` | 65 | `session_workingdir_test.go` (5 top-level → 28 Rust incl. subtests) + `session_models_test.go` CreateSession (→ 4) + `session_manager_test.go` fork (5 `TestForkSession_*` + `TestUserMessageOrdinalToItemIndex` → 7 Rust, incl. 1 sub-session edge case with no Go test) + `session_manager_test.go` `TestApplyAgentSwitchCommands_*` (9 Go → 9 Rust) + `session_models_test.go` `TestApplyStoredOverrides` (4 Go subtests → 4 Rust) + 5 additive `apply_run_model_override` cases (no direct Go test yet) + `session_manager_test.go` `TestSendStreamEvent_CancellationUnblocks` (1 Go → 1 Rust) + 1 additive `recall_session_stamps_recall_marker_on_message` case (Go `session_manager.go:1696`) + 6 additive title-job cases (`startAutoTitle`/`runAutoTitle`, session_manager.go:1894-1964 — Go's integration `title_lifecycle_test.go` pins these end-to-end through RunSession; pending the RunSession slice) |
| `security::url` | 11 | `net/url` (no Go tests ported; matrix built from `url_test.go` cases + empirical go1.26.1 cross-checks) |
| `security::mime` | 11 | `mime` (no Go tests ported; every case cross-verified against real go1.26.1 output) |
| `security::csrf` | 7 | `net/http/csrf.go` Check logic + `security_test.go` browser-mutation matrix at Check level |
| `security` (middleware) | 7 | `security_test.go` (TestServerBrowserMutations 10, TestServerCrossOriginRoutes 11, TestServerJSONContentType 11, TestServerBearerAuthentication 4+ — driven through stub axum routers) |

`pkg/httpsec` test matrices (TestLoopbackHost 21, TestValidateListenerAuth 8, TestBearerAuth 5,
TestParseOrigins 14 = 48 Go cases) belong to qw-c3's `ruagent_support::httpsec` port, not here.

Go packages still to ledger: server (262), runtime/remote (55), chatserver (75), mcp (25), runtime/wire (6).
