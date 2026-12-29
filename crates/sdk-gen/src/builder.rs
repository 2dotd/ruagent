//! The non-reflective half of Go's builder: `overrides.go` (schemas for
//! types with custom JSON encoding), `toolsetconfig.go` (the `Toolset`
//! union, one variant per type, restricted by `Toolset::validate`),
//! `main.go` `eventUnion`, and `schema.go` `enumSchema` / `addDef` /
//! `defName` checks.
//!
//! Go reads the validate restrictions from Go source with go/ast; this reads
//! them from the Rust port (`crates/config/src/latest/validate.rs`) with
//! syn, so the SDK union follows the Rust validation rules.

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Map, Value};
use syn::visit::Visit;

use crate::names::pascal_name;
use crate::{is_reserved, Def, Error, Result, UNION_NAME};

// ---- overrides.go ----

/// Go `durationSchema`.
pub fn duration_schema() -> Value {
    json!({"type": "string", "description": "Go duration string such as \"1m30s\"; empty when unset."})
}

/// Go `streamIdleTimeoutSchema`.
pub fn stream_idle_timeout_schema() -> Value {
    json!({"anyOf": [
        {"type": "string", "description": "Positive Go duration."},
        {"type": "integer", "enum": [-1], "description": "Disable the idle timer."},
        {"type": "null", "description": "Inherit the next setting."},
    ]})
}

/// Go `instructionFilesSchema`.
pub fn instruction_files_schema() -> Value {
    json!({"anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]})
}

/// Go `skillsConfigSchema`.
pub fn skills_config_schema() -> Value {
    json!({"anyOf": [
        {"type": "boolean"},
        {"type": "array", "items": {"anyOf": [{"type": "string"}, {"$ref": "#/$defs/InlineSkill"}]}},
    ]})
}

/// Go `thinkingBudgetSchema`.
pub fn thinking_budget_schema() -> Value {
    json!({"anyOf": [{"type": "string", "description": "Effort level."}, {"type": "integer", "description": "Token budget."}]})
}

/// Go `taskBudgetSchema`.
pub fn task_budget_schema() -> Value {
    json!({"anyOf": [
        {"type": "integer", "description": "Token budget."},
        {"type": "object", "properties": {"type": {"type": "string"}, "total": {"type": "integer"}}, "required": ["type", "total"]},
    ]})
}

/// Go `ragStrategyConfigSchema`: strategy parameters sit next to the known
/// keys, the database is its path.
pub fn rag_strategy_config_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": {"type": "string"},
            "docs": {"type": "array", "items": {"type": "string"}},
            "database": {"type": "string"},
            "chunking": {"$ref": "#/$defs/RAGChunkingConfig"},
            "limit": {"type": "integer"},
        },
        "additionalProperties": true,
    })
}

/// Go `config.overrides`, by def name.
pub fn overrides() -> Vec<(&'static str, Value)> {
    vec![
        ("Duration", duration_schema()),
        ("StreamIdleTimeout", stream_idle_timeout_schema()),
        ("InstructionFiles", instruction_files_schema()),
        ("SkillsConfig", skills_config_schema()),
        ("ThinkingBudget", thinking_budget_schema()),
        ("TaskBudget", task_budget_schema()),
        ("RAGStrategyConfig", rag_strategy_config_schema()),
    ]
}

/// Replaces each overridden def's schema, keeping its `$comment` (Go sets
/// the comment on every def after building it).
pub fn apply_overrides(defs: &mut [Def]) {
    for (name, schema) in overrides() {
        if let Some(d) = defs.iter_mut().find(|d| d.name == name) {
            let comment = d.schema.get("$comment").cloned();
            let mut s = schema;
            if let (Value::Object(m), Some(c)) = (&mut s, comment) {
                m.insert("$comment".into(), c);
            }
            d.schema = s;
        }
    }
}

// ---- schema.go enumSchema / addDef / defName ----

/// Go `enumSchema`: the constants, then extra values, deduped.
pub fn enum_schema(values: &[&str], extra: &[&str]) -> Result<Value> {
    if values.is_empty() {
        return Err(Error::other("no string constants found"));
    }
    let mut out: Vec<&str> = Vec::new();
    for v in values.iter().chain(extra) {
        if !out.contains(v) {
            out.push(v);
        }
    }
    Ok(json!({"type": "string", "enum": out}))
}

