# ruagent architecture

ruagent is a Rust port of **docker-agent** (Go, ~355k LOC, 352 packages). The design goal is *fidelity*: the same package boundaries, the same interfaces, the same config and wire formats. Go idioms get translated to Rust; nothing is redesigned. When Rust forces a deviation (ownership, no `nil`, no cyclic crates), it is recorded under "Deviations" in `docs/port/<crate>.md`.

- Reference implementation: `docker-agent/` (read-only)
- Package inventory and dependency analysis: [`docs/port/INVENTORY.md`](port/INVENTORY.md)
- Per-crate porting notes and test ledgers: `docs/port/<crate>.md`
- Team rules for the porting agents: [`PORTING.md`](../PORTING.md)

---

## 1. What the system does

The user describes a **team of agents** in YAML: models, instructions, toolsets, sub-agents, hooks. ruagent loads that config, builds provider clients and toolsets, and runs an agent loop:

1. Send the session history and the tool definitions to an LLM provider as a streaming request.
2. Stream the response back. Text and reasoning deltas become runtime events.
3. Run any tool calls the model asks for: built-in tools, MCP tools, or delegation to a sub-agent. Approval and permissions are checked first.
4. Append the tool results to the session and repeat until the model stops, a limit is hit, or the user cancels.
5. Compact the history when it gets close to the model's context window.

A front-end (CLI today; TUI and API/A2A/MCP/ACP servers in later waves) consumes the runtime's typed event stream.

---

## 2. Crate layering

Cargo forbids cycles between crates. Go only forbids them between packages. A direct 1:1 split of docker-agent's top-level directories into crates would create one big strongly connected component (see INVENTORY §1). The workspace therefore follows the Go **import DAG**: each Go package is a Rust *module*, and whole packages move between crates until the crate graph is acyclic.

```mermaid
graph BT
  support["support<br/>leaf utils"]
  core["core<br/>chat · tools · provider · context · error"]
  config["config<br/>versioned schema v0…latest"]
  platform["platform<br/>environment · httpclient · modelsdev · modelinfo"]
  model["model<br/>provider clients"]
  configload["configload<br/>loader · validation · sources"]
  hooks["hooks"]
  memory["memory"]
  tools["tools<br/>builtin toolsets · permissions · lifecycle"]
  mcp["mcp<br/>MCP client toolsets"]
  runtime["runtime<br/>loop · session · agent · team · compaction"]
  teamloader["teamloader"]
  cli["cli<br/>ruagent binary"]

  core --> support
  config --> core
  platform --> config
  model --> platform
  configload --> model
  hooks --> model
  memory --> platform
  tools --> core
  mcp --> tools
  runtime --> mcp
  runtime --> hooks
  runtime --> memory
  teamloader --> runtime
  teamloader --> configload
  cli --> teamloader
```

**Rule:** a crate never depends on a crate above it. Dependency order:
`support → core → config → platform → model → {configload, hooks, memory} → tools → mcp → runtime → teamloader → cli`.

| Crate | Ports from docker-agent | Responsibility |
|---|---|---|
| `support` | `atomicfile`, `concurrent`, `paths`, `shellpath`, `safety`, `effort`, `modelerrors`, `sqliteutil` | Leaf utilities with no domain knowledge |
| `core` | `pkg/chat`, the contract half of `pkg/tools`, `provider/contracts` | Types and traits shared by every crate. Changing it is a cross-crate change that goes through the coordinator |
| `config` | `pkg/config/{v0…v15, latest, types, legacy}`, `hooks/events` | Schema only: serde structs whose YAML tags match Go, frozen old versions, upgrade chain |
| `platform` | `environment`, `httpclient`, `chatgpt`, `modelsdev`, `modelinfo` | Process environment and secrets, HTTP client and SSE, model catalog metadata |
| `model` | `pkg/model/provider/**`, `pkg/rag/types` | Provider registry and clients: OpenAI, Anthropic, Gemini, Bedrock, DMR, rule-based and router wrappers |
| `configload` | `pkg/config` root, `config/sources`, `ocisource`, `pkg/oci` | Reading, validating and resolving config from files, URLs and OCI artifacts |
| `hooks` | `pkg/hooks`, `hooks/builtins` | Lifecycle hooks (pre/post tool, session start, …) |
| `memory` | `pkg/memory/**` | Persistent agent memory |
| `tools` | `pkg/tools` root, `tools/builtin/**`, `pkg/permissions`, `tools/lifecycle` | Built-in toolsets (filesystem, shell, todo, think, fetch, …), wrappers, permission rules, startable lifecycle supervisor |
| `mcp` | `pkg/tools/mcp`, `builtin/mcpcatalog` | MCP client toolsets (stdio and remote), MCP catalog |
| `runtime` | `pkg/runtime`, `session`, `agent`, `team`, `compaction`, `toolapproval`, `builtin/agent`, `sessiontitle` | The agent loop, sessions, teams and delegation, compaction, tool approval |
| `teamloader` | `pkg/teamloader`, `bootstrap`, `creator` | Turning a loaded config into a `Team` of `Agent`s with providers and toolsets |
| `cli` | `main.go`, `cmd/root`, `pkg/userconfig`, `pkg/version` | The `ruagent` binary and user config |

