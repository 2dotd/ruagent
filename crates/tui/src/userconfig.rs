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
}

static STORE: RwLock<Option<Arc<dyn UserConfigStore>>> = RwLock::new(None);

/// Installs the user-config backend.
pub fn set_user_config_store(store: Option<Arc<dyn UserConfigStore>>) {
    *STORE.write().unwrap() = store;
}

pub(crate) fn store() -> Option<Arc<dyn UserConfigStore>> {
    STORE.read().unwrap().clone()
}
