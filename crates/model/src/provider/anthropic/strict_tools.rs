//! Port of `pkg/model/provider/anthropic/strict_tools.go`: the `strict_tools`
//! provider_opt marks eligible custom tools `strict: true` within Anthropic's
//! request-wide grammar limits. Input schemas are never rewritten.
//!
//! Deviation: Go restores schema keywords the SDK drops on unmarshal
//! (`restoreStrictToolSchemas`); the Rust converter already keeps every
//! root keyword in `input_schema`, so there is nothing to restore.

use serde_json::{Map, Value};

use crate::config::ProviderOpts;
use crate::provider::providerutil;

// Request-wide grammar compilation limits, see
// https://platform.claude.com/docs/en/build-with-claude/structured-outputs#schema-complexity-limits
pub(crate) const MAX_STRICT_TOOLS: usize = 20;
pub(crate) const MAX_STRICT_OPTIONAL: usize = 24;
pub(crate) const MAX_STRICT_UNIONS: usize = 16;

/// Go `strictToolsSelection`: `all` marks every eligible tool and skips the
/// rest; `names` must all be eligible or the request fails fast.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StrictToolsSelection {
    pub all: bool,
    pub names: Vec<String>,
}

/// Go `strictToolsOpt`: a bool or a non-empty list of tool names.
pub(crate) fn strict_tools_opt(opts: &ProviderOpts) -> Option<StrictToolsSelection> {
    let v = opts.get("strict_tools")?;
    if let Some(enabled) = v.as_bool() {
        return enabled.then(|| StrictToolsSelection {
            all: true,
            names: Vec::new(),
        });
    }
    let names = providerutil::get_provider_opt_string_slice(opts, "strict_tools")?;
    (!names.is_empty()).then_some(StrictToolsSelection { all: false, names })
}

impl StrictToolsSelection {
    /// Go `apply` / `applyBeta`: marks the selected custom tools. The Beta
    /// path also charges the structured-output schema against the budget.
    pub(crate) fn apply(
        &self,
        tools: &mut [Value],
        output_schema: Option<&Value>,
    ) -> Result<(), String> {
        let mut budget = StrictBudget::default();
        if let Some(schema) = output_schema {
            match analyze_strict_schema(schema) {
                Ok(stats) => {
                    budget.optional += stats.optional;
                    budget.unions += stats.unions;
                }
                Err(err) if self.all => {
                    tracing::debug!(reason = %err, "Anthropic strict_tools: skipped with incompatible output schema");
                    return Ok(());
                }
                Err(err) => return Err(format!("strict_tools: output schema: {err}")),
            }
        }
        let mut errs = Vec::new();
        let mut seen = Vec::new();
        for tool in tools.iter_mut().filter(|t| is_custom_tool(t)) {
            let name = tool["name"].as_str().unwrap_or_default().to_owned();
            if !self.all && !self.names.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let result = analyze_strict_schema(&tool["input_schema"]).and_then(|s| budget.add(s));
            match result {
                Ok(()) => {
                    tool["strict"] = Value::Bool(true);
                }
                Err(err) if self.all => {
                    tracing::debug!(tool = %name, reason = %err, "Anthropic strict_tools: tool left non-strict");
                }
                Err(err) => errs.push(format!("strict_tools: tool {name:?}: {err}")),
            }
        }
        for name in self.names.iter().filter(|n| !seen.contains(n)) {
            tracing::debug!(tool = %name, "Anthropic strict_tools: named tool not in request");
        }
        if errs.is_empty() {
            Ok(())
        } else {
            // Go errors.Join.
            Err(errs.join("\n"))
        }
    }
}

/// Go `t.OfTool != nil`: a custom tool, not a server tool (web search, ...).
fn is_custom_tool(tool: &Value) -> bool {
    tool.get("input_schema").is_some()
        && matches!(
            tool.get("type").and_then(Value::as_str),
            None | Some("custom")
        )
}

#[derive(Default)]
struct StrictBudget {
    tools: usize,
    optional: usize,
    unions: usize,
}

