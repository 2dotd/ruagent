//! Port of `dead_copy_icons_test.go`.

use crate::ansi;
use crate::components::markdown;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg};

use super::new_model;

#[test]
fn code_block_copy_icons_are_never_dead() {
    type Case = (&'static str, fn(&mut super::super::Model), bool);
    let cases: &[Case] = &[
        (
            "reasoning block renders no copy icon",
            |m| {
                m.append_reasoning(
                    "root",
                    "Let me think.\n\n```go\nx := 1\n```\n\nDone thinking.",
                );
            },
            false,
        ),
        (
            "shell output copy icon is clickable",
            |m| {
                m.add_shell_output_message("total 0\ndrwxr-xr-x 2 x x 64 Jan 1 .");
            },
            true,
        ),
        (
            "welcome message copy icon is clickable",
            |m| {
                m.add_welcome_message("Hello\n\n```bash\nrun me\n```\n");
            },
            true,
        ),
    ];

    for (name, setup, want_icon) in cases {
        let mut m = new_model(80, 40);
        m.set_size(80, 40);
        setup(&mut m);
        m.render_dirty = true;
        let _ = m.view();
        m.ensure_all_items_rendered();

        let mut found = false;
        let lines = m.rendered_lines.clone();
        for (line, rendered) in lines.iter().enumerate() {
            let plain = ansi::strip(rendered);
            let Some((before, _)) = plain.split_once(markdown::CODE_BLOCK_COPY_ICON) else {
                continue;
            };
            found = true;
            let start = ansi::string_width(before);
            let width = ansi::string_width(markdown::CODE_BLOCK_COPY_ICON);
            for col in start..start + width {
                let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
                    x: col as i32,
                    y: line as i32,
                    button: MouseButton::Left,
                    ..Default::default()
                })));
                assert!(
                    !cmd.is_none(),
                    "{name}: copy icon click at line={line} col={col} must copy (plain={plain:?})"
                );
            }
        }
        assert_eq!(found, *want_icon, "{name}: copy icon presence mismatch");
    }
}
