//! Port of `docker-agent/pkg/tui/dialog/settings_layout_test.go`.

use std::sync::Arc;

use super::settings_test::new_test_settings_dialog;
use super::{
    new_settings_dialog, SettingsDialog, ROW_POSITION, ROW_RESTORE_TABS, ROW_SHOW_BANNER,
    ROW_THEME, ROW_USAGE, ROW_YOLO, SETTINGS_TAB_LABELS, TAB_APPEARANCE, TAB_BEHAVIOR, TAB_COUNT,
    TAB_NOTIFICATIONS,
};
use crate::ansi;
use crate::core::layout::Model;
use crate::dialog::common::dialog::Dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::lipgloss;
use crate::messages::{LayoutSettings, Preferences, PreviewLayoutMsg, SendMode, SidebarPosition};
use crate::styles::{self, ThemeSettings, UserConfigStore};
use crate::tea::{
    Key, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, WindowSizeMsg, KEY_DOWN, KEY_END,
    KEY_HOME, KEY_LEFT, KEY_RIGHT, KEY_SPACE, KEY_TAB, KEY_UP,
};
use crate::testutil::assert_golden;

fn settings_plain_text(view: &str) -> String {
    ansi::strip(view)
        .replace('│', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn settings_tab_click(d: &mut SettingsDialog, label: &str) -> MouseClickMsg {
    let view = ansi::strip(&d.view());
    let lines: Vec<&str> = view.split('\n').collect();
    let (row, col) = d.position();
    let tz = d.title_zone_height().unwrap_or(3) as usize;
    let x = lines[tz].find(label).expect("tab label not found");
    let x_w = lipgloss::width(&lines[tz][..x]) as i32;
    MouseClickMsg(Mouse {
        x: col + x_w,
        y: row + tz as i32,
        button: MouseButton::Left,
        ..Default::default()
    })
}

#[test]
fn settings_dialog_fits_terminal() {
    let _guard = styles::test_lock();
    for (width, height) in [
        (30, 18),
        (36, 14),
        (36, 16),
        (36, 18),
        (48, 18),
        (60, 24),
        (80, 24),
        (100, 50),
        (140, 60),
    ] {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        for tab in 0..TAB_COUNT {
            d.tab = tab;
            for row in 0..d.row_count() {
                if !d.selectable(tab, row) {
                    continue;
                }
                d.selected[tab] = row;
                let view = d.view();
                assert!(
                    lipgloss::width(&view) <= width,
                    "{width}x{height} tab {tab} row {row}"
                );
                assert!(
                    lipgloss::height(&view) <= height,
                    "{width}x{height} tab {tab} row {row}"
                );
                assert!(
                    ansi::strip(&d.body.view()).contains('›'),
                    "focused row must remain visible: {width}x{height} tab {tab} row {row}"
                );
                assert!(settings_plain_text(&view).contains("esc cancel"));
                assert_eq!(view, d.view());
            }
        }
    }
}

#[test]
fn settings_dialog_scrolls_and_resizes() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 24,
    }));
    let _ = d.view();
    assert_eq!(d.body.scroll_offset(), 0);
    assert!(!ansi::strip(&d.body.view()).contains("Pin user message"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_END, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› [ ] Pin user message"));
    assert!(d.body.scroll_offset() > 0);

    let _ = d.update(Box::new(WindowSizeMsg {
        width: 48,
        height: 18,
    }));
    let view = d.view();
    assert!(ansi::strip(&view).contains("Pin user message"));
    assert!(lipgloss::height(&view) <= 18);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_HOME, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› Theme"));
    assert_eq!(d.body.scroll_offset(), 0);

    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 60,
    }));
    let view = d.view();
    assert!(ansi::strip(&view).contains("Pin user message"));
    assert!(!ansi::strip(&view).contains("Layout preview"));
}

#[test]
fn settings_dialog_compact_preview_preserves_live_updates() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 24,
    }));
    d.selected[TAB_APPEARANCE] = ROW_POSITION;
    assert!(!ansi::strip(&d.view()).contains("│input"));
    assert!(!ansi::strip(&d.body.view()).contains("chat"));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert_eq!(preview.layout.sidebar_position, SidebarPosition::Left);
    assert!(ansi::strip(&d.view()).contains("‹ Left ›"));
}

