//! Port of `docker-agent/pkg/tui/dialog/common/multi_choice_test.go`.

use super::*;
use crate::core::layout::{Model, Sizeable};
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::internal::testutil;
use crate::styles;
use crate::tea::{
    self, Key, KeyMod, KeyPressMsg, Msg, WindowSizeMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_TAB,
    KEY_UP,
};

fn text_key(s: &str) -> Msg {
    tea::msg(KeyPressMsg(Key {
        text: s.to_string(),
        ..Default::default()
    }))
}

fn code_key(code: u32) -> Msg {
    tea::msg(KeyPressMsg::new(code, KeyMod::NONE))
}

#[test]
fn test_new_multi_choice_dialog() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-dialog".into(),
        title: "Test Title".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
        ],
        allow_custom: true,
        allow_secondary: true,
        ..Default::default()
    };

    let dialog = new_multi_choice_dialog(config);
    let mut dialog = dialog;
    let d = dialog
        .as_any_mut()
        .downcast_mut::<MultiChoiceDialog>()
        .unwrap();

    assert_eq!(d.config.dialog_id, "test-dialog");
    assert_eq!(d.config.title, "Test Title");
    assert_eq!(d.config.options.len(), 2);
    assert!(d.config.allow_custom);
    assert!(d.config.allow_secondary);
    assert_eq!(d.config.secondary_label, "Skip");
    assert_eq!(d.config.primary_label, "Continue");
    assert_eq!(d.selected, SELECTION_NONE);
}

#[test]
fn test_multi_choice_dialog_default_values() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-defaults".into(),
        title: "Defaults Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.config.secondary_label, "Skip");
    assert_eq!(d.config.primary_label, "Continue");
    assert_eq!(d.config.custom_placeholder, "Other...");
}

#[test]
fn test_multi_choice_dialog_has_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-has-selection".into(),
        title: "Has Selection Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    assert!(!d.has_selection());

    d.selected = 0;
    assert!(d.has_selection());

    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("");
    assert!(!d.has_selection());

    d.custom_input.set_value("something");
    assert!(d.has_selection());
}

#[test]
fn test_multi_choice_dialog_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-selection".into(),
        title: "Selection Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
            MultiChoiceOption {
                id: "opt3".into(),
                label: "Option 3".into(),
                value: "value3".into(),
            },
        ],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.selected, SELECTION_NONE);

    d.select_next();
    assert_eq!(d.selected, 0);
    d.select_next();
    assert_eq!(d.selected, 1);
    d.select_next();
    assert_eq!(d.selected, 2);
    d.select_next();
    assert_eq!(d.selected, SELECTION_CUSTOM);
    d.select_next();
    assert_eq!(d.selected, SELECTION_NONE);
    d.select_previous();
    assert_eq!(d.selected, SELECTION_CUSTOM);
    d.select_previous();
    assert_eq!(d.selected, 2);
}

#[test]
fn test_multi_choice_dialog_submit_default_no_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-default-skip".into(),
        title: "Default Skip Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let cmd = d.submit_default();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_default_with_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-default-continue".into(),
        title: "Default Continue Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    d.selected = 0;
    let cmd = d.submit_default();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_skip() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-skip".into(),
        title: "Skip Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let cmd = d.submit_secondary();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_skip_not_allowed() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-skip-not-allowed".into(),
        title: "Skip Not Allowed Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let cmd = d.submit_secondary();
    assert!(cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_continue_option() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-continue-option".into(),
        title: "Continue Option Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "First option value".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    d.selected = 0;
    let cmd = d.submit_primary();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_continue_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-continue-custom".into(),
        title: "Continue Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("My custom reason");
    let cmd = d.submit_primary();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_submit_continue_empty_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-continue-empty-custom".into(),
        title: "Continue Empty Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("");
    let cmd = d.submit_primary();
    assert!(!cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_view() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-view".into(),
        title: "Choose an option:".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "First".into(),
                value: "first".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Second".into(),
                value: "second".into(),
            },
        ],
        allow_custom: true,
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let view = d.view();

    assert!(view.contains("Choose an option:"));
    assert!(view.contains('1'));
    assert!(view.contains("First"));
    assert!(view.contains('2'));
    assert!(view.contains("Second"));
    assert!(view.contains("Skip"));
    assert!(view.contains("Continue"));
}

