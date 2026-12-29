use ruagent_core::context::Context;

use crate::core::layout::{Model, Sizeable};

use super::UrlElicitationDialog;

#[test]
fn new_url_elicitation_dialog() {
    let cases = [
        (
            "with message and URL",
            "Please authorize access",
            "https://example.com/auth",
        ),
        ("with empty URL", "Confirmation required", ""),
    ];

    for (name, message, url) in cases {
        let ctx = Context::background();
        let d = UrlElicitationDialog::new_inner(&ctx, message, url, "");
        assert_eq!(d.message, message, "{name}");
        assert_eq!(d.url, url, "{name}");
    }
}

#[test]
fn url_elicitation_dialog_view() {
    let ctx = Context::background();
    let mut d = UrlElicitationDialog::new_inner(
        &ctx,
        "Please visit the URL",
        "https://example.com/callback",
        "",
    );
    d.set_size(100, 50);

    let view = d.view();
    assert!(view.contains("MCP Server Request"));
    assert!(view.contains("Please visit the URL"));
    assert!(view.contains("https://example.com/callback"));
    assert!(view.contains("confirm"));
    assert!(view.contains("cancel"));
    assert!(view.contains("open"));
}

#[test]
fn url_elicitation_dialog_has_open_key_binding() {
    let ctx = Context::background();
    let d = UrlElicitationDialog::new_inner(&ctx, "Test", "https://example.com", "");
    assert!(!d.open_browser.keys().is_empty());
}
