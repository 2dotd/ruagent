//! Port of `docker-agent/pkg/tui/dialog/settings_test.go`.

use super::{
    new_settings_dialog, render_layout_preview, step_value, visible_section_labels, SettingsDialog,
    PREVIEW_MAX_WIDTH, PREVIEW_MIN_WIDTH, ROW_ACTIVE_AGENTS, ROW_AGENTS, ROW_BACKGROUND_COMPACTION,
    ROW_BACKGROUND_COMPACTION_THRESHOLD, ROW_CACHE_STABLE_PROMPTS, ROW_FADE_SCROLL_EDGES,
    ROW_HIDE_SINGLE_TAB, ROW_INFO_MODE, ROW_KEEP_AWAKE, ROW_PLANS, ROW_POSITION, ROW_SESSION_PATH,
    ROW_SHOW_BANNER, ROW_SOUND, ROW_SOUND_THRESHOLD, ROW_SPACING, ROW_SPLIT_DIFF,
    ROW_STICKY_USER_MESSAGE, ROW_THEME, ROW_TODOS, ROW_TOOLS, ROW_TOP_MARGIN, ROW_USAGE,
    ROW_WARN_ON_CACHE_MISS, ROW_YOLO, SIDEBAR_POSITIONS, TAB_APPEARANCE, TAB_BEHAVIOR,
    TAB_NOTIFICATIONS,
};
use crate::ansi;
use crate::core::layout::Model;
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::internal::testutil::collect_msgs;
use crate::messages::{
    ApplySettingsMsg, CancelLayoutPreviewMsg, LayoutSettings, OpenThemePickerMsg, Preferences,
    PreviewLayoutMsg, SectionSpacing, SendMode, SidebarInfoMode, SidebarPosition,
};
use crate::styles;
use crate::tea::{
    Key, KeyMod, KeyPressMsg, WindowSizeMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_LEFT, KEY_RIGHT,
    KEY_SPACE, KEY_TAB, KEY_UP,
};

pub(super) fn new_test_settings_dialog(layout: LayoutSettings) -> SettingsDialog {
    let mut d_box = new_settings_dialog(
        Preferences {
            layout,
            send_mode: SendMode::Steer,
            split_diff_view: true,
            render_images: true,
            show_banner: true,
            fade_scroll_edges: true,
            tab_title_max_length: 20,
            sound_threshold: 10,
            ..Default::default()
        },
        true,
    );
    let _ = d_box.init();
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let any_box: Box<dyn std::any::Any> = d_box;
    *any_box.downcast::<SettingsDialog>().unwrap()
}

#[test]
fn settings_dialog_normalizes_values() {
    let _guard = styles::test_lock();
    let d = new_test_settings_dialog(LayoutSettings::default());
    assert_eq!(d.current.layout.sidebar_position, SidebarPosition::Right);
    assert_eq!(d.current.layout.sidebar_info_mode, SidebarInfoMode::Compact);
    assert!(!d.current.layout.show_plans);
}

#[test]
fn settings_dialog_keep_awake() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_KEEP_AWAKE;
    assert!(!d.current.keep_awake);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert!(d.current.keep_awake);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_LEFT, KeyMod::NONE))));
    assert!(!d.current.keep_awake);
}

#[test]
fn settings_dialog_navigation() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let down = KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE));
    let up = KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE));

    assert_eq!(d.selected[TAB_APPEARANCE], ROW_THEME);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_FADE_SCROLL_EDGES);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_POSITION);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_SPACING);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_INFO_MODE);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_SESSION_PATH);

    d.selected[TAB_APPEARANCE] = ROW_TOOLS;
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_PLANS);
    let _ = d.update(Box::new(down.clone()));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_TODOS);

    for _ in 0..20 {
        let _ = d.update(Box::new(down.clone()));
    }
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_STICKY_USER_MESSAGE);

    let _ = d.update(Box::new(up));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_TOP_MARGIN);
}

#[test]
fn settings_dialog_tab_switching() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    assert_eq!(d.tab, TAB_APPEARANCE);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert_eq!(d.tab, TAB_BEHAVIOR);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert_eq!(d.tab, TAB_NOTIFICATIONS);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert_eq!(d.tab, TAB_APPEARANCE);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::SHIFT))));
    assert_eq!(d.tab, TAB_NOTIFICATIONS);
}

