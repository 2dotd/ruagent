# ruagent

A Rust port of [docker-agent](https://github.com/docker/docker-agent), a multi-agent runtime driven by YAML config. The port keeps docker-agent's package boundaries, design patterns, and wire/config formats, and translates Go idioms to Rust without redesigning them.

> Status: **work in progress**. Crates are pushed one at a time, in dependency order, once their tests pass. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) and [`PORTING.md`](PORTING.md).

## Build & test

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

A containerized test environment lives in `docker/` (`docker/run-tests.sh`).

## Layout

| Crate | Purpose |
|---|---|
| `crates/core` | Shared contracts: chat messages, tools, provider trait, context, errors |
| `crates/support` | Leaf utilities |
| `crates/config` | Versioned config schema (`v0…latest`) |
| `crates/platform` | Environment, HTTP client, models.dev, model info |
| `crates/model` | LLM provider clients (OpenAI, Anthropic, …) |
| `crates/configload` / `hooks` / `memory` | Config loading, hooks, memory |
| `crates/tools` / `mcp` | Built-in toolsets, MCP toolsets |
| `crates/runtime` | Agent loop, sessions, teams, compaction |
| `crates/teamloader` / `cli` | Team assembly and the `ruagent` binary |

## License

Apache-2.0
