# e2e suite port (docker-agent `e2e/**` → `crates/cli/tests/e2e`)

Owner: `qw-f3` (R13). Test target: `crates/cli/tests/e2e` inside the `ruagent-cli`
package. Go reference: `docker-agent/e2e/` (read-only).

The suite is a **cassette-replay** port: every model request is served by a local
`ReplayProxy` from a recorded YAML cassette — no network, no real API keys. Tests
either drive the real `ruagent` binary (`run_cli`) or the in-process runtime
(`runtime.rs`), with cwd = `crates/cli/tests` so the agent YAML paths
(`testdata/basic.yaml`) match the Go layout (`e2e/`).

## Structure / Go → Rust mapping

| Go (docker-agent/e2e/) | Rust (crates/cli/tests/) | Notes |
|---|---|---|
| `helpers_test.go` (`runCLI`) | `e2e/suite/harness/mod.rs` (`run_cli`, `tests_dir`, `ruagent_bin`, `CLI_TIMEOUT`) | `RUAGENT_BIN` env override, else `assert_cmd::cargo::cargo_bin("ruagent")`; 120 s hard cap per invocation |
| `proxy_test.go` (`startRecordingAIProxy`) | `e2e/suite/harness/proxy.rs` (`ReplayProxy`) | replay-only (no recording): serves cassette records, `report()` dumps unmatched requests on failure |
| (cassette format, `pkg/recording`) | `e2e/suite/harness/cassette.rs` | parses the Go-recorded `testdata/cassettes/*.yaml` |
| (request matching, `e2e/proxy_test.go` matcher) | `e2e/suite/harness/matcher.rs` | JSON-aware normalization (see Deviations) |
| (HTTP/SSE fixtures) | `e2e/suite/harness/http.rs` | chunked-SSE helpers + their own unit tests |
| `exec_test.go` (17 test fns) | `e2e/suite/exec.rs` | one fn per Go test, same names (`exec_openai` ← `TestExec_OpenAI`, …) |
| `exec_command_agent_test.go` (`TestExec_CommandTargetsAgent`) | `e2e/suite/exec_command_agent.rs` | ported 1:1: `runner::prepare` resolves `/ask` and switches to the specialist before the turn; the cassette's single request carries the specialist system prompt |
| `runtime_test.go` (3 test fns) | `e2e/suite/runtime.rs` | in-process runtime + `ReplayProxy`; `runtime_config` sets `models_gateway` to the proxy URL (Go `startRecordingAIProxy`'s `runConfig`) |
| `e2e_agents.md`, `testdata/*.yaml`, `testdata/cassettes/` | `crates/cli/tests/e2e_agents.md`, `crates/cli/tests/testdata/` | copied verbatim (YAML identical) |
| `a2a_test.go`, `api_test.go`, `chatserver_test.go`, `debug_test.go`, `debug_title_test.go`, `mcp_test.go`, `http_client_test.go`, `dependencies_test.go`, `optional_data_dependencies_test.go`, `tui/` | — | not ported yet (no Rust server/TUI e2e harness); tracked in docs/port/cli.md |

Location deviation (documented in docs/port/cli.md): the tests live in the
`ruagent-cli` package rather than a `crates/itest` workspace member, because
`assert_cmd::cargo::cargo_bin` requires the test target to belong to the
binary's package.

## Test inventory

`cargo test -p ruagent-cli --test e2e`: **51 passed, 2 ignored** (the 53-test
total includes the harness unit tests).

Ignored, with the reason carried in each `#[ignore]` attribute:

| Test | Reason |
|---|---|
| `exec_gemini`, `exec_gemini_tool_call` | Gemini wire path mismatch: cassettes target `streamGenerateContent`, the ported Rust client POSTs `{base}/v1beta/interactions` (genai SDK not ported) |

The five tool-call tests (`exec_openai_tool_call`,
`exec_openai_hide_tool_calls`, `exec_anthropic_tool_call`,
`exec_mistral_tool_call`, `exec_tool_calls_need_acceptance`) un-ignored
2026-12-27 (qw-f3): the builtin toolset registry
(`teamloader::toolsets::new_default_toolset_registry`) is wired into
`run_exec.rs` `LoadOptions`, and the wire shapes were made
cassette-faithful (toolset instructions as system messages; `read_file`
`line`/`limit` `["null","integer"]`; `additionalProperties:false` parameter
objects; Anthropic ExtraFields carry-over — see docs/port/teamloader.md).

## Deviations

- **Matcher normalization is JSON-aware** (`harness/matcher.rs`): request and
  cassette bodies are normalized structurally (stripped volatile keys — call
  IDs, instruction-source markers — then compared as `serde_json::Value`),
  with a string fallback for non-JSON bodies. Go's SDK serializes keys in
  Go-map order while Rust `serde_json` sorts them; a regex-only normalization
  could leave dangling commas. This is the only way the recorded bodies and
  the Rust-built bodies compare equal without editing the (read-only) Go
  cassettes.
- **Gateway-mode identity split in the OpenAI client** (`crates/model/src/
  provider/openai/client.rs`): `Config.base_url` keeps the *resolved endpoint*
  while a new `gateway_base_url` field holds the *request target*. Go does the
  same via `Endpoint()` (identity) vs the SDK BaseURL (routing): in gateway
  mode `resolvedBaseURL` stays the default `https://api.openai.com/v1`. The
  split matters beyond routing — `should_merge_consecutive_messages` gates on
  the endpoint identity, and merging consecutive system messages would
  collapse the orchestrator prompt + agent instruction into one message the
  cassettes (recorded from Go, which sends them separately) do not contain.
- **Anthropic always sends `"tools": []`** (`crates/model/src/provider/
  anthropic/client.rs`): Go's SDK marshals the empty tools slice as `[]`, so
  the recorded cassettes carry `"tools":[]` even for tool-less requests. The
  Rust body builder now inserts `tools` unconditionally (comment in code).
- **Gateway branches in the anthropic/openai clients** replaced the previous
  typed "not supported yet" errors — the e2e harness routes *all* model
  traffic through `models_gateway`, so client construction must succeed
  (justified per-edit in docs/port/model.md § "models gateway wiring").
- **`modelsgateway::gateway` bare-host path fix**: Go's `url.Parse` leaves
  `Path` empty for `http://host`; the Rust `url` crate normalizes it to `/`,
  which would double-join (`host//v1/`). The e2e replay gateway URL is
  exactly this shape, so the fix is e2e-required.
- **Gemini gateway wiring was reverted**: the Gemini e2e tests are
  `#[ignore]`d for the wire-path reason above, so the gateway branch is not
  e2e-required and stays a typed construction error (docs/port/model.md).
- **Trailing newline in exec mode**: `run_exec.rs` skips the trailing
  `printer.println("")` under `--exec` (Go `handleExecMode` prints nothing
  after `cli.Run`); cassettes' recorded stdout depends on it.
- **Instruction context mapping**: `HooksExecutors::dispatch` maps available
  instruction sources into `additional_context` (Go
 `observeInstructions().legacyMessages()` in `docker-agent/pkg/runtime/
  hooks.go`); the full session-level `PrepareInstructionContext` state machine
  is not ported (docs/port/runtime.md). `exec_anthropic_agents_md` depends on
  this: the agents-md instruction must reach the request as a system block.

## Running

```
cargo test -p ruagent-cli --test e2e            # whole suite
cargo test -p ruagent-cli --test e2e exec_gemini -- --ignored   # ignored ones
RUAGENT_BIN=/path/to/ruagent cargo test -p ruagent-cli --test e2e
```
