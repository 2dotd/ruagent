# docker-agent → ruagent: package inventory

Owner: `ru-plan`. Research only; no crate code. Reference: `docker-agent/` (read-only).

All numbers come from scripts, not estimates:

- `go list -json ./...` (default build tags, host GOOS): 352 packages, their `GoFiles`, `TestGoFiles`/`XTestGoFiles` and `Imports`.
- LOC = `wc -l` of non-test `GoFiles` (includes comments and blank lines).
- Test funcs = `^func (Test|Benchmark|Fuzz|Example)\w*\(` in `*_test.go`.
- Internal deps = direct imports under `github.com/docker/docker-agent/` (prefix `pkg/` dropped).
- 📁 = the package has a `testdata/` directory.
- `cmd/wasm` is missing from the tables because it only builds with `GOOS=js GOARCH=wasm`. By hand: 2,000 LOC and 16 test files. It is in wave 7.

**Totals:** 352 packages, 354,764 non-test LOC, 1,875 test files, 12,427 test funcs. The frozen config schemas `pkg/config/v0…v15` account for about 41k of that LOC and have few tests of their own.

---

## 1. The main finding: PORTING.md crate boundaries contain cycles

Go forbids cycles between packages but allows them between groups of packages. Cargo forbids cycles between crates. I mapped the PORTING.md wave-1 split onto the import graph and ran Tarjan SCC. It gives one strongly connected component: `core ↔ tools ↔ config ↔ model ↔ runtime (+ every leaf utility)`. The edges that close the loops:

| Edge (Go import) | Why it is a cycle under PORTING.md |
|---|---|
| `pkg/chat → pkg/tools` | `core` (chat) needs the tool types, and `tools` needs chat |
| `pkg/config → pkg/model/provider`, `…/catalog`, `…/options`, `pkg/httpclient`, `pkg/modelsdev` | The config *loader* validates context windows and resolves provider types. Meanwhile `model` imports `config/latest` + `environment` |
| `pkg/environment → pkg/chatgpt → pkg/httpclient` | `config` (environment) → `model` (httpclient) → `config` |
| `pkg/config/latest → pkg/hooks/events` | `config` → `runtime` (hooks) → `config` |
| `pkg/tools/lifecycle → pkg/config/latest` | Fine on its own, but it pins tool types above the config schema |
| `pkg/toolapproval → pkg/runtime` | `tools` → `runtime` → `tools` |
| `pkg/tools/builtin/agent → pkg/session` | `tools` → `runtime` → `tools` |
| `pkg/tools/builtin/backgroundjobs → pkg/hooks/builtins` | `tools` → `runtime` (hooks) → `tools` |
| `pkg/tools/builtin/mcpcatalog → pkg/tools/mcp` | `tools` → `mcp` → `tools` |
| `pkg/mcp → pkg/teamloader`, `pkg/runtime`, `pkg/api`, `pkg/runtime/remote` | `mcp` → `cli` → `mcp` (`pkg/mcp` is the *serve* side) |
| `pkg/sessiontitle → pkg/session`, `pkg/model/provider → pkg/rag/types` | Smaller links between `model` and `runtime`/`rag` |
| `pkg/{server,a2a,acp,agui,ahphost} → pkg/teamloader` + `cmd/root → servers` | `cli` (PORTING puts teamloader in it) ↔ every server |
| `pkg/app → pkg/tui/messages` + `pkg/tui → pkg/app` | `app` ↔ `tui` |

**Proposed fix (validated: the resulting crate graph is acyclic, 12 levels).** Keep docker-agent's *package* boundaries as Rust modules, as PORTING.md requires, and move whole packages between crates so the crates follow the Go DAG:

1. **`core`** also gets `pkg/tools` (the whole root package: ToolSet contracts, startable, named, deferrals…), `pkg/tools/lifecycle`, `pkg/rag/types`, `pkg/rag/prompts`, `pkg/promptattach`, `pkg/harness`. `core` depends on `config` (schema only).
2. **`config`** becomes the *schema* crate: `config/latest`, `types`, `v0…v15`, `legacy`, `hcl`, `httprelay`, plus `pkg/hooks/events`. It has no I/O beyond parsing and upgrading.
3. **New `configload`** (owner `ru-config`): `pkg/config` root (loader/validation/runtime config), `config/sources`, `config/ocisource`, `pkg/oci`. It sits above `model`.
4. **`environment`, `httpclient`, `chatgpt`, `modelsdev`** move to a new **`platform`** crate under `model`. Owners stay `ru-config`/`ru-model`; only the crate dir changes. *Minimal alternative:* keep `environment` in `config` and break `environment → chatgpt` with a `TokenSource` trait that is registered at startup. That is an allowed Rust-forced deviation and must be recorded.
5. **New `hooks`** crate (owner `ru-runtime`): `pkg/hooks`, `pkg/hooks/builtins`. It sits under `tools`, because `backgroundjobs` imports `hooks/builtins`.
6. `pkg/toolapproval` and `pkg/tools/builtin/agent` → **`runtime`**. `pkg/tools/builtin/mcpcatalog` → **`mcp`**. `pkg/mcp` (serve side) → **`server`**. `pkg/sessiontitle` → **`runtime`**.
7. **`teamloader`** becomes its own crate (owner `ru-cli`), together with `bootstrap`, `creator`, `embeddedchat`, `codingharness`, `internal/serveteam`. `cli` keeps only `cmd/root` + `e2e`.
8. `pkg/tui/messages`, `programstatus`, `programresume`, `fake`, `recording`, `replay`, `runregistry`, `selfupdate` → **`app`**. `plans` and `modelpicker` → **`runtime`**. This breaks `app ↔ tui` and `tui → cli`.
9. **New `support`** crate (leaf utilities with no internal deps outside `support`): `atomicfile`, `concurrent`, `paths`, `path`, `shellpath`, `safety`, `effort`, `modelerrors`, `sqliteutil`, … Every wave-1 crate needs some of these, so this crate is **urgent** (see §5).

Each moved package is marked **(move)** in the "PORTING.md owner" column below. The coordinator has to approve these moves because they touch the root `Cargo.toml` and crate ownership (PORTING rule 2).

---

## 2. Crate summary

Waves follow the dependency order. Wave 1 = crates already assigned in PORTING.md. Wave 2 = foundation crates that wave 1 *imports* and that should be started now. Waves 3–7 = everything else.

| Crate | Wave | Pkgs | Go LOC | Test files | Test funcs | Depends on (crates) |
|---|--:|--:|--:|--:|--:|---|
| `core` | 1 | 7 | 6,660 | 44 | 318 | config, support |
| `config` | 1 | 22 | 44,978 | 72 | 310 | support |
| `model` | 1 | 25 | 24,625 | 230 | 1296 | config, core, platform, support |
| `tools` | 1 | 46 | 19,229 | 100 | 882 | config, configload, core, hooks, memory, platform, support |
| `mcp` | 1 | 4 | 11,290 | 33 | 345 | config, configload, core, platform, support, tools |
| `runtime` | 1 | 20 | 37,495 | 254 | 1787 | config, configload, core, hooks, model, platform, support, tools |
| `teamloader` | 1 | 9 | 4,039 | 49 | 253 | config, configload, core, mcp, model, platform, rag, runtime, support, tools |
| `cli` | 1 | 4 | 13,735 | 97 | 606 | a2a, acp, agui, ahp, app, board, config, configload, core, eval, hooks, mcp, model, platform, runtime, sandbox, server, support, teamloader, tools, tui |
| `support` | 2 | 40 | 10,724 | 58 | 357 | — |
| `platform` | 2 | 29 | 21,815 | 105 | 838 | config, core, support |
| `configload` | 2 | 4 | 5,347 | 64 | 455 | config, model, platform, support |
| `hooks` | 2 | 2 | 5,587 | 52 | 281 | config, core, model, platform, support |
| `memory` | 2 | 3 | 618 | 3 | 25 | platform, support |
| `rag` | 3 | 9 | 7,254 | 31 | 139 | config, configload, core, model, platform, support |
| `sandbox` | 3 | 2 | 2,451 | 14 | 83 | config, configload, model, platform, support |
| `eval` | 3 | 1 | 3,669 | 24 | 157 | config, configload, core, model, platform, runtime, support, tools |
| `server` | 4 | 6 | 9,839 | 72 | 423 | config, configload, core, mcp, platform, runtime, support, teamloader, tools |
| `a2a` | 4 | 3 | 2,837 | 18 | 114 | configload, core, platform, runtime, support, teamloader, tools |
| `acp` | 4 | 1 | 6,163 | 40 | 355 | config, configload, core, mcp, platform, runtime, support, teamloader, tools |
| `agui` | 4 | 1 | 4,928 | 15 | 230 | configload, core, hooks, model, platform, runtime, support, teamloader, tools |
| `ahp` | 4 | 11 | 7,840 | 15 | 60 | config, configload, core, platform, runtime, support, teamloader |
| `app` | 5 | 12 | 8,638 | 46 | 267 | config, core, hooks, mcp, model, platform, runtime, support, tools |
| `tui` | 6 | 73 | 78,498 | 389 | 2603 | app, config, core, eval, model, platform, runtime, support, tools |
| `board` | 6 | 2 | 5,404 | 16 | 107 | platform, support, tui |
| `wasm` | 7 | 2 | 1,202 | 3 | 9 | — |
| `sdk` | 7 | 1 | 2,390 | 4 | 22 | config, configload, core, hooks, mcp, memory, platform, runtime, server, teamloader, tools |
| `lint` | 7 | 1 | 5,781 | 25 | 95 | — |
| `xtask` | 7 | 1 | 291 | 1 | 9 | — |
| `examples` | 7 | 11 | 1,437 | 1 | 1 | app, config, configload, core, mcp, model, platform, runtime, teamloader, tools, tui |
| **total** | | 352 | 354,764 | 1875 | 12,427 | |

`config` LOC is dominated by frozen `v0…v15` schemas (≈41k). They are mostly data structs plus upgrade functions, so the agent cost is far below what the LOC suggests.

---

## 3. Every package

Columns: Go LOC (non-test) · test files / test funcs · one-line purpose (Go doc comment where present, otherwise read from the source files) · direct internal imports · target Rust module (`crate::module`, mirroring the Go path) · PORTING.md owner (**(move)** = the §1 re-homing changes its crate) · suggested Rust crates, derived from the package's external Go imports. Every crate also uses `tokio`, `serde`/`serde_json`, `thiserror`, `tracing`; HTTP is `reqwest` (rustls) per PORTING.md.

### `ruagent-core` — wave 1 — 7 pkgs, 6,660 LOC, 44 test files, 318 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/chat` | 1,634 | 12 / 64 | Chat message model: roles, multi-part content, tool calls, usage, streaming deltas | tools | `core::chat` | core | image |
| `pkg/harness` | 116 | 0 / 0 | Defines the contract between the runtime and external coding harnesses (Claude Code, Codex, ...) that agents configured with `harness:` dele | config/latest effort tools | `core::harness` | — | — |
| `pkg/promptattach` | 171 | 1 / 3 | Turns attachments a protocol client sends inline with a prompt into session documents, with bounded decoding | chat | `core::promptattach` | — | — |
| `pkg/rag/prompts` | 86 | 0 / 0 | Prompt snippets for RAG-aware providers | rag/types | `core::rag::prompts` | — | — |
| `pkg/rag/types` | 82 | 1 / 1 | Shared RAG types (embeddings/rerank contracts) | — | `core::rag::types` | — | — |
| `pkg/tools` | 3,303 | 23 / 173 | ToolSet/Tool contracts, schema, startable lifecycle wrapper, named/merge/deferral decorators | modelerrors tools/lifecycle | `core::tools` | core+tools | serde_json (lenient parse), schemars+jsonschema, rmcp, opentelemetry+tracing-opentelemetry |
| `pkg/tools/lifecycle` | 1,268 | 7 / 77 | Defines the shared vocabulary used by long-running toolsets (MCP servers, remote MCP, LSP servers): typed error sentinels, a State enum, a T | config/latest | `core::tools::lifecycle` | **tools** (move) | — |

### `ruagent-config` — wave 1 — 22 pkgs, 44,978 LOC, 72 test files, 310 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/config/hcl` | 546 | 2 / 21 | Provides an HCL → YAML converter for docker-agent configuration files | — | `config::hcl` | config | serde_yaml_ng, hcl-rs |
| `pkg/config/httprelay` | 155 | 1 / 4 | Exposes a remote agent configuration through an HTTP handler | — | `config::httprelay` | config | — |
| `pkg/config/latest` | 5,136 | 20 / 93 | Work-in-progress (newest) config schema types + validation | config/types effort hooks/events | `config::latest` | config | serde_yaml_ng |
| `pkg/config/legacy` | 57 | 0 / 0 | Provides opt-in parsing and migration of historical config versions | config/latest config/types config/v0 config/v1 config/v10 config/v11 config/v12 config/v13 config/v14 config/v15 config/v2 config/v3 config/v4 config/v5 config/v6 config/v7 config/v8 config/v9 | `config::legacy` | config | — |
| `pkg/config/types` | 224 | 0 / 0 | Shared config value types used across all versions | — | `config::types` | config | — |
| `pkg/config/v0` | 138 | 0 / 0 | Frozen config schema v0 | config/types | `config::v0` | config | serde_yaml_ng |
| `pkg/config/v1` | 221 | 0 / 0 | Frozen config schema v1 + upgrade from v0 | config/types config/v0 | `config::v1` | config | serde_yaml_ng |
| `pkg/config/v10` | 3,496 | 2 / 3 | Frozen config schema v10 + upgrade from v9 | config/types config/v9 effort | `config::v10` | config | serde_yaml_ng |
| `pkg/config/v11` | 3,786 | 5 / 10 | Frozen config schema v11 + upgrade from v10 | config/types config/v10 effort | `config::v11` | config | serde_yaml_ng |
| `pkg/config/v12` | 4,120 | 9 / 42 | Frozen config schema v12 + upgrade from v11 | config/types config/v11 effort | `config::v12` | config | serde_yaml_ng |
| `pkg/config/v13` | 4,126 | 9 / 42 | Frozen config schema v13 + upgrade from v12 | config/types config/v12 effort | `config::v13` | config | serde_yaml_ng |
| `pkg/config/v14` | 4,142 | 10 / 43 | Frozen config schema v14 + upgrade from v13 | config/types config/v13 effort | `config::v14` | config | serde_yaml_ng |
| `pkg/config/v15` | 4,288 | 11 / 48 | Frozen config schema v15 + upgrade from v14 | config/types config/v14 effort | `config::v15` | config | serde_yaml_ng |
| `pkg/config/v2` | 796 | 0 / 0 | Frozen config schema v2 + upgrade from v1 | config/types config/v1 | `config::v2` | config | serde_yaml_ng |
| `pkg/config/v3` | 1,083 | 0 / 0 | Frozen config schema v3 + upgrade from v2 | config/types config/v2 | `config::v3` | config | serde_yaml_ng |
| `pkg/config/v4` | 1,395 | 0 / 0 | Frozen config schema v4 + upgrade from v3 | config/types config/v3 | `config::v4` | config | serde_yaml_ng |
| `pkg/config/v5` | 1,497 | 0 / 0 | Frozen config schema v5 + upgrade from v4 | config/types config/v4 | `config::v5` | config | serde_yaml_ng |
| `pkg/config/v6` | 1,570 | 0 / 0 | Frozen config schema v6 + upgrade from v5 | config/types config/v5 | `config::v6` | config | serde_yaml_ng |
| `pkg/config/v7` | 1,781 | 0 / 0 | Frozen config schema v7 + upgrade from v6 | config/types config/v6 effort | `config::v7` | config | serde_yaml_ng |
| `pkg/config/v8` | 3,027 | 0 / 0 | Frozen config schema v8 + upgrade from v7 | config/types config/v7 effort | `config::v8` | config | serde_yaml_ng |
| `pkg/config/v9` | 3,306 | 2 / 3 | Frozen config schema v9 + upgrade from v8 | config/types config/v8 effort | `config::v9` | config | serde_yaml_ng |
| `pkg/hooks/events` | 88 | 1 / 1 | Defines the shared contracts for hook configuration and execution | — | `config::hooks::events` | **runtime** (move) | — |