/// Go `defName` + `addDef` checks: no TypeScript-global shadowing, no two
/// defs with one name.
pub fn check_def_names(defs: &[Def]) -> Result<()> {
    let mut seen = HashSet::new();
    for d in defs {
        if is_reserved(&d.name) {
            return Err(Error::other(format!(
                "{} shadows a TypeScript global: add an explicit name",
                d.name
            )));
        }
        if !seen.insert(d.name.as_str()) {
            return Err(Error::other(format!(
                "{} is already the name of another type: add an explicit name for one of them",
                d.name
            )));
        }
    }
    Ok(())
}

// ---- main.go eventUnion ----

/// Go `eventUnion`: narrows each event's `type` to its discriminator and
/// returns the union def (module of the first event, members sorted by ref).
pub fn event_union(defs: &mut [Def], events: &BTreeMap<String, String>) -> Result<Def> {
    if defs.iter().any(|d| d.name == UNION_NAME) {
        return Err(Error::other(format!(
            "{UNION_NAME} is already the name of a type"
        )));
    }
    let mut module = String::new();
    let mut members = Vec::new();
    for (key, name) in events {
        let d = defs
            .iter_mut()
            .find(|d| &d.name == name)
            .ok_or_else(|| Error::other(format!("event {name} has no def")))?;
        let disc = d.schema["properties"]["type"].clone();
        if disc["type"] != "string" {
            return Err(Error::other(format!(
                "event {} has no string \"type\" field",
                d.name
            )));
        }
        let mut narrowed = Map::new();
        narrowed.insert("const".into(), Value::String(key.clone()));
        if let Some(desc) = disc.get("description") {
            narrowed.insert("description".into(), desc.clone());
        }
        d.schema["properties"]["type"] = Value::Object(narrowed);
        if module.is_empty() {
            module = d.module.clone();
        }
        members.push(format!("#/$defs/{}", d.name));
    }
    members.sort();
    let one_of: Vec<Value> = members.into_iter().map(|r| json!({"$ref": r})).collect();
    Ok(Def {
        name: UNION_NAME.into(),
        module,
        schema: json!({"description": "Any event streamed by a session, discriminated by `type`.", "oneOf": one_of}),
    })
}

// ---- toolsetconfig.go ----

/// Go `config.toolsetFields`: fields validation accepts on any type,
/// restricted to the types that use them.
pub const TOOLSET_FIELDS: &[(&str, &[&str])] =
    &[("api_config", &["api"]), ("webhook_config", &["webhook"])];

/// Rust source the restrictions are read from.
pub const VALIDATE_RS: &str = include_str!("../../config/src/latest/validate.rs");
pub const METHODS_RS: &str = include_str!("../../config/src/latest/methods.rs");
pub const TYPES_RS: &str = include_str!("../../config/src/latest/types.rs");

/// Go `jsonFields` for `Toolset`, from the Rust struct's serde attributes:
/// Rust field name → JSON name.
pub fn json_names(types_rs: &str, type_name: &str) -> Result<BTreeMap<String, String>> {
    let file = syn::parse_file(types_rs).map_err(|e| Error::other(format!("types.rs: {e}")))?;
    let st = file
        .items
        .iter()
        .find_map(|i| match i {
            syn::Item::Struct(s) if s.ident == type_name => Some(s),
            _ => None,
        })
        .ok_or_else(|| Error::other(format!("struct {type_name} not found")))?;
    let mut out = BTreeMap::new();
    for f in &st.fields {
        let Some(ident) = &f.ident else { continue };
        let rust = ident.to_string().trim_start_matches("r#").to_string();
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
    Ok(out)
}

/// `self.<field>` reads (and `self.<method>()` calls) inside an expression.
#[derive(Default)]
struct SelfUses {
    fields: Vec<String>,
    methods: Vec<String>,
    /// Locals bound to a receiver field (`let r = &self.remote;`).
    aliases: BTreeMap<String, String>,
}

/// The receiver field `e` names (`self.f`, `&self.f`).
fn self_field(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Reference(r) => self_field(&r.expr),
        syn::Expr::Field(f) => match (&*f.base, &f.member) {
            (syn::Expr::Path(p), syn::Member::Named(n)) if p.path.is_ident("self") => {
                Some(n.to_string().trim_start_matches("r#").to_string())
            }
            _ => None,
        },
        _ => None,
    }
}

