//! Port of `docker-agent/pkg/tui/dialog/cost.go`.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ruagent_core::chat::{MessageRole, Usage};
use ruagent_runtime::session::{Evaluation, Item, Session, SharedSession};

use crate::bubbles::key::{self, Binding};
use crate::clipboard;
use crate::components::notification;
use crate::components::scrollview;
use crate::components::toolcommon::{format_cost_precise, format_token_count};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{
    center_position, close_dialog_cmd, render_help_keys, render_separator, render_title, BaseDialog,
};
use crate::dialog::common::dialog::Dialog;
use crate::lipgloss::{self, Position, Style};
use crate::messages::ThemeChangedMsg;
use crate::styles::{self, color_to_rgb, rgb_to_color};
use crate::tea::{Cmd, KeyPressMsg, Msg, WindowSizeMsg};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct CostCacheKey {
    width: i32,
    item_count: usize,
    input_tokens: i64,
    output_tokens: i64,
    total_cost: f64,
}

#[derive(Debug, Clone)]
struct CostDialogKeyMap {
    close: Binding,
    copy: Binding,
}

impl Default for CostDialogKeyMap {
    fn default() -> Self {
        Self {
            close: Binding::new()
                .with_keys(&["esc", "enter", "q"])
                .with_help("Esc", "close"),
            copy: Binding::new().with_keys(&["c"]).with_help("c", "copy"),
        }
    }
}

pub(crate) struct CostDialog {
    base: BaseDialog,
    pub(crate) session: SharedSession,
    key_map: CostDialogKeyMap,
    scrollview: scrollview::Model,
    cached_lines: Option<Vec<String>>,
    cached_key: CostCacheKey,
}

/// Creates a new cost breakdown dialog (`NewCostDialog`).
pub fn new_cost_dialog(session: SharedSession) -> Box<dyn Dialog> {
    Box::new(CostDialog::new_inner(session))
}

impl CostDialog {
    pub(crate) fn new_inner(session: SharedSession) -> Self {
        Self {
            base: BaseDialog::new(),
            session,
            key_map: CostDialogKeyMap::default(),
            scrollview: scrollview::Model::new()
                .with_key_map(Some(scrollview::read_only_scroll_key_map()))
                .with_reserve_scrollbar_space(true),
            cached_lines: None,
            cached_key: CostCacheKey::default(),
        }
    }

    fn dialog_size(&self) -> (i32, i32, i32) {
        let dialog_width = self.base.compute_dialog_width(70, 50, 120);
        let max_height = (self.base.height() * 70 / 100).min(40);
        let content_width =
            self.base.content_width(dialog_width, 2) - self.scrollview.reserved_cols() as i32;
        (dialog_width, max_height, content_width)
    }

    fn cache_key(&self, content_width: i32) -> CostCacheKey {
        let sess = self.session.read().unwrap();
        let (input_tokens, output_tokens) = sess.usage();
        CostCacheKey {
            width: content_width,
            item_count: count_all_items(&sess),
            input_tokens,
            output_tokens,
            total_cost: sess.total_cost(),
        }
    }

    pub(crate) fn gather_cost_data(&self) -> CostData {
        let sess = self.session.read().unwrap();
        gather_cost_data_from_session(&sess)
    }

    fn render_content(&mut self, content_width: i32, max_height: i32) -> String {
        let k = self.cache_key(content_width);
        if self.cached_lines.is_none() || self.cached_key != k {
            self.cached_lines = Some(self.build_lines(content_width));
            self.cached_key = k;
        }
        let lines = self.cached_lines.clone().unwrap_or_default();
        self.apply_scrolling(&lines, content_width, max_height)
    }

