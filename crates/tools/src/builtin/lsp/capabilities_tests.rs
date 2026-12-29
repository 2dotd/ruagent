//! Port of `pkg/tools/builtin/lsp/lsp_capabilities_test.go`.

use std::sync::atomic::AtomicUsize;

use serde_json::json;

use super::*;

fn handler() -> Arc<Handler> {
    LspToolSet::new("nope", Vec::new(), Vec::new(), "/tmp", None)
        .handler
        .clone()
}

fn names(tools: &[Tool]) -> Vec<String> {
    let mut n: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
    n.sort();
    n
}

// Go TestFilterByCapabilities_NoCapsKeepsAll: unknown capabilities (before
// initialize) expose the full catalogue.
#[test]
fn no_caps_keeps_all() {
    let all = all_lsp_tools(&handler());
    let n = all.len();
    assert_eq!(filter_by_capabilities(all, None).len(), n);
}

// Go TestFilterByCapabilities_AlwaysOnTools.
#[test]
fn always_on_tools_survive_empty_caps() {
    let caps = ServerCapabilities::default();
    let got = names(&filter_by_capabilities(
        all_lsp_tools(&handler()),
        Some(&caps),
    ));
    assert!(got.contains(&TOOL_NAME_LSP_WORKSPACE.to_string()));
    assert!(got.contains(&TOOL_NAME_LSP_DIAGNOSTICS.to_string()));
}

// Go TestFilterByCapabilities_GatedToolsHidden.
#[test]
fn gated_tools_hidden_without_provider() {
    let caps = ServerCapabilities::default();
    let got = names(&filter_by_capabilities(
        all_lsp_tools(&handler()),
        Some(&caps),
    ));
    for name in [
        TOOL_NAME_LSP_HOVER,
        TOOL_NAME_LSP_DEFINITION,
        TOOL_NAME_LSP_REFERENCES,
        TOOL_NAME_LSP_DOCUMENT_SYMBOLS,
        TOOL_NAME_LSP_WORKSPACE_SYMBOLS,
        TOOL_NAME_LSP_RENAME,
        TOOL_NAME_LSP_CODE_ACTIONS,
        TOOL_NAME_LSP_FORMAT,
        TOOL_NAME_LSP_CALL_HIERARCHY,
        TOOL_NAME_LSP_TYPE_HIERARCHY,
        TOOL_NAME_LSP_IMPLEMENTATIONS,
        TOOL_NAME_LSP_SIGNATURE_HELP,
        TOOL_NAME_LSP_INLAY_HINTS,
    ] {
        assert!(
            !got.contains(&name.to_string()),
            "tool {name:?} must be hidden when its provider is missing"
        );
    }
}

// Go TestFilterByCapabilities_ProviderTrue: true and options objects enable,
// explicit false hides.
#[test]
fn provider_true_or_options_enable() {
    let caps = ServerCapabilities {
        hover_provider: Some(json!(true)),
        definition_provider: Some(json!({"workDoneProgress": true})),
        rename_provider: Some(json!({"prepareProvider": true})),
        references_provider: Some(json!(false)),
        ..Default::default()
    };
    let got = names(&filter_by_capabilities(
        all_lsp_tools(&handler()),
        Some(&caps),
    ));
    assert!(got.contains(&TOOL_NAME_LSP_HOVER.to_string()));
    assert!(got.contains(&TOOL_NAME_LSP_DEFINITION.to_string()));
    assert!(got.contains(&TOOL_NAME_LSP_RENAME.to_string()));
    assert!(!got.contains(&TOOL_NAME_LSP_REFERENCES.to_string()));
}

// Go TestIsProviderEnabled (5 cases).
#[test]
fn is_provider_enabled_contract() {
    for (name, v, want) in [
        ("nil", None, false),
        ("false", Some(json!(false)), false),
        ("true", Some(json!(true)), true),
        ("empty-options", Some(json!({})), true),
        ("populated-options", Some(json!({"x": 1})), true),
    ] {
        assert_eq!(is_provider_enabled(v.as_ref()), want, "case={name}");
    }
}

// Go TestSubscribeToolsChanged_RegisterAndFire.
#[test]
fn subscribe_tools_changed_register_and_fire() {
    let tool = LspToolSet::new("nope", Vec::new(), Vec::new(), "/tmp", None);
    let called = Arc::new(AtomicUsize::new(0));
    let c = called.clone();
    let _unsub = tool.subscribe_tools_changed(Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    tool.handler.fire_tools_changed();
    assert_eq!(called.load(Ordering::SeqCst), 1);
}

// Go TestSubscribeToolsChanged_FanOut: subscriptions release independently.
#[test]
fn subscribe_tools_changed_fan_out() {
    let tool = LspToolSet::new("nope", Vec::new(), Vec::new(), "/tmp", None);
    let first = Arc::new(AtomicUsize::new(0));
    let second = Arc::new(AtomicUsize::new(0));
    let (f, s) = (first.clone(), second.clone());
    let unsub_first = tool.subscribe_tools_changed(Arc::new(move || {
        f.fetch_add(1, Ordering::SeqCst);
    }));
    let _unsub_second = tool.subscribe_tools_changed(Arc::new(move || {
        s.fetch_add(1, Ordering::SeqCst);
    }));
    tool.handler.fire_tools_changed();
    unsub_first();
    tool.handler.fire_tools_changed();
    assert_eq!(first.load(Ordering::SeqCst), 1);
    assert_eq!(second.load(Ordering::SeqCst), 2);
}

// Port-side: after initialize, Tools() applies the advertised capabilities.
#[tokio::test]
async fn tools_filter_once_capabilities_are_known() {
    let tool = LspToolSet::new("nope", Vec::new(), Vec::new(), "/tmp", None);
    tool.handler.server.lock().unwrap().capabilities = Some(ServerCapabilities {
        hover_provider: Some(json!(true)),
        ..Default::default()
    });
    let got = names(&tool.tools(&Context::background()).await.unwrap());
    assert_eq!(
        got,
        vec![
            TOOL_NAME_LSP_DIAGNOSTICS.to_string(),
            TOOL_NAME_LSP_HOVER.to_string(),
            TOOL_NAME_LSP_WORKSPACE.to_string(),
        ]
    );
}