impl StrictBudget {
    fn add(&mut self, s: StrictSchemaStats) -> Result<(), String> {
        if self.tools >= MAX_STRICT_TOOLS {
            return Err(format!(
                "request would exceed {MAX_STRICT_TOOLS} strict tools"
            ));
        }
        if self.optional + s.optional > MAX_STRICT_OPTIONAL {
            return Err(format!(
                "request would exceed {MAX_STRICT_OPTIONAL} optional parameters across strict tools"
            ));
        }
        if self.unions + s.unions > MAX_STRICT_UNIONS {
            return Err(format!(
                "request would exceed {MAX_STRICT_UNIONS} union-typed parameters across strict tools"
            ));
        }
        self.tools += 1;
        self.optional += s.optional;
        self.unions += s.unions;
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct StrictSchemaStats {
    optional: usize,
    unions: usize,
}

/// Go `strictUnsupportedKeywords`.
const UNSUPPORTED_KEYWORDS: &[&str] = &[
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "maxItems",
    "uniqueItems",
    "contains",
    "minContains",
    "maxContains",
    "prefixItems",
    "additionalItems",
    "minProperties",
    "maxProperties",
    "patternProperties",
    "propertyNames",
    "unevaluatedProperties",
    "unevaluatedItems",
    "pattern",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "dependentRequired",
    "dependentSchemas",
];

/// Go `strictSupportedFormats`.
const SUPPORTED_FORMATS: &[&str] = &[
    "date-time",
    "time",
    "date",
    "duration",
    "email",
    "hostname",
    "uri",
    "ipv4",
    "ipv6",
    "uuid",
];

/// Go `analyzeStrictSchema`: whether `schema` fits the strict subset, and the
/// parameters it charges against the request budget. Read-only.
fn analyze_strict_schema(schema: &Value) -> Result<StrictSchemaStats, String> {
    let root = schema
        .as_object()
        .ok_or_else(|| "input_schema is not a JSON object".to_owned())?;
    let mut w = Walker {
        root,
        stats: StrictSchemaStats::default(),
    };
    w.walk(root, "#", &mut Vec::new())?;
    Ok(w.stats)
}

struct Walker<'a> {
    root: &'a Map<String, Value>,
    stats: StrictSchemaStats,
}

impl<'a> Walker<'a> {
    fn walk(
        &mut self,
        node: &'a Map<String, Value>,
        path: &str,
        refs: &mut Vec<String>,
    ) -> Result<(), String> {
        for kw in UNSUPPORTED_KEYWORDS {
            if node.contains_key(*kw) {
                return Err(format!(
                    "{path}: keyword {kw:?} is not supported in strict mode"
                ));
            }
        }
        if let Some(v) = node.get("minItems") {
            if !matches!(v.as_f64(), Some(n) if n == 0.0 || n == 1.0) {
                return Err(format!("{path}: minItems must be 0 or 1"));
            }
        }
        if let Some(v) = node.get("format") {
            if !v.as_str().is_some_and(|f| SUPPORTED_FORMATS.contains(&f)) {
                let shown = v
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string());
                return Err(format!(
                    "{path}: format {shown} is not supported in strict mode"
                ));
            }
        }
        if let Some(Value::Array(values)) = node.get("enum") {
            if values.iter().any(|v| v.is_object() || v.is_array()) {
                return Err(format!(
                    "{path}: enum values must be strings, numbers, booleans or null"
                ));
            }
        }

        if let Some(r) = node.get("$ref") {
            // Annotated refs are fine; structural siblings need a separate schema.
            if let Some(key) = node.keys().find(|k| {
                !matches!(
                    k.as_str(),
                    "$ref" | "description" | "title" | "$defs" | "definitions"
                )
            }) {
                return Err(format!("{path}: unsupported sibling {key:?} next to $ref"));
            }
            return self.walk_ref(r, path, refs);
        }
        if is_object_schema(node) {
            if node.get("additionalProperties") != Some(&Value::Bool(false)) {
                return Err(format!(
                    "{path}: object must set additionalProperties to false"
                ));
            }
        } else if node.contains_key("additionalProperties") {
            return Err(format!(
                "{path}: additionalProperties is only allowed on objects"
            ));
        }
        if is_union_schema(node) {
            self.stats.unions += 1;
        }

