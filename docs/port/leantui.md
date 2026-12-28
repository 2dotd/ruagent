# `pkg/leantui` + `pkg/leantui/ui` → `crates/leantui` (`ruagent-leantui`)

Owner: `qw-g1` (Team G). Coordinator-approved scope (Option A, 2026-12-25,
message `hl_my32uxzt_15zflb8a`): port the unblocked `ui/` core now with small
`pub(crate)` shims; defer the `pkg/app` controller layer, tool Registry
rendering and kitty images until their dependencies exist. `programstatus`
is owned by `qw-g3` (`crates/support::programstatus`) and is NOT ported here.

Rules honored: only `crates/leantui/**` and this file are touched; shims stay
`pub(crate)` under `src/shims/` with a comment naming the Go package that
will replace them; no real network or real TTY in tests.

## Module map (Go → Rust)

| Go (`docker-agent/pkg/leantui/`) | Rust (`crates/leantui/src/`) | Status |
|---|---|---|
| `ui/keys.go` | `ui/keys.rs` | ported (14/14 tests) |
| `ui/renderer.go` | `ui/renderer.rs` | ported (13/13 tests) |
| `ui/renderer_scrollback_test.go` (fixture + tests) | `ui/renderer.rs` tests module | ported (7/7 tests) |
| `ui/style.go` | `ui/style.rs` | ported (no Go test file) |
| `ui/text.go` | `ui/text.rs` | ported (no Go test file) |
| `ui/rowalign.go` | `ui/rowalign.rs` | ported (no Go test file; exercised by scrollback tests) |
| `ui/render.go` | `ui/render.rs` | ported (3/3 + 1/1 mermaid tests) |
| `ui/editor.go` | `ui/editor.rs` | ported (13/13 tests) |
| `ui/commands.go` | `ui/commands.rs` | ported (3/3 tests) |
| `ui/usage.go` | `ui/usage.rs` | ported (no Go test file; 4 edge tests) |
| `ui/settings.go` | `ui/settings.rs` | ported (no Go test file; 1 edge test) |
| `ui/status.go` | `ui/status.rs` | ported (6/6 tests) |
| `ui/terminal.go` | `ui/terminal.rs` | ported (3/3 tests; pty test skipped, see ledger) |
| `ui/mermaid_test.go` | `ui/render.rs` tests | ported (1/1) |
| `ui/main_test.go` (`TestMain`) | — | deviation, see below |
| `ui/boundary_test.go` | `crates/leantui/tests/boundary.rs` | ported (1/1 tests) |
| `ui/image.go` | `ui/image.rs` | ported (1/1 tests) |
| `ui/autocomplete.go` | `ui/autocomplete.rs` | ported (10/10 tests from `autocomplete_test.go`) |
| `ui/elicitation.go` | `ui/elicitation.rs` | ported (9/9 tests from `elicitation_test.go`) |
| `ui/tool.go` | `ui/tool.rs` | ported (9/9 tests from `tool_test.go`, `TestWriteFilePreviewModes` in `transcript.rs`) |
| `ui/toolstate.go` | `ui/toolstate.rs` | ported (no Go test file; exercised by `tool.rs`) |
| `ui/writefile.go` | `ui/writefile.rs` | ported (3/3 tests from `writefile_test.go`) |
| `ui/transcript.go` | `ui/transcript.rs` | ported (2/2 `transcript_test.go` + 6/6 `transform_test.go` + 1/1 `TestWriteFilePreviewModes`) |
| `ui/screen.go` | `ui/screen.rs` | ported (no Go test file) |
| `commands.go` (root) | `src/commands.rs` | ported (micro-batch 6; no Go test file, 1 sanity test) |
| `elicitation.go` (root) | `src/elicitation.rs` | ported (7/7 tests from `elicitation_test.go`) |
| `events.go` (root) | `src/events.rs` | ported (31 tests: 5/5 `stream_test.go`, 8/8 `assistant_content_test.go`, 6/6 `tool_test.go`, 1/1 `retract_test.go`, 5/5 `title_test.go` with 2 in `update.rs`, 1/1 `serving_model_test.go`, 7/7 `status_test.go`) |
| `update.go` (root) | `src/update.rs` | ported (34 tests from `update_test.go` + 2 `title_test.go` + 1 `settings_test.go` + 1 `side_query_test.go`; fixed `Esc` idle dismiss re-sync and `dispatch_user_message` `recall` propagation) |
| `banner.go` (root) | `src/banner.rs` | ported (4/4 tests: `render_banner` + 3 `commit_welcome` tests) |
| `program_status.go` (root) | `src/program_status.rs` | ported (8/8 Go tests: 7 in `program_status.rs` + `read_keys_escape_timeout_and_recovery` in `leantui.rs`) |
| `settings.go` (root) | `src/settings.rs` | ported (14/15 Go tests; `BusySendModeQueuesMessages` waits on `App` mock) |
| `side_query.go` (root) | `src/side_query.rs` | ported (4/5 tests; `BtwUnavailableRuntimeReportsError` waits on `App` mock) |
| `usage.go` (root) | `src/usage.rs` | ported (no Go test file; 2 unit tests) |
| `view.go` (root) | `src/view.rs` | ported (`Model::build_lines`) |
| `update.go` (root) | `src/update.rs` | ported (`handle_key`, `handle_slash`, `submit`, `load_session_transcript`, `handle_sessions_command`, `handle_model_command`, `handle_confirm_key`, `reset_conversation`, etc.; 5 `App` methods marked `TODO(app)`) |
| `leantui.go` (root) | `src/leantui.rs` | ported (`Config`, `Model`, `run`, `read_keys`, `format_window_title`, `render`, `resize`, `commit_welcome`; tests: `readkeys_test` 3/3, `resize_test` 1/1, `animation_test` 1/1; `resize_unix_test` skipped S — real PTY) |
| `doc.go` (root + ui) | crate/module docs | covered by `lib.rs` docs |

