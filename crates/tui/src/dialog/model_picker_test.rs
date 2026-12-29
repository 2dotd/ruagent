use ruagent_runtime::runtime::modelcatalog::ModelChoice;

use crate::core::layout::Model;
use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::help::new_help_dialog;
use crate::dialog::internal::testutil::collect_msgs;
use crate::messages::{ChangeModelMsg, RefreshModelPickerMsg};
use crate::tea::{
    Key, KeyMod, KeyPressMsg, WindowSizeMsg, KEY_DOWN, KEY_ENTER, KEY_ESCAPE, KEY_PGDOWN, KEY_PGUP,
    KEY_UP,
};

use super::{
    format_context_cell, format_cost_per_million, matches_model_picker_origin, model_reference,
    new_model_picker_dialog, right_align, validate_custom_model_spec, ModelPickerDialog,
};

fn mc(name: &str, r#ref: &str, provider: &str, model: &str) -> ModelChoice {
    ModelChoice {
        name: name.to_string(),
        r#ref: r#ref.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        ..Default::default()
    }
}

#[test]
fn model_picker_navigation() {
    let mut def = mc("default_model", "default_model", "openai", "gpt-4o");
    def.is_default = true;
    let models = vec![
        def,
        mc("fast_model", "fast_model", "openai", "gpt-4o-mini"),
        mc(
            "smart_model",
            "smart_model",
            "anthropic",
            "claude-sonnet-4-0",
        ),
    ];

    let mut d = ModelPickerDialog::new_inner(models, "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    assert_eq!(d.core.selected, 0);
    assert!(d.filtered[0].is_default);

    let down = || KeyPressMsg(Key::new(KEY_DOWN, KeyMod::NONE));
    let up = || KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE));

    let _ = d.update(Box::new(down()));
    assert_eq!(d.core.selected, 1);
    let _ = d.update(Box::new(down()));
    assert_eq!(d.core.selected, 2);
    let _ = d.update(Box::new(down()));
    assert_eq!(d.core.selected, 2);
    let _ = d.update(Box::new(up()));
    assert_eq!(d.core.selected, 1);
}

#[test]
fn model_picker_filtering() {
    let mut def = mc(
        "default_model",
        "default_model",
        "anthropic",
        "claude-sonnet-4-0",
    );
    def.is_default = true;
    let models = vec![
        def,
        mc("openai_model", "openai_model", "openai", "gpt-4o"),
        mc(
            "anthropic_model",
            "anthropic_model",
            "anthropic",
            "claude-sonnet-4-0",
        ),
        mc("gemini_model", "gemini_model", "google", "gemini-2.5-flash"),
    ];

    let mut d = ModelPickerDialog::new_inner(models, "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    assert_eq!(d.filtered.len(), 4);

    for ch in "openai".chars() {
        let _ = d.update(Box::new(KeyPressMsg(Key::rune(ch))));
    }
    assert!(!d.filtered.is_empty());
    assert_eq!(d.filtered[0].name, "openai_model");
    assert_eq!(d.core.selected, 0);
}

#[test]
fn model_picker_custom_model() {
    let mut def = mc("default_model", "openai/gpt-4o", "openai", "gpt-4o");
    def.is_default = true;
    let mut d = ModelPickerDialog::new_inner(vec![def], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    for ch in "openai/gpt-4".chars() {
        let _ = d.update(Box::new(KeyPressMsg(Key::rune(ch))));
    }
    assert!(d.filtered.len() >= 2);
    let custom = d.filtered.last().unwrap();
    assert_eq!(custom.name, "Custom: openai/gpt-4");
    assert_eq!(custom.r#ref, "openai/gpt-4");
}

#[test]
fn model_picker_refresh_shortcut() {
    let mut def = mc("default_model", "default_model", "openai", "gpt-4o");
    def.is_default = true;
    let mut d = ModelPickerDialog::new_inner(vec![def], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new('r' as u32, KeyMod::CTRL))));
    assert!(!cmd.is_none());
    let msgs = collect_msgs(cmd);
    let msg = msgs[0].downcast_ref::<RefreshModelPickerMsg>().unwrap();
    assert!(matches_model_picker_origin(
        Some(&mut d),
        msg.origin.as_deref()
    ));
    assert!(msg.query.is_empty());
    assert!(d.core.text_input.value().is_empty());
    assert!(d.view().contains("refresh"));
}

#[test]
fn model_picker_r_types_into_search() {
    let mut d =
        ModelPickerDialog::new_inner(vec![mc("model_r", "model_r", "openai", "gpt-4o")], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let cmd = d.update(Box::new(KeyPressMsg(Key::rune('r'))));
    assert_eq!(d.core.text_input.value(), "r");
    assert!(cmd.is_none());
}

#[test]
fn model_picker_refresh_shortcut_works_with_search() {
    let mut d =
        ModelPickerDialog::new_inner(vec![mc("model_r", "model_r", "openai", "gpt-4o")], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let _ = d.update(Box::new(KeyPressMsg(Key::rune('m'))));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new('r' as u32, KeyMod::CTRL))));
    assert_eq!(d.core.text_input.value(), "m");
    let msgs = collect_msgs(cmd);
    let msg = msgs[0].downcast_ref::<RefreshModelPickerMsg>().unwrap();
    assert!(matches_model_picker_origin(
        Some(&mut d),
        msg.origin.as_deref()
    ));
    assert_eq!(msg.query, "m");
}