impl<'ast> Visit<'ast> for SelfUses {
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if matches!(&*m.receiver, syn::Expr::Path(p) if p.path.is_ident("self")) {
            self.methods.push(m.method.to_string());
        }
        syn::visit::visit_expr_method_call(self, m);
    }
    fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
        if let (syn::Expr::Path(p), syn::Member::Named(n)) = (&*f.base, &f.member) {
            if p.path.is_ident("self") {
                self.fields
                    .push(n.to_string().trim_start_matches("r#").to_string());
            } else if let Some(target) = p
                .path
                .get_ident()
                .and_then(|i| self.aliases.get(&i.to_string()))
            {
                self.fields.push(target.clone());
            }
        }
        syn::visit::visit_expr_field(self, f);
    }
}

/// Go `allowedTypes`: `t != "x"` and `is(&["a", ...])` literals.
fn allowed_types(cond: &syn::Expr) -> Vec<String> {
    #[derive(Default)]
    struct V(Vec<String>);
    impl<'ast> Visit<'ast> for V {
        fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
            if matches!(b.op, syn::BinOp::Ne(_))
                && matches!(&*b.left, syn::Expr::Path(p) if p.path.is_ident("t"))
            {
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = &*b.right
                {
                    self.0.push(s.value());
                }
            }
            syn::visit::visit_expr_binary(self, b);
        }
        fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
            if matches!(&*c.func, syn::Expr::Path(p) if p.path.is_ident("is")) {
                struct L<'a>(&'a mut Vec<String>);
                impl<'ast> Visit<'ast> for L<'_> {
                    fn visit_lit_str(&mut self, s: &'ast syn::LitStr) {
                        self.0.push(s.value());
                    }
                }
                for a in &c.args {
                    L(&mut self.0).visit_expr(a);
                }
            }
            syn::visit::visit_expr_call(self, c);
        }
    }
    let mut v = V::default();
    v.visit_expr(cond);
    v.0
}

/// Go `returnedMessage`: the `fail(...)` message of an if-body, resolving a
/// local `const` used as the message.
fn failure_message(body: &syn::Block, consts: &BTreeMap<String, String>) -> String {
    #[derive(Default)]
    struct V(Option<syn::Expr>);
    impl<'ast> Visit<'ast> for V {
        fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
            if matches!(&*c.func, syn::Expr::Path(p) if p.path.is_ident("fail"))
                && c.args.len() == 1
            {
                self.0 = Some(c.args[0].clone());
            }
            syn::visit::visit_expr_call(self, c);
        }
    }
    let mut v = V::default();
    v.visit_block(body);
    match v.0 {
        Some(syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        })) => s.value(),
        Some(syn::Expr::Path(p)) => p
            .path
            .get_ident()
            .and_then(|i| consts.get(&i.to_string()))
            .cloned()
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn impl_methods<'a>(file: &'a syn::File, type_name: &str) -> BTreeMap<String, &'a syn::ImplItemFn> {
    let mut out = BTreeMap::new();
    for item in &file.items {
        if let syn::Item::Impl(i) = item {
            if matches!(&*i.self_ty, syn::Type::Path(p) if p.path.is_ident(type_name)) {
                for it in &i.items {
                    if let syn::ImplItem::Fn(f) = it {
                        out.insert(f.sig.ident.to_string(), f);
                    }
                }
            }
        }
    }
    out
}

