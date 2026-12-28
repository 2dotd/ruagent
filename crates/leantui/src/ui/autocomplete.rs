//! Port of `pkg/leantui/ui/autocomplete.go`: command, scoped-argument, and
//! file completion popups.

use ruagent_tui::components::completion::{filter_items, Item, MatchMode};

use super::commands::{filter_commands, filter_scoped_commands, Command};
use super::style::{st_accent, st_muted};
use super::text::{pad_right, truncate};

const AUTOCOMPLETE_MAX_ROWS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AutocompleteMode {
    #[default]
    Commands,
    Scoped,
    Files,
    Models,
}

/// `Autocomplete`: drives the command, scoped-argument, and file popups.
#[derive(Default)]
pub struct Autocomplete {
    base: Vec<Command>,
    all: Vec<Command>,
    files: Vec<Item>,
    models: Vec<Command>,
    matches: Vec<Command>,
    selected: usize,
    scope_prefix: String,
    mode: AutocompleteMode,
    pub active: bool,
}

impl Autocomplete {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_commands(&mut self, cmds: Vec<Command>) {
        self.base = cmds.clone();
        self.all = cmds;
        self.scope_prefix.clear();
    }

    pub fn set_models(&mut self, models: Vec<Command>) {
        self.models = models;
    }

    pub fn set_files(&mut self, files: Vec<Item>) {
        self.files = files;
    }

    /// `SetScopedCommands`: temporarily replaces the command list with
    /// completions for an argument-taking command. `prefix` excludes the
    /// leading slash and includes any desired separator, for example `"model "`.
    pub fn set_scoped_commands(&mut self, prefix: &str, cmds: Vec<Command>) {
        self.all = cmds;
        self.scope_prefix = prefix.to_string();
        self.mode = AutocompleteMode::Scoped;
        self.selected = 0;
    }

    /// `Sync`: recomputes the popup state from the current editor text.
    /// Returns `true` while the popup is showing.
    pub fn sync(&mut self, input: &str) -> bool {
        let prefix = format!("/{}", self.scope_prefix);
        let file_word = file_query(input);
        if !file_word.is_empty() {
            self.mode = AutocompleteMode::Files;
            let query = file_word.strip_prefix('@').unwrap_or(file_word);
            let items = filter_items(&self.files, query, MatchMode::Fuzzy);
            self.matches = items
                .into_iter()
                .map(|item| Command {
                    name: item.label,
                    desc: item.description,
                    value: item.value,
                    match_score: None,
                    kind: Default::default(),
                })
                .collect();
        } else if !self.scope_prefix.is_empty()
            && input.starts_with(&prefix)
            && !input.contains('\n')
        {
            self.mode = AutocompleteMode::Scoped;
            let query = input.strip_prefix(&prefix).unwrap_or("");
            self.matches = filter_scoped_commands(&self.all, query);
        } else if self.mode == AutocompleteMode::Models
            && input.starts_with('/')
            && input != "/"
            && !input.starts_with("/model ")
            && !input.contains('\n')
        {
            self.matches = filter_scoped_commands(&self.models, &input[1..]);
        } else if input.starts_with('/') && !input.contains('\n') {
            self.all = self.base.clone();
            self.scope_prefix.clear();
            self.mode = AutocompleteMode::Commands;
            let query = &input[1..];
            let (command, has_args) = match query.split_once(' ') {
                Some((cmd, _)) => (cmd, true),
                None => (query, false),
            };
            self.matches = filter_commands(&self.base, command);
            if self.matches.is_empty() && !self.models.is_empty() {
                self.mode = AutocompleteMode::Models;
                self.matches = filter_scoped_commands(&self.models, query);
            } else if has_args {
                self.deactivate();
                return false;
            }
        } else {
            self.deactivate();
            return false;
        }

        self.active = !self.matches.is_empty();
        if self.selected >= self.matches.len() {
            self.selected = self.matches.len().saturating_sub(1);
        }
        self.active
    }

    pub fn move_up(&mut self) {
        if !self.active {
            return;
        }
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if !self.active {
            return;
        }
        if self.selected + 1 < self.matches.len() {
            self.selected += 1;
        }
    }

    pub fn current(&self) -> Option<&Command> {
        if !self.active || self.selected >= self.matches.len() {
            return None;
        }
        Some(&self.matches[self.selected])
    }

    pub fn dismiss(&mut self) {
        self.deactivate();
        if !self.scope_prefix.is_empty() {
            self.all = self.base.clone();
            self.scope_prefix.clear();
        }
        self.mode = AutocompleteMode::Commands;
    }

    fn deactivate(&mut self) {
        self.mode = AutocompleteMode::Commands;
        self.active = false;
        self.matches.clear();
        self.selected = 0;
    }