#[test]
fn matches_model_picker_origin_rejects_invalid_identity() {
    let mut picker = new_model_picker_dialog(Vec::new());
    let mut help = new_help_dialog(Vec::new());
    assert!(!matches_model_picker_origin(Some(picker.as_mut()), None));
    assert!(!matches_model_picker_origin(None, None));
    let picker_ptr = picker
        .as_any_mut()
        .downcast_ref::<ModelPickerDialog>()
        .unwrap() as *const ModelPickerDialog as usize;
    assert!(!matches_model_picker_origin(
        Some(help.as_mut()),
        Some(&picker_ptr as &(dyn std::any::Any + Send))
    ));
}

#[test]
fn model_picker_sorting() {
    let mut def = mc("default_model", "default_model", "anthropic", "claude");
    def.is_default = true;
    let models = vec![
        mc("z_model", "z_model", "openai", "gpt-4o"),
        def,
        mc("a_model", "a_model", "anthropic", "claude"),
    ];
    let d = ModelPickerDialog::new_inner(models, "");
    assert!(d.models[0].is_default);
    assert_eq!(d.models[1].name, "a_model");
    assert_eq!(d.models[2].name, "z_model");
}

#[test]
fn model_picker_view_shows_selection() {
    let mut m1 = mc("model_one", "model_one", "openai", "gpt-4o");
    m1.is_current = true;
    let m2 = mc("model_two", "model_two", "anthropic", "claude");
    let mut d = ModelPickerDialog::new_inner(vec![m1, m2], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let view = d.view();
    assert!(view.contains("Select Model"));
    assert!(view.contains("model_one"));
    assert!(view.contains("model_two"));
    assert!(view.contains("(current)"));
}

#[test]
fn model_picker_page_navigation() {
    let models: Vec<ModelChoice> = (0..30)
        .map(|i| {
            let name = format!("model_{}", (b'a' + (i % 26) as u8) as char);
            mc(&name, &name, "openai", "gpt-4o")
        })
        .collect();

    let mut d = ModelPickerDialog::new_inner(models, "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let _ = d.view();

    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_PGDOWN, KeyMod::NONE))));
    assert!(d.core.scrollview.scroll_offset() > 0);
    let _ = d.update(Box::new(KeyPressMsg(Key::new(KEY_PGUP, KeyMod::NONE))));
    assert_eq!(d.core.scrollview.scroll_offset(), 0);
}

#[test]
fn model_picker_escape() {
    let mut d = ModelPickerDialog::new_inner(
        vec![mc("default_model", "default_model", "openai", "gpt-4o")],
        "",
    );
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ESCAPE, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(msgs.iter().any(|m| m.is::<CloseDialogMsg>()));
}

#[test]
fn model_picker_select_default() {
    let mut def = mc("default_model", "default_model", "openai", "gpt-4o");
    def.is_default = true;
    let mut d = ModelPickerDialog::new_inner(vec![def], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));

    let cmd = d.update(Box::new(KeyPressMsg(Key::new(KEY_ENTER, KeyMod::NONE))));
    let msgs = collect_msgs(cmd);
    assert!(msgs.iter().any(|m| m.downcast_ref::<ChangeModelMsg>()
        == Some(&ChangeModelMsg {
            model_ref: String::new()
        })));
}

