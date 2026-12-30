//! `lipgloss.Style`: an immutable set of optional rules; every setter
//! returns a modified copy, as in Go.

use super::wrap::wrap;
use super::Color;
use crate::ansi::{escape_len, grapheme_width, string_width, truncate};

/// `lipgloss.Position` (only the named constants are supported).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Position {
    #[default]
    Left,
    Center,
    Right,
}

impl Position {
    pub const TOP: Position = Position::Left;
    pub const BOTTOM: Position = Position::Right;
}

/// `lipgloss.Border`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Border {
    pub top: String,
    pub bottom: String,
    pub left: String,
    pub right: String,
    pub top_left: String,
    pub top_right: String,
    pub bottom_left: String,
    pub bottom_right: String,
}

impl Border {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        t: &str,
        b: &str,
        l: &str,
        r: &str,
        tl: &str,
        tr: &str,
        bl: &str,
        br: &str,
    ) -> Self {
        Self {
            top: t.into(),
            bottom: b.into(),
            left: l.into(),
            right: r.into(),
            top_left: tl.into(),
            top_right: tr.into(),
            bottom_left: bl.into(),
            bottom_right: br.into(),
        }
    }

    fn left_size(&self) -> usize {
        max_rune_width(&self.left)
    }

    fn right_size(&self) -> usize {
        max_rune_width(&self.right)
    }

    fn top_size(&self) -> usize {
        max_rune_width(&self.top)
    }

    fn bottom_size(&self) -> usize {
        max_rune_width(&self.bottom)
    }
}

fn max_rune_width(s: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    s.graphemes(true).map(grapheme_width).max().unwrap_or(0)
}

/// Sides are stored as [top, right, bottom, left], like CSS shorthand.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Style {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strikethrough: Option<bool>,
    reverse: Option<bool>,
    blink: Option<bool>,
    faint: Option<bool>,
    fg: Option<Color>,
    bg: Option<Color>,
    width: Option<usize>,
    height: Option<usize>,
    align_h: Option<Position>,
    align_v: Option<Position>,
    padding: [Option<usize>; 4],
    margin: [Option<usize>; 4],
    margin_bg: Option<Color>,
    border_style: Option<Border>,
    border_sides: [Option<bool>; 4],
    border_fg: [Option<Color>; 4],
    border_bg: [Option<Color>; 4],
    inline: Option<bool>,
    max_width: Option<usize>,
    max_height: Option<usize>,
    underline_spaces: Option<bool>,
    strikethrough_spaces: Option<bool>,
    color_whitespace: Option<bool>,
}

/// Expands Go's variadic side shorthand (1, 2, 3 or 4 values).
fn sides<T: Copy>(v: &[T]) -> Option<[T; 4]> {
    match *v {
        [a] => Some([a, a, a, a]),
        [a, b] => Some([a, b, a, b]),
        [a, b, c] => Some([a, b, c, b]),
        [a, b, c, d] => Some([a, b, c, d]),
        _ => None,
    }
}

macro_rules! bool_rule {
    ($set:ident, $unset:ident, $get:ident, $field:ident) => {
        pub fn $set(mut self, v: bool) -> Self {
            self.$field = Some(v);
            self
        }
        pub fn $unset(mut self) -> Self {
            self.$field = None;
            self
        }
        pub fn $get(&self) -> bool {
            self.$field.unwrap_or(false)
        }
    };
}

impl Style {
    bool_rule!(bold, unset_bold, get_bold, bold);
    bool_rule!(italic, unset_italic, get_italic, italic);
    bool_rule!(underline, unset_underline, get_underline, underline);
    bool_rule!(
        strikethrough,
        unset_strikethrough,
        get_strikethrough,
        strikethrough
    );
    bool_rule!(reverse, unset_reverse, get_reverse, reverse);
    bool_rule!(blink, unset_blink, get_blink, blink);
    bool_rule!(faint, unset_faint, get_faint, faint);
    bool_rule!(inline, unset_inline, get_inline, inline);

    pub fn foreground(mut self, c: Color) -> Self {
        self.fg = Some(c);
        self
    }
    pub fn unset_foreground(mut self) -> Self {
        self.fg = None;
        self
    }
    pub fn get_foreground(&self) -> Color {
        self.fg.unwrap_or_default()
    }
    pub fn background(mut self, c: Color) -> Self {
        self.bg = Some(c);
        self
    }
    pub fn unset_background(mut self) -> Self {
        self.bg = None;
        self
    }
    pub fn get_background(&self) -> Color {
        self.bg.unwrap_or_default()
    }

