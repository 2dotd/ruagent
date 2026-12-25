//! Port of `auto_theme_test.go`. Go points `paths.SetConfigDir` at a temp
//! config file; here a fake [`UserConfigStore`] plays that role.

use std::sync::{Arc, Mutex};

use crate::styles::colorutil::{contrast_ratio, contrast_ratio_hex, relative_luminance_hex};
use crate::styles::*;

#[derive(Default)]
struct FakeStore {
    settings: Mutex<ThemeSettings>,
    fail_load: bool,
}

impl UserConfigStore for FakeStore {
    fn get(&self) -> ThemeSettings {
        self.settings.lock().unwrap().clone()
    }
    fn load(&self) -> Result<ThemeSettings, String> {
        if self.fail_load {
            return Err("broken".into());
        }
        Ok(self.get())
    }
    fn save_theme(&self, theme: &str) -> Result<(), String> {
        self.settings.lock().unwrap().theme = theme.to_string();
        Ok(())
    }
}

/// Isolates polarity, enabled flag and the store; restores them on drop.
struct Isolated {
    dark: bool,
    enabled: bool,
}

impl Drop for Isolated {
    fn drop(&mut self) {
        set_user_config_store(None);
        set_terminal_dark(self.dark);
        set_auto_theme_enabled(self.enabled);
    }
}

fn isolate(store: Option<Arc<FakeStore>>) -> Isolated {
    let saved = Isolated {
        dark: terminal_is_dark(),
        enabled: auto_theme_enabled(),
    };
    set_user_config_store(store.map(|s| s as Arc<dyn UserConfigStore>));
    saved
}

#[test]
fn terminal_polarity_defaults_to_dark() {
    let _g = test_lock();
    let _i = isolate(None);
    set_terminal_dark(true);
    assert!(terminal_is_dark());
    set_terminal_dark(false);
    assert!(!terminal_is_dark());
}

#[test]
fn auto_theme_enabled_round_trip() {
    let _g = test_lock();
    let _i = isolate(None);
    set_auto_theme_enabled(true);
    assert!(auto_theme_enabled());
    set_auto_theme_enabled(false);
    assert!(!auto_theme_enabled());
}

#[test]
fn resolve_theme_ref_passes_through_concrete_refs() {
    let _g = test_lock();
    let _i = isolate(None);
    assert_eq!(resolve_theme_ref("nord"), "nord");
    assert_eq!(resolve_theme_ref(DEFAULT_THEME_REF), DEFAULT_THEME_REF);
    assert_eq!(resolve_theme_ref(""), "");
}

#[test]
fn resolve_theme_ref_auto_defaults() {
    let _g = test_lock();
    let _i = isolate(None);
    set_terminal_dark(true);
    assert_eq!(resolve_theme_ref(AUTO_THEME_REF), DEFAULT_THEME_REF);
    set_terminal_dark(false);
    assert_eq!(resolve_theme_ref(AUTO_THEME_REF), DEFAULT_LIGHT_THEME_REF);
}

#[test]
fn resolve_theme_ref_auto_honors_configured_pair() {
    let _g = test_lock();
    let store = Arc::new(FakeStore::default());
    *store.settings.lock().unwrap() = ThemeSettings {
        theme: "auto".into(),
        theme_dark: "tokyo-night".into(),
        theme_light: "gruvbox-light".into(),
    };
    let _i = isolate(Some(store));
    set_terminal_dark(true);
    assert_eq!(resolve_theme_ref(AUTO_THEME_REF), "tokyo-night");
    set_terminal_dark(false);
    assert_eq!(resolve_theme_ref(AUTO_THEME_REF), "gruvbox-light");
}

#[test]
fn save_and_get_persisted_theme_ref() {
    let _g = test_lock();
    let store = Arc::new(FakeStore::default());
    let _i = isolate(Some(store.clone()));
    assert_eq!(get_persisted_theme_ref(), DEFAULT_THEME_REF);
    save_theme_to_user_config("nord").unwrap();
    assert_eq!(get_persisted_theme_ref(), "nord");
    save_theme_to_user_config(DEFAULT_THEME_REF).unwrap();
    assert_eq!(store.get().theme, "");
    assert_eq!(get_persisted_theme_ref(), DEFAULT_THEME_REF);

    set_user_config_store(Some(Arc::new(FakeStore {
        fail_load: true,
        ..Default::default()
    })));
    assert_eq!(get_persisted_theme_ref(), DEFAULT_THEME_REF);
    set_user_config_store(None);
    assert!(save_theme_to_user_config("nord").is_err());
}

