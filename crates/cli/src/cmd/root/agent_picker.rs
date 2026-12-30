//! Port of `cmd/root/agent_picker.go`: the `--agent-picker` full-screen
//! chooser shown before `run` resolves its agent.
//!
//! Deviations: the YAML viewer is a small local viewport (no `bubbles`
//! viewport in `ruagent-tui`; soft-wrap off, as in Go); syntax colours come
//! from `ruagent_tui`'s syntect-backed highlighter instead of chroma lexers;
//! the terminal driver has no per-view background colour or window title.

use std::path::Path;
use std::time::Instant;

use ruagent_config::latest;
use ruagent_configload::config::sources::{self, ResolveOptions};
use ruagent_configload::config::{is_url_reference, load, LoadOptions};
use ruagent_core::Context;
use ruagent_platform::environment::DynProvider;
use ruagent_tui::bubbles::key::{self, Binding};
use ruagent_tui::components::scrollbar;
use ruagent_tui::components::toolcommon::truncate_text;
use ruagent_tui::dialog::common::base::{help_keys_width, render_help_keys};
use ruagent_tui::lipgloss::{self, Position, Style};
use ruagent_tui::messages::WheelCoalescedMsg;
use ruagent_tui::styles;
use ruagent_tui::tea::{
    self, Cmd, KeyPressMsg, Model, MouseButton, MouseClickMsg, MouseMotionMsg, Msg, View,
    WindowSizeMsg,
};

/// Go `agentPickerDefaultsSpec`.
pub(super) const AGENT_PICKER_DEFAULTS_SPEC: &str = "defaults";

/// Go `defaultAgentPickerRefs`: built-in agents plus configs in ~/.agents.
pub(super) fn default_agent_picker_refs() -> Vec<String> {
    let mut refs = sources::builtin_agent_names();
    let home = ruagent_support::paths::get_home_dir();
    if home.as_os_str().is_empty() {
        return refs;
    }
    refs.extend(agent_refs_in_dir(&home.join(".agents")));
    refs
}

/// Go `agentRefsInDir`: config files directly in `dir`, sorted; special
/// files are skipped so a stray FIFO cannot hang the config read.
fn agent_refs_in_dir(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_config_file_name(n))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| dir.join(n))
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

/// Go `isConfigFileName`.
fn is_config_file_name(name: &str) -> bool {
    matches!(
        Path::new(name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .as_deref(),
        Some("yaml" | "yml" | "hcl")
    )
}

/// Go `parseAgentPickerRefs`.
pub(super) fn parse_agent_picker_refs(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == AGENT_PICKER_DEFAULTS_SPEC {
        return default_agent_picker_refs();
    }
    let refs: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if refs.is_empty() {
        default_agent_picker_refs()
    } else {
        refs
    }
}

/// How the picker ended (Go's sentinel errors + the chosen ref).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Agent {
        agent_ref: String,
        lean: bool,
    },
    /// Go `errAgentPickerCancelled`.
    Cancelled,
    /// Go `errAgentPickerStartBoard`.
    StartBoard,
}

/// Go `agentChoice`.
#[derive(Debug, Clone, Default)]
struct AgentChoice {
    agent_ref: String,
    description: String,
    tags: Vec<String>,
    yaml: String,
    err: Option<String>,
}

/// Go `loadAgentChoices`: a ref that fails to load is still listed with
/// its error.
async fn load_agent_choices(
    ctx: &Context,
    refs: &[String],
    env: &DynProvider,
    flavors: &[String],
) -> Vec<AgentChoice> {
    let mut choices = Vec::with_capacity(refs.len());
    for r in refs {
        let mut choice = AgentChoice {
            agent_ref: r.clone(),
            ..Default::default()
        };
        let source = match sources::resolve(r, Some(env.clone()), &ResolveOptions::default()) {
            Ok(s) => s,
            Err(e) => {
                choice.err = Some(e.to_string());
                choices.push(choice);
                continue;
            }
        };
        if let Ok(raw) = source.read(ctx).await {
            choice.yaml = String::from_utf8_lossy(&raw).into_owned();
        }
        let opts = LoadOptions::new()
            .with_flavors(flavors.iter().cloned())
            .with_versions(Some(ruagent_config::legacy::register));
        let cfg: latest::Config = match load(ctx, &*source, opts).await {
            Ok(c) => c,
            Err(e) => {
                choice.err = Some(e.to_string());
                choices.push(choice);
                continue;
            }
        };
        if !cfg.agents.is_empty() {
            choice.description = cfg.agents.first().description.clone();
        }
        if !cfg.metadata.description.is_empty() {
            choice.description = cfg.metadata.description.clone();
        }
        choice.tags = cfg.metadata.tags.clone();
        choices.push(choice);
    }
    choices
}

