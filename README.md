# ruagent

**ruagent** is a Rust port of [docker-agent](https://github.com/docker/docker-agent), Docker's multi-agent runtime. In docker-agent you describe a *team* of AI agents in a YAML file: their models, instructions, tools, sub-agents and hooks. The runtime then loads that file, connects to the model providers, and runs the agents.

The port aims for **fidelity, not a redesign**. It keeps docker-agent's package boundaries, interfaces, config format and wire formats, and translates Go idioms into idiomatic Rust. Wherever Rust forces a difference (ownership, no `nil`, no cyclic crates), the difference is written down with its reason in that crate's port notes.

> **Status: feature-complete.** All docker-agent features are ported; 11,338 tests pass. See [Project status](#project-status).

---

## Contents

- [Project status](#project-status)
- [Requirements](#requirements)
- [Getting started](#getting-started)
- [Running in Docker](#running-in-docker)
- [The `ruagent` command](#the-ruagent-command)
- [Testing](#testing)
- [Workspace layout](#workspace-layout)
- [How the port is done](#how-the-port-is-done)
- [Documentation map](#documentation-map)
- [Contributing](#contributing)
- [License](#license)

---

## Project status

The port is **feature-complete**. The Go source of docker-agent (about 359,000 lines in 110 top-level packages under `pkg/`, plus `cmd/`, `lint/`, `scripts/` and `sdk/`) is mirrored as a Cargo workspace of 31 crates with about 842,000 lines of Rust, tests included.

- **Logic:** 32 of 33 tracked areas have migrated 100% of their applicable Go functions. `runtime` is at 96.4%, and every function it still lacks is either blocked or not applicable to Rust by design. Each area records its number on the `LOGIC:` line at the top of `docs/port/<crate>.md`, together with the items left out and why.
- **Tests:** 11,338 tests pass, 0 fail, 9 are ignored (`cargo test --workspace` on `main`). `cargo check --workspace --all-targets` is clean.
- **Behaviour:** config and wire formats (YAML/JSON config, HTTP API, SSE events, JSON-RPC for ACP/A2A/MCP, on-disk session data) stay compatible with docker-agent.

### Logic migrated per crate

| Crate | Logic | Rust tests | Notes |
|---|--:|--:|---|
| `support`, `core`, `config`, `configload`, `hooks`, `memory` | 100% | 1,539 | `config` collapses the frozen `v2`–`v15` validators into `latest`, as Go does on load |
| `platform`, `platform-ext`, `fake` | 100% | 839 | Includes `desktop`, `telemetry/genai`, `js`, `protect`, `skills`, `toolinstall` |
| `model` | 100% | 1,093 | OpenAI, Anthropic (+ Vertex, federation), Bedrock, DMR, Gemini, Vertex AI, rule-based router |
| `tools`, `mcp`, `rag` | 100% | 1,717 | All built-in toolsets, MCP client toolsets with OAuth, RAG |
| `runtime` | 96.4% | 963 | Remaining 55 functions are blocked or N/A by design (listed in `docs/port/runtime.md`) |
| `teamloader`, `eval`, `sandbox` | 100% | 636 | Coding-harness drivers, evaluator judge, sandbox kits |
| `server`, `serve`, `a2a`, `acp` | 100% | 1,271 | HTTP API, remote runtime, AG-UI, AHP, chat server, MCP server, A2A, ACP |
| `app`, `tui`, `leantui`, `board` | 100% | 2,475 | Interactive TUI, lean TUI, Kanban board |
| `cli` | 100% | 586 | Full `ruagent` command tree |
| `wasm`, `sdk-gen`, `xtask`, `examples` | 100% | 141 | Browser build, TypeScript SDK generator, repo lints and scripts, library examples |

**Known gaps by design** (details in each crate's port notes):

- The `ruagent serve ag-ui|ahp|chat` servers accept TCP addresses only; `unix://` addresses are refused.
- Windows-only process-group tests need a Windows runner and are skipped on other hosts.
- Go-toolchain-only scripts (`wasmpack`, `wasmsmall`) and Go-specific lint cops are recorded as N/A.
- The `wasm` crate builds for `wasm32-unknown-unknown` with default features off; features that need processes, SQLite or file watching are native-only.

---

## Requirements

- **Rust 1.80 or newer.** The workspace declares `rust-version = "1.80"`; it is developed with Rust 1.95.
- **A C compiler.** SQLite is built from source through `rusqlite`'s `bundled` feature, so no system SQLite is needed.
- **Docker with Compose v2** (optional), only for the containerized test environment in `docker/` (see [Docker Compose test environment](#docker-compose-test-environment)).
- **The docker-agent source** (optional), only if you want to compare against or port from the Go reference. Check it out next to this repository as `../docker-agent`.

---

## Getting started

```bash
git clone https://github.com/2dotd/ruagent.git
cd ruagent

# Build every crate
cargo build --workspace

# Build and try the CLI
cargo run -p ruagent-cli -- --help
cargo run -p ruagent-cli -- version
cargo run -p ruagent-cli -- toolsets
```

The binary is called `ruagent` and is built at `target/debug/ruagent`.

---

## Running in Docker

You only need one agent config file. [`compose.yaml`](compose.yaml) mounts it into the container and runs it; the image is built once from the [`Dockerfile`](Dockerfile), because ruagent has no published image yet.

```bash
cp examples/custom-provider.yaml agent.yaml    # your config (git-ignored)
echo 'MY_GATEWAY_API_KEY=...' > .env           # keys named by token_key in the config

docker compose run --rm ruagent                # build on first use, then run ./agent.yaml
AGENT=./my-team.yaml docker compose run --rm ruagent   # another config file
docker compose run --rm ruagent version        # any other ruagent command
```

- The config is mounted read-only at `/agent.yaml`; `./workspace` (or `WORKSPACE=/path`) is mounted at `/work` for the files the agent may edit.
- Only the API keys listed under `environment:` in `compose.yaml` reach the container. Add one line for each `token_key` your config uses.
- Inside the container `localhost` is the container itself. To reach a model server on your machine, use `base_url: http://host.docker.internal:<port>/v1`.
- The image runs as a non-root user and includes `git` and CA certificates.

## The `ruagent` command

`ruagent` mirrors docker-agent's command line: the same command names, flags and help groups.

```text
Core Commands:
  getting-started  Learn ruagent with a hands-on interactive tour
  run              Run an agent
  setup            Interactively set up a model
  share            Share agents through OCI registries

Diagnose Commands:
  doctor           Diagnose model and credential setup
  models           List available models
  toolsets         List built-in toolset types

Advanced Commands:
  alias            Manage aliases
  board            Orchestrate agents on a Kanban board
  debug            Debug tools
  eval             Run evaluations for an agent
  new              Create a new agent configuration
  plans            Manage shared plans
  sandbox          Manage docker-agent sandbox settings
  serve            Start an agent as a server
  sessions         Inspect recorded sessions

Additional Commands:
  version          Print the version information
  completion       Generate the autocompletion script for the specified shell
```

Every command is implemented. Some examples:

```bash
ruagent version            # print version and commit
ruagent toolsets           # list the built-in toolset types
ruagent models             # list the models available with your credentials
ruagent doctor             # check user config and provider credentials
ruagent alias list         # manage agent aliases
ruagent sessions diff a b   # compare two recorded sessions
ruagent new                # create a new agent configuration
ruagent eval agent.yaml ./evals   # run evaluations
ruagent board              # Kanban board that runs agents in tmux worktrees
ruagent completion zsh     # shell completion script
```

`ruagent run` runs an agent file:

```bash
ruagent run agent.yaml "Write a haiku about Rust"   # one message, then exit
echo "Hello" | ruagent run agent.yaml -              # message from stdin
ruagent run agent.yaml                               # interactive TUI
ruagent run agent.yaml --lean                        # minimal terminal UI
ruagent run --exec agent.yaml "Hi"                   # no TUI, print and exit
ruagent run agent.yaml --session <id>                # resume a recorded session
ruagent run agent.yaml --remote <url>                # use a remote runtime
ruagent run agent.yaml --sandbox                     # run inside a sandbox
ruagent run agent.yaml --record                      # record model traffic for replay
```

The TUI starts when stdout is a terminal; otherwise `run` falls back to plain output.

`ruagent serve` starts an agent as a server:

| Command | Protocol |
|---|---|
| `ruagent serve api` | docker-agent HTTP API (sessions, runs, SSE events) |
| `ruagent serve a2a` | Agent-to-Agent protocol |
| `ruagent serve acp` | Agent Client Protocol (for editors) |
| `ruagent serve ag-ui` | AG-UI protocol |
| `ruagent serve ahp` | Agent Host Protocol |
| `ruagent serve chat` | OpenAI-compatible chat completions |
| `ruagent serve mcp` | Model Context Protocol server |

Every server applies the same safety policy as docker-agent: loopback binding by default, authentication for non-loopback listeners, and tool-approval rules.

Agent configuration files use the same YAML format as docker-agent. The schema is in [`agent-schema.json`](agent-schema.json), and docker-agent's `examples/` directory has many sample teams. A minimal agent:

```yaml
agents:
  root:
    model: openai/gpt-4o
    instruction: You are a helpful assistant.
```

### Custom providers

To use your own endpoint (an OpenAI-compatible gateway or proxy, a self-hosted server such as vLLM, LM Studio or llama.cpp, or a native provider with your own defaults), define it under `providers:` and point models at it:

```yaml
providers:
  my_gateway:
    base_url: https://llm.example.com/v1     # required for OpenAI-compatible APIs
    token_key: MY_GATEWAY_API_KEY            # name of the env var that holds the key
    api_type: openai_chatcompletions         # or openai_responses
    temperature: 0.2                         # defaults shared by every model below
    max_tokens: 8192

  local:
    base_url: http://localhost:8000/v1       # no token_key: no API key is sent

  my_anthropic:
    provider: anthropic                      # native provider type (default: openai)
    token_key: MY_ANTHROPIC_KEY
    thinking_budget: high

models:
  coder:
    provider: my_gateway                     # inherits all my_gateway defaults
    model: qwen3-coder
  reviewer:
    provider: my_anthropic
    model: claude-sonnet-5
    thinking_budget: low                     # model settings override provider defaults

agents:
  root:
    model: coder
    instruction: You are a senior developer.
    sub_agents: [reviewer]
  reviewer:
    model: reviewer
    instruction: You review code for bugs.
  helper:
    model: local/llama-3.3-8b-instruct       # shorthand: <provider>/<model>
    instruction: You answer short questions concisely.
```

| Provider field | Meaning |
|---|---|
| `provider` | Underlying type: `openai` (default), `anthropic`, `google`, `amazon-bedrock`, `dmr`, … |
| `base_url` | API endpoint. Required for OpenAI-compatible providers, optional for native ones |
| `token_key` | Name of the environment variable that holds the API key. Never put the key itself in the file |
| `api_type` | `openai_chatcompletions` or `openai_responses`; chosen from the model name when omitted |
| `temperature`, `max_tokens`, `top_p`, `thinking_budget`, … | Defaults inherited by every model that uses this provider |

The complete, commented file is [`examples/custom-provider.yaml`](examples/custom-provider.yaml). It validates against `agent-schema.json`. The format is the same as docker-agent's [provider definitions](https://docs.docker.com/ai/docker-agent/providers/custom/).

---

## Testing

Every crate has its own unit tests next to the code: 11,338 tests in total. Most of them were ported from the matching docker-agent `_test.go` files with the same scenarios and expected values; the rest cover edge cases Go does not (empty input, malformed JSON or YAML, unicode, cancellation, timeouts, concurrent access, error paths).

The final phase of the port migrated the remaining Go logic code-first, without adding tests. The rule for any change is that the **existing** test suite keeps passing.

Tests never use the network or real API keys. HTTP is mocked with `wiremock`, models with fake providers, and files with temporary directories.

### Running tests locally

```bash
# One crate (the usual way while working)
cargo test -p ruagent-model

# Lints, treated as errors
cargo clippy -p ruagent-model --all-targets -- -D warnings

# The whole workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The workspace is large, so a full test run takes a while and needs several GB of disk space for `target/`. Testing one crate at a time is faster.

### Docker Compose test environment

The `docker/` directory holds a complete, containerized test environment, so you can run the whole suite on a clean Linux machine without installing Rust tools locally. Its parts:

| File | Purpose |
|---|---|
| `docker/compose.test.yaml` | The Compose project `ruagent-test`: one service per test job |
| `docker/test.Dockerfile` | Test image `ruagent-test:latest`: `rust:1.95-bookworm` plus clippy, rustfmt, `cargo-nextest`, `cargo-llvm-cov`, `jq`, `sqlite3` |
| `docker/run-tests.sh` | Wrapper that builds the image, fetches dependencies and runs a service |
| `docker/nextest.toml` | nextest `ci` profile used by the containers |
| `docker/matrix.sh`, `status.py`, `junit.sh`, `parity.py` | Per-crate matrix, `reports/STATUS.md`, JUnit merging, Go/Rust parity reports |

**Tests run without network.** Every Rust test service uses `network_mode: none`, and the image clears all provider API keys (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GOOGLE_API_KEY`, …). Only two services have network access, and only to download dependencies: `fetch` (`cargo fetch`) and `go-fetch` (`go mod download`). This proves that no test depends on a real provider or the internet.

**Mounts and caches.** The repository is mounted at `/work`. Named volumes keep the cargo registry, git checkouts and the build directory (`/cache/target`) between runs, so only the first run is slow. Reports are written to `reports/` in the repository.

#### Services

| Service | What it runs |
|---|---|
| `fetch` | Builds the image and runs `cargo fetch` (networked) |
| `unit` | `cargo nextest` for the workspace, or only the crates in `CRATE`; JUnit report in `reports/junit-<REPORT>.xml` |
| `matrix` | Per crate: fmt, clippy and nextest; summary in `reports/STATUS.md` |
| `lint` | `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` |
| `doc` | `cargo test --workspace --doc` |
| `cov` | Line coverage with `cargo llvm-cov`; `reports/lcov.info` and `reports/coverage.json` |
| `e2e` | Builds the `ruagent` binary and runs the CLI end-to-end tests against it (recorded responses, no network) |
| `go-fetch` | Downloads the docker-agent Go modules into a cache volume (networked) |
| `go-ref` | Runs the **Go** tests of one docker-agent package offline (`PKG=./pkg/config/...`) |
| `go-ref-tsv` | Turns the Go test JSON into `reports/go-ref-<LABEL>.tsv` for comparison with the Rust ledger |

Variables: `CRATE` (space-separated package names, for example `"ruagent-model ruagent-config"`), `REPORT` (report name for `unit`), `PKG` and `LABEL` (for `go-ref`).

#### Using the wrapper (recommended)

`docker/run-tests.sh` builds the image, runs `fetch`, then runs the target:

```bash
docker/run-tests.sh unit                    # whole workspace
docker/run-tests.sh unit ruagent-config     # one crate
docker/run-tests.sh quick                   # only crates changed since the last quick run
docker/run-tests.sh matrix                  # per-crate fmt/clippy/tests -> reports/STATUS.md
docker/run-tests.sh lint
docker/run-tests.sh doc
docker/run-tests.sh e2e
docker/run-tests.sh cov                     # coverage -> reports/coverage.json, lcov.info
docker/run-tests.sh go-ref ./pkg/config/... config   # Go reference tests -> reports/go-ref-config.tsv
docker/run-tests.sh all                     # lint + unit + doc + e2e
```

#### Using Docker Compose directly

```bash
cd docker
docker compose -f compose.test.yaml build fetch          # build ruagent-test:latest
docker compose -f compose.test.yaml run --rm fetch       # download crates (needs network once)

docker compose -f compose.test.yaml run --rm unit
CRATE="ruagent-model ruagent-tools" docker compose -f compose.test.yaml run --rm unit
docker compose -f compose.test.yaml run --rm lint
docker compose -f compose.test.yaml run --rm e2e

# Go reference tests (needs ../docker-agent next to this repository)
docker compose -f compose.test.yaml run --rm go-fetch
PKG=./pkg/session/... LABEL=session docker compose -f compose.test.yaml run --rm go-ref
LABEL=session docker compose -f compose.test.yaml run --rm go-ref-tsv
```

To free disk space, remove the cache volumes:

```bash
docker compose -f docker/compose.test.yaml down --volumes
```

The `go-ref` services mount `../../docker-agent` read-only from the `docker/` directory, so the Go checkout must sit next to this repository (see [Getting started](#getting-started)).

Cross-crate integration tests live in `crates/itest`.

---

## Workspace layout

Crates follow docker-agent's package dependency graph, so there are no dependency cycles. A lower crate never imports a higher one.

```text
support → core → config → platform → fake → model → platform-ext
        → configload / hooks / memory → tools → mcp → runtime
        → teamloader → app → cli
```

The protocol, server and UI crates (`rag`, `eval`, `sandbox`, `server`, `serve`, `a2a`, `acp`, `tui`, `leantui`, `board`) sit on top of this chain, and the tooling crates (`wasm`, `sdk-gen`, `xtask`, `examples`) sit on top of everything.

| Crate | Package | Ports (docker-agent) |
|---|---|---|
| `crates/support` | `ruagent-support` | Leaf utilities: `atomicfile`, `concurrent`, `paths`, `shellpath`, `fuzzy`, `sqliteutil`, `httpsec`, … |
| `crates/core` | `ruagent-core` | Shared contracts: chat messages (`pkg/chat`), tool and provider types, embedding and rerank contracts |
| `crates/config` | `ruagent-config` | The versioned config schema `pkg/config/{v0…latest}`, plus `hcl`, `httprelay` and hook event types |
| `crates/platform` | `ruagent-platform` | Environment, HTTP client, `modelsdev`, `modelinfo`, ChatGPT sign-in, `hubauth`, `useragent`, telemetry, desktop, user config |
| `crates/fake` | `ruagent-fake` | `pkg/fake` (record and replay proxy for model APIs) and `pkg/recording` |
| `crates/model` | `ruagent-model` | `pkg/model/provider/**`: OpenAI, Anthropic, Bedrock, DMR, Gemini, Vertex AI, rule-based router |
| `crates/platform-ext` | `ruagent-platform-ext` | `skills`, `content`, `gateway`, `remote`, `snapshot`, `worktree`, `protect`, … |
| `crates/configload` | `ruagent-configload` | `pkg/config` loader and validation, config sources, OCI sources, `pkg/oci` |
| `crates/hooks` | `ruagent-hooks` | `pkg/hooks` and its built-in hooks |
| `crates/memory` | `ruagent-memory` | `pkg/memory` (SQLite-backed agent memory) |
| `crates/tools` | `ruagent-tools` | `pkg/tools` and the built-in toolsets, `pkg/permissions` |
| `crates/mcp` | `ruagent-mcp` | `pkg/tools/mcp` (MCP client toolsets, OAuth) and the MCP catalog |
| `crates/rag` | `ruagent-rag` | `pkg/rag` and the RAG toolset |
| `crates/runtime` | `ruagent-runtime` | `pkg/runtime`, `pkg/session`, `pkg/agent`, `pkg/team`, `pkg/compaction`, `pkg/toolapproval`, `pkg/sessiontitle` |
| `crates/teamloader` | `ruagent-teamloader` | `pkg/teamloader`, `servesafety`, `bootstrap`, `creator` |
| `crates/eval` | `ruagent-eval` | `pkg/evaluation` |
| `crates/sandbox` | `ruagent-sandbox` | `pkg/sandbox` and `sandbox/kit` |
| `crates/server` | `ruagent-server` | `pkg/api`, `pkg/server`, `pkg/runtime/remote`, `pkg/runtime/wire` |
| `crates/serve` | `ruagent-serve` | Serve modes: AG-UI, agent host protocol, chat server, embedded chat, MCP server |
| `crates/a2a` | `ruagent-a2a` | `pkg/a2a` (Agent-to-Agent protocol) |
| `crates/acp` | `ruagent-acp` | `pkg/acp` (Agent Client Protocol) |
| `crates/app` | `ruagent-app` | `pkg/app` (application layer between runtime and UI) |
| `crates/tui` | `ruagent-tui` | `pkg/tui` (terminal UI) |
| `crates/leantui` | `ruagent-leantui` | `pkg/leantui` (minimal terminal UI) |
| `crates/board` | `ruagent-board` | `pkg/board` (Kanban board that orchestrates coding agents) |
| `crates/cli` | `ruagent-cli` | `main.go`, `cmd/root`, `pkg/cli`; builds the `ruagent` binary |
| `crates/itest` | `ruagent-itest` | Cross-crate integration tests only (no library API) |
| `crates/wasm` | `ruagent-wasm` | `cmd/wasm`: browser entry point for `wasm32-unknown-unknown` (default features off) |
| `crates/sdk-gen` | `ruagent-sdk-gen` | `sdk/typescript/gen`: generates the TypeScript SDK types and Zod schemas |
| `crates/xtask` | `xtask` | `lint/` and `scripts/*`: repo-structure lints and automation (`cargo run -p xtask`) |
| `crates/examples` | `ruagent-examples` | `examples/golibrary`, `chat`, `mcp-events`, `mcp-skills` as cargo examples |

Inside a crate, each Go package becomes its own Rust module, usually with the same name.

---

## How the port is done

- **Read the Go first.** Every feature starts from the matching docker-agent code, and the Rust code cites the Go file it was ported from.
- **Same design.** Interfaces become traits, packages become modules, and config and wire formats stay byte-compatible. Behaviour that belongs to a single conversation goes in request middleware, not in client construction, as in docker-agent.
- **Versioned config.** The config schema is versioned. New features go only into the latest version, older versions are frozen, and every new config feature gets a schema update and an example.
- **Deviations are recorded.** When Rust forces a different shape, the reason is written under "Deviations" in `docs/port/<crate>.md`.
- **Logic and test ledgers.** Each crate's port notes start with a `LOGIC:` line (migrated / total Go functions or files), list what is left out and why, and keep a ledger that maps Go tests to Rust tests.
- **Small commits.** Work lands in small slices (one module plus its tests) with [Conventional Commits](https://www.conventionalcommits.org/) messages such as `feat(model): …` or `test(platform): …`.

---

## Documentation map

| Document | Contents |
|---|---|
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | How the system fits together: config loading, provider clients, the agent loop, toolsets, servers |
| [`PORTING.md`](PORTING.md) | Porting rules, crate ownership and testing requirements |
| [`docs/port/INVENTORY.md`](docs/port/INVENTORY.md) | Inventory of docker-agent packages and their dependencies |
| [`docs/port/WAVES.md`](docs/port/WAVES.md) | The order in which crates are ported |
| `docs/port/<crate>.md` | Per-crate notes: `LOGIC:` coverage line, what is ported or left out, deviations, test ledger |
| [`docs/port/briefs/MEMBER.md`](docs/port/briefs/MEMBER.md) | Working rules for the agents doing the port |
| [`AGENTS.md`](AGENTS.md) | Guidelines for AI coding agents working in this repository |
| [`agent-schema.json`](agent-schema.json) | JSON schema of the agent YAML format |

---

## Contributing

1. Pick an item listed as left out or blocked in its crate's `docs/port/<crate>.md`, or a behaviour change in docker-agent that is not ported yet.
2. Read the Go code in `../docker-agent`. Never modify the Go repository.
3. Port the code into the matching Rust module and cite the Go file it comes from.
4. Before you commit, make sure that:
   - `cargo test -p <crate>` passes (the existing tests must keep passing)
   - `cargo clippy -p <crate> --all-targets -- -D warnings` is clean
   - the repo lints in `crates/xtask` pass (`cargo test -p xtask`)
   - the `LOGIC:` line and notes in `docs/port/<crate>.md` are updated
5. Commit only the files you changed, with a Conventional Commits message.

Never commit secrets or local configuration: `.env`, `opencode.json`, `.mcp.json`, `target*/` and `.wt/` are local-only.

---

## License

Apache-2.0, the same license as docker-agent (declared in the workspace `Cargo.toml`).