    pub fn is_file_completion(&self) -> bool {
        self.mode == AutocompleteMode::Files
    }

    /// `Completion`: returns the editor text for a selected completion.
    pub fn completion(&self, cmd: &Command) -> String {
        let value = if cmd.value.is_empty() {
            &cmd.name
        } else {
            &cmd.value
        };
        if self.mode == AutocompleteMode::Models {
            return format!("/model {value}");
        }
        format!("/{}{value}", self.scope_prefix)
    }

    /// `Render`: returns the popup rows (top to bottom) for the given width.
    pub fn render(&self, width: usize) -> Vec<String> {
        if !self.active || self.matches.is_empty() {
            return Vec::new();
        }

        let start = if self.selected >= AUTOCOMPLETE_MAX_ROWS {
            self.selected - AUTOCOMPLETE_MAX_ROWS + 1
        } else {
            0
        };
        let end = (start + AUTOCOMPLETE_MAX_ROWS).min(self.matches.len());

        let scoped_trigger = format!("/{}", self.scope_prefix);
        let trigger = match self.mode {
            AutocompleteMode::Files => "@",
            AutocompleteMode::Models => "/model ",
            AutocompleteMode::Commands | AutocompleteMode::Scoped => &scoped_trigger,
        };

        let mut name_width = 0;
        for c in &self.matches {
            let w = trigger.len() + c.name.len();
            if w > name_width {
                name_width = w;
            }
        }
        name_width = name_width.min(24);

        let mut rows = Vec::with_capacity(end - start);
        for i in start..end {
            let c = &self.matches[i];
            let name = pad_right(&format!("{trigger}{}", c.name), name_width);
            let line = truncate(&format!(" {name}  {}", c.desc), width);
            if i == self.selected {
                rows.push(lipgloss_selected(&line, width));
            } else {
                rows.push(st_muted().render(&line));
            }
        }
        rows
    }
}

fn file_query(input: &str) -> &str {
    let start = input
        .rfind([' ', '\t', '\n'])
        .map(|i| i + 1)
        .unwrap_or(0);
    let word = &input[start..];
    if word.starts_with('@') {
        word
    } else {
        ""
    }
}