/// Go `selectAgentRef`: a single ref is returned without any UI.
pub(super) async fn select_agent_ref(
    ctx: &Context,
    refs: &[String],
    env: &DynProvider,
    initial_lean: bool,
    flavors: &[String],
) -> std::result::Result<Selection, String> {
    match refs {
        [] => return Err("no agent refs to choose from".into()),
        [only] => {
            return Ok(Selection::Agent {
                agent_ref: only.clone(),
                lean: initial_lean,
            })
        }
        _ => {}
    }
    let choices = load_agent_choices(ctx, refs, env, flavors).await;
    let mut m = PickerModel::new(choices);
    m.lean_mode = initial_lean;
    let result = ruagent_tui::tui::terminal::run_terminal(m)
        .await
        .map_err(|e| e.to_string())?;
    if result.cancelled {
        return Ok(Selection::Cancelled);
    }
    if result.start_board {
        return Ok(Selection::StartBoard);
    }
    Ok(Selection::Agent {
        agent_ref: result.choices[result.cursor].agent_ref.clone(),
        lean: result.lean_mode,
    })
}

/// Go `agentPickerKeyMap`.
struct Keys {
    up: Binding,
    down: Binding,
    choose: Binding,
    details: Binding,
    lean: Binding,
    board: Binding,
    quit: Binding,
}

fn keys() -> Keys {
    Keys {
        up: Binding::new()
            .with_keys(&["up", "k"])
            .with_help("↑/k", "up"),
        down: Binding::new()
            .with_keys(&["down", "j"])
            .with_help("↓/j", "down"),
        choose: Binding::new()
            .with_keys(&["enter", "space"])
            .with_help("enter", "select"),
        details: Binding::new().with_keys(&["?"]).with_help("?", "view yaml"),
        lean: Binding::new().with_keys(&["l"]).with_help("l", "lean mode"),
        board: Binding::new()
            .with_keys(&["b"])
            .with_help("b", "open board"),
        quit: Binding::new()
            .with_keys(&["esc", "ctrl+c", "q"])
            .with_help("esc", "cancel"),
    }
}

// Card and panel geometry (Go constants; see the hit-testing helpers).
const CARD_WIDTH: usize = 70;
const MIN_CARD_WIDTH: usize = 24;
/// 3 content rows plus a top and bottom border.
const CARD_HEIGHT: usize = 5;
const CARD_GAP: usize = 0;
/// border + padding + title + blank + subtitle + blank.
const CARDS_TOP: i32 = 6;
/// border + horizontal padding.
const CARDS_LEFT: i32 = 5;
/// Non-card panel rows, shared by `panel_size` and `visible_count`.
const PANEL_OVERHEAD: usize = 12;
const BOARD_GAP: &str = "   ";

const DETAILS_DIALOG_WIDTH: usize = 110;
const DETAILS_DIALOG_HEIGHT: usize = 36;
/// border (2) + padding (2) + title + blank + help.
const DETAILS_CHROME_ROWS: usize = 7;
/// border (2) + padding (4) + scrollbar.
const DETAILS_CHROME_COLS: usize = 2 + 4 + scrollbar::WIDTH;

/// Minimal `bubbles/viewport` (soft-wrap off, fill height).
#[derive(Default)]
struct Viewport {
    lines: Vec<String>,
    offset: usize,
    width: usize,
    height: usize,
}