### `ruagent-model` — wave 1 — 25 pkgs, 24,625 LOC, 230 test files, 1296 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/attachment` | 361 | 3 / 13 | Provides MIME-aware routing for document attachments | chat modelinfo | `model::attachment` | — | — |
| `pkg/evaluator/provider` | 796 | 8 / 53 | Constructs independently configured evaluator clients | config/latest environment evaluator httpclient model/provider/base model/provider/catalog model/provider/options | `model::evaluator::provider` | — | — |
| `pkg/model/provider` | 1,332 | 38 / 168 | Defines the provider contracts and builds providers from explicit factory registries | chat config/latest environment model/provider/base model/provider/catalog model/provider/contracts model/provider/internal/deepcopy model/provider/options model/provider/rulebased modelinfo modelsdev rag/types telemetry/genai tools | `model::provider` | model | opentelemetry+tracing-opentelemetry |
| `pkg/model/provider/anthropic` | 5,349 | 39 / 233 | Anthropic Messages API provider (streaming, thinking, caching, files, beta headers) | attachment chat config/latest effort environment httpclient model/provider/anthropic/federation model/provider/base model/provider/contracts model/provider/options model/provider/providerutil modelerrors modelinfo modelsdev rag/prompts rag/types telemetry/genai tools | `model::provider::anthropic` | model | reqwest+eventsource-stream, opentelemetry+tracing-opentelemetry |
| `pkg/model/provider/anthropic/anthropictest` | 399 | 2 / 3 | Serves scripted Anthropic Messages API streams for runtime tests that drive a real Anthropic client | — | `model::provider::anthropic::anthropictest` | model | — |
| `pkg/model/provider/anthropic/federation` | 289 | 1 / 19 | Builds the Anthropic Workload Identity Federation pieces (identity-token providers and SDK request options) from a typed [latest.AuthConfig] | config/latest environment | `model::provider::anthropic::federation` | model | reqwest+eventsource-stream |
| `pkg/model/provider/anthropic/vertex` | 182 | 1 / 10 | Provides an Anthropic client for Claude models hosted on Google Cloud's Vertex AI | config/latest environment httpclient model/provider/anthropic model/provider/options model/provider/providerutil | `model::provider::anthropic::vertex` | model | reqwest+eventsource-stream, oauth2, gcp_auth |
| `pkg/model/provider/base` | 244 | 5 / 21 | Provides compatibility aliases for shared provider state | config/latest desktop environment httpclient model/provider/contracts model/provider/options | `model::provider::base` | model | uuid |
| `pkg/model/provider/bedrock` | 1,706 | 10 / 104 | AWS Bedrock Converse provider | attachment chat config/latest effort environment httpclient model/provider/base model/provider/catalog model/provider/options model/provider/providerutil modelerrors modelinfo modelsdev telemetry/genai tools | `model::provider::bedrock` | model | aws-config, aws-sdk-bedrockruntime |
| `pkg/model/provider/catalog` | 179 | 2 / 9 | Provides embedded metadata for built-in model providers, without linking their SDK implementations | modelsdev | `model::provider::catalog` | model | — |
| `pkg/model/provider/contracts` | 204 | 0 / 0 | Defines the interfaces and shared state used by model providers | chat config/latest environment model/provider/catalog model/provider/options model/provider/providerutil modelinfo modelsdev rag/types tools | `model::provider::contracts` | model | — |
| `pkg/model/provider/dmr` 📁 | 1,875 | 16 / 63 | Docker Model Runner provider (OpenAI-compatible local runner) | attachment chat config/latest httpclient input model/provider/base model/provider/catalog model/provider/dmr/dmrmodels model/provider/oaistream model/provider/options model/provider/providerutil modelinfo rag/types tools | `model::provider::dmr` | model | reqwest+eventsource-stream (or async-openai), crossterm |
| `pkg/model/provider/dmr/dmrmodels` | 521 | 2 / 10 | Handles Docker Model Runner endpoint discovery and model listing | config/latest model/provider/catalog | `model::provider::dmr::dmrmodels` | model | — |
| `pkg/model/provider/gemini` | 2,329 | 22 / 127 | Google Gemini provider (genai SDK) | attachment chat config/latest effort environment httpclient model/provider/base model/provider/catalog model/provider/options model/provider/providerutil modelerrors modelinfo rag/prompts rag/types tools | `model::provider::gemini` | model | hand-roll (defer), reqwest (Gemini REST) |
| `pkg/model/provider/internal/deepcopy` | 150 | 1 / 5 | Generic deep copy via JSON for provider configs | — | `model::provider::internal::deepcopy` | model | — |
| `pkg/model/provider/oaistream` | 1,043 | 8 / 53 | OpenAI-compatible SSE stream adapter → chat deltas | attachment chat modelerrors modelinfo modelsdev tools | `model::provider::oaistream` | model | hand-roll (defer), reqwest+eventsource-stream (or async-openai) |
| `pkg/model/provider/openai` | 4,334 | 50 / 274 | OpenAI provider (Chat Completions + Responses API, ChatGPT auth middleware) | attachment chat chatgpt config/latest effort environment httpclient model/provider/base model/provider/catalog model/provider/oaistream model/provider/options model/provider/providerutil modelerrors modelinfo modelsdev rag/prompts rag/types tools | `model::provider::openai` | model | tokio-tungstenite, reqwest+eventsource-stream (or async-openai) |
| `pkg/model/provider/options` | 400 | 2 / 15 | Functional options for provider construction (ModelOptions) | config/latest model/provider/internal/deepcopy modelsdev | `model::provider::options` | model | — |
| `pkg/model/provider/providers` | 54 | 3 / 5 | Wires every built-in model provider into a provider.Registry | config/latest environment model/provider model/provider/anthropic model/provider/bedrock model/provider/dmr model/provider/gemini model/provider/openai model/provider/options model/provider/vertexai | `model::provider::providers` | model | — |
| `pkg/model/provider/providerutil` | 257 | 4 / 9 | Provider helpers: extra_body merge, prefill, provider_opts parsing | chat | `model::provider::providerutil` | model | — |
| `pkg/model/provider/rulebased` | 402 | 4 / 17 | Provides a rule-based model router that selects the appropriate model based on text similarity using a lightweight in-memory BM25 ranker | chat config/latest environment model/provider/base model/provider/contracts model/provider/options tools | `model::provider::rulebased` | model | — |
| `pkg/model/provider/vertexai` | 289 | 1 / 10 | Provides support for non-Gemini models hosted on Google Cloud's Vertex AI Model Garden | config/latest environment model/provider/anthropic/vertex model/provider/contracts model/provider/internal/deepcopy model/provider/openai model/provider/options modelinfo | `model::provider::vertexai` | model | gcp_auth |
| `pkg/modelinfo` | 1,404 | 5 / 58 | Centralizes every model-specific behavior decision and capability query used by docker-agent's provider clients | effort model/provider/catalog modelsdev | `model::modelinfo` | model | — |
| `pkg/modelsgateway` | 198 | 2 / 13 | Discovers the models served by an OpenAI-compatible models gateway by querying its /v1/models endpoint | environment httpclient model/provider/base | `model::modelsgateway` | — | — |
| `pkg/modelsgateway/relay` | 328 | 1 / 4 | Securely relays model API requests to a trusted upstream gateway | — | `model::modelsgateway::relay` | — | — |

### `ruagent-tools` — wave 1 — 46 pkgs, 19,229 LOC, 100 test files, 882 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/permissions` | 735 | 5 / 31 | Provides tool permission checking based on configurable Allow/Ask/Deny patterns | config/latest fsx safety tools | `tools::permissions` | tools | — |
| `pkg/tools/a2a` | 561 | 7 / 22 | Provides a toolset implementation for connecting to remote A2A agents | config config/latest httpclient js modelerrors tools upstream | `tools::a2a` | tools | serde JSON-RPC types (a2a) |
| `pkg/tools/builtin` | 25 | 0 / 0 | Contains the stock tool implementations shipped with docker-agent | — | `tools::builtin` | tools | — |
| `pkg/tools/builtin/api` | 48 | 1 / 2 | Provides HTTP API tools with JavaScript template expansion | config config/latest js tools tools/builtin/api/client upstream | `tools::builtin::api` | tools | — |
| `pkg/tools/builtin/api/client` | 245 | 2 / 13 | Implements HTTP API tools with a caller-supplied template expander | config config/latest environment httpclient tools useragent | `tools::builtin::api::client` | tools | — |
| `pkg/tools/builtin/backgroundjobs` | 699 | 3 / 30 | Exposes the built-in background_jobs toolset | concurrent config config/latest environment hooks/builtins safety shellpath tools tools/builtin/internal/processgroup | `tools::builtin::backgroundjobs` | tools | — |
| `pkg/tools/builtin/calculator` | 317 | 1 / 6 | Provides exact arithmetic without executing code | tools | `tools::builtin::calculator` | tools | — |
| `pkg/tools/builtin/datetime` | 93 | 3 / 7 | Provides the current date and time in a model-chosen format | tools | `tools::builtin::datetime` | tools | — |
| `pkg/tools/builtin/deferred` | 332 | 1 / 8 | Deferred tool loading: search_tools + load on demand | fuzzy tools | `tools::builtin::deferred` | tools | opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/environment` | 96 | 1 / 3 | Exposes a single read-only tool the model can call to learn which OS and shell will run its shell-tool commands | shellpath tools | `tools::builtin::environment` | tools | — |
| `pkg/tools/builtin/fetch` | 660 | 3 / 44 | HTTP fetch tool (robots.txt, HTML→Markdown) | config config/latest httpclient js tools tools/builtin/fetch/types useragent | `tools::builtin::fetch` | tools | htmd, schemars+jsonschema, html2text, texting_robots, opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/fetch/types` | 6 | 0 / 0 | Wire contracts for fetch tools | — | `tools::builtin::fetch::types` | tools | — |
| `pkg/tools/builtin/file` | 82 | 1 / 1 | Single-file toolset variant | config config/latest tools tools/builtin/filesystem | `tools::builtin::file` | tools | — |
| `pkg/tools/builtin/filesystem` | 1,960 | 9 / 100 | Filesystem tools: read/write/edit/list/search | chat config config/latest fsx path shellpath tools tools/builtin/filesystem/types | `tools::builtin::filesystem` | tools | opentelemetry+tracing-opentelemetry, nix / rustix |
| `pkg/tools/builtin/filesystem/types` | 392 | 3 / 9 | Wire contracts for filesystem tools | — | `tools::builtin::filesystem::types` | tools | similar |
| `pkg/tools/builtin/git` | 445 | 1 / 19 | Git tools | config config/latest tools | `tools::builtin::git` | tools | gix |
| `pkg/tools/builtin/handoff` | 45 | 0 / 0 | Handoff tool (switch active agent) | tools tools/builtin/handoff/types | `tools::builtin::handoff` | tools | — |
| `pkg/tools/builtin/handoff/types` | 8 | 0 / 0 | Wire contracts for handoff tools | — | `tools::builtin::handoff::types` | tools | — |
| `pkg/tools/builtin/internal/processgroup` | 67 | 2 / 4 | Manages subprocesses for the shell and background job tools | — | `tools::builtin::internal::processgroup` | tools | — |
| `pkg/tools/builtin/lsp` | 2,825 | 5 / 69 | LSP client toolset (diagnostics, definitions, …) with auto-install | concurrent config config/latest environment telemetry/genai toolinstall tools tools/lifecycle tools/workingdir | `tools::builtin::lsp` | tools | opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/memory` | 337 | 2 / 14 | Persistent memory tools (SQLite) | config config/latest memory/database memory/database/sqlite paths tools tools/toolsetpath | `tools::builtin::memory` | tools | — |
| `pkg/tools/builtin/modelpicker` | 91 | 1 / 11 | Tool letting an agent switch model | config/latest tools | `tools::builtin::modelpicker` | tools | — |
| `pkg/tools/builtin/openapi` | 1,521 | 4 / 41 | Tools generated from an OpenAPI spec | config config/latest httpclient js tools upstream useragent | `tools::builtin::openapi` | tools | serde_yaml_ng |
| `pkg/tools/builtin/openurl` | 148 | 3 / 12 | Implements a built-in toolset that exposes a single tool which opens a fixed URL in the user's default browser | browser config config/latest js tools | `tools::builtin::openurl` | tools | — |
| `pkg/tools/builtin/plan` | 1,506 | 7 / 122 | Provides a toolset that lets two or more agents collaborate on plans addressed by name | atomicfile config config/latest paths tools tools/builtin/plan/types | `tools::builtin::plan` | tools | nix / rustix |
| `pkg/tools/builtin/plan/types` | 13 | 0 / 0 | Wire contracts for plan tools | — | `tools::builtin::plan::types` | tools | — |
| `pkg/tools/builtin/random` | 69 | 1 / 4 | Provides random integer generation with agent-chosen bounds | tools | `tools::builtin::random` | tools | — |
| `pkg/tools/builtin/scheduler` | 477 | 4 / 28 | Scheduled/recurring task tools | tools | `tools::builtin::scheduler` | tools | — |
| `pkg/tools/builtin/sessioncontext` | 238 | 1 / 10 | Provides read-only tools that let an agent discover previous sessions and pull one in as context for the current session, without the manual | chat tools | `tools::builtin::sessioncontext` | tools | — |
| `pkg/tools/builtin/shell` | 1,270 | 6 / 53 | Shell tool (process groups, timeouts, safety classification) | config config/latest environment path shellpath tools tools/builtin/internal/processgroup tools/builtin/shell/types tools/workingdir | `tools::builtin::shell` | tools | rmcp, opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/shell/types` | 48 | 1 / 1 | Wire contracts for shell tools | safety | `tools::builtin::shell::types` | tools | — |
| `pkg/tools/builtin/skills` | 744 | 5 / 56 | Skill read/activate tools | safety skills tools | `tools::builtin::skills` | tools | — |
| `pkg/tools/builtin/structuredoutput` | 174 | 1 / 7 | Implements the internal tool behind tool-mode structured output (structured_output.mode: tool) | config/latest tools | `tools::builtin::structuredoutput` | tools | schemars+jsonschema |
| `pkg/tools/builtin/tasks` | 728 | 1 / 34 | Task list tools (persistent) | atomicfile config config/latest memory/database tools tools/toolsetpath | `tools::builtin::tasks` | tools | — |
| `pkg/tools/builtin/think` | 67 | 1 / 7 | Think scratchpad tool | tools | `tools::builtin::think` | tools | — |
| `pkg/tools/builtin/todo` | 504 | 2 / 21 | Todo list tools | concurrent config/latest tools tools/builtin/todo/types | `tools::builtin::todo` | tools | opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/todo/types` | 33 | 0 / 0 | Wire contracts for todo tools | — | `tools::builtin::todo::types` | tools | — |
| `pkg/tools/builtin/transfertask` | 46 | 1 / 5 | transfer_task tool (delegate to sub-agent) | tools tools/builtin/transfertask/types | `tools::builtin::transfertask` | tools | — |
| `pkg/tools/builtin/transfertask/types` | 10 | 0 / 0 | Wire contracts for transfertask tools | — | `tools::builtin::transfertask::types` | tools | — |
| `pkg/tools/builtin/userprompt` | 130 | 2 / 6 | Ask-the-user tool | tools tools/builtin/userprompt/types | `tools::builtin::userprompt` | tools | rmcp, opentelemetry+tracing-opentelemetry |
| `pkg/tools/builtin/userprompt/types` | 4 | 0 / 0 | Wire contracts for userprompt tools | — | `tools::builtin::userprompt::types` | tools | — |
| `pkg/tools/builtin/webhook` | 472 | 3 / 26 | Webhook tool with retries | backoff config config/latest httpclient js tools useragent | `tools::builtin::webhook` | tools | — |
| `pkg/tools/codemode` | 778 | 4 / 52 | Code mode: expose toolsets as a JS API run in goja | telemetry/genai tools | `tools::codemode` | tools | rquickjs (or boa_engine), opentelemetry+tracing-opentelemetry |
| `pkg/tools/toolsetpath` | 38 | 0 / 0 | Resolve toolset-relative paths | config path | `tools::toolsetpath` | tools | — |
| `pkg/tools/toon` | 98 | 1 / 2 | Wraps tool outputs in TOON, a compact encoding of JSON that saves tokens on large structured results | tools | `tools::toon` | tools | toon (hand-roll) |
| `pkg/tools/workingdir` | 44 | 1 / 2 | Resolve toolset working dir | path | `tools::workingdir` | tools | — |

### `ruagent-mcp` — wave 1 — 4 pkgs, 11,290 LOC, 33 test files, 345 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/tools/builtin/mcpcatalog` | 1,113 | 2 / 35 | Exposes the Docker MCP Catalog's remote streamable-http servers as a single agent-side toolset that supports on-demand activation | config/latest tools tools/mcp userconfig | `mcp::tools::builtin::mcpcatalog` | **tools** (move) | — |
| `pkg/tools/mcp` | 8,693 | 28 / 257 | MCP client toolsets (stdio, SSE, streamable HTTP), OAuth, elicitation, sampling, apps, gateway | concurrent config config/latest desktop environment gateway httpclient js modelerrors skills telemetry/mcp toolinstall tools tools/lifecycle tools/mcp/oauthflow tools/workingdir upstream userconfig | `mcp` | mcp | serde_yaml_ng, rmcp, opentelemetry+tracing-opentelemetry, oauth2 |
| `pkg/tools/mcp/keyringstore` | 627 | 1 / 30 | OS keyring OAuth token store | atomicfile paths tools/mcp | `mcp::keyringstore` | mcp | keyring, nix / rustix |
| `pkg/tools/mcp/oauthflow` | 857 | 2 / 23 | Implements the client side of the OAuth 2.0 authorization-code flow used to authenticate against remote MCP servers: PKCE and state generati | browser httpclient | `mcp::oauthflow` | mcp | opentelemetry-http, oauth2 |

