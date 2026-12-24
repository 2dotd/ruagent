# ruagent — Agent Guidelines

Shared instructions for OpenCode (`AGENTS.md`) and Claude Code (`CLAUDE.md` imports this file).

## Project

`ruagent` is built by studying the **docker-agent** source as the reference implementation:

- Reference repo (read-only): `../docker-agent` (sibling checkout of https://github.com/docker/docker-agent)
- Reference guide: `docker-agent/AGENTS.md`, docs in `docker-agent/docs/`, config schema `docker-agent/agent-schema.json`
- Never modify files under `docker-agent/` — read it, then implement in `ruagent/`

## Reading docker-agent (where to look)

| Concern | docker-agent path |
|---|---|
| CLI entry / commands | `main.go`, `cmd/root/` |
| Agent + team model | `pkg/agent/`, `pkg/team/`, `pkg/teamloader/` |
| Runtime loop, sessions | `pkg/runtime/`, `pkg/session/`, `pkg/compaction/` |
| Config YAML (versioned) | `pkg/config/{v0,v1,…,latest}`, `agent-schema.json` |
| Model providers | `pkg/model/`, `pkg/modelinfo/`, `pkg/httpclient/` |
| Tools (builtin + MCP) | `pkg/tools/`, `pkg/mcp/`, `pkg/toolapproval/`, `pkg/permissions/` |
| Memory, RAG | `pkg/memory/`, `pkg/rag/` |
| Servers (API / A2A / MCP / ACP) | `pkg/server/`, `pkg/api/`, `pkg/a2a/`, `pkg/acp/` |
| TUI | `pkg/tui/`, `pkg/leantui/` |
| Hooks, skills, sandbox | `pkg/hooks/`, `pkg/skills/`, `pkg/sandbox/` |
| Examples | `examples/`, `golang_developer.yaml` |

Key design notes carried over from docker-agent:

- Provider clients are built per team load; per-conversation behaviour belongs in request middleware, not client construction
- Config schema is versioned: new features go only into the latest version; older versions are frozen
- Every new config feature gets a schema update and an example YAML

## Working Approach

- Read the matching docker-agent code before implementing a feature; cite the source path you ported from
- Grep for existing plumbing before adding a new mechanism
- Use tools to gather facts rather than assuming; run independent tool calls concurrently
- Ask clarifying questions only when truly necessary

## Code Quality

- Clean, self-documenting code; follow existing patterns in `ruagent`
- Comments only explain *why* / non-obvious edge cases — short, terse, no restating code
- Proper error handling; consider edge cases and failure modes
- Tests live beside the code; mock external dependencies (LLM APIs, MCP servers)

## Validation before "done"

- [ ] Builds
- [ ] Tests pass
- [ ] Linter clean (no new issues)
- [ ] Behaviour matches the docker-agent reference (or the deviation is documented)

## Git

- Conventional Commits: `feat:`, `fix:`, `docs:`, `chore:`, `refactor:`, `test:`
- Small, atomic commits; never commit `.env` or secrets

## MCP servers (configured for this repo)

- `filesystem` — read/write access to `ruagent/` and `docker-agent/`
- `mineru` — parse PDFs/docs into Markdown (key read from `ruagent/.env`, `MINERU_API_KEY`)