#[test]
fn validate_custom_model_spec_cases() {
    let valid = [
        "",
        "openai/gpt-4o",
        "anthropic/claude-sonnet-4-0",
        "openai/gpt-4o,anthropic/claude-sonnet-4-0",
        "  openai / gpt-4o , google / gemini-2.5-flash  ",
    ];
    for spec in valid {
        assert!(validate_custom_model_spec(spec).is_ok(), "{spec}");
    }
    let invalid = [
        "gpt-4o",
        "/gpt-4o",
        "openai/",
        "openai/gpt-4o,invalid",
        "openai/gpt-4o,/claude",
    ];
    for spec in invalid {
        assert!(validate_custom_model_spec(spec).is_err(), "{spec}");
    }
}

#[test]
fn model_picker_sorting_with_catalog() {
    let mut cat = mc("cat_model", "openai/gpt-4o", "openai", "gpt-4o");
    cat.is_catalog = true;
    let mut cust = mc("cust_model", "openai/custom", "openai", "custom");
    cust.is_custom = true;
    let mut cfg = mc("cfg_model", "cfg_model", "openai", "gpt-4o");
    cfg.is_default = true;

    let d = ModelPickerDialog::new_inner(vec![cust, cat, cfg], "");
    assert!(!d.models[0].is_catalog && !d.models[0].is_custom);
    assert!(d.models[1].is_catalog);
    assert!(d.models[2].is_custom);
}

#[test]
fn model_picker_catalog_separator() {
    let mut cat = mc("cat_model", "openai/gpt-4o", "openai", "gpt-4o");
    cat.is_catalog = true;
    let cfg = mc("cfg_model", "cfg_model", "openai", "gpt-4o");
    let mut d = ModelPickerDialog::new_inner(vec![cfg, cat], "");
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let view = d.view();
    assert!(view.contains("Other models"));
}

#[test]
fn model_picker_custom_separator_with_catalog() {
    let mut cat = mc("cat_model", "openai/gpt-4o", "openai", "gpt-4o");
    cat.is_catalog = true;
    let mut cust = mc("cust_model", "openai/custom", "openai", "custom");
    cust.is_custom = true;
    let mut d = ModelPickerDialog::new_inner(vec![cat, cust], "");
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 100,
        height: 50,
    }));
    let view = d.view();
    assert!(view.contains("Custom models"));
}

#[test]
fn model_picker_catalog_filtering() {
    let mut cat = mc(
        "claude-3-5",
        "anthropic/claude-3-5",
        "anthropic",
        "claude-3-5",
    );
    cat.is_catalog = true;
    let cfg = mc("gpt-4o", "gpt-4o", "openai", "gpt-4o");
    let mut d = ModelPickerDialog::new_inner(vec![cfg, cat], "");
    for ch in "claude".chars() {
        let _ = d.update(Box::new(KeyPressMsg(Key::rune(ch))));
    }
    assert_eq!(d.filtered.len(), 1);
    assert_eq!(d.filtered[0].name, "claude-3-5");
}

#[test]
fn format_cost_per_million_cases() {
    for (cost, want) in [
        (0.0, "—"),
        (0.001, "$0.0010"),
        (0.005, "$0.0050"),
        (0.01, "$0.01"),
        (0.3, "$0.30"),
        (0.075, "$0.07"),
        (3.0, "$3"),
        (2.5, "$2.5"),
        (15.0, "$15"),
        (1.99, "$1.99"),
    ] {
        assert_eq!(format_cost_per_million(cost), want, "cost={cost}");
    }
}

#[test]
fn stats_cell_formatting() {
    assert_eq!(format_cost_per_million(0.0), "—");
    assert_eq!(format_cost_per_million(3.0), "$3");
    assert_eq!(format_context_cell(0), "—");
    assert_eq!(format_context_cell(200_000), "200.0K");
}

#[test]
fn right_align_cases() {
    assert_eq!(right_align("foo", 6), "   foo");
    assert_eq!(right_align("foobar", 4), "foobar");
    assert_eq!(right_align("foo", 3), "foo");
}