### `ruagent-runtime` — wave 1 — 20 pkgs, 37,495 LOC, 254 test files, 1787 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/agent` | 1,188 | 5 / 41 | Agent model: name, instruction, model(s), toolsets, sub-agents, fallback, options | cache compaction concurrent config/latest config/types evaluator model/provider tools tools/builtin/structuredoutput | `runtime::agent` | runtime | — |
| `pkg/compaction` | 399 | 3 / 16 | Token estimation + thresholds deciding when to compact a session | chat | `runtime::compaction` | runtime | — |
| `pkg/modelpicker` | 64 | 1 / 4 | Fuzzy scoring/filtering of model choices | runtime/modelcatalog | `runtime::modelpicker` | — | nucleo-matcher |
| `pkg/plans` | 549 | 3 / 49 | Is the host-facing contract for managing plans from a frontend such as a CLI or TUI | atomicfile tools/builtin/plan | `runtime::plans` | — | — |
| `pkg/runtime` | 19,652 | 154 / 1005 | Agent loop: streaming model calls, tool execution, delegation, compaction, budgets, elicitation, events | agent attachment backoff chat compaction config config/latest config/types effort environment evaluator harness hooks hooks/builtins httpclient lrucache model/provider model/provider/base model/provider/catalog model/provider/contracts model/provider/dmr/dmrmodels model/provider/options model/provider/providerutil modelerrors modelinfo modelsdev permissions promptfiles rag/types runtime/artifacts runtime/compactor runtime/inspection runtime/modelcatalog runtime/pricing runtime/toolexec session sessiontitle team telemetry telemetry/genai tools tools/builtin/agent tools/builtin/backgroundjobs tools/builtin/handoff tools/builtin/modelpicker tools/builtin/plan tools/builtin/sessioncontext tools/builtin/skills tools/builtin/structuredoutput tools/builtin/think tools/builtin/todo tools/builtin/todo/types tools/builtin/transfertask userconfig workspacemedia worktree | `runtime` | runtime | rmcp, opentelemetry+tracing-opentelemetry, async-singleflight / tokio OnceCell |
| `pkg/runtime/artifacts` | 808 | 3 / 24 | Generated artifact/media tracking for sessions | chat session workspacemedia | `runtime::artifacts` | runtime | — |
| `pkg/runtime/compactor` | 487 | 2 / 28 | Owns session-aware compaction work that used to live inline in pkg/runtime: extracting the conversation to summarize, computing the kept-tai | agent chat compaction hooks/builtins model/provider model/provider/options modelerrors session | `runtime::compactor` | runtime | opentelemetry+tracing-opentelemetry |
| `pkg/runtime/eventmerge` | 351 | 2 / 21 | Joins the streaming delta events a runtime emits (one per model token or per tool output write) into fewer, larger deltas | runtime tools | `runtime::eventmerge` | runtime | — |
| `pkg/runtime/inspection` | 383 | 0 / 0 | Provides side-effect-free views of agents and toolsets | agent config/latest team tools tools/lifecycle | `runtime::inspection` | runtime | — |
| `pkg/runtime/jscommands` | 27 | 0 / 0 | Wires pkg/js's goja-backed evaluator into the runtime, enabling ${...} JavaScript expressions in slash-command instructions: | js runtime tools | `runtime::jscommands` | runtime | — |
| `pkg/runtime/modelcatalog` | 827 | 3 / 35 | Model catalog resolution (config + models.dev + DMR + gateway) for pickers/switching | config config/latest environment model/provider model/provider/catalog model/provider/dmr/dmrmodels modelsdev modelsgateway | `runtime::modelcatalog` | runtime | async-singleflight / tokio OnceCell |
| `pkg/runtime/pricing` | 69 | 0 / 0 | Calculates per-call costs without mutating catalog entries | chat config/latest model/provider/base modelsdev | `runtime::pricing` | runtime | — |
| `pkg/runtime/toolexec` | 2,648 | 20 / 145 | Hosts utilities used by the runtime to execute tool calls | agent chat concurrent hooks hooks/builtins permissions safety session telemetry telemetry/genai tools tools/builtin/todo/types | `runtime::toolexec` | runtime | opentelemetry+tracing-opentelemetry |
| `pkg/servesafety` | 70 | 1 / 3 | Resolve safety policy across CLI/agent/runtime YAML for serve commands | session | `runtime::servesafety` | — | — |
| `pkg/session` | 8,058 | 49 / 326 | Session model + Store interface: messages, branches, todos, titles, migrations | agent chat concurrent tools tools/builtin/todo/types version | `runtime::session` | runtime | — |
| `pkg/session/sqlitestore` | 128 | 1 / 5 | Provides the file-backed SQLite implementation of session.Store | session sqliteutil | `runtime::session::sqlitestore` | runtime | — |
| `pkg/sessiontitle` | 535 | 2 / 17 | Provides session title generation using a one-shot LLM call | chat httpclient model/provider model/provider/options session telemetry/genai | `runtime::sessiontitle` | — | opentelemetry+tracing-opentelemetry |
| `pkg/team` | 318 | 2 / 8 | Team = set of agents + permissions + evaluator | agent config/latest config/types evaluator permissions tools | `runtime::team` | runtime | — |
| `pkg/toolapproval` | 88 | 1 / 3 | Is the decision vocabulary shared by the servers that let a remote client approve or reject a tool call (A2A, AG-UI) | runtime | `runtime::toolapproval` | **tools** (move) | — |
| `pkg/tools/builtin/agent` | 846 | 2 / 57 | Sub-agent / background-agent tools (run, wait, status) | chat concurrent session telemetry/genai tools worktree | `runtime::tools::builtin::agent` | **tools** (move) | opentelemetry+tracing-opentelemetry |

### `ruagent-teamloader` — wave 1 — 9 pkgs, 4,039 LOC, 49 test files, 253 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/bootstrap` | 38 | 2 / 6 | Translates loaded agent configuration into runtime options | config runtime runtime/modelcatalog teamloader | `teamloader::bootstrap` | — | — |
| `pkg/codingharness` 📁 | 947 | 5 / 44 | Adapters running external coding harnesses (Claude Code, Codex, OpenCode…) as agents | atomicfile config/latest effort harness tools version | `teamloader::codingharness` | — | rmcp, hand-roll per harness |
| `pkg/creator` | 161 | 2 / 6 | Provides functionality to create agent configurations interactively | config config/latest teamloader teamloader/defaults | `teamloader::creator` | — | serde_yaml_ng |
| `pkg/embeddedchat` | 527 | 4 / 28 | Provides a small headless chat wrapper around the docker-agent runtime for embedders that want to drive an agent from their own UI instead o | config runtime runtime/modelcatalog session team teamloader tools | `teamloader::embeddedchat` | — | rmcp |
| `pkg/embeddedchat/defaults` | 16 | 0 / 0 | Provides docker-agent's full toolset and provider registries for embeddedchat's AgentSource path | teamloader teamloader/defaults | `teamloader::embeddedchat::defaults` | — | — |
| `pkg/internal/serveteam` | 62 | 2 / 4 | Loads the team and safety policy for HTTP agent servers | config config/sources servesafety session team teamloader teamloader/defaults | `teamloader::internal::serveteam` | — | — |
| `pkg/teamloader` 📁 | 2,109 | 27 / 153 | Build a Team from config: models, toolsets via registries, permissions, skills | agent cache config config/latest config/types environment evaluator evaluator/provider gateway model/provider model/provider/dmr/dmrmodels model/provider/options modelsdev permissions skills team tools tools/builtin/handoff tools/builtin/skills tools/builtin/transfertask userconfig | `teamloader` | **cli** (move) | opentelemetry+tracing-opentelemetry |
| `pkg/teamloader/defaults` | 50 | 2 / 5 | Wires docker-agent's full set of toolsets, model providers, agent sources and optional loader features into the team loader | codingharness config config/legacy config/sources environment js model/provider/providers runtime runtime/jscommands teamloader teamloader/toolsets tools/builtin/deferred tools/codemode tools/toon | `teamloader::defaults` | **cli** (move) | — |
| `pkg/teamloader/toolsets` | 129 | 5 / 7 | Wires every built-in toolset type into a teamloader.ToolsetRegistry | teamloader tools/a2a tools/builtin/agent tools/builtin/api tools/builtin/backgroundjobs tools/builtin/calculator tools/builtin/datetime tools/builtin/environment tools/builtin/fetch tools/builtin/file tools/builtin/filesystem tools/builtin/git tools/builtin/lsp tools/builtin/mcpcatalog tools/builtin/memory tools/builtin/modelpicker tools/builtin/openapi tools/builtin/openurl tools/builtin/plan tools/builtin/rag tools/builtin/random tools/builtin/scheduler tools/builtin/sessioncontext tools/builtin/shell tools/builtin/tasks tools/builtin/think tools/builtin/todo tools/builtin/userprompt tools/builtin/webhook tools/mcp | `teamloader::toolsets` | **cli** (move) | — |

### `ruagent-cli` — wave 1 — 4 pkgs, 13,735 LOC, 97 test files, 606 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `cmd/root` 📁 | 13,684 | 74 / 533 | Cobra CLI: every `docker agent` subcommand (run/exec/serve/new/push/pull/eval/board/…), flag parsing, plugin entry | a2a acp agent agui ahphost app board/tui bootstrap chatgpt chatserver cli codingharness concurrent config config/hcl config/latest config/legacy config/sources content creator desktop environment evaluation fake feedback hooks hooks/builtins httpclient httpsec input leantui logging mcp model/provider model/provider/catalog model/provider/dmr model/provider/dmr/dmrmodels model/provider/options model/provider/providers model/provider/rulebased modelsdev modelsdev/embedded modelsgateway oci path paths permissions plans profiling programresume programstatus protect recording remote replay runregistry runtime runtime/eventmerge runtime/jscommands runtime/remote sandbox sandbox/kit selfupdate server servesafety session session/sqlitestore sessiontitle shellpath skills team teamloader teamloader/defaults teamloader/toolsets telemetry telemetry/genai tools tools/builtin/backgroundjobs tools/builtin/plan tools/builtin/shell tools/builtin/skills tools/mcp tools/mcp/keyringstore tour tui tui/banner tui/components/scrollbar tui/components/toolcommon tui/dialog tui/image tui/input tui/recorder tui/styles userconfig version worktree | `cli::cmd::root` | cli | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), syntect, supports-color, vte/strip-ansi-escapes, hand-roll docker CLI plugin protocol, hand-roll (defer), serde_yaml_ng, jsonwebtoken, std IsTerminal, unicode-width, clap, opentelemetry-http, opentelemetry+tracing-opentelemetry, crossterm |
| `e2e` 📁 | 0 | 14 / 50 | End-to-end CLI tests driving `root.Execute` against VCR cassettes (fake AI proxy) | — | `cli::e2e` | cli | — |
| `e2e/binary` | 51 | 1 / 3 | Helper that builds/locates the real binary for binary-level e2e tests | — | `cli::e2e::binary` | cli | — |
| `e2e/tui` 📁 | 0 | 8 / 20 | E2E TUI tests: drive the full TUI via pkg/tui/tuitest against cassettes + golden screen | — | `cli::e2e::tui` | cli | — |

