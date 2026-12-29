//! Port of `docker-agent/pkg/tui/dialog/model_picker.go`.

use std::any::Any;

use ruagent_runtime::modelpicker::{self, ModelChoice as PickerChoice};
use ruagent_runtime::runtime::modelcatalog::ModelChoice;

use crate::bubbles::key::{self, Binding};
use crate::components::scrollview;
use crate::components::toolcommon::{format_token_count, truncate_text};
use crate::core::layout::{Model, Sizeable};
use crate::dialog::base::{close_dialog_cmd, handle_quit, new_content, render_group_separator};
use crate::dialog::common::dialog::Dialog;
use crate::dialog::picker::{
    compare_picker_sort_keys, GroupedList, PickerCore, PickerLayout, PickerSortKeys,
    PICKER_DETAILS_LINES, PICKER_HEIGHT_PERCENT, PICKER_LIST_START_OFFSET,
    PICKER_LIST_VERTICAL_OVERHEAD, PICKER_MAX_HEIGHT, PICKER_MAX_WIDTH, PICKER_MIN_WIDTH,
    PICKER_WIDTH_PERCENT,
};
use crate::lipgloss::{self, Style};
use crate::messages::{ChangeModelMsg, RefreshModelPickerMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{self, Cmd, KeyPressMsg, MouseClickMsg, Msg, PasteMsg, WindowSizeMsg};

const PICKER_INPUT_COL_WIDTH: i32 = 10;
const PICKER_OUTPUT_COL_WIDTH: i32 = 10;
const PICKER_CONTEXT_COL_WIDTH: i32 = 8;
const PICKER_DETAILS_LABEL_WIDTH: usize = 12;

const CATALOG_SEPARATOR_LABEL: &str = "Other models";
const CUSTOM_SEPARATOR_LABEL: &str = "Custom models";

const MODEL_PICKER_LAYOUT: PickerLayout = PickerLayout {
    width_percent: PICKER_WIDTH_PERCENT,
    min_width: PICKER_MIN_WIDTH,
    max_width: PICKER_MAX_WIDTH,
    height_percent: PICKER_HEIGHT_PERCENT,
    max_height: PICKER_MAX_HEIGHT,
    list_overhead: PICKER_LIST_VERTICAL_OVERHEAD,
    list_start_offset: PICKER_LIST_START_OFFSET,
};

pub(crate) struct ModelPickerDialog {
    pub(crate) core: PickerCore,
    pub(crate) models: Vec<ModelChoice>,
    pub(crate) filtered: Vec<ModelChoice>,
    err_msg: String,
    pub(crate) refresh: Binding,
}

/// Creates a new model picker dialog (`NewModelPickerDialog`).
pub fn new_model_picker_dialog(models: Vec<ModelChoice>) -> Box<dyn Dialog> {
    new_model_picker_dialog_with_query(models, "")
}

/// Creates a model picker and restores its filter (`NewModelPickerDialogWithQuery`).
pub fn new_model_picker_dialog_with_query(
    models: Vec<ModelChoice>,
    query: &str,
) -> Box<dyn Dialog> {
    Box::new(ModelPickerDialog::new_inner(models, query))
}

/// Reports whether `top` is the picker instance that requested a refresh
/// (`MatchesModelPickerOrigin`).
pub fn matches_model_picker_origin(
    top: Option<&mut dyn Dialog>,
    origin: Option<&(dyn Any + Send)>,
) -> bool {
    let Some(top) = top else {
        return false;
    };
    let Some(picker) = top.as_any_mut().downcast_ref::<ModelPickerDialog>() else {
        return false;
    };
    let Some(origin_id) = origin.and_then(|o| o.downcast_ref::<usize>()) else {
        return false;
    };
    (picker as *const ModelPickerDialog as usize) == *origin_id
}

fn to_picker_choice(m: &ModelChoice) -> PickerChoice {
    PickerChoice {
        name: m.name.clone(),
        r#ref: m.r#ref.clone(),
        provider: m.provider.clone(),
        model: m.model.clone(),
    }
}

fn model_sort_keys(m: &ModelChoice) -> PickerSortKeys<'_> {
    let section = if m.is_custom {
        2
    } else if m.is_catalog {
        1
    } else {
        0
    };
    PickerSortKeys {
        section,
        is_current: m.is_current,
        is_default: m.is_default,
        name: &m.name,
        tiebreak: "",
    }
}

