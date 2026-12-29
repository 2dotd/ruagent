//! Port of `pkg/board/tui/view.go`: board rendering and the layout
//! hit-testing that mirrors it.

use ruagent_tui::ansi;
use ruagent_tui::components::toolcommon::truncate_text;
use ruagent_tui::internal::ansiline::splice;
use ruagent_tui::lipgloss::{self, color, rounded_border, Color, Position, Style};
use ruagent_tui::styles::{self, color_to_rgb, rgb_to_color};
use ruagent_tui::tea;

use super::{clamp, contains_card, ilen, BoardModel};
use crate::model::{Card, CardStatus, Column};

// Layout constants. `card_at` relies on these mirroring `render_board`.
/// The first row of the columns area: title row + blank row.
pub(crate) const BOARD_TOP: i32 = 2;
/// The reserved space below the columns area.
pub(crate) const FOOTER_ROWS: i32 = 1;
/// Separates adjacent columns.
pub(crate) const COLUMN_GAP: i32 = 1;
/// Keeps columns readable on narrow terminals.
pub(crate) const MIN_COLUMN_WIDTH: i32 = 22;
/// The outer height of a card: border (2) + title (2) + project (1) +
/// status (1).
pub(crate) const CARD_HEIGHT: i32 = 6;
/// Content rows above the first card inside a column box: title row +
/// thick colored rule.
pub(crate) const COLUMN_HEADER_ROWS: i32 = 2;

/// How much a dragged card's colors blend toward the background.
const DRAG_FADE: f64 = 0.55;

fn w(s: &str) -> i32 {
    lipgloss::width(s) as i32
}

fn trunc(s: &str, width: i32) -> String {
    truncate_text(s, width as isize)
}

/// Strips ANSI escape sequences and control characters from untrusted
/// strings (agent-controlled titles, repository content) so they cannot
/// inject terminal controls when rendered. Newlines are preserved; tabs
/// become spaces.
pub(crate) fn sanitize(s: &str) -> String {
    ansi::strip(s)
        .replace('\t', "    ")
        .chars()
        .filter(|&r| r == '\n' || !(r < '\u{20}' || r == '\u{7f}'))
        .collect()
}

/// The accent color of the i-th configured project. The palette is read
/// lazily: theme colors are only bound after a theme is applied.
pub(crate) fn project_color_at(i: i32) -> Color {
    let st = styles::current();
    let palette = [
        st.badge_cyan,
        st.badge_purple,
        st.badge_green,
        st.info,
        st.warning,
        st.success,
    ];
    let n = palette.len() as i32;
    palette[(((i % n) + n) % n) as usize]
}

/// FNV-1a 32-bit (Go `hash/fnv.New32a`).
fn fnv32a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// `lipgloss.NewCanvas` + compositor: composites the overlay centered over
/// the base, clipped to the canvas, so the board stays visible around it.
pub(crate) fn place_overlay(base: &str, overlay: &str, width: i32, height: i32) -> String {
    if width <= 0 || height <= 0 {
        return String::new();
    }
    let x = ((width - w(overlay)) / 2).max(0) as usize;
    let y = ((height - lipgloss::height(overlay) as i32) / 2).max(0) as usize;
    let mut lines: Vec<String> = base
        .split('\n')
        .take(height as usize)
        .map(str::to_string)
        .collect();
    lines.resize(height as usize, String::new());
    for (i, ol) in overlay.split('\n').enumerate() {
        let Some(line) = lines.get_mut(y + i) else {
            break;
        };
        *line = splice(line, ol, x);
    }
    lines
        .iter()
        .map(|l| ansi::truncate(l, width as usize, ""))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        return format!("1 {word}");
    }
    format!("{n} {word}s")
}

/// Interpolates `c1` toward `c2` by the given fraction (0..1).
fn blend(c1: Color, c2: Color, f: f64) -> Color {
    let (r1, g1, b1) = color_to_rgb(c1);
    let (r2, g2, b2) = color_to_rgb(c2);
    rgb_to_color(r1 + (r2 - r1) * f, g1 + (g2 - g1) * f, b1 + (b2 - b1) * f)
}