### `ruagent-support` — wave 2 — 40 pkgs, 10,724 LOC, 58 test files, 357 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/atomicfile` | 84 | 3 / 16 | Writes files atomically (write-to-temp + rename) with a configurable file mode | — | `support::atomicfile` | — | — |
| `pkg/backoff` | 60 | 1 / 2 | Provides exponential backoff calculation and context-aware sleep utilities | — | `support::backoff` | — | — |
| `pkg/browser` | 72 | 1 / 1 | Open a URL in the user’s browser (cross-platform) | — | `support::browser` | — | — |
| `pkg/concurrent` | 305 | 4 / 31 | Generic concurrency-safe containers (Map, Slice, Buffer, …) | — | `support::concurrent` | — | — |
| `pkg/configsize` | 22 | 0 / 0 | Limits remotely loaded agent configurations | — | `support::configsize` | — | — |
| `pkg/echolog` | 62 | 1 / 2 | Provides Echo middleware tailored for docker-agent's HTTP servers | — | `support::echolog` | — | axum+tower-http |
| `pkg/effort` | 227 | 1 / 12 | Defines the canonical set of thinking-effort levels and provides per-provider mapping helpers | — | `support::effort` | — | — |
| `pkg/elicitationform` | 249 | 1 / 6 | Checks the elicitation requests a protocol server forwards to its client, and the answers the client sends back: a flat MCP form schema with | — | `support::elicitationform` | — | schemars+jsonschema |
| `pkg/feedback` | 3 | 0 / 0 | Feedback URL constant | — | `support::feedback` | — | — |
| `pkg/fsx` | 820 | 5 / 32 | Filesystem helpers: agents-ignore, file collection, walk with ignores | — | `support::fsx` | — | globset, gix |
| `pkg/fuzzy` | 22 | 2 / 3 | Scores text against a pattern with fzf's FuzzyMatchV2, using a pure-Go extraction of the algorithm (see fzfalgo) so it builds on every platf | fuzzy/fzfalgo fuzzy/fzfutil | `support::fuzzy` | — | — |
| `pkg/fuzzy/fzfalgo` | 1,724 | 2 / 4 | Is a pure-Go extraction of fzf's fuzzy matcher, kept so it builds on every GOOS/GOARCH including js/wasm | fuzzy/fzfutil | `support::fuzzy::fzfalgo` | — | — |
| `pkg/fuzzy/fzfutil` | 174 | 1 / 6 | Holds the text container used by fzfalgo | — | `support::fuzzy::fzfutil` | — | — |
| `pkg/gitbranch` | 238 | 2 / 11 | Resolves the current branch of a git working directory by reading .git metadata directly, without shelling out to the git binary | — | `support::gitbranch` | — | notify |
| `pkg/gitroot` | 101 | 1 / 13 | Resolves a directory to the root of the git repository containing it by reading .git metadata directly, without shelling out to the git bina | — | `support::gitroot` | — | — |
| `pkg/history` | 302 | 1 / 32 | Persists the user's command/message history in an append-only file and provides cursor-based navigation and search over it | paths | `support::history` | — | hand-roll (defer) |
| `pkg/httpsec` | 152 | 2 / 5 | Provides HTTP security primitives for serving commands | — | `support::httpsec` | — | — |
| `pkg/input` | 30 | 1 / 2 | Context-cancellable line reading from stdin | — | `support::input` | — | — |
| `pkg/internal/portcullistest` | 33 | 1 / 2 | Provides test helpers for code that exercises portcullis' GitHub-token detection rules | — | `support::internal::portcullistest` | — | — |
| `pkg/jsonpatch` 📁 | 707 | 1 / 9 | Applies RFC 6902 JSON Patch documents with strict semantics to JSON values that keep their key order and the exact text of their numbers | — | `support::jsonpatch` | — | — |
| `pkg/logging` | 116 | 1 / 6 | Rotating log file writer | — | `support::logging` | — | — |
| `pkg/lrucache` | 116 | 1 / 14 | Provides a small generic Least-Recently-Used cache | — | `support::lrucache` | — | — |
| `pkg/markdowntransform` | 558 | 5 / 20 | Rewrites assistant Markdown for terminal display | path shellpath | `support::markdowntransform` | — | — |
| `pkg/memoize` | 108 | 1 / 12 | Caches the results of expensive function calls, keyed by string, with an optional time-to-live | — | `support::memoize` | — | async-singleflight / tokio OnceCell |
| `pkg/mermaid` | 752 | 1 / 11 | Parses supported Mermaid diagram syntax into a reusable document model | — | `support::mermaid` | — | — |
| `pkg/modelerrors` | 856 | 1 / 21 | Provides error classification utilities for LLM model providers | — | `support::modelerrors` | — | — |
| `pkg/path` | 275 | 4 / 11 | User path expansion (~, env) and display shortening | paths | `support::path` | — | — |
| `pkg/paths` | 131 | 1 / 4 | Config/data/cache dir resolution with overrides | — | `support::paths` | **config** (move) | — |
| `pkg/profiling` | 135 | 0 / 0 | Provides helpers for CPU and memory profiling | — | `support::profiling` | — | — |
| `pkg/reference` | 31 | 1 / 2 | OCI reference → filename helpers | — | `support::reference` | — | — |
| `pkg/safety` | 646 | 3 / 29 | Is the runtime's canonical tool-call safety taxonomy | — | `support::safety` | — | — |
| `pkg/shellpath` | 124 | 1 / 10 | Provides safe shell binary resolution to prevent PATH hijacking attacks (CWE-426) | — | `support::shellpath` | — | — |
| `pkg/sound` | 93 | 0 / 0 | Provides cross-platform sound notification support | — | `support::sound` | — | — |
| `pkg/sqliteutil` | 148 | 1 / 7 | SQLite open/close + transient error classification | — | `support::sqliteutil` | — | rusqlite (bundled) |
| `pkg/testutil` | 141 | 3 / 9 | Holds helpers shared by tests | paths | `support::testutil` | — | — |
| `pkg/testutil/geminiintegration` | 33 | 1 / 1 | Gates reviewer-only Gemini integration fixtures | — | `support::testutil::geminiintegration` | — | — |
| `pkg/tour` | 82 | 1 / 6 | Persists the state of the interactive getting-started tour across runs | paths | `support::tour` | — | — |
| `pkg/userid` | 116 | 1 / 5 | Exposes the persistent UUID identifying this cagent installation | paths | `support::userid` | — | — |
| `pkg/version` | 9 | 0 / 0 | Build version vars | — | `support::version` | — | — |
| `pkg/worktree/namesgenerator` | 867 | 0 / 0 | Generates random names | — | `support::worktree::namesgenerator` | — | — |

