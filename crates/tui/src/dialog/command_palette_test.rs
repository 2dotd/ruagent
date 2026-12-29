use std::sync::Arc;

use crate::commands::{Category, Item};
use crate::tea::Cmd;

use super::{new_command_palette_dialog, CommandPaletteDialog};

fn sample_categories() -> Vec<Category> {
    vec![Category {
        name: "Session".to_string(),
        commands: vec![
            Item {
                id: "session.new".to_string(),
                label: "New Session".to_string(),
                slash_command: "/new".to_string(),
                description: "Start a new conversation session".to_string(),
                category: "Session".to_string(),
                execute: Some(Arc::new(|_| Cmd::none())),
                ..Default::default()
            },
            Item {
                id: "session.compact".to_string(),
                label: "Compact Session".to_string(),
                slash_command: "/compact".to_string(),
                description: "Summarize and compact the current conversation".to_string(),
                category: "Session".to_string(),
                execute: Some(Arc::new(|_| Cmd::none())),
                ..Default::default()
            },
        ],
    }]
}

fn multi_category_commands() -> Vec<Category> {
    vec![
        Category {
            name: "Session".to_string(),
            commands: vec![
                Item {
                    id: "session.new".to_string(),
                    label: "New Session".to_string(),
                    category: "Session".to_string(),
                    ..Default::default()
                },
                Item {
                    id: "session.save".to_string(),
                    label: "Save Session".to_string(),
                    category: "Session".to_string(),
                    ..Default::default()
                },
            ],
        },
        Category {
            name: "Model".to_string(),
            commands: vec![Item {
                id: "model.select".to_string(),
                label: "Select Model".to_string(),
                category: "Model".to_string(),
                ..Default::default()
            }],
        },
        Category {
            name: "Tools".to_string(),
            commands: vec![
                Item {
                    id: "tools.list".to_string(),
                    label: "List Tools".to_string(),
                    category: "Tools".to_string(),
                    ..Default::default()
                },
                Item {
                    id: "tools.refresh".to_string(),
                    label: "Refresh Tools".to_string(),
                    category: "Tools".to_string(),
                    ..Default::default()
                },
            ],
        },
    ]
}

#[test]
fn command_palette_filtering_ignores_category() {
    let cats = vec![Category {
        name: "Session".to_string(),
        commands: vec![
            Item {
                id: "session.attach".to_string(),
                label: "Attach".to_string(),
                slash_command: "/attach".to_string(),
                description: "Attach a file to your message".to_string(),
                category: "Session".to_string(),
                ..Default::default()
            },
            Item {
                id: "session.history".to_string(),
                label: "Sessions".to_string(),
                slash_command: "/sessions".to_string(),
                description: "Browse and load past sessions".to_string(),
                category: "Session".to_string(),
                ..Default::default()
            },
        ],
    }];
    let mut dialog = new_command_palette_dialog(cats);
    let d = dialog
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();
    d.core.text_input.set_value("session");
    d.filter_commands();

    let ids: Vec<&str> = d.filtered.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["session.history"]);
}

#[test]
fn command_palette_filtering_ranks_label_prefix_first() {
    let cats = vec![
        Category {
            name: "Session".to_string(),
            commands: vec![
                Item {
                    id: "session.attach".to_string(),
                    label: "Attach".to_string(),
                    slash_command: "/attach".to_string(),
                    description: "Attach a file to the current message".to_string(),
                    category: "Session".to_string(),
                    ..Default::default()
                },
                Item {
                    id: "session.history".to_string(),
                    label: "Sessions".to_string(),
                    slash_command: "/sessions".to_string(),
                    description: "Browse and load past sessions".to_string(),
                    category: "Session".to_string(),
                    ..Default::default()
                },
            ],
        },
        Category {
            name: "Settings".to_string(),
            commands: vec![Item {
                id: "settings.theme".to_string(),
                label: "Theme".to_string(),
                slash_command: "/theme".to_string(),
                description: "Change the color theme".to_string(),
                category: "Settings".to_string(),
                ..Default::default()
            }],
        },
    ];
    let mut dialog = new_command_palette_dialog(cats);
    let d = dialog
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();
    d.core.text_input.set_value("the");
    d.filter_commands();

    let ids: Vec<&str> = d.filtered.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["settings.theme", "session.attach"]);
}

#[test]
fn command_palette_filtering() {
    let mut dialog = new_command_palette_dialog(sample_categories());
    let d = dialog
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();

    let cases = [
        ("filter by new", "new", vec!["session.new"]),
        ("filter by slash command", "/new", vec!["session.new"]),
        ("filter by compact", "compact", vec!["session.compact"]),
        (
            "filter by description",
            "summarize",
            vec!["session.compact"],
        ),
        ("no match", "nonexistent", vec![]),
        (
            "empty search shows all",
            "",
            vec!["session.new", "session.compact"],
        ),
    ];

    for (name, input, expected) in cases {
        d.core.text_input.set_value(input);
        d.filter_commands();
        let ids: Vec<&str> = d.filtered.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, expected, "{name}");
    }
}

#[test]
fn command_palette_build_lines() {
    let cases = [
        (
            "single category with 2 commands",
            sample_categories(),
            3,
            vec![None, Some(0), Some(1)],
        ),
        (
            "multiple categories",
            multi_category_commands(),
            10,
            vec![
                None,
                Some(0),
                Some(1),
                None,
                None,
                Some(2),
                None,
                None,
                Some(3),
                Some(4),
            ],
        ),
        ("empty categories", Vec::new(), 0, Vec::new()),
    ];

    for (name, cats, expected_lines, expected_map) in cases {
        let mut dialog = new_command_palette_dialog(cats);
        let d = dialog
            .as_any_mut()
            .downcast_mut::<CommandPaletteDialog>()
            .unwrap();
        let (lines, line_to_cmd) = d.build_lines(0);
        assert_eq!(lines.len(), expected_lines, "{name}");
        assert_eq!(line_to_cmd, expected_map, "{name}");
    }
}

#[test]
fn command_palette_find_selected_line() {
    let mut dialog = new_command_palette_dialog(multi_category_commands());
    let d = dialog
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();

    for (selected, expected_line) in [(0, 1), (1, 2), (2, 5), (3, 8), (4, 9)] {
        d.core.selected = selected;
        assert_eq!(d.find_selected_line(), expected_line);
    }
}

#[test]
fn command_palette_line_mapping_with_filtering() {
    let mut dialog = new_command_palette_dialog(multi_category_commands());
    let d = dialog
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();

    d.core.text_input.set_value("session");
    d.filter_commands();
    assert_eq!(d.filtered.len(), 2);

    let (lines, line_to_cmd) = d.build_lines(0);
    assert_eq!(lines.len(), 3);
    assert_eq!(line_to_cmd, vec![None, Some(0), Some(1)]);

    d.core.selected = 0;
    assert_eq!(d.find_selected_line(), 1);
    d.core.selected = 1;
    assert_eq!(d.find_selected_line(), 2);
}