#[test]
fn settings_dialog_without_visuals_tab() {
    let _guard = styles::test_lock();
    let mut d_box = new_settings_dialog(
        Preferences {
            send_mode: SendMode::Steer,
            layout: LayoutSettings {
                show_plans: true,
                ..Default::default()
            },
            ..Default::default()
        },
        false,
    );
    let _ = d_box.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let d = d_box.as_any_mut().downcast_mut::<SettingsDialog>().unwrap();
    assert_eq!(d.tab, TAB_APPEARANCE);

    let view = ansi::strip(&d.view());
    assert!(view.contains("Appearance"));
    assert!(!view.contains("Sidebar position"));
    assert!(!view.contains("Sidebar info mode"));
    assert!(!view.contains("Active agents only"));
    assert!(!view.contains("Plans"));
    assert!(view.contains("Split diff view"));
    assert!(view.contains("Fade scroll edges"));

    assert!(!d.selectable(TAB_APPEARANCE, ROW_INFO_MODE));
    assert!(!d.selectable(TAB_APPEARANCE, ROW_ACTIVE_AGENTS));
    assert!(!d.selectable(TAB_APPEARANCE, ROW_PLANS));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_FADE_SCROLL_EDGES);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_SPLIT_DIFF);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_FADE_SCROLL_EDGES);
    assert!(d.current.layout.show_plans);
}

#[test]
fn settings_dialog_cycles_position_and_previews() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_POSITION;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert_eq!(preview.layout.sidebar_position, SidebarPosition::Left);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(d.current.layout.sidebar_position, SidebarPosition::Top);

    d.current.layout.sidebar_position = SidebarPosition::Right;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_LEFT, KeyMod::NONE))));
    assert_eq!(d.current.layout.sidebar_position, SidebarPosition::Bottom);
}

#[test]
fn settings_dialog_cycles_spacing_and_previews() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    assert_eq!(d.current.layout.section_spacing, SectionSpacing::Normal);
    d.selected[TAB_APPEARANCE] = ROW_SPACING;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert_eq!(preview.layout.section_spacing, SectionSpacing::Relaxed);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(d.current.layout.section_spacing, SectionSpacing::Compact);

    d.current.layout.section_spacing = SectionSpacing::Normal;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_LEFT, KeyMod::NONE))));
    assert_eq!(d.current.layout.section_spacing, SectionSpacing::Compact);
}

#[test]
fn settings_dialog_cycles_info_mode_and_previews() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    assert_eq!(d.current.layout.sidebar_info_mode, SidebarInfoMode::Compact);
    d.selected[TAB_APPEARANCE] = ROW_INFO_MODE;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert_eq!(preview.layout.sidebar_info_mode, SidebarInfoMode::Detailed);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(d.current.layout.sidebar_info_mode, SidebarInfoMode::Compact);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_LEFT, KeyMod::NONE))));
    assert_eq!(
        d.current.layout.sidebar_info_mode,
        SidebarInfoMode::Detailed
    );
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<PreviewLayoutMsg>());
}

#[test]
fn settings_dialog_applies_info_mode() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_INFO_MODE;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert_eq!(
        applied.preferences.layout.sidebar_info_mode,
        SidebarInfoMode::Detailed
    );
}

#[test]
fn settings_dialog_escape_restores_info_mode() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_INFO_MODE;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(
        d.current.layout.sidebar_info_mode,
        SidebarInfoMode::Detailed
    );

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let cancel = msgs[1].downcast_ref::<CancelLayoutPreviewMsg>().unwrap();
    assert_eq!(cancel.original.sidebar_info_mode, SidebarInfoMode::Compact);
}

#[test]
fn settings_dialog_toggles_section() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_USAGE;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert!(preview.layout.hide_usage);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.layout.hide_usage);
}