    pub(crate) fn build_lines(&self, content_width: i32) -> Vec<String> {
        let data = self.gather_cost_data();
        let st = styles::current();

        let mut header = render_title(
            "Session Cost Details",
            content_width,
            st.dialog_title_style.clone(),
        );
        let meta = header_meta(&data);
        if !meta.is_empty() {
            header.push('\n');
            header.push_str(
                &st.dialog_options_style
                    .clone()
                    .width(content_width.max(0) as usize)
                    .render(&meta),
            );
        }

        let mut lines = vec![
            header,
            render_separator(content_width),
            String::new(),
            format!(
                "{}  {}",
                section_style().render("Total"),
                accent_style().render(&data.total.cost_text(false))
            ),
            String::new(),
        ];

        let mut total_stats = vec![
            Stat {
                label: "tokens:",
                value: format_token_count(data.total.total_tokens()),
            },
            Stat {
                label: "in:",
                value: input_value(&data.total, true),
            },
            Stat {
                label: "out:",
                value: format_token_count(data.total.usage.output_tokens),
            },
        ];
        total_stats.extend(data.total_stats());
        let label_width = stat_label_width(&total_stats);
        for s in &total_stats {
            lines.push(styled_stat(s, label_width));
        }
        lines.push(String::new());

        if !data.agents.is_empty() {
            lines.push(section_style().render("By Agent"));
            lines.push(String::new());
            let lw = usage_label_width(&data.agents);
            for a in &data.agents {
                lines.push(render_usage_line(a, data.total.cost, lw, false));
            }
            lines.push(String::new());
        }

        if !data.evaluators.is_empty() {
            lines.push(section_style().render("By Evaluator"));
            lines.push(String::new());
            let lw = usage_label_width(&data.evaluators);
            for e in &data.evaluators {
                lines.push(render_usage_line(e, data.total.cost, lw, false));
            }
            lines.push(String::new());
        }

        if !data.models.is_empty() {
            lines.push(section_style().render("By Model"));
            lines.push(String::new());
            let lw = usage_label_width(&data.models);
            for m in &data.models {
                lines.push(render_usage_line(m, data.total.cost, lw, false));
            }
            lines.push(String::new());
        }

        if !data.messages.is_empty() {
            lines.push(section_style().render("By Message"));
            lines.push(String::new());
            let lw = usage_label_width(&data.messages);
            for m in &data.messages {
                if m.is_sub_session_marker() {
                    lines.push(st.muted_style.render(&m.label));
                } else {
                    lines.push(render_usage_line(m, data.total.cost, lw, true));
                }
            }
            lines.push(String::new());
        } else if !data.has_per_message_data && data.total.cost > 0.0 {
            lines.push(
                st.muted_style
                    .render("Per-message breakdown not available for this session."),
            );
            lines.push(String::new());
        }

        lines
    }

    fn apply_scrolling(
        &mut self,
        all_lines: &[String],
        content_width: i32,
        max_height: i32,
    ) -> String {
        const HEADER_LINES: usize = 3;
        const FOOTER_LINES: usize = 2;

        let visible_lines =
            (max_height - HEADER_LINES as i32 - FOOTER_LINES as i32 - 4).max(1) as usize;
        let content_lines: Vec<String> = all_lines.get(HEADER_LINES..).unwrap_or(&[]).to_vec();

        let region_width = content_width + self.scrollview.reserved_cols() as i32;
        self.scrollview
            .set_size(region_width.max(0) as usize, visible_lines);

        let (dialog_row, dialog_col) = self.position();
        self.scrollview
            .set_position(dialog_col + 3, dialog_row + 2 + HEADER_LINES as i32);
        let len = content_lines.len();
        self.scrollview.set_content(content_lines, len);

        let mut parts: Vec<String> = all_lines.iter().take(HEADER_LINES).cloned().collect();
        parts.push(self.scrollview.view());
        parts.push(String::new());
        let keys: Vec<String> = ["↑↓", "scroll", "c", "copy", "Esc", "close"]
            .into_iter()
            .map(String::from)
            .collect();
        parts.push(render_help_keys(region_width, &keys));

        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        lipgloss::join_vertical(Position::Left, &refs)
    }

