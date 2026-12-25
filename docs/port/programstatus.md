# ruagent-support::programstatus port

Owner: `qw-g3` (Team G). Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/programstatus/status.go` | `programstatus::status` | done |
| `pkg/programstatus/session.go` | `programstatus::session` | done |
| `pkg/programstatus/status_test.go` | `programstatus::status::tests` | done (7 tests) |
| `pkg/programstatus/session_test.go` | `programstatus::session::tests` | done (11 tests) |

## Patterns

- Go type switches on `tea.Msg` become Rust enum `SessionEvent` with pattern matching.
- Go `slices.DeleteFunc` becomes `Vec::retain` with inverted predicate.
- Go `runtime.*Event` types are modeled as a subset enum since the session module only pattern-matches on them.
- `Status::Sequence()` uses base64 encoding for the msg field (OSC 7501 protocol).
- `Reporter` coalesces output by tracking `current` vs `last` state.
- `singleLine()` strips ANSI escape codes, replaces control chars with spaces, truncates at 2048 bytes.

## Deviations

- Go uses `charm.land/bubbletea/v2` for `tea.Msg` type; Rust uses a dedicated `SessionEvent` enum.
- Go `runtime.StreamStarted(sessionID, agentName)` constructor becomes `SessionEvent::StreamStarted { session_id }` (agentName not needed for status tracking).
- Go `runtime.SessionCompactionCompleted(sessionID, outcome, agentName)` becomes `SessionEvent::SessionCompaction { status: "completed", outcome }`.
- Rust `Reporter::encode()` replaces Go `Reporter::String()` to avoid clippy `inherent_to_string` warning.

## Test coverage

- **status.rs**: 7 tests covering sequence encoding, ANSI stripping, aggregation, and reporter coalescing.
- **session.rs**: 11 tests covering lifecycle, prompts, detached prompts, error/recovery, compaction, standalone forks, cancellation, and closed prompts.

All 18 tests ported 1:1 from Go test cases.