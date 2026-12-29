//! Port of `cmd/root/run_theme_test.go`.

use std::sync::Arc;

use ruagent_tui::styles;

use super::run::{apply_theme, validate_theme};
use crate::test_support::DirsGuard;

struct ThemeGuard {
    theme: Arc<styles::Theme>,
    dark: bool,
    auto: bool,
}

impl ThemeGuard {
    fn capture() -> Self {
        Self {
            theme: styles::current_theme(),
            dark: styles::terminal_is_dark(),
            auto: styles::auto_theme_enabled(),
        }
    }
}

impl Drop for ThemeGuard {
    fn drop(&mut self) {
        styles::apply_theme(Some(Arc::clone(&self.theme)));
        styles::set_terminal_dark(self.dark);
        styles::set_auto_theme_enabled(self.auto);
    }
}

#[test]
fn validate_theme_rows() {
    let _theme_lock = styles::test_lock();

    validate_theme("nord").unwrap();
    validate_theme(styles::DEFAULT_THEME_REF).unwrap();
    validate_theme(styles::AUTO_THEME_REF).unwrap();

    let err = validate_theme("does-not-exist").unwrap_err().to_string();
    assert!(err.contains("does-not-exist"));
    assert!(err.contains("available themes"));
    assert!(err.contains(styles::AUTO_THEME_REF));

    assert!(validate_theme("../../etc/passwd").is_err());
}

#[test]
fn apply_theme_precedence() {
    let _global_lock = crate::test_lock::lock_blocking();
    let _theme_lock = styles::test_lock();
    let _dirs = DirsGuard::new();
    let _restore = ThemeGuard::capture();

    apply_theme("nord");
    assert_eq!(styles::current_theme().r#ref, "nord");

    apply_theme("does-not-exist");
    assert_eq!(styles::current_theme().r#ref, styles::DEFAULT_THEME_REF);

    apply_theme("");
    assert_eq!(styles::current_theme().r#ref, styles::DEFAULT_THEME_REF);

    apply_theme(styles::AUTO_THEME_REF);
    assert_eq!(styles::current_theme().r#ref, styles::DEFAULT_THEME_REF);
    assert!(styles::auto_theme_enabled());
    assert!(styles::terminal_is_dark());

    apply_theme("nord");
    assert_eq!(styles::current_theme().r#ref, "nord");
    assert!(!styles::auto_theme_enabled());
}