    pub(crate) fn render_plain_text(&self) -> String {
        let data = self.gather_cost_data();
        let mut lines = Vec::new();

        let mut input_line = format!("in: {}", format_token_count(data.total.total_input()));
        if data.total.usage.cached_input_tokens > 0 || data.total.usage.cache_write_tokens > 0 {
            input_line.push_str(&format!(
                " ({} new + {} cached + {} cache write)",
                format_token_count(data.total.usage.input_tokens),
                format_token_count(data.total.usage.cached_input_tokens),
                format_token_count(data.total.usage.cache_write_tokens),
            ));
        }

        lines.push("Session Cost Details".to_string());
        lines.push(String::new());
        lines.push(format!("Total  {}", data.total.cost_text(false)));
        lines.push(String::new());
        lines.push(format!(
            "tokens: {}",
            format_token_count(data.total.total_tokens())
        ));
        lines.push(input_line);
        lines.push(format!(
            "out: {}",
            format_token_count(data.total.usage.output_tokens)
        ));

        for s in data.total_stats() {
            lines.push(format!("{} {}", s.label, s.value));
        }
        lines.push(String::new());

        if !data.agents.is_empty() {
            lines.push("By Agent".to_string());
            for a in &data.agents {
                lines.push(a.plain_text_line(""));
            }
            lines.push(String::new());
        }

        if !data.evaluators.is_empty() {
            lines.push("By Evaluator".to_string());
            for e in &data.evaluators {
                lines.push(e.plain_text_line(""));
            }
            lines.push(String::new());
        }

        if !data.models.is_empty() {
            lines.push("By Model".to_string());
            for m in &data.models {
                let suffix = if m.usage.cached_input_tokens > 0 {
                    format!(
                        "cached: {}",
                        format_token_count(m.usage.cached_input_tokens)
                    )
                } else {
                    String::new()
                };
                lines.push(m.plain_text_line(&suffix));
            }
            lines.push(String::new());
        }

        if !data.messages.is_empty() {
            lines.push("By Message".to_string());
            for m in &data.messages {
                if m.is_sub_session_marker() {
                    lines.push(m.label.clone());
                } else {
                    let suffix = if m.model.is_empty() {
                        String::new()
                    } else {
                        format!("({})", m.model)
                    };
                    lines.push(m.plain_text_line(&suffix));
                }
            }
        }

        lines.join("\n")
    }
}

