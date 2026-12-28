//! Port of `docker-agent/pkg/tui/components/completion/completion.go`:
//! popup completion manager with fuzzy/prefix filtering, pinned/disabled
//! items, async session loading, and circular keyboard navigation.

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};

use ruagent_support::fuzzy::{
    fzfalgo::{fuzzy_match_v1, Tables},
    fzfutil::to_chars,
};
use tokio_util::sync::CancellationToken;

use crate::bubbles::key::{self, Binding};
use crate::core::{cmd_handler, layout};
use crate::lipgloss::{self, Layer, Position};
use crate::styles::{self, APP_PADDING};
use crate::tea::{self, Cmd, KeyPressMsg, Msg, WindowSizeMsg};

const MAX_ITEMS: usize = 10;

/// MatchMode defines how completion items are filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    /// Uses fuzzy matching (matches anywhere in label).
    #[default]
    Fuzzy,
    /// Requires the query to match the start of the label (or slash-trimmed value).
    MatchPrefix,
}

pub type ExecuteFn = Arc<dyn Fn() -> Cmd + Send + Sync>;

#[derive(Clone, Default)]
pub struct Item {
    pub label: String,
    pub description: String,
    pub value: String,
    pub execute: Option<ExecuteFn>,
    /// Pinned items always appear at the top, in original order.
    pub pinned: bool,
    /// Disabled marks an item that is shown for context but cannot be
    /// submitted (Enter/Tab are a no-op on it and it never drives the
    /// ghost-suggestion preview; cursor movement over it is still allowed).
    pub disabled: bool,
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Item")
            .field("label", &self.label)
            .field("description", &self.description)
            .field("value", &self.value)
            .field("execute", &self.execute.is_some())
            .field("pinned", &self.pinned)
            .field("disabled", &self.disabled)
            .finish()
    }
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.description == other.description
            && self.value == other.value
            && self.pinned == other.pinned
            && self.disabled == other.disabled
    }
}

pub type LoadFn = Arc<dyn Fn(CancellationToken, bool) -> Option<Vec<Item>> + Send + Sync>;

#[derive(Default)]
struct SessionInner {
    query: String,
    preview: String,
    load: Option<LoadFn>,
    cancel: Option<CancellationToken>,
    closed: bool,
}

/// Session belongs to one popup, even when editors share a completion manager.
#[derive(Clone, Default)]
pub struct Session {
    inner: Arc<Mutex<SessionInner>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.inner.lock().unwrap();
        f.debug_struct("Session")
            .field("query", &st.query)
            .field("preview", &st.preview)
            .field("closed", &st.closed)
            .finish()
    }
}

impl Session {
    pub fn new(load: Option<LoadFn>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SessionInner {
                load,
                ..Default::default()
            })),
        }
    }

    /// Remembers input typed before the open command reaches the manager.
    pub fn query(&self, text: impl Into<String>) -> QueryMsg {
        let text = text.into();
        self.inner.lock().unwrap().query = text.clone();
        QueryMsg {
            session: Some(self.clone()),
            query: text,
        }
    }

    pub fn closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    /// Invalidates queued results as soon as the editor dismisses the popup.
    pub fn close(&self) {
        let cancel = {
            let mut st = self.inner.lock().unwrap();
            st.closed = true;
            st.cancel.take()
        };
        if let Some(token) = cancel {
            token.cancel();
        }
    }

    fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.inner, &b.inner)
    }
}