#[test]
fn settings_dialog_send_mode_focus() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› ● Steer"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    let view = ansi::strip(&d.view());
    assert!(view.contains("● Steer"));
    assert!(!view.contains("› ● Steer"));
    assert!(view.contains("› [ ] Auto-approve"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› ● Queue"));
}

#[test]
fn settings_dialog_contextual_help() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let view = ansi::strip(&d.view());
    assert!(view.contains("enter open"));
    assert!(!view.contains("Theme changes save immediately"));
    assert!(!view.contains("Changes are saved only when applied."));
    d.selected[TAB_APPEARANCE] = ROW_POSITION;
    assert!(ansi::strip(&d.view()).contains("enter apply"));

    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_RESTORE_TABS;
    assert!(ansi::strip(&d.view()).contains("Takes effect on the next launch."));

    d.selected[TAB_BEHAVIOR] = ROW_YOLO;
    for (width, height) in [(80, 24), (36, 16), (30, 18), (36, 14)] {
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
        assert!(d.confirm_yolo);
        assert!(!d.current.yolo);
        let view = ansi::strip(&d.view());
        assert!(settings_plain_text(&view).contains("enter confirm"));
        assert!(settings_plain_text(&view).contains("Press again to enable."));
        assert!(lipgloss::height(&view) <= height);
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
        assert!(d.current.yolo);
        assert!(ansi::strip(&d.view()).contains("enter apply"));
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    }
}

#[test]
fn settings_dialog_wraps_long_values() {
    let _guard = styles::test_lock();
    let d = new_test_settings_dialog(LayoutSettings::default());
    let value = format!("registry.example.com/{}:latest", "界".repeat(40));
    for width in [28, 42, 64] {
        let row = d.render_selector_row(ROW_THEME, "Theme", &value, width);
        assert!(lipgloss::width(&row) <= width as usize);
        let plain: String = ansi::strip(&row).split_whitespace().collect();
        assert!(plain.contains(&value));
    }
}

#[test]
fn settings_dialog_queue_visible_in_short_terminal() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 36,
        height: 18,
    }));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› ● Queue"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_LEFT, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("› ● Steer"));
}

#[test]
fn settings_dialog_group_heading_fits_narrow_terminal() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 36,
        height: 18,
    }));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert!(ansi::strip(&d.view()).contains("── While agent is work"));
}

#[test]
fn settings_dialog_rendering_does_not_change_preferences() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let original = d.current.clone();
    for tab in 0..TAB_COUNT {
        d.tab = tab;
        for row in 0..d.row_count() {
            d.selected[tab] = row;
            let cmd = d.update(Box::new(WindowSizeMsg {
                width: 40,
                height: 20,
            }));
            assert!(cmd.is_none());
            let _ = d.view();
            let _ = d.position();
            assert_eq!(original, d.current);
            assert_eq!(original, d.original);
        }
    }
}

#[test]
fn settings_dialog_fits_content() {
    let _guard = styles::test_lock();
    for (width, height, dialog_width, dialog_height) in
        [(80, 24, 76, 24), (100, 40, 95, 34), (140, 50, 128, 34)]
    {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        for tab in 0..TAB_COUNT {
            d.tab = tab;
            let view = d.view();
            assert_eq!(lipgloss::width(&view), dialog_width);
            assert_eq!(lipgloss::height(&view), dialog_height);
            assert!(!view.contains("Changes are saved only when applied."));
            assert!(ansi::strip(&view).contains("Appearance"));
            assert!(ansi::strip(&view).contains("Notifications"));
            if tab == TAB_BEHAVIOR {
                assert!(ansi::strip(&view).contains("● Steer  send to the working agent mid-turn"));
            }
        }
        d.tab = TAB_BEHAVIOR;
        d.selected[TAB_BEHAVIOR] = ROW_YOLO;
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
        let view = d.view();
        assert_eq!(lipgloss::height(&view), dialog_height);
        assert!(view.contains("Press again to enable."));
    }
}

#[test]
fn settings_dialog_roomy_layout() {
    let _guard = styles::test_lock();
    for (width, height) in [(100, 40), (140, 50)] {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let view = ansi::strip(&d.view());
        assert!(!d.body.needs_scrollbar());
        assert!(view.contains("Sidebar position"));
        assert!(view.contains("Show startup banner"));
        assert!(!ansi::strip(&d.body.view()).contains("Layout preview"));
        assert!(!ansi::strip(&d.body.view()).contains("chat"));
        if width == 140 {
            assert!(view.contains("‹ default ›     Layout preview"));
            assert!(view.find("Layout preview").unwrap() > view.find("Theme").unwrap());
            assert!(view.contains("\n│     Section spacing"));
        } else {
            assert!(!view.contains("Layout preview"));
        }
    }
}

#[test]
fn settings_dialog_resize_preserves_focused_control() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_SHOW_BANNER;
    let original = d.current.clone();
    for (width, height) in [(140, 50), (80, 24), (100, 40), (140, 50)] {
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let view = ansi::strip(&d.view());
        assert!(view.contains("› [x] Show startup banner"));
        assert_eq!(original, d.current);
        assert_eq!(ROW_SHOW_BANNER, d.selected[TAB_APPEARANCE]);
    }
}