Shims (`src/shims/`, all `pub(crate)`, each naming its Go replacement):

| Shim | Go source | Replaced by |
|---|---|---|
| `shims/ansi.rs` | `github.com/charmbracelet/x/ansi` v0.12.0 (`wrap.go`, `cursor.go`, `screen.go`, `kitty.go`, `clipboard.go`, `title.go`) | full `x/ansi` port in `ruagent-tui` |
| `shims/history.rs` | `pkg/history` (`history.go`) | `pkg/history` port |
| `shims/completion.rs` | `pkg/tui/components/completion` (`completion.go`) | `completion` port in `ruagent-tui` |
| `shims/elicitform.rs` | `pkg/tui/elicitform` (`field.go`, `schema.go`, `validation.go`) | `elicitform` port in `ruagent-tui` |
| `shims/markdowntransform.rs` | `pkg/markdowntransform` (`markdowntransform.go`, `display.go`) | `pkg/markdowntransform` port |
| — (`shims/path.rs` removed) | `pkg/path` (`display.go`) | replaced by `ruagent-support::path` |
| — (`shims/toolcommon.rs` removed) | `pkg/tui/components/toolcommon` (`tokencount.go`) | replaced by `ruagent-tui::components::toolcommon` |

## Patterns and mapping

- `ui` package rule (`ui/doc.go`): no runtime/driver imports. Enforced by
  `crates/leantui/Cargo.toml` (depends only on `ruagent-core`, `ruagent-tui`,
  crates.io) plus the ported source-scan test `crates/leantui/tests/boundary.rs`
  (Go's `boundary_test.go`).
- Style helpers evaluate lazily through `ruagent_tui::styles::current()`
  (Go: package-level `styles.*` vars read inside each `St*()` call).
- Test helpers live in-module (`#[cfg(test)] mod tests`); Rust names are
  snake_case with the Go `TestXxx` name in a comment above each test.
- The `scrollbackScreen` fixture (renderer_scrollback_test.go) is ported with
  a hand-rolled CSI scanner instead of the Go `regexp` to avoid a new
  dependency; byte-vs-char handling is equivalent because the fixtures are
  ASCII.
- `splitRenderedLines` lives in Go `tool.go` (blocked); its pure body is
  ported as a private helper in `render.rs` with a citation, collapsing to a
  call into `tool.rs` when that module lands.

## Deviations

1. **Hardwrap escape scanning** (`shims/ansi.rs`): `x/ansi` runs a full VT
   parser state machine (`parser.Table.Transition`); the shim recognises CSI /
   OSC / DCS-APC-PM-SOS / charset / two-byte escape forms and passes them
   through verbatim. Equivalent for every input the ported renderers produce;
   documented in the module.
2. **History shim** (`shims/history.rs`): `portcullis.Redact` is the identity
   until `pkg/portcullis` is ported (secret scrubbing is a no-op); the legacy
   `history.json` migration and the redaction worker pool are omitted; the
   load error is cached as a string.
3. **Path shim** (`shims/path.rs`): POSIX absolute paths only; home dir is
   `$HOME` (matches `paths.GetHomeDir` on macOS/Linux).
4. **Renderer widths are `usize`**: Go takes `int` and clamps negatives to 1
   (`StUserBox`, `StToolBox`, `WrapANSI`, `NewRenderer`); the Rust signatures
   cannot represent negatives and clamp at 0 instead. `height >= 1` is
   enforced in `Renderer::new`/`set_size` (Go relies on `normalizeTerminalSize`).
5. **`frame_rows` is defensive**: Go indexes `lines[i]` (panic on
   out-of-range); the Rust version yields an empty text for a missing row.
6. **Markdown render is infallible** (`ui/render.rs`): Go's
   `renderAssistantLines` falls back to `WrapANSI` on a renderer error;
   `ruagent_tui::components::markdown::Renderer::render` returns `String`, so
   the fallback branch does not exist.
7. **`TestMain` temp HOME** (`ui/main_test.go`): Go wraps the whole package
   run in `testutil.RunWithTempHome`. Rust has no `TestMain`; tests that need
   an isolated HOME (editor history, status path shortening) will pass explicit
   directories or control `$HOME` per test. No currently-ported test touches
   HOME.
8. **`Renderer.width` is stored but never read** — identical in the Go source
   (`renderer.go` lines 36/50/56 only); kept for parity with an
   `#[allow(dead_code)]`.
9. **Editor mask is `Option<char>`** (`ui/editor.rs`): Go stores the mask as
   a `rune` where zero means "show verbatim" (`editor.go` lines 27/45/320);
   the Rust port uses `Option<char>` with the same semantics.
10. **Editor history store is owned** (`ui/editor.rs`): Go passes an optional
    `*history.History` via a variadic constructor (`editor.go` line 35); the
    Rust port has `Editor::new` / `Editor::new_with_history`.
11. **`MatchScore` is `Rc<dyn Fn(&str) -> (i64, bool)>`** (`ui/commands.rs`):
    Go's bare `func` field cannot capture state; the `update.go` producers
    (`update.go` lines 477, 616) capture per-item values, so the Rust field
    is boxed. `Command`'s manual `PartialEq` compares every field except the
    matcher (Go `reflect.DeepEqual` rejects non-nil func pairs; no ported
    test compares matcher-bearing commands). Scores are `i64` (Go `int`).
12. **Empty results are `Vec::new()`** (`ui/commands.rs`): Go asserts `Nil`
    for a no-match filter (`commands_test.go` line 21); the Rust port
    asserts `is_empty()` — same semantics.
13. **No Go test files for `usage.go` / `settings.go` / root `commands.go`**:
    the Rust ports add edge-path tests (4 for the tracker's root-adoption /
    stack-precedence / fallback / reset-recover paths; 1 for the settings
    panel's selection marker and truncation; 1 sanity test for
    `builtin_commands()`). Go counts stay 0 — the gate compares per Go test.
14. **`SettingsModel.selected` is `usize`** (`ui/settings.rs`): Go uses `int`
    (`settings.go` line 6); negatives never occur after the first navigation.
15. **Terminal is crossterm-based** (`ui/terminal.rs`, coordinator-approved
    2026-12-25): raw mode is toggled on the process controlling terminal
    (`crossterm::terminal::{enable,disable}_raw_mode`) rather than `term.MakeRaw`
    on the given fd, and crossterm manages the saved termios state. The
    `cancelreader` input side (`Terminal.Reader`) has no crossterm
    equivalent yet and lands with the root-controller port (blocked on
    `ruagent-app`); `lipgloss.EnableLegacyWindowsANSI` is Windows-only and
    omitted. The size probe and writer are injectable so tests never touch a
    real TTY (Go builds `&Terminal{…}` literals in-package). `Size` returns
    `usize`.

## Verification against Go

- Go `func Test` counts for the ported files: keys 14, renderer 13,
  scrollback 7, render 3, mermaid 1, editor 13, commands 3, status 6,
  terminal 3, boundary 1 = 64; minus the skipped PTY test (`terminal_unix`,
  1) = 63 ported. Rust side: 69 unit tests (63 ported + 6 extra edge/sanity
  tests — usage 4, settings 1, root commands 1 — whose Go files have no test
  files) + 1 integration test (`tests/boundary.rs`). No Go test skipped
  except the PTY one (status S).
- Goldens hit exactly: renderer sequence constants (`seqSyncStart
  \x1b[?2026h`, `seqClearScreen \x1b[2J\x1b[H\x1b[3J`, …), diffLines indices,
  `RenderUserLines` width-24/12 layouts and MobyBlue vs StToolBox backgrounds,
  mermaid inline rendering (`▶` marker, `flowchart LR` stripped).
- The 9 scrollback subcases (3 heights × 3 chunk sizes) run as one parameter
  loop inside `renderer_streaming_markdown_does_not_duplicate_lines`.

## Test ledger

Status: P = ported, A = adapted, S = skipped. Counts follow the coordinator
gate step (2026-12-25): Go `func Test` count per file vs matching Rust tests.

### `ui/keys_test.go` (14 Go tests) → `ui/keys.rs` (14 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestParseSimplekeys | parse_simplekeys | P |
| TestParseRunes | parse_runes | P |
| TestParseEscapeSequences | parse_escape_sequences | P |
| TestParseKittyKeyboardSequences (20 rows) | parse_kitty_keyboard_sequences | P |
| TestParseLoneEscape | parse_lone_escape | P |
| TestParseBracketedPaste | parse_bracketed_paste | P |
| TestParseBracketedPasteAcrossReads | parse_bracketed_paste_across_reads | P |
| TestParseMixedRun | parse_mixed_run | P |
| TestInputParserSplitProbeHandoff (4 rows) | input_parser_split_probe_handoff | P |
| TestInputParserRecoversControlFromIncompleteCSI | input_parser_recovers_control_from_incomplete_csi | P |
| TestInputParserProgramStatusReplies | input_parser_program_status_replies | P |
| TestExpiredOSCResynchronizesAtKeyboardAndPaste (2 rows) | expired_osc_resync_at_keyboard_and_paste | P |
| TestExpiredOSCDoesNotSwallowEscape (2 rows) | expired_osc_keeps_lone_escape | P |
| TestExpiredOSCSplitTerminator | expired_osc_split_terminator | P |

### `ui/renderer_test.go` (13 Go tests) → `ui/renderer.rs` (13 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestRendererFirstFrame | renderer_first_frame | P |
| TestRendererInPlaceUpdate | renderer_in_place_update | P |
| TestRendererAppendScrolls | renderer_append_scroll | P |
| TestRendererShrinkClearsTrailing | renderer_shrink_clears_trailing | P |
| TestRendererNoChangeOnlyMovesCursor | renderer_no_change_only_moves_cursor | P |
| TestRendererMoveCursorClampsCurrentRow | renderer_move_cursor_clamps_current_row | P |
| TestRendererChangingOffscreenToolPreservesScrollback | renderer_changing_offscreen_tool_preserves_scrollback | P |
| TestRendererResizeForcesFullRedraw | renderer_resize_forces_full_redraw | P |
| TestDiffLines (3 rows) | diff_lines_cases | P |
| TestRendererEraseBelow | renderer_erase_below | P |
| TestRendererOffscreenInsertionWritesEntireChangedSuffix | renderer_offscreen_insertion_writes_entire_changed_suffix | P |
| TestRendererLongAppendWritesAllNewRowsWithoutRedraw | renderer_long_append_writes_all_new_rows_without_redraw | P |
| TestRendererOffscreenCanonicalCorrectionWithoutGrowthIsWritten | renderer_offscreen_canonical_correction_without_growth_is_written | P |

### `ui/renderer_scrollback_test.go` (7 Go tests) → `ui/renderer.rs` tests module (7 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestRendererStreamingWrappedParagraphDoesNotDuplicateLines | renderer_streaming_wrapped_paragraph_does_not_duplicate_lines | P |
| TestRendererShrinkThenGrowDoesNotArchiveVisibleRowsTwice | renderer_shrink_then_grow_does_not_archive_visible_rows_twice | P |
| TestRendererStreamingMarkdownDoesNotDuplicateLines (9 subcases: height 5/12/24 × chunk 1/7/40) | renderer_streaming_markdown_does_not_duplicate_lines (loop) | P |
| TestRendererRepeatedOffscreenChangesDoNotReplayUnchangedAnswers | renderer_repeated_offscreen_changes_do_not_replay_unchanged_answers | P |
| TestRendererPreservesAnswerPushedOffscreenDuringCorrection | renderer_preserves_answer_pushed_offscreen_during_correction | P |
| TestRendererOffscreenLiveToolUpdatesDoNotPolluteScrollback | renderer_offscreen_live_tool_updates_do_not_pollute_scrollback | P |
| TestRendererLiveToolGrowthPreservesNewlyOffscreenRows | renderer_live_tool_growth_preserves_newly_offscreen_rows | P |

### `ui/render_test.go` (3 Go tests) → `ui/render.rs` (3 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestRenderUserLinesMarksPromptStart | render_user_lines_marks_prompt_start | P |
| TestRenderUserLinesUsesDistinctFullWidthBackground | render_user_lines_uses_distinct_full_width_background | P |
| TestRenderUserLinesWrapsInsideBackgroundPadding | render_user_lines_wraps_inside_background_padding | P |

### `ui/mermaid_test.go` (1 Go test) → `ui/render.rs` (1 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestRenderAssistantLinesRendersMermaidInline | render_assistant_lines_renders_mermaid_inline | P |

### `ui/editor_test.go` (13 Go tests) → `ui/editor.rs` (13 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestEditorInsertAndText | editor_insert_and_text | P |
| TestEditorInsertStripsCarriageReturns | editor_insert_strips_carriage_returns | P |
| TestEditorInsertCopiesInputs | editor_insert_copies_inputs | P |
| TestEditorEmptyConcatenation | editor_empty_concatenation | P |
| TestEditorBackspaceAndDelete | editor_backspace_and_delete | P |
| TestEditorWordOps | editor_word_ops | P |
| TestEditorLayoutSingleLine | editor_layout_single_line | P |
| TestEditorLayoutWrapping | editor_layout_wrapping | P |
| TestEditorLayoutPlaceholder | editor_layout_placeholder | P |
| TestEditorVerticalMovement | editor_vertical_movement | P |
| TestEditorHistory | editor_history | P |
| TestEditorPersistentHistory (tempdir; Go `t.TempDir` → `tempfile::tempdir`) | editor_persistent_history | A |
| TestEditorHistoryDeduplicates | editor_history_deduplicates | P |

### `ui/commands_test.go` (3 Go tests) → `ui/commands.rs` (3 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestFilterCommandsStableOrdering (nil check → is_empty) | filter_commands_stable_ordering | P |
| TestFilterScopedCommandsStableRanking (capturing matchers via `Rc<RefCell<Vec>>`) | filter_scoped_commands_stable_ranking | P |
| TestFilterScopedCommandsEmptyQueryPreservesOrder | filter_scoped_commands_empty_query_preserves_order | P |

### `ui/status_test.go` (6 Go tests) → `ui/status.rs` (6 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestFormatTokens (6 goldens) | format_tokens_goldens | P |
| TestComposeLineRightAligns | compose_line_right_aligns | P |
| TestComposeLineTruncatesLeft | compose_line_truncates_left | P |
| TestRenderContext (8 subcases as one table loop) | render_context_cases | P |
| TestContextStyleEscalatesTowardsTheThreshold | context_style_escalates_towards_the_threshold | P |
| TestRenderStatusFitsWidth | render_status_fits_width | P |

### `ui/terminal_test.go` (3 Go tests) → `ui/terminal.rs` (3 Rust)

| Go test | Rust | Status |
|---|---|---|
| TestNormalizeTerminalSize (6 subcases as one table loop) | normalize_terminal_size_cases | P |
| TestTerminalSizeWithoutTTY (Go: `/dev/null` out; Rust: `(0,0)` size probe) | terminal_size_without_tty | P |
| TestTerminalSetWindowTitle (nil-receiver guard → writer-less guard) | terminal_set_window_title | P |

### `ui/terminal_unix_test.go` (1 Go test) — SKIPPED

| Go test | Rust | Status |
|---|---|---|
| TestTerminalSizeReadsCurrentDimensions (real PTY via `creack/pty`) | — | S — needs a real PTY; coordinator rule: no real TTY in tests. Revisit with the controller wave (pty crate or an injectable probe covering resize). |

### Root `commands.go` (no Go test file) → `src/commands.rs` (1 Rust sanity test)

| Go test | Rust | Status |
|---|---|---|
| — (no Go tests) | builtin_commands_goldens (12 commands, order, all Builtin, zero value/matcher) | P (extra, deviation 13 precedent) |

### Not test cases

| Go | Rust | Status |
|---|---|---|
| `ui/main_test.go` `TestMain` (temp-HOME harness) | per-test isolation (deviation 7) | A |
| `ui/boundary_test.go` (import scan) | `crates/leantui/tests/boundary.rs` (source-text scan; Go package paths + crate names) | P (1/1) |

## Pending (deferred, with exact blockers)

Imports verified against the Go sources on 2026-12-26. "ruagent-tui" paths
are workspace crates; everything else names an unported Go package.

### `ui/`

All `pkg/leantui/ui/*.go` files are ported.

### Root `pkg/leantui` (controller wave)

| Go file | Exact blockers | Notes |
|---|---|---|
| `leantui.go`, `update.go` (44 tests), `events.go`, `view.go`, `side_query.go`, `usage.go`, `elicitation.go` | `m *model` controller state machine + `pkg/runtime` / `ruagent-app` (Option A condition 2) | all are methods on `*model` or drive the event loop |
| `program_status.go` (+ 8 tests) | owned by `qw-g3` (`crates/support::programstatus`) | do NOT duplicate here |
| `settings.go` (root wrapper, 262 lines + 15 tests) | `pkg/tui/messages`, `pkg/userconfig` + controller | the pure `ui/settings.rs` model is done |
| `banner.go` (+ 4 tests) | `pkg/tui/banner` (not ported; no `ruagent-tui` equivalent) | the custom-lines fallback only needs `ui.StAccent` |
| Root test files `animation_test`, `assistant_content_test`, `readkeys_test`, `resize_test`, `resize_unix_test`, `retract_test`, `serving_model_test`, `status_test` (7), `stream_test`, `title_test`, `tool_test`, `transform_test`, `image_test`, `elicitation_test`, `side_query_test`, `main_test` | follow their module above (controller wave; `resize_unix` is PTY-bound → same no-real-TTY rule) | — |
| `commands.go` (root) | done — micro-batch 6 (`src/commands.rs`) | pure function; 1 sanity test added |
| `doc.go` (root) | done — covered by `lib.rs` crate docs | — |

## Validation status

- `cargo test -p ruagent-leantui`: 186 passed / 0 failed (unit) + 1 passed
  (integration `tests/boundary.rs`); `cargo clippy -p ruagent-leantui --all-targets -- -D warnings` clean.
  Full `leantui::run` loop + `read_keys` + `readkeys_test` (3/3), `resize_test` (1/1),
  `program_status_test` (8/8), `animation_test` (1/1), `settings_test` (14/15) complete;
  `resize_unix_test` (1) skipped (no-real-TTY rule). `cargo test -p ruagent-cli --lib run_exec`
  (18 passed) & clippy clean.
- Pushed by coordinator: `f674431` (batch 1: manifest, lib.rs, shims,
  `ui/{keys,renderer,style,text,rowalign}` + Cargo.lock), `ac99d3a`
  (batch 2: `ui/render.rs` + scrollback tests + this ledger), `54b3e63`
  (batch 3: `ui/editor.rs`), `c3eaed8` (batch 4: `ui/commands.rs`).
- Batch 5 (`ui/{usage,settings,status,terminal}.rs` + `tests/boundary.rs`
  + this ledger update): test + clippy gates green (68+1 passed, clippy
  exit 0); micro-batch 6 (`src/commands.rs` + lib.rs) ready to push with it
  or separately.