    pub fn width(mut self, w: usize) -> Self {
        self.width = Some(w);
        self
    }
    pub fn unset_width(mut self) -> Self {
        self.width = None;
        self
    }
    pub fn get_width(&self) -> usize {
        self.width.unwrap_or(0)
    }
    pub fn height(mut self, h: usize) -> Self {
        self.height = Some(h);
        self
    }
    pub fn unset_height(mut self) -> Self {
        self.height = None;
        self
    }
    pub fn max_width(mut self, w: usize) -> Self {
        self.max_width = Some(w);
        self
    }
    pub fn max_height(mut self, h: usize) -> Self {
        self.max_height = Some(h);
        self
    }

    /// `Align(h, v...)`.
    pub fn align(mut self, p: &[Position]) -> Self {
        if let Some(h) = p.first() {
            self.align_h = Some(*h);
        }
        if let Some(v) = p.get(1) {
            self.align_v = Some(*v);
        }
        self
    }
    pub fn align_horizontal(mut self, p: Position) -> Self {
        self.align_h = Some(p);
        self
    }
    pub fn get_align_horizontal(&self) -> Position {
        self.align_h.unwrap_or_default()
    }

    /// `Padding(i...)` with CSS shorthand.
    pub fn padding(mut self, v: &[usize]) -> Self {
        if let Some(s) = sides(v) {
            self.padding = s.map(Some);
        }
        self
    }
    pub fn padding_top(mut self, v: usize) -> Self {
        self.padding[0] = Some(v);
        self
    }
    pub fn padding_right(mut self, v: usize) -> Self {
        self.padding[1] = Some(v);
        self
    }
    pub fn padding_bottom(mut self, v: usize) -> Self {
        self.padding[2] = Some(v);
        self
    }
    pub fn padding_left(mut self, v: usize) -> Self {
        self.padding[3] = Some(v);
        self
    }
    pub fn unset_padding(mut self) -> Self {
        self.padding = [None; 4];
        self
    }
    /// [top, right, bottom, left].
    pub fn get_padding(&self) -> [usize; 4] {
        self.padding.map(|v| v.unwrap_or(0))
    }
    pub fn get_horizontal_padding(&self) -> usize {
        let p = self.get_padding();
        p[1] + p[3]
    }

    /// `Margin(i...)` with CSS shorthand.
    pub fn margin(mut self, v: &[usize]) -> Self {
        if let Some(s) = sides(v) {
            self.margin = s.map(Some);
        }
        self
    }
    pub fn margin_top(mut self, v: usize) -> Self {
        self.margin[0] = Some(v);
        self
    }
    pub fn margin_right(mut self, v: usize) -> Self {
        self.margin[1] = Some(v);
        self
    }
    pub fn margin_bottom(mut self, v: usize) -> Self {
        self.margin[2] = Some(v);
        self
    }
    pub fn margin_left(mut self, v: usize) -> Self {
        self.margin[3] = Some(v);
        self
    }
    pub fn margin_background(mut self, c: Color) -> Self {
        self.margin_bg = Some(c);
        self
    }
    pub fn unset_margins(mut self) -> Self {
        self.margin = [None; 4];
        self.margin_bg = None;
        self
    }
    pub fn get_margin(&self) -> [usize; 4] {
        self.margin.map(|v| v.unwrap_or(0))
    }

    /// `Style.GetMarginLeft`.
    pub fn get_margin_left(&self) -> usize {
        self.get_margin()[3]
    }

