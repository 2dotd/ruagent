//! The parts of `pkg/userconfig` the TUI reads. `ruagent-platform`'s
//! userconfig module is not compiled yet, so the app installs a
//! [`UserConfigStore`]; without one, settings are empty.

use std::sync::{Arc, RwLock};

/// The theme fields of `userconfig.Settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemeSettings {
    pub theme: String,
    pub theme_dark: String,
    pub theme_light: String,
}

/// `userconfig.Keybinding`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keybinding {
    pub action: String,
    pub keys: Vec<String>,
}

/// The interface fields of `userconfig.Settings`. Go's getters default a
/// missing value to `GetSplitDiffView` → true and `GetExpandThinking` →
/// false, which [`Default`] reproduces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceSettings {
    pub split_diff_view: bool,
    pub expand_thinking: bool,
}

impl Default for InterfaceSettings {
    fn default() -> Self {
        Self {
            split_diff_view: true,
            expand_thinking: false,
        }
    }
}

/// Access to the persisted user settings.
pub trait UserConfigStore: Send + Sync {
    /// `userconfig.Get()`: current settings, empty on failure.
    fn get(&self) -> ThemeSettings;
    /// `userconfig.Load()`.
    fn load(&self) -> Result<ThemeSettings, String>;
    /// `userconfig.Update` setting `settings.theme` ("" clears it).
    fn save_theme(&self, theme: &str) -> Result<(), String>;
    /// `settings.keybindings`.
    fn keybindings(&self) -> Vec<Keybinding> {
        Vec::new()
    }
    /// `settings.GetSplitDiffView` / `settings.GetExpandThinking`.
    fn interface(&self) -> InterfaceSettings {
        InterfaceSettings::default()
    }
}

static STORE: RwLock<Option<Arc<dyn UserConfigStore>>> = RwLock::new(None);

/// Installs the user-config backend.
pub fn set_user_config_store(store: Option<Arc<dyn UserConfigStore>>) {
    *STORE.write().unwrap() = store;
}

pub(crate) fn store() -> Option<Arc<dyn UserConfigStore>> {
    STORE.read().unwrap().clone()
}

/// `userconfig.Get()` interface fields: the [`InterfaceSettings`] defaults
/// when no store is installed.
pub fn interface_settings() -> InterfaceSettings {
    store().map(|s| s.interface()).unwrap_or_default()
}