impl Viewport {
    fn set_content(&mut self, s: &str) {
        self.lines = s.split('\n').map(String::from).collect();
        self.clamp();
    }
    fn max_offset(&self) -> usize {
        self.lines.len().saturating_sub(self.height)
    }
    fn clamp(&mut self) {
        self.offset = self.offset.min(self.max_offset());
    }
    fn scroll(&mut self, delta: isize) {
        self.offset = self
            .offset
            .saturating_add_signed(delta)
            .min(self.max_offset());
    }
    fn update_key(&mut self, k: &KeyPressMsg) {
        let page = self.height.max(1) as isize;
        match k.to_string().as_str() {
            "up" | "k" => self.scroll(-1),
            "down" | "j" => self.scroll(1),
            "pgup" | "b" => self.scroll(-page),
            "pgdown" | "f" | "space" => self.scroll(page),
            "ctrl+u" | "u" => self.scroll(-page / 2),
            "ctrl+d" | "d" => self.scroll(page / 2),
            "home" | "g" => self.offset = 0,
            "end" | "G" => self.offset = self.max_offset(),
            _ => {}
        }
    }
    fn view(&self) -> String {
        let mut out: Vec<String> = self
            .lines
            .iter()
            .skip(self.offset)
            .take(self.height)
            .map(|l| {
                let l = ruagent_tui::ansi::truncate(l, self.width, "");
                lipgloss::place_horizontal(self.width, Position::Left, &l, " ", None)
            })
            .collect();
        while out.len() < self.height {
            out.push(" ".repeat(self.width));
        }
        out.join("\n")
    }
}

/// Go `agentPickerModel`.
struct PickerModel {
    choices: Vec<AgentChoice>,
    cursor: usize,
    width: usize,
    height: usize,
    cancelled: bool,
    lean_mode: bool,
    start_board: bool,
    offset: usize,
    show_details: bool,
    details: Viewport,
    details_bar: scrollbar::Model,
    last_click_index: Option<usize>,
    last_click_time: Option<Instant>,
}

impl PickerModel {
    fn new(choices: Vec<AgentChoice>) -> Self {
        Self {
            choices,
            cursor: 0,
            width: 0,
            height: 0,
            cancelled: false,
            lean_mode: false,
            start_board: false,
            offset: 0,
            show_details: false,
            details: Viewport::default(),
            details_bar: scrollbar::Model::new(),
            last_click_index: None,
            last_click_time: None,
        }
    }

