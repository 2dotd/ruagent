LOGIC: 12/12 Go source files = 100% (all 11 programs; renderer/main.go adapted: its bubbletea wiring is replaced by printing from the event stream until the TUI exposes custom tool renderers)

# `crates/examples` — port of docker-agent `examples/` (Go programs)

Owner: ru-tooling (wave 7). Package `ruagent-examples` (`publish = false`).

The Go repo ships runnable programs under `examples/golibrary/*`,
`examples/chat`, `examples/mcp-events` and `examples/mcp-skills`. The root
`Cargo.toml` is a virtual manifest and cannot own `[[example]]`s, so they
live in this crate and are compiled by `cargo build --workspace --examples`
(and `cargo clippy --all-targets`), which is what keeps them in sync with the
public library API.

| Go program | Rust | Run |
|---|---|---|
| `golibrary/simple` | `examples/simple.rs` | `cargo run -p ruagent-examples --example simple` |
| `golibrary/stream` | `examples/stream.rs` | `--example stream` |
| `golibrary/tool` | `examples/tool.rs` | `--example tool` |
| `golibrary/multi` | `examples/multi.rs` | `--example multi` |
| `golibrary/builtintool` | `examples/builtintool.rs` | `--example builtintool` |
| `golibrary/yamlstrict` | `examples/yamlstrict.rs` | `--example yamlstrict -- agent.yaml` |
| `golibrary/leanapi` (+`agent.yaml`) | `examples/leanapi/{main.rs,agent.yaml}` | `--example leanapi` |
| `golibrary/renderer` | `examples/renderer.rs` + `src/renderer.rs` | `--example renderer` |
| `chat` | `examples/chat.rs` + `src/chat.rs` | `--example chat -- --model root` |
| `mcp-events` (`main.go`, `http.go`) | `examples/mcp_events.rs` + `src/mcp_events.rs` | `--example mcp_events [-- --listen 127.0.0.1:8080]` |
| `mcp-skills` | `examples/mcp_skills.rs` + `src/mcp_skills.rs` | `--example mcp_skills` |

Agent YAMLs for the MCP demos are in `crates/examples/yaml/` with `go run
./examples/X` replaced by `cargo run -q -p ruagent-examples --example X`.

## Migrated vs left out

Migrated: all 11 programs. The four embedding examples with a real
behaviour of their own (`mcp-events` stdio + HTTP server, `mcp-skills`
server, the `chat` client, the renderer's MCP server and search) keep that
logic in `src/` with tests; the model-backed examples are compile-checked.

Left out on purpose: the bubbletea program in `renderer` (no public TUI
constructor with custom tool renderers yet) and `embeddedchat` loading of
`agent_source` in `leanapi` (the example loads the team itself). Both are
gaps in other crates, not example logic.

## Patterns (Go → Rust)

- `signal.NotifyContext(ctx, SIGINT, SIGTERM)` → `notify_context()`: a
  `Context` whose token is cancelled on Ctrl-C / SIGTERM.
- `agent.New(name, instr, agent.WithX(...))` → `Agent::builder(name, instr).with_x(...).build()`.
- `team.New(team.WithAgents(...))` → `Team::new(vec![...])`.
- `runtime.New(ctx, team)` → `LocalRuntime::builder(team).build()`.
- `session.New(session.WithUserMessage(m))` → `Session::new().with_user_message(m).shared()`.
- `rt.RunStream` type switch → `match` on `runtime::Event` variants.
- `provider.NewRegistry(map{...: provider.Adapt(x.NewClient)})` → `Registry::new(HashMap::from([(.., adapt(x::new_client))]))`.
- `teamloader.Load(..., WithProviderRegistry, WithToolsetRegistry, WithStrict())` →
  `load_with_config(ctx, &source, &RuntimeConfig::default(), LoadOptions::new().with_..().with_strict([]))`.
- `errors.AsType[*config.UnsupportedError]` → `err.downcast_ref::<UnsupportedError>()`.
- Logic Go keeps in `main` packages and that is testable without a model
  (wire-level MCP servers, repo search, renderer, SSE client) lives in
  `src/` so `cargo test` exercises it; `examples/*.rs` stay thin.

## Deviations

- **Env provider bridge** (`default_env`): `ruagent_model` keeps a ctx-less
  mirror of `environment.Provider`, so `new_default_provider()` from
  `ruagent_platform` is wrapped (same as teamloader's `ModelEnvBridge`).
- **`tools.MustSchemaFor[T]`**: no reflection/schemars in the workspace; the
  `add` tool schema in `tool.rs` and the renderer's input/output schemas are
  written out as JSON literals.
- **leanapi**: `ruagent_serve::embeddedchat::new` does not load
  `agent_source` yet (its teamloader seam returns "not ported yet"), so the
  example loads the YAML with `load_with_config` and passes `Config::team`.
  Go's `RuntimeOptions{WithHarnessFactory(nil), WithCommandEvaluatorFactory(nil)}`
  have no Rust counterpart (no harness/JS command evaluator is linked by
  default), so they are omitted.
- **renderer**: `ruagent_tui` exposes no top-level program constructor with
  `WithToolRenderers` (the option is internal to the chat page). The custom
  renderer is ported as a plain-text function and the example prints it from
  the event stream. **Blocked** on a public `tui::new(..., with_tool_renderers)`.
- **chat**: Go uses `openai-go`; Rust has no official SDK, so `src/chat.rs`
  speaks `GET /models` and `POST /chat/completions` (JSON and SSE) with
  reqwest.
- **mcp-events HTTP**: Go writes through `http.ResponseWriter` and blocks
  the handler on `workers.Wait()`; Rust streams frames from an mpsc channel
  as the axum body, and a drop guard on the body cancels the subscription
  when the client disconnects (same lifetime binding). The interval unit is
  injectable (`Server::with_unit`) and tests run under paused tokio time.

## Test ledger

| Go test | Rust test | Status |
|---|---|---|
| `golibrary/renderer` `TestEmbeddedMCPExposesPrefixedTool` | `renderer::tests::embedded_mcp_exposes_prefixed_tool` | ported (+ round-trip call) |
| — | `renderer::tests::{search_sorts_by_stars_and_matches_description, render_states}` | added |
| — | `mcp_events::tests::*` (discover, events/list, unknown/notification, bad args, finite stream, cancel+duplicate, limit, malformed line, EOF) | added (9) |
| — | `mcp_events::tests::http_tests::*` (status codes, JSON reply, SSE framing) | added (3) |
| — | `mcp_skills::tests::*` (initialize, digests, get/read/dir errors, ignored lines, serve framing) | added (5) |
| — | `chat::tests::*` (SSE parser, delta, fake server round-trip, no models) | added (4) |

Model-backed examples (`simple`, `stream`, `tool`, `multi`, `builtintool`,
`yamlstrict`, `leanapi`, `renderer` main) need API keys and are compile-only
in CI, as in Go (which has no tests for them).
