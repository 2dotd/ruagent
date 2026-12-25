//! Port of `pkg/tui/styles/hooks.go`.

use std::sync::{Arc, Mutex};

use super::{apply_theme, default_theme, load_theme, Theme};

type Hook = Arc<dyn Fn() + Send + Sync>;

static HOOKS: Mutex<Vec<Hook>> = Mutex::new(Vec::new());

/// Registers `f` to run after every theme application (once per module).
pub fn on_theme_change(f: impl Fn() + Send + Sync + 'static) {
    HOOKS.lock().unwrap().push(Arc::new(f));
}

pub(crate) fn run_theme_change_hooks() {
    let hooks = HOOKS.lock().unwrap().clone();
    for f in hooks {
        f();
    }
}

/// Loads and applies `r`, falling back to the default theme when it does
/// not resolve. Returns the applied theme.
pub fn apply_theme_ref(r: &str) -> Arc<Theme> {
    let theme = load_theme(r).unwrap_or_else(|_| Arc::new(default_theme()));
    apply_theme(Some(theme.clone()));
    theme
}