    fn move_up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
        self.clamp_offset();
    }

    fn move_down(&mut self) {
        if self.cursor + 1 < self.choices.len() {
            self.cursor += 1;
        }
        self.clamp_offset();
    }

    /// Go `visibleCount`.
    fn visible_count(&self) -> usize {
        let n = self.choices.len();
        if self.height == 0 {
            return n;
        }
        let stride = CARD_HEIGHT + CARD_GAP;
        let fit =
            (self.height as isize - PANEL_OVERHEAD as isize + CARD_GAP as isize) / stride as isize;
        n.min(fit.max(1) as usize)
    }

    /// Go `clampOffset`.
    fn clamp_offset(&mut self) {
        let n = self.visible_count();
        self.offset = self.offset.min(self.choices.len().saturating_sub(n));
        if self.cursor < self.offset {
            self.offset = self.cursor;
        } else if n > 0 && self.cursor >= self.offset + n {
            self.offset = self.cursor + 1 - n;
        }
    }

    fn reset_click_tracking(&mut self) {
        self.last_click_index = None;
        self.last_click_time = None;
    }

    fn handle_key(&mut self, k: &KeyPressMsg) -> Cmd {
        let keys = keys();
        // The YAML dialog captures every key while open.
        if self.show_details {
            if key::matches(k, &[&keys.quit, &keys.details]) {
                self.show_details = false;
                self.reset_click_tracking();
                return Cmd::none();
            }
            self.details.update_key(k);
            self.sync_details_bar();
            return Cmd::none();
        }
        if key::matches(k, &[&keys.quit]) {
            self.cancelled = true;
            return tea::quit();
        }
        if key::matches(k, &[&keys.up]) {
            self.move_up();
        } else if key::matches(k, &[&keys.down]) {
            self.move_down();
        } else if key::matches(k, &[&keys.details]) {
            self.open_details();
        } else if key::matches(k, &[&keys.lean]) {
            self.lean_mode = !self.lean_mode;
        } else if key::matches(k, &[&keys.board]) {
            self.start_board = true;
            return tea::quit();
        } else if key::matches(k, &[&keys.choose]) {
            return tea::quit();
        }
        Cmd::none()
    }

    /// Go `handleMouseClick`: a second left-click on the same card within
    /// the double-click threshold selects it.
    fn handle_mouse_click(&mut self, x: i32, y: i32, button: MouseButton) -> Cmd {
        if self.show_details || button != MouseButton::Left {
            return Cmd::none();
        }
        if self.lean_checkbox_at(x, y) {
            self.lean_mode = !self.lean_mode;
            self.reset_click_tracking();
            return Cmd::none();
        }
        if self.board_button_at(x, y) {
            self.start_board = true;
            return tea::quit();
        }
        let Some(i) = self.card_at(x, y) else {
            self.last_click_index = None;
            return Cmd::none();
        };
        self.cursor = i;
        let now = Instant::now();
        let double = self.last_click_index == Some(i)
            && self
                .last_click_time
                .is_some_and(|t| now.duration_since(t) < styles::DOUBLE_CLICK_THRESHOLD);
        if double {
            self.last_click_index = None;
            return tea::quit();
        }
        self.last_click_index = Some(i);
        self.last_click_time = Some(now);
        Cmd::none()
    }

    /// Go `detailsDialogSize`.
    fn details_dialog_size(&self) -> (usize, usize) {
        let w = DETAILS_DIALOG_WIDTH.min((self.width as isize - 4).max(20) as usize);
        let h = DETAILS_DIALOG_HEIGHT
            .min((self.height as isize - 2).max(DETAILS_CHROME_ROWS as isize + 1) as usize);
        (w, h)
    }

    /// Go `viewportSize`.
    fn viewport_size(&self) -> (usize, usize) {
        let (dw, dh) = self.details_dialog_size();
        (
            dw.saturating_sub(DETAILS_CHROME_COLS).max(1),
            dh.saturating_sub(DETAILS_CHROME_ROWS).max(1),
        )
    }

    fn resize_details(&mut self) {
        let (w, h) = self.viewport_size();
        self.details.width = w;
        self.details.height = h;
        self.details.clamp();
        self.sync_details_bar();
    }

    fn sync_details_bar(&mut self) {
        self.details_bar
            .set_dimensions(self.details.height, self.details.lines.len());
        self.details_bar.set_scroll_offset(self.details.offset);
    }

    /// Go `openDetails`.
    fn open_details(&mut self) {
        if self.cursor >= self.choices.len() {
            return;
        }
        self.reset_click_tracking();
        self.resize_details();
        let content = details_content(&self.choices[self.cursor]);
        self.details.set_content(&content);
        self.details.offset = 0;
        self.sync_details_bar();
        self.show_details = true;
    }

    /// Go `cardWidth`: shrinks to fit narrow terminals, leaving room for
    /// the panel's border (1) + padding (4) per side.
    fn card_width(&self) -> usize {
        let mut w = CARD_WIDTH;
        if self.width > 0 {
            let fit = self.width as isize - 2 * (1 + 4);
            if fit < w as isize {
                w = fit.max(0) as usize;
            }
        }
        w.max(MIN_CARD_WIDTH)
    }

    fn panel_origin(&self) -> (i32, i32) {
        let (pw, ph) = self.panel_size();
        (
            ((self.width as i32 - pw as i32) / 2).max(0),
            ((self.height as i32 - ph as i32) / 2).max(0),
        )
    }

    fn card_rows(&self) -> usize {
        let n = self.visible_count();
        n * CARD_HEIGHT + n.saturating_sub(1) * CARD_GAP
    }

    /// Go `cardAt`: mirrors `render`'s layout.
    fn card_at(&self, x: i32, y: i32) -> Option<usize> {
        let (ox, oy) = self.panel_origin();
        let rel_x = x - ox - CARDS_LEFT;
        let rel_y = y - oy - CARDS_TOP;
        if rel_x < 0 || rel_x >= self.card_width() as i32 || rel_y < 0 {
            return None;
        }
        let stride = (CARD_HEIGHT + CARD_GAP) as i32;
        if rel_y % stride >= CARD_HEIGHT as i32 {
            return None;
        }
        let i = (rel_y / stride) as usize + self.offset;
        (i < self.offset + self.visible_count()).then_some(i)
    }

    fn bottom_row_y(&self) -> i32 {
        let (_, oy) = self.panel_origin();
        oy + CARDS_TOP + self.card_rows() as i32 + 1
    }

    fn lean_checkbox_at(&self, x: i32, y: i32) -> bool {
        if y != self.bottom_row_y() {
            return false;
        }
        let (ox, _) = self.panel_origin();
        let rel = x - ox - CARDS_LEFT;
        rel >= 0 && rel < lipgloss::width(&self.lean_checkbox()) as i32
    }

    fn lean_checkbox(&self) -> String {
        let st = styles::current();
        if self.lean_mode {
            format!(
                "{} {}",
                st.success_style.render("[x]"),
                st.highlight_white_style.render("Lean Mode")
            )
        } else {
            format!(
                "{} {}",
                st.muted_style.render("[ ]"),
                st.secondary_style.render("Lean Mode")
            )
        }
    }

    fn board_button(&self) -> String {
        let st = styles::current();
        format!(
            "{}{}{}",
            st.muted_style.render("[ "),
            st.highlight_white_style.render("Open Board"),
            st.muted_style.render(" ]")
        )
    }

    fn board_button_at(&self, x: i32, y: i32) -> bool {
        if y != self.bottom_row_y() {
            return false;
        }
        let (ox, _) = self.panel_origin();
        let rel = x
            - ox
            - CARDS_LEFT
            - lipgloss::width(&self.lean_checkbox()) as i32
            - lipgloss::width(BOARD_GAP) as i32;
        rel >= 0 && rel < lipgloss::width(&self.board_button()) as i32
    }

    /// Go `panelSize`: cheap enough for every mouse-motion event.
    fn panel_size(&self) -> (usize, usize) {
        let (title, subtitle, help) = self.header_text();
        (
            self.content_width(&title, &subtitle, &help) + 2 * (1 + 4),
            self.card_rows() + PANEL_OVERHEAD,
        )
    }

    fn content_width(&self, title: &str, subtitle: &str, help: &[String]) -> usize {
        self.card_width()
            .max(lipgloss::width(title))
            .max(lipgloss::width(subtitle))
            .max(
                lipgloss::width(&self.lean_checkbox())
                    + lipgloss::width(BOARD_GAP)
                    + lipgloss::width(&self.board_button()),
            )
            .max(help_keys_width(help).max(0) as usize)
    }

    /// Go `headerText`.
    fn header_text(&self) -> (String, String, Vec<String>) {
        let st = styles::current();
        let keys = keys();
        let title = st.highlight_white_style.render("Choose an agent to run");
        let mut subtitle =
            "Pick the agent you want to start a session with, or double-click a card.".to_string();
        let n = self.visible_count();
        if n < self.choices.len() {
            // Padded indices keep the centred panel geometry constant.
            let d = self.choices.len().to_string().len();
            subtitle = format!(
                "Pick an agent ({:>d$}–{:>d$} of {}, scroll with ↑↓), or double-click a card.",
                self.offset + 1,
                self.offset + n,
                self.choices.len(),
            );
        }
        let pair = |b: &Binding| [b.help().key.clone(), b.help().desc.clone()];
        let mut help: Vec<String> = vec!["↑↓".into(), "move".into()];
        for b in [
            &keys.choose,
            &keys.details,
            &keys.lean,
            &keys.board,
            &keys.quit,
        ] {
            help.extend(pair(b));
        }
        if self.width > 0 {
            let max_width = (self.width as isize - 2 * (1 + 4)).max(MIN_CARD_WIDTH as isize);
            subtitle = truncate_text(&subtitle, max_width);
            help = fit_help_pairs(help, max_width as i32);
        }
        (title, st.muted_style.render(&subtitle), help)
    }

    /// Go `render`.
    fn render(&self) -> String {
        let st = styles::current();
        let (title, subtitle, help_pairs) = self.header_text();
        let content_width = self.content_width(&title, &subtitle, &help_pairs);
        let center = st
            .base_style
            .clone()
            .width(content_width)
            .align(&[Position::Center]);
        let title = center.render(&title);
        let subtitle = center.render(&subtitle);
        let help = render_help_keys(content_width as i32, &help_pairs);

        let card_width = self.card_width();
        let n = self.visible_count();
        let cards: Vec<String> = (self.offset..self.offset + n)
            .map(|i| render_card(&self.choices[i], card_width, i == self.cursor))
            .collect();
        let card_refs: Vec<&str> = cards.iter().map(String::as_str).collect();
        let list = lipgloss::join_vertical(Position::Left, &card_refs);
        let bottom = format!("{}{BOARD_GAP}{}", self.lean_checkbox(), self.board_button());
        let content = lipgloss::join_vertical(
            Position::Left,
            &[&title, "", &subtitle, "", &list, "", &bottom, "", &help],
        );
        st.base_style
            .clone()
            .border(lipgloss::rounded_border(), &[])
            .border_foreground(&[st.border_secondary])
            .padding(&[1, 4])
            .render(&content)
    }

    /// Go `renderDetails`.
    fn render_details(&mut self) -> String {
        let st = styles::current();
        let (dw, _) = self.details_dialog_size();
        let content_width = dw.saturating_sub(DETAILS_CHROME_COLS) + scrollbar::WIDTH;
        let shown = display_ref(&self.choices[self.cursor].agent_ref);
        let title = st
            .dialog_title_style
            .clone()
            .width(content_width)
            .render(&truncate_detail(&shown, content_width));
        let (_, vh) = self.viewport_size();
        // Reserve the scrollbar column even when the content fits so the
        // dialog width stays fixed.
        let mut bar = self.details_bar.view();
        if bar.is_empty() {
            bar = vec![" "; vh].join("\n");
        }
        let body = lipgloss::join_horizontal(Position::TOP, &[&self.details.view(), &bar]);
        let help_pairs = fit_help_pairs(
            ["↑↓", "scroll", "esc/?", "close"]
                .map(String::from)
                .to_vec(),
            content_width as i32,
        );
        let help = render_help_keys(content_width as i32, &help_pairs);
        let content = lipgloss::join_vertical(Position::Left, &[&title, &body, "", &help]);
        st.dialog_style.render(&content)
    }
}

