//! Port of `pkg/board/tui/dialogs_test.go`.

use ruagent_tui::tea::{KeyMod, KEY_DOWN, KEY_UP};

use super::super::*;
use super::*;
use crate::app::Project;

fn project(name: &str, path: &str, agent: &str) -> Project {
    Project {
        name: name.into(),
        path: path.into(),
        agent: agent.into(),
    }
}

#[tokio::test]
async fn projects_dialog_delete_asks_confirmation() {
    let mut d = ProjectsDialog::new(vec![project("one", "/one", ""), project("two", "/two", "")]);

    // x opens the confirmation instead of deleting right away.
    assert!(d.update(&key("x")).is_none());
    assert_eq!(d.mode, ProjectsMode::Confirming);
    assert!(Dialog::view(&mut d, 80, 40).contains("Remove project?"));

    // esc cancels: back to the list, nothing deleted.
    assert!(d.update(&key("esc")).is_none());
    assert_eq!(d.mode, ProjectsMode::List);

    // x then y confirms and emits the delete for the selected project.
    let _ = d.update(&key("x"));
    let cmd = d.update(&key("y"));
    assert_eq!(
        run_as::<DeleteProjectMsg>(cmd).await,
        DeleteProjectMsg { name: "one".into() }
    );
}

#[tokio::test]
async fn projects_dialog_edit_prefills_form() {
    let mut d = ProjectsDialog::new(vec![project("one", "/one", "coder")]);

    let _ = d.update(&key("e"));
    assert_eq!(d.mode, ProjectsMode::Editing);
    assert_eq!(d.editing, "one");
    assert_eq!(d.inputs[0].value(), "one");
    assert_eq!(d.inputs[1].value(), "/one");
    assert_eq!(d.inputs[2].value(), "coder");
    assert!(Dialog::view(&mut d, 80, 40).contains("Edit project"));

    // Submitting carries the original name so the model updates in place.
    let cmd = d.update(&key("enter"));
    assert_eq!(
        run_as::<SubmitProjectMsg>(cmd).await,
        SubmitProjectMsg {
            project: project("one", "/one", "coder"),
            old_name: "one".into(),
        }
    );
}

#[tokio::test]
async fn projects_dialog_move_emits_reorder() {
    let mut d = ProjectsDialog::new(vec![project("one", "", ""), project("two", "", "")]);

    let cmd = d.update(&key_mod(KEY_DOWN, KeyMod::SHIFT));
    assert_eq!(
        run_as::<MoveProjectMsg>(cmd).await,
        MoveProjectMsg {
            name: "one".into(),
            delta: 1
        }
    );
    let cmd = d.update(&key_mod(KEY_UP, KeyMod::SHIFT));
    assert_eq!(
        run_as::<MoveProjectMsg>(cmd).await,
        MoveProjectMsg {
            name: "one".into(),
            delta: -1
        }
    );
}

/// A form in progress must survive a ctrl+o browse round-trip: only the
/// path field may change.
#[test]
fn projects_dialog_browse_keeps_form_in_progress() {
    let (_tmp, root) = picker_dirs();
    let mut d = ProjectsDialog::new(Vec::new());
    let _ = d.start_form("", "myname", &root, "coder");

    // ctrl+o browses from the form; esc returns to it with fields intact.
    let _ = d.update(&key_mod('o' as u32, KeyMod::CTRL));
    assert_eq!(d.mode, ProjectsMode::Picking);
    let _ = d.update(&key("esc"));
    assert_eq!(d.mode, ProjectsMode::Editing);
    assert_eq!(d.inputs[0].value(), "myname");
    assert_eq!(d.inputs[2].value(), "coder");

    // Picking a directory ("use this directory") replaces only the path.
    let _ = d.update(&key_mod('o' as u32, KeyMod::CTRL));
    assert_eq!(d.mode, ProjectsMode::Picking);
    let _ = d.update(&key("enter"));
    assert_eq!(d.mode, ProjectsMode::Editing);
    assert_eq!(d.inputs[0].value(), "myname");
    assert_eq!(d.inputs[1].value(), root);
    assert_eq!(d.inputs[2].value(), "coder");
}

