LOGIC: 255/255 = 100.0%

Counting rule (scope `pkg/tui/**`, 255 non-test `.go` files): a file counts as migrated when its main logic has a Rust counterpart; partially ported files count as not migrated. All files migrated. Last round: `tui.go` (`tui/model.rs` = options, `New`, `Init`/`init`/`initTabs`, `Update` wrapper, the root `update` switch, `View`/`composeView`; `tui/input.rs` = `handleKeyPress`, `parseCtrlNumberKey`, `switchFocus`, `handleMouse*`, `hitTestRegion`, `handleEditorResize`, `helpCovers`; `tui/lifecycle.rs` = window title, `quitCmd`, `cleanupAll`/`cleanupManagedResources`, external editor, `execTerminalProcess`/`FilterTerminalHandoff`, lean indicator, resize grip, `pointBanner`, `syncBannerSnow`; `tui/tabs.rs` = `tabs.go` persistence/restore plus `handleSwitchTab`, `handleCloseTab`, `handleLoadSession`, `replaceActiveSession`, `handleClearSession`, `handleNewSession`/`resolveNewSessionDir`, `openWorkingDirPicker`; `tui/dispatch.rs` = `handleRoutedMsg`, `GlobalMsg` guard; `tui/composer.rs` = the `composer_height.go`/`composer_layout.go`/`composer_context.go` methods now wired into resize), `handlers.go` (`tui/handlers.rs`, `tui/routing.rs`, `tui/commands.rs`, `tui/theme.rs`, `tui/settings.rs`), `attention.go` (`tui/attention.rs`), `help.go` (`tui/help.rs`), `markdown_display.go` (`tui/markdown_display.rs`; `markdowntransform::start` + command transformers in `markdowntransform/command.rs`), `plans.go` (`tui/plans.rs`), `plans_sidebar.go` (`tui/plans_sidebar.rs`), `program_resume.go` (`tui/program_resume.rs`, cli-owned options; now also reports pending restores and fires `continued` on `ResumeMsg`), `program_status.go` (`tui/program_status.rs`), `startup.go` (`tui/startup.rs`, plus `login.go` startup helpers), `tour.go` (`tui/tour.rs`), `visibility.go` (`tui/visibility.rs`). Deviations: no exact root view cache (the terminal driver diffs frames; `canReuseUsageView`/`canRestorePointerCache` not needed); session-store calls are async in Rust, so branch/fork/star/delete run in commands and report back, and load/restore use a dedicated blocking runtime; `tea.ExecProcess`/`tea.Suspend` are implemented by the root model (`TerminalExecMsg`, `SuspendMsg`) with terminal release/restore in `tui/terminal.rs`; the OSC 7501 probe reply needs `tea::UnknownOscMsg`, which the crossterm driver never emits, so the probe times out as unsupported; tabs always own a page and editor (lazy tabs are built with `needs_init`); `openEffortPicker` has no harness branch (`AgentDetails` carries no execution capabilities); attention dialogs are keyed by the boxed event's address (Go uses the event pointer); agent-command switch failures keep the existing `Failed to switch agent` text; runtime-backed `TuiApp` capabilities without an app counterpart (context breakdown, live sessions, agent config, side query) default to unsupported. Previous round: `components/editor/clipboard_image_{darwin,unix,windows}.go` (`clipboard_image_*.rs`, system readers now default as in Go `New`), `sidebar_resize.go` (`tui/sidebar_resize.rs`; root `view` now composites dialog/notification/completion layers via `lipgloss::Compositor::render`, banner masks), `notification_clipboard.go`, `notification_avoidance.go`, `image_support.go` (+ `with_image_writer`, settings sync), `scrollbar_pointer.go` (`update` wraps pointer tracking around `update_msg`). Deviation: `Compositor::render` splices ANSI lines with `ansi::cut` instead of an ultraviolet cell buffer.

# crates/tui (`ruagent-tui`) — renderers

Owner: `ru-tui`. Scope this round: `pkg/tui/styles`, `components/markdown`,
`components/latex`, `components/mermaid`, plus `pkg/mermaid` (parser, in
`crates/support/src/mermaid/` as INVENTORY maps it). Messages, dialogs, chat
page and app wiring are later waves (`ru-tui-core`/`ru-tui-chat` in WAVES.md).

Second round (this change): `tui::tea` (bubbletea v2 subset — `Cmd`/`Msg`/
`Model`/`View`, `batch`/`sequence`/`tick`/`raw`, ultraviolet-exact key codes,
headless `Program`) and `tui::bubbles::{key,help}` (docker-agent's only two
bubbles imports), with full test suites ported 1:1 from the Go tests.

Third round (in progress): the `ui/` sub-packages `leantui` needs, in
priority order — `types`/`streamcontent` (done), `toolcommon` (done) +
`tool` + `defaults`, `completion`/`elicitform`, `animation`/`spinner`
(done), `ansi` helpers, `messages` (Attachment landed — Step 2, `qw-a2`; rest of
the package with `glm-c1`)/`banner`/`service` (done)/`image`.

`components/spinner` — a hard prerequisite of `toolcommon`'s
`base.go`/`common.go` (`leantui/ui` consumes `ParseArgs`, `RenderTool`,
`WithRunningTime`, `FormatCostUSD` from it) — ports alongside the service
wave; `toolcommon` landed in the next increment. `tool` + `defaults`
landed in two increments: increment 1 = the factory/`Registry` +
`api` + `defaulttool` + `inline_images` views with their Go-test ports,
plus the `go-units` (`human_size`) and image marker-rendering
prerequisites; increment 2 = the 14 builtin components and
`defaults` (`defaults.NewRegistry` needs every component).
`completion`/`elicitform` are the next increments.