/// Go `fitHelpPairs`: drops trailing pairs until the bar fits, keeping one.
fn fit_help_pairs(mut pairs: Vec<String>, max_width: i32) -> Vec<String> {
    while pairs.len() > 2 && help_keys_width(&pairs) > max_width {
        pairs.truncate(pairs.len() - 2);
    }
    pairs
}

/// Go `detailsContent`.
fn details_content(choice: &AgentChoice) -> String {
    if !choice.yaml.is_empty() {
        return highlight_yaml(choice.yaml.trim_end_matches('\n'));
    }
    match &choice.err {
        Some(e) => format!("Failed to load agent:\n\n{}", sanitize_yaml(e)),
        None => "No configuration available.".into(),
    }
}

/// Go `highlightYAML`: unchanged (sanitized) source when no lexer matches.
fn highlight_yaml(src: &str) -> String {
    let src = sanitize_yaml(src);
    ruagent_tui::components::markdown::highlight::highlight(&src, "yaml").unwrap_or(src)
}

/// Go `sanitizeYAML`: config text may come from remote sources.
fn sanitize_yaml(s: &str) -> String {
    strip_control(
        &s.replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    "),
    )
}

/// Go `stripControl`: drops control characters (ESC included), keeps `\n`.
fn strip_control(s: &str) -> String {
    s.chars()
        .filter(|&c| c == '\n' || !(c < '\u{20}' || c == '\u{7f}'))
        .collect()
}