    /// `Border(b, sides...)`: without sides every side is enabled.
    pub fn border(mut self, b: super::Border, s: &[bool]) -> Self {
        self.border_style = Some(b);
        let s = sides(s).unwrap_or([true; 4]);
        self.border_sides = s.map(Some);
        self
    }
    pub fn border_style(mut self, b: super::Border) -> Self {
        self.border_style = Some(b);
        self
    }
    pub fn unset_border_style(mut self) -> Self {
        self.border_style = None;
        self
    }
    pub fn border_top(mut self, v: bool) -> Self {
        self.border_sides[0] = Some(v);
        self
    }
    pub fn border_right(mut self, v: bool) -> Self {
        self.border_sides[1] = Some(v);
        self
    }
    pub fn border_bottom(mut self, v: bool) -> Self {
        self.border_sides[2] = Some(v);
        self
    }
    pub fn border_left(mut self, v: bool) -> Self {
        self.border_sides[3] = Some(v);
        self
    }
    pub fn unset_border_sides(mut self) -> Self {
        self.border_sides = [None; 4];
        self
    }
    pub fn border_foreground(mut self, c: &[Color]) -> Self {
        if let Some(s) = sides(c) {
            self.border_fg = s.map(Some);
        }
        self
    }
    pub fn unset_border_foreground(mut self) -> Self {
        self.border_fg = [None; 4];
        self
    }
    pub fn get_border_foreground(&self) -> Color {
        self.border_fg[0].unwrap_or_default()
    }
    pub fn get_border_top_foreground(&self) -> Color {
        self.border_fg[0].unwrap_or_default()
    }
    pub fn border_background(mut self, c: &[Color]) -> Self {
        if let Some(s) = sides(c) {
            self.border_bg = s.map(Some);
        }
        self
    }
    pub fn unset_border_background(mut self) -> Self {
        self.border_bg = [None; 4];
        self
    }
    pub fn get_border_style(&self) -> Option<&super::Border> {
        self.border_style.as_ref()
    }
    pub fn underline_spaces(mut self, v: bool) -> Self {
        self.underline_spaces = Some(v);
        self
    }
    pub fn strikethrough_spaces(mut self, v: bool) -> Self {
        self.strikethrough_spaces = Some(v);
        self
    }
    pub fn color_whitespace(mut self, v: bool) -> Self {
        self.color_whitespace = Some(v);
        self
    }

    fn implicit_borders(&self) -> bool {
        self.border_style.is_some() && self.border_sides.iter().all(Option::is_none)
    }

    fn side_enabled(&self, i: usize) -> bool {
        self.border_sides[i].unwrap_or(false) || self.implicit_borders()
    }

    pub fn get_border_left_size(&self) -> usize {
        match &self.border_style {
            Some(b) if self.side_enabled(3) => b.left_size(),
            _ => 0,
        }
    }
    pub fn get_border_right_size(&self) -> usize {
        match &self.border_style {
            Some(b) if self.side_enabled(1) => b.right_size(),
            _ => 0,
        }
    }
    pub fn get_border_top_size(&self) -> usize {
        match &self.border_style {
            Some(b) if self.side_enabled(0) => b.top_size(),
            _ => 0,
        }
    }
    pub fn get_border_bottom_size(&self) -> usize {
        match &self.border_style {
            Some(b) if self.side_enabled(2) => b.bottom_size(),
            _ => 0,
        }
    }
    pub fn get_horizontal_border_size(&self) -> usize {
        self.get_border_left_size() + self.get_border_right_size()
    }
    pub fn get_vertical_border_size(&self) -> usize {
        self.get_border_top_size() + self.get_border_bottom_size()
    }
    pub fn get_padding_right(&self) -> usize {
        self.padding[1].unwrap_or(0)
    }
    /// Padding + borders + margins on the left and right.
    pub fn get_horizontal_frame_size(&self) -> usize {
        let m = self.get_margin();
        m[1] + m[3] + self.get_horizontal_padding() + self.get_horizontal_border_size()
    }
    /// Padding + borders + margins on the top and bottom.
    pub fn get_vertical_frame_size(&self) -> usize {
        let m = self.get_margin();
        let p = self.get_padding();
        m[0] + m[2] + p[0] + p[2] + self.get_vertical_border_size()
    }
    /// `Style.GetPaddingLeft`.
    pub fn get_padding_left(&self) -> usize {
        self.padding[3].unwrap_or(0)
    }
    /// `Style.GetPaddingTop`.
    pub fn get_padding_top(&self) -> usize {
        self.padding[0].unwrap_or(0)
    }

    fn is_empty(&self) -> bool {
        *self == Style::default()
    }