#[derive(Default)]
struct DefaultThemeStore;
impl UserConfigStore for DefaultThemeStore {
    fn get(&self) -> ThemeSettings {
        ThemeSettings::default()
    }
    fn load(&self) -> Result<ThemeSettings, String> {
        Ok(ThemeSettings::default())
    }
    fn save_theme(&self, _theme: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn settings_dialog_snapshots() {
    let _guard = styles::test_lock();
    styles::set_user_config_store(Some(Arc::new(DefaultThemeStore)));
    let original = styles::current().theme.clone();
    struct Reset(Arc<styles::Theme>);
    impl Drop for Reset {
        fn drop(&mut self) {
            styles::apply_theme(Some(Arc::clone(&self.0)));
            styles::set_user_config_store(None);
        }
    }
    let _reset = Reset(original);

    for theme_ref in ["default", "default-light"] {
        styles::apply_theme_ref(theme_ref);
        for (width, height) in [(80, 24), (100, 40), (140, 50)] {
            let mut d = new_test_settings_dialog(LayoutSettings::default());
            let _ = d.update(Box::new(WindowSizeMsg { width, height }));
            for (tab, name) in SETTINGS_TAB_LABELS.iter().enumerate() {
                d.tab = tab;
                let actual = format!("{}\n", ansi::strip(&d.view()));
                let golden_name = format!("settings-{width}x{height}-{name}");
                assert_golden("src/dialog/testdata", &golden_name, &actual);
            }
        }
    }
}

#[test]
fn settings_dialog_wide_short_terminal() {
    let _guard = styles::test_lock();
    for show_plans in [false, true] {
        let mut d = new_test_settings_dialog(LayoutSettings {
            show_plans,
            ..Default::default()
        });
        for height in 14..=28 {
            let _ = d.update(Box::new(WindowSizeMsg { width: 140, height }));
            let view = d.view();
            assert!(lipgloss::height(&view) <= height);
            assert!(settings_plain_text(&view).contains("esc cancel"));
        }
    }
}

#[test]
fn settings_dialog_spacing_does_not_force_scrolling() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    for height in 36..=60 {
        let _ = d.update(Box::new(WindowSizeMsg { width: 100, height }));
        let view = d.view();
        assert!(!d.body.needs_scrollbar());
        assert!(ansi::strip(&view).contains("Pin user message"));
    }
}

#[test]
fn settings_dialog_chat_display_rows_are_contiguous() {
    let _guard = styles::test_lock();
    for (width, height) in [(80, 24), (100, 40), (140, 50)] {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let _ = d.view();
        let content = d.render_body(d.body.content_width());
        let mut found = false;
        for (i, line) in content.lines.iter().enumerate() {
            if !line.contains("Split diff view") {
                continue;
            }
            assert!(content.lines.len() - i >= 5);
            assert!(content.lines[i + 1].contains("Expand thinking by default"));
            assert!(content.lines[i + 2].contains("Hide tool results by default"));
            assert!(content.lines[i + 3].contains("Render images"));
            assert!(content.lines[i + 4].contains("Show startup banner"));
            found = true;
            break;
        }
        assert!(found, "Chat display settings are missing");
    }
}

#[test]
fn settings_dialog_blank_lines_only_between_sections() {
    let _guard = styles::test_lock();
    for (width, height) in [(80, 24), (100, 40), (140, 50)] {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        for tab in 0..TAB_COUNT {
            d.tab = tab;
            let _ = d.view();
            let content = d.render_body(d.body.content_width());
            for (i, line) in content.lines.iter().enumerate() {
                if !line.trim().is_empty() {
                    continue;
                }
                let mut next = i + 1;
                while next < content.lines.len() && content.lines[next].trim().is_empty() {
                    next += 1;
                }
                assert!(next < content.lines.len());
                assert!(ansi::strip(&content.lines[next]).starts_with("── "));
            }
        }
    }
}

#[test]
fn settings_dialog_title_spacing() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let view = ansi::strip(&d.view());
    let lines: Vec<&str> = view.split('\n').collect();
    assert!(lines[1].contains("Settings"));
    assert!(lines[2]
        .trim_matches(|c: char| c == '│' || c.is_whitespace())
        .is_empty());
    assert!(lines[3].contains("Appearance"));
}