/// Go `isLocalConfigRef`.
fn is_local_config_ref(r: &str) -> bool {
    !is_url_reference(r) && is_config_file_name(r)
}

/// Go `displayRef`.
fn display_ref(r: &str) -> String {
    if is_local_config_ref(r) {
        ruagent_support::path::shorten_home(r)
    } else {
        r.to_string()
    }
}

/// Go `truncateDetail`: one line, no control characters, at most `width`.
fn truncate_detail(text: &str, width: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_text(&strip_control(&collapsed), width as isize)
}

/// Go `renderCard`.
fn render_card(choice: &AgentChoice, card_width: usize, selected: bool) -> String {
    let st = styles::current();
    let (marker, name_style, border, border_color) = if selected {
        (
            st.success_style.render("❯ "),
            st.highlight_white_style.clone(),
            lipgloss::thick_border(),
            st.border_primary,
        )
    } else {
        (
            "  ".to_string(),
            st.bold_style.clone(),
            lipgloss::rounded_border(),
            st.border_muted,
        )
    };
    // marker (2) + border/padding (4).
    let detail_width = card_width.saturating_sub(6);
    let mut title = display_ref(&choice.agent_ref);
    let detail = if let Some(e) = &choice.err {
        st.error_style.render(&truncate_detail(
            &format!("failed to load: {e}"),
            detail_width,
        ))
    } else if is_local_config_ref(&choice.agent_ref)
        && !truncate_detail(&choice.description, detail_width).is_empty()
    {
        // Local files show their description as the title; the path is
        // demoted to the detail line.
        title = choice.description.clone();
        st.muted_style.render(&truncate_detail(
            &display_ref(&choice.agent_ref),
            detail_width,
        ))
    } else if !choice.description.is_empty() {
        st.secondary_style
            .render(&truncate_detail(&choice.description, detail_width))
    } else {
        st.muted_style.render("No description available")
    };
    let header = format!(
        "{marker}{}",
        name_style.render(&truncate_detail(&title, detail_width))
    );
    let detail_line = format!("  {detail}");
    let tags_line = format!("  {}", render_tags(&choice.tags, detail_width));
    let card = lipgloss::join_vertical(Position::Left, &[&header, &detail_line, &tags_line]);
    st.base_style
        .clone()
        .border(border, &[])
        .border_foreground(&[border_color])
        .width(card_width)
        .padding(&[0, 1])
        .render(&card)
}