    /// `Style.Inherit`: copies rules set in `other` that are unset here.
    /// Margins and padding are not inherited; a background also becomes the
    /// margin background unless either style already has one.
    pub fn inherit(mut self, other: &Style) -> Style {
        macro_rules! take {
            ($($f:ident),*) => {$(
                if self.$f.is_none() {
                    self.$f = other.$f.clone();
                }
            )*};
        }
        if other.bg.is_some() && self.margin_bg.is_none() && other.margin_bg.is_none() {
            self.margin_bg = other.bg;
        }
        take!(
            bold,
            italic,
            underline,
            strikethrough,
            reverse,
            blink,
            faint,
            fg,
            bg,
            width,
            height,
            align_h,
            align_v,
            margin_bg,
            border_style,
            inline,
            max_width,
            max_height,
            underline_spaces,
            strikethrough_spaces,
            color_whitespace
        );
        for i in 0..4 {
            if self.border_sides[i].is_none() {
                self.border_sides[i] = other.border_sides[i];
            }
            if self.border_fg[i].is_none() {
                self.border_fg[i] = other.border_fg[i];
            }
            if self.border_bg[i].is_none() {
                self.border_bg[i] = other.border_bg[i];
            }
        }
        self
    }

    /// `Style.Render(strs...)` (strings are joined with a space).
    pub fn render(&self, s: &str) -> String {
        let bold = self.get_bold();
        let italic = self.get_italic();
        let strikethrough = self.get_strikethrough();
        let reverse = self.get_reverse();
        let blink = self.get_blink();
        let faint = self.get_faint();
        let fg = self.get_foreground();
        let bg = self.get_background();
        let underline = self.get_underline();
        let width = self.get_width();
        let height = self.height.unwrap_or(0);
        let [top_pad, right_pad, bottom_pad, left_pad] = self.get_padding();
        let color_whitespace = self.color_whitespace.unwrap_or(true);
        let inline = self.get_inline();
        let max_width = self.max_width.unwrap_or(0);
        let max_height = self.max_height.unwrap_or(0);
        let underline_spaces = self.underline_spaces.unwrap_or(false)
            || (underline && self.underline_spaces.unwrap_or(true));
        let strikethrough_spaces = self.strikethrough_spaces.unwrap_or(false)
            || (strikethrough && self.strikethrough_spaces.unwrap_or(true));
        let style_whitespace = reverse;
        let use_space_styler =
            underline || underline_spaces || strikethrough || strikethrough_spaces;

        if self.is_empty() {
            return convert_tabs(s);
        }

        let mut te = Sgr::default();
        let mut te_space = Sgr::default();
        let mut te_ws = Sgr::default();
        if bold {
            te.push("1");
        }
        if italic {
            te.push("3");
        }
        if underline {
            te.push("4");
        }
        if reverse {
            te_ws.push("7");
            te.push("7");
        }
        if blink {
            te.push("5");
        }
        if faint {
            te.push("2");
        }
        if let Some(code) = fg.sgr(38) {
            te.push(&code);
            if style_whitespace {
                te_ws.push(&code);
            }
            if use_space_styler {
                te_space.push(&code);
            }
        }
        if let Some(code) = bg.sgr(48) {
            te.push(&code);
            if color_whitespace {
                te_ws.push(&code);
            }
            if use_space_styler {
                te_space.push(&code);
            }
        }
        if underline {
            // lipgloss appends the underline style again after the colors.
            te.push("4");
        }
        if strikethrough {
            te.push("9");
        }
        if underline_spaces {
            te_space.push("4");
        }
        if strikethrough_spaces {
            te_space.push("9");
        }

        let mut text = convert_tabs(s).replace("\r\n", "\n");
        if inline {
            text = text.replace('\n', " ");
        }

        let width = width.saturating_sub(self.get_horizontal_border_size());
        let height = height.saturating_sub(self.get_vertical_border_size());

        if !inline && width > 0 {
            let wrap_at = width.saturating_sub(left_pad + right_pad);
            text = wrap(&text, wrap_at, "");
        }

        let mut out = String::with_capacity(text.len() + 32);
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            if use_space_styler {
                style_graphemes(&mut out, line, &te, &te_space);
            } else {
                out.push_str(&te.styled(line));
            }
        }
        let mut text = out;

        let ws = (color_whitespace || style_whitespace).then_some(&te_ws);
        if !inline {
            if left_pad > 0 {
                text = pad(&text, left_pad, true, ws);
            }
            if right_pad > 0 {
                text = pad(&text, right_pad, false, ws);
            }
            if top_pad > 0 {
                text = "\n".repeat(top_pad) + &text;
            }
            if bottom_pad > 0 {
                text += &"\n".repeat(bottom_pad);
            }
        }

