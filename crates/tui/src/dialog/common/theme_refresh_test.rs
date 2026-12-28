//! Port of `docker-agent/pkg/tui/dialog/common/theme_refresh_test.go`.

use std::sync::Arc;

use super::multi_choice::{
    new_multi_choice_dialog_inner, MultiChoiceConfig, MultiChoiceDialog, MultiChoiceOption,
};
use crate::core::layout::Model;
use crate::messages::ThemeChangedMsg;
use crate::styles::{self, Theme};
use crate::tea;

struct ThemeRestore(Option<Arc<Theme>>);

impl Drop for ThemeRestore {
    fn drop(&mut self) {
        if let Some(theme) = self.0.take() {
            styles::apply_theme(Some(theme));
        }
    }
}

#[test]
fn test_multi_choice_custom_input_refreshes_on_theme_change() {
    let _g = styles::test_lock();
    let _restore = ThemeRestore(Some(styles::current_theme()));
    styles::apply_theme(Some(Arc::new(styles::default_theme())));
    let before = styles::current().dialog_input_style.clone();

    let mut dialog = new_multi_choice_dialog_inner(MultiChoiceConfig {
        title: "Why?".into(),
        options: vec![MultiChoiceOption {
            id: "a".into(),
            label: "A".into(),
            ..Default::default()
        }],
        allow_custom: true,
        ..Default::default()
    });
    let d: &mut MultiChoiceDialog = &mut dialog;
    assert_eq!(d.custom_input.styles(), before);

    let mut theme = styles::default_theme();
    theme.colors.text_primary = "#123456".into();
    theme.colors.accent = "#316497".into();
    styles::apply_theme(Some(Arc::new(theme)));
    assert_ne!(before, styles::current().dialog_input_style);

    let _ = d.update(tea::msg(ThemeChangedMsg));
    assert_eq!(
        d.custom_input.styles(),
        styles::current().dialog_input_style
    );
}