### `ruagent-platform` — wave 2 — 29 pkgs, 21,815 LOC, 105 test files, 838 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/cache` | 411 | 3 / 18 | Implements a configurable response cache for agents | atomicfile | `platform::cache` | — | nix / rustix |
| `pkg/chatgpt` | 1,424 | 4 / 49 | Implements "Sign in with ChatGPT" authentication for the chatgpt model provider | atomicfile browser httpclient paths | `platform::chatgpt` | — | jsonwebtoken, oauth2, nix / rustix |
| `pkg/content` | 486 | 2 / 7 | Local OCI content store for pulled/pushed agent artifacts | atomicfile configsize paths | `platform::content` | — | oci-client |
| `pkg/desktop` | 1,027 | 5 / 18 | Docker Desktop integration: detection, login state, backend API | hubauth memoize | `platform::desktop` | — | hand-roll (defer) |
| `pkg/desktop/socket` | 23 | 0 / 0 | Dialers for Docker Desktop sockets/named pipes | — | `platform::desktop::socket` | — | — |
| `pkg/desktop/transport` | 328 | 1 / 14 | Provides an HTTP transport that routes requests through the Docker Desktop proxy when available | desktop desktop/socket | `platform::desktop::transport` | — | — |
| `pkg/environment` | 1,038 | 14 / 49 | Env/secret providers chain (OS env, .env, Docker Desktop, 1Password, keychain, ChatGPT token) | atomicfile chatgpt desktop path paths userconfig | `platform::environment` | **config** (move) | async-singleflight / tokio OnceCell |
| `pkg/evaluator` | 96 | 1 / 3 | Provides typed assessments without applying decision policies | — | `platform::evaluator` | — | — |
| `pkg/gateway` | 287 | 2 / 21 | Docker MCP gateway / catalog discovery | atomicfile desktop/transport paths | `platform::gateway` | — | — |
| `pkg/httpclient` | 1,415 | 9 / 76 | Shared HTTP client: options, user-agent/headers, proxy, Desktop transport, retries | desktop/transport userid version | `platform::httpclient` | **model** (move) | reqwest proxy |
| `pkg/hubauth` | 770 | 7 / 21 | Mints Docker access tokens from the personal access token that `docker login` (including Docker Desktop's sign-in) leaves in the Docker CLI  | atomicfile paths version | `platform::hubauth` | — | hand-roll docker CLI plugin protocol, jsonwebtoken |
| `pkg/js` | 303 | 4 / 16 | goja-based `${…}` JavaScript template expansion in config/tool args | config/types environment tools | `platform::js` | — | rquickjs (or boa_engine) |
| `pkg/modelsdev` | 938 | 7 / 35 | models.dev catalog store (download, cache, cost, IDs, service tiers) | atomicfile desktop/transport paths | `platform::modelsdev` | **model** (move) | — |
| `pkg/modelsdev/embedded` | 78 | 2 / 12 | Provides the optional build-time models.dev catalog | modelsdev | `platform::modelsdev::embedded` | **model** (move) | — |
| `pkg/modelsdev/internal/gen` | 125 | 1 / 1 | Refreshes the models.dev catalog snapshot embedded in the docker-agent binary | modelsdev | `platform::modelsdev::internal::gen` | **model** (move) | — |
| `pkg/promptfiles` | 274 | 2 / 26 | Centralises the search rules used to resolve add_prompt_files entries (typically AGENTS.md, CLAUDE.md, ...) | fsx skills | `platform::promptfiles` | — | — |
| `pkg/protect` | 1,406 | 2 / 33 | Signs or encrypts agent YAML shipped in OCI artifacts and verifies it on the way back | path | `platform::protect` | — | oci-client, russh |
| `pkg/remote` | 360 | 3 / 19 | OCI registry push/pull transport | content desktop/transport | `platform::remote` | — | oci-client |
| `pkg/skills` | 1,761 | 8 / 87 | Skills discovery/loading (SKILL.md frontmatter, GitHub sources, cache) | atomicfile environment httpclient path paths shellpath | `platform::skills` | — | async-singleflight / tokio OnceCell |
| `pkg/snapshot` | 815 | 1 / 9 | Records workspace states in a shadow git repository | concurrent paths | `platform::snapshot` | — | — |
| `pkg/telemetry` | 1,013 | 3 / 16 | Anonymous usage telemetry client/events | desktop userid | `platform::telemetry` | — | — |
| `pkg/telemetry/genai` | 2,307 | 3 / 19 | Provides OpenTelemetry instrumentation helpers that follow the GenAI semantic conventions (https://opentelemetry.io/docs/specs/semconv/gen-a | chat tools | `platform::telemetry::genai` | — | opentelemetry+tracing-opentelemetry |
| `pkg/telemetry/mcp` | 482 | 1 / 6 | Provides OpenTelemetry instrumentation helpers that follow the OTel GenAI semantic conventions for the Model Context Protocol (https://opent | — | `platform::telemetry::mcp` | — | opentelemetry+tracing-opentelemetry |
| `pkg/toolinstall` | 1,861 | 9 / 102 | Auto-install external tool binaries (LSP servers, MCP commands) from a registry with checksums | atomicfile httpclient paths | `platform::toolinstall` | — | semver, evalexpr, owo-colors, serde_yaml_ng, std IsTerminal, async-singleflight / tokio OnceCell |
| `pkg/upstream` | 187 | 1 / 11 | Provides utilities for propagating HTTP headers from incoming API requests to outbound toolset HTTP calls | js | `platform::upstream` | — | — |
| `pkg/useragent` | 35 | 1 / 1 | Centralizes the HTTP identity headers that built-in tools (api, fetch, openapi, ...) attach to every outbound request | desktop version | `platform::useragent` | — | — |
| `pkg/userconfig` | 1,005 | 3 / 87 | Provides user-level configuration for docker agent | atomicfile config/latest markdowntransform paths | `platform::userconfig` | — | serde_yaml_ng |
| `pkg/workspacemedia` | 465 | 2 / 24 | Writes model-generated media into the user's workspace as ordinary, visible files — the same way generated code or text lands there | — | `platform::workspacemedia` | — | — |
| `pkg/worktree` | 1,095 | 4 / 58 | Creates throwaway git worktrees so an agent can work in isolation from the user's checkout | fsx paths worktree/namesgenerator | `platform::worktree` | — | nix / rustix |

### `ruagent-configload` — wave 2 — 4 pkgs, 5,347 LOC, 64 test files, 455 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/config` 📁 | 4,703 | 59 / 399 | Config loading: parse+upgrade any version → latest, validation, env/requirements, runtime config | chatgpt concurrent config/latest config/types configsize environment gateway httpclient model/provider model/provider/catalog model/provider/options modelsdev paths | `configload::config` | **config** (move) | serde_yaml_ng, oci-client |
| `pkg/config/ocisource` | 228 | 1 / 10 | Loads agent configurations from OCI artifacts | config content memoize protect remote | `configload::config::ocisource` | **config** (move) | — |
| `pkg/config/sources` | 239 | 2 / 36 | Resolves agent references — local files and directories, built-in agents, user-config aliases, URLs and OCI references — to config.Source va | config config/hcl config/ocisource environment reference userconfig | `configload::config::sources` | **config** (move) | — |
| `pkg/oci` | 177 | 2 / 10 | Package agent YAML as OCI artifact (push/pull helpers) | config config/hcl config/legacy content protect version | `configload::oci` | — | serde_yaml_ng, oci-client |

### `ruagent-hooks` — wave 2 — 2 pkgs, 5,587 LOC, 52 test files, 281 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/hooks` | 2,918 | 24 / 152 | Provides lifecycle hooks for agent tool execution | chat concurrent config/latest evaluator hooks/events modelinfo path shellpath telemetry/genai tools | `hooks` | **runtime** (move) | opentelemetry+tracing-opentelemetry |
| `pkg/hooks/builtins` | 2,669 | 28 / 129 | Contains the stock in-process hook implementations shipped with docker-agent | chat hooks httpclient model/provider/dmr/dmrmodels promptfiles safety shellpath skills snapshot tools | `hooks::builtins` | **runtime** (move) | hand-roll (defer), keepawake |

### `ruagent-memory` — wave 2 — 3 pkgs, 618 LOC, 3 test files, 25 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/memory/database` | 203 | 1 / 3 | Memory store interface + file lock | — | `memory::database` | — | nix / rustix |
| `pkg/memory/database/inmemory` | 133 | 1 / 8 | Provides a process-local database.Database for platforms where sqlite is unavailable (js/wasm) | memory/database | `memory::database::inmemory` | — | — |
| `pkg/memory/database/sqlite` | 282 | 1 / 14 | SQLite memory store | memory/database sqliteutil telemetry/genai | `memory::database::sqlite` | — | opentelemetry+tracing-opentelemetry |

### `ruagent-rag` — wave 3 — 9 pkgs, 7,254 LOC, 31 test files, 139 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/rag` | 1,144 | 4 / 21 | RAG manager: indexing + retrieval orchestration across strategies, fusion and rerank | config config/latest environment model/provider model/provider/options modelerrors rag/database rag/fusion rag/rerank rag/strategy rag/types telemetry/genai | `rag` | — | globset, opentelemetry+tracing-opentelemetry, tokio JoinSet |
| `pkg/rag/chunk` | 195 | 1 / 3 | Document chunking (size/overlap/word boundary) | — | `rag::chunk` | — | — |
| `pkg/rag/database` | 55 | 0 / 0 | RAG document/search types + cosine similarity | — | `rag::database` | — | — |
| `pkg/rag/embed` | 172 | 1 / 1 | Batched, concurrent embedding client | model/provider | `rag::embed` | — | tokio JoinSet |
| `pkg/rag/fusion` | 399 | 0 / 0 | Result fusion (RRF, max, weighted) | rag/database | `rag::fusion` | — | — |
| `pkg/rag/rerank` | 243 | 1 / 4 | LLM/provider-based reranking | model/provider rag/database rag/types | `rag::rerank` | — | — |
| `pkg/rag/strategy` | 4,032 | 13 / 57 | Retrieval strategies: BM25, chunked embeddings, semantic, code-aware (SQLite-backed) | chat config config/latest environment fsx js model/provider model/provider/options modelerrors modelsdev paths rag/chunk rag/database rag/embed rag/treesitter rag/types sqliteutil tools | `rag::strategy` | — | notify, tokio JoinSet |
| `pkg/rag/treesitter` | 403 | 2 / 18 | Code-aware chunking by syntax structure | rag/chunk | `rag::treesitter` | — | — |
| `pkg/tools/builtin/rag` | 611 | 9 / 35 | RAG search toolset | config config/latest environment httpclient model/provider rag rag/database rag/types telemetry tools | `rag::tools::builtin::rag` | **tools** (move) | — |

### `ruagent-sandbox` — wave 3 — 2 pkgs, 2,451 LOC, 14 test files, 83 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/sandbox` 📁 | 1,305 | 10 / 42 | Provides Docker sandbox lifecycle management including creation, detection, argument building, and environment forwarding | atomicfile config config/legacy config/sources environment model/provider/options paths | `sandbox` | — | — |
| `pkg/sandbox/kit` | 1,146 | 4 / 41 | Stages a docker-agent kit on the host before launching a sandbox | atomicfile config config/latest config/legacy config/sources environment path paths promptfiles skills toolinstall | `sandbox::kit` | — | hand-roll (defer), owo-colors |

### `ruagent-eval` — wave 3 — 1 pkgs, 3,669 LOC, 24 test files, 157 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/evaluation` 📁 | 3,669 | 24 / 157 | Provides an evaluation framework for testing agents | atomicfile chat concurrent config config/latest config/legacy config/sources evaluator evaluator/provider model/provider model/provider/options session session/sqlitestore telemetry/genai tools tools/builtin/structuredoutput version | `eval::evaluation` | — | semver, serde_yaml_ng, oci-client, async-singleflight / tokio OnceCell, crossterm |

### `ruagent-server` — wave 4 — 6 pkgs, 9,839 LOC, 72 test files, 423 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/api` | 395 | 0 / 0 | Wire types of the HTTP API (sessions, agents, messages) shared by server and remote runtime | chat config/latest session | `server::api` | — | — |
| `pkg/chatserver` 📁 | 1,522 | 14 / 75 | Implements an OpenAI-compatible HTTP server that exposes docker-agent agents through the /v1/chat/completions and /v1/models endpoints | chat concurrent config echolog httpsec internal/serveteam modelsdev/embedded runtime servesafety session team tools version | `server::chatserver` | — | axum+tower-http, reqwest+eventsource-stream (or async-openai), opentelemetry-http, opentelemetry+tracing-opentelemetry |
| `pkg/mcp` 📁 | 541 | 4 / 25 | `docker agent serve mcp`: exposes agents as an MCP server | agent api config config/sources httpsec internal/serveteam modelsdev/embedded runtime runtime/remote servesafety session team teamloader teamloader/defaults telemetry/mcp tools version | `server::mcp` | **mcp** (move) | rmcp, opentelemetry-http, opentelemetry+tracing-opentelemetry |
| `pkg/runtime/remote` | 2,537 | 16 / 55 | Remote runtime client: implements Runtime over the HTTP API (SSE events) | api chat config/latest effort runtime runtime/modelcatalog session sessiontitle team tools tools/builtin/skills tools/mcp/oauthflow | `server::runtime::remote` | **runtime** (move) | oauth2 |
| `pkg/runtime/wire` | 123 | 1 / 6 | Is the (work-in-progress) HTTP transport for pkg/runtime | runtime | `server::runtime::wire` | **runtime** (move) | — |
| `pkg/server` 📁 | 4,721 | 37 / 262 | HTTP API server (`docker agent serve api`): sessions, SSE event streaming, agents CRUD | api chat concurrent config config/latest config/legacy echolog httpsec runtime runtime/eventmerge runtime/modelcatalog session sessiontitle team teamloader teamloader/defaults tools tools/mcp upstream version | `server` | — | axum+tower-http, opentelemetry-http, opentelemetry+tracing-opentelemetry |

### `ruagent-a2a` — wave 4 — 3 pkgs, 2,837 LOC, 18 test files, 114 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/a2a` 📁 | 1,643 | 12 / 79 | A2A (Agent-to-Agent) protocol server exposing a team’s agents | a2a/a2astore a2a/pushsender agent config httpsec internal/serveteam modelsdev/embedded path permissions runtime servesafety session session/sqlitestore team telemetry/genai toolapproval tools version | `a2a` | — | serde JSON-RPC types (a2a), axum+tower-http, opentelemetry-http, opentelemetry+tracing-opentelemetry, (defer), reqwest (Gemini REST) |
| `pkg/a2a/a2astore` | 761 | 5 / 20 | Provides SQLite-backed implementations of the A2A SDK's push.ConfigStore and taskstore.Store, so tasks and the webhooks registered for them  | sqliteutil | `a2a::a2astore` | — | serde JSON-RPC types (a2a), uuid, nix / rustix |
| `pkg/a2a/pushsender` | 433 | 1 / 15 | Delivers A2A push notifications to client webhooks | httpclient | `a2a::pushsender` | — | serde JSON-RPC types (a2a) |

### `ruagent-acp` — wave 4 — 1 pkgs, 6,163 LOC, 40 test files, 355 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/acp` | 6,163 | 40 / 355 | Agent Client Protocol (ACP, Zed) server over stdio: sessions, fs/terminal delegation, permissions | agent chat config config/latest config/sources config/types effort elicitationform environment path promptattach runtime runtime/modelcatalog session session/sqlitestore team teamloader teamloader/defaults teamloader/toolsets tools tools/builtin/environment tools/builtin/filesystem tools/builtin/filesystem/types tools/builtin/shell tools/builtin/todo tools/mcp userconfig version | `acp` | — | agent-client-protocol, rmcp, opentelemetry+tracing-opentelemetry |

### `ruagent-agui` — wave 4 — 1 pkgs, 4,928 LOC, 15 test files, 230 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/agui` 📁 | 4,928 | 15 / 230 | Serves an agent over the AG-UI protocol: an HTTP endpoint takes a RunAgentInput and streams the run back as AG-UI events over SSE | agent attachment chat concurrent config echolog elicitationform hooks httpsec internal/serveteam jsonpatch modelsdev modelsdev/embedded path permissions promptattach runtime runtime/toolexec servesafety session session/sqlitestore team toolapproval tools tools/builtin/structuredoutput version | `agui` | — | axum SSE + serde types, schemars+jsonschema, axum+tower-http, opentelemetry-http, opentelemetry+tracing-opentelemetry |

### `ruagent-ahp` — wave 4 — 11 pkgs, 7,840 LOC, 15 test files, 60 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/ahphost` | 126 | 1 / 1 | Serves a team's agents over the Agent Host Protocol (https://microsoft.github.io/agent-host-protocol/) | ahphost/agents ahphost/chats ahphost/files ahphost/internal/wire ahphost/protocol ahphost/telemetry ahphost/terminals ahphost/trust config config/sources httpsec servesafety session version | `ahp::ahphost` | — | serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/agents` | 349 | 0 / 0 | Serves the agents of a team as the backend of an AHP host: each agent is an agent provider, each chat a conversation with it | ahphost/chats config config/latest modelsdev/embedded runtime runtime/modelcatalog runtime/toolexec servesafety session team teamloader teamloader/defaults tools version | `ahp::ahphost::agents` | — | serde JSON-RPC over tokio-tungstenite, opentelemetry+tracing-opentelemetry |
| `pkg/ahphost/chats` | 3,312 | 6 / 30 | Serves agents as AHP sessions and chats: their state, the turns their agents run, and the commands and actions on them | ahphost/internal/wire ahphost/protocol ahphost/translate chat promptattach runtime session tools tools/lifecycle | `ahp::ahphost::chats` | — | serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/files` | 869 | 2 / 9 | Serves the host's file system: the resource* commands and resource watches | ahphost/internal/wire ahphost/protocol | `ahp::ahphost::files` | — | globset, notify, serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/internal/ahptest` | 127 | 0 / 0 | Serves AHP features to tests and connects clients to them | ahphost/protocol | `ahp::ahphost::internal::ahptest` | — | serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/internal/wire` | 126 | 0 / 0 | Spells host values as the protocol does: file: URIs for native paths, ISO 8601 timestamps, whole UTF-8 sequences | — | `ahp::ahphost::internal::wire` | — | serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/protocol` | 1,106 | 1 / 10 | Is the Agent Host Protocol engine: JSON-RPC over WebSocket, channels whose state changes through the protocol's reducers in one order, subsc | — | `ahp::ahphost::protocol` | — | tokio-tungstenite, serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/telemetry` | 313 | 1 / 1 | AHP host telemetry/metadata reporting | ahphost/protocol version | `ahp::ahphost::telemetry` | — | serde JSON-RPC over tokio-tungstenite, opentelemetry+tracing-opentelemetry, opentelemetry-proto, prost |
| `pkg/ahphost/terminals` | 568 | 2 / 2 | AHP terminal sessions (PTY) served to the client | ahphost/internal/wire ahphost/protocol shellpath | `ahp::ahphost::terminals` | — | portable-pty, serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/translate` | 782 | 1 / 5 | Converts between the docker-agent runtime and AHP chat content: a turn's runtime events into chat actions, agents' questions into input requ | ahphost/internal/wire elicitationform runtime tools | `ahp::ahphost::translate` | — | serde JSON-RPC over tokio-tungstenite |
| `pkg/ahphost/trust` | 162 | 1 / 2 | Is workspace trust: the root setting that lists the folders agents, terminals and file writes may work in | ahphost/internal/wire ahphost/protocol | `ahp::ahphost::trust` | — | serde JSON-RPC over tokio-tungstenite |

### `ruagent-app` — wave 5 — 12 pkgs, 8,638 LOC, 46 test files, 267 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/app` | 2,596 | 15 / 84 | Application facade between runtime and UIs: session lifecycle, event subscription, commands | agent app/export app/transcript chat cli config/types effort hooks/builtins model/provider/contracts runtime runtime/artifacts runtime/eventmerge runtime/inspection runtime/modelcatalog session sessiontitle shellpath skills tools tools/builtin/skills tools/mcp tui/messages | `app` | — | ratatui+crossterm |
| `pkg/app/export` | 529 | 1 / 3 | Provides HTML export functionality for docker agent sessions | chat session | `app::export` | — | pulldown-cmark |
| `pkg/app/transcript` 📁 | 165 | 1 / 8 | Plain-text transcript rendering of a session (golden-tested) | chat session | `app::transcript` | — | — |
| `pkg/cli` | 1,026 | 9 / 49 | Non-TUI `run --exec` runner/printer: streams runtime events to stdout | chat input runtime runtime/jscommands session telemetry tools | `app::cli` | — | owo-colors, std IsTerminal, indexmap, crossterm |
| `pkg/fake` | 1,004 | 3 / 29 | VCR proxy replaying/recording AI API cassettes (go-vcr) | environment httpclient | `app::fake` | — | serde_yaml_ng, axum+tower-http, custom cassette replay (serde_yaml_ng + axum) |
| `pkg/programresume` | 772 | 7 / 17 | Implements authenticated OSC 7577 reports and private per-instance state storage for terminal session restoration | — | `app::programresume` | — | nix / rustix |
| `pkg/programstatus` | 296 | 2 / 15 | Reports application state using the OSC 7501 protocol | runtime | `app::programstatus` | — | ratatui+crossterm, vte/strip-ansi-escapes |
| `pkg/recording` | 74 | 0 / 0 | Provides helpers for recording and replaying AI API interactions | fake | `app::recording` | — | — |
| `pkg/replay` | 306 | 1 / 13 | Compares the behaviour of two recorded agent sessions | chat session | `app::replay` | — | — |
| `pkg/runregistry` | 284 | 4 / 14 | Persists discovery records for running docker-agent processes that expose a control plane (see run --listen) | atomicfile paths | `app::runregistry` | — | — |
| `pkg/selfupdate` | 786 | 1 / 30 | Implements an opt-in, fail-safe self-update mechanism | atomicfile httpclient version | `app::selfupdate` | — | semver, std IsTerminal |
| `pkg/tui/messages` | 800 | 2 / 5 | Defines all TUI message types organized by domain | plans runtime/modelcatalog session tools | `app::tui::messages` | — | ratatui+crossterm |

### `ruagent-tui` — wave 6 — 73 pkgs, 78,498 LOC, 389 test files, 2603 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/leantui` | 2,419 | 20 / 132 | Implements a minimal, scrollback-friendly terminal UI used when docker-agent runs with --lean | app browser chat effort gitbranch harness history leantui/ui markdowntransform modelpicker programstatus runtime runtime/modelcatalog session sound tools tools/builtin/shell tui/animation tui/banner tui/components/completion tui/components/editor/completions tui/image tui/messages tui/service tui/streamcontent tui/types userconfig | `tui::leantui` | — | ratatui+crossterm, ratatui (Style), arboard, std IsTerminal, crossterm event stream |
| `pkg/leantui/ui` | 3,727 | 19 / 106 | Contains the lean TUI presentation layer: terminal rendering, input widgets, reusable views, and plain view-models | history markdowntransform path tools tools/builtin/filesystem/types tui/animation tui/components/completion tui/components/markdown tui/components/spinner tui/components/tool tui/components/tool/defaults tui/components/toolcommon tui/elicitform tui/image tui/service tui/streamcontent tui/styles tui/types | `tui::leantui::ui` | — | ratatui (Style), syntect, vte/strip-ansi-escapes, unicode-width, crossterm event stream, crossterm |
| `pkg/tui` | 8,655 | 70 / 395 | Provides the top-level TUI model with tab and session management | app browser chatgpt effort environment evaluation harness history markdowntransform model/provider/contracts modelinfo path plans programstatus runtime runtime/inspection session shellpath tools tools/builtin/plan tour tui/animation tui/commands tui/commands/defaults tui/components/completion tui/components/contextbar tui/components/editor tui/components/editor/completions tui/components/messages tui/components/notification tui/components/scrollview tui/components/spinner tui/components/statusbar tui/components/tabbar tui/components/tool tui/components/tool/defaults tui/components/tool/editfile tui/components/tour tui/core tui/core/input tui/dialog tui/image tui/internal/editorname tui/internal/resizegrip tui/internal/termfeatures tui/messages tui/page/chat tui/service tui/service/supervisor tui/service/tabstate tui/service/tuistate tui/styles userconfig version | `tui` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), arboard, ratatui buffer, vte/strip-ansi-escapes |
| `pkg/tui/animation` | 974 | 5 / 37 | Defines the timing for repo-owned visual effects in the full-screen TUI, lean TUI, and board | — | `tui::animation` | — | ratatui+crossterm |
| `pkg/tui/animation/animationtest` | 51 | 0 / 0 | Animation test clock | tui/animation | `tui::animation::animationtest` | — | ratatui+crossterm |
| `pkg/tui/banner` | 898 | 7 / 28 | Startup banner rendering | tui/styles | `tui::banner` | — | ratatui (Style), ratatui buffer |
| `pkg/tui/commands` | 96 | 1 / 1 | Slash-command contract | — | `tui::commands` | — | ratatui+crossterm |
| `pkg/tui/commands/defaults` | 854 | 4 / 31 | Built-in slash commands | app chatgpt config/types effort feedback harness tools tui/commands tui/components/toolcommon tui/core tui/messages | `tui::commands::defaults` | — | ratatui+crossterm |
| `pkg/tui/components/completion` | 612 | 3 / 16 | Completion popup | tui/core tui/core/layout tui/styles | `tui::components::completion` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), nucleo-matcher |
| `pkg/tui/components/contextbar` | 219 | 1 / 6 | Provides a thin progress indicator showing how full the LLM context window is as a single row of half-block characters (▄) | tui/animation tui/styles | `tui::components::contextbar` | — | ratatui+crossterm, ratatui (Style) |
| `pkg/tui/components/editor` | 3,230 | 17 / 92 | Multi-line prompt editor (history, attachments, completions) | chat history paths tui/animation tui/components/completion tui/components/editor/completions tui/components/notification tui/core tui/core/input tui/core/layout tui/internal/ansiline tui/internal/termfeatures tui/messages tui/styles | `tui::components::editor` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes, bytesize/humantime, unicode-width, unicode-segmentation |
| `pkg/tui/components/editor/completions` | 249 | 2 / 10 | Editor completion sources (files, commands, agents) | fsx tui/commands tui/components/completion | `tui::components::editor::completions` | — | — |
| `pkg/tui/components/latex` 📁 | 522 | 1 / 3 | Renders supported LaTeX math expressions as terminal-friendly Unicode text | — | `tui::components::latex` | — | unicode-width |
| `pkg/tui/components/markdown` 📁 | 4,014 | 9 / 150 | Provides a high-performance markdown renderer for terminal output | concurrent lrucache tui/components/latex tui/components/mermaid tui/styles | `tui::components::markdown` | — | pulldown-cmark, ratatui (Style), syntect, vte/strip-ansi-escapes, unicode-width |
| `pkg/tui/components/mermaid` 📁 | 1,025 | 3 / 6 | Parses Mermaid diagrams and renders terminal-native views | mermaid | `tui::components::mermaid` | — | vte/strip-ansi-escapes |
| `pkg/tui/components/message` | 1,166 | 5 / 48 | Single chat message view | markdowntransform tui/animation tui/components/markdown tui/components/spinner tui/core/layout tui/image tui/messages tui/styles tui/types | `tui::components::message` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/components/messages` | 6,373 | 39 / 239 | Scrollable chat message list (streaming, tool blocks, selection) | chat lrucache markdowntransform runtime session tools tools/builtin/handoff/types tools/builtin/transfertask/types tui/animation tui/components/markdown tui/components/message tui/components/notification tui/components/reasoningblock tui/components/scrollview tui/components/tool tui/components/workblock tui/core tui/core/input tui/core/layout tui/image tui/messages tui/service tui/styles tui/types | `tui::components::messages` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), arboard, vte/strip-ansi-escapes, unicode-width |
| `pkg/tui/components/notification` | 715 | 1 / 27 | Toast notifications | tui/animation tui/styles | `tui::components::notification` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes, unicode-width |
| `pkg/tui/components/reasoningblock` | 986 | 2 / 25 | Collapsible reasoning/thinking block | tools tools/builtin/handoff/types tools/builtin/transfertask/types tui/animation tui/components/markdown tui/components/tool tui/core/layout tui/image tui/messages tui/service tui/styles tui/types | `tui::components::reasoningblock` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/components/scrollbar` | 242 | 1 / 2 | Scrollbar widget | tui/styles | `tui::components::scrollbar` | — | ratatui+crossterm |
| `pkg/tui/components/scrollview` | 734 | 5 / 15 | Provides a composable scrollable view that pairs content with a fixed-position scrollbar | tui/animation tui/components/scrollbar tui/messages tui/styles | `tui::components::scrollview` | — | tui-textarea/ratatui widgets, ratatui+crossterm, vte/strip-ansi-escapes |
| `pkg/tui/components/sidebar` | 3,641 | 26 / 196 | Sidebar: agents, todos, usage, MCP status | effort gitbranch path plans runtime session tools tui/animation tui/components/notification tui/components/scrollbar tui/components/scrollview tui/components/spinner tui/components/tab tui/components/tool/todotool tui/components/toolcommon tui/core tui/core/input tui/core/layout tui/messages tui/service tui/styles | `tui::components::sidebar` | — | ratatui+crossterm, ratatui (Style) |
| `pkg/tui/components/spinner` | 229 | 2 / 8 | Spinner widget | tui/animation tui/core/layout tui/styles | `tui::components::spinner` | — | ratatui+crossterm, ratatui (Style) |
| `pkg/tui/components/statusbar` | 204 | 1 / 3 | Status bar | tui/core tui/styles | `tui::components::statusbar` | — | ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/components/tab` | 23 | 0 / 0 | Tab item | tui/styles | `tui::components::tab` | — | ratatui (Style) |
| `pkg/tui/components/tabbar` | 954 | 1 / 4 | Provides a horizontal tab bar for the TUI | tui/animation tui/core tui/messages tui/styles | `tui::components::tabbar` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/components/tool` | 179 | 1 / 6 | Provides instance-scoped tool renderer selection and generic/API views | tools/builtin/fetch/types tui/animation tui/components/tool/api tui/components/tool/defaulttool tui/core/layout tui/image tui/service tui/types | `tui::components::tool` | — | ratatui+crossterm |
| `pkg/tui/components/tool/api` | 101 | 0 / 0 | Renderer: api tool | tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::api` | — | bytesize/humantime |
| `pkg/tui/components/tool/codemode` | 33 | 1 / 3 | TUI renderer for `codemode` tool calls | tui/animation tui/components/markdown tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::codemode` | — | — |
| `pkg/tui/components/tool/defaults` | 66 | 1 / 3 | TUI renderer for `defaults` tool calls | tools/builtin/filesystem/types tools/builtin/handoff/types tools/builtin/plan/types tools/builtin/shell/types tools/builtin/todo/types tools/builtin/transfertask/types tools/builtin/userprompt/types tui/components/tool tui/components/tool/codemode tui/components/tool/directorytree tui/components/tool/editfile tui/components/tool/handoff tui/components/tool/listdirectory tui/components/tool/plantool tui/components/tool/readfile tui/components/tool/readmultiplefiles tui/components/tool/searchfilescontent tui/components/tool/shell tui/components/tool/todotool tui/components/tool/transfertask tui/components/tool/userprompt tui/components/tool/writefile | `tui::components::tool::defaults` | — | — |
| `pkg/tui/components/tool/defaulttool` | 176 | 1 / 8 | Renderer: generic tool fallback | tools tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::defaulttool` | — | ratatui (Style) |
| `pkg/tui/components/tool/directorytree` | 49 | 0 / 0 | TUI renderer for `directorytree` tool calls | path tools tools/builtin/filesystem/types tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::directorytree` | — | — |
| `pkg/tui/components/tool/editfile` | 1,263 | 4 / 22 | TUI renderer for `editfile` tool calls | concurrent lrucache path tools tools/builtin/filesystem/types tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/messages tui/service tui/styles tui/types | `tui::components::tool::editfile` | — | ratatui (Style), syntect, similar, unicode-width |
| `pkg/tui/components/tool/handoff` | 30 | 1 / 1 | TUI renderer for `handoff` tool calls | tools/builtin/handoff/types tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::handoff` | — | — |
| `pkg/tui/components/tool/listdirectory` | 51 | 1 / 3 | TUI renderer for `listdirectory` tool calls | path tools tools/builtin/filesystem/types tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::listdirectory` | — | — |
| `pkg/tui/components/tool/plantool` | 74 | 1 / 5 | TUI renderer for `plantool` tool calls | tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::plantool` | — | — |
| `pkg/tui/components/tool/readfile` | 35 | 0 / 0 | TUI renderer for `readfile` tool calls | path tools tools/builtin/filesystem/types tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::readfile` | — | — |
| `pkg/tui/components/tool/readmultiplefiles` | 138 | 0 / 0 | TUI renderer for `readmultiplefiles` tool calls | path tools tools/builtin/filesystem/types tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::readmultiplefiles` | — | ratatui (Style) |
| `pkg/tui/components/tool/searchfilescontent` | 58 | 1 / 3 | TUI renderer for `searchfilescontent` tool calls | path tools tools/builtin/filesystem/types tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::searchfilescontent` | — | — |
| `pkg/tui/components/tool/shell` | 218 | 2 / 6 | TUI renderer for `shell` tool calls | tools/builtin/shell/types tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::shell` | — | ratatui (Style), syntect, vte/strip-ansi-escapes |
| `pkg/tui/components/tool/todotool` | 203 | 1 / 6 | TUI renderer for `todotool` tool calls | chat session tools tools/builtin/todo/types tui/animation tui/components/tab tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::todotool` | — | ratatui (Style) |
| `pkg/tui/components/tool/transfertask` | 92 | 1 / 3 | TUI renderer for `transfertask` tool calls | tools/builtin/transfertask/types tui/animation tui/components/spinner tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `tui::components::tool::transfertask` | — | ratatui (Style) |
| `pkg/tui/components/tool/userprompt` | 13 | 0 / 0 | TUI renderer for `userprompt` tool calls | tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::userprompt` | — | — |
| `pkg/tui/components/tool/writefile` | 16 | 1 / 1 | TUI renderer for `writefile` tool calls | tools/builtin/filesystem/types tui/animation tui/components/toolcommon tui/core/layout tui/service tui/types | `tui::components::tool::writefile` | — | — |
| `pkg/tui/components/toolcommon` | 1,211 | 8 / 31 | Shared tool-call rendering helpers | effort tools tui/animation tui/components/spinner tui/core/layout tui/service tui/styles tui/types | `tui::components::toolcommon` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes, unicode-segmentation/unicode-width |
| `pkg/tui/components/toolconfirm` | 207 | 1 / 6 | Centralizes the tool-confirmation policy shared by docker-agent's own confirmation dialog and embedders that bring their own dialog framewor | permissions runtime tools | `tui::components::toolconfirm` | — | tui-textarea/ratatui widgets, ratatui+crossterm |
| `pkg/tui/components/tour` | 367 | 1 / 17 | Implements the interactive getting-started tour: a floating card that teaches docker agent by doing | runtime tui/core tui/dialog tui/messages tui/styles | `tui::components::tour` | — | ratatui+crossterm, ratatui (Style) |
| `pkg/tui/components/transcript` | 276 | 1 / 15 | Provides an embeddable chat transcript: an ordered list of messages, each rendered by docker-agent's own message and tool components, stitch | tools tools/builtin/transfertask/types tui/animation tui/components/message tui/components/tool tui/core/layout tui/service tui/types | `tui::components::transcript` | — | ratatui+crossterm |
| `pkg/tui/components/workblock` | 1,130 | 7 / 31 | Renders a compact, expandable group of source-owned TUI views | tui/animation tui/components/spinner tui/core/layout tui/styles | `tui::components::workblock` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/core` | 420 | 2 / 15 | TUI core messages/helpers | userconfig | `tui::core` | — | tui-textarea/ratatui widgets, ratatui+crossterm |
| `pkg/tui/core/input` | 245 | 1 / 2 | Provides Bubbles text inputs with independently blinking cursors | — | `tui::core::input` | — | tui-textarea/ratatui widgets, ratatui+crossterm |
| `pkg/tui/core/layout` | 42 | 0 / 0 | Layout primitives | — | `tui::core::layout` | — | tui-textarea/ratatui widgets, ratatui+crossterm |
| `pkg/tui/dialog` 📁 | 14,714 | 34 / 374 | All modal dialogs (model picker, sessions, settings, login, permissions, …) | browser chat effort fsx gitroot modelpicker path plans runtime runtime/inspection runtime/modelcatalog session skills tools tools/lifecycle tui/animation tui/commands tui/components/editor tui/components/markdown tui/components/messages tui/components/notification tui/components/scrollview tui/components/tool tui/components/tool/defaults tui/components/toolcommon tui/core tui/core/input tui/core/layout tui/dialog/common tui/dialog/toolconfirmation tui/elicitform tui/image tui/messages tui/service tui/service/tuistate tui/styles userconfig | `tui::dialog` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), arboard, vte/strip-ansi-escapes, bytesize/humantime |
| `pkg/tui/dialog/common` | 1,154 | 4 / 53 | Provides reusable dialog models, messages, and rendering helpers | tui/core tui/core/input tui/core/layout tui/messages tui/styles | `tui::dialog::common` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style) |
| `pkg/tui/dialog/internal/testutil` | 92 | 0 / 0 | Provides command inspection for dialog tests | — | `tui::dialog::internal::testutil` | — | ratatui+crossterm |
| `pkg/tui/dialog/toolconfirmation` | 642 | 4 / 23 | Provides tool approval and rejection dialogs | runtime tui/animation tui/components/messages tui/components/scrollview tui/components/toolconfirm tui/core tui/core/layout tui/dialog/common tui/messages tui/styles tui/types | `tui::dialog::toolconfirmation` | — | ratatui+crossterm, ratatui (Style), vte/strip-ansi-escapes |
| `pkg/tui/elicitform` | 489 | 3 / 8 | Turns MCP elicitation schemas into form fields and validates the user's answers, independent of how a TUI renders them | — | `tui::elicitform` | — | — |
| `pkg/tui/image` | 1,014 | 3 / 30 | Prepares and renders images for terminal display | chat httpclient tools | `tui::image` | — | ratatui buffer, vte/strip-ansi-escapes, std IsTerminal, pulldown-cmark, crossterm |
| `pkg/tui/input` | 83 | 0 / 0 | Input helpers | tui/messages | `tui::input` | — | ratatui+crossterm |
| `pkg/tui/internal/ansiline` | 173 | 3 / 3 | Edits ANSI-styled lines in terminal cells | — | `tui::internal::ansiline` | — | vte/strip-ansi-escapes |
| `pkg/tui/internal/editorname` | 126 | 1 / 3 | Resolves the user's configured external editor (VISUAL or EDITOR): a friendly display name used in TUI key-binding hints, and the command th | — | `tui::internal::editorname` | — | — |
| `pkg/tui/internal/resizegrip` | 160 | 1 / 3 | Implements the visual feedback shared by the two TUI resize handles | tui/animation tui/styles | `tui::internal::resizegrip` | — | ratatui+crossterm, ratatui (Style) |
| `pkg/tui/internal/termfeatures` | 19 | 1 / 1 | Terminal feature detection | — | `tui::internal::termfeatures` | — | — |
| `pkg/tui/page/chat` | 3,991 | 30 / 164 | Main chat page composing editor/messages/sidebar | app chat markdowntransform runtime runtime/artifacts session sound tools tools/builtin/shell tui/animation tui/banner tui/commands tui/components/messages tui/components/notification tui/components/sidebar tui/components/tool tui/components/tool/defaults tui/components/tool/editfile tui/core tui/core/input tui/core/layout tui/dialog tui/image tui/internal/resizegrip tui/messages tui/service tui/streamcontent tui/styles tui/types userconfig | `tui::page::chat` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), arboard, vte/strip-ansi-escapes |
| `pkg/tui/recorder` | 548 | 3 / 21 | Turns a live `docker-agent run --record` TUI session into a ready-to-edit tuitest e2e test | tui/internal/ansiline | `tui::recorder` | — | ratatui+crossterm, unicode-width |
| `pkg/tui/service` | 397 | 3 / 7 | TUI services (session, runtime bridges) | chat runtime session tui/styles tui/types userconfig | `tui::service` | — | — |
| `pkg/tui/service/supervisor` | 412 | 1 / 9 | Manages agent sessions | app session tui/messages tui/service/tabstate | `tui::service::supervisor` | — | ratatui+crossterm |
| `pkg/tui/service/tabstate` | 189 | 1 / 8 | Holds the state shared by a tab and its runtime subscription | runtime session tui/messages | `tui::service::tabstate` | — | ratatui+crossterm |
| `pkg/tui/service/tuistate` | 312 | 1 / 10 | Provides persistent TUI state storage (tabs, recent/favorite directories) | paths sqliteutil | `tui::service::tuistate` | — | — |
| `pkg/tui/streamcontent` | 59 | 1 / 1 | Tracks logical assistant-message boundaries | — | `tui::streamcontent` | — | — |
| `pkg/tui/styles` 📁 | 3,437 | 10 / 103 | Themes + styles (YAML themes, registry) | compaction concurrent paths userconfig | `tui::styles` | — | tui-textarea/ratatui widgets, pulldown-cmark, ratatui (Style), syntect, vte/strip-ansi-escapes, notify, serde_yaml_ng |
| `pkg/tui/tuitest` | 753 | 1 / 13 | Is a black-box end-to-end harness for the docker-agent TUI | tui/components/messages tui/internal/ansiline | `tui::tuitest` | — | ratatui+crossterm, unicode-width |
| `pkg/tui/types` | 229 | 1 / 2 | Shared TUI types | tools tui/image | `tui::types` | — | — |