        if height > 0 {
            text = align_vertical(&text, self.align_v.unwrap_or_default(), height);
        }

        if text.contains('\n') || width != 0 {
            text = align_horizontal(&text, self.get_align_horizontal(), width, ws);
        }

        if !inline {
            text = self.apply_border(&text);
            text = self.apply_margins(&text);
        }

        if max_width > 0 {
            text = text
                .split('\n')
                .map(|l| truncate(l, max_width, ""))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if max_height > 0 {
            let lines: Vec<&str> = text.split('\n').collect();
            let h = max_height.min(lines.len());
            text = lines[..h].join("\n");
        }
        text
    }

    fn apply_border(&self, s: &str) -> String {
        let Some(border) = &self.border_style else {
            return s.to_string();
        };
        let mut border = border.clone();
        let implicit = self.implicit_borders();
        let [has_top, has_right, has_bottom, has_left] =
            [0, 1, 2, 3].map(|i| implicit || self.border_sides[i].unwrap_or(false));
        if !has_top && !has_right && !has_bottom && !has_left {
            return s.to_string();
        }

        let (lines, mut width) = get_lines(s);
        if has_left {
            if border.left.is_empty() {
                border.left = " ".into();
            }
            width += max_rune_width(&border.left);
        }
        if has_right {
            if border.right.is_empty() {
                border.right = " ".into();
            }
            width += max_rune_width(&border.right);
        }
        let fill = |c: &mut String, cond: bool| {
            if cond && c.is_empty() {
                *c = " ".into();
            }
        };
        fill(&mut border.top_left, has_top && has_left);
        fill(&mut border.top_right, has_top && has_right);
        fill(&mut border.bottom_left, has_bottom && has_left);
        fill(&mut border.bottom_right, has_bottom && has_right);
        if has_top {
            if !has_left {
                border.top_left.clear();
            }
            if !has_right {
                border.top_right.clear();
            }
        }
        if has_bottom {
            if !has_left {
                border.bottom_left.clear();
            }
            if !has_right {
                border.bottom_right.clear();
            }
        }
        for c in [
            &mut border.top_left,
            &mut border.top_right,
            &mut border.bottom_right,
            &mut border.bottom_left,
        ] {
            *c = c.chars().next().map(String::from).unwrap_or_default();
        }

        let fg = self.border_fg.map(|c| c.unwrap_or_default());
        let bg = self.border_bg.map(|c| c.unwrap_or_default());
        let mut out = String::new();
        if has_top {
            let top = horizontal_edge(&border.top_left, &border.top, &border.top_right, width);
            out.push_str(&style_border(&top, fg[0], bg[0]));
            out.push('\n');
        }
        let left: Vec<char> = border.left.chars().collect();
        let right: Vec<char> = border.right.chars().collect();
        let n = lines.len();
        for (i, l) in lines.iter().enumerate() {
            if has_left {
                out.push_str(&style_border(
                    &left[i % left.len()].to_string(),
                    fg[3],
                    bg[3],
                ));
            }
            out.push_str(l);
            if has_right {
                out.push_str(&style_border(
                    &right[i % right.len()].to_string(),
                    fg[1],
                    bg[1],
                ));
            }
            if i < n - 1 {
                out.push('\n');
            }
        }
        if has_bottom {
            let bottom = horizontal_edge(
                &border.bottom_left,
                &border.bottom,
                &border.bottom_right,
                width,
            );
            out.push('\n');
            out.push_str(&style_border(&bottom, fg[2], bg[2]));
        }
        out
    }

    fn apply_margins(&self, s: &str) -> String {
        let [top, right, bottom, left] = self.get_margin();
        let mut style = Sgr::default();
        if let Some(code) = self.margin_bg.unwrap_or_default().sgr(48) {
            style.push(&code);
        }
        let mut text = pad(s, left, true, Some(&style));
        text = pad(&text, right, false, Some(&style));
        let (_, width) = get_lines(&text);
        let line = style.styled(&" ".repeat(width));
        if top > 0 {
            text = format!("{line}\n").repeat(top) + &text;
        }
        if bottom > 0 {
            text += &format!("\n{line}").repeat(bottom);
        }
        text
    }
}