#[test]
fn test_multi_choice_dialog_view_default_button() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-view-default".into(),
        title: "Default Button Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let view1 = d.view();
    assert!(view1.contains("Skip ↵"));

    d.selected = 0;
    let view2 = d.view();
    assert!(view2.contains("Continue ↵"));
}

#[test]
fn test_multi_choice_dialog_clickables() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-clickables".into(),
        title: "Clickables Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
        ],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let _ = d.view();

    assert_eq!(d.clickables.len(), 3);
    assert_eq!(d.clickables[0].selection, 0);
    assert_eq!(d.clickables[1].selection, 1);
    assert_eq!(d.clickables[2].selection, SELECTION_CUSTOM);
    assert_eq!(d.clickables[0].start_row, d.clickables[0].end_row);
    assert_eq!(d.clickables[1].start_row, d.clickables[1].end_row);
}

#[test]
fn test_multi_choice_dialog_click_toggle() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-click-toggle".into(),
        title: "Click Toggle Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let _ = d.view();
    let _ = d.position();

    d.selected = SELECTION_NONE;
    let click_y = d.content_abs_row;
    let _ = d.handle_mouse_click(10, click_y);
    assert_eq!(d.selected, 0);

    let _ = d.handle_mouse_click(10, click_y);
    assert_eq!(d.selected, SELECTION_NONE);
}

#[test]
fn test_multi_choice_dialog_implements_layout_model() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-interface".into(),
        title: "Interface Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let dialog = new_multi_choice_dialog(config);
    let _: Box<dyn Model> = dialog;
}

#[test]
fn test_multi_choice_dialog_window_size_msg() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-window-size".into(),
        title: "Window Size Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.base.width(), 0);
    assert_eq!(d.base.height(), 0);

    let _ = d.update(tea::msg(WindowSizeMsg {
        width: 120,
        height: 50,
    }));
    assert_eq!(d.base.width(), 120);
    assert_eq!(d.base.height(), 50);
}

#[test]
fn test_multi_choice_dialog_keyboard_navigation_up_down() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-keyboard-nav".into(),
        title: "Keyboard Navigation Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
        ],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    assert_eq!(d.selected, SELECTION_NONE);
    let down_key = code_key(KEY_DOWN);
    let up_key = code_key(KEY_UP);

    let _ = d.update(down_key);
    assert_eq!(d.selected, 0);
    let _ = d.update(code_key(KEY_DOWN));
    assert_eq!(d.selected, 1);
    let _ = d.update(code_key(KEY_DOWN));
    assert_eq!(d.selected, SELECTION_CUSTOM);
    let _ = d.update(code_key(KEY_DOWN));
    assert_eq!(d.selected, SELECTION_NONE);
    let _ = d.update(up_key);
    assert_eq!(d.selected, SELECTION_CUSTOM);
    let _ = d.update(code_key(KEY_UP));
    assert_eq!(d.selected, 1);
}

#[test]
fn test_multi_choice_dialog_number_shortcuts() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-number-shortcuts".into(),
        title: "Number Shortcuts Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
            MultiChoiceOption {
                id: "opt3".into(),
                label: "Option 3".into(),
                value: "value3".into(),
            },
        ],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let _ = d.update(text_key("1"));
    assert_eq!(d.selected, 0);
    let _ = d.update(text_key("3"));
    assert_eq!(d.selected, 2);
    let _ = d.update(text_key("4"));
    assert_eq!(d.selected, SELECTION_CUSTOM);
    let _ = d.update(text_key("9"));
    assert_eq!(d.selected, SELECTION_CUSTOM);
}

#[test]
fn test_multi_choice_dialog_number_shortcuts_no_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-number-shortcuts-no-custom".into(),
        title: "Number Shortcuts No Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let _ = d.update(text_key("1"));
    assert_eq!(d.selected, 0);
    let _ = d.update(text_key("2"));
    assert_eq!(d.selected, 0);
}

#[test]
fn test_multi_choice_dialog_typing_auto_selects_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-typing-custom".into(),
        title: "Typing Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = 0;

    let _ = d.update(text_key("h"));
    assert_eq!(d.selected, SELECTION_CUSTOM);
    assert!(d.custom_input.value().contains('h'));
}

#[test]
fn test_multi_choice_dialog_typing_in_custom_mode_numbers_forwarded() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-typing-numbers-custom".into(),
        title: "Typing Numbers in Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_CUSTOM;
    let _ = d.custom_input.focus();

    for ch in "123".chars() {
        let _ = d.update(text_key(&ch.to_string()));
    }
    assert_eq!(d.selected, SELECTION_CUSTOM);
    assert!(d.custom_input.value().contains("123"));
}