/// Scales a color towards black by the given fraction (0..1).
fn darken(c: Color, f: f64) -> Color {
    blend(c, color("#000000"), f)
}

/// Blends a color toward the theme background, approximating the
/// transparency of a dragged card.
fn fade(c: Color) -> Color {
    blend(c, styles::current().background, DRAG_FADE)
}

/// A column's rule color, from the theme's warning color (first column) to
/// its success color (last column).
pub(crate) fn column_header_color(idx: i32, total: i32) -> Color {
    let st = styles::current();
    let t = if total > 1 {
        f64::from(idx) / f64::from(total - 1)
    } else {
        0.0
    };
    blend(st.warning, st.success, t)
}

/// A column's emoji and name, without a stray gap for columns configured
/// without an emoji.
fn column_label(col: &Column, name_style: &Style) -> String {
    if col.emoji.is_empty() {
        return name_style.render(&sanitize(&col.name));
    }
    format!(
        "{} {}",
        sanitize(&col.emoji),
        name_style.render(&sanitize(&col.name))
    )
}

/// How many cards are starting or running.
fn busy_count(cards: &[Card]) -> usize {
    cards.iter().filter(|c| c.status.busy()).count()
}

/// Wraps a title onto at most two lines of the given width, word wrapping
/// when possible and truncating the rest.
pub(crate) fn split_title(title: &str, width: i32) -> (String, String) {
    let words: Vec<&str> = title.split_whitespace().collect();
    let mut line1 = String::new();
    for (i, word) in words.iter().enumerate() {
        let candidate = if line1.is_empty() {
            (*word).to_string()
        } else {
            format!("{line1} {word}")
        };
        if !line1.is_empty() && w(&candidate) > width {
            return (trunc(&line1, width), trunc(&words[i..].join(" "), width));
        }
        line1 = candidate;
    }
    (trunc(&line1, width), String::new())
}

/// The web board's card tinting: starting/loading/attaching=blue,
/// running=orange, paused=white, error=red, waiting=green.
pub(crate) fn status_color(status: &CardStatus) -> Color {
    let st = styles::current();
    if status.starting_up() {
        st.info
    } else if *status == CardStatus::running() {
        st.warning
    } else if *status == CardStatus::paused() {
        st.white
    } else if *status == CardStatus::error() {
        st.error
    } else {
        st.success // waiting
    }
}