#[test]
fn settings_dialog_keeps_size_across_categories() {
    let _guard = styles::test_lock();
    for show_visuals in [true, false] {
        let mut d_box = new_settings_dialog(
            Preferences {
                send_mode: SendMode::Steer,
                ..Default::default()
            },
            show_visuals,
        );
        let d = d_box.as_any_mut().downcast_mut::<SettingsDialog>().unwrap();
        for (width, height) in [(36, 18), (80, 24), (100, 40), (140, 50)] {
            let _ = d.update(Box::new(WindowSizeMsg { width, height }));
            let view = d.view();
            let (w, h) = (lipgloss::width(&view), lipgloss::height(&view));
            let (row, col) = d.position();
            for _ in 0..TAB_COUNT {
                let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
                let view = d.view();
                assert_eq!(lipgloss::width(&view), w);
                assert_eq!(lipgloss::height(&view), h);
                assert_eq!(d.position(), (row, col));
            }
            let labels = if width == 36 {
                ["App", "Beh", "Notif"]
            } else {
                SETTINGS_TAB_LABELS
            };
            for label in labels {
                let click = settings_tab_click(d, label);
                let _ = d.update(Box::new(click));
                assert_eq!(lipgloss::height(&d.view()), h);
                assert_eq!(d.position(), (row, col));
            }
        }
    }
}

#[test]
fn settings_dialog_clickable_tabs() {
    let _guard = styles::test_lock();
    for (width, height) in [(36, 18), (80, 24), (140, 50)] {
        let mut d = new_test_settings_dialog(LayoutSettings::default());
        let _ = d.update(Box::new(WindowSizeMsg { width, height }));
        let labels = if width == 36 {
            ["App", "Beh", "Notif"]
        } else {
            SETTINGS_TAB_LABELS
        };
        d.selected[TAB_APPEARANCE] = ROW_USAGE;
        for tab in [TAB_BEHAVIOR, TAB_NOTIFICATIONS, TAB_APPEARANCE] {
            let before = d.current.clone();
            let click = settings_tab_click(&mut d, labels[tab]);
            let cmd = d.update(Box::new(click));
            assert!(cmd.is_none());
            assert_eq!(d.tab, tab);
            assert_eq!(d.current, before);
        }
        assert_eq!(d.selected[TAB_APPEARANCE], ROW_USAGE);
    }
}

#[test]
fn settings_dialog_tab_click_cancels_pending_confirmation() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_YOLO;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(d.confirm_yolo);
    let click = settings_tab_click(&mut d, "Notifications");
    let _ = d.update(Box::new(click));
    assert!(!d.confirm_yolo);
    assert!(!d.current.yolo);
}

#[test]
fn settings_dialog_ignores_clicks_outside_tabs() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let click = settings_tab_click(&mut d, "Behavior");
    for msg in [
        MouseClickMsg(Mouse {
            x: click.0.x,
            y: click.0.y,
            button: MouseButton::Right,
            ..Default::default()
        }),
        MouseClickMsg(Mouse {
            x: click.0.x,
            y: click.0.y - 1,
            button: MouseButton::Left,
            ..Default::default()
        }),
        MouseClickMsg(Mouse {
            x: click.0.x,
            y: click.0.y + 1,
            button: MouseButton::Left,
            ..Default::default()
        }),
        MouseClickMsg(Mouse {
            x: 0,
            y: click.0.y,
            button: MouseButton::Left,
            ..Default::default()
        }),
    ] {
        let cmd = d.update(Box::new(msg));
        assert!(cmd.is_none());
        assert_eq!(d.tab, TAB_APPEARANCE);
    }
}

#[test]
fn settings_dialog_very_short_confirmation_fits() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 24,
        height: 13,
    }));
    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_YOLO;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    let view = d.view();
    assert!(lipgloss::height(&view) <= 13);
    assert!(settings_plain_text(&view).contains("No confirmation. Press again to enable."));
    assert!(settings_plain_text(&view).contains("esc cancel"));
    assert!(!d.current.yolo);
}

#[test]
fn settings_dialog_tab_labels_use_display_width() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 57,
        height: 18,
    }));
    let view = ansi::strip(&d.view());
    assert!(view.contains("Appearance"));
    assert!(view.contains("Notifications"));
    let click = settings_tab_click(&mut d, "Notifications");
    let _ = d.update(Box::new(click));
    assert_eq!(d.tab, TAB_NOTIFICATIONS);
}

#[test]
fn settings_dialog_tab_click_after_resize() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.view();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 60,
        height: 20,
    }));
    let click = settings_tab_click(&mut d, "Behavior");
    let _ = d.update(Box::new(click));
    assert_eq!(d.tab, TAB_BEHAVIOR);

    let click = settings_tab_click(&mut d, "Behavior");
    let _ = d.update(Box::new(click));
    assert_eq!(d.tab, TAB_BEHAVIOR);

    let (row, col) = d.position();
    let view = ansi::strip(&d.view());
    let lines: Vec<&str> = view.split('\n').collect();
    let tz = d.title_zone_height().unwrap_or(3) as usize;
    let gap = lines[tz].find('·').unwrap();
    let _ = d.update(Box::new(MouseClickMsg(Mouse {
        x: col + lipgloss::width(&lines[tz][..gap]) as i32,
        y: row + tz as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(d.tab, TAB_BEHAVIOR);
}