fn opt_session_eq(a: Option<&Session>, b: Option<&Session>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Session::ptr_eq(x, y),
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedMsg {
    pub session: Session,
    pub full: bool,
    pub items: Option<Vec<Item>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenMsg {
    pub session: Option<Session>,
    pub items: Vec<Item>,
    pub match_mode: MatchMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenedMsg;

#[derive(Debug, Clone, Default)]
pub struct CloseMsg {
    pub session: Option<Session>,
}

#[derive(Debug, Clone, Default)]
pub struct ClosedMsg {
    pub session: Option<Session>,
}

#[derive(Debug, Clone, Default)]
pub struct QueryMsg {
    pub session: Option<Session>,
    pub query: String,
}

#[derive(Clone, Default)]
pub struct SelectedMsg {
    pub session: Option<Session>,
    pub value: String,
    pub execute: Option<ExecuteFn>,
    pub auto_submit: bool,
}

impl std::fmt::Debug for SelectedMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectedMsg")
            .field("session", &self.session)
            .field("value", &self.value)
            .field("execute", &self.execute.is_some())
            .field("auto_submit", &self.auto_submit)
            .finish()
    }
}

/// Sent when the selected item changes (for preview in editor).
#[derive(Debug, Clone, Default)]
pub struct SelectionChangedMsg {
    pub query: String,
    pub session: Option<Session>,
    pub value: String,
}

impl SelectionChangedMsg {
    /// Rejects previews overtaken by typing, navigation or a scan result.
    pub fn current(&self, s: Option<&Session>) -> bool {
        if !opt_session_eq(self.session.as_ref(), s) {
            return false;
        }
        match s {
            None => true,
            Some(sess) => {
                let st = sess.inner.lock().unwrap();
                !st.closed && st.query == self.query && st.preview == self.value
            }
        }
    }
}

/// Appends items to the current completion list without closing the popup.
#[derive(Debug, Clone, Default)]
pub struct AppendItemsMsg {
    pub items: Vec<Item>,
}

/// Replaces non-pinned items in the completion list while preserving pinned items.
#[derive(Debug, Clone, Default)]
pub struct ReplaceItemsMsg {
    pub items: Vec<Item>,
}

/// Sets the loading state for the completion popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SetLoadingMsg {
    pub loading: bool,
}

struct MatchResult {
    item: Item,
    score: i32,
}

#[derive(Debug, Clone)]
struct CompletionKeyMap {
    up: Binding,
    down: Binding,
    enter: Binding,
    tab: Binding,
    escape: Binding,
}

impl Default for CompletionKeyMap {
    fn default() -> Self {
        Self {
            up: Binding::new().with_keys(&["up"]).with_help("↑", "up"),
            down: Binding::new().with_keys(&["down"]).with_help("↓", "down"),
            enter: Binding::new()
                .with_keys(&["enter"])
                .with_help("enter", "select"),
            tab: Binding::new()
                .with_keys(&["tab"])
                .with_help("tab", "autocomplete"),
            escape: Binding::new()
                .with_keys(&["esc"])
                .with_help("esc", "cancel"),
        }
    }
}

/// Completion popup manager contract (`completion.Manager`).
pub trait Manager: layout::Model {
    fn get_layers(&self) -> Vec<Layer>;
    fn handle_key(&mut self, msg: &KeyPressMsg, send: &dyn Fn(Msg) -> Cmd) -> Cmd;
    fn open(&self) -> bool;
    /// Sets the height from the bottom of the screen where the editor ends.
    fn set_editor_bottom(&mut self, height: usize);
    fn set_anchor(&mut self, x: usize, width: usize, bottom: usize);
}

/// Item completion component managing completion state and UI.
pub struct CompletionManager {
    key_map: CompletionKeyMap,
    pub(crate) width: usize,
    pub(crate) height: usize,
    anchor_x: usize,
    anchor_width: usize,
    editor_bottom: usize,
    pub(crate) items: Vec<Item>,
    pub(crate) filtered_items: Vec<Item>,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) scroll_offset: usize,
    pub(crate) visible: bool,
    match_mode: MatchMode,
    session: Option<Session>,
    full: bool,
    pub(crate) loading: bool,
}

impl Default for CompletionManager {
    fn default() -> Self {
        Self::new()
    }
}

pub fn new() -> CompletionManager {
    CompletionManager::new()
}

impl CompletionManager {
    pub fn new() -> Self {
        Self {
            key_map: CompletionKeyMap::default(),
            width: 0,
            height: 0,
            anchor_x: 0,
            anchor_width: 0,
            editor_bottom: 0,
            items: Vec::new(),
            filtered_items: Vec::new(),
            query: String::new(),
            selected: 0,
            scroll_offset: 0,
            visible: false,
            match_mode: MatchMode::Fuzzy,
            session: None,
            full: false,
            loading: false,
        }
    }

    pub fn open(&self) -> bool {
        self.visible && !self.session.as_ref().is_some_and(Session::closed)
    }

    fn close(&mut self) {
        if let Some(s) = self.session.take() {
            s.close();
        }
        self.loading = false;
        self.visible = false;
    }