/// Go `toolsetRestrictions`: per JSON field, the types `Toolset::validate`
/// allows it on (its leading `X can only be used with ...` checks).
pub fn toolset_restrictions(
    validate_rs: &str,
    methods_rs: &str,
    types_rs: &str,
) -> Result<BTreeMap<String, Vec<String>>> {
    let parse =
        |s: &str, n: &str| syn::parse_file(s).map_err(|e| Error::other(format!("{n}: {e}")));
    let validate_file = parse(validate_rs, "validate.rs")?;
    let methods_file = parse(methods_rs, "methods.rs")?;
    let mut methods = impl_methods(&methods_file, "Toolset");
    methods.extend(impl_methods(&validate_file, "Toolset"));
    let validate = methods
        .get("validate")
        .ok_or_else(|| Error::other("Toolset::validate not found"))?;
    let json = json_names(types_rs, "Toolset")?;

    let mut consts = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for stmt in &validate.block.stmts {
        if let syn::Stmt::Local(l) = stmt {
            if let (syn::Pat::Ident(id), Some(init)) = (&l.pat, &l.init) {
                if let Some(f) = self_field(&init.expr) {
                    aliases.insert(id.ident.to_string(), f);
                }
            }
        }
        if let syn::Stmt::Item(syn::Item::Const(c)) = stmt {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &*c.expr
            {
                consts.insert(c.ident.to_string(), s.value());
            }
        }
    }

    let mut restricted: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for stmt in &validate.block.stmts {
        let syn::Stmt::Expr(syn::Expr::If(ifx), _) = stmt else {
            continue;
        };
        if !failure_message(&ifx.then_branch, &consts).contains("can only be used with") {
            continue;
        }
        let types = allowed_types(&ifx.cond);
        let mut uses = SelfUses {
            aliases: aliases.clone(),
            ..Default::default()
        };
        uses.visit_expr(&ifx.cond);
        // Go `referencedFields`: follow the receiver's methods.
        for m in std::mem::take(&mut uses.methods) {
            let f = methods.get(&m).ok_or_else(|| {
                Error::other(format!("self.{m} is neither an encoded field nor a method"))
            })?;
            let mut inner = SelfUses::default();
            inner.visit_block(&f.block);
            uses.fields.extend(inner.fields);
        }
        let fields: Vec<String> = uses
            .fields
            .iter()
            .filter(|f| *f != "type")
            .filter_map(|f| json.get(f).cloned())
            .collect();
        if types.is_empty() || fields.is_empty() {
            return Err(Error::other("cannot read the toolset type restriction"));
        }
        for f in fields {
            let e = restricted.entry(f).or_default();
            for t in &types {
                if !e.contains(t) {
                    e.push(t.clone());
                }
            }
        }
    }
    if restricted.is_empty() {
        return Err(Error::other(
            "no type restrictions found in Toolset::validate",
        ));
    }
    for (field, types) in TOOLSET_FIELDS {
        if restricted.contains_key(*field) {
            return Err(Error::other(format!(
                "toolset validation already restricts {field:?}: drop it from TOOLSET_FIELDS"
            )));
        }
        restricted.insert(
            (*field).into(),
            types.iter().map(|t| t.to_string()).collect(),
        );
    }
    Ok(restricted)
}

