# ruagent

**ruagent** is a Rust port of [docker-agent](https://github.com/docker/docker-agent), Docker's multi-agent runtime. In docker-agent you describe a *team* of AI agents in a YAML file: their models, instructions, tools, sub-agents and hooks. The runtime then loads that file, connects to the model providers, and runs the agents.

The port aims for **fidelity, not a redesign**. It keeps docker-agent's package boundaries, interfaces, config format and wire formats, and translates Go idioms into idiomatic Rust. Wherever Rust forces a difference (ownership, no `nil`, no cyclic crates), the difference is written down with its reason in that crate's port notes.

> **Status: work in progress.** Large parts of the library are ported and tested, but **you cannot run an agent end to end yet**: `ruagent run --exec` stops with `not implemented yet`. See [Project status](#project-status).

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

The reference implementation has about 359,000 lines of Go (not counting tests) in 110 top-level packages under `pkg/`. ruagent mirrors it as a Cargo workspace of 27 crates. Each crate is pushed to `main` in small slices, and a slice lands only after its tests pass.

**What works today**

- The config schema in every version (`v0` up to `latest`), with loading, validation and auto-configuration of models.
- Model provider clients and their request/stream handling: OpenAI (Chat Completions and Responses), Anthropic (including on Vertex AI), Amazon Bedrock, Docker Model Runner, Google Gemini and Vertex AI Model Garden, plus rule-based routing between models.
- The building blocks of the agent runtime: sessions and the session store, compaction, title generation, the tool-approval flow, and agent and team construction.
- Built-in toolsets and MCP client toolsets, including OAuth.
- Protocol servers: A2A, ACP, AG-UI and the HTTP API, most of them partially.
- A large part of the terminal UI: styles, markdown, LaTeX and Mermaid rendering, and tool views.
- The `ruagent` binary, with its full command tree. Commands that inspect or change configuration work.

**What does not work yet**

- Running an agent: `ruagent run --exec` and the interactive TUI. The runtime pieces exist, but the end-to-end run loop is not wired together yet.
- `ruagent models` and `ruagent doctor`, which wait on the model catalog and credential checks.
- Some providers and features are still partial. The [porting notes](#documentation-map) for each crate list exactly which Go files and tests are still pending.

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

To work on the port against the Go reference, put both repositories side by side:

```text
research_agent/
├── docker-agent/   # Go reference (read-only)
└── ruagent/        # this repository
```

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

> Running agents is not ported yet, so `run` currently stops with `not implemented yet`. The Docker setup is ready for when it lands.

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

Examples that work today:

```bash
ruagent version            # print version and commit
ruagent toolsets           # list the built-in toolset types
ruagent alias list         # manage agent aliases
ruagent sandbox list       # show the sandbox allowlist
ruagent completion zsh     # shell completion script
```

`ruagent models` and `ruagent doctor` exist but report `not implemented yet`.

`ruagent run` already validates its flags and the agent file, but it then stops with:

```text
Error: run --exec: not implemented yet (agent execution requires ruagent-runtime)
```

`ruagent serve <api|a2a|acp|ag-ui|ahp|chat|mcp>` parses its flags and runs its safety checks (loopback binding, authentication), but the servers are not fully wired to a running agent yet.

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

Every crate has its own unit tests next to the code. The project rule is that every relevant Go test in the matching docker-agent package is ported **one to one**, with the same scenarios and the same expected values. Rust tests are added on top for edge cases Go does not cover: empty input, malformed JSON or YAML, unicode, cancellation, timeouts, concurrent access and error paths.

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

The protocol, server and UI crates (`rag`, `eval`, `sandbox`, `server`, `serve`, `a2a`, `acp`, `tui`, `leantui`, `board`) sit on top of this chain.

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

Inside a crate, each Go package becomes its own Rust module, usually with the same name.

---

## How the port is done

- **Read the Go first.** Every feature starts from the matching docker-agent code, and the Rust code cites the Go file it was ported from.
- **Same design.** Interfaces become traits, packages become modules, and config and wire formats stay byte-compatible. Behaviour that belongs to a single conversation goes in request middleware, not in client construction, as in docker-agent.
- **Versioned config.** The config schema is versioned. New features go only into the latest version, older versions are frozen, and every new config feature gets a schema update and an example.
- **Deviations are recorded.** When Rust forces a different shape, the reason is written under "Deviations" in `docs/port/<crate>.md`.
- **Test ledgers.** Each crate's port notes keep a ledger that maps every Go test to its Rust test and a status: ported, adapted, or skipped with a reason.
- **Small commits.** Work lands in small slices (one module plus its tests) with [Conventional Commits](https://www.conventionalcommits.org/) messages such as `feat(model): …` or `test(platform): …`.

---

## Documentation map

| Document | Contents |
|---|---|
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | How the system fits together: config loading, provider clients, the agent loop, toolsets, servers |
| [`PORTING.md`](PORTING.md) | Porting rules, crate ownership and testing requirements |
| [`docs/port/INVENTORY.md`](docs/port/INVENTORY.md) | Inventory of docker-agent packages and their dependencies |
| [`docs/port/WAVES.md`](docs/port/WAVES.md) | The order in which crates are ported |
| `docs/port/<crate>.md` | Per-crate notes: what is ported, deviations, test ledger, pending work |
| [`docs/port/briefs/`](docs/port/briefs/) | Working rules for the agents doing the port: git protocol, member brief |
| [`AGENTS.md`](AGENTS.md) | Guidelines for AI coding agents working in this repository |
| [`agent-schema.json`](agent-schema.json) | JSON schema of the agent YAML format |

---

## Contributing

1. Pick a Go file or package that is still pending in its crate's `docs/port/<crate>.md`.
2. Read the Go code and its `_test.go` files in `../docker-agent`. Never modify the Go repository.
3. Port the code, then port its tests one to one and add edge-case tests.
4. Before you commit, make sure that:
   - `cargo test -p <crate>` passes
   - `cargo clippy -p <crate> --all-targets -- -D warnings` is clean
   - the test ledger in `docs/port/<crate>.md` is updated
5. Commit only the files you changed, with a Conventional Commits message.

Never commit secrets or local configuration: `.env`, `opencode.json`, `.mcp.json`, `target*/` and `.wt/` are local-only.

---

## License

Apache-2.0, the same license as docker-agent (declared in the workspace `Cargo.toml`).
