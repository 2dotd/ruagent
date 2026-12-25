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
| `pkg/server` `session_manager.go`, `session_release.go` | `server::session_manager` | todo (blocked on runtime APIs — seam traits planned) |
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

## 6. Test ledger

`pkg/api` has no Go tests; `api::tests` (12) are new round-trip/omitempty tests built from the Go tags.
Ported so far (all verified with `cargo test --offline -p ruagent-server`, 78 passing total):

| Module | Rust tests | Go source |
|---|---|---|
| `api` | 12 | — (new, from Go tags) |
| `eventlog` | 12 | `eventlog_test.go` (11 Go tests → 12 Rust) |
| `idempotency` | 7 | `idempotency_test.go` (3) + 4 edge cases |
| `source_loader` | 11 | `source_loader_test.go` (11 of 12; 1 pending teamloader seam) |
| `security::url` | 11 | `net/url` (no Go tests ported; matrix built from `url_test.go` cases + empirical go1.26.1 cross-checks) |
| `security::mime` | 11 | `mime` (no Go tests ported; every case cross-verified against real go1.26.1 output) |
| `security::csrf` | 7 | `net/http/csrf.go` Check logic + `security_test.go` browser-mutation matrix at Check level |
| `security` (middleware) | 7 | `security_test.go` (TestServerBrowserMutations 10, TestServerCrossOriginRoutes 11, TestServerJSONContentType 11, TestServerBearerAuthentication 4+ — driven through stub axum routers) |

`pkg/httpsec` test matrices (TestLoopbackHost 21, TestValidateListenerAuth 8, TestBearerAuth 5,
TestParseOrigins 14 = 48 Go cases) belong to qw-c3's `ruagent_support::httpsec` port, not here.

Go packages still to ledger: server (262), runtime/remote (55), chatserver (75), mcp (25), runtime/wire (6).
