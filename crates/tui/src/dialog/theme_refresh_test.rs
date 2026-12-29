use std::sync::Arc;

use ruagent_runtime::runtime::mcp::{PromptArgument, PromptInfo};

use crate::core::layout::Model;
use crate::dialog::command_palette::{new_command_palette_dialog, CommandPaletteDialog};
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::dialog::{new as new_dialog_manager, DialogManager};
use crate::dialog::elicitation::{new_elicitation_dialog, ElicitationDialog};
use crate::dialog::help::{new_help_dialog, HelpDialog};
use crate::dialog::mcp_prompt_input::{new_mcp_prompt_input_dialog, McpPromptInputDialog};
use crate::dialog::model_picker::{new_model_picker_dialog, ModelPickerDialog};
use crate::messages::ThemeChangedMsg;
use crate::styles::{self, InputStyles};

struct RestoreTheme(Arc<styles::Theme>);

impl Drop for RestoreTheme {
    fn drop(&mut self) {
        styles::apply_theme(Some(Arc::clone(&self.0)));
    }
}

fn use_default_theme() -> RestoreTheme {
    let original = styles::current_theme();
    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    RestoreTheme(original)
}

fn switch_to_contrasting_theme() -> InputStyles {
    let before = styles::current().dialog_input_style.clone();
    let mut theme = styles::default_theme();
    theme.colors.text_primary = "#123456".to_string();
    theme.colors.accent = "#316497".to_string();
    styles::apply_theme(Some(Arc::new(theme)));
    assert_ne!(
        before,
        styles::current().dialog_input_style,
        "test theme must change dialog input styles"
    );
    before
}

#[test]
fn dialog_text_inputs_refresh_on_theme_change() {
    let _guard = styles::test_lock();
    let _restore = use_default_theme();

    let mut d = new_command_palette_dialog(Vec::new());
    let before = switch_to_contrasting_theme();
    let cp = d
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();
    assert_eq!(cp.core.text_input.styles(), before);

    let _ = d.update(Box::new(ThemeChangedMsg));
    let cp = d
        .as_any_mut()
        .downcast_mut::<CommandPaletteDialog>()
        .unwrap();
    assert_eq!(
        cp.core.text_input.styles(),
        styles::current().dialog_input_style
    );

    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    let mut hd = new_help_dialog(Vec::new());
    let before = switch_to_contrasting_theme();
    let h = hd.as_any_mut().downcast_mut::<HelpDialog>().unwrap();
    assert_eq!(h.input.styles(), before);
    let _ = hd.update(Box::new(ThemeChangedMsg));
    let h = hd.as_any_mut().downcast_mut::<HelpDialog>().unwrap();
    assert_eq!(h.input.styles(), styles::current().dialog_input_style);

    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    let mut md = new_model_picker_dialog(Vec::new());
    let before = switch_to_contrasting_theme();
    let m = md.as_any_mut().downcast_mut::<ModelPickerDialog>().unwrap();
    assert_eq!(m.core.text_input.styles(), before);
    let _ = md.update(Box::new(ThemeChangedMsg));
    let m = md.as_any_mut().downcast_mut::<ModelPickerDialog>().unwrap();
    assert_eq!(
        m.core.text_input.styles(),
        styles::current().dialog_input_style
    );

    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    let fp_dir = tempfile::TempDir::new().unwrap();
    let mut fd = crate::dialog::new_file_picker_dialog(&fp_dir.path().to_string_lossy());
    let before = switch_to_contrasting_theme();
    let f = fd
        .as_any_mut()
        .downcast_mut::<crate::dialog::file_picker::FilePickerDialog>()
        .unwrap();
    assert_eq!(f.core.text_input.styles(), before);
    let _ = fd.update(Box::new(ThemeChangedMsg));
    let f = fd
        .as_any_mut()
        .downcast_mut::<crate::dialog::file_picker::FilePickerDialog>()
        .unwrap();
    assert_eq!(
        f.core.text_input.styles(),
        styles::current().dialog_input_style
    );
}

#[test]
fn elicitation_inputs_refresh_on_theme_change() {
    let _guard = styles::test_lock();
    let _restore = use_default_theme();

    let mut d = new_elicitation_dialog("Enter a value", None, None, "");
    let before = switch_to_contrasting_theme();
    let el = d.as_any_mut().downcast_mut::<ElicitationDialog>().unwrap();
    assert_eq!(el.response_input.styles(), before);

    let _ = d.update(Box::new(ThemeChangedMsg));
    let el = d.as_any_mut().downcast_mut::<ElicitationDialog>().unwrap();
    assert_eq!(
        el.response_input.styles(),
        styles::current().dialog_input_style
    );
}

#[test]
fn mcp_prompt_inputs_refresh_on_theme_change() {
    let _guard = styles::test_lock();
    let _restore = use_default_theme();

    let mut d = new_mcp_prompt_input_dialog(
        "greet",
        PromptInfo {
            name: "greet".to_string(),
            arguments: vec![
                PromptArgument {
                    name: "who".to_string(),
                    required: true,
                    ..Default::default()
                },
                PromptArgument {
                    name: "tone".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    let before = switch_to_contrasting_theme();
    let mp = d
        .as_any_mut()
        .downcast_mut::<McpPromptInputDialog>()
        .unwrap();
    assert_eq!(mp.inputs.len(), 2);
    assert_eq!(mp.inputs[0].styles(), before);

    let _ = d.update(Box::new(ThemeChangedMsg));
    let mp = d
        .as_any_mut()
        .downcast_mut::<McpPromptInputDialog>()
        .unwrap();
    for input in &mp.inputs {
        assert_eq!(input.styles(), styles::current().dialog_input_style);
    }
}

#[test]
fn theme_change_reaches_stacked_dialogs() {
    let _guard = styles::test_lock();
    let _restore = use_default_theme();

    let mut mgr_box = new_dialog_manager();
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();
    mgr.handle_open(OpenDialogMsg {
        model: new_command_palette_dialog(Vec::new()),
        originating_event: None,
    });
    mgr.handle_open(OpenDialogMsg {
        model: new_elicitation_dialog("Enter a value", None, None, ""),
        originating_event: None,
    });
    let before = switch_to_contrasting_theme();
    assert_eq!(mgr.stack.len(), 2);
    assert_eq!(
        mgr.stack[0]
            .dialog
            .as_any_mut()
            .downcast_mut::<CommandPaletteDialog>()
            .unwrap()
            .core
            .text_input
            .styles(),
        before
    );

    let _ = mgr.update(Box::new(ThemeChangedMsg));
    assert_eq!(
        mgr.stack[0]
            .dialog
            .as_any_mut()
            .downcast_mut::<CommandPaletteDialog>()
            .unwrap()
            .core
            .text_input
            .styles(),
        styles::current().dialog_input_style
    );
    assert_eq!(
        mgr.stack[1]
            .dialog
            .as_any_mut()
            .downcast_mut::<ElicitationDialog>()
            .unwrap()
            .response_input
            .styles(),
        styles::current().dialog_input_style
    );
}
