# ruagent

**ruagent** is a Rust port of [docker-agent](https://github.com/docker/docker-agent), Docker's multi-agent runtime. In docker-agent you describe a *team* of AI agents in a YAML file: their models, instructions, tools, sub-agents and hooks. The runtime then loads that file, connects to the model providers, and runs the agents.

The port aims for **fidelity, not a redesign**. It keeps docker-agent's package boundaries, interfaces, config format and wire formats, and translates Go idioms into idiomatic Rust. Wherever Rust forces a difference (ownership, no `nil`, no cyclic crates), the difference is written down with its reason in that crate's port notes.

> **Status: work in progress.** Large parts of the library are ported and tested, but **you cannot run an agent end to end yet**: `ruagent run --exec` stops with `not implemented yet`. See [Project status](#project-status).

---

## Contents

- [Project status](#project-status)
- [Requirements](#requirements)
- [Getting started](#getting-started)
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
- **Docker** (optional), only for the containerized test environment in `docker/`.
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

### Containerized test environment

`docker/run-tests.sh` runs the tests inside Docker, with `cargo-nextest`, and writes reports to `reports/`:

| Target | What it does |
|---|---|
| `unit [crate…]` | nextest for the workspace or the given crates; JUnit report in `reports/junit-unit.xml` |
| `quick` | unit tests only for crates changed since the last quick run, plus the integration tests |
| `matrix [crate…]` | fmt, clippy and nextest per crate; summary in `reports/STATUS.md` |
| `lint` | `cargo fmt --check` and clippy with `-D warnings` |
| `doc` / `e2e` / `cov` | doctests / CLI end-to-end tests / coverage with `llvm-cov` |
| `go-ref <pkg> [label]` | runs the **Go** reference tests offline, for comparison |
| `all` | lint, unit, doc and e2e |

```bash
docker/run-tests.sh unit ruagent-config
docker/run-tests.sh matrix
```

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