Later waves (not in the workspace yet): RAG, sandbox, eval, servers (`api`, `a2a`, `acp`, `agui`, MCP serve side), `app`, TUI, SDK.

---

## 3. Core contracts (`crates/core`)

Every other crate builds on these. JSON field names match the Go struct tags, so sessions and tool payloads stay wire-compatible with docker-agent.

### 3.1 Chat (`core::chat`, from `pkg/chat`)

- `Message`: role (`system`/`user`/`assistant`/`tool`), content, multi-part content (text, image URL, file), tool calls, tool-call id, reasoning, usage. Constructors: `Message::system/user/assistant/tool_result`.
- `MessageStreamResponse` → `MessageStreamChoice` → `MessageDelta`: one streamed chunk from a provider.
- `FinishReason`, `Usage` (`add`, `prompt_tokens`), which together drive the loop's stop decision and token accounting.

### 3.2 Provider (`core::provider`, from `provider/contracts`)

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> ModelId;                               // "provider/model"
    async fn create_chat_completion_stream(
        &self, ctx: &Context, messages: &[Message], tools: &[Tool],
    ) -> Result<MessageStream>;                            // Pin<Box<dyn Stream<Item = Result<MessageStreamResponse>>>>
}
```

`ModelId::parse` splits on the **first** `/`, so `dmr/ai/qwen3` gives provider `dmr` and model `ai/qwen3`, the same as Go `modelsdev.ID`.

### 3.3 Tools (`core::tools`, from `pkg/tools`)

- `Tool`: the model-facing definition (name, description, JSON-schema parameters, annotations, output schema) plus runtime-only fields (`handler`, `delegation`, `deferred`, `model_override`, …) marked `#[serde(skip)]` to mirror Go `json:"-"`. `PartialEq` compares only the model-visible fields.
- `ToolHandler::call(ctx, call, rt) -> ToolCallResult`.
- `ToolRuntime`: what a tool may ask of its host: `emit_output`, `confirm_and_run`, `recall`, `check_skill_content`, `supports(Capability)`. `NoopRuntime` is Go's `NopRuntime`.
- `ToolSet`: `tools(ctx)` plus three hooks that replace Go type assertions:
  - `provide(TypeId)` / `as_cap::<dyn Startable>(&ts)`: optional interfaces (`Startable`, `Runnable`, `Instructable`, …) become separate capability traits. Callers discover them at runtime, the same way Go uses `ts.(tools.Startable)`.
  - `unwrap_toolset()`: Go `Unwrapper`, used by wrapper types.
  - `children()`: Go `Composite`.

### 3.4 Context (`core::context`, from `context.Context`)

`Context` is cheap to clone and carries a `CancellationToken` (tokio-util) and a typed value map:

- `Context::background()`, `child()` (cancelled with its parent), `without_cancel()` (keeps the values, drops cancellation; Go `context.WithoutCancel`)
- `with_value<T>()` / `value<T>()` replace `ctx.Value(key)` with type-keyed lookups (session id, agent name, …)

### 3.5 Errors (`core::error`)

There is one `Error` enum at crate boundaries. Go sentinel errors become variants with the **exact same message text**, because ported tests assert on it: `RecallNotSupported`, `ConfirmationDenied`, `ConfirmationUnsupported`, `CallTimeout`, plus `Config`, `Provider`, `Tool`, `Cancelled`, `Io`, `Json`, `Other(anyhow)`. A crate with richer errors uses its own `thiserror` enum internally and converts at the boundary.

---

## 4. Runtime flow

```mermaid
sequenceDiagram
  participant CLI as cli
  participant TL as teamloader
  participant RT as runtime
  participant P as model::Provider
  participant TS as ToolSet (tools / mcp)
  participant UI as event consumer

  CLI->>TL: load(config path / OCI ref)
  TL->>TL: configload → config::latest (upgrade v0…vN)
  TL->>TL: build providers (registry) + toolsets (factory) per agent
  TL-->>CLI: Team { agents, root }
  CLI->>RT: run(session, user message)
  loop until stop / max_iterations / cancel
    RT->>RT: compaction check (threshold vs context window)
    RT->>TS: tools(ctx) (start lifecycle-managed toolsets lazily)
    RT->>P: create_chat_completion_stream(messages, tools)
    P-->>RT: stream of MessageStreamResponse
    RT-->>UI: Event::AgentChoice / Reasoning / Usage …
    alt tool calls
      RT->>RT: hooks (pre-tool) + toolapproval / permissions
      RT->>TS: handler.call(ctx, call, runtime)
      TS-->>RT: ToolCallResult
      RT-->>UI: Event::ToolCall / ToolCallResponse
    else delegation (transfer_task / handoff)
      RT->>RT: run sub-agent in child session
    end
  end
  RT-->>UI: Event::StreamStopped
```