    fn start_load(&mut self, full: bool) -> Cmd {
        let Some(sess) = self.session.clone() else {
            return Cmd::none();
        };
        let load = {
            let mut st = sess.inner.lock().unwrap();
            if st.closed {
                return Cmd::none();
            }
            let Some(load) = st.load.clone() else {
                return Cmd::none();
            };
            if let Some(prev) = st.cancel.take() {
                prev.cancel();
            }
            let token = CancellationToken::new();
            st.cancel = Some(token.clone());
            (load, token)
        };
        self.loading = true;
        self.full = full;
        let (load_fn, token) = load;
        Cmd::from_fn(move || {
            let items = load_fn(token, full);
            Some(tea::msg(LoadedMsg {
                session: sess,
                full,
                items,
            }))
        })
    }

    fn notify_selection_changed(&self) -> Cmd {
        cmd_handler(self.selection())
    }

    pub(crate) fn selection(&self) -> SelectionChangedMsg {
        let mut msg = SelectionChangedMsg {
            session: self.session.clone(),
            query: self.query.clone(),
            value: String::new(),
        };
        if let Some(item) = self.filtered_items.get(self.selected) {
            if !item.disabled {
                msg.value = item.value.clone();
            }
        }
        if let Some(sess) = &self.session {
            sess.inner.lock().unwrap().preview = msg.value.clone();
        }
        msg
    }

    fn items_updated(&mut self) -> Cmd {
        self.filter_items();
        if !self.filtered_items.is_empty() {
            self.visible = true;
        }
        self.notify_selection_changed()
    }

    fn filter_items(&mut self) {
        if let Some(sess) = &self.session {
            self.query = sess.inner.lock().unwrap().query.clone();
        }
        let query = &self.query;
        self.filtered_items = filter_items(&self.items, query, self.match_mode);

        if query.is_empty() {
            if self.selected >= self.filtered_items.len() {
                self.selected = self.filtered_items.len().saturating_sub(1);
            }
            return;
        }

        if self.selected >= self.filtered_items.len() {
            self.selected = self.filtered_items.len().saturating_sub(1);
        }

        if self.selected < self.scroll_offset {
            self.scroll_offset = self.selected;
        } else if self.selected >= self.scroll_offset + MAX_ITEMS {
            self.scroll_offset = (self.selected + 1).saturating_sub(MAX_ITEMS);
        }
    }

    fn label_column_width(&self) -> usize {
        self.items
            .iter()
            .map(|item| lipgloss::width(&item.label))
            .max()
            .unwrap_or(0)
    }

    pub fn get_layers(&self) -> Vec<Layer> {
        if !self.open() {
            return Vec::new();
        }

        let mut view = self.render_view();
        let view_height = lipgloss::height(&view);

        let editor_height = if self.editor_bottom != 0 {
            self.editor_bottom
        } else {
            4
        };
        let y_pos = self.height.saturating_sub(view_height + editor_height);
        let x = if self.anchor_width == 0 {
            APP_PADDING
        } else {
            self.anchor_x
        };
        let available = self.width.saturating_sub(x);
        if available > 0 {
            let max_w = if self.anchor_width != 0 {
                available.min(self.anchor_width)
            } else {
                available
            };
            view = lipgloss::new_style().max_width(max_w).render(&view);
        }

        vec![lipgloss::new_layer(view).x(x as i32).y(y_pos as i32)]
    }

    pub fn handle_key(&mut self, msg: &KeyPressMsg, send: &dyn Fn(Msg) -> Cmd) -> Cmd {
        if !self.open() {
            return Cmd::none();
        }
        let session = self.session.clone();
        if let Some(sess) = &session {
            if self.query != sess.inner.lock().unwrap().query {
                self.filter_items();
            }
        }

        if key::matches(msg, &[&self.key_map.up]) {
            if self.selected > 0 {
                self.selected -= 1;
            } else if !self.filtered_items.is_empty() {
                self.selected = self.filtered_items.len() - 1;
            }
            if self.selected < self.scroll_offset {
                self.scroll_offset = self.selected;
            }
            if self.selected >= self.scroll_offset + MAX_ITEMS {
                self.scroll_offset = (self.selected + 1).saturating_sub(MAX_ITEMS);
            }
            return send(tea::msg(self.selection()));
        }

        if key::matches(msg, &[&self.key_map.down]) {
            if self.selected + 1 < self.filtered_items.len() {
                self.selected += 1;
            } else if !self.filtered_items.is_empty() {
                self.selected = 0;
                self.scroll_offset = 0;
            }
            if self.selected >= self.scroll_offset + MAX_ITEMS {
                self.scroll_offset = (self.selected + 1).saturating_sub(MAX_ITEMS);
            }
            return send(tea::msg(self.selection()));
        }

        if key::matches(msg, &[&self.key_map.enter, &self.key_map.tab]) {
            let Some(item) = self.filtered_items.get(self.selected).cloned() else {
                self.close();
                return send(tea::msg(ClosedMsg { session }));
            };
            if item.disabled {
                return Cmd::none();
            }
            let auto_submit = key::matches(msg, &[&self.key_map.enter]);
            self.close();
            return tea::sequence(vec![
                send(tea::msg(SelectedMsg {
                    session: session.clone(),
                    value: item.value,
                    execute: item.execute,
                    auto_submit,
                })),
                send(tea::msg(ClosedMsg { session })),
            ]);
        }

        if key::matches(msg, &[&self.key_map.escape]) {
            self.close();
            return send(tea::msg(ClosedMsg { session }));
        }

        Cmd::none()
    }
}

