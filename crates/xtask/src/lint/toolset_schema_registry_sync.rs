//! Port of `lint/toolset_schema_registry_sync.go`: the `Toolset` type enums
//! in `agent-schema.json` match the keys of `default_toolset_creators()` in
//! `crates/teamloader/src/toolsets/creators.rs`, in both directions.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use syn::visit::Visit;

use super::{line_of, Cop, Pass};

pub const REGISTRY: &str = "crates/teamloader/src/toolsets/creators.rs";
const REGISTRY_FN: &str = "default_toolset_creators";

pub struct ToolsetSchemaRegistrySync;

/// Go `toolsetRegistryKeys`: string keys of `(key, creator)` tuples in the
/// registry fn — `"k".to_string()`, `"k".into()`, `String::from("k")` or a
/// bare literal.
pub fn registry_keys(file: &syn::File) -> Option<(BTreeSet<String>, usize)> {
    fn key(e: &syn::Expr) -> Option<String> {
        match e {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => Some(s.value()),
            syn::Expr::MethodCall(m) if m.args.is_empty() => key(&m.receiver),
            syn::Expr::Call(c) if c.args.len() == 1 => key(&c.args[0]),
            _ => None,
        }
    }
    struct V(BTreeSet<String>);
    impl<'ast> Visit<'ast> for V {
        fn visit_expr_tuple(&mut self, t: &'ast syn::ExprTuple) {
            if t.elems.len() == 2 {
                if let Some(k) = key(&t.elems[0]) {
                    self.0.insert(k);
                }
            }
            syn::visit::visit_expr_tuple(self, t);
        }
    }
    let f = file.items.iter().find_map(|i| match i {
        syn::Item::Fn(f) if f.sig.ident == REGISTRY_FN => Some(f),
        _ => None,
    })?;
    let mut v = V(BTreeSet::new());
    v.visit_item_fn(f);
    Some((v.0, line_of(f.sig.ident.span())))
}

/// Go `collectTypeEnums`: every `enum` that is the value of a `type` key.
pub fn collect_type_enums(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, val) in m {
                if k == "type" {
                    if let Some(e) = val.get("enum").and_then(Value::as_array) {
                        out.extend(e.iter().filter_map(Value::as_str).map(str::to_string));
                    }
                }
                collect_type_enums(val, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_type_enums(x, out)),
        _ => {}
    }
}

/// Go `toolsetSchemaEnums`.
pub fn toolset_schema_enums(path: &Path) -> anyhow::Result<BTreeSet<String>> {
    let v: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let mut out = BTreeSet::new();
    if let Some(ts) = v["definitions"].get("Toolset") {
        collect_type_enums(ts, &mut out);
    }
    Ok(out)
}

/// Toolset types registered outside `default_toolset_creators` (the
/// teamloader resolves them itself), so their schema entries are not dead.
pub const REGISTERED_ELSEWHERE: [&str; 0] = [];

impl Cop for ToolsetSchemaRegistrySync {
    fn name(&self) -> &'static str {
        "Lint/ToolsetSchemaRegistrySync"
    }
    fn scope(&self, path: &str) -> bool {
        path == REGISTRY
    }
    fn run(&self, p: &mut Pass<'_>) {
        let Some((keys, line)) = registry_keys(p.file) else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        let schema = match toolset_schema_enums(&p.root.join("agent-schema.json")) {
            Ok(s) => s,
            Err(e) => return p.report(line, format!("read agent-schema.json: {e}")),
        };
        let undocumented: Vec<&str> = keys.difference(&schema).map(String::as_str).collect();
        let dead: Vec<&str> = schema
            .difference(&keys)
            .map(String::as_str)
            .filter(|k| !REGISTERED_ELSEWHERE.contains(k))
            .collect();
        if !undocumented.is_empty() {
            p.report(
                line,
                format!(
                    "toolset type(s) registered but missing from agent-schema.json: {}",
                    undocumented.join(", ")
                ),
            );
        }
        if !dead.is_empty() {
            p.report(
                line,
                format!(
                    "agent-schema.json toolset type(s) not in default_toolset_creators(): {}",
                    dead.join(", ")
                ),
            );
        }
    }
}