fn count_all_items(sess: &Session) -> usize {
    let mut n = sess.messages.len();
    for item in &sess.messages {
        if let Some(sub) = &item.sub_session {
            n += count_all_items(sub);
        }
    }
    n
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TotalUsage {
    pub(crate) usage: Usage,
    pub(crate) label: String,
    pub(crate) model: String,
    pub(crate) cost: f64,
    pub(crate) marker: bool,
    pub(crate) unknown_cost: bool,
    pub(crate) evaluation: bool,
}

impl TotalUsage {
    fn add(&mut self, cost: f64, u: &Usage) {
        self.cost += cost;
        self.usage.input_tokens += u.input_tokens;
        self.usage.output_tokens += u.output_tokens;
        self.usage.cached_input_tokens += u.cached_input_tokens;
        self.usage.cache_write_tokens += u.cache_write_tokens;
        self.usage.reasoning_tokens += u.reasoning_tokens;
    }

    pub(crate) fn cost_text(&self, padded: bool) -> String {
        if self.unknown_cost && self.cost == 0.0 {
            return "unknown".to_string();
        }
        let mut cost = if padded {
            format_cost_padded(self.cost)
        } else {
            format_cost(self.cost)
        };
        if self.unknown_cost {
            cost = format!("{} + unknown", cost.trim());
        }
        cost
    }

    pub(crate) fn total_input(&self) -> i64 {
        self.usage.input_tokens + self.usage.cached_input_tokens + self.usage.cache_write_tokens
    }

    fn total_tokens(&self) -> i64 {
        self.total_input() + self.usage.output_tokens
    }

    pub(crate) fn is_sub_session_marker(&self) -> bool {
        self.marker
    }

    fn plain_text_line(&self, suffix: &str) -> String {
        let mut line = format!(
            "{:<8}  in: {:<8}  out: {:<8}  {}",
            self.cost_text(true),
            format_token_count(self.total_input()),
            format_token_count(self.usage.output_tokens),
            self.label
        );
        if !suffix.is_empty() {
            line.push_str(&format!("  {suffix}"));
        }
        line
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Stat {
    pub(crate) label: &'static str,
    pub(crate) value: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CostData {
    pub(crate) total: TotalUsage,
    pub(crate) agents: Vec<TotalUsage>,
    pub(crate) evaluators: Vec<TotalUsage>,
    pub(crate) models: Vec<TotalUsage>,
    pub(crate) messages: Vec<TotalUsage>,
    pub(crate) has_per_message_data: bool,
    pub(crate) duration: Duration,
    pub(crate) message_count: usize,
}

impl CostData {
    fn actual_message_count(&self) -> usize {
        self.messages
            .iter()
            .filter(|m| !m.is_sub_session_marker())
            .count()
    }

    pub(crate) fn total_stats(&self) -> Vec<Stat> {
        let mut stats = Vec::new();
        if self.total.usage.reasoning_tokens > 0 {
            stats.push(Stat {
                label: "reasoning:",
                value: format_token_count(self.total.usage.reasoning_tokens),
            });
        }
        let tok = self.total.total_tokens();
        if tok > 0 && self.total.cost > 0.0 && !self.total.unknown_cost {
            stats.push(Stat {
                label: "avg cost/1K tokens:",
                value: format_cost(self.total.cost / tok as f64 * 1000.0),
            });
        }
        let actual = self.actual_message_count();
        if actual > 1 && self.total.cost > 0.0 && !self.total.unknown_cost {
            stats.push(Stat {
                label: "avg cost/message:",
                value: format_cost(self.total.cost / actual as f64),
            });
        }
        let candidate_in = self.total.usage.cached_input_tokens + self.total.usage.input_tokens;
        if candidate_in > 0 && self.total.usage.cached_input_tokens > 0 {
            let pct = self.total.usage.cached_input_tokens as f64 / candidate_in as f64 * 100.0;
            stats.push(Stat {
                label: "cache hit rate:",
                value: format!("{pct:.0}%"),
            });
        }
        stats
    }
}

fn add_grouped_usage<'a>(
    groups: &'a mut HashMap<String, TotalUsage>,
    label: &str,
    cost: f64,
    usage: &Usage,
) -> &'a mut TotalUsage {
    let entry = groups
        .entry(label.to_string())
        .or_insert_with(|| TotalUsage {
            label: label.to_string(),
            ..Default::default()
        });
    entry.add(cost, usage);
    entry
}

fn gather_cost_data_from_session(sess: &Session) -> CostData {
    let mut data = CostData {
        duration: Duration::ZERO,
        message_count: sess.message_count(),
        ..Default::default()
    };

    let mut model_map: HashMap<String, TotalUsage> = HashMap::new();
    let mut agent_map: HashMap<String, TotalUsage> = HashMap::new();
    let mut evaluator_map: HashMap<String, TotalUsage> = HashMap::new();
    let mut seen_evaluations: HashSet<String> = HashSet::new();
    let mut msg_counter = 0usize;

    struct WalkCtx<'a> {
        data: &'a mut CostData,
        model_map: &'a mut HashMap<String, TotalUsage>,
        agent_map: &'a mut HashMap<String, TotalUsage>,
        evaluator_map: &'a mut HashMap<String, TotalUsage>,
        seen_evaluations: &'a mut HashSet<String>,
        msg_counter: &'a mut usize,
    }

    fn add_record(ctx: &mut WalkCtx<'_>, agent_name: &str, model: &str, cost: f64, usage: &Usage) {
        ctx.data.has_per_message_data = true;
        ctx.data.total.add(cost, usage);

        let model = if model.is_empty() { "unknown" } else { model };
        add_grouped_usage(ctx.model_map, model, cost, usage);

        let agent_label = if agent_name.is_empty() {
            "(unattributed)"
        } else {
            agent_name
        };
        add_grouped_usage(ctx.agent_map, agent_label, cost, usage);

        *ctx.msg_counter += 1;
        let msg_label = if agent_name.is_empty() {
            format!("#{}", *ctx.msg_counter)
        } else {
            format!("#{} [{}]", *ctx.msg_counter, agent_name)
        };
        ctx.data.messages.push(TotalUsage {
            usage: usage.clone(),
            label: msg_label,
            model: model.to_string(),
            cost,
            ..Default::default()
        });
    }

    fn add_compaction_cost(ctx: &mut WalkCtx<'_>, item: &Item) {
        ctx.data.has_per_message_data = true;
        let usage = item.usage.clone().unwrap_or_default();
        ctx.data.total.add(item.cost, &usage);
        add_grouped_usage(ctx.agent_map, "compaction", item.cost, &usage);
        if !item.model.is_empty() {
            add_grouped_usage(ctx.model_map, &item.model, item.cost, &usage);
        }
        ctx.data.messages.push(TotalUsage {
            usage,
            label: "compaction".to_string(),
            model: item.model.clone(),
            cost: item.cost,
            ..Default::default()
        });
    }

    fn add_evaluation(ctx: &mut WalkCtx<'_>, e: &Evaluation) {
        if !ctx.seen_evaluations.insert(e.id.clone()) {
            return;
        }
        ctx.data.has_per_message_data = true;
        let cost = e.cost.unwrap_or(0.0);
        let evaluator = if e.evaluator.is_empty() {
            "unknown"
        } else {
            &e.evaluator
        };
        let mut label = format!("evaluator: {evaluator}");
        if !e.agent_name.is_empty() {
            label.push_str(&format!(" [{}]", e.agent_name));
        }
        let model = if e.model.is_empty() {
            "unknown"
        } else {
            &e.model
        };
        let usage = e.usage.clone().unwrap_or_default();
        ctx.data.total.add(cost, &usage);
        let by_model = add_grouped_usage(ctx.model_map, model, cost, &usage);
        if e.cost.is_none() {
            ctx.data.total.unknown_cost = true;
            by_model.unknown_cost = true;
        }
        let by_eval = add_grouped_usage(ctx.evaluator_map, &label, cost, &usage);
        if e.cost.is_none() {
            by_eval.unknown_cost = true;
        }
        ctx.data.messages.push(TotalUsage {
            usage,
            label,
            model: model.to_string(),
            cost,
            unknown_cost: e.cost.is_none(),
            evaluation: true,
            ..Default::default()
        });
    }

    fn walk(ctx: &mut WalkCtx<'_>, sess: &Session) {
        for item in &sess.messages {
            if let Some(msg) = &item.message {
                if msg.message.role != MessageRole::System {
                    if let Some(usage) = &msg.message.usage {
                        add_record(
                            ctx,
                            &msg.agent_name,
                            &msg.message.model,
                            msg.message.cost,
                            usage,
                        );
                    }
                }
            } else if let Some(eval) = &item.evaluation {
                add_evaluation(ctx, eval);
            } else if let Some(sub) = &item.sub_session {
                ctx.data.messages.push(TotalUsage {
                    label: "── sub-session start ──".to_string(),
                    marker: true,
                    ..Default::default()
                });
                walk(ctx, sub);
                let sub_cost = sub.total_cost();
                let end_label = if sub_cost > 0.0 {
                    format!("── sub-session end ({}) ──", format_cost(sub_cost))
                } else {
                    "── sub-session end ──".to_string()
                };
                ctx.data.messages.push(TotalUsage {
                    label: end_label,
                    marker: true,
                    ..Default::default()
                });
            }

            if !item.summary.is_empty() && (item.cost > 0.0 || item.usage.is_some()) {
                add_compaction_cost(ctx, item);
            }
        }
    }

    let mut ctx = WalkCtx {
        data: &mut data,
        model_map: &mut model_map,
        agent_map: &mut agent_map,
        evaluator_map: &mut evaluator_map,
        seen_evaluations: &mut seen_evaluations,
        msg_counter: &mut msg_counter,
    };
    walk(&mut ctx, sess);

    let sort_desc = |v: &mut Vec<TotalUsage>| {
        v.sort_by(|a, b| {
            b.cost
                .total_cmp(&a.cost)
                .then_with(|| a.label.cmp(&b.label))
        });
    };

    data.models = model_map.into_values().collect();
    sort_desc(&mut data.models);

    data.agents = agent_map.into_values().collect();
    sort_desc(&mut data.agents);

    data.evaluators = evaluator_map.into_values().collect();
    sort_desc(&mut data.evaluators);

    if !data.has_per_message_data {
        let (input_tokens, output_tokens) = sess.usage();
        data.total = TotalUsage {
            cost: sess.total_cost(),
            usage: Usage {
                input_tokens,
                output_tokens,
                ..Default::default()
            },
            ..Default::default()
        };
    }

    data
}

fn header_meta(data: &CostData) -> String {
    let mut parts = Vec::new();
    if !data.duration.is_zero() {
        parts.push(format!("duration: {}", format_duration(data.duration)));
    }
    if data.message_count > 0 {
        parts.push(format!("messages: {}", data.message_count));
    }
    parts.join("  •  ")
}

pub(crate) fn stat_label_width(stats: &[Stat]) -> usize {
    stats
        .iter()
        .map(|s| lipgloss::width(s.label))
        .max()
        .unwrap_or(0)
}

pub(crate) fn styled_stat(s: &Stat, label_width: usize) -> String {
    format!(
        "{} {}",
        label_style().render(&pad_to_width(s.label, label_width)),
        value_style().render(&s.value)
    )
}

fn input_value(u: &TotalUsage, show_breakdown: bool) -> String {
    let mut value = format_token_count(u.total_input());
    if show_breakdown && (u.usage.cached_input_tokens > 0 || u.usage.cache_write_tokens > 0) {
        value.push_str(&format!(
            " ({} new + {} cached + {} cache write)",
            format_token_count(u.usage.input_tokens),
            format_token_count(u.usage.cached_input_tokens),
            format_token_count(u.usage.cache_write_tokens),
        ));
    }
    value
}

pub(crate) fn usage_label_width(usages: &[TotalUsage]) -> usize {
    usages
        .iter()
        .filter(|u| !u.is_sub_session_marker())
        .map(|u| lipgloss::width(&u.label))
        .max()
        .unwrap_or(0)
}

pub(crate) fn render_usage_line(
    u: &TotalUsage,
    total_cost: f64,
    label_width: usize,
    by_message: bool,
) -> String {
    let mut percentage = String::new();
    let mut percentage_value = 0.0;
    if total_cost > 0.0 && u.cost > 0.0 && !u.unknown_cost {
        let pct = u.cost / total_cost * 100.0;
        if pct >= 0.1 {
            percentage = format!("{pct:.0}%");
            percentage_value = pct;
        }
    }

    let show_cache_status = u.usage.cached_input_tokens > 0 || (by_message && !u.model.is_empty());
    let mut extras = Vec::new();
    if !percentage.is_empty() || (total_cost > 0.0 && show_cache_status) {
        let pct_style = if by_message && !percentage.is_empty() {
            cost_percentage_style(percentage_value)
        } else {
            value_style()
        };
        extras.push(pct_style.render(&format!("{percentage:<4}")));
    }
    if u.usage.cached_input_tokens > 0 {
        extras.push(value_style().render(&format!(
            "cached: {}",
            format_token_count(u.usage.cached_input_tokens)
        )));
    } else if show_cache_status && (!u.evaluation || u.total_input() > 0) {
        extras.push(styles::current().warning_style.render("cache miss"));
    }

    if by_message && u.evaluation {
        extras.push(value_style().render(&format!("({})", u.model)));
    }
    let suffix = if extras.is_empty() {
        String::new()
    } else {
        format!("  {}", extras.join("  "))
    };

    format!(
        "{}  {} {}  {} {}  {}{}",
        accent_style().render(&pad_right(&u.cost_text(true))),
        label_style().render("in:"),
        value_style().render(&pad_right(&format_token_count(u.total_input()))),
        label_style().render("out:"),
        value_style().render(&pad_right(&format_token_count(u.usage.output_tokens))),
        accent_style().render(&pad_to_width(&u.label, label_width)),
        suffix,
    )
}

pub(crate) fn section_style() -> Style {
    let st = styles::current();
    st.base_style
        .clone()
        .bold(true)
        .foreground(st.text_secondary)
}

pub(crate) fn label_style() -> Style {
    styles::current().base_style.clone().bold(true)
}

pub(crate) fn value_style() -> Style {
    let st = styles::current();
    st.base_style.clone().foreground(st.text_secondary)
}

pub(crate) fn cost_percentage_style(percentage: f64) -> Style {
    const WARNING_AT: f64 = 0.35;
    let st = styles::current();

    let ratio = (percentage / 100.0).clamp(0.0, 1.0);
    let (from, to, t) = if ratio >= WARNING_AT {
        (
            st.warning,
            st.error,
            (ratio - WARNING_AT) / (1.0 - WARNING_AT),
        )
    } else {
        (st.text_secondary, st.warning, ratio / WARNING_AT)
    };

    let (fr, fg, fb) = color_to_rgb(from);
    let (tr, tg, tb) = color_to_rgb(to);
    st.base_style.clone().foreground(rgb_to_color(
        fr + (tr - fr) * t,
        fg + (tg - fg) * t,
        fb + (tb - fb) * t,
    ))
}

pub(crate) fn accent_style() -> Style {
    let st = styles::current();
    st.base_style.clone().foreground(st.highlight)
}

pub(crate) fn format_cost(cost: f64) -> String {
    format_cost_precise(cost)
}

fn format_cost_padded(cost: f64) -> String {
    if cost < 0.0 {
        return format!("-{}", format_cost_padded(-cost));
    }
    if cost < 0.0001 {
        return "$0.0000".to_string();
    }
    if cost < 0.01 {
        return format!("${cost:.4}");
    }
    format!("${cost:.2}  ")
}

pub(crate) fn format_duration(d: Duration) -> String {
    if d.is_zero() {
        return "0s".to_string();
    }
    let secs = d.as_secs();
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            return format!("{m}m");
        }
        return format!("{m}m {s}s");
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if m == 0 {
        return format!("{h}h");
    }
    format!("{h}h {m}m")
}

