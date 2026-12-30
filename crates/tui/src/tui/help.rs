//! Port of `docker-agent/pkg/tui/help.go`: the contextual Help overlay lists
//! only shortcuts that reach the layer under it, in input-route order.

use crate::bubbles::key::Binding;
use crate::components::editor::Editor as _;
use crate::components::tabbar::KeyMap as TabKeyMap;
use crate::core::cmd_handler;
use crate::core::get_keys;
use crate::core::KeyMap;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{context_help, is_help_dialog, new_help_dialog, HelpSection};
use crate::internal::editorname;
use crate::page::chat;
use crate::tea::Cmd;

use super::model::{AppModel, FocusedPanel};

/// Go `shortcut`.
fn shortcut(desc: &str, keys: &[&str]) -> Binding {
    Binding::new().with_keys(keys).with_help("", desc)
}

/// Go `describe`: keeps the configured keys, changes only the Help text.
fn describe(mut b: Binding, text: &str) -> Binding {
    b.set_help("", text);
    b
}

/// Go `helpBindings`: removes keys consumed earlier in the input route
/// without hiding aliases that still work.
fn help_bindings(bindings: &[Binding], earlier: &[Binding]) -> Vec<Binding> {
    let mut result = Vec::new();
    for b in bindings {
        if !b.enabled() {
            continue;
        }
        let keys: Vec<String> = b
            .keys()
            .iter()
            .filter(|k| {
                !earlier
                    .iter()
                    .any(|e| e.enabled() && e.keys().iter().any(|ek| ek == *k))
            })
            .cloned()
            .collect();
        if !keys.is_empty() {
            let mut b = b.clone();
            b.set_keys(&keys);
            result.push(b);
        }
    }
    result
}

fn concat(parts: &[&[Binding]]) -> Vec<Binding> {
    parts.iter().flat_map(|p| p.iter().cloned()).collect()
}

/// The `bubbles/textarea` default bindings Help reports.
struct TextareaKeys {
    paste: Binding,
    delete_character_backward: Binding,
    delete_word_backward: Binding,
}

fn textarea_keys() -> TextareaKeys {
    TextareaKeys {
        paste: Binding::new()
            .with_keys(&["ctrl+v"])
            .with_help("ctrl+v", "paste"),
        delete_character_backward: Binding::new()
            .with_keys(&["backspace", "ctrl+h"])
            .with_help("backspace", "delete character backward"),
        delete_word_backward: Binding::new()
            .with_keys(&["alt+backspace", "ctrl+w"])
            .with_help("alt+backspace", "delete word backward"),
    }
}

/// Go `composerHelp`.
fn composer_help(keys: &KeyMap, enhanced: bool, earlier: &[Binding]) -> Vec<Binding> {
    let mut newline_keys: Vec<String> = keys.editor_newline.keys().to_vec();
    if enhanced && !newline_keys.iter().any(|k| k == "shift+enter") {
        newline_keys.insert(0, "shift+enter".into());
    }
    let input = textarea_keys();
    let follow_up = shortcut("Queue an end-of-turn follow-up", &["alt+enter"]);
    let before_follow = concat(&[
        earlier,
        &[input.paste.clone(), input.delete_character_backward.clone()],
    ]);
    let mut composer = help_bindings(std::slice::from_ref(&follow_up), &before_follow);
    let before_send = concat(&[&before_follow, &[follow_up]]);
    composer.extend(help_bindings(
        std::slice::from_ref(&keys.editor_send),
        &before_send,
    ));
    let newline_refs: Vec<&str> = newline_keys.iter().map(String::as_str).collect();
    composer.extend(help_bindings(
        &[shortcut("Insert newline", &newline_refs)],
        &concat(&[&before_send, std::slice::from_ref(&keys.editor_send)]),
    ));
    let other = [
        shortcut(
            "Browse input history before typing; otherwise move the cursor",
            &["up", "down"],
        ),
        input.delete_word_backward,
    ];
    composer.extend(help_bindings(
        &other,
        &concat(&[
            &before_send,
            &[keys.editor_send.clone(), keys.editor_newline.clone()],
        ]),
    ));
    composer
}

impl AppModel {
    /// Go `openHelp`.
    pub(crate) fn open_help(&mut self) -> Cmd {
        if self.dialog_mgr.has_dialog_mut(&mut |d| is_help_dialog(d)) {
            return Cmd::none();
        }
        cmd_handler(OpenDialogMsg {
            model: new_help_dialog(self.help_sections()),
            originating_event: None,
        })
    }

