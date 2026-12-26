//! Port of `pkg/tui/components/toolcommon/tokencount.go`.

/// Go's `FormatTokenCount`: formats a token count with K/M suffixes for
/// readability (e.g. 8200 → "8.2K", 1500000 → "1.5M"). Values below
/// 1000 are rendered verbatim. This is the canonical implementation
/// shared by the sidebar and the cost/model dialogs.
pub fn format_token_count(count: i64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

/// Go's `FormatCostUSD`: formats a compact USD amount for status surfaces.
pub fn format_cost_usd(cost: f64) -> String {
    format!("${cost:.2}")
}

/// Go's `FormatCostPrecise`: formats a USD amount for cost readouts: two
/// decimals at or above one cent, four decimals for smaller non-zero
/// amounts so sub-cent costs stay visible, and "$0.00" for amounts that
/// round to nothing. Negative amounts keep a leading minus. This is the
/// canonical precise formatter shared by the sidebar roster, the agent
/// inspector and the cost dialog.
pub fn format_cost_precise(cost: f64) -> String {
    if cost < 0.0 {
        return format!("-{}", format_cost_precise(-cost));
    }
    if cost < 0.0001 {
        return "$0.00".to_string();
    }
    if cost < 0.01 {
        return format!("${cost:.4}");
    }
    format!("${cost:.2}")
}