#[test]
fn test_multi_choice_dialog_tab_override() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-tab-override".into(),
        title: "Tab Override Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    assert!(d.is_secondary_default());
    let view1 = d.view();
    assert!(view1.contains("Skip ↵"));

    let _ = d.update(code_key(KEY_TAB));
    assert!(!d.is_secondary_default());
    let view2 = d.view();
    assert!(view2.contains("Continue ↵"));

    let _ = d.update(code_key(KEY_TAB));
    assert!(d.is_secondary_default());
}

#[test]
fn test_multi_choice_dialog_tab_override_with_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-tab-override-selection".into(),
        title: "Tab Override With Selection Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = 0;

    assert!(!d.is_secondary_default());
    let view1 = d.view();
    assert!(view1.contains("Continue ↵"));

    let _ = d.update(code_key(KEY_TAB));
    assert!(d.is_secondary_default());
    let view2 = d.view();
    assert!(view2.contains("Skip ↵"));
}

#[test]
fn test_multi_choice_dialog_escape_cancels() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-escape".into(),
        title: "Escape Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let cmd = d.update(code_key(KEY_ESCAPE));
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    assert!(!msgs.is_empty());
    assert!(testutil::has_msg::<CloseDialogMsg>(&msgs));
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert!(result_msg.result.is_cancelled);
    assert_eq!(result_msg.dialog_id, "test-escape");
}

#[test]
fn test_multi_choice_dialog_escape_cancels_in_custom_mode() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-escape-custom".into(),
        title: "Escape in Custom Mode Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_CUSTOM;
    let _ = d.custom_input.focus();
    d.custom_input.set_value("some text");

    let cmd = d.update(code_key(KEY_ESCAPE));
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert!(result_msg.result.is_cancelled);
}

#[test]
fn test_multi_choice_dialog_submit_option_message_content() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-submit-option-msg".into(),
        title: "Submit Option Message Test".into(),
        options: vec![MultiChoiceOption {
            id: "bad_args".into(),
            label: "Bad Arguments".into(),
            value: "The arguments are incorrect.".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = 0;

    let cmd = d.submit_primary();
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    assert!(testutil::has_msg::<CloseDialogMsg>(&msgs));
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert_eq!(result_msg.dialog_id, "test-submit-option-msg");
    assert_eq!(result_msg.result.option_id, "bad_args");
    assert_eq!(result_msg.result.value, "The arguments are incorrect.");
    assert!(!result_msg.result.is_custom);
    assert!(!result_msg.result.is_skipped);
    assert!(!result_msg.result.is_cancelled);
}

#[test]
fn test_multi_choice_dialog_submit_custom_message_content() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-submit-custom-msg".into(),
        title: "Submit Custom Message Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("My custom rejection reason");

    let cmd = d.submit_primary();
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert_eq!(result_msg.result.option_id, "custom");
    assert_eq!(result_msg.result.value, "My custom rejection reason");
    assert!(result_msg.result.is_custom);
    assert!(!result_msg.result.is_skipped);
}

#[test]
fn test_multi_choice_dialog_submit_skip_message_content() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-submit-skip-msg".into(),
        title: "Submit Skip Message Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let cmd = d.submit_secondary();
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert_eq!(result_msg.result.option_id, "skip");
    assert!(result_msg.result.is_skipped);
    assert!(result_msg.result.value.is_empty());
}

#[test]
fn test_multi_choice_dialog_enter_key_submits_default() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-enter-default".into(),
        title: "Enter Default Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let cmd = d.update(code_key(KEY_ENTER));
    assert!(!cmd.is_none());
    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert!(result_msg.result.is_skipped);
}

#[test]
fn test_multi_choice_dialog_enter_key_with_selection() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-enter-selection".into(),
        title: "Enter With Selection Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = 0;

    let cmd = d.update(code_key(KEY_ENTER));
    assert!(!cmd.is_none());
    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert_eq!(result_msg.result.option_id, "opt1");
    assert!(!result_msg.result.is_skipped);
}

