//! Port of `docker-agent/pkg/leantui/settings.go`.
//!
//! The pure `SettingsModel` / `SettingRow` panel renderer lives in `ui/settings.rs`.
//! This module holds the controller state (`LeanSettings`), key handling, and
//! persistence via `ruagent_platform::userconfig`.

use ruagent_platform::userconfig;

use crate::leantui::Model;
use crate::ui::keys::{Key, KeyType};
use crate::ui::settings::{SettingRow, SettingsModel};
use crate::ui::style::{st_error, st_muted};

/// `pkg/tui/messages/input.go`: `SendMode` for messages submitted while the agent is busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendMode {
    #[default]
    Steer,
    Queue,
}

impl SendMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SendMode::Steer => "steer",
            SendMode::Queue => "queue",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queue" => SendMode::Queue,
            _ => SendMode::Steer,
        }
    }
}

pub const SETTING_SEND_MODE: usize = 0;
pub const SETTING_YOLO: usize = 1;
pub const SETTING_SNAPSHOT: usize = 2;
pub const SETTING_CACHE_STABLE_PROMPTS: usize = 3;
pub const SETTING_BACKGROUND_COMPACTION: usize = 4;
pub const SETTING_BACKGROUND_COMPACTION_THRESHOLD: usize = 5;
pub const SETTING_WARN_ON_CACHE_MISS: usize = 6;
pub const SETTING_LEAN: usize = 7;
pub const SETTING_KEEP_AWAKE: usize = 8;
pub const SETTING_SOUND: usize = 9;
pub const SETTING_SOUND_THRESHOLD: usize = 10;
pub const SETTING_RENDER_IMAGES: usize = 11;
pub const SETTING_SHOW_BANNER: usize = 12;
pub const SETTING_SPLIT_DIFF: usize = 13;
pub const SETTING_FULL_FILE_PREVIEW: usize = 14;
pub const SETTING_COUNT: usize = 15;