#[test]
fn default_light_theme_loads() {
    let theme = load_theme(DEFAULT_LIGHT_THEME_REF).unwrap();
    assert_eq!(theme.name, "Default Light");
    assert!(is_builtin_theme(DEFAULT_LIGHT_THEME_REF));
    assert!(ThemeRegistry::new()
        .list_theme_refs()
        .unwrap()
        .contains(&DEFAULT_LIGHT_THEME_REF.to_string()));
}

#[test]
fn user_theme_named_auto_lists_under_user_prefix() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("auto.yaml"), "name: Not The Sentinel\n").unwrap();
    let refs = ThemeRegistry::with_themes_dir(dir.path()).list_theme_refs().unwrap();
    assert!(refs.contains(&format!("{USER_THEME_PREFIX}{AUTO_THEME_REF}")));
    assert!(!refs.contains(&AUTO_THEME_REF.to_string()));
}

#[test]
fn default_light_theme_contrast() {
    let theme = load_theme(DEFAULT_LIGHT_THEME_REF).unwrap();
    let c = &theme.colors;
    assert!(relative_luminance_hex(&c.background).unwrap() > 0.5);
    let checks: &[(&str, &str, &str, f64)] = &[
        ("text_bright on background", &c.text_bright, &c.background, 7.0),
        ("text_primary on background", &c.text_primary, &c.background, 7.0),
        ("text_secondary on background", &c.text_secondary, &c.background, 4.5),
        ("text_muted on background", &c.text_muted, &c.background, 4.5),
        ("accent on background", &c.accent, &c.background, 4.5),
        ("accent_muted on background", &c.accent_muted, &c.background, 4.5),
        ("success on background", &c.success, &c.background, 4.5),
        ("error on background", &c.error, &c.background, 4.5),
        ("warning on background", &c.warning, &c.background, 4.5),
        ("info on background", &c.info, &c.background, 4.5),
        ("highlight on background", &c.highlight, &c.background, 4.5),
        ("error_strong on background", &c.error_strong, &c.background, 4.5),
        ("text_primary on background_alt", &c.text_primary, &c.background_alt, 4.5),
        ("text_primary on selected", &c.text_primary, &c.selected, 4.5),
        ("selected_fg on brand", &c.selected_fg, &c.brand, 4.5),
        ("tab_active_fg on tab_active_bg", &c.tab_active_fg, &c.tab_active_bg, 4.5),
        ("tab_inactive_fg on tab_bg", &c.tab_inactive_fg, &c.tab_bg, 4.5),
        ("placeholder on background", &c.placeholder, &c.background, 4.5),
        ("badge_accent on background", &c.badge_accent, &c.background, 4.5),
        ("badge_info on background", &c.badge_info, &c.background, 4.5),
        ("badge_success on background", &c.badge_success, &c.background, 4.5),
        ("success on diff_add_bg", &c.success, &c.diff_add_bg, 4.5),
        ("error on diff_remove_bg", &c.error, &c.diff_remove_bg, 4.5),
        ("markdown heading on background", &theme.markdown.heading, &c.background, 4.5),
        ("markdown link on background", &theme.markdown.link, &c.background, 4.5),
    ];
    for (name, fg, bg, min) in checks {
        let ratio = contrast_ratio_hex(fg, bg).unwrap_or_else(|| panic!("{name}: invalid colors"));
        assert!(ratio >= *min, "{name}: {ratio:.2} < {min}");
    }
}

#[test]
fn emphasis_styles_readable_on_light_theme() {
    let _g = test_lock();
    let original = current_theme();
    apply_theme(Some(load_theme(DEFAULT_LIGHT_THEME_REF).unwrap()));
    let s = current();
    for (name, style, bg) in [
        ("HighlightWhiteStyle", &s.highlight_white_style, s.background),
        ("PaletteCategoryStyle", &s.palette_category_style, s.background),
        ("ResizeHandleActiveStyle", &s.resize_handle_active_style, s.background),
        ("ThumbActiveStyle", &s.thumb_active_style, s.background_alt),
    ] {
        assert!(contrast_ratio(style.get_foreground(), bg) >= 4.5, "{name}");
    }
    apply_theme(Some(original));
}