Dependencies: `ruagent-support`, `ruagent-core`, `ruagent-runtime`,
`ruagent-tools` (toolcommon's friendly-header `extract_description`),
`serde`/`serde_json` (plus crates.io: `regex`, `unicode-width` 0.1.14,
`unicode-segmentation`,
`serde_yaml`, `tokio`, `tokio-util`, `notify`, `rand` 0.8, `syntect`).
`ratatui`/`crossterm`/`pulldown-cmark`
are not needed yet: the Go renderers emit ANSI strings and the markdown
renderer is hand-written (no AST library), so they arrive with the widgets.

## Module map (Go → Rust)

| Go | Rust |
|---|---|
| `pkg/mermaid` | `ruagent_support::mermaid` (`model.rs`, `parser.rs`) |
| `pkg/tui/components/mermaid` | `tui::components::mermaid` (`render_graph.rs`, `render_primitives.rs`, `render_sequence.rs`, `render_subgraph.rs`) |
| `pkg/tui/components/latex` | `tui::components::latex` |
| `pkg/tui/components/markdown` | `tui::components::markdown` (`mod.rs` = block parser of `fast_renderer.go`, `inline.rs`, `codeblock.rs` (+`codeblock.go`), `sgr.rs`, `sanitize.rs`, `incremental.rs`) |
| `pkg/tui/styles` | `tui::styles` (`mod.rs` = `styles.go`, `theme.rs`, `colorutil.rs`, `agent_colors.rs`, `auto_theme.rs`, `composite.rs`, `fade.rs`, `hooks.rs`, `theme_watcher.rs`) |
| `charmbracelet/x/ansi` (subset) | `tui::ansi`: `strip`, `string_width`, `grapheme_width`, `first_grapheme_cluster`, `truncate`, `truncate_left`, `set_hyperlink`/`reset_hyperlink` (OSC 8, `hyperlink.go`) |
| `mattn/go-runewidth` | `tui::ansi::string_width` (grapheme) and `markdown::rune_width` (per rune) |
| `charm.land/lipgloss/v2` (subset) | `tui::lipgloss`: `Color`/`color()`, `Style` (attrs, colors, padding, margins, borders, width/height, align, inline, max width/height, `inherit`, `unset_*`, getters), `wrap` (`ansi.Wrap`), `width` (`size.go`), named borders |
| `charm.land/glamour/v2/ansi` style types | `tui::glamour` (only fields docker-agent sets) |
| `alecthomas/chroma/v2` styles | `tui::chroma` (`TokenType` hierarchy, `StyleEntry`, `parse_style_entry`, `Style::get` inheritance) |
| `charm.land/bubbletea/v2` (subset) | `tui::tea` (`key.rs` = ultraviolet `Key`/`KeyMod`/`keyTypeString`, `mod.rs` = `Cmd`/`Msg`/`Model`/`View`/messages/`batch`/`sequence`/`tick`/`raw`/`ProgressBar`, `program.rs` = headless `Program`) |
| `charm.land/bubbles/v2/{key,help}` (subset) | `tui::bubbles` (`key.rs` = `Binding`/`Help`/`Matches`, `help.rs` = `KeyMap` trait) |
| `pkg/tui/types` | `tui::types` (`Message`/`MessageType`/`ToolStatus`/`AssistantMedia` + constructors; `tools.*` from `ruagent-core`) |
| `pkg/tui/animation` | `tui::animation` (`mod.rs`, `coordinator.rs` = `Runtime`/`Scheduler`/legacy facade, `subscription.rs`, `transition.rs`, `hover.rs`, `spinners.rs`, `stopper.rs`, `durations.rs`, `animationtest.rs` = `Clock`) |
| `pkg/tui/components/spinner` | `tui::components::spinner` (`mod.rs` = `spinner.go`, `tests.rs` = `spinner_test.go` + `theme_refresh_test.go`) |
| `pkg/tui/components/toolcommon` | `tui::components::toolcommon` (`mod.rs`, `base.rs` = `base.go`, `common.rs` = `common.go`, `effort_gauge.rs` = `effort_gauge.go`, `hyperlink.rs` = `hyperlink.go`, `pluralize.rs`, `runewidth.rs`, `thinking.rs`, `tokencount.rs`, `truncate.rs` = `truncate.go`) |
| `pkg/tui/components/toolconfirm` | `tui::components::toolconfirm` (`mod.rs` = `toolconfirm.go`, `tests.rs` = `toolconfirm_test.go`) |
| `pkg/tui/commands` + `pkg/tui/commands/defaults` | `tui::commands` (`commands.rs` = `commands.go` `Parser`/`Item`/`Category`/`ArgumentCandidate`, parser-contract test inline; `commands/defaults.rs` = `defaults/commands.go` built-in palette items + `build_command_categories` behind the `CommandCategoriesSource` seam; tests in `commands/defaults_tests.rs` = the 4 Go test files) |
| `pkg/tui/dialog/common` | `tui::dialog::common` (`base.rs` = `base.go`, `dialog.rs` = `dialog.go`, `multi_choice.rs` = `multi_choice.go`; tests in `multi_choice_test.rs`, `theme_refresh_test.rs`, `transitions_test.rs`) |
| `pkg/tui/dialog/internal/testutil` | `tui::dialog::internal::testutil` (`commands.go`, test-only) |
| `pkg/tui/dialog/toolconfirmation` | `tui::dialog::toolconfirmation` (`tool_confirmation.rs` = `tool_confirmation.go`, `tool_rejection_reason.rs` = `tool_rejection_reason.go`, `scroll_view.rs` = scrollable tool-call slice of `components/messages/messages.go`; tests in `tool_confirmation_test.rs`, `transitions_test.rs`, `scrollbar_test.rs`) |
| `pkg/tui/dialog` (root, in progress) | `tui::dialog` (`base.rs` = `base.go`, `exit_confirmation.rs` = `exit_confirmation.go`, `interrupt_confirmation.rs` = `interrupt_confirmation.go`, `effort_picker.rs` = `effort_picker.go` + `effort_picker_test.rs`, `max_iterations.rs` = `max_iterations.go` + `max_iterations_test.rs`, `readonly_scroll_dialog.rs` = `readonly_scroll_dialog.go`, `skills.rs` = `skills.go` + `skills_test.rs`, `snapshot.rs` = `snapshot.go`, `tour_offer.rs` = `tour_offer.go` + `tour_offer_test.rs`; remaining root dialogs land per file) |
| `pkg/tui/service` | `tui::service` (`sessionstate.rs` = `SessionState`/`SessionStateReader`/`PauseState`/`SessionTitleEvent`, `staticsessionstate.rs`, `embeddedsessionstate.rs`; `supervisor`/`tabstate`/`tuistate` land with later waves) |
| `pkg/tui/streamcontent` | `tui::streamcontent` (`Identity`/`Tracker`/`Streams`) |
| `pkg/tui/image` | `tui::image` (`image.rs` = `image.go`, `image/probe.rs` = `probe.go`, `image/writer.rs` = `writer.go`; tests in `image_tests.rs`, `probe_tests.rs`, `writer_tests.rs`) |
| `pkg/tui/messages` | `tui::messages` (`mod.rs` = re-export seam; `session.rs` = `Attachment` from `session.go:10-29` — Step 2 in `qw-a2`; the rest of the Go package (`SendMsg`, session-lifecycle messages, `edit.go`, `input.go`, …) is owned by `glm-c1` per app.md PENDING #6) |
| `pkg/tui/components/tool` (increment 2, in progress) | `tui::components::tool` (`mod.rs` = `factory.go`, `api.rs` = `api/apitool.go`, `defaulttool.rs` = `defaulttool/render.go`, `inline_images.rs` = `inline_images.go`; batch A landed: `handoff.rs`, `codemode.rs`, `readfile.rs`, `writefile.rs`, `directorytree.rs`, `listdirectory.rs`; batch B landed: `searchfilescontent.rs`, `plantool.rs`, `transfertask.rs`, `readmultiplefiles.rs`, `todotool.rs` (component.go only — sidebar defers to the chat wave); batch C landed: `shell/` (`mod.rs` = `shell.go`, `preview.rs` = `preview.go` + an `x/ansi` `hardwrap` copy); remaining: editfile + the `defaults` bundle) |
| `github.com/docker/go-units` (`HumanSize`) | `tui::human_size` (decimal base-1000 sizes; every consumer — tool/api, dialog/file_picker, editor — lives in `crates/tui`) |
| `pkg/tui/elicitform` | `tui::elicitform` (`mod.rs` = `field.go` + `schema.go` + `validation.go`, `tests.rs` = `field_test.go` + `schema_test.go` + `validation_test.go`) |
| `pkg/tui/components/completion` | `tui::components::completion` (`mod.rs` = `completion.go`, `tests.rs` = `completion_test.go` + `circular_navigation_test.go` + `disabled_test.go`) |
| `pkg/tui/components/notification` | `tui::components::notification` (`mod.rs` = `notification.go`, `avoidance.rs` = `avoidance.go`, `tests.rs` = `notification_test.go`) |
| `pkg/tui/components/statusbar` | `tui::components::statusbar` (`mod.rs` = `statusbar.go`, `tests.rs` = `statusbar_test.go`) |
| `pkg/tui/components/tab` | `tui::components::tab` (`mod.rs` = `tab.go`) |
| `pkg/tui/banner` | `tui::banner` (`mod.rs` = `banner.go`, `canvas.rs` = `canvas.go`, `flock.rs` = `flock.go`, `render.rs` = `render.go`, `snow.rs` = `snow.go`, `tests.rs` = `*_test.go`) |
| `pkg/tui/components/tabbar` | `tui::components::tabbar` (`mod.rs` = `tabbar.go`, `tab.rs` = `tab.go`, `button_hover.rs` = `button_hover.go`, `tests.rs` = `tabbar_test.go`) |
| `pkg/tui/service/tuistate` | `tui::service::tuistate` (`tuistate.rs` = `store.go` + `store_test.go`) |
| `pkg/tui/service/tabstate` | `tui::service::tabstate` (`tabstate.rs` = `state.go` + `state_test.go`) |
| `pkg/tui/service/supervisor` | `tui::service::supervisor` (`supervisor.rs` = `supervisor.go` + `supervisor_test.go`) |
| `pkg/tui/components/scrollbar` | `tui::components::scrollbar` (`mod.rs` = `scrollbar.go`, `tests.rs` = `scrollbar_test.go`) |
| `pkg/tui/components/scrollview` | `tui::components::scrollview` (`mod.rs` = `scrollview.go`, `fade.rs` = `fade.go`, `visibility.rs` = `visibility.go`, `tests.rs` = `*_test.go`) |
| `pkg/tui/components/sidebar` | `tui::components::sidebar` (`mod.rs` = `sidebar.go`, `layout.rs` = `layout.go`, `collapsed_view.rs` = `collapsed_view.go`, `plans.rs` = `plans.go`, `tests/*` = `*_test.go`; also `tui::core::input`, `todotool::SidebarComponent`, `AgentDetails.thinking`) |
| `pkg/tui/components/message` | `tui::components::message` (`mod.rs` = `message.go`, `styled_lines.rs` = `styled_lines.go`, `tests.rs` = `*_test.go`; also `tui::markdowntransform`, `tui::image` markdown helpers) |
| `pkg/tui/components/tool/userprompt` | `tui::components::tool::userprompt` (`userprompt.rs` = `userprompt.go`) |
| `pkg/tui/components/tool/defaults` | `tui::components::tool::defaults` (`defaults.rs` = `defaults.go` + `defaults_test.go`; `editfile` excluded until `editfile::new` lands) |
| `pkg/tui/components/reasoningblock` | `tui::components::reasoningblock` (`mod.rs` = `reasoningblock.go`, `tests.rs` = `reasoningblock_test.go`; also `layout::Model` optional-view/stop hooks, `image::from_tool_result`, `TickMsg: Default`) |
| `pkg/tui/components/transcript` | `tui::components::transcript` (`mod.rs` = `transcript.go`, `tests.rs` = `transcript_test.go`) |
| `pkg/tui/components/workblock` | `tui::components::workblock` (`mod.rs` = `workblock.go`, `disclosure.rs` = `disclosure.go`, `tests/*` = `workblock_test.go` + `compact_preview*_test.go` + `child_body_width_test.go` + `nested_thinking_width_test.go` + `preview_lifecycle_regression_test.go` + `preview_retirement_test.go`) |
| `pkg/tui/components/tour` | `tui::components::tour` (`mod.rs` = `tour.go`, `steps.rs` = `steps.go`, `tour_test.rs` = `tour_test.go`) |
| `pkg/tui/recorder` | `tui::recorder` (`mod.rs` = `recorder.go`, `generate.rs` = `generate.go`, `write.rs` = `write.go`, tests in `recorder_test.rs`/`generate_test.rs`/`write_test.rs`) |

## Patterns and mapping

- Package-level style variables rebuilt by `ApplyTheme` → one immutable
  `styles::Styles` snapshot behind a `RwLock<Arc<_>>`; `styles::current()`
  reads it, `apply_theme` swaps it, then rebuilds agent colors, clears the
  composite cache, bumps `theme_generation()` and runs `on_theme_change`
  hooks (Go `init` applies the default theme; Rust applies it lazily on
  first read).
- `themeRegistry` + `defaultRegistry` atomic pointer → `ThemeRegistry` +
  `default_registry()`/`swap_default_registry()`. `fs.FS` → `ThemeFs` trait
  with `MapFs` (fstest.MapFS) and `DirFs`. Generation counter guards stale
  cache repopulation exactly like Go.
- `//go:embed themes/*.yaml` → `include_str!` table; YAML via `serde_yaml`
  with the Go yaml tags as field names.
- fsnotify watcher + `context.Context` → `notify` + tokio mpsc +
  `CancellationToken`; callback returns a future (Go's is synchronous and
  receives the ctx).
- `sync.Pool` parser reuse → a fresh `Parser` per render.
- Markdown style cache invalidated through `styles::on_theme_change`
  (registered on first use instead of package `init`).

## Deviations

1. **Mermaid parser location**: `pkg/mermaid` lives in `crates/support`
   (coordinator decision; INVENTORY maps it to `support::mermaid`).
2. **Invalid UTF-8 / raw C1 bytes**: Rust `&str` cannot hold them. Go's
   handling of raw 8-bit C1 controls and invalid sequences in
   `sanitizeForTerminal`/`containsHiddenControl` is unreachable; UTF-8
   encoded C1 (U+0080–U+009F) is still normalized. Test rows that need raw
   bytes are skipped (ledger below).
3. **LaTeX byte-level whitespace**: Go's `unicode.IsSpace(rune(byte))` treats
   the continuation bytes 0x85/0xA0 as spaces and can split multi-byte
   characters; the Rust parser only treats ASCII whitespace as spaces there
   (inline-math delimiter checks in markdown keep Go's byte semantics since
   they do not slice).
4. **Syntax highlighting**: chroma lexers → syntect (Sublime syntaxes).
   Scopes map onto chroma token types (`codeblock.rs::token_type`) so the
   theme's chroma colors apply; whitespace, ASCII punctuation (in text/name
   tokens) and URLs are split out like chroma's lexers so code wrapping
   matches. Exact SGR bytes of highlighted code can differ from Go; visible
   text and layout match on the corpus (entries flagged `strip`).
5. **Syntax cache**: Go's 128-entry LRU → 128-entry map cleared when full
   (`pkg/lrucache` is not ported yet).
6. **`lipgloss.Wrap` pen replay**: Go re-serialises the SGR pen state at
   inserted newlines; Rust replays the raw SGR sequences seen since the last
   reset. Visible output is identical; bytes differ only when a style spans a
   wrap inside `Style::render` with a width (not used by the renderers).
7. **Not covered in the lipgloss subset**: transforms, hyperlinks, border
   gradient blends, custom padding/margin characters, tab width overrides,
   colour profile downsampling.
8. **User config**: `pkg/userconfig` (`ruagent-platform::userconfig`) is not
   compiled yet, so `ResolveThemeRef`, `SaveThemeToUserConfig` and
   `GetPersistedThemeRef` go through a `UserConfigStore` trait installed with
   `set_user_config_store`; without one, settings are empty and saving fails.
9. **`compaction.DefaultThreshold`** is duplicated as
   `COMPACTION_DEFAULT_THRESHOLD = 0.9` (runtime crate is above the renderers).
10. **Errors**: Go `(string, error)` renderers never fail; Rust returns
    `String` / `(String, Vec<CodeBlock>)`. Latex/mermaid `(string, bool)` →
    `Option<String>`.
11. **Test isolation**: Go runs style-mutating tests sequentially; Rust tests
    run in parallel threads, so they hold `styles::test_lock()`.
12. **`tea.Program` is headless**: no TTY input decoding, no renderer; frames
    go through `ProgramOptions::on_frame` (only called when a hook is
    attached — `tuitest` records frames in its `CaptureModel` wrapper
    instead) and `tea.RawMsg` strings through `on_raw`. Messages arrive via
    `ProgramHandle` (buffered, dropped after stop — Go blocks instead).
13. **`RawMsg` payload**: Go's `RawMsg.Msg any` is `fmt.Sprint`ed by the
    renderer; the Rust subset carries a `String` directly.
14. **`ProgressBarState` is an enum**: Go's out-of-range state values read
    back as `"Unknown"`; the enum makes those unrepresentable.
15. **Key codes match ultraviolet exactly** (the `dgageot/ultraviolet` fork
    docker-agent uses): the full `KeyExtended` block including keypad,
    Kitty, media, volume, modifier and ISO keys, and the complete
    `keyTypeString` table. Invalid scalar values render as U+FFFD like Go's
    `strings.Builder.WriteRune`.
16. **`help.Model` rendering is not ported**: docker-agent renders help
    through its own dialog (`pkg/tui/dialog`), only the `help.KeyMap`
    contract is needed. Bubbles widgets (textinput, textarea, viewport…)
    arrive with the components that need them.
17. **`tea.Every` not ported**: docker-agent never calls it; its
    wall-clock-boundary sync has no tokio equivalent yet.
18. **`tui::types` field/type names**: Go `Message.Type` → `kind` (keyword;
    matches the `ToolCall.kind` precedent for `type` fields);
    `*time.Time` → `Option<SystemTime>`; `*int` → `Option<usize>`; Go
    `*Message` constructors return owned `Message`.
19. **`AppendToolOutput` tail**: Go slices raw bytes and can split a rune;
    the Rust tail start rounds forward to the next `char` boundary (always
    valid UTF-8, same size bound). The unreachable `tailSize <= 0` guard is
    omitted (`MAX_LIVE_TOOL_OUTPUT_SIZE` > label length by construction).
20. **`tui::image`**: `LoadMarkdownReference` is async and takes a
    `Context` for request cancellation; `load_markdown_reference`'s name
    fallback uses `Path::file_name`. Markdown image extraction is
    hand-rolled rather than Goldmark-based. `Writer` takes `&mut self`
    (borrow checker replaces Go's mutex), owns its output, and its marker
    rendering is serialized by `image::test_lock` in tests.
21. **Animation `Scheduler` is dyn-compatible**: Go's `scheduler` interface
    methods are non-generic; Rust's `Fn(SystemTime) -> Msg` was boxed into
    `Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>` for `tick`, so
    `animationtest::Clock`/manual schedulers can be used as `Arc<dyn Scheduler>`.
22. **Animation test clocks**: Go's `synctest`-based `clock` →
    `animationtest::Clock` (deterministic, run-time `now`); manual-scheduler
    tests stamp delivery with `now` read at run time (`ManualScheduler`);
    pause tests stamp delivery with `now + delay` (`PauseScheduler`);
    wall-clock tests use `#[tokio::test(start_paused = true)]` so
    `tea::tick` sleeps resolve instantly. `Cmd` is single-shot in Rust, so
    the `advance` helper consumes it and returns the successor (Go's
    `tea.Cmd` is re-callable).
23. **Legacy-facade tests serialize on an async-aware lock**: Go resets the
    package-level facade runtime per test (`resetLegacyRuntime`); the Rust
    port uses `reset_legacy_runtime(Runtime::new())` under
    `tokio::sync::Mutex::const_new` because `clippy::await_holding_lock`
    forbids `std::sync` guards across await points.
24. **`service` nil receivers and evaluation costs**: Go's nil-receiver
    defaults (`ExpandThinking` → true, `PauseState` → `PauseNone`,
    `ApplyTitleEvent` → false) are unreachable in Rust (no nil receiver for
    a concrete state). `collectAgentCosts` includes persisted
    `session::Item.evaluation` costs, matching Go's evaluator branch and
    `TestSessionStateRestoredEvaluatorCosts`. The separate transient message
    and evaluation usage-history APIs remain unported in `ruagent-runtime`;
    cost-dialog and page/chat tests that require those histories stay skipped
    (Deviation 58). `SessionState` guards its fields with a `std::sync::Mutex`
    (Go shares a `*SessionState`); every access is short and synchronous,
    so no guard spans an await point. `SessionTitleEvent` is a TUI-facing
    struct carrying `TitleSource`; the runtime's `Event::SessionTitle`
    keeps the source as a string and converts via `TitleSource::parse` at
    the boundary. `NewSessionState` reads the view toggles from
    `userconfig::interface_settings()` (a new `UserConfigStore::interface`
    hook; defaults `split_diff_view: true`, `expand_thinking: false` match
    Go's getters). `PreviousMessage`/`SetPreviousMessage` take owned
    `Option<Message>` (Go `*types.Message`, Deviation 18 precedent).
25. **Spinner copy/palette/nextafter mechanics**: Go copies a
    `*spinner` by pointer, so every copy shares one
    `animation.Subscription`; the Rust port shares it through
    `Arc<Mutex<Subscription>>` so `Clone` behaves identically (stopping
    any copy stops the shared subscription —
    `TestSpinnerCopyDoesNotLeakAnimationSubscription`). Go's `View`
    compares `frameTheme` by pointer; the port compares palette
    *values* (the styled frames depend only on values, so the output is
    identical). `math.Nextafter(x, math.Inf(1))` becomes `next_up`
    (bit-pattern +1 for finite non-negative f64 — exact for the light
    sweep's inputs); Go's `%` on `time.Duration` has no std `Rem`
    counterpart, so the phase reduces in nanos. `newSpinner`'s nil
    runtime panic is unreachable (`Arc`-bound runtime; same treatment as
    `animation::Subscription`). Default-message choice uses `rand` 0.8
    (new dep; Go `math/rand/v2` `rand.IntN`). The theme-mutating tests
    serialize on a `tokio::sync::Mutex` (Deviation 23 precedent — the
    dots-cache test holds the lock across await points).
26. **Additive `Frames::get`**: `animation::Frames` (merged earlier)
    gains a `get(index) -> Option<&str>` accessor so `spinner` can
    pre-render its styled-frame cache and the tests can walk the chat
    frame set. Additive only; no behaviour change.
27. **`toolcommon::Base` message sharing**: Go's `Base` holds a
    `*types.Message` and callers mutate it after construction (base_test
    reassigns `StartedAt` through the alias). Rust shares the message
    behind `Arc<Mutex<Message>>`; critical sections are short and
    synchronous (Deviation 24 precedent). Tests reassign fields through
    the lock.
28. **`toolcommon` widths**: `isize` mirrors Go's `int` inside functions
    (renderers compute negative intermediate widths; the ported tests
    pass negative widths). `Base`/public `Sizeable` surface keep
    `usize`, converted after Go's `<= 0` guards. Go's lipgloss stores
    `Width` values as-is and ignores non-positive widths at render; the
    Rust builder takes `usize`, so `render_tool` applies `.width()` only
    when `width > 0`.
29. **`Renderer`/`CollapsedRenderer` are boxed closures**: Go's bare
    func types become `Arc<dyn Fn(&Message, &mut Spinner, &dyn
    SessionStateReader, isize, isize) -> String + Send + Sync>`. The
    `&mut Spinner` is required because `Spinner::view(&mut self)` mutates
    the theme cache. `Base::collapsed_view` is an inherent `&mut self`
    method rather than a `CollapsedViewer` trait impl — the trait takes
    `&self` but Go's `CollapsedView` mutates the render cache, and no
    Rust consumer of the trait exists yet.
30. **`parse_args` returns `Result`**: Go's `ParseArgs` returns the zero
    value of `T` alongside the error; Rust's `Result` only carries `T`
    on success. Callers check the error first, so behaviour matches.
    Ported test structs need `#[serde(default)]` fields (Go structs
    tolerate missing fields via zero values).
31. **`format_tool_result` JSON round-trip**: Go unmarshals into
    `map[string]any` and re-marshals with sorted keys and 2-space
    indent; workspace `serde_json` uses `preserve_order` and does not
    HTML-escape, so the port sorts keys recursively and escapes
    `<`/`>`/`&` as `\u003c`/`\u003e`/`\u0026` to match `encoding/json`.
    Go's `float64` round-trip can re-render exotic numbers differently
    than serde_json's number preservation.
32. **`render_tool` shared tail factored out**: Go duplicates the
    args/result/warning tail in the friendly-header and normal branches;
    the Rust port factors it out (`render_friendly_header` returns
    `Option<String>` in place of Go's `(string, bool)`). Go's
    `TrimSuffix(rendered, "\n")` removes ONE trailing newline →
    `strip_suffix('\n')`, not `trim_end_matches`.
33. **`rune_width` fast path**: Go optimizes ASCII/control/Latin ranges
    before falling back to `displaywidth`; the Rust port mirrors it with
    `unicode_width::UnicodeWidthChar` (dep already present). For a lone
    rune the per-character width equals Go's grapheme measurement.
34. **`ThinkingDescription` overflow**: Go's `ParseInt` ignores the error
    and leaves `n` at the clamped maximum on ERANGE; Rust's
    `parse().unwrap_or(0)` yields 0. Only reachable with a >18-digit
    numeric label (no test coverage either side).
35. **`tool` builders are `Option`-based**: Go's `Builder` returns a
    nil-able `layout.Model`; the Rust `Builder` returns
    `Option<Box<dyn Model>>` — `None` (Go's nil) falls through to the
    generic renderer *without* trying the next tier, matching Go. The
    builtin component builders always return `Some`. Go's
    `(*Registry).New` becomes `Registry::new_view` because
    `Registry::new` is the constructor mapping to Go's `NewRegistry`;
    the free fn `tool::new` is Go's `tool.New`.
36. **`assert.Same` → behavioural equivalence**: Go's factory tests
    assert pointer identity (`assert.Same(t, selected, inner)`);
    `Box<dyn Model>` is not pointer-comparable, so the ported tests
    record the builder label + call log + init counter in shared state
    and compare the rendered view against the label / the generic
    renderer's output.
37. **Theme-race test comparisons**: Go's tests compare raw `View()`
    strings; the Rust test binary shares the global theme across
    parallel tests (`styles`/`spinner` tests call `apply_theme`
    mid-run), so `test_registry_defaults` and `test_registry_dispatch`
    compare `ansi::strip`-ped text — the renderer selection is the
    behavioural contract. Marker assertions stay on the raw render
    (`strip` also removes the APC marker sequences).
38. **`inline_images` lacks the optional-view dispatch**: Go duck-types
    an `ExpandedView()` on the inner model and re-dispatches
    `StopAnimation` through it; no Rust trait exists for either yet, so
    `InlineImagesModel` carries inherent `expanded_view`/`collapsed_view`
    methods (`#[allow(dead_code)]`; the expanded form renders the
    regular view — the inner model has no distinct expanded form yet).
    The chat wave wires expanded reasoning blocks and teardown.
39. **`human_size` placement and the `%e` branch**: `units.HumanSize`
    lands in `tui::human_size` (all go-units consumers are inside
    `crates/tui`). Only the fixed-notation branch of Go's `%.*g` is
    implemented — the `%e` branch (exp < -4 or exp >= precision) is
    unreachable for `len()`-derived sizes and has no Go test coverage.
    Cross-checked against a real Go binary (e.g. `%.4g` of 12.345 →
    `12.35`, since the nearest double is 12.3450000000000006…).
40. **`decode_arguments` streaming + duplicates**: Go's `json.Decoder`
    token loop accumulates duplicate keys in order and ignores trailing
    content after the top-level `}`; the port uses a raw
    `serde_json::Deserializer` with a custom `KvListVisitor` (UFCS
    `serde::Deserialize::deserialize`, the `programresume` precedent)
    preserving duplicates and ignoring trailing content.
    `format_value` mirrors `encoding/json`'s key sorting and `<`/`>`/`&`
    HTML escaping (serde_json `preserve_order` does neither); Go's
    `float64(42)` renders as `42`, matching serde_json's preserved
    integer literal (Deviation 31's exotic-number caveat applies).
    `renderingDisabled` is global process state, so the toggle is not
    unit-tested (it would race the parallel marker tests).
41. **`handoff.Args` is a local mirror**: the `ruagent-tools` handoff
    module carries only the tool-name constant, and `crates/tools` is
    outside this wave's file scope, so `handoff.rs` defines a
    wire-compatible `#[derive(Deserialize)] struct HandoffArgs { agent }`
    (Go `handoff/types.Args`). Go's `sessionState != nil` guard in
    `handoff.render` is dropped — the `Arc` receiver is never nil
    (Deviation 24 precedent).
42. **Codemode's `ExpandedView` assertion is structural**: Go's test
    asserts `View() == ExpandedView()` via an interface type-assertion;
    `Base::expanded_view` is an inherent method unreachable through
    `Box<dyn Model>` (no dyn upcasting), and codemode does not override
    expansion — Go's `Base.ExpandedView` also just returns the regular
    view — so the port drops the runtime assertion.
43. **`transfertask.Args` is a local mirror**: same rationale as
    Deviation 41 — `transfertask.rs` defines a wire-compatible
    `TransferTaskArgs { agent, task, expected_output }` (Go
    `transfertask/types.Args`; `expected_output` is carried for wire
    fidelity but the renderer never reads it, matching Go). Go's
    `sessionState != nil` guards in `transfertask.render` are dropped
    (Deviation 24 precedent). Plantool's `%q` title quoting becomes
    JSON string quoting (`serde_json::Value::String`) — identical for
    the printable-ASCII cases the tests exercise; exotic control
    characters escape per JSON rather than Go rules.
44. **Todotool sidebar metadata**: `todotool.rs` now includes Go's sidebar
    rendering and cache behavior; five of the six `sidebar_test.go` tests are
    ported. `TestSetTodosRedactedMetadata` remains skipped because its fixture
    requires `ruagent-hooks` builtins (`redact_secrets` and `portcullis`), while
    `ruagent-tui` has no hooks dependency. Adding the test requires a
    `Cargo.toml`/`Cargo.lock` dependency change outside this package's scope.
45. **Shell preview highlighting uses syntect, not chroma lexers**: Go's
    `preview.go` tokenizes with `lexers.Get(language)` (chroma). The Rust
    tree ports no chroma lexers; `markdown/codeblock.rs` established the
    tree-wide precedent — syntect (Sublime syntaxes) plus a
    scope→chroma-token mapping. `shell/preview.rs` duplicates that mapping
    table and `chroma_to_lipgloss` (markdown/ is outside this wave's file
    scope); every interpreter language (python, javascript, bash, ruby,
    perl) resolves in syntect's default set. Go's
    `lipgloss.NewStyle().TabWidth(-1)` has no Rust counterpart — token
    styling goes through `markdown::build_ansi_style` (prefix/suffix wrap
    preserves tabs) and `command_preview` expands tabs afterwards, as Go
    does. Caveat: lipgloss renders underlined text unstyled (the NUL-marker
    extraction), so chroma entries with underline render color-only —
    chroma themes rarely set it. The preview regexes spell Go's ASCII-only
    `\w` as explicit `[0-9A-Za-z_]` classes.
46. **`hardwrap` is a local copy in `shell/preview.rs`**: Go's
    `commandPreview` calls `x/ansi`'s `ansi.Hardwrap`. The tree's only
    port is `crates/leantui/src/shims/ansi.rs` (itself a port of
    `x/ansi@v0.12.0` `wrap.go`, with the VT-parser state machine replaced
    by an escape scanner); `tui` cannot depend on `leantui`, so the shell
    module carries its own copy under the same deviation.
47. **The shell theme-refresh test drives the theme directly**: Go's
    `theme_refresh_test.go` sends `messages.ThemeChangedMsg{}`; the
    tree's `messages` module has no such message and `Base` handles no
    theme-change message — instead the themed spinner
    (`Spinner::new_themed`) re-renders its styled frames inside `view()`
    when the palette changes. The Rust test applies the themes directly
    and re-renders; it holds `styles::test_lock()` and restores the
    ambient theme from a Drop guard (Go's `t.Cleanup`), so a failed
    assertion cannot leak the light theme into later tests.
49. **`Transcript` message ownership and `update` fanout**: Go stores
    `[]*types.Message` shared with its views; the Rust `MessageView` owns a
    `Message` value and tool views hold `Arc<Mutex<Message>>`, so
    `Transcript` stores `Arc<Mutex<Message>>` and passes a snapshot to
    `MessageView` (re-sent via `set_message` after every content mutation).
    `messages()` returns the backing `&[Arc<Mutex<Message>>]` (Deviation 18
    precedent). `tea.Msg` is a non-cloneable boxed value: with one view
    `update` moves the original box (preserving arbitrary message types);
    with several views it reconstructs the clonable messages the ported
    views consume (`TickMsg`, `ThemeChangedMsg`, `ImageRenderingChangedMsg`,
    `WindowSizeMsg`, `MarkdownImagesLoadedMsg`) per view and drops unknown
    non-cloneable payloads (Go forwards every `tea.Msg` value to all views).
    `with_tool_renderers` takes `Arc<Registry>` (Go shares a pointer).

50. **WorkBlock adaptation details**: child reuse detects the same view with
    `Arc::ptr_eq` on `ChildView` (Go's interface pointer identity);
    `mouse_at`/`wheel_at`/`source_at`/`source_column_at` take non-negative
    `usize` coordinates per `layout::Model` (Go's `int` can be negative;
    captured forwards clamp with `saturating_sub`, while hover keeps Go's
    `-1` sentinel via `isize`); `fade_preview` encodes the blended color
    through `styles::rgb_to_color`, which rounds channels (Go's conversion
    truncates); the child `is_toggle_at` fallback lives in the trait default
    (Deviation 42 precedent); `bounded_excerpt` takes a lossy UTF-8 prefix
    at 4096 bytes instead of slicing Go's byte-oriented string; tests hold
    `styles::test_lock()` and use an in-memory scheduler/child harness
    (`tests/helpers.rs`); Go's
    `BenchmarkCollapsedThousandChildrenHeaderFoldAndExpandedCachedHover`
    is skipped (no Rust benchmark counterpart).

51. **Toolconfirm and `dialog/common` adaptation**: `Decision::resume` returns
    `ruagent_runtime::runtime::ResumeRequest` values instead of Go's runtime
    event types; permission helpers delegate to `ruagent-tools`; dialogs are
    boxed `Box<dyn Dialog>` trait objects and the trait adds `as_any_mut` for
    test downcasts (Go type assertions); `OpenDialogMsg.originating_event`
    stores `Option<Msg>` because the Rust `tea::Msg` is a non-cloneable boxed
    value; `Broadcastable` is a marker trait; `BaseDialog` implements
    `Sizeable` by converting `usize`/`i32`; `MultiChoiceDialog` reuses
    `core::input::Text` for the custom field. Go's `TestMain` lifecycle hook
    is unnecessary because Rust tests restore themes under
    `styles::test_lock()`.

52. **`dialog/toolconfirmation` adaptation details**: the runtime event is a
    local `ToolCallConfirmationEvent` snapshot with `from_runtime_event`
    extracting `Event::ToolCallConfirmation` (Go passes a runtime event
    struct); `ConfirmationSessionState` is a trait implemented for
    `SessionState` and `EmbeddedSessionState`, bridged to
    `SessionStateReader` through `ReaderAdapter` because Rust has no
    trait-object upcasting; `ScrollableMessages` wraps `Transcript` directly
    instead of the full `messages.Model` (Go deferred tails, sticky work,
    selection and group layout are not needed by the dialog; `pending_init`
    keeps the command that issuing the tool call returns because `Transcript`
    has no init hook), and `update` returns
    `(Option<Box<dyn ScrollableMessages>>, Cmd)` because `tea::Msg` is
    consumed and Go may replace the model; the replacement test uses a
    shared `Arc<Mutex<Vec<String>>>` log and `cfg(test)` `as_any` instead of
    Go's `tea.Msg` equality/`assert.Same`; geometry uses explicit `i32`
    conversions; all 22 tests hold `styles::test_lock()` and the scrollbar
    test uses a deterministic `Scheduler` clock.

53. **`dialog/internal::testutil`**: the test-only helpers mirror Go's
    `commands.go`; `run_cmd` drives a current-thread tokio runtime to run the
    command, `find_msg` clones a downcast value, and `sequence_commands`
    unpacks `SequenceMsg` into its un-run children.

54. **Root `dialog` package layout**: Go keeps every root dialog file in one
    `dialog` package; Rust mirrors the file layout as `dialog::<file>`
    modules with public constructors/messages re-exported from `dialog`.
    `base.rs` re-exports the `dialog::common` aliases and helpers, adds
    `close_with_elicitation_response` (using `ElicitationResponseMsg` and
    `Map<String, Value>` content), and hosts `picker.go`'s
    `close_dialog_cmd` until `picker.rs` lands. Confirmation dialogs use
    `update_confirmation`'s generic confirmed-message parameter instead of
    Go's `any` message.

55. **`dialog/effort_picker`**: Rust models Go's empty/unknown current effort
    level as `Option<Level>` (`None`) rather than a sentinel string. The
    selection result carries `SetThinkingLevelMsg { level }` with the chosen
    level's `as_str()`.

56. **`components/tour`**: `Model::observe` takes `&Msg` (Go's `tea.Msg` is a
    shared interface value), so the tour never consumes the message. The
    command palette check uses a shared `Dialog::is_command_palette(&self)`
    hook (same pattern as `is_login_dialog`/`is_exit_confirmation`) instead of
    Go's `IsCommandPalette(dialog)` type assertion, which needs `&mut` to call
    `as_any_mut`. Go's nil `*Model` receiver test adapts to the zero value
    (`Model::default()`), which is inactive and safe. The legacy
    `"approve-session"` resume verb is constructed through
    `ResumeType::parse` because the Rust `ResumeRequest::kind` is already a
    typed `ResumeType`. The layer-position test reads the public
    `Layer::{x,y,content}` fields with `lipgloss::width/height` (Go's
    `GetX`/`GetY`/`Width`/`Height`).

57. **Input blink identity and clock**: Go addresses `BlinkMsg` to an input
    pointer; movable Rust inputs carry unique blink IDs. Blink deadlines use
    tokio's clock, and the two `synctest` tests use paused-time tokio tests.
    `messages::Model` receives cursor-change callbacks through an atomic dirty
    flag; consuming that flag increments `visual_generation` before replacing
    only the inline-edit overlay, preserving the transcript buffers.

58. **Transient cost histories remain runtime work**: eight cost-dialog tests
    and two page/chat evaluation-usage tests require
    `Session::{add_message_usage_record, add_message_usage_record_for_session,
    message_usage_history_snapshot, add_evaluation_usage_record,
    evaluation_usage_history_snapshot, evaluation_usage_history_count}` and
    Go's auxiliary-usage item. `ruagent-runtime` has none of these APIs, so the
    TUI cannot reproduce remote-chat fallback, history deduplication, or the
    history-based cache key. Persisted `Item::evaluation` costs are supported
    separately (Deviation 24).

59. **Image-output guard integration is cross-crate**:
    `TestImageOutputGuard_RuntimeToTUI_RejectsBeforeDispatchAndClearsSpinner`
    imports the Gemini provider to prove pre-dispatch rejection before feeding
    the resulting runtime error to chat. `ruagent-tui` deliberately has no
    `ruagent-model` dependency, and adding the required dev dependency needs
    forbidden `Cargo.toml`/`Cargo.lock` changes. The provider guard and its
    error-format seam are covered in `ruagent-model`; this TUI integration test
    remains skipped until the dependency is approved.

## Verification against Go

- latex: 7 Go goldens byte-exact; extra edge cases cross-checked with a Go
  program (same outputs).
- mermaid: 34 Go goldens byte-exact.
- lipgloss: 29 `Style.Render` cases captured from lipgloss v2.1.1 byte-exact
  (`lipgloss/tests.rs`).
- markdown: `testdata/corpus.json` = 46 inputs rendered by the Go
  `FastRenderer` (headings, inline styles, links, footnotes, lists, nested
  quotes, tables incl. wrapping/compact, fences, mermaid, latex, SGR, CRLF,
  width 0, and `streaming_benchmark.md` at widths 80/40). All byte-exact
  except the 3 highlighted entries, which match on visible text.

## Test ledger

Status: P = ported, A = adapted, S = skipped. Rust paths are relative to the
module `tests` directory.

### pkg/mermaid (`crates/support/src/mermaid/tests.rs`)

| Go test | Rust | Status |
|---|---|---|
| TestParseFlowchartSubgraphs | parse_flowchart_subgraphs | P |
| TestParseFlowchartAssignsRepeatedNodeToNestedSubgraph | parse_flowchart_assigns_repeated_node_to_nested_subgraph | P |
| TestParseFlowchartBuildsGraph | parse_flowchart_builds_graph | P |
| TestParseSequenceDiagramSeparatesReturnArrowFromParticipantID | parse_sequence_diagram_separates_return_arrow_from_participant_id | P |
| TestParseSequenceDiagramPreservesNotesAndMessagesInTimelineOrder | parse_sequence_diagram_preserves_notes_and_messages_in_timeline_order | P |
| TestParseSequenceDiagramWithOnlyNotes | parse_sequence_diagram_with_only_notes | P |
| TestParseStateDiagram | parse_state_diagram | P |
| TestParseStateDiagramDirection (4 rows) | parse_state_diagram_direction | P |
| TestSplitMermaidStatementsHonorsQuotedAndDelimitedSemicolons | split_mermaid_statements_honors_quoted_and_delimited_semicolons | P |
| TestParseMermaidRejectsUnsupportedOrIncompleteInput | parse_mermaid_rejects_unsupported_or_incomplete_input | P |
| TestMermaidFlowchartDirective (12 rows) | mermaid_flowchart_directive_table | A (row `"\xff style"` skipped: invalid UTF-8) |
| — | parse_empty_and_comment_only_input_is_invalid, parse_sequence_without_events_is_invalid, parse_unicode_labels_and_escaped_quotes, parse_br_tags_become_spaces | new |

### components/latex (`components/latex/tests.rs`)

| Go test | Rust | Status |
|---|---|---|
| ExampleRender | example_render | P |
| TestRender (7 goldens) | render_goldens | P |
| TestRenderRejectsUnsupportedAndMalformed | render_rejects_unsupported_and_malformed | P |
| — | render_empty_and_trailing_backslash, render_non_ascii_command_is_rejected_without_panicking, render_cases_environment, render_misc_commands | new (Go-verified) |

### components/mermaid (`components/mermaid/tests.rs`)

| Go test | Rust | Status |
|---|---|---|
| TestRender (34 goldens) | render_goldens | P |
| TestBoxPartsAccountsForEmojiGraphemeWidth | box_parts_accounts_for_emoji_grapheme_width | P |
| TestWriteMermaidCanvasKeepsEmojiGraphemeClustersTogether | write_canvas_keeps_emoji_grapheme_clusters_together | P |
| TestBoxPartsUsesRoundedCorners | box_parts_uses_rounded_corners | P |
| TestWriteMermaidCanvasAccountsForWideAndCombiningRunes | write_canvas_accounts_for_wide_and_combining_runes | P |
| TestFindMermaidTextBoundsMatchesWholeNodeLabel | find_text_bounds_matches_whole_node_label | P |
| — | render_rejects_unsupported_and_invalid, render_tiny_widths_do_not_panic | new |

### styles (`styles/tests/*.rs`)

| Go test | Rust | Status |
|---|---|---|
| TestAgentBadgeStyleFor_UsesRegisteredOrder | agent_colors::agent_badge_style_for_uses_registered_order | P |
| TestAgentBadgeStyleFor_UnknownAgentReturnsFallback | agent_badge_style_for_unknown_agent_returns_fallback | P |
| TestAgentBadgeStyleFor_WrapsAroundPaletteSize | agent_badge_style_for_wraps_around_palette_size | P |
| TestAgentBadgeStyleFor_EmptyRegistryReturnsFallback | agent_badge_style_for_empty_registry_returns_fallback | P (+accent fallback) |
| TestSetAgentOrder_UpdatesRegistry | set_agent_order_updates_registry | P |
| TestAgentBadgeStyleFor_ProducesDifferentStylesPerIndex | agent_badge_style_for_produces_different_styles_per_index | P |
| TestAgentBadgeStyleFor_Deterministic, TestAgentAccentStyleFor_Deterministic | agent_styles_are_deterministic | P |
| TestAgentBadgeColorsFor_HasFgAndBg | agent_badge_colors_for_has_fg_and_bg | P |
| TestSetAgentOrder_PopulatesCache | set_agent_order_populates_cache | P |
| TestInvalidateAgentColorCache_RebuildsCachedStyles | invalidate_agent_color_cache_rebuilds_cached_styles | P |
| TestAgentBadgeStyleFor_UsesCachedStyle | agent_badge_style_for_uses_cached_style | P |
| TestAllBuiltinThemes_AgentBadgeContrast | all_builtin_themes_agent_badge_contrast | P |
| TestAllBuiltinThemes_AgentAccentContrast | all_builtin_themes_agent_accent_contrast | P |
| TestAllBuiltinThemes_AgentBadgeDistinctness | all_builtin_themes_agent_badge_distinctness | P |
| TestAllBuiltinThemes_AgentAccentDistinctness | all_builtin_themes_agent_accent_distinctness | P |
| TestAgentColorAuditReport | agent_color_audit_report | A (prints with --nocapture) |
| — | set_agent_order_same_order_keeps_generation | new |
| TestTerminalPolarityDefaultsToDark | auto_theme::terminal_polarity_defaults_to_dark | P |
| TestAutoThemeEnabledRoundTrip | auto_theme_enabled_round_trip | P |
| TestResolveThemeRefPassesThroughConcreteRefs | resolve_theme_ref_passes_through_concrete_refs | P |
| TestResolveThemeRefAutoDefaults | resolve_theme_ref_auto_defaults | P |
| TestResolveThemeRefAutoHonorsConfiguredPair | resolve_theme_ref_auto_honors_configured_pair | A (fake `UserConfigStore` instead of config.yaml) |
| TestDefaultLightThemeLoads | default_light_theme_loads | P |
| TestUserThemeNamedAutoListsUnderUserPrefix | user_theme_named_auto_lists_under_user_prefix | A (registry with temp themes dir instead of `paths.SetDataDir`) |
| TestDefaultLightThemeContrast (25 checks) | default_light_theme_contrast | P |
| TestEmphasisStylesReadableOnLightTheme | emphasis_styles_readable_on_light_theme | P |
| — | save_and_get_persisted_theme_ref | new |
| colorutil_test.go (32 tests) | colorutil::* (parse_hex_rgb_*, rgb_to_hex_*, linearization_roundtrip, relative_luminance_*, contrast_ratio_*, best_foreground_hex_picks_highest_contrast, rgb_to_hsl_primaries_and_gray (4 Go tests), hsl_to_rgb_roundtrip, muted_contrast_fg_dark_and_light_bg (2), ensure_contrast_* (2), generate_badge_palette_length_and_distinct (2), generate_accent_palette_correct_length, generate_badge_palette_dark_vs_light, color_distance_cie76_cases (3), color_to_rgb_known_values, default_agent_hues_length_and_range (2), rgb_to_color_has_components, lab_f_below_threshold) | P (some Go tests merged into one Rust test) |
| — | derive_emphasis_bg_passes_through_invalid_and_keeps_hue, blend_color_endpoints | new |
| TestRenderComposite | misc::render_composite_cascades_colors_only | P |
| TestRenderComposite_FastPath | render_composite_fast_path | P |
| TestContextGaugeLevelFor (15 rows) | context_gauge_level_for_table | P |
| TestFadeLine (8 rows) | fade_line_table | P |
| TestApplyThemeRef | apply_theme_ref_falls_back_to_default | P |
| TestOnThemeChange | on_theme_change_runs_after_each_apply | P |
| TestMain (temp home) | — | S (no global home dependence in tests; user dirs use temp dirs) |
| — | current_fade_palette_uses_theme, context_percent_formats, star_indicator_renders_glyphs, markdown_style_follows_theme_with_fallbacks, chroma_style_resolves_inheritance | new |
| TestRegisterBuiltinThemes_Integration | theme::register_builtin_themes_integration | P |
| TestRegisterBuiltinThemes_PackageAPI | register_builtin_themes_package_api | P |
| TestRegisterBuiltinThemes | register_builtin_themes_core | P |
| TestRegisterBuiltinThemes_MultipleSources | register_builtin_themes_multiple_sources | P |
| TestRegisterBuiltinThemes_OverridesBuiltin | register_builtin_themes_overrides_builtin | P |
| TestRegisterBuiltinThemes_MasksDefault | register_builtin_themes_masks_default | P |
| TestRegisterBuiltinThemes_OverrideAfterLoad | register_builtin_themes_override_after_load | P |
| TestRegisterBuiltinThemes_ConcurrentLoadDoesNotRepopulateStaleCache | register_builtin_themes_concurrent_load_does_not_repopulate_stale_cache | P |
| TestRegisterBuiltinThemes_Errors | register_builtin_themes_errors | P |
| TestDefaultThemeRef | default_theme_ref_value | P |
| TestDefaultTheme | default_theme_contents | P |
| TestListThemeRefs_EmptyDir / _NonexistentDir / _WithThemes | list_theme_refs_empty_dir / _nonexistent_dir / _with_themes | P |
| TestLoadTheme_Default / _EmptyRef_Error / _NotFound / _PartialOverride / _YmlExtension | load_theme_default / _empty_ref_error / _not_found / _partial_override / _yml_extension | P |
| TestValidateThemeRef (7 rows) | validate_theme_ref_table | P |
| TestApplyTheme | apply_theme_sets_current | P |
| TestMergeTheme_AllFields | merge_theme_all_fields | P |
| TestDefaultTheme_AllColorsPopulated | default_theme_all_colors_populated | A (serde instead of reflection) |
| TestMergeColors/ChromaColors/MarkdownTheme_HandlesAllFields | merge_colors_handles_all_fields, merge_chroma_colors_handles_all_fields, merge_markdown_theme_handles_all_fields | A (serde instead of reflection) |
| TestAllBuiltinThemes_LoadSuccessfully | all_builtin_themes_load_successfully | P |
| TestAllBuiltinThemes_HaveCoreColors | all_builtin_themes_have_core_colors | P |
| — | load_theme_malformed_yaml_is_an_error, user_themes_are_cached_by_mtime, merge_colors_derives_editor_bg | new |
| TestThemeWatcher_RunNoop | theme_watcher::run_noop | P |
| TestThemeWatcher_RunCanceledContext | run_canceled_context | P |
| TestThemeWatcher_RunFileChanges (4 rows) | run_file_changes | P |
| TestThemeWatcher_ConcurrentRuns (2 rows) | concurrent_runs | P |
| TestThemeWatcher_Debounce | debounce | A (tokio paused time for synctest) |
| TestThemeWatcher_Events (8 rows) | events_table | A (tokio paused time) |
| TestThemeWatcher_CancelBlockedNotification | cancel_blocked_notification | A |
| TestThemeWatcher_NoopDoesNotSignalReady | noop_does_not_signal_ready | P |
| TestThemeWatcher_FileReplacement (2 rows) | file_replacement | P |

### components/markdown (`components/markdown/tests/*.rs`)

| Go file | Go tests | Rust | Status |
|---|---|---|---|
| fast_renderer_test.go | TestFastRendererBasicText … TestFastRendererRendererInterface (first 40) | fast_renderer_a::* | P (Bold/Italic table tests merged into `bold_and_italic`; list tests merged into `lists`; blockquote + HR into `blockquotes_and_rules`) |
| fast_renderer_test.go | TestFastRendererListWrapping … TestFastRendererNestedBlockquotesInList | fast_renderer_b::* | P |
| fast_renderer_test.go | TestFastRendererBlockquoteWithCode … TestRenderLiteralCodeBlock | fast_renderer_c::* | P (auto-link tests merged into `auto_links`, code-block URL tests into `code_block_urls`) |
| fast_renderer_test.go | Benchmark* (14) | — | S (benchmarks; glamour comparisons have no Rust counterpart) |
| ansi_test.go | 11 tests | ansi_sanitize::* | P |
| sanitize_test.go | TestRendererStripsTerminalControls, TestStripTerminalControls, TestIncrementalRendererStripsControlStringsAcrossBlocks | ansi_sanitize::renderer_strips_terminal_controls, strip_terminal_controls_cases, incremental_renderer_strips_control_strings_across_blocks | P |
| sanitize_test.go | TestStripTerminalControlsHandlesBothC1Encodings (9 rows) | strip_terminal_controls_handles_c1_encodings | A (5 raw-byte rows skipped, Deviation 2) |
| ansi_test.go | TestAllowSGRKeepsOnlySGR | allow_sgr_keeps_only_sgr | A (raw `\x9b` → encoded U+009B) |
| copysource_test.go | TestLongFencesAndSourceCode (16), TestSourceCopyHidesAmbiguousBlocks, TestLongFenceIncrementalMatchesFullRender | fences::long_fences_and_source_code, source_copy_hides_ambiguous_blocks, long_fence_incremental_matches_full_render | P |
| copysource_test.go | TestContainsHiddenControl (7) | contains_hidden_control_table | A (raw c1 / invalid utf8 rows skipped; 2 rows added) |
| copysource_test.go | TestSourceCopyTrustedSGRDisplaySafety | source_copy_trusted_sgr_display_safety | A (raw `\x9b32m` row skipped) |
| fence_regression_test.go | 3 tests | fences::closing_fence_requires_contiguous_characters, fence_copy_regression, unicode_fence_incremental_matches_full_render | P |
| review_fence_regression_test.go | 3 tests | fences::list_marker_whitespace_preserves_fence_and_following_prose, fence_streaming_review_regressions, top_level_fence_streaming_advances_prefix | P |
| incremental_test.go | 10 tests | incremental::* | P (scaling bound up to 50 KiB instead of 200 KiB to keep debug test time low) |
| latex_test.go | 6 tests | latex_mermaid::latex_* | P |
| mermaid_test.go | 9 tests | latex_mermaid::* (mermaid) | P |
| — | — | corpus::corpus_matches_go_renderer (46 Go-rendered cases) | new |
| — | — | units::* (13 helper edge-case tests), incremental::hide_copy_icon_applies_to_streamed_blocks | new |

### ansi / lipgloss subsets

`ansi/tests.rs` (rows of `x/ansi` `method_test.go` GraphemeWidth column plus
strip/truncate cases, and `hyperlink_sequences_match_x_ansi` pinning the OSC 8
format of x/ansi v0.12.0 `hyperlink.go`) and `lipgloss/tests.rs` (29
lipgloss-generated `Render` outputs, color parsing, frame sizes, and
`width_is_max_ansi_stripped_line_width` pinning lipgloss v2.1.1 `size.go`
`Width`). The hyperlink and `width` helpers are `toolcommon` gap-fills.

### tea (`src/tea/tests/*.rs`, 36 tests)

Go sources: `charm.land/bubbletea/v2@v2.0.10` (`commands_test.go`,
`tea_test.go`) and the ultraviolet fork's `key_test.go` (the `Key`
implementation bubbletea v2 re-exports).

| Go test | Rust | Status |
|---|---|---|
| ultraviolet TestKeyString | keys::key_string | P |
| ultraviolet TestKeystroke (31 rows) | keys::keystroke | P |
| ultraviolet TestKeystrokeCoverage | keys::keystroke_coverage | P |
| ultraviolet TestKeyStringMore | keys::key_string_more | P |
| ultraviolet keyTypeString (full table, ~90 codes) | keys::named_key_table | P |
| bubbletea TestTick | commands::tick_delivers_message, commands::tick_message_reaches_model | A (timer fire time checked via elapsed) |
| bubbletea testMultipleCommands (nil/empty/single/mixed rows) | commands::batch_nil_and_empty_are_none, batch_single_command_passes_through, batch_mixed_nils_keep_two, sequence_compacts_like_batch | P |
| bubbletea TestProgressBarStateStringOutOfRange | commands::progress_bar_state_names | A (Deviation 14: enum, no "Unknown") |
| bubbletea TestTeaModel / TestTeaQuit / TestTeaWaitQuit | program::program_runs_model_and_quits_on_key | A (Deviation 12: headless, frames via on_frame) |
| bubbletea TestTeaBatchMsg | program::batch_msg_increments_counter | A (model quits at counter 2 like the Go poll loop, avoiding the send-order race) |
| bubbletea TestTeaSequenceMsg | program::sequence_msg_increments_in_order | P |
| bubbletea TestTeaSequenceMsgWithBatchMsg | program::sequence_with_batch_msg | P |
| bubbletea TestTeaNestedSequenceMsg | program::nested_sequence_msg | P |
| bubbletea TestTeaSend | program::send_before_and_after_run | A (unbounded buffer instead of blocking send) |
| bubbletea TestEvery | — | S (Deviation 17) |
| — | commands::raw_command_carries_content, commands::new_progress_bar_clamps_value, commands::quit_command_produces_quit_msg, keys::keystroke_extra_rows, keys::keystroke_invalid_runes_use_replacement_char, keys::key_mod_basics, keys::key_messages, mouse::* (4), program::on_frame_captures_views, raw_msg_hook_and_update, set_program_and_shutdown_hooks, init_command_runs, standard_messages_pass_through, model_tick_round_trip, ctrl_c_quits | new |

### bubbles (`src/bubbles/tests.rs`, 12 tests)

Go source: `charm.land/bubbles/v2@v2.2.1` `key/key_test.go`; docker-agent
usage from `pkg/tui/help.go` and `pkg/tui/core/core.go`.

| Go test | Rust | Status |
|---|---|---|
| bubbles TestBinding_Enabled | binding_enabled | P |
| docker-agent `describe` (pkg/tui/help.go) | describe_keeps_keys | P (usage pattern) |
| docker-agent `helpBindings` filtering | help_bindings_filters_shared_keys | A (clone + `set_keys`; Go mutates copies) |
| docker-agent `core.NewSimpleHelp` | simple_help_keymap, keymap_as_trait_object | A (`help.KeyMap` trait fake) |
| — | matches_single_binding, matches_multiple_bindings, matches_skips_disabled_and_unbound, matches_empty_keys, matches_keystroke_strings, set_keys_and_help_replace, help_defaults | new |
| bubbles help/help_test.go TestFullHelp | — | S (targets `help.Model`, Deviation 16) |

### types / streamcontent / image / human_size (`src/types/tests.rs`, `src/streamcontent.rs`, `src/image.rs`, `src/human_size.rs`; 21 tests)

| Go test | Rust | Status |
|---|---|---|
| types TestSetToolStatusRecordsExecutionTimes | types::tests::set_tool_status_records_execution_times | P |
| types TestSetToolStatusWithoutExecutionHasNoDuration | types::tests::set_tool_status_without_execution_has_no_duration | P |
| streamcontent TestStreamsCompleteOnlyWhenTheLastStreamStops | streamcontent::tests::streams_complete_only_when_the_last_stream_stops | P |
| — | types::tests::* (9 more: tab expansion, constructors, tool_call_message stamps, output cap incl. UTF-8 boundary rounding, AssistantMedia/Message defaults, action labels, monotonic stamps), streamcontent::tests::* (4 more: independent sessions, legacy identity assignment/stability, Finish), image::tests::inline_fields_and_default | new |
| image `TestCellSizePreservesAspectRatioWhenHeightIsCapped` + `TestCellSizeUsesAvailableWidthForWideImage` (partial) | image::tests::cell_size_and_markers | P-partial (consolidated; incl. the tall-image shrink path. Marker ids are registry-state-dependent, never asserted exactly. The rest of `image_test.go`/`probe_test.go`/`writer_test.go` — loading, kitty, registry bounds — lands with the image wave) |
| image `TestRenderMarkersDisabledDoesNotReserveRows` (partial) | image::tests::render_markers_guards | P-partial (guards for empty data / non-positive dims / zero width; the disabled-toggle branch is untested — global state races parallel tests, Deviation 40) |
| go-units TestHumanSize (spot-checked; no docker-agent Go test) | human_size::tests::human_size_matches_go_percent_g | P (cross-checked against a real Go binary) |

### animation (`src/animation/tests.rs`, 37 tests)

Go source: `pkg/tui/animation` (37 tests across 5 files). `TestX` in the
ledger is the Go function name; Rust names drop the `Test` prefix and
snake_case it. All wall-clock-boundary tests run under
`#[tokio::test(start_paused = true)]` (Deviation 22).

| Go test | Rust | Status |
|---|---|---|
| coordinator TestLegacyFacadeContinuesOnDeliveredTickWithoutAccept | legacy_facade_continues_on_delivered_tick_without_accept | P |
| coordinator TestLegacyIsCurrentGenIsPureAndRejectsStaleTicks | legacy_is_current_gen_is_pure_and_rejects_stale_ticks | P |
| coordinator TestAcceptedTickCopiesShareDirtyMarker | accepted_tick_copies_share_dirty_marker | P |
| coordinator TestRejectedTickCannotBecomeDirty | rejected_tick_cannot_become_dirty | P |
| coordinator TestRuntimeIsolationAndOwnerToken | runtime_isolation_and_owner_token | P |
| coordinator TestRuntimeStopDoesNotAffectAnotherRuntime | runtime_stop_does_not_affect_another_runtime | P |
| coordinator TestRuntimeAcceptOnlyOnce | runtime_accept_only_once | P |
| coordinator TestRuntimeTransitionUsesOwnedClock | runtime_transition_uses_owned_clock | P |
| coordinator TestTickOwnerIsImmutableAcrossRecovery | tick_owner_is_immutable_across_recovery | P |
| coordinator TestRuntimeStopInvalidatesQueuedTickAndQuiesces | runtime_stop_invalidates_queued_tick_and_quiesces | P |
| coordinator TestExactlyOneContinuationPerAcceptedTick | exactly_one_continuation_per_accepted_tick | P |
| coordinator TestTabBusySpinnerIsOneCellBraille | tab_busy_spinner_is_one_cell_braille | P |
| coordinator TestRuntimeNowAdvancesByDeliveredTime | runtime_now_advances_by_delivered_time | P |
| pause TestRuntimePausePreservesSubscriptionsAndRejectsQueuedTicks | runtime_pause_preserves_subscriptions_and_rejects_queued_ticks | P |
| pause TestRuntimePauseWhileIdlePreventsNewTickChains | runtime_pause_while_idle_prevents_new_tick_chains | P |
| pause TestRuntimeResumeExcludesHiddenTime | runtime_resume_excludes_hidden_time | P |
| pause TestRuntimeRestartExcludesIdleTimeAfterLastSubscriberCancels | runtime_restart_excludes_idle_time_after_last_subscriber_cancels | P |
| transition TestTransition_BasicLifecycle | transition_basic_lifecycle | P |
| transition TestTransition_Cancel | transition_cancel | P |
| transition TestTransition_CancelWhenNotRunning | transition_cancel_when_not_running | P |
| transition TestTransition_Restart | transition_restart | P |
| transition TestTransition_Lerp | transition_lerp | P |
| transition TestTransition_LerpReverse | transition_lerp_reverse | P |
| transition TestEaseOutCubic_BoundsAndMonotonicity | ease_out_cubic_bounds_and_monotonicity | P |
| transition TestEaseOutCubic_FastStartSlowEnd | ease_out_cubic_fast_start_slow_end | P |
| transition TestEaseOutQuint_BoundsAndMonotonicity | ease_out_quint_bounds_and_monotonicity | P |
| transition TestEaseInOutCubic_BoundsAndSymmetry | ease_in_out_cubic_bounds_and_symmetry | P |
| transition TestTransition_EaseOutCubic_Integration | transition_ease_out_cubic_integration | P |
| transition TestTransition_TickWhenNotRunning | transition_tick_when_not_running | P |
| transition TestTransition_ZeroTicks | transition_zero_ticks | P |
| transition TestTransitionAndSpinnerSampleElapsedTime | transition_and_spinner_sample_elapsed_time | P |
| transition TestRuntimeExcludesIdleTimeBetweenSubscriptions | runtime_excludes_idle_time_between_subscriptions | P |
| hover TestHoverFadeLifecycle | hover_fade_lifecycle | P |
| hover TestHoverFadeMultiKeySweepSingleSubscription | hover_fade_multi_key_sweep_single_subscription | P |
| hover TestHoverFadeFramerateIndependent | hover_fade_framerate_independent | P |
| hover TestHoverFadeNilRuntime | hover_fade_nil_runtime | P |
| architecture TestSingleGlobalTimingSourceArchitecture | single_global_timing_source_architecture | P |

### service (`src/service/tests.rs`, 6 tests)

Go source: `pkg/tui/service` (`sessionstate_test.go`).

| Go test | Rust | Status |
|---|---|---|
| TestSessionState_AgentUsage | agent_usage | P |
| TestSessionState_AgentCost | agent_cost | P |
| TestSessionState_AgentCost_SessionHandoffMovesAttribution | agent_cost_session_handoff_moves_attribution | P |
| TestSessionState_SeedRestoredCosts | seed_restored_costs | P |
| TestSessionState_SeedRestoredCosts_LiveSnapshotsAddOnlyNewSpend | seed_restored_costs_live_snapshots_add_only_new_spend | P |
| TestSessionStateRestoredEvaluatorCosts (evaluation_usage_test.go) | session_state_restored_evaluator_costs | P (persisted `Item::evaluation` costs; transient evaluation history is not needed) |
| TestMain (main_test.go, temp-home wrapper) | — | S (no global home dependence in these tests) |

### components/spinner (`src/components/spinner/tests.rs`, 6 tests)

Go source: `pkg/tui/components/spinner` (`spinner_test.go`,
`theme_refresh_test.go`).

| Go test | Rust | Status |
|---|---|---|
| TestSpinnerCopyDoesNotLeakAnimationSubscription | test_spinner_copy_does_not_leak_animation_subscription | P |
| TestLightSweepSamplesElapsedPositionAndDwell | test_light_sweep_samples_elapsed_position_and_dwell | P |
| TestUpdateTickReportsFrameBoundaryOnly | test_update_tick_reports_frame_boundary_only | P |
| TestSpinnerLabelFollowsThemeChange | test_spinner_label_follows_theme_change | P |
| TestSpinnerDotsCacheFollowsThemeChanges | test_spinner_dots_cache_follows_theme_changes | P |
| TestFixedSpinnerDotsKeepExplicitStyleAcrossThemeChanges | test_fixed_spinner_dots_keep_explicit_style_across_theme_changes | P |
| BenchmarkSpinner_ModeSpinnerOnly / BenchmarkSpinner_ModeBoth | — | S (benchmarks; no Rust counterpart harness this wave) |

### components/toolcommon (`src/components/toolcommon/tests/`, 28 tests)

Go source: `pkg/tui/components/toolcommon` (`base_test.go`,
`common_test.go`, `effort_gauge_test.go`, `hyperlink_test.go`,
`pluralize_test.go`, `thinking_test.go`, `tokencount_test.go`,
`truncate_test.go`). The
`TruncateText` table lives in `common_test.go` (ported in
`tests/common.rs`); `tests/truncate.rs` covers `TruncateTextLeft` only.

| Go test | Rust | Status |
|---|---|---|
| TestBaseRunningTimeFooter | test_base_running_time_footer | P |
| TestHiddenToolProgressUsesNeutralIcon | test_hidden_tool_progress_uses_neutral_icon | P |
| TestWithRunningTime | test_with_running_time | P |
| TestTryFixPartialJSON | test_try_fix_partial_json | P |
| TestExtractFieldKeepsLastValueWhenFragmentCannotParse | test_extract_field_keeps_last_value_when_fragment_cannot_parse | P |
| TestStableExtractorKeepsLastNonEmptyValue | test_stable_extractor_keeps_last_non_empty_value | P |
| TestParsePartialArgs | test_parse_partial_args | P |
| TestWrapLines | test_wrap_lines | P |
| TestWrapLinesWords | test_wrap_lines_words | P |
| TestTruncateText | test_truncate_text | P |
| TestRuneWidth | test_rune_width | P |
| TestFormatDuration | test_format_duration | P |
| TestLongRunningWarning | test_long_running_warning | P |
| TestFindURLRuneSpans | test_find_url_rune_spans | P |
| TestWrapTextWithIndentHyperlinksWrappedURL | test_wrap_text_with_indent_hyperlinks_wrapped_url | P |
| TestWrapTextWithIndentWrappedFetchArgs | test_wrap_text_with_indent_wrapped_fetch_args | P |
| TestWrapTextWithIndentNoWrapNoHyperlinks | test_wrap_text_with_indent_no_wrap_no_hyperlinks | P |
| TestPluralize | test_pluralize | P |
| TestThinkingDescription | test_thinking_description | P |
| TestFormatCostUSD | test_format_cost_usd | P |
| TestTruncateTextLeft | test_truncate_text_left | P |
| TestTruncateTextLeft_NeverExceedsWidth | test_truncate_text_left_never_exceeds_width | P |
| TestTruncateTextLeft_PreservesANSI | test_truncate_text_left_preserves_ansi | P |
| BenchmarkWrapLines / BenchmarkTruncateText / BenchmarkRuneWidth | — | S (benchmarks; no Rust counterpart harness this wave) |
| TestEffortGaugeLosslessMapping | test_effort_gauge_lossless_mapping | P |
| TestEffortGaugeConstantWidth | test_effort_gauge_constant_width | P |
| TestEffortGaugeEmpty | test_effort_gauge_empty | P |
| TestThinkingMarker | test_thinking_marker | P |
| TestThinkingGaugeValue | test_thinking_gauge_value | P |

### components/tool, increment 1 (`src/components/tool/tests/`, 14 tests)

Go source: `pkg/tui/components/tool` (`factory_test.go`,
`defaulttool/render_test.go`). `tests/factory.rs` ports
`factory_test.go`, `tests/defaulttool.rs` ports
`defaulttool/render_test.go`. `assert.Same` pointer identity becomes
behavioural equivalence (Deviation 36); content comparisons strip
ANSI against the shared-theme race (Deviation 37).

| Go test | Rust | Status |
|---|---|---|
| TestRegistryDispatch (13 cases × images on/off) | test_registry_dispatch | P |
| TestRegistrySkipsEmptyCategory | test_registry_skips_empty_category | P |
| TestRegistryDefaults (4 subtests) | test_registry_defaults | P |
| TestRegistryRegistrationIsIndependent | test_registry_registration_is_independent | P |
| TestRegistryConcurrentRegistrationAndLookup (8 threads × 50 iters) | test_registry_concurrent_registration_and_lookup | P |
| TestRegistryCacheInvalidatorsAreIndependentAndReentrant | test_registry_cache_invalidators_are_independent_and_reentrant | P |
| TestFormatValue_String | test_format_value_string | P |
| TestFormatValue_SingleElementArray | test_format_value_single_element_array | P |
| TestFormatValue_MultiElementArray | test_format_value_multi_element_array | P |
| TestFormatValue_EmptyArray | test_format_value_empty_array | P |
| TestFormatValue_Map | test_format_value_map | P |
| TestFormatValue_Number | test_format_value_number | P |
| TestDecodeArgumentsAcceptsPartialStringValue | test_decode_arguments_accepts_partial_string_value | P |
| TestRendererKeepsLastArgsWhenJSONTemporarilyInvalid | test_renderer_keeps_last_args_when_json_temporarily_invalid | P |

### components/tool, increment 2 batch A (`src/components/tool/tests/`, 7 tests + 1 skip)

Go source: `pkg/tui/components/tool` (`handoff/handoff_test.go`,
`codemode/codemode_test.go`, `listdirectory/listdirectory_test.go`,
`writefile/writefile_test.go`). `readfile` and `directorytree` have no
Go tests; their `extract_result` helpers are `pub(super)` for the later
batches' coverage.

| Go test | Rust | Status |
|---|---|---|
| TestHandoffFallsBackToToolHeaderWhenArgumentsCannotParse | handoff::test_handoff_falls_back_to_tool_header_when_arguments_cannot_parse | P |
| TestRenderJavascript (4 status subtests) | codemode::test_render_javascript | P (the `View() == ExpandedView()` assertion is structural — Deviation 42) |
| TestRenderJavascriptMalformedArguments | codemode::test_render_javascript_malformed_arguments | P (no SetSize in Go; Rust `Base` defaults to width 80 vs Go's 0 — assertions width-independent) |
| TestRenderJavascriptWrapsScript | codemode::test_render_javascript_wraps_script | P |
| TestExtractResult (8 cases) | listdirectory::test_extract_result | P |
| TestExtractResult_NilOrForeignMeta | listdirectory::test_extract_result_nil_or_foreign_meta | P |
| TestExtractResultRedactedMetadata | — | S (hooks-executor redaction transform — cross-crate hooks-wave integration; Go's raw/decoded `any` meta duality collapses to one `Value` in Rust) |
| TestStreamingArgumentsKeepLastPathWhenJSONTemporarilyInvalid | writefile::test_streaming_arguments_keep_last_path_when_json_temporarily_invalid | P |

### components/tool, increment 2 batch B (`src/components/tool/tests/`, 11 tests + 6 deferred)

Go source: `pkg/tui/components/tool`
(`searchfilescontent/searchfilescontent_test.go`,
`plantool/plantool_test.go`,
`transfertask/transfertask_test.go`). `readmultiplefiles` has no Go
tests (its `extract_args`/`format_files_list` helpers are `pub(super)`);
`todotool`'s 6 `sidebar_test.go` tests defer to the chat wave
(Deviation 44).

| Go test | Rust | Status |
|---|---|---|
| TestExtractResult (6 cases) | searchfilescontent::test_extract_result | P |
| TestExtractResult_NilOrForeignMeta | searchfilescontent::test_extract_result_nil_or_foreign_meta | P (Go's raw/decoded `any` meta duality collapses to one `Value`, as in batch A) |
| TestExtractArgs (4 cases) | searchfilescontent::test_extract_args | P |
| TestPlanTool_SurfacesStatusAndTitle | plantool::test_plan_tool_surfaces_status_and_title | P |
| TestPlanTool_StatusViewWithoutTitle | plantool::test_plan_tool_status_view_without_title | P |
| TestPlanTool_ShowsConflictError | plantool::test_plan_tool_shows_conflict_error | P |
| TestExtractName | plantool::test_extract_name | P |
| TestExtractSummary (6 subtests) | plantool::test_extract_summary | P (`%q` → JSON quoting — Deviation 43) |
| TestTransferTaskCard_StatusIcon (4 subtests) | transfertask::test_transfer_task_card_status_icon | P (Go's nil session state → `StaticSessionState::default()`, Deviation 43) |
| TestTransferTaskFallsBackToToolHeaderWhenArgumentsCannotParse | transfertask::test_transfer_task_falls_back_to_tool_header_when_arguments_cannot_parse | P |
| TestTransferTaskCard_IconWidthIsStable | transfertask::test_transfer_task_card_icon_width_is_stable | P |

### components/tool, increment 2 batch C (`src/components/tool/tests/`, 6 tests)

Go source: `pkg/tui/components/tool/shell` (`preview_test.go`,
`theme_refresh_test.go`). `shell.go` and `preview.go` carry no other Go
tests; `shell.go`'s `formatShellOutput` (20-line tail truncation) is
covered indirectly through `renderShell`'s result path.

| Go test | Rust | Status |
|---|---|---|
| TestScriptRange (16 cases) | shell::test_script_range | P (heredoc/inline recognition, source spans, per-language highlighting, boxed-preview round-trip) |
| TestScriptRangeFallback (8 cases) | shell::test_script_range_fallback | P |
| TestCommandPreviewFallback | shell::test_command_preview_fallback | P |
| TestCommandPreviewWrapsANSI | shell::test_command_preview_wraps_ansi | P (CJK width + escape-free wrapped lines) |
| TestRenderShellScript | shell::test_render_shell_script | P (`EmbeddedSessionState` hide-results path included) |
| TestShellSpinnerDotsRefreshOnThemeChange | shell::test_shell_spinner_dots_refresh_on_theme_change | P (no `ThemeChangedMsg` in the tree — themes applied directly, RAII restore — Deviation 47) |

### components/tool, increment 2 batch D slice 1 (word-diff tokenizer, 2 tests)

Go source: `pkg/tui/components/tool/editfile` (`wordiff_test.go`,
`wordiff_invalid_utf8_test.go`). `wordiff.go`'s tokenizer half
(`tokenizeForWordDiff` / `runeKind`, lines 31-84) is ported; the diff engine
and component view land in later slices.

| Go test | Rust | Status |
|---|---|---|
| TestTokenizeForWordDiff (6 cases) | editfile::test_tokenize_for_word_diff | P |
| TestTokenizeForWordDiffPreservesInvalidUTF8Bytes | editfile::test_tokenize_for_word_diff_preserves_every_source_byte | P (Deviation 48: Go feeds raw `0xff`; Rust `&str` is UTF-8, so U+FFFD — what Go's decoder yields — stands in; concat==input invariant kept) |

### components/transcript (`src/components/transcript/tests.rs`, 15 tests)

Go source: `pkg/tui/components/transcript/transcript_test.go`.

| Go test | Rust | Status |
|---|---|---|
| TestAppendAndRender | append_and_render | P |
| TestAppendToLastMessageStreamsIntoSameMessage | append_to_last_message_streams_into_same_message | P |
| TestAppendToLastMessageReplacesSpinner | append_to_last_message_replaces_spinner | P |
| TestAppendToLastMessageNewMessagePerSender | append_to_last_message_new_message_per_sender | P |
| TestAddOrUpdateToolCall | add_or_update_tool_call | P |
| TestSetToolStatus | set_tool_status | P |
| TestFinalizeToolCalls | finalize_tool_calls | P |
| TestConsecutiveToolCallsGroupTightly | consecutive_tool_calls_group_tightly | P |
| TestRemoveLast | remove_last | P |
| TestRebuildPreservesContent | rebuild_preserves_content | P |
| TestRenderReflowsOnWidthChange | render_reflows_on_width_change | P |
| TestAddOrUpdateToolCallArgumentsAndStartedAt | add_or_update_tool_call_arguments_and_started_at | P |
| TestSetToolStatusRunningSetsStartedAt | set_tool_status_running_sets_started_at | P |
| TestTransferTaskGetsSeparator | transfer_task_gets_separator | P |
| TestMessages | messages_returns_slice | P |

### messages (`src/messages/session.rs`, 2 tests)

Attachment Step-2 edge tests — Go has **no** Attachment tests in
`pkg/tui/messages` (grep-verified); literals mirror the shapes from
`pkg/tui/targeted_editor_routing_test.go:66-72` (editor tests, not ported
here), marked not-Go-ports: `attachment_default_is_empty`,
`attachment_shapes_stay_distinguishable`.

### components/workblock (`components/workblock/tests/*.rs`, 30 tests + 1 benchmark skipped)

| Go test | Rust | Status |
|---|---|---|
| TestDefaultCollapsedAndExpansionRevealsAndMapsVisibleChildRows | workblock_test::test_default_collapsed_and_expansion_reveals_and_maps_visible_child_rows | P |
| TestInvalidationAndStatusDoNotDoubleUpdateOrStaleHeader | workblock_test::test_invalidation_and_status_do_not_double_update_or_stale_header | P |
| TestHeaderSpinnerPrecedesWorkingAndCountsTools | workblock_test::test_header_spinner_precedes_working_and_counts_tools | P |
| TestExpandedBodyResizesChildrenForBothMarginsAndNarrowWidths | workblock_test::test_expanded_body_resizes_children_for_both_margins_and_narrow_widths | P |
| TestWorkHeaderThemeUsesAccentAndRemainsBoldItalicAfterThemeSwitch | workblock_test::test_work_header_theme_uses_accent_and_remains_bold_italic_after_theme_switch | P (RAII theme restore, Deviation 50) |
| TestThinkingStyleDisclosureTogglesAtIndicator | workblock_test::test_thinking_style_disclosure_toggles_at_indicator | P |
| TestSectionSpacingPreservesChildRowMappings | workblock_test::test_section_spacing_preserves_child_row_mappings | P |
| TestChildToggleUsesSourceOwnedColumnAndDoesNotHitMargins | workblock_test::test_child_toggle_uses_source_owned_column_and_does_not_hit_margins | P |
| TestFoldCandidateIsBoundedInertAndUsesCanonicalDuration | workblock_test::test_fold_candidate_is_bounded_inert_and_uses_canonical_duration | P |
| TestWidthChangeSettlesDisclosureAndBoundsHeader | workblock_test::test_width_change_settles_disclosure_and_bounds_header | P |
| TestInvalidateSourceAndSetItemsReuseUnchangedRenderedChildren | workblock_test::test_invalidate_source_and_set_items_reuse_unchanged_rendered_children | P |
| TestSetItemsGrowingLongLoopListRemainsCollapsedAndLazy | workblock_test::test_set_items_growing_long_loop_list_remains_collapsed_and_lazy | P |
| TestStopAnimationClearsCancelledFoldPreview | workblock_test::test_stop_animation_clears_cancelled_fold_preview | P |
| TestWrappedReasoningInsideExpandedWorkHasNoDisclosure | workblock_test::test_wrapped_reasoning_inside_expanded_work_has_no_disclosure | P |
| TestCollapsedWorkShowsThreeMostRecentReasoningLines | compact_preview::test_collapsed_work_shows_three_most_recent_reasoning_lines | P |
| TestExpandedWorkShowsNestedReasoningWithoutDisclosure | compact_preview::test_expanded_work_shows_nested_reasoning_without_disclosure | P |
| TestExpandedWorkNeverHidesNestedReasoning | compact_preview::test_expanded_work_never_hides_nested_reasoning | P |
| TestReleasedReasoningRendersStandaloneWithHeader | compact_preview::test_released_reasoning_renders_standalone_with_header | P |
| TestCollapsedWorkPreviewDimsFirstLineIffTruncated | compact_preview_fade::test_collapsed_work_preview_dims_first_line_iff_truncated | P |
| TestWorkChildReRenderKeepsBodyInsetAfterExternalFullWidthReset | child_body_width::test_work_child_re_render_keeps_body_inset_after_external_full_width_reset | P |
| TestWorkChildSameWidthRebuildDoesNotRerenderChild | child_body_width::test_work_child_same_width_rebuild_does_not_rerender_child | P |
| TestExpandedThinkingShellMatchesWorkSideMargins | nested_thinking_width::test_expanded_thinking_shell_matches_work_side_margins | P |
| TestLivePreviewRevealKeepsDeadlineGeometryAndShiftedRows | preview_lifecycle_regression::test_live_preview_reveal_keeps_deadline_geometry_and_shifted_rows | P |
| TestPreviewLifecycleSnapsOnResizeHideExpandAndReplay | preview_lifecycle_regression::test_preview_lifecycle_snaps_on_resize_hide_expand_and_replay | P |
| TestLivePreviewDoesNotShrinkBetweenChunksOrRestartOnUnchangedInvalidation | preview_lifecycle_regression::test_live_preview_does_not_shrink_between_chunks_or_restart_on_unchanged_invalidation | P |
| TestEmptyAndDeletedPreviewSourcesRetireWithoutLosingPaint | preview_lifecycle_regression::test_empty_and_deleted_preview_sources_retire_without_losing_paint | P |
| TestClearingOnlyActiveChildFallsBackToSettledHistoryPreview | preview_lifecycle_regression::test_clearing_only_active_child_falls_back_to_settled_history_preview | P |
| TestLatePreviewRowRevealsOverItsOwnDuration | preview_lifecycle_regression::test_late_preview_row_reveals_over_its_own_duration | P |
| TestReasoningPreviewPersistsAfterReasoningAndWorkSettle | preview_retirement::test_reasoning_preview_persists_after_reasoning_and_work_settle | P |
| TestRetainedReasoningSurvivesResizeExpandAndHide | preview_retirement::test_retained_reasoning_survives_resize_expand_and_hide | P |
| BenchmarkCollapsedThousandChildrenHeaderFoldAndExpandedCachedHover | — | S (benchmark) |

### components/toolconfirm (`components/toolconfirm/tests.rs`, 6 tests)

| Go test | Rust | Status |
|---|---|---|
| TestPermissionHelpersDelegate | test_permission_helpers_delegate | P |
| TestOptionsHelpUsesThePattern | test_options_help_uses_the_pattern | P |
| TestDecisionResume | test_decision_resume | P |
| TestRejectionReasonsAreStable | test_rejection_reasons_are_stable | P |
| TestKeyMapDecisionFor | test_key_map_decision_for | P |
| TestDecisionForAction | test_decision_for_action | P |

### dialog/common (`dialog/common/*_test.rs`, 52 tests)

| Go test | Rust | Status |
|---|---|---|
| `multi_choice_test.go` (49 tests) | `multi_choice_test::*` (49 tests, 1:1 snake_case names) | P |
| TestMultiChoiceResultSequence | transitions_test::test_multi_choice_result_sequence | P |
| TestMultiChoiceQuitDoesNotSendResult | transitions_test::test_multi_choice_quit_does_not_send_result | P |
| TestMultiChoiceCustomInputRefreshesOnThemeChange | theme_refresh_test::test_multi_choice_custom_input_refreshes_on_theme_change | P |
| TestMain | — | S (no package init; theme restored per test under `styles::test_lock()`) |

### dialog/toolconfirmation (`dialog/toolconfirmation/*_test.rs`, 22 tests)

| Go test | Rust | Status |
|---|---|---|
| TestToolConfirmationDialog_RendersMetadata | tool_confirmation_test::test_tool_confirmation_dialog_renders_metadata | P |
| TestToolConfirmationDialog_NoMetadataSection_WhenEmpty | tool_confirmation_test::test_tool_confirmation_dialog_no_metadata_section_when_empty | P |
| TestToolConfirmationDialog_MetadataKeysSorted | tool_confirmation_test::test_tool_confirmation_dialog_metadata_keys_sorted | P |
| TestToolConfirmationDialog_RendersSafetyWarning | tool_confirmation_test::test_tool_confirmation_dialog_renders_safety_warning | P |
| TestToolConfirmationDialog_SafetyLabelNeverRendersRaw | tool_confirmation_test::test_tool_confirmation_dialog_safety_label_never_renders_raw | P |
| TestToolConfirmationDialog_UnknownRadiusIsNotDestructive | tool_confirmation_test::test_tool_confirmation_dialog_unknown_radius_is_not_destructive | P |
| TestToolConfirmationDialog_RendersSafetyWarningPlusExtraMetadata | tool_confirmation_test::test_tool_confirmation_dialog_renders_safety_warning_plus_extra_metadata | P |
| TestToolConfirmationDialog_ReasonOutsideSafetyVerdictRendersPlain | tool_confirmation_test::test_tool_confirmation_dialog_reason_outside_safety_verdict_renders_plain | P |
| TestToolConfirmationDialog_EmbeddedSessionState | tool_confirmation_test::test_tool_confirmation_dialog_embedded_session_state | P |
| TestToolConfirmationDialog_ClickOnYFiresAtEveryWidth | tool_confirmation_test::test_tool_confirmation_dialog_click_on_y_fires_at_every_width | P |
| TestToolConfirmationDialog_WrappedLayoutClicksDispatch | tool_confirmation_test::test_tool_confirmation_dialog_wrapped_layout_clicks_dispatch | P |
| TestToolConfirmationDialog_MiddleRowClickInNarrowSplitPane | tool_confirmation_test::test_tool_confirmation_dialog_middle_row_click_in_narrow_split_pane | P |
| TestToolConfirmationDialog_TinyWidthsKeepRowsAlignedAndClickable | tool_confirmation_test::test_tool_confirmation_dialog_tiny_widths_keep_rows_aligned_and_clickable | P |
| TestToolConfirmationDialog_OversizeSegmentTruncatesLabel | tool_confirmation_test::test_tool_confirmation_dialog_oversize_segment_truncates_label | P |
| TestToolConfirmationDialog_GapClicksAreDeadZones | tool_confirmation_test::test_tool_confirmation_dialog_gap_clicks_are_dead_zones | P |
| TestToolConfirmationDialog_BalancedClearsYoloMode | tool_confirmation_test::test_tool_confirmation_dialog_balanced_clears_yolo_mode | P |
| TestApprovalSequenceAndSessionTiming | transitions_test::test_approval_sequence_and_session_timing | P |
| TestRejectionResult | transitions_test::test_rejection_result | P |
| TestConfirmationScrollForwarding | transitions_test::test_confirmation_scroll_forwarding | P |
| TestConfirmationIgnoresNonActionsAndQuits | transitions_test::test_confirmation_ignores_non_actions_and_quits | P |
| TestConfirmationScrollbarHitTestFollowsWrappedTitle | scrollbar_test::test_confirmation_scrollbar_hit_test_follows_wrapped_title | P |
| TestConfirmationOwnsScrollbarTicksHoverAndTeardown | scrollbar_test::test_confirmation_owns_scrollbar_ticks_hover_and_teardown | P |
| TestMain | — | S (no package init) |

### dialog root (`dialog/*_test.rs`, 15 active tests)

| Go test | Rust | Status |
|---|---|---|
| TestEffortPickerPreselectsCurrent | effort_picker_test::test_effort_picker_preselects_current | P |
| TestEffortPickerUnknownCurrentSelectsFirst | effort_picker_test::test_effort_picker_unknown_current_selects_first | P |
| TestEffortPickerNavigation | effort_picker_test::test_effort_picker_navigation | P |
| TestEffortPickerSelectionReturnsCommand | effort_picker_test::test_effort_picker_selection_returns_command | P |
| TestEffortPickerEscape | effort_picker_test::test_effort_picker_escape | P |
| TestEffortPickerViewShowsLevelsAndCurrent | effort_picker_test::test_effort_picker_view_shows_levels_and_current | P |
| TestEffortPickerViewChangesOnNavigation | effort_picker_test::test_effort_picker_view_changes_on_navigation | P |
| TestWrapDisplayText | max_iterations_test::test_wrap_display_text | P |
| TestNewSkillsDialog_EmptyShowsPlaceholder | skills_test::test_new_skills_dialog_empty_shows_placeholder | P |
| TestNewSkillsDialog_RendersSkills | skills_test::test_new_skills_dialog_renders_skills | P |
| TestSkillLoadedFrom_LocalHomeSkillUsesTilde | skills_test::test_skill_loaded_from_local_home_skill_uses_tilde | P |
| TestSkillLoadedFrom_LocalProjectSkillUsesRelativePath | skills_test::test_skill_loaded_from_local_project_skill_uses_relative_path | P (temp repo canonicalized to match physical cwd on macOS) |
| TestTourOfferDialog_Choices | tour_offer_test::test_tour_offer_dialog_choices | P |
| TestTourOfferDialog_IgnoresOtherKeys | tour_offer_test::test_tour_offer_dialog_ignores_other_keys | P |
| TestTourOfferDialog_View | tour_offer_test::test_tour_offer_dialog_view | P |
| TestIsCommandPalette | tour_offer_test::test_is_command_palette | P |

`readonly_scroll_dialog.rs` and `snapshot.rs` have no dedicated Go test
files; their behavior is covered through the dialogs built on them.
### commands / commands/defaults (`src/commands.rs` mod tests, `src/commands/defaults_tests.rs`; 55 tests)

Go sources: `pkg/tui/commands/commands_test.go` and
`pkg/tui/commands/defaults/{commands_test.go,commands_agent_command_test.go,commands_mcp_prompt_test.go,commands_plans_test.go}`
(32 test funcs; Go subtests become one Rust fn each, all under
`commands::defaults::defaults_tests::*` unless noted).

Deviations (ledger): `BuildCommandCategories(ctx, *app.App)` →
`build_command_categories(ctx: &Context, source: Arc<S>)` with
`S: CommandCategoriesSource` (ruagent-tui cannot depend on ruagent-app; the
per-helper source traits mirror Go's minimal `toolsetStatusSource` /
`effortLevelsSource` / `attachedFilesSource`). `effortCandidates` passes the
context through — Go's `harness.WithNonBlockingDiscovery` has no Rust
harness counterpart yet, so the discovery policy belongs to the source impl.
`chatgpt.ProviderName` / `feedback.Link` are local consts.
`ShowMCPPromptInputMsg.prompt_info` is `Box<dyn Any + Send>`; stub sources
hold a `Mutex` so the fresh-query regression tests can mutate after attach.

| Go test | Rust | Status |
|---|---|---|
| commands TestParserContracts | commands::tests::parser_contracts | P |
| defaults TestParseSlashCommand_Title (3 subtests) | parse_slash_command_title_with_argument_sets_title, parse_slash_command_title_without_argument_regenerates, parse_slash_command_title_with_only_whitespace_regenerates | P |
| defaults TestParseSlashCommand_OtherCommands (16 subtests) | parse_slash_command_{exit,new,clear,star,settings,undo,snapshots,skills,context}_command, parse_slash_command_drop_command_with_path, parse_slash_command_drop_command_without_path_opens_the_context_dialog, parse_slash_command_effort_command_with_level, parse_slash_command_effort_command_without_level, parse_slash_command_{unknown_command_returns_none,non_slash_input_returns_none,empty_input_returns_none} | P |
| defaults TestParseSlashCommand_New (4 subtests, #4046) | parse_slash_command_new_{without_argument_keeps_the_generic_behavior,with_directory_argument,trims_whitespace_around_the_argument,with_whitespace_only_argument_behaves_like_no_argument} | P |
| defaults TestParseSlashCommand_Compact (2 subtests) | parse_slash_command_compact_{without_argument,with_argument} | P |
| defaults TestRemoveByIDsDropsSnapshotCommands | remove_by_ids_drops_snapshot_commands | P |
| defaults TestSettingsCommandLabel | settings_command_label | P |
| defaults TestToolsetRestartCandidates_AllShownWithDisabledFlag | toolset_restart_candidates_all_shown_with_disabled_flag | P |
| defaults TestToolsetRestartCandidates_DedupePrefersRestartable | toolset_restart_candidates_dedupe_prefers_restartable | P |
| defaults TestToolsetRestartCandidates_EmptyNameSkipped | toolset_restart_candidates_empty_name_skipped | P |
| defaults TestAttachToolsetRestartCompletion | attach_toolset_restart_completion_wires_restart_item | P (fn renamed: a test fn named like the production fn shadows it through the glob import) |
| defaults TestAttachToolsetRestartCompletion_QueriesFreshOnEachCall (PR #3728) | attach_toolset_restart_completion_queries_fresh_on_each_call | P |
| defaults TestEffortCandidates_ReturnsSupportedLevelsInOrder | effort_candidates_returns_supported_levels_in_order | P |
| defaults TestEffortCandidates_NoSupportedLevelsIsEmpty | effort_candidates_no_supported_levels_is_empty | P |
| defaults TestAttachEffortCompletion | attach_effort_completion_wires_effort_item | P (renamed, same shadowing reason) |
| defaults TestAttachEffortCompletion_QueriesFreshOnEachCall (PR #3728) | attach_effort_completion_queries_fresh_on_each_call | P |
| defaults TestDropCandidates_ReturnsAttachedFilesInOrder | drop_candidates_returns_attached_files_in_order | P |
| defaults TestDropCandidates_NoAttachmentsIsEmpty | drop_candidates_no_attachments_is_empty | P |
| defaults TestAttachDropCompletion | attach_drop_completion_wires_drop_item | P (renamed) |
| defaults TestAttachDropCompletion_QueriesFreshOnEachCall (PR #3728) | attach_drop_completion_queries_fresh_on_each_call | P |
| defaults TestParseSlashCommand_Login (2 subtests) | parse_slash_command_login_{without_argument,with_provider_argument} | P |
| defaults TestParseSlashCommand_Logout (2 subtests) | parse_slash_command_logout_{without_argument,with_provider_argument} | P |
| defaults TestLoginProviderCandidates | login_provider_candidates_on_login_item | P (renamed) |
| defaults(agent) TestAgentCommandItem_WiredForSlashDispatch | agent_command_item_wired_for_slash_dispatch | P |
| defaults(agent) TestAgentCommandItem_ParseForwardsCommandWithArg | agent_command_item_parse_forwards_command_with_arg | P |
| defaults(agent) TestAgentCommandItem_ParseForwardsCommandNoArg | agent_command_item_parse_forwards_command_no_arg | P |
| defaults(mcp) TestMCPPromptItem_WiredForSlashDispatch | mcp_prompt_item_wired_for_slash_dispatch | P |
| defaults(mcp) TestMCPPromptItem_ParseMapsArgToFirstArgument | mcp_prompt_item_parse_maps_arg_to_first_argument | P |
| defaults(mcp) TestMCPPromptItem_ParseNoArgNoRequiredRunsEmpty | mcp_prompt_item_parse_no_arg_no_required_runs_empty | P |
| defaults(mcp) TestMCPPromptItem_ParseNoArgWithRequiredOpensDialog | mcp_prompt_item_parse_no_arg_with_required_opens_dialog | P |
| defaults(plans) TestParseSlashCommand_Plans | parse_slash_command_plans | P |
| defaults(plans) TestPlansCommandRegistration | plans_command_registration | P |

### components/tour (`components/tour/tour_test.rs`; 17 tests)

| Go test | Rust | Status |
|---|---|---|
| TestNew_Inactive | test_new_inactive | P |
| TestNilModel_Safe | test_nil_model_safe | A (nil receiver → zero value) |
| TestStart_ShowsFirstStep | test_start_shows_first_step | P |
| TestObserve_SendMessageCompletesFirstStep | test_observe_send_message_completes_first_step | P |
| TestObserve_SlashCommandDoesNotCompleteFirstStep | test_observe_slash_command_does_not_complete_first_step | P |
| TestObserve_StaleAdvanceIgnored | test_observe_stale_advance_ignored | P |
| TestObserve_ToolStepChecks | test_observe_tool_step_checks | A (legacy verb via `ResumeType::parse`) |
| TestObserve_PaletteStep | test_observe_palette_step | P |
| TestObserve_SlashStep | test_observe_slash_step | P |
| TestAdvance_SkipsSteps | test_advance_skips_steps | P |
| TestQuit_ReportsNotCompleted | test_quit_reports_not_completed | P |
| TestLayer_RequiresRoom | test_layer_requires_room | P |
| TestLayer_AnchorsBottomRightOfContent | test_layer_anchors_bottom_right_of_content | A (public Layer fields) |
| TestView_ReadStepShowsContinueHint | test_view_read_step_shows_continue_hint | P |
| TestView_LastStepShowsFinishHint | test_view_last_step_shows_finish_hint | P |
| TestProgressLabel | test_progress_label | P |
| TestRestart_ResetsProgress | test_restart_resets_progress | P |

### Deferred-test completion: input, messages, service, cost, and todotool

| Go test | Rust | Status |
|---|---|---|
| core/input TestRapidEditsAndFocusChanges | core::input_test::rapid_edits_and_focus_changes | P (paused tokio clock; Deviation 57) |
| core/input TestDirectAreaEditsWakeCursor | core::input_test::direct_area_edits_wake_cursor | P (paused tokio clock; Deviation 57) |
| messages TestInlineEditBlinkPreservesTranscript | components::messages::tests::inline_edit_blink_test::inline_edit_blink_preserves_transcript | P (Deviation 57) |
| service TestSessionStateRestoredEvaluatorCosts | service::tests::session_state_restored_evaluator_costs | P (persisted evaluation costs; Deviation 24) |
| cost TestGatherCostDataConcurrentSessionUsageFallback | dialog::cost_test::gather_cost_data_concurrent_session_usage_fallback | P (`set_usage` + cost under one session write lock) |
| cost TestCostDialogCacheIncludesUnknownSubSessionEvaluation | dialog::cost_test::cost_dialog_cache_includes_unknown_sub_session_evaluation | P |
| cost TestGatherCostDataConcurrent | — | S (message usage-history APIs absent; Deviation 58) |
| cost TestCostDialogEvaluatorRemoteChatFallback | — | S (message usage-history APIs absent; Deviation 58) |
| cost TestCostDialogEvaluationHistoryOnly | — | S (evaluation usage-history APIs absent; Deviation 58) |
| cost TestCostDialogEvaluationHistoryDeduplicatesTree | — | S (evaluation usage-history APIs absent; Deviation 58) |
| cost TestCostDialogEvaluationHistoryKeepsChatFallback | — | S (both transient histories absent; Deviation 58) |
| cost TestCostDialogCacheIncludesEvaluationHistory | — | S (`evaluation_usage_history_count` absent; Deviation 58) |
| cost TestGatherCostDataConcurrentEvaluationHistory | — | S (evaluation usage-history APIs absent; Deviation 58) |
| cost TestCostDialogEvaluatorDoesNotDuplicateChildChat | — | S (both transient histories absent; Deviation 58) |
| todotool TestRenderCacheReflectsTodoChanges | todotool::tests::render_cache_reflects_todo_changes | P |
| todotool TestRenderCacheKeyedByWidth | todotool::tests::render_cache_keyed_by_width | P |
| todotool TestInvalidateCacheForcesRecompute | todotool::tests::invalidate_cache_forces_recompute | P |
| todotool TestRenderCacheBounded | todotool::tests::render_cache_bounded | P |
| todotool TestLoadFromSessionShowsLastTodoList | todotool::tests::load_from_session_shows_last_todo_list | P |
| todotool TestSetTodosRedactedMetadata | — | S (`ruagent-hooks` dev dependency required; Deviation 44) |

The cost-dialog file now maps 31 of 39 Go tests; the eight skips above are
all blocked by the same missing runtime history surface.

### dialog login/logout deferred tests

All 17 `login_test.go` functions and all 22 `logout_test.go` functions have
1:1 Rust coverage in `dialog/login_test.rs` and `dialog/logout_test.rs`.
Go's blocking auth operations run in `Cmd`s so constructors and Esc handling
remain non-blocking. Tests that render global styles hold
`styles::test_lock()`; the unreadable-path clipboard test also holds
`clipboard::test_lock()`.

### page/chat deferred tests

| Go test group | Rust | Status |
|---|---|---|
| TestRoutedTimerExpiryDrivesSidebarOnOwnerPage | routed_timer_expiry_drives_sidebar_on_owner_page | P |
| TestAsyncInputRetiredWhileEnqueueIsBlocked | async_input_retired_while_enqueue_is_blocked | P |
| TestStartupBannerColorsSurviveChatLayout, TestBannerSnowSettlesOnWordmark, TestBannerSnowParallaxFollowsPointer, TestBannerSnowSyncSkipsTranscriptRender | matching snake_case tests in `banner_animation_test.rs` | P |
| TestProcessMessageCapturesRunCancel | process_message_captures_run_cancel | P |
| TestCompactWorkDurationIncludesAttentionPause | compact_work_duration_includes_attention_pause | P |
| TestRoutedHandoffLiveAndRestored | routed_handoff_live_and_restored | A (live cases complete; restored routing decisions remain absent from `ruagent-runtime`) |
| TestComputeSidebarLayout_Top, TestComputeSidebarLayout_Bottom, TestComputeSidebarLayout_ZeroValueDefaultsToRight | matching snake_case tests in `layout_position_test.rs` | P |
| TestSetLayoutSettingsForwardsInfoModeToSidebar, TestSetLayoutSettingsForwardsActiveAgentsOnlyToSidebar, TestSetLayoutSettingsForwardsVisibilityToSidebar, TestSectionVisibilityMapsAllFields, TestAgentInfoModeMapsValues, TestStartupBannerIsCenteredInEmptyChat | matching snake_case tests in `layout_position_test.rs` | P |
| TestAppBatchedSkillContentKeepsSessionIdentity, TestAppBatchedParallelSkillContentStaysSeparate, TestDelayedCancellationCleanupDoesNotSplitNextReply | matching snake_case tests in `skill_output_test.rs` | A (`ruagent-app` batching is represented by the same per-batch merge at the TUI boundary) |
| TestEvaluationUsageEventKeepsTransientAccountingSeparate | — | S (transient usage histories absent; Deviation 58) |
| TestEvaluationUsageSnapshotsKeepChatHistoryAndChildContextSeparate | — | S (transient usage histories absent; Deviation 58) |
| TestImageOutputGuard_RuntimeToTUI_RejectsBeforeDispatchAndClearsSpinner | — | S (`ruagent-model` dependency required; Deviation 59) |

### Gap pass (wt/w-tui): sidebar, messages, message, notification

| Go test | Rust | Status |
|---|---|---|
| sidebar TestSidebar_TitleEditStateTransitions … TestSidebar_TitleEditRollbackAndManualProtection (14) | `components::sidebar::tests::title_edit_test::test_sidebar_*` (same names, snake_case) | P |
| sidebar TestAnimationFastPathMatchesFullRebuild | streaming_perf_test::test_animation_fast_path_matches_full_rebuild | P (deterministic `animationtest` clock replaces `immediateScheduler`) |
| sidebar TestAnimationFastPathTracksSpinnerFrame | streaming_perf_test::test_animation_fast_path_tracks_spinner_frame | P |
| sidebar BenchmarkStreamingView* (2) | — | S (benchmarks) |
| messages TestFindURLSpansRunePrefixEquivalenceRandom | urldetect_rune_prefix_test::find_url_spans_rune_prefix_equivalence_random | A (seeded `StdRng` instead of PCG(7,11); invalid-UTF-8 alphabet entries become U+FFFD as Go decodes them) |
| messages TestMaxBottomSlackScalesWithViewportHeight | slack_test::max_bottom_slack_scales_with_viewport_height | P |
| notification TestNotification_ClipsToTerminal | notification::tests::notification_clips_to_terminal | A (layer content checked instead of `Compositor.Render`, which the lipgloss subset lacks) |
| dialog TestManagerSettingsTabsRemainClickableAfterDragging | settings_layout_test::manager_settings_tabs_remain_clickable_after_dragging | P (lives beside the settings tab-click helper) |
| dialog TestManagerDrawsSettingsScrollbarOnFirstResizedFrame | settings_layout_test::manager_draws_settings_scrollbar_on_first_resized_frame | P (`animationtest` clock) |
| dialog TestSettingsValueKeysRevealSnapBackToSelection (3 subtests) | settings_layout_test::settings_value_keys_reveal_snap_back_to_selection | P (one loop over space/left/right) |
| message TestStyledAssistantLinesTransformRunsOnce | — | S (lipgloss subset has no `Style.Transform`) |
| message TestStyledAssistantLinesEvaluatesBorderColorPerLine | — | S (lipgloss colours are values, no dynamic `color.Color` interface) |

### Gap pass (wt/w-tui): page/chat queue + generated media

| Go test | Rust | Status |
|---|---|---|
| TestQueueFlow_PopFromQueue, TestReadOnly_AllowsSlashCommands, TestReadOnly_RejectsBypassQueueCommands | `page::chat::tests::queue_test::{queue_flow_pop_from_queue, read_only_allows_slash_commands, read_only_rejects_bypass_queue_commands}` | P |
| TestHandleSendMsg_ForkSkillRunsViaFork | queue_test::handle_send_msg_fork_skill_runs_via_fork | A (`MockChatApp.fork_skills` stands in for the skills toolset; bounded poll replaces `synctest.Wait`) |
| TestHandleSendMsg_InlineSkillRunsViaResolveInput | queue_test::handle_send_msg_inline_skill_runs_via_resolve_input | A (mock `resolve_input` is identity, so the `<skill>` expansion is asserted in the app crate, not here) |
| TestFollowUpFlow_BusyAgent_UsesRuntimeFollowUpQueue, TestSteerFlow_BusyAgent_SteersMessage, TestSteerFlow_ExplicitQueue_SkipsSteering, TestSteerFlow_QueueSendMode_QueuesPlainSend, TestSteerFlow_SteerRejected_FallsBackToQueue, TestSteerFlow_ForkSkillWhileBusy_Queues, TestSteerFlow_NoApp_FallsBackToQueue, TestHandleSendMsg_BypassQueueExecutesWhileWorking | matching snake_case tests in queue_test.rs | P |
| TestRecallFlow_KeepsProvenance | queue_test::recall_flow_keeps_provenance | A (recall travels on the context via `with_recall`; asserted with `is_recall` at the steer, follow-up and run seams) |
| TestOptionUpRecallsStartupPrompts, TestOptionUpRestoresAllPendingMessageTypes, TestConsumedSteerIsNotRestored | matching snake_case tests | P (runtime-side withdrawal asserted through `MockChatApp.cancelled_pending`) |
| TestHiddenSkillSubmission | — | S (needs `build_command_categories` over a real app; the TUI crate only has the `CommandCategoriesSource` seam) |
| generated_media TestMessageAdded_* (13), TestInit_RestoredSessionResolvesGeneratedMedia, TestCollectRestoredGeneratedMedia_{TargetsOwningMessage,NoCapability}, TestMessageAddedReturnsResolutionOnlyAsLocalWork, TestLocalMediaResultCannotReplaceReloadedPlaceholder, TestCanonical* (4) | matching snake_case tests in generated_media_test.rs | A (placeholders read from the messages list state and updates from `GeneratedMediaResolvedMsg`, instead of Go's recording wrapper) |
| TestMessageAdded_ExternalRootRefStaysUnavailable | covered by message_added_unknown_root_ref_stays_unavailable | A (`ArtifactRootKind` has no unknown variant; "external" and "" both decode to `None`) |

### Editor attachment model (code migration, wt/w-tui)

Migrated from `components/editor/editor.go` + `pending_paste.go`:

- `attachment` slice → `EditorModel.attachments: Vec<AttachmentEntry>`
  (`path`, `placeholder`, `label`, `image`, `size_bytes`, `is_temp`),
  replacing the earlier `images`/`files` maps; insertion order is kept.
- Oversized pastes (> 500 chars or ≥ 5 newlines, CR/CRLF normalised) are
  buffered to `<data dir>/pastes/paste-*.txt` (dir `0700`, exclusive
  create) as `@paste-N`, expanded back into the content on send (longest
  name first) and deleted after collection or `cleanup`.
- Bracketed paste goes through Go's `insertPaste` → `insertClipboard`
  path (was: ad-hoc staging that skipped the text fallback).
- `stageFileAttachments` is atomic (rollback on unsupported type or
  invalid path) and no longer inserts text itself.
- `registerFile`: absolute path, traversal/symlink rejection, regular
  files only, `< 5 MiB`, idempotent, label `name (size)`.
- `collectAttachments` clears the list, keeps file refs lazy, reads paste
  buffers; `retainDraftImages` drops images whose placeholder left the
  draft; `SetValue` re-syncs the banner.
- `@` completion opens with paste items plus "Browse files…"
  (`AttachFileMsg`), Go `getPasteCompletionItems`.
- Removed the non-Go `editor::validate_file_path` duplicate.

Deviation: `EditorModel.pastes_dir` is a crate-private test seam; Go tests
override the global data dir, which would race parallel Rust tests.

Tests (important paths only, `components/editor/paste_test.rs`, 15):
inline limits, CR normalisation, CR-delimited buffering, paste expansion on
send, paste collection/cleanup, path parsers (Unix/Windows/WT), supported
types, real-file parsing, path security (symlink, traversal), 5 MiB limit,
drag-and-drop attach + rollback + symlink/traversal rejection, attach
dedupe/label. Intentionally not ported: the remaining `clipboard_image_test`
(OS clipboard readers), `suggestion_test` overlay pixel cases,
`completion_load_test` timing races, `viewport_test`.

### Root `pkg/tui` routing (code migration, wt/w-tui)

New `tui/routing.rs` (from `tui.go` `update`, `dispatch.go`, `handlers.go`):

- `tea.PasteMsg` → dialog when open, else the inline-edit chat page, else
  the active editor (previously pastes never reached the editor).
- `editor.ClipboardMsg` → the editor that started the read, found by
  `EditorModel::instance_id` / `ClipboardMsg::target` (Go compares the
  `Editor` pointer); the editor also ignores foreign results.
- `InsertFileRefMsg`, `AttachFileMsg` (empty path or failure opens the file
  picker, Go `handleAttachFile`), `RestorePendingMessagesMsg` (refill +
  focus editor).
- `CloseTabMsg` (last tab spawns a replacement first; kept when there is
  no spawner), `ToggleSplitDiffMsg` (session toggle, async userconfig
  persist, re-render diffs).
- `ElicitationResponseMsg` → `TuiApp::resume_elicitation` (error →
  notification); previously dropped, which left MCP elicitations blocked.
- `OpenURLMsg` → `ruagent_platform::chatgpt::open_browser` (Go
  `browser.Open`, scheme-validated).
- Dialog openers: model picker (capability + empty checks), cost dialog,
  session browser (async store read), `LoadSessionMsg` (async load; empty
  current session replaced in place, otherwise a new tab; already-open
  session switches tab).

- `/settings` (`tui/settings.rs`): `OpenSettingsDialogMsg` builds
  `Preferences` from `userconfig::get()` + live model state;
  `ApplySettingsMsg` applies layout, send/interrupt mode, banner, compact
  work log, visible replies, split diff, expand thinking and hide tool
  results to every tab, then persists via Go's `savePreferences` mapping
  (defaults written as unset; default layout clears the entry) and reports
  "Settings updated" / "Settings applied but could not be saved";
  `PreviewLayoutMsg`, `PreviewVisibleRepliesMsg`, `CancelLayoutPreviewMsg`.
  Left out: image-writer toggle, tab-bar title length / hide-single,
  top-margin resize, scroll-edge fade and sticky-user globals.

- Commands (`tui/commands.rs`): `AgentCommandMsg` (URL commands open the
  browser with `{{session_id}}` query-escaped; `agent:` commands switch
  first and never send when the switch fails), `MCPPromptMsg`,
  `ShowMCPPromptInputMsg` (opens the prompt input dialog),
  `RestartToolsetMsg` (async, usage error on empty name), `TogglePauseMsg`
  (pausing / paused / resumed states).
  New `TuiApp` defaults: `execute_mcp_prompt` (unsupported),
  `lookup_command` (from `current_agent_commands`), `resolve_command`
  (`resolve_input`). **Blocked (cross-crate):** `ruagent-app`'s
  `AppTuiAdapter` should override these to delegate to `App::lookup_command`
  / `App::resolve_command` / `App::execute_mcp_prompt`; not done here
  because the disk rule limits builds to `ruagent-tui`.

- Themes (`tui/theme.rs`): `ChangeThemeMsg` (auto-theme toggle, load
  error notice, persisted via `save_theme_to_user_config`), `ThemePreviewMsg`
  (unknown refs ignored), `ThemeCancelPreviewMsg`, and `ThemeChangedMsg`
  now restyles dialogs plus every tab's page and editor (was: active page
  only). Left out: DEC 2031 mode toggling, theme file watcher retarget.

- `/login` / `/logout` (`tui/login.rs`, Go `login.go`): ChatGPT provider
  (status from the credentials snapshot + fingerprint, env-override
  detection, `start_login` flow adapter, fingerprint-guarded logout),
  `OpenLoginDialogMsg` / `OpenLogoutDialogMsg` guards (cassette mode,
  remote runtime, login/logout mutual exclusion, provider selection and
  Go's exact error texts), sandbox callback note. The async chatgpt API runs
  on one long-lived auth runtime so the OAuth callback listener survives
  between `start` and `wait`. New `TuiApp::is_remote_runtime` default
  (`false`); `AppModel::login_providers_fn` is the Go `loginProvidersFn`
  seam. Left out: startup-deferred auth dialogs (`startupDialogCommand`),
  the per-model `token_key` env-override probe.

Deviation: `replaceActiveSession` does not respawn the workspace runtime
when the loaded session's working dir differs (no `ReplaceRunnerApp` in
the Rust supervisor yet). Still left out at the root: context breakdown, side query, plans, theme preview/auto theme, tmux visibility, program status/resume,
external editor, shell handoff, tour.

Tests (`tui/tests.rs`, 10 + `tui/settings.rs` 2): URL placeholder escaping, agent command URL/switch guard, unsupported pause/restart/MCP notices, settings apply/save, elicitation resume, paste routing, clipboard target routing,
attach-file picker/attach/failure, last-tab close, pending restore,
unsupported-dialog notices.

### edit_file view (code migration, wt/w-tui)

`components/tool/editfile/{mod.rs,render.rs,wordiff.rs}` now port
`editfile.go`, `render.go` and the rest of `wordiff.go`: header (friendly
header or name + home-shortened path), one-line errors, hidden-results
mode, unified diff (dual line numbers from 60 columns, wrapped
continuation rows), split diff (falls back to unified under 80 columns),
hunk headers, `Diff truncated`, collapsed `+N / -M` summary, confirmation
preview computed from the file on disk, word-level emphasis (Dice
similarity ≥ 0.40, ≤ 5 islands, indentation never emphasized), render cache
per tool call cleared on theme change; registered for `edit_file` in the
default registry. The syntect highlighter of the markdown renderer was
extracted into `codeblock::highlight_token_types` (markdown output
unchanged). Deviations: syntect instead of chroma lexers; token LCS
instead of Go's Myers `lcs` (tie-breaking may differ); cache cleared when
full instead of LRU. Tests (3): word-diff gating, unified/split/counts,
collapsed + confirmation preview.

## Deferred (next round / later waves)

`scrollbar`, `scrollview`, `statusbar`,
`internal/*` (ansiline, editorname, resizegrip, termfeatures); everything in
`ru-tui-core` beyond the renderers. From the `tui` subset: terminal input
decoding (keypad/mouse escape sequences → `Key` codes), `tea.Every`,
`help.Model` rendering, bubbles widgets, `SetClipboard`/`SuspendMsg`/
`ExecProcess` program options, signals.

## Validation status

- `cargo test -p ruagent-tui -p ruagent-leantui`: `ruagent-tui` 1,878
  passed; `ruagent-leantui` 226 unit tests plus 1 integration test passed;
  doc tests passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.

## Gap inventory (for full `pkg/tui` / `ruagent run` without `--lean`)

Ordered by what is needed to reach the first interactive chat screen (~49k Go LOC remaining across unported packages):

| Order | Go package(s) | Go LOC (non-test) | Blocks |
|---|---|---|---|
| 1 | `messages` (all 14 files ported) | done | `editor`, `chat`, `dialog`, `tui.go` (`SendMsg`, `StartShellMsg`, `OpenDialogMsg`, …) |
| 2 | `core/input` (245; next) + `internal/{termfeatures,editorname,resizegrip}` (**ported**: 7/7 tests) | 245 | `editor`, `chat`, `sidebar`, `tui.go` |
| 3 | `components/editor` (**ported**: 28/28 tests; + `history.rs`) (`components/completion`: **done**; `components/contextbar`: **done** 6/6; `components/editor/completions`: **ported** 8/8 + `commands.rs`) | done | `page/chat` input box, file/slash autocomplete, attachment preview |
| 4 | `components/{scrollbar,scrollview,message,reasoningblock,workblock,messages,transcript}` + `tool/{defaults,userprompt}` | 10,986 | `page/chat` scrollable transcript & tool/message rendering |
| 5 | `components/{notification,statusbar,tab,tabbar,sidebar}` + `banner` | 6,435 | `page/chat` chrome, statusbar, tabs, sidebar, welcome banner |
| 6 | `service/{tuistate,tabstate,supervisor}` | 913 | `tui.go` session/tab lifecycle & persisted UI state |
| 7 | `page/chat` (10 files) | 3,991 | `tui.go` primary interactive chat page |
| 8 | `commands` + `commands/defaults` (950) + root `pkg/tui` (`tui.go` + 22 files, 8,655) | 9,605 | `crates/cli` `runFullTUI` (`ruagent run`) |
| 9 | `components/toolconfirm` (**done** 6/6), `dialog/toolconfirmation` (**done** 22/22), `dialog/common` (**done** 52/52), `dialog` (14,714; root: `base` + `exit_confirmation` + `interrupt_confirmation` + `max_iterations` + `effort_picker` + `readonly_scroll_dialog` + `skills` + `snapshot` + `tour_offer` **done**, remaining dialogs next), `components/tour` (367) (`elicitform`: **in progress: agy-ui**) | 17,084 | Interactive tool confirmation, model/session/settings/elicitation dialogs |
| 8 | `commands` + `commands/defaults` (**ported**: parser 1/1 + defaults 32/32 Go test funcs, 55 Rust tests) + root `pkg/tui` (`tui.go` + 22 files, 8,655) | 9,605 | `crates/cli` `runFullTUI` (`ruagent run`) |
| 9 | `components/toolconfirm` (**done** 6/6), `dialog/toolconfirmation` (**done** 22/22), `dialog/common` (**done** 52/52), `dialog` (14,714), `components/tour` (367) (`elicitform`: **in progress: agy-ui**) | 17,084 | Interactive tool confirmation, model/session/settings/elicitation dialogs |
| 10 | `image` (remaining ~700), `recorder` (548), `tuitest` (**done** 13/13: driver, clipboard, debug, golden, matchers, mouse) | ~1,248 | Kitty image loading/output, SVG/video recording, full-TUI driver tests |