/// Go `toolsetSchema`: from the flat `Toolset` schema, one variant def per
/// type (`<Pascal>Toolset`) and the union. A variant keeps the fields its
/// type may use; a disallowed field that is always encoded stays, optional.
pub fn toolset_union(
    flat: &Value,
    restricted: &BTreeMap<String, Vec<String>>,
    types: &[String],
    comment: &str,
    module: &str,
) -> Result<(Value, Vec<Def>)> {
    let props = flat["properties"]
        .as_object()
        .ok_or_else(|| Error::other("toolset schema has no properties"))?;
    if !props.contains_key("type") {
        return Err(Error::other("toolsets have no \"type\" field"));
    }
    for field in restricted.keys() {
        if !props.contains_key(field) {
            return Err(Error::other(format!(
                "toolset validation restricts {field:?}, which is not encoded"
            )));
        }
    }
    let flat_required: Vec<&str> = crate::schema::list(flat, "required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut defs = Vec::new();
    let mut one_of = Vec::new();
    for typ in types {
        let mut vprops = Map::new();
        let mut vreq = Vec::new();
        for (name, schema) in props {
            let mut required = flat_required.contains(&name.as_str());
            let allowed = restricted.get(name);
            if name == "type" {
                vprops.insert(name.clone(), json!({"const": typ}));
                required = true;
            } else if !matches!(allowed, Some(a) if !a.contains(typ)) || required {
                if matches!(allowed, Some(a) if !a.contains(typ)) {
                    required = false;
                }
                vprops.insert(name.clone(), schema.clone());
            } else {
                continue;
            }
            if required {
                vreq.push(Value::String(name.clone()));
            }
        }
        let mut variant = Map::new();
        variant.insert("type".into(), "object".into());
        variant.insert("properties".into(), Value::Object(vprops));
        variant.insert("$comment".into(), comment.into());
        if !vreq.is_empty() {
            variant.insert("required".into(), Value::Array(vreq));
        }
        let name = format!("{}Toolset", pascal_name(typ));
        one_of.push(json!({"$ref": format!("#/$defs/{name}")}));
        defs.push(Def {
            name,
            module: module.into(),
            schema: Value::Object(variant),
        });
    }
    Ok((json!({"oneOf": one_of}), defs))
}

/// Re-derives the rule-based parts of `defs` from the Rust sources: the
/// override schemas, the `Toolset` union and its variants (from
/// `Toolset::validate`), and the name checks. The flat Toolset schema is
/// recovered from the existing variants.
pub fn rebuild_with_rust_rules(defs: &mut Vec<Def>) -> Result<()> {
    apply_overrides(defs);
    let union = defs
        .iter()
        .find(|d| d.name == "Toolset")
        .cloned()
        .ok_or_else(|| Error::other("no Toolset def"))?;
    let mut variants = Vec::new();
    for r in crate::schema::list(&union.schema, "oneOf") {
        let name = r["$ref"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches("#/$defs/");
        let d = defs
            .iter()
            .find(|d| d.name == name)
            .ok_or_else(|| Error::other(format!("no {name} def")))?;
        variants.push(d.schema.clone());
    }
    let types: Vec<String> = variants
        .iter()
        .filter_map(|v| {
            v["properties"]["type"]["const"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    let restricted = toolset_restrictions(VALIDATE_RS, METHODS_RS, TYPES_RS)?;
    let comment = crate::schema::str_field(&union.schema, "$comment").to_string();
    let (mut schema, built) = toolset_union(
        &flat_toolset(&variants),
        &restricted,
        &types,
        &comment,
        &union.module,
    )?;
    schema["$comment"] = Value::String(comment);
    let names: HashSet<String> = built
        .iter()
        .map(|d| d.name.clone())
        .chain(["Toolset".to_string()])
        .collect();
    defs.retain(|d| !names.contains(&d.name));
    defs.push(Def { schema, ..union });
    defs.extend(built);
    defs.sort_by(|a, b| a.name.cmp(&b.name));
    check_def_names(defs)
}

/// The flat Toolset schema the variants were cut from: property order
/// merged from every variant, a field required where any variant requires it.
pub fn flat_toolset(variants: &[Value]) -> Value {
    // Each variant keeps the flat order, so the flat order is a topological
    // order of the "a before b" pairs; ties go to first appearance.
    let mut keys: Vec<String> = Vec::new();
    let mut props = Map::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut required: Vec<Value> = Vec::new();
    for v in variants {
        let names: Vec<&String> = v["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, _)| k)
            .collect();
        for (k, s) in v["properties"].as_object().into_iter().flatten() {
            if !props.contains_key(k) {
                keys.push(k.clone());
                props.insert(
                    k.clone(),
                    if k == "type" {
                        json!({"type": "string"})
                    } else {
                        s.clone()
                    },
                );
            }
        }
        for w in names.windows(2) {
            edges.entry(w[0].clone()).or_default().push(w[1].clone());
        }
        for r in crate::schema::list(v, "required") {
            if r != "type" && !required.contains(r) {
                required.push(r.clone());
            }
        }
    }
    let mut indegree: BTreeMap<&str, usize> = keys.iter().map(|k| (k.as_str(), 0)).collect();
    for tos in edges.values() {
        for t in tos {
            *indegree.get_mut(t.as_str()).unwrap() += 1;
        }
    }
    let mut order = Vec::new();
    let mut done = HashSet::new();
    while order.len() < keys.len() {
        let Some(next) = keys
            .iter()
            .find(|k| !done.contains(k.as_str()) && indegree[k.as_str()] == 0)
            .cloned()
        else {
            // A cycle would mean variants disagree on order; keep first-seen order.
            order.extend(keys.iter().filter(|k| !done.contains(k.as_str())).cloned());
            break;
        };
        done.insert(next.clone());
        for t in edges.get(&next).into_iter().flatten() {
            *indegree.get_mut(t.as_str()).unwrap() -= 1;
        }
        order.push(next);
    }
    let props: Map<String, Value> = order
        .into_iter()
        .map(|k| (k.clone(), props[&k].clone()))
        .collect();
    json!({"type": "object", "properties": props, "required": required})
}

#[cfg(test)]
#[path = "builder_tests.rs"]
mod tests;
