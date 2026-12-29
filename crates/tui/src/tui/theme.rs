//! Theme picker handling ported from `docker-agent/pkg/tui/handlers.go`
//! (`handleChangeTheme`, `handleThemePreview`, `handleThemeCancelPreview`,
//! `applyThemeChanged`).

use crate::components::editor::Editor as _;
use crate::components::notification;
use crate::core::cmd_handler;
use crate::messages::{ChangeThemeMsg, ThemeCancelPreviewMsg, ThemeChangedMsg, ThemePreviewMsg};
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
        Err(msg)
    }

    /// Go `handleChangeTheme`; `save` is the persistence seam.
    pub(crate) fn change_theme(
        &mut self,
        theme_ref: &str,
        save: impl FnOnce(&str) -> Result<(), String>,
    ) -> Cmd {
        let selecting_auto = theme_ref == styles::AUTO_THEME_REF;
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
        tea::batch(vec![
            notification::success_cmd(format!("Theme changed to {name}")),
            cmd_handler(ThemeChangedMsg),
        ])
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
    fn apply_theme_changed(&mut self) -> Cmd {
        self.status_bar.invalidate_cache();
        let mut cmds = vec![self.dialog_mgr.update(tea::msg(ThemeChangedMsg))];
        let ids: Vec<String> = self.tabs.keys().cloned().collect();
        for id in ids {
            let visible = id == self.active_tab_id;
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            let effects = tab.chat_page.update_effects(tea::msg(ThemeChangedMsg));
            cmds.push(tab.editor.update(tea::msg(ThemeChangedMsg)));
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
