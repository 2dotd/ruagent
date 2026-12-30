//! `/settings` handling ported from `docker-agent/pkg/tui/handlers.go`
//! (`handleOpenSettingsDialog`, `handleApplySettings`,
//! `applyLayoutSettings`, `applyVisibleReplies`, `savePreferences`).

use ruagent_platform::userconfig::{
    self, Settings, DEFAULT_BACKGROUND_COMPACTION_THRESHOLD, DEFAULT_SOUND_THRESHOLD,
    DEFAULT_TAB_TITLE_MAX_LENGTH,
};

use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::new_settings_dialog;
use crate::messages::{
    ApplySettingsMsg, CancelLayoutPreviewMsg, InterruptMode, LayoutSettings, OpenSettingsDialogMsg,
    Preferences, PreviewLayoutMsg, PreviewVisibleRepliesMsg, SectionSpacing, SendMode,
    SessionToggleChangedMsg, SidebarInfoMode, SidebarPosition, ToggleDiffViewMsg, VisibleReplies,
};
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

impl AppModel {
    /// Handles the settings dialog lifecycle; gives other messages back.
    pub(crate) fn handle_settings_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if msg.is::<OpenSettingsDialogMsg>() {
            return Ok(self.open_settings_dialog(&userconfig::get()));
        }
        if let Some(preview) = msg.downcast_ref::<PreviewLayoutMsg>() {
            return Ok(self.apply_layout_settings(preview.layout));
        }
        if let Some(preview) = msg.downcast_ref::<PreviewVisibleRepliesMsg>() {
            self.apply_visible_replies(preview.policy);
            return Ok(Cmd::none());
        }
        if let Some(cancel) = msg.downcast_ref::<CancelLayoutPreviewMsg>() {
            self.apply_visible_replies(cancel.original_visible_replies);
            return Ok(self.apply_layout_settings(cancel.original));
        }
        match msg.downcast::<ApplySettingsMsg>() {
            Ok(apply) => Ok(self.apply_settings(apply.preferences, save_preferences)),
            Err(m) => Err(m),
        }
    }

    /// Go `handleOpenSettingsDialog`.
    pub(crate) fn open_settings_dialog(&self, settings: &Settings) -> Cmd {
        cmd_handler(OpenDialogMsg {
            model: new_settings_dialog(self.current_preferences(settings), !self.hide_sidebar),
            originating_event: None,
        })
    }

    pub(crate) fn current_preferences(&self, s: &Settings) -> Preferences {
        Preferences {
            layout: self.layout_settings,
            send_mode: self.send_mode,
            split_diff_view: s.get_split_diff_view(),
            expand_thinking: s.get_expand_thinking(),
            compact_work_log: s.get_compact_work_log(),
            visible_replies: VisibleReplies::parse(s.get_visible_replies()),
            hide_tool_results: s.hide_tool_results,
            sticky_user_message: s.get_sticky_user_message(),
            render_images: s.get_render_images(),
            show_banner: s.get_show_banner(),
            hide_single_tab: s.hide_single_tab,
            top_margin: self.show_top_margin,
            fade_scroll_edges: s.get_fade_scroll_edges(),
            yolo: s.yolo,
            restore_tabs: s.get_restore_tabs(),
            snapshot: s.snapshots_enabled(),
            background_compaction: s.background_compaction,
            background_compaction_threshold: s.get_background_compaction_threshold(),
            cache_stable_prompts: s.cache_stable_prompts_enabled(),
            warn_on_cache_miss: s.cache_miss_warnings_enabled(),
            lean: s.lean,
            tab_title_max_length: s.get_tab_title_max_length(),
            keep_awake: s.get_keep_awake(),
            sound: s.get_sound(),
            sound_threshold: s.get_sound_threshold(),
            interrupt_confirmation: InterruptMode::parse(s.get_interrupt_confirmation()),
        }
    }

    /// Go `applyVisibleReplies`.
    pub(crate) fn apply_visible_replies(&mut self, policy: VisibleReplies) {
        self.visible_replies = policy;
        for tab in self.tabs.values_mut() {
            tab.chat_page.set_visible_replies(policy);
        }
    }

    /// Go `applyLayoutSettings`: every tab shares one layout; not persisted.
    pub(crate) fn apply_layout_settings(&mut self, mut settings: LayoutSettings) -> Cmd {
        let was_enabled = self.plan_sidebar_enabled();
        settings.sidebar_position = SidebarPosition::parse(settings.sidebar_position.as_str());
        settings.section_spacing = SectionSpacing::parse(settings.section_spacing.as_str());
        settings.sidebar_info_mode = SidebarInfoMode::parse(settings.sidebar_info_mode.as_str());
        self.layout_settings = settings;
        if !self.plan_sidebar_enabled() {
            self.cancel_sidebar_plan_edit();
        }
        let mut cmds: Vec<Cmd> = self
            .tabs
            .values_mut()
            .map(|t| t.chat_page.set_layout_settings(settings))
            .collect();
        cmds.push(self.resize_all());
        if !was_enabled && self.plan_sidebar_enabled() {
            cmds.push(self.refresh_plan_sidebar_cmd());
        }
        tea::batch(cmds)
    }

    /// Go `handleApplySettings`; `save` is the persistence seam.
    pub(crate) fn apply_settings(
        &mut self,
        p: Preferences,
        save: impl FnOnce(&Preferences) -> Result<(), String>,
    ) -> Cmd {
        let mut cmds = vec![self.apply_layout_settings(p.layout)];
        self.send_mode = p.send_mode;
        self.interrupt_mode = p.interrupt_confirmation;
        self.show_banner = p.show_banner;
        crate::components::scrollview::set_edge_fade_enabled(p.fade_scroll_edges);
        crate::components::messages::set_sticky_user_message_enabled(p.sticky_user_message);
        self.compact_work_log = p.compact_work_log;
        self.apply_visible_replies(p.visible_replies);
        for tab in self.tabs.values_mut() {
            tab.chat_page.set_send_mode(self.send_mode);
            tab.chat_page.set_interrupt_mode(self.interrupt_mode);
            tab.chat_page.set_show_banner(self.show_banner);
            cmds.push(tab.chat_page.set_compact_work_log(self.compact_work_log));
        }
        if let Some(tab) = self.tabs.get(&self.active_tab_id) {
            let state = std::sync::Arc::clone(&tab.session_state);
            if state.split_diff_view() != p.split_diff_view {
                state.set_split_diff_view(p.split_diff_view);
                cmds.push(self.update_active_tab(tea::msg(ToggleDiffViewMsg)));
            }
            state.set_expand_thinking(p.expand_thinking);
            state.set_hide_tool_results(p.hide_tool_results);
        }
        let mut images_need_restart = false;
        if let Some(writer) = self.image_writer.as_mut() {
            images_need_restart = p.render_images && !writer.enabled() && !writer.supported();
            let before = writer.rendering_enabled();
            writer.set_enabled(p.render_images);
            cmds.push(self.sync_image_rendering(before));
        }
        self.tab_bar
            .set_max_title_length(p.tab_title_max_length.max(0) as usize);
        self.tab_bar.set_hide_single(p.hide_single_tab);
        self.status_bar
            .set_show_new_tab(self.tab_bar.height() == 0 && self.supervisor.spawner().is_some());
        cmds.push(self.update_active_tab(tea::msg(SessionToggleChangedMsg)));
        let old_margin = self.top_margin();
        let terminal_height = self.height + old_margin;
        self.show_top_margin = p.top_margin;
        if self.ready && old_margin != self.top_margin_for_height(terminal_height) {
            let width = self.width;
            cmds.push(self.handle_window_resize(width, terminal_height));
        } else {
            cmds.push(self.resize_all());
        }

        if let Err(err) = save(&p) {
            tracing::warn!(error = %err, "Failed to save settings to user config");
            cmds.push(notification::warning_cmd(
                "Settings applied but could not be saved",
            ));
        } else if images_need_restart {
            cmds.push(notification::info_cmd(
                "Settings updated. Restart to check terminal image support.",
            ));
        } else {
            cmds.push(notification::success_cmd("Settings updated"));
        }
        tea::batch(cmds)
    }
}