impl ModelPickerDialog {
    pub(crate) fn new_inner(mut models: Vec<ModelChoice>, query: &str) -> Self {
        models.sort_by(|a, b| compare_picker_sort_keys(&model_sort_keys(a), &model_sort_keys(b)));

        let mut d = Self {
            core: PickerCore::new(
                MODEL_PICKER_LAYOUT,
                "Type to search or enter custom model (provider/model)…",
            ),
            models,
            filtered: Vec::new(),
            err_msg: String::new(),
            refresh: Binding::new()
                .with_keys(&["ctrl+r"])
                .with_help("ctrl+r", "refresh"),
        };
        d.core.text_input.char_limit = 100;
        d.set_query(query);
        d
    }

    fn set_query(&mut self, query: &str) {
        self.core.text_input.set_value(query);
        self.filter_models();
    }

    fn handle_input_change(&mut self, msg: &Msg) -> Cmd {
        let cmd = self.core.update_input(msg);
        self.filter_models();
        self.err_msg.clear();
        cmd
    }

    pub(crate) fn build_list(&self, content_width: i32) -> GroupedList {
        let mut gl = GroupedList::new();

        let mut has_config = false;
        let mut has_catalog = false;
        for m in &self.filtered {
            if m.is_custom {
                continue;
            } else if m.is_catalog {
                has_catalog = true;
            } else {
                has_config = true;
            }
        }

        let mut catalog_sep_shown = false;
        let mut custom_sep_shown = false;
        for (i, model) in self.filtered.iter().enumerate() {
            if model.is_catalog && !model.is_custom && !catalog_sep_shown {
                if has_config {
                    gl.add_non_item(render_group_separator(
                        CATALOG_SEPARATOR_LABEL,
                        content_width,
                    ));
                }
                catalog_sep_shown = true;
            }
            if model.is_custom && !custom_sep_shown {
                if has_config || has_catalog {
                    gl.add_non_item(render_group_separator(
                        CUSTOM_SEPARATOR_LABEL,
                        content_width,
                    ));
                }
                custom_sep_shown = true;
            }
            gl.add_item(self.render_model(model, i == self.core.selected, content_width));
        }

        gl
    }

    fn handle_selection(&mut self) -> Cmd {
        let query = self.core.text_input.value().trim().to_string();
        if query.contains('/') {
            if let Err(err) = validate_custom_model_spec(&query) {
                self.err_msg = err;
                return Cmd::none();
            }
            return tea::sequence(vec![
                close_dialog_cmd(),
                Cmd::msg(ChangeModelMsg { model_ref: query }),
            ]);
        }

        if let Some(selected) = self.filtered.get(self.core.selected) {
            let model_ref = if selected.is_default {
                String::new()
            } else {
                selected.r#ref.clone()
            };
            return tea::sequence(vec![
                close_dialog_cmd(),
                Cmd::msg(ChangeModelMsg { model_ref }),
            ]);
        }

        Cmd::none()
    }

    fn filter_models(&mut self) {
        let query = self.core.text_input.value().trim().to_lowercase();
        let is_custom_query = query.contains('/');

        if query.is_empty() {
            self.filtered = self.models.clone();
        } else {
            let mut scored: Vec<(i32, &ModelChoice)> = self
                .models
                .iter()
                .filter_map(|m| {
                    let (s, ok) = modelpicker::score(&to_picker_choice(m), &query);
                    ok.then_some((s, m))
                })
                .collect();
            scored.sort_by_key(|b| std::cmp::Reverse(b.0));
            self.filtered = scored.into_iter().map(|(_, m)| m.clone()).collect();
        }

        if is_custom_query
            && !self.models.iter().any(|m| {
                m.r#ref.eq_ignore_ascii_case(&query)
                    || format!("{}/{}", m.provider, m.model).eq_ignore_ascii_case(&query)
            })
        {
            self.filtered.push(ModelChoice {
                name: format!("Custom: {query}"),
                r#ref: query,
                ..Default::default()
            });
        }

        if self.core.selected >= self.filtered.len() {
            self.core.selected = self.filtered.len().saturating_sub(1);
        }
        self.core.scrollview.set_scroll_offset(0);
    }

    fn render_model(&self, model: &ModelChoice, selected: bool, max_width: i32) -> String {
        if max_width <= 0 {
            return String::new();
        }
        let p = picker_row_styles(selected);
        let name_width = picker_name_col_width(max_width);
        format!(
            "{}{}",
            render_row_name(model, name_width, &p),
            render_row_stats(model, &p)
        )
    }

    fn render_column_header(&self, max_width: i32) -> String {
        let header = format!(
            "{}{}{}{}",
            " ".repeat(picker_name_col_width(max_width).max(0) as usize),
            right_align("Input/1M", PICKER_INPUT_COL_WIDTH as usize),
            right_align("Output/1M", PICKER_OUTPUT_COL_WIDTH as usize),
            right_align("Context", PICKER_CONTEXT_COL_WIDTH as usize),
        );
        styles::current().muted_style.render(&header)
    }