#[test]
fn settings_dialog_plans_preview_and_apply() {
    let _guard = styles::test_lock();
    for initial in [false, true] {
        let mut d = new_test_settings_dialog(LayoutSettings {
            show_plans: initial,
            ..Default::default()
        });
        d.selected[TAB_APPEARANCE] = ROW_PLANS;

        let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
        let msgs = collect_msgs(cmd);
        assert_eq!(msgs.len(), 1);
        let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
        assert_eq!(preview.layout.show_plans, !initial);
        assert_eq!(d.current.layout, preview.layout);

        let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
        let msgs = collect_msgs(cmd);
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0].is::<CloseDialogMsg>());
        let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
        assert_eq!(applied.preferences.layout.show_plans, !initial);
    }
}

#[test]
fn settings_dialog_cancel_restores_plans() {
    let _guard = styles::test_lock();
    for initial in [false, true] {
        let mut d = new_test_settings_dialog(LayoutSettings {
            show_plans: initial,
            ..Default::default()
        });
        d.selected[TAB_APPEARANCE] = ROW_PLANS;
        let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
        assert_eq!(d.current.layout.show_plans, !initial);

        let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
        let msgs = collect_msgs(cmd);
        assert_eq!(msgs.len(), 2);
        let cancel = msgs[1].downcast_ref::<CancelLayoutPreviewMsg>().unwrap();
        assert_eq!(cancel.original, d.original.layout);
        assert_eq!(cancel.original.show_plans, initial);
    }
}

#[test]
fn settings_dialog_toggles_active_agents_only() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_ACTIVE_AGENTS;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert!(preview.layout.active_agents_only);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.layout.active_agents_only);
    assert!(ansi::strip(&d.view()).contains("Active agents only"));
}

#[test]
fn settings_dialog_active_agents_row_disabled_when_agents_hidden() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings {
        hide_agents: true,
        active_agents_only: true,
        ..Default::default()
    });
    assert!(!d.selectable(TAB_APPEARANCE, ROW_ACTIVE_AGENTS));

    d.selected[TAB_APPEARANCE] = ROW_AGENTS;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_TOOLS);
    assert!(ansi::strip(&d.view()).contains("Active agents only"));

    d.selected[TAB_APPEARANCE] = ROW_AGENTS;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.layout.hide_agents);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE))));
    assert_eq!(d.selected[TAB_APPEARANCE], ROW_ACTIVE_AGENTS);
}

#[test]
fn settings_dialog_toggles_session_path() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_SESSION_PATH;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    let preview = msgs[0].downcast_ref::<PreviewLayoutMsg>().unwrap();
    assert!(preview.layout.hide_session_path);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.layout.hide_session_path);
}

#[test]
fn settings_dialog_toggles_send_mode_without_preview() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    assert_eq!(d.tab, TAB_BEHAVIOR);
    assert_eq!(d.current.send_mode, SendMode::Steer);

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert!(cmd.is_none());
    assert_eq!(d.current.send_mode, SendMode::Queue);

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(d.current.send_mode, SendMode::Steer);
}

#[test]
fn settings_dialog_toggles_cache_stable_prompts() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_CACHE_STABLE_PROMPTS;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(cmd.is_none());
    assert!(d.current.cache_stable_prompts);
    assert!(ansi::strip(&d.view()).contains("Cache-stable dynamic prompts"));
}

#[test]
fn settings_dialog_background_compaction() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_BEHAVIOR;
    assert!(!d.current.background_compaction);
    assert_eq!(d.current.background_compaction_threshold, 70);
    d.selected[TAB_BEHAVIOR] = ROW_BACKGROUND_COMPACTION;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(d.current.background_compaction);
    d.selected[TAB_BEHAVIOR] = ROW_BACKGROUND_COMPACTION_THRESHOLD;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    assert_eq!(d.current.background_compaction_threshold, 71);
}

#[test]
fn settings_dialog_toggles_show_banner() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_SHOW_BANNER;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.show_banner);
    assert!(ansi::strip(&d.view()).contains("Show startup banner"));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert!(!applied.preferences.show_banner);
}

#[test]
fn settings_dialog_toggles_top_margin() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_TOP_MARGIN;
    assert!(ansi::strip(&d.view()).contains("[ ] Show top margin"));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(cmd.is_none());
    assert!(ansi::strip(&d.view()).contains("[x] Show top margin"));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert!(applied.preferences.top_margin);
}