/// Go `renderTags`: rotating colour chips on one line, truncated to width.
fn render_tags(tags: &[String], width: usize) -> String {
    if tags.is_empty() || width == 0 {
        return String::new();
    }
    let st = styles::current();
    let palette: [Style; 4] = [
        st.base_style.clone().foreground(st.badge_purple).bold(true),
        st.base_style.clone().foreground(st.badge_cyan).bold(true),
        st.base_style.clone().foreground(st.badge_green).bold(true),
        st.base_style.clone().foreground(st.info).bold(true),
    ];
    let mut chips = Vec::new();
    let mut used = 0;
    for (i, tag) in tags.iter().enumerate() {
        let tag = strip_control(tag.trim());
        if tag.is_empty() {
            continue;
        }
        let label = format!("#{tag}");
        let sep = usize::from(!chips.is_empty());
        let w = lipgloss::width(&label);
        if used + sep + w > width {
            break;
        }
        used += sep + w;
        chips.push(palette[i % palette.len()].render(&label));
    }
    chips.join(" ")
}

/// Go `lipgloss.Place(w, h, Center, Center, s)`.
fn place_center(width: usize, height: usize, s: &str) -> String {
    let content_h = lipgloss::height(s);
    let block_w = lipgloss::width(s);
    let lines = lipgloss::place_horizontal(width.max(block_w), Position::Center, s, " ", None);
    if height <= content_h {
        return lines;
    }
    let gap = height - content_h;
    let top = gap / 2;
    let blank = " ".repeat(width.max(block_w));
    let mut out: Vec<String> = vec![blank.clone(); top];
    out.extend(lines.split('\n').map(String::from));
    out.extend(std::iter::repeat_n(blank, gap - top));
    out.join("\n")
}

impl Model for PickerModel {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            self.width = ws.width;
            self.height = ws.height;
            self.clamp_offset();
            self.resize_details();
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key(k);
        }
        if let Some(w) = msg.downcast_ref::<WheelCoalescedMsg>() {
            if self.show_details {
                self.details.scroll(w.delta as isize);
                self.sync_details_bar();
            }
            return Cmd::none();
        }
        if let Some(MouseMotionMsg(m)) = msg.downcast_ref::<MouseMotionMsg>() {
            if !self.show_details {
                if let Some(i) = self.card_at(m.x, m.y) {
                    self.cursor = i;
                }
            }
            return Cmd::none();
        }
        if let Some(MouseClickMsg(m)) = msg.downcast_ref::<MouseClickMsg>() {
            return self.handle_mouse_click(m.x, m.y, m.button);
        }
        Cmd::none()
    }

    fn view(&mut self) -> View {
        let body = if self.show_details {
            self.render_details()
        } else {
            self.render()
        };
        let mut view = View::new(place_center(self.width, self.height, &body));
        view.alt_screen = true;
        view.window_title = "Select an agent".into();
        view
    }
}
