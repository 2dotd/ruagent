//! Port of `docker-agent/pkg/tui/components/editor/completions/command.go`.

use crate::commands::Category;
use crate::components::completion::{Item, MatchMode};

use super::{ArgumentCompleter, Completion};

pub struct CommandCompletion {
    categories: Vec<Category>,
}

/// `NewCommandCompletion`.
#[allow(non_snake_case)]
pub fn NewCommandCompletion(categories: Vec<Category>) -> Box<dyn Completion> {
    Box::new(CommandCompletion { categories })
}

impl CommandCompletion {
    pub fn new(categories: Vec<Category>) -> Self {
        Self { categories }
    }
}

impl Completion for CommandCompletion {
    fn trigger(&self) -> &str {
        "/"
    }

    fn items(&self) -> Vec<Item> {
        let mut items = Vec::new();
        for cat in &self.categories {
            for cmd in &cat.commands {
                items.push(Item {
                    label: cmd.label.clone(),
                    description: cmd.description.clone(),
                    value: cmd.slash_command.clone(),
                    ..Default::default()
                });
            }
        }
        items.sort_by_key(|a| a.label.to_lowercase());
        items
    }

    fn requires_empty_editor(&self) -> bool {
        true
    }

    fn match_mode(&self) -> MatchMode {
        MatchMode::MatchPrefix
    }

    fn as_argument_completer(&self) -> Option<&dyn ArgumentCompleter> {
        Some(self)
    }
}