    /// Go `helpSections`.
    pub(crate) fn help_sections(&mut self) -> Vec<HelpSection> {
        let keys = get_keys();
        let mut quit = describe(keys.quit.clone(), "Exit TUI");
        if self.lean_mode {
            return vec![HelpSection {
                title: "Application".into(),
                note: String::new(),
                bindings: vec![quit],
            }];
        }
        let focused = self.focused_panel;
        let modal = self.dialog_mgr.open();
        let completing = !modal && self.completions.open();
        let (history, editor_empty, page_bindings, inline_editing, title_editing) = {
            let Some(tab) = self.tabs.get(&self.active_tab_id) else {
                return Vec::new();
            };
            (
                tab.editor.is_history_search_active(),
                tab.editor.value().trim().is_empty(),
                tab.chat_page.bindings(),
                tab.chat_page.is_inline_editing(),
                chat::is_title_editing(tab.chat_page.as_ref()),
            )
        };
        let mut sections = Vec::new();
        let tab_keys = TabKeyMap::default();
        let mut tab_bindings = vec![
            tab_keys.new_tab.clone(),
            tab_keys.prev_tab.clone(),
            tab_keys.next_tab.clone(),
        ];
        let close_tab = self.tab_bar.can_close_tab_with_key()
            && (focused != FocusedPanel::Editor || self.dialog_mgr.top_is_background());
        if close_tab {
            tab_bindings.push(tab_keys.close_tab.clone());
        }
        let precedence = vec![keys.quit.clone()];
        let global = vec![
            keys.suspend.clone(),
            keys.commands.clone(),
            keys.toggle_yolo.clone(),
            keys.toggle_hide_tool_results.clone(),
            keys.cycle_agent.clone(),
            keys.model_picker.clone(),
            keys.clear_queue.clone(),
        ];
        let focus = describe(
            keys.switch_focus.clone(),
            "Switch focus, unless completing an argument or accepting a suggestion",
        );
        let external = describe(
            keys.edit_external.clone(),
            &format!(
                "Edit draft in {}",
                editorname::from_env(
                    &std::env::var("VISUAL").unwrap_or_default(),
                    &std::env::var("EDITOR").unwrap_or_default()
                )
            ),
        );
        let thinking = shortcut("Cycle thinking level (when supported)", &["shift+tab"]);
        let interrupt = shortcut("Interrupt response or clear selection", &["esc"]);
        let agent = shortcut(
            "Switch directly to an agent by number",
            &[
                "ctrl+1", "ctrl+2", "ctrl+3", "ctrl+4", "ctrl+5", "ctrl+6", "ctrl+7", "ctrl+8",
                "ctrl+9",
            ],
        );
        let mut help = keys.help.clone();
        let command_palette = describe(keys.commands.clone(), "Open command palette");
        let mut before_tabs = precedence.clone();
        if close_tab && !history {
            before_tabs.push(tab_keys.close_tab.clone());
        }
        let mut before_tour = concat(&[&before_tabs, &global]);
        before_tour.push(keys.help.clone());
        let mut chat_precedence = before_tour.clone();
        if self.tour.is_active() {
            let mut tour_keys = vec![shortcut("Quit the getting-started tour", &["esc"])];
            if focused == FocusedPanel::Editor && editor_empty {
                tour_keys.push(shortcut("Advance the tour", &["enter"]));
            }
            if !modal && !completing && !history {
                sections.push(HelpSection {
                    title: "Tour".into(),
                    note: String::new(),
                    bindings: help_bindings(&tour_keys, &chat_precedence),
                });
            }
            chat_precedence.extend(tour_keys);
        }

        // Context always describes the layer under Help, not Help itself.
        let before_panel = concat(&[
            &chat_precedence,
            &[
                external.clone(),
                keys.history_search.clone(),
                keys.toggle_sidebar.clone(),
                thinking.clone(),
                focus.clone(),
                agent.clone(),
            ],
        ]);
        let mut composer =
            composer_help(&keys, self.keyboard_enhancements_supported, &before_panel);
        composer.extend(help_bindings(
            &[external, keys.history_search.clone()],
            &chat_precedence,
        ));
        composer.extend(help_bindings(
            &[describe(keys.clear_queue.clone(), "Clear queued messages")],
            &before_tabs,
        ));
        let mut transcript = if inline_editing {
            Vec::new()
        } else {
            page_bindings.clone()
        };
        transcript.extend([
            shortcut("Scroll by a page", &["pgup", "pgdown"]),
            shortcut("Jump to top or bottom", &["home", "end"]),
            shortcut("Restore queued messages to composer", &["alt+up"]),
        ]);
        let mut transcript = help_bindings(&transcript, &before_panel);
        transcript.extend(help_bindings(
            &[describe(
                keys.toggle_hide_tool_results.clone(),
                "Show or hide tool results",
            )],
            &precedence,
        ));
        if !title_editing && !inline_editing {
            transcript.extend(help_bindings(&[interrupt], &chat_precedence));
        }

        let context = if modal {
            let mut ctx = self
                .dialog_mgr
                .top_dialog()
                .map(context_help)
                .unwrap_or(HelpSection {
                    title: String::new(),
                    note: String::new(),
                    bindings: Vec::new(),
                });
            let modal_help = shortcut("Open help over a dialog", &["f1"]);
            ctx.bindings = help_bindings(
                &ctx.bindings,
                &concat(&[&precedence, std::slice::from_ref(&modal_help)]),
            );
            if self.dialog_mgr.top_is_exit_confirmation() {
                quit.set_help("", "Confirm exit");
            }
            help = modal_help;
            ctx
        } else if completing {
            let popup = [
                shortcut("Move through candidates", &["up", "down"]),
                shortcut("Select and submit", &["enter"]),
                shortcut("Complete without submitting", &["tab"]),
                shortcut("Dismiss completion", &["esc"]),
            ];
            HelpSection {
                title: "Completion popup".into(),
                note: "Keep typing to filter candidates.".into(),
                bindings: help_bindings(
                    &popup,
                    &concat(&[&precedence, std::slice::from_ref(&keys.help)]),
                ),
            }
        } else if history && focused == FocusedPanel::Editor {
            HelpSection {
                title: "History search".into(),
                note: String::new(),
                bindings: help_bindings(
                    &[
                        shortcut("Browse matches", &["up", "down", "ctrl+p", "ctrl+n"]),
                        shortcut("Use matching draft", &["enter"]),
                        shortcut("Cancel search", &["esc", "ctrl+g"]),
                    ],
                    &before_tour,
                ),
            }
        } else if focused == FocusedPanel::Content && title_editing {
            HelpSection {
                title: "Session title".into(),
                note: String::new(),
                bindings: help_bindings(
                    &[
                        shortcut("Save title", &["enter"]),
                        shortcut("Cancel edit", &["esc"]),
                    ],
                    &before_panel,
                ),
            }
        } else if focused == FocusedPanel::Content && inline_editing {
            HelpSection {
                title: "Inline message editing".into(),
                note: String::new(),
                bindings: help_bindings(&page_bindings, &before_panel),
            }
        } else if focused == FocusedPanel::Content {
            HelpSection {
                title: "Transcript".into(),
                note: String::new(),
                bindings: transcript.clone(),
            }
        } else if focused == FocusedPanel::Attachments {
            HelpSection {
                title: "Attachments".into(),
                note: String::new(),
                bindings: help_bindings(
                    &[
                        describe(keys.editor_send.clone(), "Expand or collapse attachments"),
                        shortcut("Return to the composer", &["esc"]),
                    ],
                    &before_panel,
                ),
            }
        } else {
            HelpSection {
                title: "Composer".into(),
                note: String::new(),
                bindings: composer.clone(),
            }
        };

        let mut app_keys = help_bindings(&[quit], &precedence[1..]);
        app_keys.extend(help_bindings(&[help], &precedence));
        if !modal && !completing {
            app_keys.extend(help_bindings(
                &[command_palette, keys.suspend.clone()],
                &precedence,
            ));
            if !history {
                app_keys.extend(help_bindings(&[focus], &chat_precedence));
                if !self.hide_sidebar {
                    app_keys.extend(help_bindings(
                        std::slice::from_ref(&keys.toggle_sidebar),
                        &chat_precedence,
                    ));
                }
            }
        }
        let context_title = context.title.clone();
        sections.push(context);
        sections.push(HelpSection {
            title: "Application".into(),
            note: String::new(),
            bindings: app_keys,
        });

        let mut tabs = HelpSection {
            title: "Tabs".into(),
            note: String::new(),
            bindings: tab_bindings,
        };
        if history {
            tabs.note = "After leaving history search.".into();
        } else if modal && !self.dialog_mgr.top_is_background() {
            tabs.note = "After closing the dialog.".into();
        }
        sections.push(tabs);

        let mut agents = HelpSection {
            title: "Agent and model".into(),
            note: String::new(),
            bindings: help_bindings(
                &[
                    describe(keys.model_picker.clone(), "Choose model"),
                    describe(
                        keys.toggle_yolo.clone(),
                        "Toggle automatic tool approval (YOLO mode)",
                    ),
                    keys.cycle_agent.clone(),
                ],
                &precedence,
            ),
        };
        if !history {
            agents
                .bindings
                .extend(help_bindings(&[thinking, agent], &chat_precedence));
        }
        if modal {
            agents.note = "After closing the dialog.".into();
        } else if completing {
            agents.note = "After dismissing completion.".into();
        }
        sections.push(agents);
        if context_title != "Composer" {
            sections.push(HelpSection {
                title: "Composer".into(),
                note: "While writing a message.".into(),
                bindings: composer,
            });
        }
        if context_title != "Transcript" {
            if !transcript.iter().any(|b| b.keys().iter().any(|k| k == "e")) {
                transcript.extend(help_bindings(
                    &[shortcut(
                        "Edit selected user message (when available)",
                        &["e"],
                    )],
                    &before_panel,
                ));
            }
            sections.push(HelpSection {
                title: "Transcript".into(),
                note: "Focus the transcript to navigate messages.".into(),
                bindings: transcript,
            });
        }
        sections
    }
}