#[test]
fn model_reference_cases() {
    assert_eq!(
        model_reference(&mc("", "", "openai", "gpt-4o")),
        "openai/gpt-4o"
    );
    assert_eq!(
        model_reference(&mc("", "", "", "openai/gpt-4o,anthropic/claude")),
        "openai/gpt-4o,anthropic/claude"
    );
    let mut custom = mc("", "openai/custom", "", "");
    custom.is_custom = true;
    assert_eq!(model_reference(&custom), "openai/custom");
}

#[test]
fn model_picker_shows_pricing_in_row() {
    let mut def = mc("default_model", "default_model", "openai", "gpt-4o");
    def.is_default = true;
    def.input_cost = 2.5;
    def.output_cost = 10.0;
    def.context_limit = 128_000;

    let mut d = ModelPickerDialog::new_inner(vec![def], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 50,
    }));

    let view = d.view();
    assert!(view.contains("Input/1M"));
    assert!(view.contains("Output/1M"));
    assert!(view.contains("Context"));
    assert!(view.contains("$2.5"));
    assert!(view.contains("$10"));
    assert!(view.contains("128.0K"));
    let ref_idx = view.find("Reference").expect("Reference");
    assert!(!view[..ref_idx].contains("openai/gpt-4o"));
}

#[test]
fn model_picker_details_panel() {
    let mut m = mc(
        "claude",
        "anthropic/claude-sonnet-4-0",
        "anthropic",
        "claude-sonnet-4-0",
    );
    m.is_catalog = true;
    m.family = "claude".to_string();
    m.input_cost = 3.0;
    m.output_cost = 15.0;
    m.cache_read_cost = 0.3;
    m.cache_write_cost = 3.75;
    m.context_limit = 200_000;
    m.output_limit = 8_192;
    m.input_modalities = vec!["text".to_string(), "image".to_string()];
    m.output_modalities = vec!["text".to_string()];

    let mut d = ModelPickerDialog::new_inner(vec![m], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 140,
        height: 50,
    }));

    let view = d.view();
    assert!(view.contains("Reference"));
    assert!(view.contains("anthropic/claude-sonnet-4-0"));
    assert!(view.contains("claude family"));
    assert!(view.contains("Pricing"));
    assert!(view.contains("$3 in"));
    assert!(view.contains("$15 out"));
    assert!(view.contains("$0.30 cache read"));
    assert!(view.contains("$3.75 cache write"));
    assert!(view.contains("per 1M tokens"));
    assert!(view.contains("Limits"));
    assert!(view.contains("200.0K context window"));
    assert!(view.contains("8.2K max output"));
    assert!(view.contains("Modalities"));
    assert!(view.contains("text, image"));
    assert!(view.contains("→"));
}

#[test]
fn model_picker_details_panel_missing_info() {
    let mut m = mc("plain", "plain", "openai", "gpt-4o");
    m.is_default = true;
    let mut d = ModelPickerDialog::new_inner(vec![m], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 120,
        height: 50,
    }));
    assert!(d.view().contains("unavailable"));
}

#[test]
fn model_picker_dmr_metadata() {
    let mut m = mc("ai/qwen3", "dmr/ai/qwen3", "dmr", "ai/qwen3");
    m.architecture = "qwen3".to_string();
    m.parameters = "8B".to_string();
    m.quantization = "Q4_K_M".to_string();
    m.size = "4.9 GiB".to_string();
    m.context_limit = 32768;

    let mut d = ModelPickerDialog::new_inner(vec![m], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 140,
        height: 50,
    }));
    let view = d.view();
    for value in ["qwen3", "8B", "Q4_K_M", "4.9 GiB", "32.8K context window"] {
        assert!(view.contains(value), "missing {value}");
    }
}

#[test]
fn dmr_metadata_preserves_configured_pricing() {
    let mut m = mc("local", "local", "dmr", "");
    m.parameters = "8B".to_string();
    m.input_cost = 1.0;

    let mut d = ModelPickerDialog::new_inner(vec![m], "");
    let _ = d.init();
    let _ = d.update(Box::new(WindowSizeMsg {
        width: 140,
        height: 50,
    }));
    assert!(d.view().contains("$1 in"));
}
