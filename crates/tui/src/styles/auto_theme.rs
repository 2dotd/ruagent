//! Port of `pkg/tui/styles/auto_theme.go` plus the user-config helpers of
//! `theme.go` (`SaveThemeToUserConfig`, `GetPersistedThemeRef`).
//!
//! Go reads `pkg/userconfig` directly. `ruagent-platform::userconfig` is not
//! compiled yet, so the settings come from a [`UserConfigStore`] that the app
//! installs with [`set_user_config_store`]; without one, settings are empty.

use std::sync::atomic::{AtomicBool, Ordering};

use super::theme::DEFAULT_THEME_REF;

/// Sentinel ref that follows the terminal's light/dark background.
pub const AUTO_THEME_REF: &str = "auto";
/// Light counterpart of the default theme.
pub const DEFAULT_LIGHT_THEME_REF: &str = "default-light";
/// Label for the auto theme in pickers and notifications.
pub const AUTO_THEME_DISPLAY_NAME: &str = "Auto (match terminal)";

pub use crate::userconfig::{set_user_config_store, ThemeSettings, UserConfigStore};
use crate::userconfig::store;

static TERMINAL_IS_LIGHT: AtomicBool = AtomicBool::new(false);
static AUTO_THEME_ENABLED: AtomicBool = AtomicBool::new(false);

/// Records the detected terminal background polarity.
pub fn set_terminal_dark(dark: bool) {
    TERMINAL_IS_LIGHT.store(!dark, Ordering::SeqCst);
}

/// Last detected polarity; dark when detection never ran.
pub fn terminal_is_dark() -> bool {
    !TERMINAL_IS_LIGHT.load(Ordering::SeqCst)
}

pub fn set_auto_theme_enabled(enabled: bool) {
    AUTO_THEME_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn auto_theme_enabled() -> bool {
    AUTO_THEME_ENABLED.load(Ordering::SeqCst)
}

/// Maps [`AUTO_THEME_REF`] to `theme_dark`/`theme_light` (or the built-in
/// defaults) for the current polarity; other refs pass through.
pub fn resolve_theme_ref(r: &str) -> String {
    if r != AUTO_THEME_REF {
        return r.to_string();
    }
    let settings = store().map(|s| s.get()).unwrap_or_default();
    if terminal_is_dark() {
        if !settings.theme_dark.is_empty() {
            return settings.theme_dark;
        }
        return DEFAULT_THEME_REF.to_string();
    }
    if !settings.theme_light.is_empty() {
        return settings.theme_light;
    }
    DEFAULT_LIGHT_THEME_REF.to_string()
}

/// Persists `theme_ref`; the default theme clears the setting.
pub fn save_theme_to_user_config(theme_ref: &str) -> Result<(), String> {
    let Some(store) = store() else {
        return Err("saving user config: user config store not configured".into());
    };
    let value = if theme_ref == DEFAULT_THEME_REF { "" } else { theme_ref };
    store
        .save_theme(value)
        .map_err(|e| format!("saving user config: {e}"))
}

/// The persisted theme ref, or "default" when unset or unreadable.
pub fn get_persisted_theme_ref() -> String {
    match store().map(|s| s.load()) {
        Some(Ok(settings)) if !settings.theme.is_empty() => settings.theme,
        _ => DEFAULT_THEME_REF.to_string(),
    }
}
