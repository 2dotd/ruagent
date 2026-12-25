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
| `ui/usage.go` | `ui/usage.rs` | pending — next batch |
| `ui/settings.go` | `ui/settings.rs` | pending — next batch |
| `ui/status.go` | `ui/status.rs` | pending — next batch |
| `ui/terminal.go` | `ui/terminal.rs` | pending — next batch (crossterm, tests behind a trait) |
| `ui/mermaid_test.go` | `ui/render.rs` tests | ported (1/1) |
| `ui/main_test.go` (`TestMain`) | — | deviation, see below |
| `ui/boundary_test.go` | — | enforced structurally (Cargo deps) + source-scan test planned |
| `leantui.go`, `update.go`, `events.go`, `program_status.go`, … (root controller) | — | pending — blocked on `ruagent-app` |

Shims (`src/shims/`, all `pub(crate)`, each naming its Go replacement):

| Shim | Go source | Replaced by |
|---|---|---|
| `shims/ansi.rs` | `github.com/charmbracelet/x/ansi` v0.12.0 (`wrap.go`, `cursor.go`, `screen.go`, `kitty.go`, `clipboard.go`, `title.go`) | full `x/ansi` port in `ruagent-tui` |
| `shims/history.rs` | `pkg/history` (`history.go`) | `pkg/history` port |
| `shims/path.rs` | `pkg/path` (`display.go`) | `pkg/path` port |
| `shims/toolcommon.rs` | `pkg/tui/components/toolcommon` (`tokencount.go`) | `toolcommon` port (`ru-tui-chat` wave) |

## Patterns and mapping

- `ui` package rule (`ui/doc.go`): no runtime/driver imports. Enforced by
  `crates/leantui/Cargo.toml` (depends only on `ruagent-core`, `ruagent-tui`,
  crates.io); the Go `boundary_test.go` source-scan equivalent is planned as
  a test that greps this crate's sources for forbidden imports.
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

## Verification against Go

- 54 Rust tests vs 54 Go `func Test` across the seven ported test files
  (ledger below); no Go test skipped.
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

### Not test cases

| Go | Rust | Status |
|---|---|---|
| `ui/main_test.go` `TestMain` (temp-HOME harness) | per-test isolation (deviation 7) | A |
| `ui/boundary_test.go` (import scan) | Cargo-dependency structure + planned source-scan test | A (scan pending with next batch) |

## Pending (deferred, with blockers)

| Go item | Blocker | Notes |
|---|---|---|
| Root controller: `leantui.go`, `update.go`, `events.go`, `program_status.go`, `keys.go` root wrappers + 13 app test files | `ruagent-app` not ported (Option A condition 2) | `program_status.go` overlaps `qw-g3`'s `crates/support::programstatus` — do not duplicate |
| `ui/screen.go` (assembly) | needs the app controller | — |
| `ui/tool.go` (tool Registry rendering; home of `splitRenderedLines`) | `pkg/tools` not ported | pure body already mirrored privately in `render.rs` |
| `ui/transcript.go` (+ `transcript_test.go`) | `pkg/tools`, `pkg/tui/service`, `streamcontent`, `markdowntransform` | `RenderPendingUserLines` (`PendingUserMessage`) waits on this |
| `ui/image.go` (kitty images, + `image_test.go`) | image protocol deps not ported | coordinator deferred (condition 2) |
| `ui/autocomplete.go` (+ test) | completion package not ported | — |
| `ui/elicitation.go` (+ test) | elicitform package not ported | — |
| `ui/writefile.go`, `toolstate.go`, `tool_test.go`, `transform_test.go` | follow `tool.go`/`transcript.go` | — |
| `ui/editor.go` (+ `editor_test.go`) | done — batch 3 (`ui/editor.rs`, 13 tests) | history shim used; test uses `tempfile::tempdir` |
| `ui/commands.go` (+ `commands_test.go`) | done — batch 4 (`ui/commands.rs`, 3 tests) | — |
| `ui/usage.go`, `settings.go`, `status.go` (+ tests) | none — next batch | status needs toolcommon+path shims (ready) |
| `ui/terminal.go` (+ `terminal_test.go`, `terminal_unix_test.go`) | none — next batch | crossterm 0.28 approved; pty tests behind a trait, no real TTY |
| `ui/doc.go` boundary source-scan test | none — planned with next batch | — |

## Validation status

- `cargo test -p ruagent-leantui`: 54 passed / 0 failed.
- `cargo clippy -p ruagent-leantui --all-targets --no-deps -- -D warnings`: exit 0,
  0 warnings for this crate (the 11 `ruagent-tui` warnings are pre-existing in
  that crate and excluded by `--no-deps`).
- `cargo check -p ruagent-leantui --all-targets`: clean.
- Pushed by coordinator: `f674431` (batch 1: manifest, lib.rs, shims,
  `ui/{keys,renderer,style,text,rowalign}` + Cargo.lock), `ac99d3a`
  (batch 2: `ui/render.rs` + scrollback tests + this ledger), `54b3e63`
  (batch 3: `ui/editor.rs`).
- Batch 4 (this ledger update + `ui/commands.rs`) ready to push.