#[test]
fn test_multi_choice_dialog_mouse_click_selects_option() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-mouse-select".into(),
        title: "Mouse Select Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
        ],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let _ = d.view();
    let _ = d.position();

    d.selected = SELECTION_NONE;
    let click_y = d.content_abs_row + d.clickables[0].start_row;
    let _ = d.handle_mouse_click(d.content_abs_col + 5, click_y);
    assert_eq!(d.selected, 0);

    let click_y = d.content_abs_row + d.clickables[1].start_row;
    let _ = d.handle_mouse_click(d.content_abs_col + 5, click_y);
    assert_eq!(d.selected, 1);
}

#[test]
fn test_multi_choice_dialog_mouse_click_skip_button() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-mouse-skip".into(),
        title: "Mouse Skip Button Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let _ = d.view();
    let _ = d.position();

    let click_x = d.content_abs_col + d.secondary_btn_col + 1;
    let click_y = d.content_abs_row + d.btn_row;
    let cmd = d.handle_mouse_click(click_x, click_y);
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert!(result_msg.result.is_skipped);
}

#[test]
fn test_multi_choice_dialog_mouse_click_continue_button() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-mouse-continue".into(),
        title: "Mouse Continue Button Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = 0;
    let _ = d.view();
    let _ = d.position();

    let click_x = d.content_abs_col + d.primary_btn_col + 1;
    let click_y = d.content_abs_row + d.btn_row;
    let cmd = d.handle_mouse_click(click_x, click_y);
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert_eq!(result_msg.result.option_id, "opt1");
}

#[test]
fn test_multi_choice_dialog_mouse_click_multi_row_option() {
    let _g = styles::test_lock();
    let long_label =
        "This is a very long option label that should wrap to multiple lines. ".repeat(3);
    let config = MultiChoiceConfig {
        dialog_id: "test-mouse-multirow".into(),
        title: "Multi-Row Option Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "long".into(),
                label: long_label,
                value: "long-value".into(),
            },
            MultiChoiceOption {
                id: "short".into(),
                label: "Short".into(),
                value: "short-value".into(),
            },
        ],
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 80, 40);
    let _ = d.view();
    let _ = d.position();

    if !d.clickables.is_empty() && d.clickables[0].end_row > d.clickables[0].start_row {
        let click_y = d.content_abs_row + d.clickables[0].start_row + 1;
        let _ = d.handle_mouse_click(d.content_abs_col + 5, click_y);
        assert_eq!(d.selected, 0);
    }
}

#[test]
fn test_multi_choice_dialog_truncate_with_ellipsis_end() {
    let _g = styles::test_lock();
    let tests = [
        ("text fits exactly", "Hello", 5, "Hello"),
        ("text fits with room", "Hi", 10, "Hi"),
        ("text needs truncation", "Hello World", 8, "Hello..."),
        ("very short max width", "Hello", 3, "..."),
        ("max width too small for ellipsis", "Hello", 2, "..."),
    ];
    for (name, text, max_width, expected) in tests {
        let result = truncate_with_ellipsis_end(text, max_width);
        assert_eq!(result, expected, "{name}");
    }
}

#[test]
fn test_multi_choice_dialog_custom_labels_not_overwritten() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-custom-labels".into(),
        title: "Custom Labels Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        secondary_label: "No Thanks".into(),
        primary_label: "Proceed".into(),
        custom_placeholder: "Enter your own...".into(),
        ..Default::default()
    };

    let d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.config.secondary_label, "No Thanks");
    assert_eq!(d.config.primary_label, "Proceed");
    assert_eq!(d.config.custom_placeholder, "Enter your own...");
}

#[test]
fn test_multi_choice_dialog_help_text_with_options() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-help-options".into(),
        title: "Help Text Test".into(),
        options: vec![
            MultiChoiceOption {
                id: "opt1".into(),
                label: "Option 1".into(),
                value: "value1".into(),
            },
            MultiChoiceOption {
                id: "opt2".into(),
                label: "Option 2".into(),
                value: "value2".into(),
            },
        ],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let view = d.view();
    assert!(view.contains("1-3"));
    assert!(view.contains("select"));
}

#[test]
fn test_multi_choice_dialog_help_text_no_options() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-help-no-options".into(),
        title: "Help Text No Options Test".into(),
        options: vec![],
        allow_custom: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    let view = d.view();
    assert!(view.contains("navigate"));
}

#[test]
fn test_multi_choice_dialog_empty_custom_falls_back_to_skip() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-empty-custom-skip".into(),
        title: "Empty Custom Fallback Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        allow_secondary: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("   ");

    let cmd = d.submit_primary();
    assert!(!cmd.is_none());

    let msgs = testutil::collect_msgs(cmd);
    let result_msg = testutil::find_msg::<MultiChoiceResultMsg>(&msgs).expect("result msg");
    assert!(result_msg.result.is_skipped);
}