impl layout::Sizeable for CompletionManager {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.width = width;
        self.height = height;
        Cmd::none()
    }
}

impl layout::Model for CompletionManager {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        if let Some(m) = msg.downcast_ref::<WindowSizeMsg>() {
            self.width = m.width;
            self.height = m.height;
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<QueryMsg>() {
            if let Some(s) = &m.session {
                let is_current = self
                    .session
                    .as_ref()
                    .is_some_and(|cur| Session::ptr_eq(s, cur));
                let st = s.inner.lock().unwrap();
                if !is_current || st.closed || m.query != st.query {
                    return Cmd::none();
                }
            }
            self.query = m.query.clone();
            if let Some(sess) = &self.session {
                sess.inner.lock().unwrap().query = m.query.clone();
            }
            self.filter_items();
            let cmd = self.notify_selection_changed();
            if !m.query.is_empty() && self.session.is_some() && !self.full {
                return tea::batch(vec![cmd, self.start_load(true)]);
            }
            return cmd;
        }
        if let Some(m) = msg.downcast_ref::<OpenMsg>() {
            if m.session.as_ref().is_some_and(Session::closed) {
                return Cmd::none();
            }
            self.close();
            self.session = m.session.clone();
            self.items = m.items.clone();
            self.match_mode = m.match_mode;
            self.selected = 0;
            self.scroll_offset = 0;
            self.query.clear();
            self.filter_items();
            self.visible = !self.items.is_empty();
            let load = self.start_load(!self.query.is_empty());
            if !self.open() {
                return load;
            }
            return tea::batch(vec![
                load,
                cmd_handler(OpenedMsg),
                self.notify_selection_changed(),
            ]);
        }
        if let Some(m) = msg.downcast_ref::<CloseMsg>() {
            if m.session.is_none() || opt_session_eq(m.session.as_ref(), self.session.as_ref()) {
                self.close();
            }
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<LoadedMsg>() {
            let is_current = self
                .session
                .as_ref()
                .is_some_and(|cur| Session::ptr_eq(&m.session, cur));
            if !is_current || m.session.closed() || m.full != self.full {
                return Cmd::none();
            }
            self.loading = false;
            let Some(items) = m.items.clone() else {
                return Cmd::none();
            };
            if m.full {
                return self.update(tea::msg(ReplaceItemsMsg { items }));
            }
            return self.update(tea::msg(AppendItemsMsg { items }));
        }
        if let Some(m) = msg.downcast_ref::<SetLoadingMsg>() {
            self.loading = m.loading;
            return Cmd::none();
        }
        if let Some(m) = msg.downcast_ref::<AppendItemsMsg>() {
            self.items.extend(m.items.iter().cloned());
            return self.items_updated();
        }
        if let Some(m) = msg.downcast_ref::<ReplaceItemsMsg>() {
            let mut pinned: Vec<Item> = self.items.iter().filter(|i| i.pinned).cloned().collect();
            pinned.extend(m.items.iter().cloned());
            self.items = pinned;
            return self.items_updated();
        }
        if let Some(m) = msg.downcast_ref::<KeyPressMsg>() {
            return self.handle_key(m, &|msg| Cmd::from_fn(move || Some(msg)));
        }
        Cmd::none()
    }

