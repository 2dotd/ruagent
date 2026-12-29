//! Port of `pkg/board/tui/degenerate_size_test.go`.

use std::collections::HashMap;

use ruagent_tui::styles::{self, apply_theme_ref, DEFAULT_THEME_REF};
use ruagent_tui::tea::{self, WindowSizeMsg};

use super::super::*;
use super::*;
use crate::app::Project;

fn project(name: &str) -> Project {
    Project {
        name: name.into(),
        ..Default::default()
    }
}

fn new_model() -> BoardModel {
    let mut m = BoardModel {
        columns: vec![column("dev", "Dev"), column("done", "Done")],
        projects: vec![project("p1"), project("p2")],
        ..Default::default()
    };
    m.cards.insert(
        "dev".into(),
        vec![Card {
            title: "Card A".into(),
            project: "p1".into(),
            ..card("a", "dev")
        }],
    );
    m.cards.insert(
        "done".into(),
        vec![Card {
            title: "Card C".into(),
            project: "p2".into(),
            ..card("c", "done")
        }],
    );
    m
}

type MakeDialog = fn() -> Option<Box<dyn Dialog>>;

/// Renders the board — with and without every dialog — at the degenerate
/// terminal sizes (0x0, 1x1, …) that real terminals and tmux can
/// transiently report. Rendering must never panic.
#[test]
fn degenerate_sizes_do_not_panic() {
    let _g = styles::test_lock();
    apply_theme_ref(DEFAULT_THEME_REF);

    let sizes = [(0, 0), (1, 1), (2, 2), (5, 3), (0, 40), (80, 0)];
    let dialogs: [(&str, MakeDialog); 8] = [
        ("none", || None),
        ("help", || Some(Box::new(HelpDialog))),
        ("card", || {
            Some(Box::new(CardDialog::new(
                vec![project("p1"), project("p2")],
                "",
            )))
        }),
        ("prompt", || {
            Some(Box::new(PromptDialog::new(column("dev", "Dev"))))
        }),
        ("columns", || {
            Some(Box::new(ColumnsDialog::new(vec![column("dev", "Dev")])))
        }),
        ("projects", || {
            Some(Box::new(ProjectsDialog::new(vec![project("p1")])))
        }),
        ("diff", || {
            Some(Box::new(DiffDialog::new("a", "t", "+x\n-y", 3)))
        }),
        ("confirm", || {
            Some(Box::new(ConfirmDialog::new(Card {
                id: "a".into(),
                title: "T".into(),
                ..Default::default()
            })))
        }),
    ];

    for (w, h) in sizes {
        for (name, mk) in &dialogs {
            let mut m = new_model();
            m.dialog = mk();
            if let Some(d) = m.projects_dialog() {
                // "a" opens the directory picker: exercise that view too.
                let _ = d.update(&key("a"));
            }
            let _ = m.update(tea::msg(WindowSizeMsg {
                width: w,
                height: h,
            }));
            let _ = m.view();

            // The welcome overlay renders on an empty board.
            m.cards = HashMap::new();
            m.dialog = None;
            let _ = m.view();
            let _ = name;
        }
    }
}