### `ruagent-board` — wave 6 — 2 pkgs, 5,404 LOC, 16 test files, 107 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `pkg/board` | 2,522 | 9 / 61 | Kanban board model/persistence orchestrating agents | atomicfile paths userconfig | `board` | — | — |
| `pkg/board/tui` | 2,882 | 7 / 46 | Implements the full-screen Kanban TUI for `docker agent board` | board paths shellpath tui/animation tui/components/scrollbar tui/components/toolcommon tui/core tui/dialog tui/styles userconfig | `board::tui` | — | tui-textarea/ratatui widgets, ratatui+crossterm, ratatui (Style), arboard, vte/strip-ansi-escapes |

### `ruagent-wasm` — wave 7 — 2 pkgs, 1,202 LOC, 3 test files, 9 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `scripts/wasmpack` | 577 | 1 / 6 | Shrinks a Go js/wasm binary after linking | — | `wasm::scripts::wasmpack` | — | — |
| `scripts/wasmsmall` | 625 | 2 / 3 | Prepares build-local dependencies for the small WASM profile | — | `wasm::scripts::wasmsmall` | — | — |

### `ruagent-sdk` — wave 7 — 1 pkgs, 2,390 LOC, 4 test files, 22 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `sdk/typescript/gen` 📁 | 2,390 | 4 / 22 | Generates the TypeScript SDK's types and JSON Schemas from the Go types the docker-agent API serves and accepts | api chat config config/latest environment hooks memory/database/inmemory runtime runtime/modelcatalog session skills teamloader teamloader/toolsets tools tools/builtin/deferred tools/builtin/handoff tools/builtin/lsp tools/builtin/mcpcatalog tools/builtin/memory tools/builtin/skills tools/builtin/tasks tools/builtin/transfertask | `sdk::typescript::gen` | — | schemars+jsonschema, (lint only) syn |

