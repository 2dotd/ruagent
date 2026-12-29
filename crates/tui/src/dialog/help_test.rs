use crate::ansi;
use crate::bubbles::key::Binding;
use crate::core::layout::Model;
use crate::dialog::help_search::{match_shortcuts, HelpSpan};
use crate::lipgloss;
use crate::styles;
use crate::tea::{Key, KeyMod, KeyPressMsg, PasteMsg, WindowSizeMsg, KEY_BACKSPACE, KEY_END};

use super::{render_help_text, HelpDialog, HelpSection};

#[test]
fn help_section_spacing() {
    let up = Binding::new().with_keys(&["up"]).with_help("", "Move up");
    let down = Binding::new()
        .with_keys(&["down"])
        .with_help("", "Move down");
    let mut d = HelpDialog::new_inner(vec![
        HelpSection {
            title: "Picker".to_string(),
            note: "Type to filter.".to_string(),
            bindings: vec![up.clone(), down],
        },
        HelpSection {
            title: "Dialog".to_string(),
            note: "No shortcuts here.".to_string(),
            bindings: Vec::new(),
        },
        HelpSection {
            title: "Navigation".to_string(),
            note: String::new(),
            bindings: vec![up],
        },
    ]);

    let rows: Vec<String> = d
        .render_content(40, 25)
        .into_iter()
        .map(|line| {
            ansi::strip(&line)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            "Help",
            "",
            "> Search...",
            &"─".repeat(40),
            "Picker",
            "",
            "Type to filter.",
            "",
            "up Move up",
            "down Move down",
            "",
            "",
            "Dialog",
            "",
            "No shortcuts here.",
            "",
            "",
            "Navigation",
            "",
            "up Move up",
        ]
    );
}

#[test]
fn help_matches_visible_text() {
    let mk =
        |desc: &str, keys: &[&str]| Binding::new().with_keys(keys).with_help("invisible", desc);
    let weak = mk("Annex the draft", &["a"]);
    let strong = mk("Next tab", &["ctrl+n", "alt+right"]);
    let exact_desc = mk("alt+right", &["b"]);
    let previous = mk("Previous tab", &["ctrl+p"]);
    let disabled = mk("Next tab", &["f24"]).with_disabled();
    let sections = vec![
        HelpSection {
            title: "Composer".to_string(),
            note: String::new(),
            bindings: vec![weak.clone(), exact_desc.clone(), disabled],
        },
        HelpSection {
            title: "Tabs".to_string(),
            note: "After leaving history search.".to_string(),
            bindings: vec![strong.clone(), previous.clone()],
        },
        HelpSection {
            title: "Open dialog".to_string(),
            note: "Use the underlying controls.".to_string(),
            bindings: Vec::new(),
        },
    ];

    let cases = [
        ("nex", vec![1, 0], vec![strong.clone(), weak]),
        (
            "alt+right",
            vec![1, 0],
            vec![strong.clone(), exact_desc.clone()],
        ),
        ("ALT+R", vec![0, 1], vec![exact_desc, strong.clone()]),
        ("ctrln", vec![1], vec![strong.clone()]),
        ("tabs next", vec![1], vec![strong.clone()]),
        ("history ctrl+p", vec![1], vec![previous.clone()]),
        ("tabs history", vec![1], vec![strong, previous]),
        ("underlying", vec![2], vec![]),
        ("invisible", vec![], vec![]),
        ("ntb", vec![], vec![]),
        ("tabs backups", vec![], vec![]),
        ("f24", vec![], vec![]),
    ];

    for (query, want_sections, want_bindings) in cases {
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut got_sections = Vec::new();
        let mut got_bindings = Vec::new();
        for m in match_shortcuts(&sections, &words) {
            got_sections.push(m.section);
            for row in m.rows {
                got_bindings.push(row.binding);
            }
        }
        assert_eq!(got_sections, want_sections, "{query}");
        assert_eq!(got_bindings, want_bindings, "{query}");
    }
}

