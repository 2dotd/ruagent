//! Port of `pkg/leantui/ui/status.go`: the two-line run-state footer.
//!
//! Depends on the `path` and `toolcommon` shims (both replaced when those
//! Go packages land).
//!
//! Deviations: widths are `usize` (Go `int` clamps negatives at the call
//! sites); `ComposeLine`'s gap uses saturating subtraction (Go relies on
//! `max(1, …)` over a non-negative expression — see the port comment).

use ruagent_support::path::shorten_home;
use ruagent_tui::components::toolcommon::format_cost_usd;
use ruagent_tui::lipgloss::Style;
use ruagent_tui::styles::ContextGaugeLevel;

use super::style::{
    st_accent, st_error, st_muted, st_secondary, st_warning,
};
use super::text::{display_width, truncate};

/// `StatusModel`: the snapshot of run state shown in the footer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusModel {
    pub working_dir: String,
    pub branch: String,

    pub agent: String,
    pub model: String,
    pub thinking: String,

    pub context_length: i64,
    pub context_limit: i64,
    /// Input + output tokens used so far.
    pub tokens: i64,
    pub cost: f64,
    pub cost_known: bool,

    /// `CompactionThreshold`: the auto-compaction trigger fraction for the
    /// active agent (0 when unknown); the context percentage colors against
    /// it.
    pub compaction_threshold: f64,
    /// `Compacting`: true while a session compaction runs.
    pub compacting: bool,
}

/// `RenderStatus`: builds the two-line footer:
///
/// ```text
/// <working dir>  ⎇ <branch>                          <agent>
/// <pct> · <tokens> · <cost>                 <model> · <effort>
/// ```
pub fn render_status(d: &StatusModel, width: usize) -> Vec<String> {
    let dir = st_secondary().render(&truncate(
        &shorten_home(&d.working_dir),
        (width / 2).max(10),
    ));
    let mut left1 = dir;
    if !d.branch.is_empty() {
        left1 += &st_muted().render(&format!("  ⎇ {}", d.branch));
    }

    let right1 = if !d.agent.is_empty() {
        st_accent().render(&d.agent)
    } else {
        String::new()
    };

    let left2 = render_context(d);

    let mut right_parts: Vec<&str> = Vec::new();
    if !d.model.is_empty() {
        right_parts.push(&d.model);
    }
    if !d.thinking.is_empty() {
        right_parts.push(&d.thinking);
    }
    let right2 = st_muted().render(&right_parts.join(" · "));

    vec![
        compose_line(&left1, &right1, width),
        compose_line(&left2, &right2, width),
    ]
}

/// `RenderContext`: renders the context and cost portion of the status.
pub fn render_context(d: &StatusModel) -> String {
    let cost = render_cost_suffix(d);
    if d.context_limit <= 0 {
        if d.compacting {
            return st_warning().render("compacting…") + &cost;
        }
        if d.tokens > 0 {
            return st_muted().render(&format!("{} tokens", format_tokens(d.tokens))) + &cost;
        }
        return st_muted().render("0% · 0/0") + &cost;
    }

    let mut pct = d.context_length as f64 / d.context_limit as f64;
    if pct > 1.0 {
        pct = 1.0;
    }
    let tokens = format!(
        " · {}/{}",
        format_tokens(d.context_length),
        format_tokens(d.context_limit)
    );
    if d.compacting {
        return st_warning().render("compacting…") + &st_muted().render(&tokens) + &cost;
    }
    let label = format!("{}%{}", (pct * 100.0 + 0.5) as i64, tokens);
    context_style(pct, d.compaction_threshold).render(&label) + &cost
}

fn render_cost_suffix(d: &StatusModel) -> String {
    if !d.cost_known {
        return String::new();
    }
    st_muted().render(" · ") + &st_accent().render(&format_cost_usd(d.cost))
}

/// `contextStyle`: escalates the context usage color as usage approaches
/// the auto-compaction threshold (0 uses the package default).
fn context_style(pct: f64, threshold: f64) -> Style {
    match ruagent_tui::styles::context_gauge_level_for(pct, threshold) {
        ContextGaugeLevel::Critical => st_error(),
        ContextGaugeLevel::Warning => st_warning(),
        ContextGaugeLevel::Normal => st_muted(),
    }
}