### `ruagent-lint` — wave 7 — 1 pkgs, 5,781 LOC, 25 test files, 95 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `lint` | 5,781 | 25 / 95 | Runs shared and project-specific linting cops using rubocop-go | — | `lint` | — | (lint) dylint / custom syn checks, (lint only) syn |

### `ruagent-xtask` — wave 7 — 1 pkgs, 291 LOC, 1 test files, 9 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `scripts/gotestreport` | 291 | 1 / 9 | Dev tool: summarize `go test -json` output | — | `xtask::scripts::gotestreport` | — | — |

### `ruagent-examples` — wave 7 — 11 pkgs, 1,437 LOC, 1 test files, 1 test funcs

| Go package | LOC | test files / funcs | What it does | Internal deps | Rust module | PORTING.md owner | Rust crates |
|---|--:|--:|---|---|---|---|---|
| `examples/chat` | 174 | 0 / 0 | A very, very basic chat client for `docker agent serve chat` | — | `examples::chat` | — | reqwest+eventsource-stream (or async-openai) |
| `examples/golibrary/builtintool` | 68 | 0 / 0 | Example: library use with a builtin tool | agent config config/latest environment model/provider/openai runtime session team tools/builtin/shell | `examples::golibrary::builtintool` | — | — |
| `examples/golibrary/leanapi` | 71 | 0 / 0 | Example: wire a YAML-loaded agent without JavaScript or global runtime features | config embeddedchat model/provider model/provider/anthropic runtime teamloader tools/builtin/api/client | `examples::golibrary::leanapi` | — | — |
| `examples/golibrary/multi` | 69 | 0 / 0 | Example: multi-agent team via library | agent config/latest environment model/provider/openai runtime session team tools/builtin/transfertask | `examples::golibrary::multi` | — | — |
| `examples/golibrary/renderer` | 238 | 1 / 1 | This example embeds cagent as a library and launches its TUI with a *custom tool renderer applied to an MCP-server tool* | agent app config/latest environment model/provider/gemini runtime session team tools tools/mcp tui tui/animation tui/components/spinner tui/components/tool tui/components/toolcommon tui/core/layout tui/service tui/styles tui/types | `examples::golibrary::renderer` | — | ratatui+crossterm, ratatui (Style), rmcp |
| `examples/golibrary/simple` | 64 | 0 / 0 | Example: minimal library agent | agent config/latest environment model/provider/openai runtime session team | `examples::golibrary::simple` | — | — |
| `examples/golibrary/stream` | 76 | 0 / 0 | Example: stream runtime events | agent config/latest environment model/provider/openai runtime session team | `examples::golibrary::stream` | — | — |
| `examples/golibrary/tool` | 90 | 0 / 0 | Example: custom Go tool | agent config/latest environment model/provider/openai runtime session team tools | `examples::golibrary::tool` | — | — |
| `examples/golibrary/yamlstrict` | 100 | 0 / 0 | Example: load an agent from YAML (a local file or an OCI reference) while linking only the providers, toolsets and agent sources this binary | config config/ocisource model/provider model/provider/anthropic model/provider/openai runtime session teamloader tools/builtin/api tools/builtin/fetch tools/builtin/think | `examples::golibrary::yamlstrict` | — | — |
| `examples/mcp-events` | 316 | 0 / 0 | MCP Events Extension push demo (experimental SEP-3415) | — | `examples::mcp-events` | — | — |
| `examples/mcp-skills` | 171 | 0 / 0 | Example: MCP server exposing skills | — | `examples::mcp-skills` | — | — |

---

## 4. Design patterns used across docker-agent

Found by grep (`type .*Registry`, `type .*Opt(ion)? func`, `Register(`, `Unwrap`, build tags). Every crate doc (`docs/port/<crate>.md`) must say how it maps each pattern it touches.

| Pattern | Where (file refs) | Rust mapping |
|---|---|---|
| **Registry / factory (name → constructor)** | `pkg/model/provider/factory.go` (`Factory`, `Registry`, `NewRegistry(map[string]Factory)`); `pkg/model/provider/providers/` wires all of them. `pkg/teamloader/registry.go` (`ToolsetCreator`, `ToolsetRegistry`, `NewToolsetRegistry`); `pkg/teamloader/toolsets/` wires 30 toolset types. `pkg/hooks/handler.go` + `hooks/builtins.Register`. `pkg/tui/components/tool/factory.go` (renderer `Registry.Register/RegisterBuiltin`). `pkg/tui/styles/theme.go` (theme registry). `pkg/toolinstall/registry.go`, `pkg/acp/registry.go`, `pkg/runregistry` | `HashMap<&'static str, Box<dyn Fn(..) -> BoxFuture<Result<Arc<dyn Trait>>>>>` in a `Registry` struct with the same method names (`new`, `has`, `create_tool`). Wiring lives in a separate `providers`/`toolsets`/`defaults` module, as in Go |
| **Composition-root "defaults" packages** (avoid linking everything into libs) | `pkg/teamloader/defaults`, `pkg/embeddedchat/defaults`, `pkg/tui/components/tool/defaults`, `pkg/tui/commands/defaults`, `pkg/model/provider/providers` | Same modules, plus Cargo features so library users can drop providers/toolsets (`docker_agent_no_openai` → feature `openai`) |
| **Functional options** `type Opt func(*T)` (48 types) | `pkg/runtime/runtime.go:472`, `pkg/agent/opts.go:19`, `pkg/team/team.go:37`, `pkg/session/session.go:1682`, `pkg/model/provider/options/options.go:157`, `pkg/httpclient/client.go:55`, `pkg/teamloader/teamloader.go:63` (fallible `Opt func(*loadOptions) error`), `pkg/server/server.go:57`, `pkg/tools/startable.go:321`, `pkg/fake/proxy.go:55`, plus most builtin toolsets and TUI components | `Opts` struct + `with_xxx(self, v) -> Self` builder, same names and defaults. A fallible option becomes `fn with_xxx(..) -> Result<Self>`. Passing `opts ...Opt` across an API becomes `impl FnOnce(&mut Opts)` or a `Vec<Box<dyn FnOnce(&mut Opts)>>` where Go composes options dynamically |
| **Small interfaces + optional capability interfaces (type assertion)** | `pkg/tools/tools.go:16` `ToolSet`; `pkg/tools/startable.go` (`Describer`, `Unwrapper`); `pkg/tools/capabilities.go`, `interactive.go`, `elicitation.go`. `pkg/model/provider/contracts/contracts.go` (`Provider`, `EmbeddingProvider`, `BatchEmbeddingProvider`, `RerankingProvider`, `ConversationCompactor`, `ServingStream`). `pkg/runtime/runtime.go:52` `Runtime`, `:237` `ModelStore`. `pkg/session/store.go:95` `Store` | One trait per interface. For optional capabilities, add `fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> { None }` methods on the base trait, or `as_any()` + downcast (PORTING rule) |
| **Decorators / wrappers with `Unwrap`** | Tools: `named.go` (`WithName`/`Unwrap`), `startable.go` (lazy start/stop, backoff in `startable_backoff.go`), `merge.go`, `deferrals.go`, `disposal.go`, `pkg/tools/toon` (TOON output), `pkg/tools/codemode`, `tools/builtin/deferred`. Providers: `instrument.go` (`instrumentProvider`/`unwrapProvider`, OTel `tracedChat`), `rulebased/` router, `clone.go`, `context_window.go` | Wrapper structs that own `Arc<dyn ToolSet>` / `Arc<dyn Provider>`, implement the same trait and expose `fn unwrap(&self) -> Option<&Arc<dyn ToolSet>>`. Keep the unwrap chain, because tests walk it |
| **Transport middleware (`func(http.RoundTripper) http.RoundTripper`)** | `pkg/httpclient` (headers/UA/proxy), `pkg/desktop/transport` (route via Docker Desktop socket), `pkg/fake/proxy.go` `RecordingTransport`/`ReplayTransport`, `pkg/upstream` (propagate incoming headers via ctx), ChatGPT auth middleware in `pkg/model/provider/openai` | `reqwest-middleware` (`Middleware` trait) or a `tower::Layer` over the HTTP client. Per-conversation values (session ID, upstream headers) go in request extensions, never in the client |
| **`context.Context` values** (session ID, upstream headers, credential-presence flags such as `environment.credentialPresenceOnly(ctx)`) | `pkg/upstream`, `pkg/environment/chatgpt.go`, `pkg/telemetry/context.go` | `CancellationToken` + explicit `Ctx` struct argument, or `tokio::task_local!` where the value must cross trait boundaries without changing signatures (record as a deviation) |
| **Typed event stream + registry of event types** | `pkg/runtime/event.go` (≈44 event structs); `pkg/runtime/event_registry.go` (`eventTypes` map: wire `"type"` discriminator → struct, used by remote decode + TS SDK gen); `pkg/runtime/event_sink.go` (`EventSink`, `channelSink`, `nonBlocking`, `boundedChannelSink`); `pkg/runtime/eventmerge` (delta coalescing); `pkg/app/subscriber.go` | `#[derive(Serialize, Deserialize)] #[serde(tag = "type")] enum Event { #[serde(rename = "agent_choice")] AgentChoice(..), … }`. `EventSink` trait with mpsc bounded / `try_send` non-blocking impls. The registry becomes the enum itself; add a test that asserts the variant list matches the Go map |
| **Versioned config with upgrade chain** | `pkg/config/v0…v15/parse.go` `Register(parsers, upgraders)`; `pkg/config/latest/parse.go`; `pkg/config/legacy/register.go`; lint cops `lint/config_version_*.go`, `config_versions_registered.go`, `config_latest_tag_consistency.go`; skill `bump-config-version` | One module per version (`config::v0 … config::v15`, `config::latest`), frozen. `fn upgrade(prev: vN_1::Config) -> vN::Config` chain. Parsers keyed by `version` string. Port the lint cops as unit tests (every version registered, latest tag consistent) |
| **Lifecycle / startable toolsets** | `pkg/tools/startable.go` (36k: start once, restart with backoff, status), `pkg/tools/start_coordinator.go`, `pkg/tools/lifecycle` (policy from `latest.LifecycleConfig`), `pkg/tools/status.go` | `StartableToolSet` wrapper using `tokio::sync::OnceCell`/`Mutex<State>` + `backoff` from `support` |
| **Store interface + multiple backends** | `pkg/session/store.go` (`Store`) + `session/sqlitestore`; migrations in `session/migrations.go`. `pkg/memory/database` + `inmemory` (wasm) + `sqlite`. `pkg/a2a/a2astore` | Trait `Store` + `SqliteStore` (rusqlite + the same SQL migrations, copied) + in-memory impl for tests/wasm |
| **Contracts / `types` sub-packages to break import cycles** | `pkg/model/provider/contracts`, `pkg/hooks/events`, `pkg/tools/builtin/*/types`, `pkg/tools/builtin/fetch/types`, `pkg/tools/builtin/filesystem/types`, `pkg/config/types` | Keep them as separate modules. They are also why the crate split in §1 works |
| **Error classification / sentinel errors** | `pkg/modelerrors` (retryable, context-overflow, rate-limit classification), `pkg/sqliteutil` (`IsTransientError`), `chatgpt.ErrNotLoggedIn`, `pkg/environment/errors.go` | `thiserror` enums with the same messages. `is_retryable(&Error)` helpers. `errors.Is` becomes `matches!` / `downcast_ref` |
| **Memoize / singleflight / caches** | `pkg/memoize`, `pkg/lrucache`, `pkg/cache` (response cache), singleflight in `hubauth/token.go`, `runtime/model_context.go`, `modelcatalog/discovery_cache.go`, `toolinstall/resolver.go`, `skills/github.go` | `tokio::sync::OnceCell`, `moka`/`lru`, `async-singleflight` |
| **Atomic file writes + per-user paths** | `pkg/atomicfile`, `pkg/paths` (overridable dirs; lint cop `state_path_via_paths_package`) | `tempfile::NamedTempFile::persist`; `paths` module with test overrides |
| **Elm architecture TUI (Model/Update/View, `tea.Cmd`)** | `pkg/tui/**` (bubbletea v2, lipgloss v2); lint cops `tui_view_purity.go`, `tui_key_bindings.go`, `tui_animation_duration.go` | ratatui + crossterm with an explicit `Msg` enum, `update(&mut self, Msg) -> Vec<Cmd>` and a pure `view(&self, &mut Frame)`. Keep the components/dialog/page split |
| **Build tags for platform/feature variants** | 191 files with `//go:build`: `!js` (29), `js && wasm` (23), `windows`/`!windows`/`unix`, `docker_agent_no_openai`, `docker_agent_no_hook_templates`, `docker_agent_no_js_expansion`, `docker_agent_wasm_small`, `docker_agent_wasm_rag`; `_off.go` stubs (`hooks/model_prompt_off.go`, `js/expand_off.go`) | `#[cfg(target_family = "wasm")]`, `#[cfg(windows)]`, Cargo features with the same names minus the prefix (`no_js_expansion` becomes `default = ["js-expansion"]`) |
| **JS/expression evaluation in config** | `pkg/js` (goja `${…}`), `pkg/runtime/jscommands`, `pkg/tools/codemode`, `expr-lang` (toolinstall) | `rquickjs` behind feature `js-expansion`; `evalexpr` |