pub(crate) fn pad_right(s: &str) -> String {
    pad_to_width(s, 8)
}

fn pad_to_width(s: &str, width: usize) -> String {
    let current = lipgloss::width(s);
    if current < width {
        format!("{s}{}", " ".repeat(width - current))
    } else {
        s.to_string()
    }
}

impl Sizeable for CostDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.base.set_size(width as i32, height as i32)
    }
}

impl Model for CostDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.scrollview.update(&msg);
        if handled {
            return cmd;
        }
        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.cached_lines = None;
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            if key::matches(k, &[&self.key_map.close]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&self.key_map.copy]) {
                let _ = clipboard::write(&self.render_plain_text());
                return notification::success_cmd("Cost details copied to clipboard.");
            }
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, max_height, content_width) = self.dialog_size();
        let content = self.render_content(content_width, max_height);
        styles::current()
            .dialog_style
            .clone()
            .padding(&[1, 2])
            .width(dialog_width.max(0) as usize)
            .render(&content)
    }
}

impl Dialog for CostDialog {
    fn position(&mut self) -> (i32, i32) {
        let (dialog_width, max_height, _) = self.dialog_size();
        center_position(
            self.base.width(),
            self.base.height(),
            dialog_width,
            max_height,
        )
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.scrollview)
    }
}

#[cfg(test)]
#[path = "cost_test.rs"]
mod cost_test;