#[test]
fn help_highlights_match_sources() {
    let mut d = HelpDialog::new_inner(vec![HelpSection {
        title: "Tabs".to_string(),
        note: "After closing the dialog.".to_string(),
        bindings: vec![
            Binding::new()
                .with_keys(&["ctrl+n", "alt+right"])
                .with_help("", "next tab"),
            Binding::new()
                .with_keys(&["ctrl+p"])
                .with_help("", "Previous tab"),
        ],
    }]);

    let st = styles::current();
    let highlight = |style: &lipgloss::Style, text: &str| {
        style
            .clone()
            .foreground(st.highlight)
            .underline(true)
            .render(text)
    };
    let heading = st.bold_style.clone().foreground(st.accent).italic(true);

    let catalog = d.render_content(90, 15).join("\n");
    assert!(catalog.contains(&heading.render("Tabs")));
    assert!(catalog.contains(&st.highlight_white_style.render("ctrl+n, alt+right")));
    assert!(catalog.contains(&st.secondary_style.render("Next tab")));

    d.input.set_value("tabs dialog alt+right NEXT");
    let mixed = d.render_content(90, 15).join("\n");
    assert!(mixed.contains(&highlight(&heading, "Tabs")));
    assert!(mixed.contains(&highlight(&st.dialog_help_style, "dialog")));
    assert!(mixed.contains(&highlight(&st.highlight_white_style, "alt+right")));
    assert!(mixed.contains(&highlight(&st.secondary_style, "Next")));
    assert!(!ansi::strip(&mixed).contains("Previous tab"));

    d.input.set_value("closing");
    let whole_section = d.render_content(90, 15).join("\n");
    assert!(whole_section.contains(&highlight(&st.dialog_help_style, "closing")));
    assert!(ansi::strip(&whole_section).contains("Previous tab"));

    let lines = render_help_text(
        "Go to CAFÉ",
        3,
        &st.dialog_content_style,
        &[HelpSpan { start: 6, end: 11 }],
    );
    let len = lines.len();
    assert_eq!(
        &lines[len - 2..],
        &[
            highlight(&st.dialog_content_style, "CAF"),
            highlight(&st.dialog_content_style, "É"),
        ]
    );
}

#[test]
fn help_filter_leaves_results_visible_in_short_terminals() {
    let next = Binding::new()
        .with_keys(&["ctrl+n"])
        .with_help("", "Next tab");
    let mut d = HelpDialog::new_inner(vec![HelpSection {
        title: "Tabs".to_string(),
        note: "After closing the dialog.".to_string(),
        bindings: vec![next; 30],
    }]);
    let _ = d.update(Box::new(PasteMsg {
        content: "tabs".to_string(),
    }));
    for (width, height) in [(42, 15), (80, 16), (120, 24)] {
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let frame = d.view();
        let plain = ansi::strip(&frame);
        assert!(lipgloss::width(&frame) >= width * 9 / 10);
        assert!(lipgloss::width(&frame) <= width);
        assert_eq!(lipgloss::height(&frame), height * 95 / 100);
        assert!(plain.contains("> tabs"));
        assert!(plain.contains("After closing the dialog."));
        assert!(plain.contains("Next tab"));
        assert!(plain.contains("↑↓ scroll  Esc close"));
    }
}

#[test]
fn help_filter_keeps_scrolling_and_restores_catalog() {
    let mut d = HelpDialog::new_inner(vec![
        HelpSection {
            title: "Composer".to_string(),
            note: String::new(),
            bindings: vec![
                Binding::new()
                    .with_keys(&["j"])
                    .with_help("", "Jump to match"),
                Binding::new()
                    .with_keys(&["k"])
                    .with_help("", "Keep changes"),
                Binding::new()
                    .with_keys(&["q"])
                    .with_help("", "Queue a message"),
            ],
        },
        HelpSection {
            title: "Tabs".to_string(),
            note: "Use these to switch sessions.".to_string(),
            bindings: vec![Binding::new()
                .with_keys(&["ctrl+n"])
                .with_help("", "Next tab")],
        },
    ]);
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 18,
    }));
    let catalog = ansi::strip(&d.view());
    assert!(catalog.contains("Search..."));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_END, KeyMod::NONE))));
    assert!(d.scroll.scrollview.scroll_offset() > 0);
    assert!(ansi::strip(&d.view()).contains("Next tab"));

    for (letter, want) in [
        ('j', "Jump to match"),
        ('k', "Keep changes"),
        ('q', "Queue a message"),
    ] {
        let _ = d.update(Box::new(KeyPressMsg(Key::rune(letter))));
        assert_eq!(d.scroll.scrollview.scroll_offset(), 0);
        let v = ansi::strip(&d.view());
        assert!(v.contains(want));
        assert!(!v.contains("Next tab"));
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_BACKSPACE, KeyMod::NONE))));
        assert_eq!(ansi::strip(&d.view()), catalog);
    }

    let _ = d.update(Box::new(PasteMsg {
        content: "ZZZ".to_string(),
    }));
    assert!(ansi::strip(&d.view()).contains("No matching shortcuts."));
    let _ = d.update(Box::new(KeyPressMsg(Key::new('h' as u32, KeyMod::CTRL))));
    assert_eq!(d.input.value(), "ZZ");
    let _ = d.update(Box::new(KeyPressMsg(Key::new('u' as u32, KeyMod::CTRL))));
    assert_eq!(ansi::strip(&d.view()), catalog);
}
