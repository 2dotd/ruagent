//! Stand-in for the cost-formatting subset of
//! `pkg/tui/components/toolcommon` (`tokencount.go`), needed by
//! `ui/status.go`. Replaced when `toolcommon` is ported (WAVES wave
//! `ru-tui-chat`); the full package also carries the tool header renderers.

/// `toolcommon.FormatCostUSD`: two decimals, e.g. `$0.05`.
pub fn format_cost_usd(cost: f64) -> String {
    format!("${:.2}", cost)
}