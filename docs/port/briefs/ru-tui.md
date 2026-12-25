# ru-tui

**Owns:** `crates/tui/**` (new crate, name `ruagent-tui`), `docs/port/tui.md`.

**Scope for this round (renderers only, they depend only on `crates/support`):** port from `../docker-agent/pkg/tui/`:
1. `styles` (theme, YAML themes, 103 Go tests)
2. `components/markdown` (150 tests)
3. `components/latex`, `components/mermaid` (golden-file tests; the mermaid parser may already be in `crates/support`, check first)
4. then small leaf components if time remains: `animation`, `components/spinner`, `scrollbar`, `scrollview`, `statusbar`, `internal/*`

Do not start `tui/components/messages`, dialogs, chat page or the app wiring. Those are later waves. See the `ru-tui-core` section of `docs/port/WAVES.md`.

**Crates:** `ratatui`, `crossterm`, `pulldown-cmark`, `syntect`, `unicode-width`, `unicode-segmentation`. Pick versions that build on stable Rust 1.80 as set in the root `Cargo.toml`.

**Golden tests:** copy Go `testdata/*.golden` byte for byte and compare byte-exact. If lipgloss/glamour output cannot be reproduced exactly, keep the Go golden as the target, document each difference under "Deviations", and add Rust-native goldens only for the differing cases.

**Done when:** `styles`, `markdown`, `latex`, `mermaid` ported with a complete test ledger; tests, clippy and fmt clean.