    fn render_details(&self, width: i32) -> String {
        let s = DetailsStyles::new();
        let mut lines = if let Some(selected) = self.filtered.get(self.core.selected) {
            format_details_lines(selected, &s)
        } else {
            vec![s.muted.render("No model selected")]
        };

        while lines.len() < PICKER_DETAILS_LINES as usize {
            lines.push(String::new());
        }
        for line in &mut lines {
            if lipgloss::width(line) as i32 > width {
                *line = truncate_text(line, width as isize);
            }
        }
        lines[..PICKER_DETAILS_LINES as usize].join("\n")
    }
}

pub(crate) fn validate_custom_model_spec(spec: &str) -> Result<(), String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(());
    }
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((provider_name, model_name)) = part.split_once('/') else {
            return Err("invalid format: expected 'provider/model'".to_string());
        };
        let provider_name = provider_name.trim();
        let model_name = model_name.trim();
        if provider_name.is_empty() {
            return Err(format!(
                "provider name cannot be empty (got '/{model_name}')"
            ));
        }
        if model_name.is_empty() {
            return Err(format!(
                "model name cannot be empty (got '{provider_name}/')"
            ));
        }
    }
    Ok(())
}

struct PickerRowPalette {
    name: Style,
    desc: Style,
    alloy: Style,
    def_badge: Style,
    current: Style,
    stats: Style,
    missing: Style,
}

fn picker_row_styles(selected: bool) -> PickerRowPalette {
    let st = styles::current();
    let mut p = PickerRowPalette {
        name: st.palette_unselected_action_style.clone(),
        desc: st.palette_unselected_desc_style.clone(),
        alloy: st.badge_alloy_style.clone(),
        def_badge: st.badge_default_style.clone(),
        current: st.badge_current_style.clone(),
        stats: st.secondary_style.clone(),
        missing: st.muted_style.clone(),
    };
    if !selected {
        return p;
    }
    p.name = st.palette_selected_action_style.clone();
    p.desc = st.palette_selected_desc_style.clone();
    p.alloy = p.alloy.background(st.moby_blue);
    p.def_badge = p.def_badge.background(st.moby_blue);
    p.current = p.current.background(st.moby_blue);
    p.stats = p.desc.clone();
    p.missing = p.desc.clone().italic(true);
    p
}

fn picker_name_col_width(max_width: i32) -> i32 {
    (max_width - PICKER_INPUT_COL_WIDTH - PICKER_OUTPUT_COL_WIDTH - PICKER_CONTEXT_COL_WIDTH).max(1)
}

fn render_row_name(model: &ModelChoice, width: i32, p: &PickerRowPalette) -> String {
    let (badges, badge_width) = render_row_badges(model, p);
    let name_max = (width - badge_width).max(1);
    let display_name = if lipgloss::width(&model.name) as i32 > name_max {
        truncate_text(&model.name, name_max as isize)
    } else {
        model.name.clone()
    };
    let name = format!("{}{badges}", p.name.render(&display_name));
    let padding = (width - lipgloss::width(&name) as i32).max(0) as usize;
    format!("{name}{}", p.desc.render(&" ".repeat(padding)))
}

fn render_row_badges(model: &ModelChoice, p: &PickerRowPalette) -> (String, i32) {
    let mut text = String::new();
    let mut width = 0i32;
    let mut add = |label: &str, style: &Style| {
        text.push_str(&style.render(label));
        width += lipgloss::width(label) as i32;
    };
    if is_alloy_model(model) {
        add(" (alloy)", &p.alloy);
    }
    if model.is_current {
        add(" (current)", &p.current);
    } else if model.is_default {
        add(" (default)", &p.def_badge);
    }
    (text, width)
}

fn render_row_stats(model: &ModelChoice, p: &PickerRowPalette) -> String {
    format!(
        "{}{}{}",
        render_stats_cell(
            &format_cost_per_million(model.input_cost),
            PICKER_INPUT_COL_WIDTH as usize,
            p,
            model.input_cost > 0.0
        ),
        render_stats_cell(
            &format_cost_per_million(model.output_cost),
            PICKER_OUTPUT_COL_WIDTH as usize,
            p,
            model.output_cost > 0.0
        ),
        render_stats_cell(
            &format_context_cell(model.context_limit),
            PICKER_CONTEXT_COL_WIDTH as usize,
            p,
            model.context_limit > 0
        ),
    )
}