const SETTING_LABELS: [&str; SETTING_COUNT] = [
    "While agent is working",
    "Auto-approve tools by default (next launch)",
    "Automatic snapshots (next launch)",
    "Cache-stable dynamic prompts",
    "Background compaction (next conversation turn)",
    "Background compaction threshold",
    "Warn on cache miss",
    "Lean UI by default (next launch)",
    "Keep machine awake (next agent run)",
    "Completion sound",
    "Sound threshold",
    "Render images (next launch if not detected)",
    "Show startup banner (next launch)",
    "Split diff view",
    "Written file preview",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeanSettings {
    pub values: [bool; SETTING_COUNT],
    pub original: [bool; SETTING_COUNT],
    pub sound_threshold: i64,
    pub original_threshold: i64,
    pub background_threshold: i64,
    pub original_background_threshold: i64,
}

impl LeanSettings {
    /// Captures the current userconfig + live session flags into an editable settings snapshot.
    pub fn from_current(
        send_mode: SendMode,
        hide_banner: bool,
        split_diff_view: bool,
        full_file_preview: bool,
    ) -> Self {
        let s = userconfig::get();
        let mut values = [false; SETTING_COUNT];
        values[SETTING_FULL_FILE_PREVIEW] = full_file_preview;
        values[SETTING_SEND_MODE] = send_mode == SendMode::Queue;
        values[SETTING_YOLO] = s.yolo;
        values[SETTING_SNAPSHOT] = s.snapshots_enabled();
        values[SETTING_CACHE_STABLE_PROMPTS] = s.cache_stable_prompts_enabled();
        values[SETTING_BACKGROUND_COMPACTION] = s.background_compaction;
        values[SETTING_WARN_ON_CACHE_MISS] = s.cache_miss_warnings_enabled();
        values[SETTING_LEAN] = s.lean;
        values[SETTING_KEEP_AWAKE] = s.get_keep_awake();
        values[SETTING_SOUND] = s.get_sound();
        values[SETTING_RENDER_IMAGES] = s.get_render_images();
        values[SETTING_SHOW_BANNER] = !hide_banner;
        values[SETTING_SPLIT_DIFF] = split_diff_view;

        let sound_threshold = s.get_sound_threshold();
        let background_threshold = s.get_background_compaction_threshold();
        Self {
            values,
            original: values,
            sound_threshold,
            original_threshold: sound_threshold,
            background_threshold,
            original_background_threshold: background_threshold,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.values != self.original
            || self.sound_threshold != self.original_threshold
            || self.background_threshold != self.original_background_threshold
    }

    pub fn refresh_rows(&self, panel: &mut SettingsModel) {
        let mut rows = Vec::with_capacity(SETTING_COUNT);
        for (i, label) in SETTING_LABELS.iter().enumerate() {
            let value = match i {
                SETTING_SEND_MODE => {
                    if self.values[i] {
                        "Queue".to_string()
                    } else {
                        "Steer".to_string()
                    }
                }
                SETTING_FULL_FILE_PREVIEW => {
                    if self.values[i] {
                        "Full".to_string()
                    } else {
                        "Last 10 lines".to_string()
                    }
                }
                SETTING_SOUND_THRESHOLD => {
                    let mut v = format!("{} seconds", self.sound_threshold);
                    if !self.values[SETTING_SOUND] {
                        v.push_str(" (sound off)");
                    }
                    v
                }
                SETTING_BACKGROUND_COMPACTION_THRESHOLD => {
                    format!("{}%", self.background_threshold)
                }
                _ => {
                    if self.values[i] {
                        "On".to_string()
                    } else {
                        "Off".to_string()
                    }
                }
            };
            rows.push(SettingRow {
                label: (*label).to_string(),
                value,
            });
        }
        panel.rows = rows;
    }

    pub fn change_setting(&mut self, panel: &mut SettingsModel, delta: i64) {
        let row = panel.selected;
        if row == SETTING_BACKGROUND_COMPACTION_THRESHOLD {
            self.background_threshold = (self.background_threshold + delta).clamp(1, 99);
            return;
        }
        if row == SETTING_SOUND_THRESHOLD {
            if self.values[SETTING_SOUND] {
                self.sound_threshold = (self.sound_threshold + delta).clamp(1, 300);
            }
            return;
        }
        if row == SETTING_YOLO && !self.values[row] && !panel.confirm_yolo {
            panel.confirm_yolo = true;
            return;
        }
        self.values[row] = !self.values[row];
        panel.confirm_yolo = false;
    }

    pub fn save(&self) -> Result<(), String> {
        save_lean_settings(self)
    }
}

/// Outcome of handling a key in the settings panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsKeyOutcome {
    /// Keep the panel open (rows were refreshed).
    Continue,
    /// Close the panel without saving.
    Cancel,
    /// Save succeeded (or nothing changed); close the panel.
    Saved { changed: bool },
    /// Save failed with the given error message; keep the panel open.
    SaveError(String),
}

/// Handles a single key press on the settings panel (`handleSettingsKey`).
pub fn handle_settings_key(
    settings: &mut LeanSettings,
    panel: &mut SettingsModel,
    k: &Key,
) -> SettingsKeyOutcome {
    match k.typ {
        KeyType::Esc | KeyType::CtrlC => return SettingsKeyOutcome::Cancel,
        KeyType::Up => {
            panel.selected = panel.selected.saturating_sub(1);
            panel.confirm_yolo = false;
        }
        KeyType::Down => {
            panel.selected = (panel.selected + 1).min(SETTING_COUNT - 1);
            panel.confirm_yolo = false;
        }
        KeyType::Home => {
            panel.selected = 0;
            panel.confirm_yolo = false;
        }
        KeyType::End => {
            panel.selected = SETTING_COUNT - 1;
            panel.confirm_yolo = false;
        }
        KeyType::Left => settings.change_setting(panel, -1),
        KeyType::Right => settings.change_setting(panel, 1),
        KeyType::Rune if k.runes == [' '] => settings.change_setting(panel, 1),
        KeyType::Enter => {
            let changed = settings.is_dirty();
            if changed {
                if let Err(err) = save_lean_settings(settings) {
                    return SettingsKeyOutcome::SaveError(err);
                }
            }
            return SettingsKeyOutcome::Saved { changed };
        }
        _ => {}
    }
    settings.refresh_rows(panel);
    SettingsKeyOutcome::Continue
}

pub fn save_lean_settings(p: &LeanSettings) -> Result<(), String> {
    userconfig::update(|cfg| {
        let s = cfg.settings.get_or_insert_with(Default::default);
        for (i, &value) in p.values.iter().enumerate() {
            if value == p.original[i] {
                continue;
            }
            match i {
                SETTING_SEND_MODE => {
                    s.busy_send_mode = if value {
                        SendMode::Queue.as_str().to_string()
                    } else {
                        String::new()
                    };
                }
                SETTING_YOLO => s.yolo = value,
                SETTING_SNAPSHOT => s.snapshot = enabled_preference(value),
                SETTING_BACKGROUND_COMPACTION => s.background_compaction = value,
                SETTING_CACHE_STABLE_PROMPTS => {
                    s.cache_stable_prompts = enabled_preference(value);
                }
                SETTING_WARN_ON_CACHE_MISS => {
                    s.warn_on_cache_miss = enabled_preference(value);
                }
                SETTING_LEAN => s.lean = value,
                SETTING_KEEP_AWAKE => s.keep_awake = value,
                SETTING_SOUND => s.sound = value,
                SETTING_RENDER_IMAGES => s.render_images = default_on_preference(value),
                SETTING_SHOW_BANNER => s.show_banner = default_on_preference(value),
                SETTING_FULL_FILE_PREVIEW => s.lean_full_file_preview = value,
                SETTING_SPLIT_DIFF => s.split_diff_view = default_on_preference(value),
                _ => {}
            }
        }
        if p.background_threshold != p.original_background_threshold {
            s.background_compaction_threshold =
                if p.background_threshold == userconfig::DEFAULT_BACKGROUND_COMPACTION_THRESHOLD {
                    0
                } else {
                    p.background_threshold
                };
        }
        if p.sound_threshold != p.original_threshold {
            s.sound_threshold = if p.sound_threshold == userconfig::DEFAULT_SOUND_THRESHOLD {
                0
            } else {
                p.sound_threshold
            };
        }
        Ok(())
    })
}

fn enabled_preference(enabled: bool) -> Option<bool> {
    if enabled {
        Some(true)
    } else {
        None
    }
}

fn default_on_preference(enabled: bool) -> Option<bool> {
    if enabled {
        None
    } else {
        Some(false)
    }
}

impl Model {
    pub(crate) fn open_settings(&mut self) {
        let split_diff = self.ev.session_state.split_diff_view();
        let full_file_preview = self.ev.screen.transcript.full_file_preview();
        let settings =
            LeanSettings::from_current(self.send_mode, self.hide_banner, split_diff, full_file_preview);
        self.settings = Some(settings);
        self.ev.screen.settings = Some(SettingsModel {
            rows: Vec::new(),
            selected: 0,
            confirm_yolo: false,
        });
        self.ev.screen.autocomplete.dismiss();
        self.refresh_settings_rows();
    }

    pub(crate) fn refresh_settings_rows(&mut self) {
        let (Some(settings), Some(panel)) =
            (self.settings.as_ref(), self.ev.screen.settings.as_mut())
        else {
            return;
        };
        settings.refresh_rows(panel);
    }

    pub(crate) fn handle_settings_key(&mut self, k: &Key) {
        let (Some(settings), Some(panel)) =
            (self.settings.as_mut(), self.ev.screen.settings.as_mut())
        else {
            return;
        };
        match handle_settings_key(settings, panel, k) {
            SettingsKeyOutcome::Continue => {}
            SettingsKeyOutcome::Cancel => {
                self.close_settings();
            }
            SettingsKeyOutcome::SaveError(err) => {
                self.add_notice("✗ ", &format!("Failed to save settings: {err}"), st_error());
            }
            SettingsKeyOutcome::Saved { changed } => {
                if changed {
                    let s = self.settings.as_ref().unwrap();
                    self.send_mode = if s.values[SETTING_SEND_MODE] {
                        SendMode::Queue
                    } else {
                        SendMode::Steer
                    };
                    if s.values[SETTING_RENDER_IMAGES] != s.original[SETTING_RENDER_IMAGES] {
                        self.ev.render_images = s.values[SETTING_RENDER_IMAGES] && self.image_support;
                    }
                    self.hide_banner = !s.values[SETTING_SHOW_BANNER];
                    let split_diff = s.values[SETTING_SPLIT_DIFF];
                    let full_preview = s.values[SETTING_FULL_FILE_PREVIEW];
                    self.ev.session_state.set_split_diff_view(split_diff);
                    self.ev.screen.transcript.set_full_file_preview(full_preview);
                    self.add_notice("", "Settings updated.", st_muted());
                }
                self.close_settings();
            }
        }
    }

    pub(crate) fn close_settings(&mut self) {
        self.settings = None;
        self.ev.screen.settings = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_support::paths;
    use std::sync::Mutex;

    // paths::set_config_dir is process-global; serialize settings tests that touch it.
    static CONFIG_DIR_LOCK: Mutex<()> = Mutex::new(());

    struct ConfigDirGuard {
        _dir: tempfile::TempDir,
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    fn setup_settings_test() -> ConfigDirGuard {
        let guard = CONFIG_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        paths::set_config_dir(dir.path().to_string_lossy().as_ref());
        ConfigDirGuard {
            _dir: dir,
            _guard: guard,
        }
    }

    impl Drop for ConfigDirGuard {
        fn drop(&mut self) {
            paths::set_config_dir("");
        }
    }

    fn key(typ: KeyType) -> Key {
        Key {
            typ,
            runes: Vec::new(),
        }
    }

    fn key_runes(runes: Vec<char>) -> Key {
        Key {
            typ: KeyType::Rune,
            runes,
        }
    }
    fn open_panel(
        send_mode: SendMode,
        hide_banner: bool,
        split_diff_view: bool,
        full_file_preview: bool,
    ) -> (LeanSettings, SettingsModel) {
        let s = LeanSettings::from_current(send_mode, hide_banner, split_diff_view, full_file_preview);
        let mut panel = SettingsModel {
            rows: Vec::new(),
            selected: 0,
            confirm_yolo: false,
        };
        s.refresh_rows(&mut panel);
        (s, panel)
    }

    // TestSettingsSavePreservesOtherPreferences
    #[test]
    fn settings_save_preserves_other_preferences() {
        let _g = setup_settings_test();
        let mut cfg = userconfig::Config {
            settings: Some(userconfig::Settings {
                theme: "dracula".into(),
                sound: true,
                restore_tabs: Some(true),
                layout: Some(userconfig::LayoutSettings {
                    sidebar_position: "left".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        cfg.save().unwrap();

        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert_eq!(
            handle_settings_key(&mut s, &mut panel, &key(KeyType::Right)),
            SettingsKeyOutcome::Continue
        );
        panel.selected = SETTING_WARN_ON_CACHE_MISS;
        assert_eq!(
            handle_settings_key(&mut s, &mut panel, &key_runes(vec![' '])),
            SettingsKeyOutcome::Continue
        );
        assert_eq!(
            handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter)),
            SettingsKeyOutcome::Saved { changed: true }
        );

        let loaded = userconfig::get();
        assert_eq!(loaded.busy_send_mode, "queue");
        assert!(loaded.cache_miss_warnings_enabled());
        assert_eq!(loaded.theme, "dracula");
        assert!(loaded.sound);
        assert_eq!(loaded.restore_tabs, Some(true));
        assert_eq!(
            loaded.layout.as_ref().map(|l| l.sidebar_position.as_str()),
            Some("left")
        );
    }

    // TestSettingsKeepAwake
    #[test]
    fn settings_keep_awake() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert!(!s.values[SETTING_KEEP_AWAKE]);
        panel.selected = SETTING_KEEP_AWAKE;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().get_keep_awake());

        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert!(s.values[SETTING_KEEP_AWAKE]);
        panel.selected = SETTING_KEEP_AWAKE;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(!userconfig::get().get_keep_awake());
    }

    // TestSettingsYOLORequiresConfirmation
    #[test]
    fn settings_yolo_requires_confirmation() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        panel.selected = SETTING_YOLO;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert!(panel.confirm_yolo);
        assert!(!s.values[SETTING_YOLO]);
        assert!(!panel
            .render(120)
            .join("\n")
            .contains("Auto-approve can run tools without confirmation"));

        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert!(!panel.confirm_yolo);
        assert!(s.values[SETTING_YOLO]);
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().yolo);
    }

    // TestSettingsSaveFailureKeepsPanelOpen
    #[test]
    fn settings_save_failure_keeps_panel_open() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        std::fs::write(userconfig::path(), "settings: [").unwrap();
        let out = handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(matches!(out, SettingsKeyOutcome::SaveError(_)));
    }

    // TestSettingsOnlySavesChangedValues
    #[test]
    fn settings_only_saves_changed_values() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        userconfig::update(|cfg| {
            cfg.settings = Some(userconfig::Settings {
                lean: true,
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().lean);
    }

    // TestSettingsSoundThreshold
    #[test]
    fn settings_sound_threshold() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        panel.selected = SETTING_SOUND_THRESHOLD;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert_eq!(s.sound_threshold, userconfig::DEFAULT_SOUND_THRESHOLD);

        panel.selected = SETTING_SOUND;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        panel.selected = SETTING_SOUND_THRESHOLD;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert_eq!(s.sound_threshold, userconfig::DEFAULT_SOUND_THRESHOLD + 1);

        s.sound_threshold = 300;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert_eq!(s.sound_threshold, 300);

        s.sound_threshold = 1;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Left));
        assert_eq!(s.sound_threshold, 1);

        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().get_sound());
        assert_eq!(userconfig::get().get_sound_threshold(), 1);
    }

    // TestSettingsBackgroundCompaction
    #[test]
    fn settings_background_compaction() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert!(!s.values[SETTING_BACKGROUND_COMPACTION]);
        assert_eq!(s.background_threshold, 70);
        assert!(panel.rows[SETTING_BACKGROUND_COMPACTION]
            .label
            .contains("Background compaction"));
        assert_eq!(panel.rows[SETTING_BACKGROUND_COMPACTION_THRESHOLD].value, "70%");

        panel.selected = SETTING_BACKGROUND_COMPACTION;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        panel.selected = SETTING_BACKGROUND_COMPACTION_THRESHOLD;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Left));
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().background_compaction);
        assert_eq!(userconfig::get().get_background_compaction_threshold(), 69);

        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert!(s.values[SETTING_BACKGROUND_COMPACTION]);
        assert_eq!(s.background_threshold, 69);
        panel.selected = SETTING_BACKGROUND_COMPACTION_THRESHOLD;
        s.background_threshold = 99;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert_eq!(s.background_threshold, 99);
        s.background_threshold = 1;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Left));
        assert_eq!(s.background_threshold, 1);
        assert_eq!(
            handle_settings_key(&mut s, &mut panel, &key(KeyType::Esc)),
            SettingsKeyOutcome::Cancel
        );
        assert_eq!(userconfig::get().get_background_compaction_threshold(), 69);

        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        panel.selected = SETTING_BACKGROUND_COMPACTION_THRESHOLD;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        let cfg = userconfig::load().unwrap();
        let st = cfg.settings.unwrap();
        assert_eq!(st.background_compaction_threshold, 0);
        assert!(st.background_compaction);
    }

    // TestSettingsWrittenFilePreview
    #[test]
    fn settings_written_file_preview() {
        let _g = setup_settings_test();
        let (mut s, mut panel) = open_panel(SendMode::Steer, false, true, false);
        assert_eq!(panel.rows[SETTING_FULL_FILE_PREVIEW].value, "Last 10 lines");
        panel.selected = SETTING_FULL_FILE_PREVIEW;
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Right));
        assert_eq!(panel.rows[SETTING_FULL_FILE_PREVIEW].value, "Full");
        handle_settings_key(&mut s, &mut panel, &key(KeyType::Enter));
        assert!(userconfig::get().lean_full_file_preview);

        let (s, _) = open_panel(SendMode::Steer, false, true, userconfig::get().lean_full_file_preview);
        assert!(s.values[SETTING_FULL_FILE_PREVIEW]);
    }

    // TestSettingsCommand
    #[test]
    fn settings_command() {
        let _g = setup_settings_test();
        let mut m = Model::bare(80);
        assert!(m.handle_slash(
            &ruagent_core::context::Context::background(),
            "/settings",
            crate::update::BusySubmitMode::Steer,
        ));
        assert!(m.screen.settings.is_some());
        let (lines, _, _) = m.build_lines();
        let view = lines.join("\n");
        assert!(view.contains("Settings"));
        assert!(view.contains("Cache-stable dynamic prompts"));
        for excluded in [
            "Appearance",
            "Theme",
            "Sidebar",
            "Restore tabs",
            "Interrupt confirmation",
        ] {
            assert!(!view.contains(excluded), "unexpected {excluded}");
        }
        m.handle_key(
            &ruagent_core::context::Context::background(),
            key(KeyType::Right),
        );
        m.handle_key(
            &ruagent_core::context::Context::background(),
            key(KeyType::Esc),
        );
        assert!(m.screen.settings.is_none());
        assert_eq!(m.send_mode, SendMode::Steer);
        assert!(!std::path::Path::new(&userconfig::path()).exists());
    }

    // TestSettingsRenderingPreferences
    #[test]
    fn settings_rendering_preferences() {
        let _g = setup_settings_test();
        let mut m = Model::bare(80);
        m.render_images = true;
        m.open_settings();
        for row in [SETTING_RENDER_IMAGES, SETTING_SHOW_BANNER, SETTING_SPLIT_DIFF] {
            m.screen.settings.as_mut().unwrap().selected = row;
            m.handle_settings_key(&key(KeyType::Right));
        }
        m.handle_settings_key(&key(KeyType::Enter));
        assert!(!m.ev.render_images);
        assert!(m.hide_banner);
        assert!(!m.ev.session_state.split_diff_view());
        let s = userconfig::get();
        assert!(!s.get_render_images());
        assert!(!s.get_show_banner());
        assert!(!s.get_split_diff_view());
    }

    // TestSettingsImageToggleNeverReadsLiveInput
    #[test]
    fn settings_image_toggle_never_reads_live_input() {
        let _g = setup_settings_test();
        for supported in [false, true] {
            let mut m = Model::bare(80);
            m.image_support = supported;
            userconfig::update(|cfg| {
                cfg.settings = Some(userconfig::Settings {
                    render_images: Some(false),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap();
            m.open_settings();
            m.screen.settings.as_mut().unwrap().selected = SETTING_RENDER_IMAGES;
            m.handle_settings_key(&key(KeyType::Right));
            m.handle_settings_key(&key(KeyType::Enter));
            assert_eq!(
                m.ev.render_images, supported,
                "only confirmed startup support can enable graphics"
            );
            assert!(userconfig::get().get_render_images());
            m.open_settings();
            assert!(
                m.settings.as_ref().unwrap().values[SETTING_RENDER_IMAGES],
                "the panel must show the persisted preference"
            );
        }
    }

    // TestCtrlOTogglesFilePreview
    #[test]
    fn ctrl_o_toggles_file_preview() {
        let _g = setup_settings_test();
        let mut m = Model::bare(80);
        m.screen.editor.set_text("keep my input");
        assert!(!m.screen.transcript.full_file_preview());
        let ctx = ruagent_core::context::Context::background();
        m.handle_key(&ctx, key(KeyType::CtrlO));
        assert!(m.screen.transcript.full_file_preview());
        assert_eq!(m.screen.editor.text(), "keep my input");
        assert!(
            !userconfig::get().lean_full_file_preview,
            "shortcut only changes the current session"
        );
        m.open_settings();
        assert_eq!(
            m.screen.settings.as_ref().unwrap().rows[SETTING_FULL_FILE_PREVIEW].value,
            "Full"
        );
        m.close_settings();
        m.handle_key(&ctx, key(KeyType::CtrlO));
        assert!(!m.screen.transcript.full_file_preview());
    }

    // TestCompletionSound
    #[test]
    fn completion_sound() {
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let _g = setup_settings_test();
        userconfig::Config {
            settings: Some(userconfig::Settings {
                sound: true,
                sound_threshold: 10,
                ..Default::default()
            }),
            ..Default::default()
        }
        .save()
        .unwrap();

        let ctx = ruagent_core::context::Context::background();
        for (name, duration, reason, want) in [
            ("completed", Duration::from_secs(11), "normal", true),
            ("too short", Duration::from_secs(1), "normal", false),
            ("cancelled", Duration::from_secs(11), "cancelled", false),
            ("failed", Duration::from_secs(11), "error", false),
        ] {
            let mut m = Model::bare(80);
            let played: Arc<Mutex<Vec<ruagent_support::sound::Event>>> =
                Arc::new(Mutex::new(Vec::new()));
            let played_cb = Arc::clone(&played);
            m.play_sound = Some(Box::new(move |_ctx, ev| {
                played_cb.lock().unwrap().push(ev);
            }));

            m.handle_event(
                &ctx,
                crate::events::LeanEvent {
                    generation: 0,
                    inner: crate::events::LeanEventInner::Runtime(Box::new(
                        ruagent_runtime::runtime::event::Event::StreamStarted {
                            session_id: "root".into(),
                            ctx: ruagent_runtime::runtime::event::AgentContext {
                                agent_name: "root".into(),
                                timestamp: Default::default(),
                            },
                        },
                    )),
                    valid: None,
                },
            );
            m.ev.stream_start_time = Some(Instant::now() - duration);
            m.handle_event(
                &ctx,
                crate::events::LeanEvent {
                    generation: 0,
                    inner: crate::events::LeanEventInner::Runtime(Box::new(
                        ruagent_runtime::runtime::event::Event::StreamStarted {
                            session_id: "child".into(),
                            ctx: ruagent_runtime::runtime::event::AgentContext {
                                agent_name: "child".into(),
                                timestamp: Default::default(),
                            },
                        },
                    )),
                    valid: None,
                },
            );
            m.handle_event(
                &ctx,
                crate::events::LeanEvent {
                    generation: 0,
                    inner: crate::events::LeanEventInner::Runtime(Box::new(
                        ruagent_runtime::runtime::event::Event::StreamStopped {
                            session_id: "child".into(),
                            reason: "normal".into(),
                            ctx: ruagent_runtime::runtime::event::AgentContext {
                                agent_name: "child".into(),
                                timestamp: Default::default(),
                            },
                            stream_id: String::new(),
                            finish_reason: None,
                        },
                    )),
                    valid: None,
                },
            );
            assert!(played.lock().unwrap().is_empty(), "{name}");
            assert!(m.ev.busy, "{name}");

            m.handle_event(
                &ctx,
                crate::events::LeanEvent {
                    generation: 0,
                    inner: crate::events::LeanEventInner::Runtime(Box::new(
                        ruagent_runtime::runtime::event::Event::StreamStopped {
                            session_id: "root".into(),
                            reason: reason.into(),
                            ctx: ruagent_runtime::runtime::event::AgentContext {
                                agent_name: "root".into(),
                                timestamp: Default::default(),
                            },
                            stream_id: String::new(),
                            finish_reason: None,
                        },
                    )),
                    valid: None,
                },
            );
            assert_eq!(played.lock().unwrap().len() == 1, want, "{name}");
        }
    }

    // TestFailureSound
    #[test]
    fn failure_sound() {
        use std::sync::{Arc, Mutex};

        let _g = setup_settings_test();
        userconfig::Config {
            settings: Some(userconfig::Settings {
                sound: true,
                ..Default::default()
            }),
            ..Default::default()
        }
        .save()
        .unwrap();

        let ctx = ruagent_core::context::Context::background();
        let mut m = Model::bare(80);
        let played: Arc<Mutex<Vec<ruagent_support::sound::Event>>> =
            Arc::new(Mutex::new(Vec::new()));
        let played_cb = Arc::clone(&played);
        m.play_sound = Some(Box::new(move |_ctx, ev| {
            played_cb.lock().unwrap().push(ev);
        }));

        m.handle_event(
            &ctx,
            crate::events::LeanEvent {
                generation: 0,
                inner: crate::events::LeanEventInner::Runtime(Box::new(
                    ruagent_runtime::runtime::event::Event::Error {
                        session_id: String::new(),
                        error: "failed".into(),
                        code: String::new(),
                    },
                )),
                valid: None,
            },
        );
        assert_eq!(
            *played.lock().unwrap(),
            vec![ruagent_support::sound::Event::Failure]
        );

        userconfig::Config::default().save().unwrap();
        m.handle_event(
            &ctx,
            crate::events::LeanEvent {
                generation: 0,
                inner: crate::events::LeanEventInner::Runtime(Box::new(
                    ruagent_runtime::runtime::event::Event::Error {
                        session_id: String::new(),
                        error: "failed".into(),
                        code: String::new(),
                    },
                )),
                valid: None,
            },
        );
        assert_eq!(played.lock().unwrap().len(), 1);
    }
}
