//! Port of `lint/hook_config_sync.go`: the hook event names in
//! `crates/hooks/src/types.rs` (`EventType` constants) and the `HooksConfig`
//! fields in `crates/config/src/latest/types.rs` stay in lock-step. A
//! missing field makes an event unconfigurable; an orphan field parses but
//! never fires.

use std::collections::BTreeMap;

use regex::Regex;

use super::{line_of, Cop, Pass};

pub const CONFIG: &str = "crates/config/src/latest/types.rs";
pub const HOOK_TYPES: &str = "crates/hooks/src/types.rs";
/// Runtime-internal events (Go declares them as `var`, which the Go cop's
/// const scan skips): not configurable in YAML.
pub const INTERNAL_EVENTS: &[&str] = &["pre_tool_use_pre_yolo"];

/// `NAME = "wire"` entries of the `EventType { ... }` block.
pub fn hook_events(types_rs: &str) -> BTreeMap<String, String> {
    let block = Regex::new(r"(?s)EventType\s*\{(.*?)\n\s*\}").unwrap();
    let entry = Regex::new(r#"([A-Z][A-Z0-9_]*)\s*=\s*"([a-z0-9_]+)""#).unwrap();
    let Some(b) = block.captures(types_rs) else {
        return BTreeMap::new();
    };
    entry
        .captures_iter(&b[1])
        .filter(|c| !INTERNAL_EVENTS.contains(&&c[2]))
        .map(|c| (c[1].to_string(), c[2].to_string()))
        .collect()
}

/// Field → JSON name of a struct (serde `rename` honoured).
pub fn struct_json_fields(
    file: &syn::File,
    name: &str,
) -> Option<(BTreeMap<String, String>, usize)> {
    let st = file.items.iter().find_map(|i| match i {
        syn::Item::Struct(s) if s.ident == name => Some(s),
        _ => None,
    })?;
    let mut out = BTreeMap::new();
    for f in &st.fields {
        let Some(id) = &f.ident else { continue };
        let rust = id.to_string();
        let mut json = rust.clone();
        for a in f.attrs.iter().filter(|a| a.path().is_ident("serde")) {
            let _ = a.parse_nested_meta(|m| {
                if m.path.is_ident("rename") {
                    json = m.value()?.parse::<syn::LitStr>()?.value();
                } else if m.input.peek(syn::Token![=]) {
                    let _: syn::Expr = m.value()?.parse()?;
                }
                Ok(())
            });
        }
        out.insert(rust, json);
    }
    Some((out, line_of(st.ident.span())))
}

pub struct HookConfigSync;

impl Cop for HookConfigSync {
    fn name(&self) -> &'static str {
        "Lint/HookConfigSync"
    }
    fn scope(&self, path: &str) -> bool {
        path == CONFIG
    }
    fn run(&self, p: &mut Pass<'_>) {
        let Ok(types_rs) = std::fs::read_to_string(p.root.join(HOOK_TYPES)) else {
            return;
        };
        let events = hook_events(&types_rs);
        if events.is_empty() {
            return;
        }
        let Some((fields, line)) = struct_json_fields(p.file, "HooksConfig") else {
            return;
        };
        let wires: Vec<&String> = fields.values().collect();
        let missing: Vec<String> = events
            .iter()
            .filter(|(_, w)| !wires.contains(w))
            .map(|(n, w)| format!("{n}={w:?}"))
            .collect();
        if !missing.is_empty() {
            p.report(
                line,
                format!(
                    "HooksConfig is missing field(s) for hook event(s): {}",
                    missing.join(", ")
                ),
            );
        }
        let orphans: Vec<String> = fields
            .iter()
            .filter(|(_, j)| !events.values().any(|w| w == *j))
            .map(|(f, j)| format!("{f} json:{j:?}"))
            .collect();
        if !orphans.is_empty() {
            p.report(line, format!("HooksConfig field(s) without a matching EventType constant in {HOOK_TYPES}: {}", orphans.join(", ")));
        }
    }
}