        if let Some(Value::Object(props)) = node.get("properties") {
            let required = required_names(node);
            let mut names: Vec<&String> = props.keys().collect();
            names.sort();
            for name in names {
                if !required.contains(&name.as_str()) {
                    self.stats.optional += 1;
                }
                let sub = props[name].as_object().ok_or_else(|| {
                    format!("{path}/properties/{name}: property schema must be an object")
                })?;
                self.walk(sub, &format!("{path}/properties/{name}"), refs)?;
            }
        }
        if let Some(items) = node.get("items") {
            let sub = items
                .as_object()
                .ok_or_else(|| format!("{path}/items: items must be a single schema"))?;
            self.walk(sub, &format!("{path}/items"), refs)?;
        }
        for kw in ["anyOf", "allOf"] {
            let Some(Value::Array(variants)) = node.get(kw) else {
                continue;
            };
            for (i, v) in variants.iter().enumerate() {
                let sub = v
                    .as_object()
                    .ok_or_else(|| format!("{path}/{kw}/{i}: variant must be a schema"))?;
                if kw == "allOf" && sub.contains_key("$ref") {
                    return Err(format!(
                        "{path}/{kw}/{i}: allOf with $ref is not supported in strict mode"
                    ));
                }
                self.walk(sub, &format!("{path}/{kw}/{i}"), refs)?;
            }
        }
        Ok(())
    }

    fn walk_ref(&mut self, r: &Value, path: &str, refs: &mut Vec<String>) -> Result<(), String> {
        let r = match r.as_str() {
            Some(s) if s == "#" || s.starts_with("#/") => s.to_owned(),
            _ => {
                return Err(format!(
                    "{path}: only local $ref is supported in strict mode"
                ))
            }
        };
        if refs.contains(&r) {
            return Err(format!(
                "{path}: recursive $ref {r:?} is not supported in strict mode"
            ));
        }
        let target = resolve_local_ref(self.root, &r)
            .ok_or_else(|| format!("{path}: $ref {r:?} does not resolve"))?;
        refs.push(r);
        let result = self.walk(target, path, refs);
        refs.pop();
        result
    }
}

/// Go `resolveLocalRef`: a `#/...` JSON pointer through objects and arrays.
fn resolve_local_ref<'a>(
    root: &'a Map<String, Value>,
    pointer: &str,
) -> Option<&'a Map<String, Value>> {
    let mut toks = pointer
        .trim_start_matches('#')
        .split('/')
        .filter(|t| !t.is_empty())
        .map(|t| t.replace("~1", "/").replace("~0", "~"));
    let Some(first) = toks.next() else {
        return Some(root);
    };
    let mut current = root.get(&first)?;
    for tok in toks {
        current = match current {
            Value::Object(m) => m.get(&tok)?,
            Value::Array(a) => a.get(tok.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    current.as_object()
}

fn is_object_schema(node: &Map<String, Value>) -> bool {
    node.contains_key("properties") || has_type(node, "object")
}

fn has_type(node: &Map<String, Value>, want: &str) -> bool {
    match node.get("type") {
        Some(Value::String(t)) => t == want,
        Some(Value::Array(ts)) => ts.iter().any(|t| t.as_str() == Some(want)),
        _ => false,
    }
}

/// Go `isUnionSchema`: anyOf, or a type array of more than one type.
fn is_union_schema(node: &Map<String, Value>) -> bool {
    node.contains_key("anyOf") || matches!(node.get("type"), Some(Value::Array(ts)) if ts.len() > 1)
}

fn required_names(node: &Map<String, Value>) -> Vec<&str> {
    node.get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "strict_tools/tests.rs"]
pub(crate) mod tests;