---

## 5. Test infrastructure and how to reproduce it in Rust

| Go infrastructure | Scale (measured) | Rust equivalent |
|---|---|---|
| `testify/assert` + `require` | 1,590 / 1,563 test files | `assert_eq!`/`assert!` + `pretty_assertions`. `require.NoError` becomes `.unwrap()`/`?` in `-> anyhow::Result<()>` tests. Table tests use `rstest` `#[case]` (one row = one case, same names) |
| `gotest.tools/v3` (assert, golden, poll) | 18 / 5 / 1 files | `insta` for new snapshots. `golden` is handled as in the next row |
| **Golden files** (`*.golden`) | 59 files: `tui/components/mermaid` 34, `tui/dialog` 9, `tui/components/latex` 7, `app/transcript` 7, `sdk/typescript/gen` 1, `e2e/tui` 1. Update flags: `-tuitest.update` (`pkg/tui/tuitest/golden.go`), gotest.tools `-update` | Copy the `.golden` files byte-for-byte into `crates/<c>/tests/testdata/`. Add a tiny `assert_golden(path, actual)` helper in `support::testutil` with `UPDATE_GOLDEN=1`. This keeps parity checks against the Go output. Use insta only for Rust-only cases |
| **VCR cassettes** (`pkg/fake`, go-vcr v4, cassette `version: 2` YAML, SSE bodies stored verbatim) | 47 cassettes: `e2e/testdata/cassettes` 26 (+7 in `TestDebug_Title/`), `e2e/tui/testdata/cassettes` 14. `DefaultMatcher` canonicalizes request bodies (evaluator bodies too). `RemoveHeadersHook` strips auth. `WithSimulateStream`/`WithStreamChunkDelay` replay SSE in chunks | Port `pkg/fake` as `app::fake` (or `support::fake`): an axum server on `127.0.0.1:0` that deserializes the same YAML (`serde_yaml_ng`), matches method + URL + canonical JSON body, and streams the stored body in chunks with an optional delay. A record mode forwards with reqwest. **Reuse the cassette files unchanged** for wire-level parity. Point providers at it with `--models-gateway <url>`, as `e2e/helpers_test.go` does |
| **In-process e2e harness** | `e2e/` 14 test files / 50 funcs. `runCLI` (`e2e/helpers_test.go`) calls `root.Execute(ctx, stdin, stdout, stderr, args…)` with a temp `.env` (dummy keys), `--models-gateway` → recording proxy, `--session-db` temp | Expose `ruagent_cli::execute(args, stdin, stdout, stderr) -> Result<()>` as a lib fn. Tests in `crates/cli/tests/e2e_*.rs` using `tempfile`. Same test names. `e2e/binary` becomes `assert_cmd` |
| **TUI black-box driver** | `pkg/tui/tuitest` (driver, keys, mouse, clipboard, golden frames, matchers), `e2e/tui` 8 files / 20 funcs | `tui::tuitest::Driver` over ratatui `TestBackend` with the same method names (`Type`, `Press`, `AssertGolden`, …). Frames are compared as text grids |
| **Scripted provider servers** | `pkg/model/provider/anthropic/anthropictest` (scripted Messages SSE, billing, recovery, sticky) | `wiremock` responders that emit SSE, or a small axum server in `model::provider::anthropic::anthropictest` behind feature `test-util` |
| **Fakes/mocks in tests** | `mockProvider`(6) `mockStream`(5) `fakeRuntime`(5) `stubToolSet`(3) `mockToolSet`(3) `mockRuntime`(3), `mockCatalogStore`, `stubStore`, `stubModelStore`, `stubMCPProvider`… | `core::testing` module (feature `test-util`): `MockProvider` (scripted `Vec<StreamChunk>`), `MockStream`, `StubToolSet`, `FakeRuntime`. Use `mockall` only where Go uses `testify/mock` (1 file) |
| **`net/http/httptest`** | 211 test files | Client side: `wiremock`. Server side: axum `Router` + `tower::ServiceExt::oneshot`, or a bound `TcpListener` on port 0 |
| **`testing/synctest`** (virtual time, deterministic goroutines) | 147 test files (runtime 24, acp 20, app 9, tui 8, server 7, tools 6, …) | `#[tokio::test(start_paused = true)]` + `tokio::time::advance`. This only covers tokio timers, so code must use `tokio::time`, not `std::thread::sleep` / `Instant::now()`. Inject a clock (`runtime/clock_test.go` shows Go does too) |
| **`testdata/` fixtures** | 23 dirs: `cmd/root`, `e2e`, `e2e/tui`, `pkg/{a2a,agui,app/transcript,chatserver,codingharness,config,evaluation,jsonpatch,mcp,model/provider/dmr,sandbox,server,teamloader}`, `pkg/tui/{components/latex,components/markdown,components/mermaid,dialog,styles}`, `sdk/typescript/gen` | Copy into `crates/<c>/tests/testdata/…` with the same relative paths. Load with `env!("CARGO_MANIFEST_DIR")` |
| **Env isolation** | `.env.test` blanks every provider key. `pkg/testutil` isolates `paths` dirs. `environment.Provider` is injected | Pass an explicit `environment::Provider` (in-memory map) everywhere. Never read `std::env` in tests. `paths::set_*_dir` overrides per test via `tempfile`. Use `temp-env` only as a last resort (tests run in parallel) |
| **Gated live / feature-tag tests** | `CHECK_MODELS_DEV_LIVE`, `CHECK_MODELS_SNAPSHOT_FRESHNESS`, `testutil/geminiintegration`. Tag-specific runs in `Taskfile.yml:203-204` (`-tags docker_agent_no_hook_templates`, `docker_agent_no_js_expansion`), wasm tests `:241-242` | `#[ignore]` + env check. CI matrix `cargo test --no-default-features --features …` that mirrors each tag run |
| **Race / shuffle** | `go test -race -shuffle=on ./...` (`Taskfile.yml:210`) | Rust ownership covers most data races. Use `loom` only for `support::concurrent`. Run multi-thread tokio tests (`flavor = "multi_thread"`) for elicitation/compaction concurrency tests |
| **Architecture lint cops** (`lint/`, rubocop-go, 25 test files) | Go-specific cops (channel direction, goroutine lifetime, bounded pipes, silent limited read, otel tracer name, toolset schema registry sync, hook builtins documented/registered, config version cops) | Port as unit tests next to the code they guard: config-version cops in `config`, hook-registry-in-docs in `hooks`, toolset-schema-registry sync in `teamloader`, event-registry ↔ TS SDK in `sdk`. Go-concurrency cops are dropped (n/a in Rust). Record this in a `lint.md` ledger |

---

## 6. Dependency graph (proposed crates, transitive edges reduced)

Arrows point from dependent to dependency. Generated from the Go import graph with the §1 mapping, then transitively reduced. Tarjan SCC finds no cycles.

```mermaid
flowchart BT
  core["core (W1)"]
  config["config (W1)"]
  model["model (W1)"]
  tools["tools (W1)"]
  mcp["mcp (W1)"]
  runtime["runtime (W1)"]
  teamloader["teamloader (W1)"]
  cli["cli (W1)"]
  support["support (W2)"]
  platform["platform (W2)"]
  configload["configload (W2)"]
  hooks["hooks (W2)"]
  memory["memory (W2)"]
  rag["rag (W3)"]
  sandbox["sandbox (W3)"]
  eval["eval (W3)"]
  server["server (W4)"]
  a2a["a2a (W4)"]
  acp["acp (W4)"]
  agui["agui (W4)"]
  ahp["ahp (W4)"]
  app["app (W5)"]
  tui["tui (W6)"]
  board["board (W6)"]
  wasm["wasm (W7)"]
  sdk["sdk (W7)"]
  lint["lint (W7)"]
  xtask["xtask (W7)"]
  examples["examples (W7)"]
  core --> config
  config --> support
  model --> platform
  tools --> configload
  tools --> hooks
  tools --> memory
  mcp --> tools
  runtime --> tools
  teamloader --> mcp
  teamloader --> rag
  teamloader --> runtime
  cli --> a2a
  cli --> acp
  cli --> agui
  cli --> ahp
  cli --> board
  cli --> sandbox
  cli --> server
  platform --> core
  configload --> model
  hooks --> model
  memory --> platform
  rag --> configload
  sandbox --> configload
  eval --> runtime
  server --> teamloader
  a2a --> teamloader
  acp --> teamloader
  agui --> teamloader
  ahp --> teamloader
  app --> mcp
  app --> runtime
  tui --> app
  tui --> eval
  board --> tui
  sdk --> server
  examples --> teamloader
  examples --> tui
```

Topological levels (from the script): 0 `support` · 1 `config` · 2 `core` · 3 `platform` · 4 `model`, `memory` · 5 `configload`, `hooks` · 6 `tools`, `rag`, `sandbox` · 7 `mcp`, `runtime` · 8 `teamloader`, `app`, `eval` · 9 `server`, `a2a`, `acp`, `agui`, `ahp`, `tui` · 10 `board`, `sdk`, `examples` · 11 `cli`.

---

## 7. Recommended agent split for waves 2+

Sizes are Go LOC / test funcs from §2. A rough cap is about 15–20k LOC per agent per wave, because tests are mandatory.

| Wave | Agent | Crate(s) / packages | Go LOC | Test funcs | Notes |
|---|---|---|--:|--:|---|
| **2 (start now; unblocks W1)** | `ru-support` | `support`: all 40 leaf packages | 10.7k | 357 | Do `atomicfile`, `concurrent`, `paths`, `path`, `shellpath`, `safety`, `effort`, `modelerrors`, `sqliteutil`, `version`, `backoff` first, since W1 needs them. Then fuzzy (port fzf V2 or use `nucleo-matcher`; record the deviation), mermaid, markdowntransform |
| 2 | `ru-platform` | `platform` part A: `desktop/**`, `hubauth`, `httpclient`, `chatgpt`, `environment`, `userconfig`, `useragent`, `telemetry/**`, `modelsdev/**`, `gateway`, `cache`, `evaluator` | 12.8k | 446 | Needs coordinator sign-off for moving `httpclient`/`environment`/`modelsdev` out of the W1 owners' crates (§1.4). Otherwise `ru-config`/`ru-model` keep them and implement the `TokenSource` inversion |
| 2 | `ru-skills` | `platform` part B: `skills`, `promptfiles`, `toolinstall`, `snapshot`, `worktree`, `workspacemedia`, `js`, `upstream`, `content`, `remote`, `protect` | 9.0k | 392 | `js` → `rquickjs` behind feature. `snapshot`/`worktree` → `gix` or shell out to `git` (match Go behaviour) |
| 2 | `ru-config` (existing) | `configload` (`pkg/config` root, `sources`, `ocisource`, `oci`) | 5.3k | 455 | Same owner, new crate dir |
| 2 | `ru-runtime` (existing) | `hooks` (`pkg/hooks`, `hooks/builtins`) | 5.6k | 281 | Same owner, new crate dir under `tools` |
| 3 | `ru-rag` | `rag` (all `pkg/rag/**` + `tools/builtin/rag`) + `memory` | 7.9k | 164 | rusqlite, `tree-sitter` + grammars for `rag/treesitter`, BM25 hand-ported |
| 3 | `ru-eval` | `eval` (`pkg/evaluation`) + `sandbox` (`pkg/sandbox`, `sandbox/kit`) | 6.1k | 240 | Sandbox drives the Docker CLI; mock the process runner in tests |
| 4 | `ru-server` | `server`: `pkg/api`, `pkg/server`, `pkg/chatserver`, `pkg/runtime/remote`, `pkg/runtime/wire`, `pkg/mcp` (serve) | 9.8k | 423 | axum + SSE. The remote runtime must decode the event enum (§4) |
| 4 | `ru-proto` | `a2a` (`pkg/a2a/**`) + `acp` (`pkg/acp`) | 9.0k | 469 | ACP → `agent-client-protocol` crate. Hand-roll A2A JSON-RPC types if no maintained crate exists (check before porting) |
| 4 | `ru-proto2` | `agui` + `ahp` (`pkg/ahphost/**`) | 12.8k | 290 | AG-UI = SSE + JSON Patch (`support::jsonpatch`). AHP = JSON-RPC over WebSocket (`tokio-tungstenite`) |
| 5 | `ru-app` | `app` (`pkg/app/**`, `pkg/cli`, `tui/messages`, `programstatus`, `programresume`, `fake`, `recording`, `replay`, `runregistry`, `selfupdate`) | 8.6k | 267 | Port `fake` **early**: `ru-cli` needs it for e2e in W1. Consider pulling `fake` into W2 under `ru-support` |
| 6 | `ru-tui-core` | `tui`: `styles`, `core/**`, `animation/**`, `internal/**`, `image`, `components/{markdown,mermaid,latex,scrollview,scrollbar,spinner,statusbar,notification,tabbar,tab,contextbar,completion}`, `types`, `input`, `streamcontent`, `tuitest`, `banner`, `recorder` | 18.7k | 502 | ratatui + crossterm + pulldown-cmark + syntect. Do `tuitest` + golden helper first |
| 6 | `ru-tui-chat` | `tui`: `components/{messages,message,editor/**,sidebar,reasoningblock,workblock,transcript,toolcommon,toolconfirm,tool/**,tour}`, `page/chat`, `service/**`, `commands/**`, root `pkg/tui` | 36.5k | 1,405 | Biggest single unit; may need a second agent split at `page/chat` + root |
| 6 | `ru-tui-dialog` | `tui/dialog/**`, `tui/elicitform`, `pkg/leantui/**`, `pkg/board/**` | 28.6k | 803 | `board` depends on tui primitives only |
| 7 | `ru-tooling` | `cmd/wasm` + `scripts/wasm*` (wasm32 target), `sdk/typescript/gen` (TS types from Rust types: `ts-rs`/`schemars`), `lint` → arch tests, `examples/**` → `examples/` binaries, `scripts/gotestreport` → `xtask` | 13.1k (11.1k + 2.0k `cmd/wasm`) | 136 + `cmd/wasm` tests | Low priority. The SDK gen must emit the same TS schema as the Go generator (golden in `sdk/typescript/gen/testdata`) |

**Coordinator decisions requested:**

1. Approve the crate moves in §1. They are mandatory for Cargo, since without them the wave-1 crates cannot compile against each other.
2. Choose re-home vs `TokenSource` inversion for `environment → chatgpt`.
3. Add the wave-2 crates to the root `Cargo.toml`: `support`, `platform`, `configload`, `hooks`, `memory`.
4. Decide whether to pull `pkg/fake` into wave 2 so `ru-cli` can run the e2e cassettes.

---

### How to regenerate

The scripts live in this session's scratchpad (`stats.py`, `map3.py`, `gen.py`). Steps: run `go list -json ./...` in `docker-agent/`, then `stats.py` (LOC/tests/imports), then `map3.py` (crate mapping + Tarjan SCC + levels), then `gen.py` (tables, summary, mermaid). Re-run them when docker-agent moves, and copy them into `ruagent/scripts/inventory/` if the coordinator wants them in the repo.
