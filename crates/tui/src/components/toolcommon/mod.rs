//! Port of `pkg/tui/components/toolcommon`.
//!
//! Shared building blocks for tool-call components: JSON argument
//! parsing with partial-JSON repair, text truncation/wrapping helpers,
//! URL hyperlinking for wrapped chunks, count/cost formatting, the
//! thinking-effort gauge, and [`Base`] — the boilerplate tool
//! component (spinner management, sizing, render-stability cache).

mod base;
mod common;
mod effort_gauge;
mod hyperlink;
mod pluralize;
mod runewidth;
mod thinking;
mod tokencount;
mod truncate;

pub use base::{
    new_base, new_base_with_collapsed, no_args_renderer, simple_renderer,
    simple_renderer_with_result, Base, CollapsedRenderer, Renderer,
};
pub use common::{
    complete_partial_json, extract_field, format_tool_result, icon, long_running_warning,
    parse_args, render_friendly_header, render_tool, stable_extractor, with_running_time,
    LONG_RUNNING_THRESHOLD,
};
// Crate-internal: shared with the tool wave's API-args JSON fallback.
pub(crate) use common::sort_json_keys;
pub use effort_gauge::{
    effort_fill_style, effort_gauge, effort_gauge_empty, thinking_gauge_value, thinking_marker,
    EFFORT_GAUGE_CELLS,
};
pub use pluralize::pluralize;
pub use thinking::thinking_description;
pub use tokencount::{format_cost_precise, format_cost_usd, format_token_count};
pub use truncate::{truncate_text, truncate_text_left, wrap_lines, wrap_lines_words};

// Crate-internal re-exports for the items Go keeps package-private but
// the ported tests exercise directly (test builds only).
#[cfg(test)]
pub(crate) use common::{format_duration, try_fix_partial_json};
#[cfg(test)]
pub(crate) use hyperlink::find_url_rune_spans;
#[cfg(test)]
pub(crate) use runewidth::rune_width;
#[cfg(test)]
pub(crate) use truncate::wrap_text_with_indent;

#[cfg(test)]
mod tests;