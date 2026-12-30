//! Theme picker handling ported from `docker-agent/pkg/tui/handlers.go`
//! (`handleChangeTheme`, `handleThemePreview`, `handleThemeCancelPreview`,
//! `applyThemeChanged`).

use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::dialog::{new_theme_picker_dialog, ThemeChoice};
use crate::messages::{
    ChangeThemeMsg, OpenThemePickerMsg, ThemeCancelPreviewMsg, ThemeChangedMsg,
    ThemeFileChangedMsg, ThemePreviewMsg,
};
use crate::styles;
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

impl AppModel {
    /// Handles theme messages; gives other messages back.
    pub(crate) fn handle_theme_msg(&mut self, msg: Msg) -> Result<Cmd, Msg> {
        if let Some(c) = msg.downcast_ref::<ChangeThemeMsg>() {
            return Ok(self.change_theme(&c.theme_ref, styles::save_theme_to_user_config));
        }
        if let Some(p) = msg.downcast_ref::<ThemePreviewMsg>() {
            return Ok(self.preview_theme(&p.theme_ref));
        }
        if let Some(c) = msg.downcast_ref::<ThemeCancelPreviewMsg>() {
            if styles::current_theme().r#ref == c.original_ref {
                return Ok(Cmd::none());
            }
            styles::apply_theme_ref(&c.original_ref);
            return Ok(self.apply_theme_changed());
        }
        if msg.is::<ThemeChangedMsg>() {
            return Ok(self.apply_theme_changed());
        }
        if msg.is::<OpenThemePickerMsg>() {
            return Ok(self.open_theme_picker());
        }
        if let Some(f) = msg.downcast_ref::<ThemeFileChangedMsg>() {
            let cmd = self.handle_theme_file_changed(&f.theme_ref);
            return Ok(tea::batch(vec![cmd, self.wait_for_theme_change()]));
        }
        Err(msg)
    }

    /// Go `handleChangeTheme`; `save` is the persistence seam.
    pub(crate) fn change_theme(
        &mut self,
        theme_ref: &str,
        save: impl FnOnce(&str) -> Result<(), String>,
    ) -> Cmd {
        let selecting_auto = theme_ref == styles::AUTO_THEME_REF;
        let was_auto = styles::auto_theme_enabled();
        if styles::get_persisted_theme_ref() == theme_ref
            && styles::auto_theme_enabled() == selecting_auto
        {
            return Cmd::none();
        }
        let theme = match styles::load_theme(&styles::resolve_theme_ref(theme_ref)) {
            Ok(t) => t,
            Err(err) => return notification::error_cmd(format!("Failed to load theme: {err}")),
        };
        styles::set_auto_theme_enabled(selecting_auto);
        styles::apply_theme(Some(theme.clone()));
        self.status_bar.invalidate_cache();
        if let Err(err) = save(theme_ref) {
            tracing::warn!(theme = theme_ref, error = %err, "Failed to save theme to user config");
        }
        let name = if selecting_auto {
            styles::AUTO_THEME_DISPLAY_NAME.to_string()
        } else {
            theme.name.clone()
        };
        let mut cmds = vec![
            notification::success_cmd(format!("Theme changed to {name}")),
            cmd_handler(ThemeChangedMsg),
        ];
        // Keep DEC mode 2031 reporting in sync with the auto selection.
        if selecting_auto && !self.light_dark_mode_set {
            self.light_dark_mode_set = true;
            cmds.push(tea::raw(super::lifecycle::SET_MODE_LIGHT_DARK));
            cmds.push(tea::request_background_color());
        } else if !selecting_auto && was_auto && self.light_dark_mode_set {
            self.light_dark_mode_set = false;
            cmds.push(tea::raw(super::lifecycle::RESET_MODE_LIGHT_DARK));
        }
        tea::sequence(cmds)
    }

    /// Go `handleOpenThemePicker`: only one entry carries the current badge.
    pub(crate) fn handle_open_theme_picker(&mut self) -> Cmd {
        let refs = match styles::list_theme_refs() {
            Ok(r) => r,
            Err(err) => return notification::error_cmd(format!("Failed to list themes: {err}")),
        };
        let current_ref = styles::current_theme().r#ref.clone();
        let auto = styles::auto_theme_enabled();
        let mut choices = vec![ThemeChoice {
            r#ref: styles::AUTO_THEME_REF.to_string(),
            name: styles::AUTO_THEME_DISPLAY_NAME.to_string(),
            is_current: auto,
            is_default: false,
            is_builtin: true,
        }];
        for r in refs {
            let Ok(theme) = styles::load_theme(&r) else {
                continue;
            };
            let name = if theme.name.is_empty() {
                r.strip_prefix(styles::USER_THEME_PREFIX)
                    .unwrap_or(&r)
                    .to_string()
            } else {
                theme.name.clone()
            };
            choices.push(ThemeChoice {
                is_current: !auto && r == current_ref,
                is_default: r == styles::DEFAULT_THEME_REF,
                is_builtin: styles::is_builtin_theme(&r),
                r#ref: r,
                name,
            });
        }
        cmd_handler(OpenDialogMsg {
            model: new_theme_picker_dialog(choices, &current_ref),
            originating_event: None,
        })
    }

    /// Go `handleThemeFileChanged`: hot-reloads an edited theme file.
    pub(crate) fn handle_theme_file_changed(&mut self, theme_ref: &str) -> Cmd {
        // A cancelled watcher may still have queued a change for the old theme.
        if theme_ref != styles::current_theme().r#ref {
            return Cmd::none();
        }
        match styles::load_theme(theme_ref) {
            Err(err) => notification::error_cmd(format!("Failed to hot-reload theme: {err}")),
            Ok(theme) => {
                styles::apply_theme(Some(theme));
                tea::batch(vec![
                    notification::success_cmd("Theme hot-reloaded"),
                    cmd_handler(ThemeChangedMsg),
                ])
            }
        }
    }

    /// Go `handleColorSchemeChange`: the polarity is always recorded; the
    /// theme only changes while the auto theme is active.
    pub(crate) fn handle_color_scheme_change(&mut self, dark: bool) -> Cmd {
        styles::set_terminal_dark(dark);
        if !styles::auto_theme_enabled() {
            return Cmd::none();
        }
        let resolved = styles::resolve_theme_ref(styles::AUTO_THEME_REF);
        if styles::current_theme().r#ref == resolved {
            return Cmd::none();
        }
        match styles::load_theme(&resolved) {
            Err(err) => {
                tracing::warn!(theme = %resolved, error = %err, "Failed to load auto theme for terminal background change");
                Cmd::none()
            }
            Ok(theme) => {
                styles::apply_theme(Some(theme));
                cmd_handler(ThemeChangedMsg)
            }
        }
    }

    /// Go `watchCurrentTheme`: points the watcher at the applied theme so
    /// edits to its file hot-reload it.
    pub(crate) fn watch_current_theme(&mut self) {
        let theme_ref = styles::current_theme().r#ref.clone();
        if let Some((run_ref, token)) = &self.theme_run {
            // Restarting would drop an edit still in the debounce window.
            if *run_ref == theme_ref && !token.is_cancelled() {
                return;
            }
            token.cancel();
        }
        self.theme_run = None;
        if self.theme_cancel.is_cancelled() || theme_ref.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let token = self.theme_cancel.child_token();
        let tx = self.theme_changes_tx.clone();
        let watcher = styles::ThemeWatcher::new(move |cancel, theme_ref| {
            let tx = tx.clone();
            async move {
                if !cancel.is_cancelled() {
                    let _ = tx.send(ThemeFileChangedMsg { theme_ref });
                }
            }
        });
        let run_token = token.clone();
        let run_ref = theme_ref.clone();
        handle.spawn(async move {
            if let Err(err) = watcher.run(run_token.clone(), &run_ref, None).await {
                tracing::warn!(theme = %run_ref, error = %err, "Failed to watch theme file");
            }
            run_token.cancel();
        });
        self.theme_run = Some((theme_ref, token));
    }

    /// Go `waitForThemeChange`.
    pub(crate) fn wait_for_theme_change(&self) -> Cmd {
        let rx = std::sync::Arc::clone(&self.theme_changes_rx);
        let cancel = self.theme_cancel.clone();
        Cmd::new(async move {
            let mut rx = rx.lock().await;
            tokio::select! {
                msg = rx.recv() => msg.map(tea::msg),
                _ = cancel.cancelled() => None,
            }
        })
    }

    /// Go `autoThemeInitCmd`: enables DEC mode 2031 only for the auto theme.
    pub(crate) fn auto_theme_init_cmd(&mut self) -> Cmd {
        if !styles::auto_theme_enabled() {
            return Cmd::none();
        }
        self.light_dark_mode_set = true;
        tea::raw(super::lifecycle::SET_MODE_LIGHT_DARK)
    }

    /// Go `handleThemePreview`: unknown themes are ignored while browsing.
    fn preview_theme(&mut self, theme_ref: &str) -> Cmd {
        let theme_ref = styles::resolve_theme_ref(theme_ref);
        if styles::current_theme().r#ref == theme_ref {
            return Cmd::none();
        }
        let Ok(theme) = styles::load_theme(&theme_ref) else {
            return Cmd::none();
        };
        styles::apply_theme(Some(theme));
        self.apply_theme_changed()
    }

    /// Go `applyThemeChanged`: restyles dialogs and every tab's page and
    /// editor (hidden tabs too, so a tab switch shows the new theme).
    pub(crate) fn apply_theme_changed(&mut self) -> Cmd {
        self.status_bar.invalidate_cache();
        self.watch_current_theme();
        let mut cmds = vec![self.dialog_mgr.update(tea::msg(ThemeChangedMsg))];
        let ids: Vec<String> = self.tabs.keys().cloned().collect();
        for id in ids {
            let visible = id == self.active_tab_id;
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            let effects = tab.chat_page.update_effects(tea::msg(ThemeChangedMsg));
            cmds.push(tab.editor.update(tea::msg(ThemeChangedMsg)));
            for parked in tab.attention_dialogs.iter_mut() {
                cmds.push(parked.dialog.update(tea::msg(ThemeChangedMsg)));
            }
            cmds.push(self.dispatch_effects(effects, visible));
        }
        tea::batch(cmds)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::routing_model as theme_test_model;
    use crate::messages::{ThemeCancelPreviewMsg, ThemePreviewMsg};
    use crate::styles;
    use crate::tea::{self, Model as _};

    /// Restores the default theme when a test ends (the theme is global).
    struct DefaultTheme;
    impl Drop for DefaultTheme {
        fn drop(&mut self) {
            styles::set_auto_theme_enabled(false);
            styles::apply_theme_ref(styles::DEFAULT_THEME_REF);
        }
    }

    #[test]
    fn change_theme_applies_and_persists() {
        let _lock = styles::test_lock();
        let _restore = DefaultTheme;
        let mut m = theme_test_model();
        let mut saved = None;
        let cmd = m.change_theme("dracula", |r| {
            saved = Some(r.to_string());
            Ok(())
        });
        assert!(!cmd.is_none());
        assert_eq!("dracula", styles::current_theme().r#ref);
        assert_eq!(Some("dracula".to_string()), saved);

        let cmd = m.change_theme("no-such-theme", |_| panic!("must not save"));
        assert!(!cmd.is_none(), "load failure is reported");
        assert_eq!("dracula", styles::current_theme().r#ref, "theme unchanged");
    }

    #[test]
    fn preview_then_cancel_restores_original() {
        let _lock = styles::test_lock();
        let _restore = DefaultTheme;
        let mut m = theme_test_model();
        let original = styles::current_theme().r#ref.clone();

        let _ = m.update(tea::msg(ThemePreviewMsg {
            theme_ref: "nord".into(),
            original_ref: original.clone(),
        }));
        assert_eq!("nord", styles::current_theme().r#ref);
        // Unknown previews are ignored while browsing.
        let _ = m.update(tea::msg(ThemePreviewMsg {
            theme_ref: "no-such-theme".into(),
            original_ref: original.clone(),
        }));
        assert_eq!("nord", styles::current_theme().r#ref);

        let _ = m.update(tea::msg(ThemeCancelPreviewMsg {
            original_ref: original.clone(),
        }));
        assert_eq!(original, styles::current_theme().r#ref);
    }
}