#[test]
fn settings_dialog_toggles_hide_single_tab() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_HIDE_SINGLE_TAB;
    assert!(ansi::strip(&d.view()).contains("[ ] Hide tabs when only one session is open"));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(cmd.is_none());
    assert!(ansi::strip(&d.view()).contains("[x] Hide tabs when only one session is open"));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert!(applied.preferences.hide_single_tab);
}

#[test]
fn settings_dialog_apply_emits_apply_settings() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_TOOLS;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].is::<CloseDialogMsg>());
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert!(applied.preferences.layout.hide_tools);
    assert_eq!(applied.preferences.send_mode, SendMode::Queue);
}

#[test]
fn settings_dialog_apply_send_mode_change_only() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    let applied = msgs[1].downcast_ref::<ApplySettingsMsg>().unwrap();
    assert_eq!(applied.preferences.send_mode, SendMode::Queue);
}

#[test]
fn settings_dialog_apply_without_changes_only_closes() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.selected[TAB_APPEARANCE] = ROW_POSITION;

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<CloseDialogMsg>());
}

#[test]
fn settings_dialog_escape_restores_original() {
    let _guard = styles::test_lock();
    let original = LayoutSettings {
        sidebar_position: SidebarPosition::Left,
        section_spacing: SectionSpacing::Normal,
        sidebar_info_mode: SidebarInfoMode::Compact,
        ..Default::default()
    };
    let mut d = new_test_settings_dialog(original);
    d.selected[TAB_APPEARANCE] = ROW_POSITION;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    assert!(msgs[0].is::<CloseDialogMsg>());
    let cancel = msgs[1].downcast_ref::<CancelLayoutPreviewMsg>().unwrap();
    assert_eq!(cancel.original, original);
}

#[test]
fn settings_dialog_escape_with_send_mode_change_only_closes() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<CloseDialogMsg>());
}

#[test]
fn settings_dialog_view_shows_visuals_rows() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let view = ansi::strip(&d.view());

    assert!(view.contains("Settings"));
    assert!(view.contains("Appearance"));
    assert!(view.contains("Behavior"));
    assert!(view.contains("Sidebar position"));
    assert!(view.contains("Right"));
    assert!(view.contains("Section spacing"));
    assert!(view.contains("Normal"));
    assert!(view.contains("Sidebar info mode"));
    assert!(view.contains("‹ Compact ›"));
    assert!(view.contains("Session path"));
    assert!(view.contains("Token usage"));
    assert!(view.contains("Agents"));
    assert!(view.contains("Active agents only"));
    assert!(view.contains("Tools"));
    assert!(view.contains("[ ] Plans"));
    assert!(view.contains("Todos"));
}

#[test]
fn settings_dialog_view_shows_behavior_rows() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    let view = ansi::strip(&d.view());

    assert!(view.contains("While agent is working"));
    assert!(view.contains("● Steer"));
    assert!(view.contains("○ Queue"));
    assert!(view.contains("mid-turn"));
    assert!(view.contains("hold until the current turn ends"));
    assert!(!view.contains("Sidebar position"));

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_RIGHT, KeyMod::NONE))));
    let view = ansi::strip(&d.view());
    assert!(view.contains("● Queue"));
    assert!(view.contains("○ Steer"));
}

#[test]
fn step_value_clamps() {
    for (current, delta, expected) in [(10, 1, 12), (10, -1, 8), (1, -1, 1), (20, 1, 20)] {
        assert_eq!(step_value(current, delta, 2, 1, 20), expected);
    }
}

#[test]
fn settings_dialog_theme_row_opens_picker() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].is::<OpenThemePickerMsg>());
}

#[test]
fn settings_dialog_confirms_yolo_before_enabling() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_BEHAVIOR;
    d.selected[TAB_BEHAVIOR] = ROW_YOLO;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(!d.current.yolo);
    assert!(d.confirm_yolo);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    assert!(d.current.yolo);
    assert!(!d.confirm_yolo);
}

