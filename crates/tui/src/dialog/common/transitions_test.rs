//! Port of `docker-agent/pkg/tui/dialog/common/transitions_test.go`.

use super::multi_choice::{
    new_multi_choice_dialog, MultiChoiceConfig, MultiChoiceOption, MultiChoiceResult,
    MultiChoiceResultMsg,
};
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::internal::testutil;
use crate::styles;
use crate::tea::{self, KeyMod, KeyPressMsg, Msg, PasteMsg, QuitMsg, KEY_ENTER, KEY_ESCAPE};

#[test]
fn test_multi_choice_result_sequence() {
    let _g = styles::test_lock();
    let cases: Vec<(&str, Vec<Msg>, MultiChoiceResult)> = vec![
        (
            "skip",
            vec![tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE))],
            MultiChoiceResult {
                option_id: "skip".into(),
                is_skipped: true,
                ..Default::default()
            },
        ),
        (
            "option",
            vec![
                tea::msg(KeyPressMsg::rune('1')),
                tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)),
            ],
            MultiChoiceResult {
                option_id: "one".into(),
                value: "first".into(),
                ..Default::default()
            },
        ),
        (
            "paste",
            vec![
                tea::msg(PasteMsg {
                    content: "  custom  ".into(),
                }),
                tea::msg(KeyPressMsg::new(KEY_ENTER, KeyMod::NONE)),
            ],
            MultiChoiceResult {
                option_id: "custom".into(),
                value: "custom".into(),
                is_custom: true,
                ..Default::default()
            },
        ),
        (
            "cancel",
            vec![tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE))],
            MultiChoiceResult {
                is_cancelled: true,
                ..Default::default()
            },
        ),
        (
            "cancel custom",
            vec![
                tea::msg(PasteMsg {
                    content: "discard".into(),
                }),
                tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE)),
            ],
            MultiChoiceResult {
                is_cancelled: true,
                ..Default::default()
            },
        ),
    ];

    for (name, inputs, result) in cases {
        let mut d = new_multi_choice_dialog(MultiChoiceConfig {
            dialog_id: "sequence".into(),
            title: "Choose".into(),
            options: vec![MultiChoiceOption {
                id: "one".into(),
                label: "One".into(),
                value: "first".into(),
            }],
            allow_custom: true,
            allow_secondary: true,
            ..Default::default()
        });
        let mut cmd = tea::Cmd::none();
        for input in inputs {
            cmd = d.update(input);
        }
        let steps = testutil::sequence_commands(cmd);
        assert_eq!(steps.len(), 2, "{name}");
        let mut steps = steps.into_iter();
        let close = testutil::run_cmd(steps.next().unwrap())
            .expect("close dialog msg")
            .downcast::<CloseDialogMsg>()
            .unwrap();
        assert_eq!(*close, CloseDialogMsg::default(), "{name}");
        let result_msg = testutil::run_cmd(steps.next().unwrap())
            .expect("result msg")
            .downcast::<MultiChoiceResultMsg>()
            .unwrap();
        assert_eq!(
            *result_msg,
            MultiChoiceResultMsg {
                dialog_id: "sequence".into(),
                result: result.clone(),
            },
            "{name}"
        );
    }
}

#[test]
fn test_multi_choice_quit_does_not_send_result() {
    let _g = styles::test_lock();
    let mut d = new_multi_choice_dialog(MultiChoiceConfig {
        allow_custom: true,
        ..Default::default()
    });
    let _ = d.update(tea::msg(PasteMsg {
        content: "unfinished".into(),
    }));
    let cmd = d.update(tea::msg(KeyPressMsg::new('c' as u32, KeyMod::CTRL)));
    assert!(!cmd.is_none());
    let msg = testutil::run_cmd(cmd).expect("quit msg");
    assert!(msg.is::<QuitMsg>());
}
