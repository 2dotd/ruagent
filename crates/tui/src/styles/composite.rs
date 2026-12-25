//! Port of `pkg/tui/styles/composite.go`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::lipgloss::Style;

const RESET_FULL: &str = "\x1b[0m";
const RESET_SHORT: &str = "\x1b[m";

static STYLE_SEQ_CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Called on theme change so sequences are recomputed with new colors.
pub(crate) fn clear_style_seq_cache() {
    *STYLE_SEQ_CACHE.lock().unwrap() = None;
}

/// The escape sequence of a style's colors only (cached).
pub(crate) fn get_style_seq(style: &Style) -> String {
    let key = style.render("");
    if let Some(seq) = STYLE_SEQ_CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)) {
        return seq.clone();
    }
    let clean = style
        .clone()
        .unset_padding()
        .unset_margins()
        .unset_width()
        .unset_height()
        .unset_bold()
        .unset_italic()
        .unset_underline()
        .unset_strikethrough()
        .unset_reverse()
        .unset_blink()
        .unset_faint()
        .unset_border_style()
        .unset_border_sides()
        .unset_border_foreground()
        .unset_border_background();
    let rendered = clean.render("");
    let seq = rendered
        .strip_suffix(RESET_FULL)
        .or_else(|| rendered.strip_suffix(RESET_SHORT))
        .unwrap_or(&rendered)
        .to_string();
    STYLE_SEQ_CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(key, seq.clone());
    seq
}

/// Renders `content` with `style`, re-applying the style's colors after
/// every reset inside `content` so the background is not interrupted.
pub fn render_composite(style: &Style, content: &str) -> String {
    if !content.contains("\x1b[") {
        return style.render(content);
    }
    let seq = get_style_seq(style);
    let modified = content
        .replace(RESET_FULL, &format!("{RESET_FULL}{seq}"))
        .replace(RESET_SHORT, &format!("{RESET_FULL}{seq}"));
    style.render(&modified)
}