/// A list of SGR parameters (`x/ansi.Style`).
#[derive(Debug, Clone, Default)]
struct Sgr(Vec<String>);

impl Sgr {
    fn push(&mut self, p: &str) {
        self.0.push(p.to_string());
    }

    fn styled(&self, s: &str) -> String {
        if self.0.is_empty() {
            return s.to_string();
        }
        format!("\x1b[{}m{s}\x1b[m", self.0.join(";"))
    }
}

fn style_graphemes(out: &mut String, line: &str, te: &Sgr, te_space: &Sgr) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if let Some(n) = escape_len(b, i) {
            out.push_str(&line[i..i + n]);
            i += n;
            continue;
        }
        if b[i] < 0x20 || b[i] == 0x7f {
            out.push(b[i] as char);
            i += 1;
            continue;
        }
        let (cluster, w) = crate::ansi::first_grapheme_cluster(&line[i..]);
        let len = cluster.len().max(1);
        if w == 0 {
            out.push_str(cluster);
        } else if cluster.chars().all(char::is_whitespace) {
            out.push_str(&te_space.styled(cluster));
        } else {
            out.push_str(&te.styled(cluster));
        }
        i += len;
    }
}

fn convert_tabs(s: &str) -> String {
    s.replace('\t', "    ")
}

fn get_lines(s: &str) -> (Vec<&str>, usize) {
    let lines: Vec<&str> = s.split('\n').collect();
    let widest = lines.iter().map(|l| string_width(l)).max().unwrap_or(0);
    (lines, widest)
}

fn pad(s: &str, n: usize, left: bool, style: Option<&Sgr>) -> String {
    if n == 0 {
        return s.to_string();
    }
    let mut sp = " ".repeat(n);
    if let Some(st) = style {
        sp = st.styled(&sp);
    }
    s.split('\n')
        .map(|l| {
            if left {
                format!("{sp}{l}")
            } else {
                format!("{l}{sp}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn align_horizontal(s: &str, pos: Position, width: usize, style: Option<&Sgr>) -> String {
    let (lines, widest) = get_lines(s);
    let styled = |n: usize| {
        let sp = " ".repeat(n);
        match style {
            Some(st) => st.styled(&sp),
            None => sp,
        }
    };
    lines
        .iter()
        .map(|l| {
            let lw = string_width(l);
            let mut short = widest - lw;
            short += width.saturating_sub(short + lw);
            if short == 0 {
                return l.to_string();
            }
            match pos {
                Position::Right => format!("{}{l}", styled(short)),
                Position::Center => {
                    let left = short / 2;
                    let right = left + short % 2;
                    format!("{}{l}{}", styled(left), styled(right))
                }
                Position::Left => format!("{l}{}", styled(short)),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn align_vertical(s: &str, pos: Position, height: usize) -> String {
    let h = s.matches('\n').count() + 1;
    if height < h {
        return s.to_string();
    }
    match pos {
        Position::Left => s.to_string() + &"\n".repeat(height - h),
        Position::Center => {
            let mut top = (height - h) / 2;
            let mut bottom = (height - h) / 2;
            if h + top + bottom > height {
                top -= 1;
            } else if h + top + bottom < height {
                bottom += 1;
            }
            "\n".repeat(top) + s + &"\n".repeat(bottom)
        }
        Position::Right => "\n".repeat(height - h) + s,
    }
}

fn horizontal_edge(left: &str, middle: &str, right: &str, width: usize) -> String {
    let middle = if middle.is_empty() { " " } else { middle };
    let runes: Vec<char> = middle.chars().collect();
    let mut out = String::from(left);
    let target = width.saturating_sub(string_width(left) + string_width(right));
    let (mut i, mut j) = (0, 0);
    while i < target {
        let r = runes[j];
        out.push(r);
        i += string_width(&r.to_string()).max(1);
        j = (j + 1) % runes.len();
    }
    out.push_str(right);
    out
}

fn style_border(border: &str, fg: Color, bg: Color) -> String {
    let mut st = Sgr::default();
    if let Some(c) = fg.sgr(38) {
        st.push(&c);
    }
    if let Some(c) = bg.sgr(48) {
        st.push(&c);
    }
    st.styled(border)
}