/// Go `savePreferences`.
fn save_preferences(p: &Preferences) -> Result<(), String> {
    userconfig::update(|cfg| {
        write_preferences(p, cfg.settings.get_or_insert_with(Default::default));
        Ok(())
    })
}

/// Go `boolPreference`: defaults are stored as "unset".
fn bool_preference(v: bool, default: bool) -> Option<bool> {
    (v != default).then_some(v)
}

/// The `savePreferences` mapping: values equal to their default are cleared
/// so the config file only records deliberate choices.
pub(crate) fn write_preferences(p: &Preferences, s: &mut Settings) {
    s.busy_send_mode = if p.send_mode == SendMode::Queue {
        SendMode::Queue.as_str().to_string()
    } else {
        String::new()
    };
    s.split_diff_view = bool_preference(p.split_diff_view, true);
    s.expand_thinking = bool_preference(p.expand_thinking, false);
    s.restore_tabs = bool_preference(p.restore_tabs, false);
    s.snapshot = bool_preference(p.snapshot, false);
    s.compact_work_log = bool_preference(p.compact_work_log, false);
    s.visible_replies = match VisibleReplies::parse(p.visible_replies.as_str()) {
        VisibleReplies::Three => String::new(),
        v => v.as_str().to_string(),
    };
    s.cache_stable_prompts = bool_preference(p.cache_stable_prompts, false);
    s.background_compaction = p.background_compaction;
    s.background_compaction_threshold =
        if p.background_compaction_threshold == DEFAULT_BACKGROUND_COMPACTION_THRESHOLD {
            0
        } else {
            p.background_compaction_threshold
        };
    s.warn_on_cache_miss = bool_preference(p.warn_on_cache_miss, false);
    s.hide_tool_results = p.hide_tool_results;
    s.sticky_user_message = bool_preference(p.sticky_user_message, true);
    s.render_images = bool_preference(p.render_images, true);
    s.show_banner = bool_preference(p.show_banner, true);
    s.hide_single_tab = p.hide_single_tab;
    s.top_margin = p.top_margin;
    s.fade_scroll_edges = bool_preference(p.fade_scroll_edges, true);
    s.yolo = p.yolo;
    s.lean = p.lean;
    s.keep_awake = p.keep_awake;
    s.sound = p.sound;
    s.interrupt_confirmation = p.interrupt_confirmation.as_str().to_string();
    s.sound_threshold = if p.sound_threshold == DEFAULT_SOUND_THRESHOLD {
        0
    } else {
        p.sound_threshold
    };
    s.tab_title_max_length = if p.tab_title_max_length == DEFAULT_TAB_TITLE_MAX_LENGTH {
        0
    } else {
        p.tab_title_max_length
    };

    // Normalize before the default comparison so "" and the explicit
    // default both clear the entry.
    let mut layout = p.layout;
    layout.sidebar_info_mode = SidebarInfoMode::parse(layout.sidebar_info_mode.as_str());
    let default_layout = LayoutSettings {
        sidebar_position: SidebarPosition::Right,
        section_spacing: SectionSpacing::Normal,
        sidebar_info_mode: SidebarInfoMode::Compact,
        ..Default::default()
    };
    if layout == default_layout {
        s.layout = None;
        return;
    }
    let or_empty = |v: &'static str, default: &'static str| {
        if v == default {
            String::new()
        } else {
            v.to_string()
        }
    };
    s.layout = Some(userconfig::LayoutSettings {
        sidebar_position: or_empty(
            layout.sidebar_position.as_str(),
            SidebarPosition::Right.as_str(),
        ),
        section_spacing: or_empty(
            layout.section_spacing.as_str(),
            SectionSpacing::Normal.as_str(),
        ),
        sidebar_info_mode: or_empty(
            layout.sidebar_info_mode.as_str(),
            SidebarInfoMode::Compact.as_str(),
        ),
        active_agents_only: layout.active_agents_only,
        show_plans: layout.show_plans,
        hide_session_path: layout.hide_session_path,
        hide_usage: layout.hide_usage,
        hide_agents: layout.hide_agents,
        hide_tools: layout.hide_tools,
        hide_todos: layout.hide_todos,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Preferences as the dialog reports them for an untouched config.
    fn defaults() -> Preferences {
        Preferences {
            layout: LayoutSettings {
                sidebar_position: SidebarPosition::Right,
                section_spacing: SectionSpacing::Normal,
                sidebar_info_mode: SidebarInfoMode::Compact,
                ..Default::default()
            },
            split_diff_view: true,
            visible_replies: VisibleReplies::Three,
            sticky_user_message: true,
            render_images: true,
            show_banner: true,
            fade_scroll_edges: true,
            background_compaction_threshold: DEFAULT_BACKGROUND_COMPACTION_THRESHOLD,
            tab_title_max_length: DEFAULT_TAB_TITLE_MAX_LENGTH,
            sound_threshold: DEFAULT_SOUND_THRESHOLD,
            ..Default::default()
        }
    }

    /// Go `savePreferences`: defaults are written as "unset" so the file only
    /// records deliberate choices.
    #[test]
    fn default_preferences_clear_every_entry() {
        let mut s = Settings {
            busy_send_mode: "queue".into(),
            split_diff_view: Some(false),
            visible_replies: "all".into(),
            sound_threshold: 99,
            layout: Some(Default::default()),
            ..Default::default()
        };
        write_preferences(&defaults(), &mut s);
        assert_eq!("", s.busy_send_mode);
        assert_eq!(None, s.split_diff_view);
        assert_eq!(None, s.expand_thinking);
        assert_eq!(None, s.sticky_user_message);
        assert_eq!("", s.visible_replies);
        assert_eq!(0, s.sound_threshold);
        assert_eq!(0, s.tab_title_max_length);
        assert_eq!(0, s.background_compaction_threshold);
        assert!(s.layout.is_none(), "default layout clears the entry");
    }

    #[test]
    fn non_default_preferences_are_recorded() {
        let mut p = defaults();
        p.send_mode = SendMode::Queue;
        p.split_diff_view = false;
        p.expand_thinking = true;
        p.sound_threshold = 30;
        p.layout.sidebar_position = SidebarPosition::Left;
        p.layout.hide_usage = true;
        let mut s = Settings::default();
        write_preferences(&p, &mut s);
        assert_eq!("queue", s.busy_send_mode);
        assert_eq!(Some(false), s.split_diff_view);
        assert_eq!(Some(true), s.expand_thinking);
        assert_eq!(30, s.sound_threshold);
        let layout = s.layout.expect("layout recorded");
        assert_eq!("left", layout.sidebar_position);
        assert_eq!(
            "", layout.section_spacing,
            "defaults inside the layout stay empty"
        );
        assert_eq!("", layout.sidebar_info_mode);
        assert!(layout.hide_usage);
    }
}