fn render_stats_cell(value: &str, width: usize, p: &PickerRowPalette, present: bool) -> String {
    let padding = width.saturating_sub(lipgloss::width(value));
    let pad = p.stats.render(&" ".repeat(padding));
    let value_style = if present { &p.stats } else { &p.missing };
    format!("{pad}{}", value_style.render(value))
}

fn is_alloy_model(model: &ModelChoice) -> bool {
    model.provider.is_empty() && model.model.contains(',')
}

pub(crate) fn right_align(s: &str, width: usize) -> String {
    let w = lipgloss::width(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(width - w))
    }
}

fn left_pad(s: &str, width: usize) -> String {
    let w = lipgloss::width(s);
    if w >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - w))
    }
}

pub(crate) fn format_context_cell(tokens: i64) -> String {
    if tokens <= 0 {
        "—".to_string()
    } else {
        format_token_count(tokens)
    }
}

pub(crate) fn format_cost_per_million(cost: f64) -> String {
    if cost <= 0.0 {
        return "—".to_string();
    }
    if cost < 0.01 {
        return format!("${cost:.4}");
    }
    if cost < 1.0 {
        return format!("${cost:.2}");
    }
    let s = format!("{cost:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("${s}")
}

pub(crate) fn model_reference(model: &ModelChoice) -> String {
    if model.is_custom {
        model.r#ref.clone()
    } else if is_alloy_model(model) {
        model.model.clone()
    } else if !model.provider.is_empty() && !model.model.is_empty() {
        format!("{}/{}", model.provider, model.model)
    } else {
        model.r#ref.clone()
    }
}

struct DetailsStyles {
    label: Style,
    value: Style,
    muted: Style,
}

impl DetailsStyles {
    fn new() -> Self {
        let st = styles::current();
        Self {
            label: st.secondary_style.clone().bold(true),
            value: st.base_style.clone(),
            muted: st.muted_style.clone().italic(true),
        }
    }
}

fn format_details_lines(model: &ModelChoice, s: &DetailsStyles) -> Vec<String> {
    let row = |label: &str, value: &str| {
        format!(
            "{}{}",
            s.label.render(&left_pad(label, PICKER_DETAILS_LABEL_WIDTH)),
            value
        )
    };

    let mut ref_str = s.value.render(&model_reference(model));
    if !model.family.is_empty() && !model.family.eq_ignore_ascii_case(&model.provider) {
        ref_str.push_str(&s.muted.render(&format!(" · {} family", model.family)));
    }

    let mut pricing = row("Pricing", &format_pricing_row(model, s));
    let local: Vec<String> = [
        &model.architecture,
        &model.parameters,
        &model.quantization,
        &model.size,
    ]
    .into_iter()
    .filter(|v| !v.is_empty())
    .map(|v| s.value.render(v))
    .collect();
    if !local.is_empty()
        && model.input_cost == 0.0
        && model.output_cost == 0.0
        && model.cache_read_cost == 0.0
        && model.cache_write_cost == 0.0
    {
        pricing = row("Model", &local.join(&s.muted.render(" · ")));
    }

    vec![
        row("Reference", &ref_str),
        pricing,
        row("Limits", &format_limits_row(model, s)),
        row("Modalities", &format_modalities_row(model, s)),
    ]
}

fn format_pricing_row(model: &ModelChoice, s: &DetailsStyles) -> String {
    let mut parts = Vec::new();
    if model.input_cost > 0.0 || model.output_cost > 0.0 {
        parts.push(
            s.value
                .render(&format!("{} in", format_cost_per_million(model.input_cost))),
        );
        parts.push(s.value.render(&format!(
            "{} out",
            format_cost_per_million(model.output_cost)
        )));
    }
    if model.cache_read_cost > 0.0 {
        parts.push(s.value.render(&format!(
            "{} cache read",
            format_cost_per_million(model.cache_read_cost)
        )));
    }
    if model.cache_write_cost > 0.0 {
        parts.push(s.value.render(&format!(
            "{} cache write",
            format_cost_per_million(model.cache_write_cost)
        )));
    }
    if parts.is_empty() {
        return s.muted.render("unavailable");
    }
    parts.push(s.muted.render("per 1M tokens"));
    parts.join(&s.muted.render(" · "))
}

fn format_limits_row(model: &ModelChoice, s: &DetailsStyles) -> String {
    let mut parts = Vec::new();
    if model.context_limit > 0 {
        parts.push(s.value.render(&format!(
            "{} context window",
            format_token_count(model.context_limit)
        )));
    }
    if model.output_limit > 0 {
        parts.push(s.value.render(&format!(
            "{} max output",
            format_token_count(model.output_limit)
        )));
    }
    if parts.is_empty() {
        return s.muted.render("unavailable");
    }
    parts.join(&s.muted.render(" · "))
}

fn format_modalities_row(model: &ModelChoice, s: &DetailsStyles) -> String {
    if model.input_modalities.is_empty() && model.output_modalities.is_empty() {
        return s.muted.render("unavailable");
    }
    let inp = join_or_dash(&model.input_modalities);
    let out = join_or_dash(&model.output_modalities);
    format!(
        "{}{}{}",
        s.value.render(&inp),
        s.muted.render(" → "),
        s.value.render(&out)
    )
}

fn join_or_dash(parts: &[String]) -> String {
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(", ")
    }
}

