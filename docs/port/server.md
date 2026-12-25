# Port: `crates/server` (owner: ru-rag, taking over the `ru-server` brief)

Sources (docker-agent, read-only): `pkg/api`, `pkg/server`, `pkg/chatserver`, `pkg/runtime/remote`, `pkg/runtime/wire`, `pkg/mcp` (serve side).
`pkg/servesafety` is ported in `crates/teamloader/src/servesafety.rs` (coordinator decision; 3 Go tests ported: resolve_cases, resolve_rejects_invalid_yaml, resume_ceiling_cases).
Frozen inputs: `ruagent_runtime::runtime::{Event, Runtime}` (docs/port/runtime.md "Frozen API").

## 1. Go structure → Rust modules

| Go | Rust | Status |
|---|---|---|
| `pkg/api/types.go` | `api` | ported (wire types + 12 round-trip tests) |
| `pkg/server` `server.go` (routes, handlers, auth/security middleware) | `server::{routes, handlers, security}` | in progress (security: url/mime/csrf ports underway) |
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

## 6. Test ledger

`pkg/api` has no Go tests; `api::tests` (12) are new round-trip/omitempty tests built from the Go tags.
Ported so far (all verified with `cargo test --offline -p ruagent-server`, 42 passing total):

| Module | Rust tests | Go source |
|---|---|---|
| `api` | 12 | — (new, from Go tags) |
| `eventlog` | 12 | `eventlog_test.go` (11 Go tests → 12 Rust) |
| `idempotency` | 7 | `idempotency_test.go` (3) + 4 edge cases |
| `source_loader` | 11 | `source_loader_test.go` (11 of 12; 1 pending teamloader seam) |

Go packages still to ledger: server (262), runtime/remote (55), chatserver (75), mcp (25), runtime/wire (6).