impl ArgumentCompleter for CommandCompletion {
    fn argument_items(&self, line: &str) -> Option<Vec<Item>> {
        let slash_command = line.split_once(' ').map_or(line, |(cmd, _)| cmd);
        for cat in &self.categories {
            for cmd in &cat.commands {
                if cmd.slash_command != slash_command {
                    continue;
                }
                let complete_fn = cmd.complete_argument.as_ref()?;
                let candidates = complete_fn();
                let mut items = Vec::with_capacity(candidates.len());
                for candidate in candidates {
                    let mut description = candidate.description;
                    if candidate.disabled {
                        description = format!("{description} (not restartable)").trim().to_string();
                    }
                    items.push(Item {
                        label: candidate.label.clone(),
                        description,
                        value: format!("{} {}", cmd.slash_command, candidate.label),
                        disabled: candidate.disabled,
                        ..Default::default()
                    });
                }
                return Some(items);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use crate::commands::{ArgumentCandidate, Item as CmdItem};
    use crate::components::completion::{self, OpenMsg, QueryMsg};
    use crate::core::layout::Model as _;

    fn categories_with_toolset_restart() -> Vec<Category> {
        vec![Category {
            name: "Session".into(),
            commands: vec![
                CmdItem {
                    id: "session.exit".into(),
                    label: "Exit".into(),
                    slash_command: "/exit".into(),
                    ..Default::default()
                },
                CmdItem {
                    id: "session.toolset.restart".into(),
                    label: "Restart Toolset".into(),
                    slash_command: "/toolset-restart".into(),
                    ..Default::default()
                },
            ],
        }]
    }

    // TestCommandCompletionItems
    #[test]
    fn command_completion_items() {
        let items = NewCommandCompletion(categories_with_toolset_restart()).items();
        assert_eq!(items.len(), 2);
        let labels: HashMap<String, String> =
            items.into_iter().map(|i| (i.label, i.value)).collect();
        assert_eq!(labels.get("Restart Toolset").map(String::as_str), Some("/toolset-restart"));
        assert_eq!(labels.get("Exit").map(String::as_str), Some("/exit"));
    }

    // TestCommandCompletionMatchesToolsetRestartQuery
    #[test]
    fn command_completion_matches_toolset_restart_query() {
        let cmd_completion = NewCommandCompletion(categories_with_toolset_restart());
        for query in ["toolset-restart", "tool", "t"] {
            let mut m = completion::new();
            m.update(Box::new(OpenMsg {
                items: cmd_completion.items(),
                match_mode: cmd_completion.match_mode(),
                ..Default::default()
            }));
            let cmd = m.update(Box::new(QueryMsg {
                query: query.to_string(),
                session: None,
            }));
            assert!(!cmd.is_none(), "query {query:?}");
            assert!(
                m.view().contains("Restart Toolset"),
                "toolset-restart command should appear for query {query:?}"
            );
        }
    }

    // TestCommandCompletionMatchModeIsPrefix
    #[test]
    fn command_completion_match_mode_is_prefix() {
        let c = NewCommandCompletion(Vec::new());
        assert_eq!(c.match_mode(), MatchMode::MatchPrefix);
    }

    fn categories_with_argument_command() -> Vec<Category> {
        vec![Category {
            name: "Session".into(),
            commands: vec![
                CmdItem {
                    id: "session.exit".into(),
                    label: "Exit".into(),
                    slash_command: "/exit".into(),
                    ..Default::default()
                },
                CmdItem {
                    id: "session.toolset.restart".into(),
                    label: "Restart Toolset".into(),
                    slash_command: "/toolset-restart".into(),
                    complete_argument: Some(Arc::new(|| {
                        vec![
                            ArgumentCandidate {
                                label: "github".into(),
                                description: "MCP · ready".into(),
                                disabled: false,
                            },
                            ArgumentCandidate {
                                label: "filesystem".into(),
                                description: "Built-in · ready".into(),
                                disabled: true,
                            },
                        ]
                    })),
                    ..Default::default()
                },
            ],
        }]
    }

    // TestCommandCompletionArgumentItems_Hit
    #[test]
    fn command_completion_argument_items_hit() {
        let c = NewCommandCompletion(categories_with_argument_command());
        let ac = c.as_argument_completer().expect("ArgumentCompleter");
        let items = ac
            .argument_items("/toolset-restart gi")
            .expect("matched");
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].label, "github");
        assert_eq!(items[0].value, "/toolset-restart github");
        assert!(!items[0].disabled);
        assert!(!items[0].description.contains("not restartable"));

        assert_eq!(items[1].label, "filesystem");
        assert_eq!(items[1].value, "/toolset-restart filesystem");
        assert!(items[1].disabled);
        assert!(items[1].description.contains("not restartable"));
    }

    // TestCommandCompletionArgumentItems_UnknownCommand
    #[test]
    fn command_completion_argument_items_unknown_command() {
        let c = NewCommandCompletion(categories_with_argument_command());
        let ac = c.as_argument_completer().unwrap();
        assert!(ac.argument_items("/nope something").is_none());
    }

    // TestCommandCompletionArgumentItems_CommandWithoutProvider
    #[test]
    fn command_completion_argument_items_command_without_provider() {
        let c = NewCommandCompletion(categories_with_argument_command());
        let ac = c.as_argument_completer().unwrap();
        assert!(ac.argument_items("/exit").is_none());
    }

    // TestCommandCompletionArgumentItems_NoTrailingArgumentStillMatches
    #[test]
    fn command_completion_argument_items_no_trailing_argument_still_matches() {
        let c = NewCommandCompletion(categories_with_argument_command());
        let ac = c.as_argument_completer().unwrap();
        let items = ac.argument_items("/toolset-restart").expect("matched");
        assert_eq!(items.len(), 2);
    }

    // TestCommandCompletionArgumentItems_QueriesFreshOnEachCall
    #[test]
    fn command_completion_argument_items_queries_fresh_on_each_call() {
        let call_count = Arc::new(AtomicUsize::new(0));
        let count_cb = Arc::clone(&call_count);
        let categories = vec![Category {
            name: "Session".into(),
            commands: vec![CmdItem {
                id: "session.toolset.restart".into(),
                label: "Restart Toolset".into(),
                slash_command: "/toolset-restart".into(),
                complete_argument: Some(Arc::new(move || {
                    let n = count_cb.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        vec![ArgumentCandidate {
                            label: "oldtool".into(),
                            ..Default::default()
                        }]
                    } else {
                        vec![ArgumentCandidate {
                            label: "newtool".into(),
                            ..Default::default()
                        }]
                    }
                })),
                ..Default::default()
            }],
        }];
        let provider = NewCommandCompletion(categories);
        assert_eq!(call_count.load(Ordering::SeqCst), 0);
        let _ = provider.items();
        assert_eq!(call_count.load(Ordering::SeqCst), 0);
        let ac = provider.as_argument_completer().unwrap();
        assert!(ac.argument_items("/unknown ").is_none());
        assert_eq!(call_count.load(Ordering::SeqCst), 0);

        let first = ac.argument_items("/toolset-restart ").unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].label, "oldtool");

        let second = ac.argument_items("/toolset-restart ").unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].label, "newtool");
        assert_eq!(call_count.load(Ordering::SeqCst), 2);
    }
}