impl Sizeable for ModelPickerDialog {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.core.set_size(width, height)
    }
}

impl Model for ModelPickerDialog {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        let (handled, cmd) = self.core.scrollview.update(&msg);
        if handled {
            return cmd;
        }

        if let Some(ws) = msg.downcast_ref::<WindowSizeMsg>() {
            return self.set_size(ws.width, ws.height);
        }
        if msg.is::<ThemeChangedMsg>() {
            self.core.refresh_input_styles();
            return Cmd::none();
        }
        if msg.is::<PasteMsg>() {
            return self.handle_input_change(&msg);
        }
        if let Some(click) = msg.downcast_ref::<MouseClickMsg>() {
            let gl = self.build_list(0);
            let (dbl, _) = self
                .core
                .handle_list_click(click, Some(&|line| gl.item_for_line(line)));
            if dbl {
                return self.handle_selection();
            }
            return Cmd::none();
        }
        if let Some(k) = msg.downcast_ref::<KeyPressMsg>() {
            let quit = handle_quit(k);
            if !quit.is_none() {
                return quit;
            }
            if key::matches(k, &[&self.core.key_map.escape]) {
                return close_dialog_cmd();
            }
            if key::matches(k, &[&self.core.key_map.up]) {
                let gl = self.build_list(0);
                let len = self.filtered.len();
                self.core
                    .navigate(-1, len, Some(&|idx| gl.line_for_item(idx)));
                return Cmd::none();
            }
            if key::matches(k, &[&self.core.key_map.down]) {
                let gl = self.build_list(0);
                let len = self.filtered.len();
                self.core
                    .navigate(1, len, Some(&|idx| gl.line_for_item(idx)));
                return Cmd::none();
            }
            if key::matches(k, &[&self.core.key_map.enter]) {
                return self.handle_selection();
            }
            if key::matches(k, &[&self.refresh]) {
                let origin = self as *const Self as usize;
                return Cmd::msg(RefreshModelPickerMsg {
                    query: self.core.text_input.value().to_string(),
                    origin: Some(Box::new(origin)),
                });
            }
            return self.handle_input_change(&msg);
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        let (dialog_width, _, content_width) = self.core.dialog_size();
        self.core
            .text_input
            .set_width(content_width.max(0) as usize);

        let gl = self.build_list(content_width);
        self.core.update_scrollview_position();
        let len = gl.lines().len();
        self.core.scrollview.set_content(gl.into_lines(), len);

        let scrollable_content = if self.filtered.is_empty() {
            self.core
                .render_empty_state("No models found", content_width)
        } else {
            self.core.scrollview.view()
        };

        let mut builder = new_content(self.core.region_width(content_width));
        builder
            .add_title("Select Model")
            .add_space()
            .add_content(&self.core.text_input.view());

        let st = styles::current();
        if !self.err_msg.is_empty() {
            builder.add_content(&st.error_style.render(&format!("⚠ {}", self.err_msg)));
        }

        let details = self.render_details(content_width);
        let keys: Vec<String> = [
            "↑/↓",
            "navigate",
            "enter",
            "select",
            &self.refresh.help().key,
            &self.refresh.help().desc,
            "esc",
            "cancel",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        builder
            .add_separator()
            .add_content(&self.render_column_header(content_width))
            .add_content(&scrollable_content)
            .add_separator()
            .add_content(&details)
            .add_space()
            .add_help_keys(&keys);

        st.dialog_style
            .clone()
            .width(dialog_width.max(0) as usize)
            .render(&builder.build())
    }
}

impl Dialog for ModelPickerDialog {
    fn position(&mut self) -> (i32, i32) {
        self.core.position()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        Some(&mut self.core.scrollview)
    }
}

#[cfg(test)]
#[path = "model_picker_test.rs"]
mod model_picker_test;
