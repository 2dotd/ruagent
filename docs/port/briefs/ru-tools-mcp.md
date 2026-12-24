# ru-tools-mcp

**Owns:** `crates/tools/**`, `crates/mcp/**`, `docs/port/tools.md`, `docs/port/mcp.md`.

**Port only what is pending or deferred in the ledgers of `docs/port/tools.md` and `docs/port/mcp.md`:**

MCP (`../docker-agent/pkg/tools/mcp`), in this order:
1. `oauth*.go`, `oauthflow/`, `pending_oauth.go`, `tokenstore*.go`, `keyringstore/` (wave 1b)
2. `creator.go` (`CreateToolSet`) now that `crates/config` has `latest::Toolset`
3. `gateway.go` (`docker:` refs) using `crates/platform-ext` gateway
4. `session_remote.go`, `unix://` remote URLs
5. `pkg/mcp` serve side is NOT in scope (belongs to the later server crate)

Tools (`../docker-agent/pkg/tools`): the builtins marked wave 5 / pending: `lsp`, `skills`, `plan`, `deferred`, and any other row not yet "ported". Also `permissions` if still pending.

**Reuse:** `crates/platform-ext` (`skills`, `toolinstall`, `gateway`), `crates/platform`, `crates/support`. Tool-name constants must be exported (the ACP crate will intercept filesystem/shell tools by name).

**Do not touch:** `crates/runtime` (owned by `ru-runtime-loop`). If runtime needs a new API from you, message `ru-runtime-loop`.

**Tests:** port the Go tests of each item; mock MCP servers and HTTP with in-process fakes and `wiremock`; no network, no real keychain (put the keyring behind a trait).

**Done when:** pending rows in both ledgers are ported or explicitly deferred with a reason; tests, clippy and fmt clean for both crates.