#[test]
fn settings_dialog_sound_threshold_disabled_when_sound_off() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_NOTIFICATIONS;
    d.move_selection(1);
    assert_eq!(d.selected[TAB_NOTIFICATIONS], ROW_WARN_ON_CACHE_MISS);
    d.selected[TAB_NOTIFICATIONS] = ROW_SOUND;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));
    d.move_selection(1);
    assert_eq!(d.selected[TAB_NOTIFICATIONS], ROW_SOUND_THRESHOLD);
}

#[test]
fn settings_dialog_toggles_cache_miss_warning() {
    let _guard = styles::test_lock();
    let mut d = new_test_settings_dialog(LayoutSettings::default());
    d.tab = TAB_NOTIFICATIONS;
    d.selected[TAB_NOTIFICATIONS] = ROW_WARN_ON_CACHE_MISS;
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_SPACE, KeyMod::NONE))));

    assert!(d.current.warn_on_cache_miss);
    assert!(ansi::strip(&d.view()).contains("Warn when a turn misses the cache"));
}

#[test]
fn render_layout_preview_reflects_sections() {
    let _guard = styles::test_lock();
    let full = ansi::strip(&render_layout_preview(
        LayoutSettings::default(),
        PREVIEW_MAX_WIDTH,
    ));
    assert!(full.contains("chat"));
    assert!(full.contains("input"));
    assert!(full.contains("session/path"));
    assert!(full.contains("usage"));
    assert!(full.contains("todos"));
    assert!(!full.contains("plans"));

    let trimmed = ansi::strip(&render_layout_preview(
        LayoutSettings {
            hide_session_path: true,
            hide_usage: true,
            hide_todos: true,
            ..Default::default()
        },
        PREVIEW_MAX_WIDTH,
    ));
    assert!(!trimmed.contains("session/path"));
    assert!(trimmed.contains("session"));
    assert!(!trimmed.contains("usage"));
    assert!(!trimmed.contains("todos"));
    assert!(trimmed.contains("agents"));
}

#[test]
fn render_layout_preview_shows_plans() {
    let _guard = styles::test_lock();
    assert_eq!(
        visible_section_labels(LayoutSettings::default()),
        vec!["session/path", "usage", "agents", "tools", "todos"]
    );
    assert_eq!(
        visible_section_labels(LayoutSettings {
            show_plans: true,
            ..Default::default()
        }),
        vec!["session/path", "usage", "agents", "tools", "todos", "plans"]
    );

    for position in SIDEBAR_POSITIONS {
        let mut settings = LayoutSettings {
            sidebar_position: position,
            show_plans: true,
            ..Default::default()
        };
        if matches!(position, SidebarPosition::Top | SidebarPosition::Bottom) {
            settings.hide_usage = true;
            settings.hide_agents = true;
            settings.hide_tools = true;
        }
        let preview = ansi::strip(&render_layout_preview(settings, PREVIEW_MAX_WIDTH));
        assert!(preview.contains("plans"));
        assert!(preview.contains("todos"));
    }
}

#[test]
fn render_layout_preview_positions() {
    let _guard = styles::test_lock();
    for position in SIDEBAR_POSITIONS {
        let preview = ansi::strip(&render_layout_preview(
            LayoutSettings {
                sidebar_position: position,
                ..Default::default()
            },
            PREVIEW_MAX_WIDTH,
        ));
        assert!(preview.contains("chat"));
        assert!(preview.contains("session"));
    }

    let band = ansi::strip(&render_layout_preview(
        LayoutSettings {
            sidebar_position: SidebarPosition::Top,
            ..Default::default()
        },
        PREVIEW_MAX_WIDTH,
    ));
    assert!(band.contains("session/path · usage · agents · tools"));

    let hidden = ansi::strip(&render_layout_preview(
        LayoutSettings {
            sidebar_position: SidebarPosition::Top,
            hide_session_path: true,
            ..Default::default()
        },
        PREVIEW_MAX_WIDTH,
    ));
    assert!(hidden.contains("session · usage · agents · tools · todos"));

    let narrow = ansi::strip(&render_layout_preview(
        LayoutSettings {
            sidebar_position: SidebarPosition::Top,
            ..Default::default()
        },
        PREVIEW_MIN_WIDTH,
    ));
    assert!(narrow.contains("session"));
}