/// Applies standard diff colors line by line.
pub(crate) fn colorize_diff(diff: &str) -> String {
    let st = styles::current();
    let add = lipgloss::new_style().foreground(st.diff_add_fg);
    let del = lipgloss::new_style().foreground(st.diff_remove_fg);
    diff.split('\n')
        .map(|line| {
            if line.starts_with("diff ") || line.starts_with("+++") || line.starts_with("---") {
                st.highlight_white_style.render(line)
            } else if line.starts_with("@@") {
                st.info_style.render(line)
            } else if line.starts_with('+') {
                add.render(line)
            } else if line.starts_with('-') {
                del.render(line)
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl BoardModel {
    /// The accent color shared by all of a project's cards. Cards whose
    /// project was removed from the config hash to a stable color.
    fn project_color(&self, name: &str) -> Color {
        if let Some(c) = self.project_colors.get(name) {
            return *c;
        }
        project_color_at((fnv32a(name) % 6) as i32)
    }

    pub(crate) fn view(&mut self) -> tea::View {
        let mut body = if self.width <= 0 || self.height <= 0 {
            String::new()
        } else {
            let header = self.render_header();
            let board = self.render_board();
            let footer = self.render_footer();
            lipgloss::join_vertical(Position::Left, &[&header, "", &board, &footer])
        };

        let (width, height) = (self.width, self.height);
        if let Some(d) = self.dialog.as_mut() {
            let overlay = d.view(width, height);
            body = place_overlay(&body, &overlay, width, height);
        } else if self.total_cards() == 0 && self.width > 0 {
            body = place_overlay(&body, &render_welcome(), width, height);
        }

        let mut view = tea::View::new(body);
        view.alt_screen = true;
        view.window_title = self.window_title();
        view
    }

    /// Reflects the board's activity in the terminal title.
    fn window_title(&self) -> String {
        let busy: usize = self.cards.values().map(|c| busy_count(c)).sum();
        if busy == 0 {
            return "docker agent board".into();
        }
        format!("docker agent board — {busy} running")
    }

    fn render_header(&mut self) -> String {
        let st = styles::current();
        let title = st.highlight_white_style.render(" 🐳 Docker Agent Board");

        // On narrow terminals, show how many columns are hidden on each side.
        let (offset, count) = self.column_window();
        let prefix = if offset > 0 {
            format!("◀ {offset} · ")
        } else {
            String::new()
        };
        let projects = plural(self.projects.len(), "project");
        let mut rest = " ".to_string();
        let hidden = ilen(&self.columns) - offset - count;
        if hidden > 0 {
            rest += &format!("· {hidden} ▶ ");
        }

        // The project count is a button: underlined, and clicking it opens
        // the projects dialog (see projects_button_at).
        let styled = st.muted_style.render(&prefix)
            + &st.muted_style.clone().underline(true).render(&projects)
            + &st.muted_style.render(&rest);

        let pad = (self.width - w(&title) - w(&styled)).max(1);
        self.proj_start_x = w(&title) + pad + w(&prefix);
        self.proj_end_x = self.proj_start_x + w(&projects);
        format!("{title}{}{styled}", " ".repeat(pad as usize))
    }

    /// Whether the coordinate hits the project count in the top header.
    pub(crate) fn projects_button_at(&self, x: i32, y: i32) -> bool {
        y == 0 && x >= self.proj_start_x && x < self.proj_end_x
    }

    fn total_cards(&self) -> usize {
        self.cards.values().map(Vec::len).sum()
    }

    /// The first visible column and how many fit. On terminals too narrow
    /// for the whole pipeline, the window slides to keep the selected
    /// column visible instead of clipping columns off screen.
    pub(crate) fn column_window(&mut self) -> (i32, i32) {
        let n = ilen(&self.columns);
        if n == 0 {
            return (0, 0);
        }
        let count = n.min(((self.width + COLUMN_GAP) / (MIN_COLUMN_WIDTH + COLUMN_GAP)).max(1));
        self.col_scroll = clamp(self.col_scroll, 0, (n - count).max(0));
        // Go's clamp is min(max(v, lo), hi): the upper bound wins.
        self.col_scroll = clamp(self.col_scroll, self.sel_col - count + 1, self.sel_col);
        (self.col_scroll, count)
    }

    /// The columns area height and the outer column width.
    pub(crate) fn board_size(&mut self) -> (i32, i32) {
        let board_height =
            (self.height - BOARD_TOP - FOOTER_ROWS).max(CARD_HEIGHT + COLUMN_HEADER_ROWS + 2);
        let (_, count) = self.column_window();
        let count = count.max(1);
        let col_width = ((self.width - (count - 1) * COLUMN_GAP) / count).max(MIN_COLUMN_WIDTH);
        (board_height, col_width)
    }

    /// How many cards fit in a column.
    fn visible_slots(&mut self) -> i32 {
        let (board_height, _) = self.board_size();
        ((board_height - 2 - COLUMN_HEADER_ROWS) / CARD_HEIGHT).max(1)
    }

    fn render_board(&mut self) -> String {
        if self.columns.is_empty() {
            return String::new();
        }
        let (offset, count) = self.column_window();
        let (board_height, col_width) = self.board_size();
        let gap = " ".repeat(COLUMN_GAP as usize);
        let mut cols = Vec::with_capacity((count * 2) as usize);
        for i in offset..offset + count {
            if i > offset {
                cols.push(gap.clone());
            }
            let col = self.columns[i as usize].clone();
            cols.push(self.render_column(i, &col, col_width, board_height));
        }
        let refs: Vec<&str> = cols.iter().map(String::as_str).collect();
        lipgloss::join_horizontal(Position::Left, &refs)
    }

    pub(crate) fn render_column(
        &mut self,
        idx: i32,
        col: &Column,
        col_width: i32,
        board_height: i32,
    ) -> String {
        let st = styles::current();
        let selected = idx == self.sel_col;
        let cards: Vec<Card> = self.cards.get(&col.id).cloned().unwrap_or_default();
        // A column already holding the dragged card is not a drop target:
        // the move would be a no-op, and the card must never render twice.
        let drop_target =
            self.dragging && idx == self.drag_col && !contains_card(&cards, &self.drag_card_id);
        // The border box's width/height are outer sizes; the content area
        // is two cells narrower (and shorter).
        let inner_width = col_width - 2;

        let name_style = if selected {
            &st.highlight_white_style
        } else {
            &st.secondary_style
        };
        let mut header = format!(" {}", column_label(col, name_style));
        // Right-aligned: a clickable + on the first column (see
        // plus_button_at), then the card count rightmost.
        let mut right = st.muted_style.render(&format!("({})", cards.len())) + " ";
        if idx == 0 {
            right = st.success_style.clone().bold(true).render("+") + " " + &right;
        }
        header = trunc(&header, inner_width - w(&right) - 1);
        header += &" ".repeat((inner_width - w(&header) - w(&right)).max(0) as usize);
        header += &right;
        let rule = st
            .base_style
            .clone()
            .foreground(column_header_color(idx, ilen(&self.columns)))
            .render(&"━".repeat(inner_width.max(0) as usize));

        // Keep the selection visible by adjusting this column's scroll.
        let mut slots = self.visible_slots();
        let mut scroll = clamp(
            self.scroll.get(&col.id).copied().unwrap_or(0),
            0,
            (ilen(&cards) - slots).max(0),
        );
        if selected {
            scroll = clamp(scroll, self.sel_row - slots + 1, self.sel_row);
        }
        self.scroll.insert(col.id.clone(), scroll);

        // The drop target previews the dragged card at its insertion point:
        // a faded ghost takes the last slot and the window slides to the
        // column's tail. The forced scroll is not persisted.
        let mut ghost = String::new();
        if drop_target {
            if let Some(card) = self.card_by_id(&self.drag_card_id).cloned() {
                ghost = render_ghost(&card, inner_width);
                slots -= 1;
                scroll = (ilen(&cards) - slots).max(0);
            }
        }

        let mut lines = vec![header, rule];
        // The tail scroll can hide cards above the window.
        if !ghost.is_empty() && scroll > 0 {
            lines.push(st.muted_style.render(&format!(" … {scroll} more")));
        }
        let end = (scroll + slots).min(ilen(&cards));
        for i in scroll..end {
            lines.push(self.render_card(
                &cards[i as usize],
                inner_width,
                selected && i == self.sel_row,
            ));
        }
        if !ghost.is_empty() {
            lines.push(ghost);
        }
        if cards.is_empty() && selected {
            lines.push(String::new());
            lines.push(st.muted_style.clone().italic(true).render(" no cards"));
        } else if end < ilen(&cards) {
            lines.push(
                st.muted_style
                    .render(&format!(" … {} more", ilen(&cards) - end)),
            );
        }

        // Selected column: white; drop target: success green; others: a
        // dimmed secondary border.
        let border_color = if drop_target {
            st.success
        } else if selected {
            st.white
        } else {
            darken(st.border_secondary, 0.35)
        };
        st.base_style
            .clone()
            .border(rounded_border(), &[])
            .border_foreground(&[border_color])
            .width(col_width.max(0) as usize)
            .height(board_height.max(0) as usize)
            .render(&lines.join("\n"))
    }

    pub(crate) fn render_card(&self, card: &Card, col_inner_width: i32, selected: bool) -> String {
        let st = styles::current();
        let text_width = (col_inner_width - 4).max(1); // card border + padding

        // Like the web board, a card's border carries its status color; the
        // project badge keeps the project's accent.
        let mut accent = self.project_color(&card.project);
        let mut title_style = st.base_style.clone();
        let mut border_color = status_color(&card.status);
        if selected {
            title_style = st.highlight_white_style.clone();
            border_color = st.border_primary;
        }

        // The card being dragged fades toward the background.
        let dragged = self.dragging && card.id == self.drag_card_id;
        if dragged {
            let fg = title_style.get_foreground();
            title_style = title_style.foreground(fade(fg));
            accent = fade(accent);
            border_color = fade(border_color);
        }

        let (title1, title2) = split_title(&sanitize(&card.title), text_width);
        let project = st.base_style.clone().foreground(accent).render(&trunc(
            &sanitize(&format!("◆ {}", card.project)),
            text_width,
        ));

        let content = [
            title_style.render(&title1),
            title_style.render(&title2),
            project,
            self.render_status(&card.status, text_width, dragged),
        ]
        .join("\n");

        st.base_style
            .clone()
            .border(rounded_border(), &[])
            .border_foreground(&[border_color])
            .width(col_inner_width.max(0) as usize)
            .padding(&[0, 1])
            .render(&content)
    }

    fn render_status(&self, status: &CardStatus, width: i32, faded: bool) -> String {
        let mut fg = status_color(status);
        if faded {
            fg = fade(fg);
        }
        let style = styles::current().base_style.clone().foreground(fg);
        let spinner = self.spinner_glyph();
        let text = if status.starting_up() {
            format!("{spinner} {}", status.as_str())
        } else if *status == CardStatus::running() {
            format!("{spinner} running")
        } else if *status == CardStatus::paused() {
            "∥ paused".into()
        } else if *status == CardStatus::error() {
            "✗ failed".into()
        } else {
            "● ready".into()
        };
        style.render(&trunc(&text, width))
    }

    fn render_footer(&mut self) -> String {
        let st = styles::current();
        if self.dragging {
            if self.drag_col >= 0
                && self.drag_col < ilen(&self.columns)
                && self.drag_col != self.sel_col
            {
                const HINT: &str = " Release to move the card to ";
                let c = &self.columns[self.drag_col as usize];
                let name = format!("{} {}", c.emoji, c.name).trim().to_string();
                let room = (self.width - HINT.len() as i32 - 1).max(1);
                return st
                    .success_style
                    .render(&format!("{HINT}{}", trunc(&sanitize(&name), room)));
            }
            return st
                .muted_style
                .render(" Drop the card on another column to move it");
        }
        if !self.flash.is_empty() {
            let style = if self.is_err {
                &st.error_style
            } else {
                &st.success_style
            };
            return style.render(&format!(" {}", trunc(&self.flash, (self.width - 2).max(1))));
        }

        // Same look as the main TUI's status bar.
        const HINTS: [&str; 24] = [
            "n", "new", "⏎", "attach", "d", "diff", "o", "editor", "s", "shell", "[ ] 1-9", "move",
            "x", "delete", "p", "projects", "c", "columns", "e", "prompt", "?", "help", "q",
            "quit",
        ];
        let parts: Vec<String> = HINTS
            .chunks(2)
            .map(|p| {
                format!(
                    "{} {}",
                    st.highlight_white_style.render(p[0]),
                    st.secondary_style.render(p[1])
                )
            })
            .collect();

        // Right side: where the selected card's work lives. Underlined and
        // clickable: a click copies the worktree path.
        let details = match self.selected_card() {
            Some(card) => {
                st.muted_style.clone().underline(true).render(&trunc(
                    &sanitize(&format!("{} · {}", card.agent, card.branch)),
                    (self.width / 2).max(0),
                )) + " "
            }
            None => String::new(),
        };

        let left = format!(
            " {}",
            trunc(&parts.join("  "), (self.width - w(&details) - 2).max(1))
        );
        let pad = (self.width - w(&left) - w(&details)).max(1);
        self.wt_start_x = w(&left) + pad;
        self.wt_end_x = self.wt_start_x + w(&details);
        format!("{left}{}{details}", " ".repeat(pad as usize))
    }

    /// Whether the coordinate hits the footer's card details.
    pub(crate) fn worktree_button_at(&mut self, x: i32, y: i32) -> bool {
        let (board_height, _) = self.board_size();
        self.flash.is_empty()
            && y == BOARD_TOP + board_height
            && x >= self.wt_start_x
            && x < self.wt_end_x
    }

    /// Whether the coordinate hits the first column's "+" button, rendered
    /// right-aligned on its header row, left of the card count.
    pub(crate) fn plus_button_at(&mut self, x: i32, y: i32) -> bool {
        if self.columns.is_empty() {
            return false;
        }
        let (offset, _) = self.column_window();
        if offset != 0 || y != BOARD_TOP + 1 {
            return false; // first column scrolled out, or not the header row
        }
        let (_, col_width) = self.board_size();
        // The header row ends with "+ (N) ": the + sits left of the count.
        let n = self.cards.get(&self.columns[0].id).map_or(0, Vec::len);
        let count_width = 2 + n.to_string().len() as i32;
        let px = col_width - count_width - 4;
        x >= px - 1 && x <= px + 1 // one cell of slack around the +
    }

    /// Maps a terminal coordinate to the column under it.
    pub(crate) fn column_at(&mut self, x: i32, y: i32) -> Option<i32> {
        if self.columns.is_empty() {
            return None;
        }
        let (offset, count) = self.column_window();
        let (board_height, col_width) = self.board_size();
        if y < BOARD_TOP || y >= BOARD_TOP + board_height || x < 0 {
            return None;
        }
        let col = offset + x / (col_width + COLUMN_GAP);
        if col >= offset + count || x % (col_width + COLUMN_GAP) >= col_width {
            return None;
        }
        Some(col)
    }

    /// Maps terminal coordinates to the (column, card) under them. It
    /// mirrors `render_board`, except the drop-target column mid-drag
    /// (whose window slides for the ghost); the only drag-time caller only
    /// checks hits against the source column, whose layout is unchanged.
    pub(crate) fn card_at(&mut self, x: i32, y: i32) -> Option<(i32, i32)> {
        let col = self.column_at(x, y)?;
        // Rows above the first card: board top + column border + header.
        let rel_y = y - BOARD_TOP - 1 - COLUMN_HEADER_ROWS;
        if rel_y < 0 {
            return None;
        }
        let slot = rel_y / CARD_HEIGHT;
        if slot >= self.visible_slots() {
            return None;
        }
        let id = &self.columns[col as usize].id;
        let row = self.scroll.get(id).copied().unwrap_or(0) + slot;
        if row >= self.cards.get(id).map_or(0, |c| ilen(c)) {
            return None;
        }
        Some((col, row))
    }
}

/// The first-run overlay shown while the board is empty.
fn render_welcome() -> String {
    let st = styles::current();
    let key = st.base_style.clone().foreground(st.badge_cyan).bold(true);
    let lines = [
        st.highlight_white_style
            .render("Welcome to Docker Agent Board"),
        String::new(),
        st.secondary_style
            .render("Each card runs an agent in a tmux session, on an"),
        st.secondary_style
            .render("isolated git worktree of one of your projects."),
        st.secondary_style
            .render("Move a card forward to send it the column's prompt."),
        String::new(),
        key.render("n") + &st.muted_style.render("  create your first card"),
        key.render("p") + &st.muted_style.render("  configure projects"),
        key.render("?") + &st.muted_style.render("  all key bindings"),
    ];
    st.dialog_style.render(&lines.join("\n"))
}

/// Previews the dragged card in the drop-target column: a faded clone at
/// the column's tail, where the card lands on release.
fn render_ghost(card: &Card, col_inner_width: i32) -> String {
    let st = styles::current();
    let text_width = (col_inner_width - 4).max(1);
    let style = st
        .base_style
        .clone()
        .foreground(fade(st.secondary_style.get_foreground()));
    let (title1, title2) = split_title(&sanitize(&card.title), text_width);
    let content = [
        style.render(&title1),
        style.render(&title2),
        style.render(&trunc(
            &sanitize(&format!("◆ {}", card.project)),
            text_width,
        )),
        String::new(),
    ]
    .join("\n");
    st.base_style
        .clone()
        .border(rounded_border(), &[])
        .border_foreground(&[fade(st.success)])
        .width(col_inner_width.max(0) as usize)
        .padding(&[0, 1])
        .render(&content)
}