Key points carried over from docker-agent:

- **Events, not callbacks.** The runtime emits a typed `Event` enum over `tokio::sync::mpsc`, mirroring Go's runtime event types. Front-ends only consume events.
- **Provider clients are built once per team load.** Anything per-conversation (session id headers, ChatGPT auth refresh) belongs in **request middleware** in `platform::httpclient`, not in client construction.
- **Model fallback.** `Agent::effective_models()` returns the override models if one is set, otherwise the configured models. Fallback models, retries and cooldown are agent settings. Model overrides are snapshot/restore pairs (`ModelOverrideSnapshot`) so a sub-task can switch models temporarily.
- **Limits.** `max_iterations`, `max_consecutive_tool_calls`, `max_old_tool_call_tokens` and `max_tool_result_tokens` are enforced in the loop, not in providers.
- **Compaction.** It is triggered by a ratio (`compaction_threshold`) or an absolute token count (`compaction_threshold_tokens`) of the model's context window.
- **Cancellation.** Every await point takes a `Context`. A tool or provider stream must check `ctx.is_cancelled()` or select on the token.

---

## 5. Design-pattern mapping (Go → Rust)

| docker-agent pattern | ruagent translation |
|---|---|
| Small interfaces (`Provider`, `ToolSet`, `Startable`) | Small `async_trait` traits, one per Go interface |
| Optional interface via type assertion | Capability trait + `ToolSet::provide(TypeId)` / `as_cap::<dyn Cap>()` |
| Registry / factory (`provider.New`, toolset type → constructor) | `HashMap<&str, Constructor>` registries in `model::provider::factory` and `teamloader` |
| Functional options (`options.Opt`, `WithXxx`) | `Opts` structs with `with_xxx` builders. Same option names and defaults |
| Decorators (instrumented provider, router, rule-based, filter/named/deferral/approval toolsets) | Wrapper types implementing the same trait, with `unwrap_toolset()` |
| `context.Context` | `core::Context` (CancellationToken + typed values) |
| Runtime event channel | `tokio::sync::mpsc` + `enum Event` |
| Versioned config packages | `config::{v0, …, latest}` modules, frozen except `latest`, upgrade chain |
| Sentinel / wrapped errors | Enum variants with identical messages, `#[from]` for wrapping |
| `json:"..."` / `yaml:"..."` tags | `#[serde(rename = "...")]`, identical names. `json:"-"` → `#[serde(skip)]` |
| goroutines + `sync` | tokio tasks, `Arc<Mutex/RwLock>`, `arc-swap` where Go uses atomics |

---

## 6. Configuration

- `config::latest` is the only version that gets new fields. `v0…v15` are frozen and exist only to parse old files and upgrade them step by step to `latest`.
- Every new config feature comes with a schema update (`agent-schema.json` parity) and an example YAML.
- Unknown-field strictness and Go-style durations (`"30s"`, `"1m30s"`) live in `config::{strict, godur}`.
- `configload` resolves sources (local file, URL, OCI artifact), environment variables and secrets, then validates the result against the model catalog (for example context windows).

---

## 7. Testing strategy

- **Port every relevant `*_test.go` case**: same scenarios, same expected values. Table-driven Go tests become one Rust test per row, or a labelled loop. Each crate's ledger in `docs/port/<crate>.md` maps Go test → Rust test → status.
- **Add edge cases Go doesn't cover**: empty or malformed input, unicode, cancellation, timeouts, concurrent access.
- **No network**: HTTP is mocked (`wiremock`), providers are fakes (`runtime::testutil`), the filesystem is `tempfile`, and fixtures are copied from docker-agent `testdata/`.
- Unit tests live beside the code (`#[cfg(test)]`). Cross-crate and end-to-end suites live in `crates/*/tests/` and in the Docker environment (`docker/compose.test.yaml`, `docker/run-tests.sh`, nextest profile in `docker/nextest.toml`).
- **Definition of done for a crate**: `cargo test -p <crate>` passes, `cargo clippy -p <crate> --all-targets -- -D warnings` is clean, and `cargo fmt --check` passes.

---

## 8. Development workflow

- Each crate is ported by a dedicated agent (Herdr Link). Agents write only inside their own crate and `docs/port/<crate>.md`. Changes to `core` or to another crate's API go through the coordinator.
- **Incremental publishing:** crates are committed and pushed **in dependency order**, starting with `core`. A crate is pushed only after its tests, clippy and fmt pass, so every commit on `main` builds and is green for the crates it contains.
- Conventional Commits (`feat(core): …`, `test(model): …`, `docs: …`), small and atomic, and never `.env` or secrets.