#[test]
fn test_multi_choice_dialog_empty_custom_no_skip_no_op() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-empty-custom-no-skip".into(),
        title: "Empty Custom No Skip Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        allow_secondary: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_CUSTOM;
    d.custom_input.set_value("");

    let cmd = d.submit_primary();
    assert!(cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_no_selection_no_skip_no_op() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-no-selection-no-skip".into(),
        title: "No Selection No Skip Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_secondary: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);
    d.selected = SELECTION_NONE;

    let cmd = d.submit_primary();
    assert!(cmd.is_none());
}

#[test]
fn test_multi_choice_dialog_custom_input_focus() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-custom-focus".into(),
        title: "Custom Focus Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    d.selected = 0;
    d.update_focus();

    d.selected = SELECTION_CUSTOM;
    d.update_focus();

    d.selected = 0;
    d.update_focus();
}

#[test]
fn test_multi_choice_dialog_navigation_without_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-nav-no-custom".into(),
        title: "Navigation Without Custom Test".into(),
        options: vec![MultiChoiceOption {
            id: "opt1".into(),
            label: "Option 1".into(),
            value: "value1".into(),
        }],
        allow_custom: false,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.selected, SELECTION_NONE);

    d.select_next();
    assert_eq!(d.selected, 0);
    d.select_next();
    assert_eq!(d.selected, SELECTION_NONE);
    d.select_previous();
    assert_eq!(d.selected, 0);
}

#[test]
fn test_multi_choice_dialog_navigation_only_custom() {
    let _g = styles::test_lock();
    let config = MultiChoiceConfig {
        dialog_id: "test-nav-only-custom".into(),
        title: "Navigation Only Custom Test".into(),
        options: vec![],
        allow_custom: true,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    assert_eq!(d.selected, SELECTION_NONE);

    d.select_next();
    assert_eq!(d.selected, SELECTION_CUSTOM);
    d.select_next();
    assert_eq!(d.selected, SELECTION_NONE);
    d.select_previous();
    assert_eq!(d.selected, SELECTION_CUSTOM);
}

#[test]
fn test_index_to_display_num() {
    let _g = styles::test_lock();
    let tests = [(0, 1), (1, 2), (8, 9), (9, 0), (10, 11)];
    for (idx, expected) in tests {
        assert_eq!(index_to_display_num(idx), expected);
    }
}

#[test]
fn test_format_key_range() {
    let _g = styles::test_lock();
    let tests = [
        (1, "1"),
        (2, "1-2"),
        (5, "1-5"),
        (9, "1-9"),
        (10, "0-9"),
        (11, "0-9"),
    ];
    for (num_options, expected) in tests {
        assert_eq!(format_key_range(num_options), expected);
    }
}

#[test]
fn test_multi_choice_dialog_number_shortcuts_tenth_option() {
    let _g = styles::test_lock();
    let options = (1..=10)
        .map(|i| MultiChoiceOption {
            id: format!("opt{i}"),
            label: format!("Option {i}"),
            value: format!("value{i}"),
        })
        .collect();
    let config = MultiChoiceConfig {
        dialog_id: "test-tenth-option".into(),
        title: "Tenth Option Test".into(),
        options,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 40);

    let _ = d.update(text_key("1"));
    assert_eq!(d.selected, 0);
    let _ = d.update(text_key("9"));
    assert_eq!(d.selected, 8);
    let _ = d.update(text_key("0"));
    assert_eq!(d.selected, 9);
}

#[test]
fn test_multi_choice_dialog_help_text_ten_options() {
    let _g = styles::test_lock();
    let options = (1..=10)
        .map(|i| MultiChoiceOption {
            id: format!("opt{i}"),
            label: format!("Option {i}"),
            value: format!("value{i}"),
        })
        .collect();
    let config = MultiChoiceConfig {
        dialog_id: "test-help-ten-options".into(),
        title: "Ten Options Help Test".into(),
        options,
        ..Default::default()
    };

    let mut d = new_multi_choice_dialog_inner(config);
    let _ = Sizeable::set_size(&mut d, 100, 50);
    let view = d.view();
    assert!(view.contains("0-9"));
    assert!(view.contains("select"));
}
