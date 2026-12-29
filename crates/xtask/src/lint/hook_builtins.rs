//! Ports of `lint/hook_builtins_registered.go` and
//! `lint/hook_builtins_documented.go`, run on
//! `crates/hooks/src/builtins/mod.rs` (Go `pkg/hooks/builtins/builtins.go`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use regex::Regex;
use syn::visit::Visit;

use super::{is_test_path, line_of, Cop, Pass};

pub const BUILTINS: &str = "crates/hooks/src/builtins/mod.rs";
/// Go `docs/configuration/hooks/index.md`; optional in this repo.
pub const REFERENCE: &str = "docs/configuration/hooks/index.md";

/// Exported `pub const NAME: &str = "value"` in the builtins dir, keyed by
/// ident. `skip` lists file names to ignore (Go `SkipFiles`).
pub fn builtin_consts(dir: &Path, skip: &[&str]) -> std::io::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !name.ends_with(".rs") || skip.contains(&name.as_str()) || is_test_path(&name) {
            continue;
        }
        let Some(file) = super::parse(&std::fs::read_to_string(&path)?) else {
            continue;
        };
        for item in &file.items {
            if let syn::Item::Const(c) = item {
                if !matches!(c.vis, syn::Visibility::Public(_)) {
                    continue;
                }
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = &*c.expr
                {
                    out.insert(c.ident.to_string(), s.value());
                }
            }
        }
    }
    Ok(out)
}

/// First-argument idents of every `.register_builtin(NAME, …)` call.
fn registered_names(file: &syn::File) -> BTreeSet<String> {
    struct V(BTreeSet<String>);
    impl<'ast> Visit<'ast> for V {
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            if m.method == "register_builtin" {
                if let Some(syn::Expr::Path(p)) = m.args.first() {
                    if let Some(last) = p.path.segments.last() {
                        self.0.insert(last.ident.to_string());
                    }
                }
            }
            syn::visit::visit_expr_method_call(self, m);
        }
    }
    let mut v = V(BTreeSet::new());
    v.visit_file(file);
    v.0
}

fn module_line(p: &Pass<'_>) -> usize {
    p.file
        .items
        .iter()
        .find_map(|i| match i {
            syn::Item::Fn(f) if f.sig.ident == "register" => Some(line_of(f.sig.ident.span())),
            _ => None,
        })
        .unwrap_or(1)
}

fn builtins_dir(p: &Pass<'_>) -> std::path::PathBuf {
    p.root
        .join(p.path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

pub struct HookBuiltinsRegistered;

impl Cop for HookBuiltinsRegistered {
    fn name(&self) -> &'static str {
        "Lint/HookBuiltinsRegistered"
    }
    fn scope(&self, path: &str) -> bool {
        path == BUILTINS
    }
    fn run(&self, p: &mut Pass<'_>) {
        // Stateful embedder-owned builtins have their own entry points.
        let Ok(declared) = builtin_consts(
            &builtins_dir(p),
            &["mod.rs", "snapshot.rs", "keep_awake.rs"],
        ) else {
            return;
        };
        let got = registered_names(p.file);
        let missing: Vec<&str> = declared
            .keys()
            .filter(|k| !got.contains(*k))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let line = module_line(p);
            p.report(
                line,
                format!(
                    "builtins::register is missing registration(s) for: {}",
                    missing.join(", ")
                ),
            );
        }
    }
}

/// Go `singleQuotedNames`.
pub fn single_quoted_names(text: &str) -> BTreeSet<String> {
    Regex::new(r"'([a-z][a-z0-9_]*)' \(")
        .unwrap()
        .captures_iter(text)
        .map(|c| c[1].to_string())
        .collect()
}

/// Go `hookBuiltinsInSchema`.
pub fn hook_builtins_in_schema(path: &Path) -> anyhow::Result<BTreeSet<String>> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let desc = v["definitions"]["HookDefinition"]["properties"]["type"]["description"]
        .as_str()
        .unwrap_or_default();
    Ok(single_quoted_names(desc))
}

/// Go `hookBuiltinsInReference`: names in the first `| Builtin …` table.
pub fn hook_builtins_in_reference(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_table = false;
    for line in text.lines().map(str::trim) {
        if !in_table {
            in_table = line.starts_with("| Builtin");
            continue;
        }
        if !line.starts_with('|') {
            break;
        }
        if let Some((name, _)) = line.strip_prefix("| `").and_then(|r| r.split_once('`')) {
            names.insert(name.to_string());
        }
    }
    names
}

pub struct HookBuiltinsDocumented;

impl Cop for HookBuiltinsDocumented {
    fn name(&self) -> &'static str {
        "Lint/HookBuiltinsDocumented"
    }
    fn scope(&self, path: &str) -> bool {
        path == BUILTINS
    }
    fn run(&self, p: &mut Pass<'_>) {
        let Ok(declared) = builtin_consts(&builtins_dir(p), &["mod.rs"]) else {
            return;
        };
        if declared.is_empty() {
            return;
        }
        let line = module_line(p);
        let schema = match hook_builtins_in_schema(&p.root.join("agent-schema.json")) {
            Ok(s) => s,
            Err(e) => return p.report(line, format!("read agent-schema.json: {e}")),
        };
        let missing: Vec<&str> = declared
            .values()
            .filter(|v| !schema.contains(*v))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            p.report(
                line,
                format!(
                    "agent-schema.json is missing hook builtin(s): {}",
                    missing.join(", ")
                ),
            );
        }
        // Deviation: the hook reference lives in docker-agent's docs site;
        // checked only when this repo carries it.
        if let Ok(text) = std::fs::read_to_string(p.root.join(REFERENCE)) {
            let docs = hook_builtins_in_reference(&text);
            let missing: Vec<&str> = declared
                .values()
                .filter(|v| !docs.contains(*v))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                p.report(
                    line,
                    format!(
                        "{REFERENCE} is missing hook builtin(s): {}",
                        missing.join(", ")
                    ),
                );
            }
        }
    }
}