#[tokio::test]
async fn columns_dialog_delete_asks_confirmation() {
    let mut d = ColumnsDialog::new(vec![column("dev", "Dev"), column("done", "Done")]);

    assert!(d.update(&key("x")).is_none());
    assert_eq!(d.mode, ColumnsMode::Confirming);
    assert!(Dialog::view(&mut d, 80, 40).contains("Remove column?"));

    assert!(d.update(&key("esc")).is_none());
    assert_eq!(d.mode, ColumnsMode::List);

    let _ = d.update(&key("x"));
    let cmd = d.update(&key("y"));
    assert_eq!(
        run_as::<DeleteColumnMsg>(cmd).await,
        DeleteColumnMsg { id: "dev".into() }
    );
}

/// Editing a column keeps its id and prompt: the form only exposes the
/// display fields, and the id is what cards are attached to.
#[tokio::test]
async fn columns_dialog_edit_keeps_id_and_prompt() {
    let col = Column {
        id: "dev".into(),
        name: "Dev".into(),
        emoji: "🔨".into(),
        prompt: "build it".into(),
    };
    let mut d = ColumnsDialog::new(vec![col.clone()]);

    let _ = d.update(&key("e"));
    assert_eq!(d.mode, ColumnsMode::Editing);
    assert_eq!(d.inputs[0].value(), "Dev");
    assert_eq!(d.inputs[1].value(), "🔨");
    assert!(Dialog::view(&mut d, 80, 40).contains("Edit column"));

    let cmd = d.update(&key("enter"));
    assert_eq!(
        run_as::<SubmitColumnMsg>(cmd).await,
        SubmitColumnMsg {
            column: col,
            old_id: "dev".into()
        }
    );
}

#[tokio::test]
async fn columns_dialog_add_submits_new_column() {
    let mut d = ColumnsDialog::new(vec![column("dev", "Dev")]);

    let _ = d.update(&key("a"));
    assert_eq!(d.mode, ColumnsMode::Editing);
    for r in ["Q", "A"] {
        let _ = d.update(&key(r));
    }
    let cmd = d.update(&key("enter"));
    // No old_id: the model adds a new column (the engine derives its id).
    assert_eq!(
        run_as::<SubmitColumnMsg>(cmd).await,
        SubmitColumnMsg {
            column: column("", "QA"),
            old_id: String::new()
        }
    );
}

#[tokio::test]
async fn columns_dialog_move_emits_reorder() {
    let mut d = ColumnsDialog::new(vec![column("dev", "Dev"), column("done", "Done")]);

    let cmd = d.update(&key_mod(KEY_DOWN, KeyMod::SHIFT));
    assert_eq!(
        run_as::<MoveColumnMsg>(cmd).await,
        MoveColumnMsg {
            id: "dev".into(),
            delta: 1
        }
    );
    let cmd = d.update(&key_mod(KEY_UP, KeyMod::SHIFT));
    assert_eq!(
        run_as::<MoveColumnMsg>(cmd).await,
        MoveColumnMsg {
            id: "dev".into(),
            delta: -1
        }
    );
}

/// p hands the selected column to the dedicated prompt editor.
#[tokio::test]
async fn columns_dialog_prompt_opens_editor() {
    let col = Column {
        prompt: "build it".into(),
        ..column("dev", "Dev")
    };
    let mut d = ColumnsDialog::new(vec![col.clone()]);

    let cmd = d.update(&key("p"));
    assert_eq!(
        run_as::<EditColumnPromptMsg>(cmd).await,
        EditColumnPromptMsg { column: col }
    );
}

/// The prompt editor's title and placeholder render the column's name and
/// emoji from the hand-editable config file: terminal controls must be
/// stripped.
#[test]
fn prompt_dialog_sanitizes_column_name() {
    let mut d = PromptDialog::new(Column {
        id: "dev".into(),
        name: "Dev\x1b]0;pwned\x07".into(),
        emoji: "\x1b[31m🔨".into(),
        ..Default::default()
    });

    let view = Dialog::view(&mut d, 80, 40);
    assert!(!view.contains("\x1b]0;pwned"));
    assert!(!view.contains("\x1b[31m🔨"));
    assert!(view.contains("Dev"));
}