fn lipgloss_selected(line: &str, width: usize) -> String {
    let padded = pad_right(line, width);
    st_accent().bold(true).render(&padded)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::ui::commands::CommandKind;
    use crate::ui::editor::Editor;
    use crate::ui::text::display_width;

    fn test_commands() -> Vec<Command> {
        vec![
            Command::new("new", "Start a new session", "", CommandKind::Builtin),
            Command::new("help", "Show help", "", CommandKind::Builtin),
            Command::new("compact", "Compact", "", CommandKind::Builtin),
            Command::new("plan", "Switch to planner", "", CommandKind::Agent),
        ]
    }

    // Minimal modelpicker.Score equivalent for tests.
    fn model_score(name: &str, ref_id: &str, provider: &str, model: &str, query: &str) -> (i64, bool) {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return (0, true);
        }
        let haystack = format!("{name} {ref_id} {provider} {model}").to_lowercase();
        let tokens: Vec<&str> = q.split_whitespace().collect();
        if !tokens.iter().all(|t| haystack.contains(t)) {
            return (0, false);
        }
        let mut score = 100i64;
        if ref_id.to_lowercase().starts_with(&q) {
            score += 50;
        }
        (score, true)
    }

    fn model_cmd(name: &'static str, ref_id: &'static str, provider: &'static str, model: &'static str) -> Command {
        Command {
            name: ref_id.to_string(),
            desc: String::new(),
            value: String::new(),
            match_score: Some(Rc::new(move |q| model_score(name, ref_id, provider, model, q))),
            kind: CommandKind::Builtin,
        }
    }

    // TestAutocompleteActivation
    #[test]
    fn autocomplete_activation() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());

        assert!(a.sync("/ne"));
        let cur = a.current().expect("current");
        assert_eq!(cur.name, "new");

        assert!(!a.sync("hello"));
        assert!(!a.sync("/new x"));
        assert!(!a.sync("/zzzzz"));
    }

    // TestAutocompleteScopedCommands
    #[test]
    fn autocomplete_scoped_commands() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        a.set_scoped_commands(
            "model ",
            vec![
                model_cmd("GPT Five", "openai/gpt-5", "openai", "gpt-5"),
                model_cmd(
                    "Claude Sonnet",
                    "anthropic/claude-sonnet-4-6",
                    "anthropic",
                    "claude-sonnet-4-6",
                ),
            ],
        );

        assert!(a.sync("/model open"));
        let cmd = a.current().expect("current");
        assert_eq!(cmd.name, "openai/gpt-5");
        assert_eq!(a.completion(cmd), "/model openai/gpt-5");

        assert!(a.sync("/model five"));
        let cmd = a.current().expect("current");
        assert_eq!(cmd.name, "openai/gpt-5");

        a.dismiss();
        assert!(!a.sync("/model open"));
        assert!(a.sync("/ne"));
        let cmd = a.current().expect("current");
        assert_eq!(cmd.name, "new");
    }

    // TestAutocompleteNavigation
    #[test]
    fn autocomplete_navigation() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        assert!(a.sync("/"));

        let first = a.current().expect("first").name.clone();
        a.move_down();
        let second = a.current().expect("second").name.clone();
        assert_ne!(first, second);

        a.move_up();
        let back = a.current().expect("back").name.clone();
        assert_eq!(first, back);
    }

    // TestAutocompleteRenderWidth
    #[test]
    fn autocomplete_render_width() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        assert!(a.sync("/"));
        let rows = a.render(60);
        assert!(!rows.is_empty());
        for r in rows {
            assert!(display_width(&r) <= 60);
        }
    }

    // TestAutocompleteFiles
    #[test]
    fn autocomplete_files() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        a.set_files(vec![
            Item {
                label: "pkg/leantui/update.go".to_string(),
                value: "@pkg/leantui/update.go".to_string(),
                ..Default::default()
            },
            Item {
                label: "README.md".to_string(),
                value: "@README.md".to_string(),
                ..Default::default()
            },
        ]);

        assert!(a.sync("please inspect @plu"));
        assert!(a.is_file_completion());
        let file = a.current().expect("file");
        assert_eq!(file.name, "pkg/leantui/update.go");
        assert_eq!(file.value, "@pkg/leantui/update.go");

        assert!(!a.sync("email@example.com"));
        assert!(!a.sync("done @pkg/leantui/update.go now"));
    }

    // TestEditorReplaceCurrentWord
    #[test]
    fn editor_replace_current_word() {
        let mut e = Editor::new("");
        e.set_text("inspect @pkg/old.go please");
        for _ in 0.." please".len() {
            e.move_left();
        }

        e.replace_current_word("@pkg/new.go ");
        assert_eq!(e.text(), "inspect @pkg/new.go  please");
    }

    // TestAutocompleteBuiltinsBeforeAgent
    #[test]
    fn autocomplete_builtins_before_agent() {
        let matches = filter_commands(&test_commands(), "");
        let last = matches.last().expect("last");
        assert_eq!(last.name, "plan");
        assert_eq!(last.kind, CommandKind::Agent);
    }

    // TestAutocompleteModelFallback
    #[test]
    fn autocomplete_model_fallback() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        a.set_models(vec![model_cmd("GPT Five", "openai/gpt-5", "openai", "gpt-5")]);

        for query in ["/gpt", "/openai", "/five"] {
            assert!(a.sync(query));
            let cmd = a.current().expect("current");
            assert_eq!(cmd.name, "openai/gpt-5");
            assert_eq!(a.completion(cmd), "/model openai/gpt-5");
            assert!(a.render(80)[0].contains("/model openai/gpt-5"));
        }

        assert!(a.sync("/"));
        assert!(a.sync("/ne"));
        let cmd = a.current().expect("current");
        assert_eq!(cmd.name, "new");
        assert_eq!(a.completion(cmd), "/new");

        assert!(!a.sync("/zzzzz"));
        assert!(!a.sync("hello"));
    }

    // TestAutocompleteCommandsAfterLeavingScope
    #[test]
    fn autocomplete_commands_after_leaving_scope() {
        let mut a = Autocomplete::new();
        a.set_commands(test_commands());
        a.set_scoped_commands(
            "model ",
            vec![Command::new("openai/gpt-5", "", "", CommandKind::Builtin)],
        );
        assert!(a.sync("/model "));

        assert!(a.sync("/ne"));
        let cmd = a.current().expect("current");
        assert_eq!(a.completion(cmd), "/new");
    }

    // TestAutocompleteModelSelectionWithSpaces
    #[test]
    fn autocomplete_model_selection_with_spaces() {
        for pasted in [false, true] {
            let mut a = Autocomplete::new();
            a.set_commands(test_commands());
            a.set_models(vec![model_cmd("Astra", "openai/astra", "openai", "astra")]);
            if !pasted {
                assert!(a.sync("/openai"));
                assert!(a.sync("/openai "));
            }
            assert!(a.sync("/openai astra"));
            let cmd = a.current().expect("current");
            assert_eq!(a.completion(cmd), "/model openai/astra");

            assert!(!a.sync("/openai nonexistent"));
            assert!(a.sync("/openai astra"));
            a.sync("/ne");
            assert_eq!(a.mode, AutocompleteMode::Models);
            assert!(a.sync("/"));
            assert!(a.sync("/ne"));
            let cmd = a.current().expect("current");
            assert_eq!(a.completion(cmd), "/new");
        }
    }
}