/// `ComposeLine`: right-aligns `right` within `width`, truncating `left`
/// if necessary.
pub fn compose_line(left: &str, right: &str, width: usize) -> String {
    let mut left = left;
    let mut lw = display_width(left);
    let rw = display_width(right);
    if rw > width {
        return truncate(right, width);
    }
    let truncated;
    if lw + rw + 1 > width {
        // Go: `Truncate(left, max(0, width-rw-1))`; saturating keeps the
        // usize arithmetic safe when rw == width.
        let keep = width.saturating_sub(rw).saturating_sub(1);
        truncated = truncate(left, keep);
        left = &truncated;
        lw = display_width(left);
    }
    let gap = width.saturating_sub(lw).saturating_sub(rw).max(1);
    format!("{left}{}{right}", " ".repeat(gap))
}

/// `FormatTokens`: formats a token count for compact status display.
pub fn format_tokens(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
        n if n >= 1_000 => format!("{:.1}k", n as f64 / 1_000.0),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_tui::ansi;

    // TestFormatTokens
    #[test]
    fn format_tokens_goldens() {
        assert_eq!("500", format_tokens(500));
        assert_eq!("999", format_tokens(999));
        assert_eq!("1.0k", format_tokens(1000));
        assert_eq!("1.2k", format_tokens(1234));
        assert_eq!("1.0M", format_tokens(1_000_000));
        assert_eq!("2.5M", format_tokens(2_500_000));
    }

    // TestComposeLineRightAligns
    #[test]
    fn compose_line_right_aligns() {
        let out = compose_line("left", "right", 20);
        assert_eq!(20, display_width(&out));
        assert!(out.len() >= "left".len() + "right".len());
        assert!(out.contains("left"));
        assert!(out.contains("right"));
    }

    // TestComposeLineTruncatesLeft
    #[test]
    fn compose_line_truncates_left() {
        let out = compose_line("a very long left side that does not fit", "right", 15);
        assert!(display_width(&out) <= 15);
        assert!(out.contains("right"));
    }

    // TestRenderContext (8 subcases as one table loop)
    #[test]
    fn render_context_cases() {
        let cases: Vec<(StatusModel, &str)> = vec![
            (
                StatusModel::default(),
                "0% · 0/0",
            ),
            (
                StatusModel {
                    context_limit: 200_000,
                    ..Default::default()
                },
                "0% · 0/200.0k",
            ),
            (
                StatusModel {
                    context_length: 24_000,
                    context_limit: 200_000,
                    ..Default::default()
                },
                "12% · 24.0k/200.0k",
            ),
            (
                StatusModel {
                    context_length: 15_000,
                    context_limit: 10_000,
                    ..Default::default()
                },
                "100% · 15.0k/10.0k",
            ),
            (
                StatusModel {
                    tokens: 1_200,
                    ..Default::default()
                },
                "1.2k tokens",
            ),
            (
                StatusModel {
                    context_length: 9_000,
                    context_limit: 10_000,
                    compacting: true,
                    ..Default::default()
                },
                "compacting… · 9.0k/10.0k",
            ),
            (
                StatusModel {
                    compacting: true,
                    ..Default::default()
                },
                "compacting…",
            ),
            (
                StatusModel {
                    context_length: 5_000,
                    context_limit: 10_000,
                    cost: 0.05,
                    cost_known: true,
                    ..Default::default()
                },
                "50% · 5.0k/10.0k · $0.05",
            ),
        ];
        for (d, want) in cases {
            assert_eq!(want, ansi::strip(&render_context(&d)));
        }
    }

    // TestContextStyleEscalatesTowardsTheThreshold
    #[test]
    fn context_style_escalates_towards_the_threshold() {
        let render = |pct: f64, threshold: f64| context_style(pct, threshold).render("x");

        assert_eq!(st_muted().render("x"), render(0.5, 0.0));
        assert_eq!(st_warning().render("x"), render(0.7, 0.0));
        assert_eq!(st_error().render("x"), render(0.95, 0.0));
        assert_eq!(
            st_error().render("x"),
            render(0.48, 0.5),
            "a configured threshold moves the bands"
        );
    }

    // TestRenderStatusFitsWidth
    #[test]
    fn render_status_fits_width() {
        let d = StatusModel {
            working_dir: "/home/user/project".to_string(),
            branch: "main".to_string(),
            agent: "coder".to_string(),
            model: "openai/gpt-5".to_string(),
            thinking: "high".to_string(),
            context_length: 24_000,
            context_limit: 200_000,
            tokens: 24_000,
            cost: 0.05,
            cost_known: true,
            ..Default::default()
        };
        let lines = render_status(&d, 80);
        assert_eq!(2, lines.len());
        assert!(lines.join("\n").contains("$0.05"));
        for l in &lines {
            assert!(display_width(l) <= 80);
        }
    }
}