    fn view(&mut self) -> String {
        self.render_view()
    }
}

impl CompletionManager {
    /// Renders the popup view without requiring `&mut self`.
    pub fn render_view(&self) -> String {
        if !self.open() {
            return String::new();
        }

        let st = styles::current();
        let mut lines = Vec::new();

        if self.filtered_items.is_empty() {
            if self.loading {
                lines.push(st.completion_no_results_style.render("Loading…"));
            } else {
                lines.push(st.completion_no_results_style.render("No results"));
            }
        } else {
            let visible_start = self.scroll_offset;
            let visible_end = (self.scroll_offset + MAX_ITEMS).min(self.filtered_items.len());
            let max_label_len = self.label_column_width();

            for i in visible_start..visible_end {
                let item = &self.filtered_items[i];
                let is_selected = i == self.selected;

                let (item_style, desc_style) = match (item.disabled, is_selected) {
                    (true, true) => (
                        &st.completion_disabled_selected_style,
                        &st.completion_disabled_desc_style,
                    ),
                    (true, false) => (
                        &st.completion_disabled_style,
                        &st.completion_disabled_desc_style,
                    ),
                    (false, true) => (
                        &st.completion_selected_style,
                        &st.completion_selected_desc_style,
                    ),
                    (false, false) => (&st.completion_normal_style, &st.completion_desc_style),
                };

                let pad_spaces = (max_label_len + 1).saturating_sub(lipgloss::width(&item.label));
                let padded_label = format!("{}{}", item.label, " ".repeat(pad_spaces));
                let mut line = item_style.render(&padded_label);
                if !item.description.is_empty() {
                    let rendered_desc = desc_style.render(&item.description);
                    line = lipgloss::join_horizontal(
                        Position::TOP,
                        &[&line, " ", &rendered_desc],
                    );
                }
                let anchor_w = if self.anchor_width != 0 {
                    self.anchor_width
                } else {
                    self.width
                };
                let target_w = self.width.min(anchor_w).saturating_sub(6);
                let line_w = lipgloss::width(&line);
                if target_w > line_w {
                    line.push_str(&item_style.render(&" ".repeat(target_w - line_w)));
                }
                lines.push(line);
            }
        }

        let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let content = lipgloss::join_vertical(Position::Left, &line_refs);
        st.completion_box_style.render(&content)
    }
}

impl Manager for CompletionManager {
    fn get_layers(&self) -> Vec<Layer> {
        CompletionManager::get_layers(self)
    }

    fn handle_key(&mut self, msg: &KeyPressMsg, send: &dyn Fn(Msg) -> Cmd) -> Cmd {
        CompletionManager::handle_key(self, msg, send)
    }

    fn open(&self) -> bool {
        CompletionManager::open(self)
    }

    fn set_editor_bottom(&mut self, height: usize) {
        self.editor_bottom = height;
    }

    fn set_anchor(&mut self, x: usize, width: usize, bottom: usize) {
        self.anchor_x = x;
        self.anchor_width = width;
        self.editor_bottom = bottom;
    }
}

/// Filters and ranks completion items using the same matching logic as the popup manager.
pub fn filter_items(items: &[Item], query: &str, match_mode: MatchMode) -> Vec<Item> {
    if query.is_empty() {
        return items.to_vec();
    }

    let mut filtered: Vec<Item> = items.iter().filter(|i| i.pinned).cloned().collect();

    let lower_query = query.to_lowercase();
    let pattern: Vec<u32> = lower_query.chars().map(|c| c as u32).collect();
    let tables = Tables::init("default").expect("default fzf tables");
    let mut matches: Vec<MatchResult> = Vec::new();

    for item in items {
        if item.pinned {
            continue;
        }
        let mut matched = false;
        let mut score = 0;

        match match_mode {
            MatchMode::MatchPrefix => {
                let label_lower = item.label.to_lowercase();
                let value_lower = item
                    .value
                    .strip_prefix('/')
                    .unwrap_or(&item.value)
                    .to_lowercase();
                if label_lower.starts_with(&lower_query) || value_lower.starts_with(&lower_query) {
                    matched = true;
                    score = 1000_i32 - item.label.len() as i32;
                }
            }
            MatchMode::Fuzzy => {
                let chars = to_chars(item.label.as_bytes());
                let (result, _) =
                    fuzzy_match_v1(&tables, false, false, true, &chars, &pattern, true);
                if result.start >= 0 {
                    matched = true;
                    score = result.score;
                }
            }
        }

        if matched {
            matches.push(MatchResult {
                item: item.clone(),
                score,
            });
        }
    }

    matches.sort_by_key(|b| std::cmp::Reverse(b.score));
    filtered.extend(matches.into_iter().map(|m| m.item));
    filtered
}
