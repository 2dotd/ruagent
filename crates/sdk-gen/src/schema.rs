//! JSON Schema plumbing: the `jsonschema-go` wire encoding the published
//! schema files use, and reading those files back into [`Def`]s.

use serde_json::{Map, Value};

use crate::{Def, Error, Result, UNION_NAME};

/// `jsonschema-go` `Schema.MarshalJSON` key order: `type`, `properties`,
/// `dependencies`, `items`, then the struct field order. Unknown keys
/// (Go `Extra`) follow, sorted.
const KEY_ORDER: &[&str] = &[
    "type",
    "properties",
    "dependencies",
    "items",
    "$id",
    "$schema",
    "$ref",
    "$comment",
    "$defs",
    "definitions",
    "$anchor",
    "$dynamicAnchor",
    "$dynamicRef",
    "$vocabulary",
    "title",
    "description",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "examples",
    "enum",
    "const",
    "multipleOf",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "pattern",
    "prefixItems",
    "minItems",
    "maxItems",
    "additionalItems",
    "uniqueItems",
    "contains",
    "minContains",
    "maxContains",
    "unevaluatedItems",
    "minProperties",
    "maxProperties",
    "required",
    "dependentRequired",
    "patternProperties",
    "additionalProperties",
    "propertyNames",
    "unevaluatedProperties",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "dependentSchemas",
    "contentEncoding",
    "contentMediaType",
    "contentSchema",
    "format",
];

/// Keys whose value is a schema.
const SCHEMA_KEYS: &[&str] = &[
    "items",
    "additionalItems",
    "contains",
    "unevaluatedItems",
    "additionalProperties",
    "propertyNames",
    "unevaluatedProperties",
    "not",
    "if",
    "then",
    "else",
    "contentSchema",
];
/// Keys whose value is a list of schemas.
const SCHEMA_LIST_KEYS: &[&str] = &["prefixItems", "allOf", "anyOf", "oneOf"];
/// Keys whose value maps names to schemas (Go maps: marshalled sorted),
/// except `properties`, which keeps its order.
const SCHEMA_MAP_KEYS: &[&str] = &[
    "$defs",
    "definitions",
    "patternProperties",
    "dependentSchemas",
    "dependencies",
];

/// Re-encodes a schema the way `jsonschema-go` marshals it: canonical key
/// order, `{}` as `true`, `{"not": true}` as `false`.
pub fn canonical(v: &Value) -> Value {
    let Value::Object(m) = v else {
        return v.clone();
    };
    let mut fields: Map<String, Value> = Map::new();
    for (k, val) in m {
        let val = if k == "properties" {
            match val {
                Value::Object(p) => {
                    Value::Object(p.iter().map(|(n, s)| (n.clone(), canonical(s))).collect())
                }
                other => other.clone(),
            }
        } else if SCHEMA_KEYS.contains(&k.as_str()) {
            match val {
                Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
                other => canonical(other),
            }
        } else if SCHEMA_LIST_KEYS.contains(&k.as_str()) {
            match val {
                Value::Array(a) => Value::Array(a.iter().map(canonical).collect()),
                other => other.clone(),
            }
        } else if SCHEMA_MAP_KEYS.contains(&k.as_str()) {
            match val {
                Value::Object(p) => {
                    let mut keys: Vec<&String> = p.keys().collect();
                    keys.sort();
                    Value::Object(
                        keys.into_iter()
                            .map(|n| (n.clone(), canonical(&p[n])))
                            .collect(),
                    )
                }
                other => other.clone(),
            }
        } else {
            val.clone()
        };
        fields.insert(k.clone(), val);
    }
    let mut out = Map::new();
    for k in KEY_ORDER {
        if let Some(v) = fields.remove(*k) {
            out.insert((*k).to_string(), v);
        }
    }
    let mut extra: Vec<(String, Value)> = fields.into_iter().collect();
    extra.sort_by(|a, b| a.0.cmp(&b.0));
    out.extend(extra);
    if out.is_empty() {
        return Value::Bool(true);
    }
    if out.len() == 1 && out.get("not") == Some(&Value::Bool(true)) {
        return Value::Bool(false);
    }
    Value::Object(out)
}

/// Go `json.MarshalIndent(v, "", "  ")` including `encoding/json`'s HTML
/// escaping (`<`, `>`, `&`, U+2028, U+2029 inside strings).
pub fn canonical_json(v: &Value) -> String {
    let s = serde_json::to_string_pretty(v).unwrap_or_default();
    s.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn document(defs: impl Iterator<Item = (String, Value)>) -> String {
    let mut sorted: Vec<(String, Value)> = defs.collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut doc = Map::new();
    doc.insert(
        "$schema".into(),
        "https://json-schema.org/draft/2020-12/schema".into(),
    );
    doc.insert("$defs".into(), Value::Object(sorted.into_iter().collect()));
    canonical_json(&canonical(&Value::Object(doc))) + "\n"
}

/// Go `emitJSONSchema`.
pub fn emit_json_schema(defs: &[Def]) -> String {
    document(defs.iter().map(|d| (d.name.clone(), d.schema.clone())))
}

pub(crate) fn tool_args_document(defs: impl Iterator<Item = (String, Value)>) -> String {
    document(defs)
}

/// Go `config.modules`, keyed by the package directory a def's `$comment`
/// (`<file> <Name>`, Go `goRef`) points into.
pub const MODULES: &[(&str, &str)] = &[
    ("pkg/api", "api"),
    ("pkg/chat", "chat"),
    ("pkg/config/latest", "config"),
    ("pkg/config/types", "config"),
    ("pkg/hooks", "runtime"),
    ("pkg/runtime", "runtime"),
    ("pkg/runtime/inspection", "runtime"),
    ("pkg/runtime/modelcatalog", "runtime"),
    ("pkg/session", "session"),
    ("pkg/tools", "tools"),
    ("github.com/modelcontextprotocol/go-sdk/mcp", "tools"),
];

/// Module for a Go `goRef` comment (`pkg/api/types.go Agent` → `api`).
pub fn module_for_comment(comment: &str) -> Option<&'static str> {
    let file = comment.split(' ').next()?;
    let dir = if file.ends_with(".go") {
        file.rsplit_once('/').map(|(d, _)| d)?
    } else {
        file
    };
    let dir = dir
        .strip_prefix("github.com/docker/docker-agent/")
        .unwrap_or(dir);
    MODULES.iter().find(|(pkg, _)| *pkg == dir).map(|(_, m)| *m)
}

/// Reads a `$defs` document back into defs. The event union has no Go
/// source; like Go's `eventUnion` it goes to its first member's module.
pub fn defs_from_document(doc: &Value) -> Result<Vec<Def>> {
    let defs = doc
        .get("$defs")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::other("schema document has no $defs"))?;
    let mut out = Vec::new();
    for (name, schema) in defs {
        let module = if name == UNION_NAME {
            let first = schema["oneOf"][0]["$ref"]
                .as_str()
                .and_then(|r| r.strip_prefix("#/$defs/"))
                .unwrap_or_default();
            defs.get(first)
                .and_then(|s| s["$comment"].as_str())
                .and_then(module_for_comment)
        } else {
            schema["$comment"].as_str().and_then(module_for_comment)
        };
        let module =
            module.ok_or_else(|| Error::other(format!("{name}: package has no output module")))?;
        out.push(Def {
            name: name.clone(),
            module: module.into(),
            schema: schema.clone(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

// ---- schema accessors shared by the emitters ----

pub(crate) fn obj(s: &Value) -> Option<&Map<String, Value>> {
    s.as_object()
}

pub(crate) fn str_field<'a>(s: &'a Value, k: &str) -> &'a str {
    s.get(k).and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn list<'a>(s: &'a Value, k: &str) -> &'a [Value] {
    s.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Go `s.Type` (single type; empty when absent or an array).
pub(crate) fn single_type(s: &Value) -> &str {
    str_field(s, "type")
}

/// Go `s.Types` (the array form of `type`).
pub(crate) fn types(s: &Value) -> Vec<String> {
    list(s, "type")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

pub(crate) fn with_type(s: &Value, t: &str) -> Value {
    let mut c = s.clone();
    if let Value::Object(m) = &mut c {
        m.insert("type".into(), Value::String(t.into()));
    }
    c
}

pub(crate) fn required(s: &Value) -> Vec<&str> {
    list(s, "required")
        .iter()
        .filter_map(Value::as_str)
        .collect()
}

/// Go `isFalse`: the `false` schema (`{"not": {}}`).
pub(crate) fn is_false(s: &Value) -> bool {
    match s {
        Value::Bool(b) => !b,
        Value::Object(m) => {
            m.len() == 1 && matches!(m.get("not"), Some(Value::Bool(true)))
                || m.len() == 1
                    && m.get("not")
                        .and_then(Value::as_object)
                        .is_some_and(Map::is_empty)
        }
        _ => false,
    }
}

/// Go `annotations`.
pub(crate) const ANNOTATIONS: &[&str] = &[
    "title",
    "description",
    "$comment",
    "examples",
    "default",
    "deprecated",
];

/// Go `isEmptySchema`: only annotations.
pub(crate) fn is_empty_schema(s: &Value) -> bool {
    match s {
        Value::Bool(b) => *b,
        Value::Object(m) => m.keys().all(|k| ANNOTATIONS.contains(&k.as_str())),
        _ => false,
    }
}

/// Everything [`crate::generate`] needs, read from a TypeScript package dir.
pub struct Input {
    pub defs: Vec<Def>,
    pub toolsets: Vec<crate::ToolsetInfo>,
}

impl Input {
    /// Reads `<dir>/schemas/{docker-agent,tool-args}.schema.json` and the
    /// toolset lists (`toolsets` JSON, else `<dir>/src/generated/toolsets.ts`).
    pub fn read(
        dir: &std::path::Path,
        toolsets: Option<&std::path::Path>,
    ) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        let api: Value = serde_json::from_slice(&std::fs::read(
            dir.join("schemas/docker-agent.schema.json"),
        )?)?;
        let args: Value =
            serde_json::from_slice(&std::fs::read(dir.join("schemas/tool-args.schema.json"))?)?;
        let lists: Vec<(String, Vec<String>)> = match toolsets {
            Some(p) => {
                let m: Map<String, Value> = serde_json::from_slice(&std::fs::read(p)?)?;
                m.into_iter()
                    .map(|(k, v)| {
                        (
                            k,
                            v.as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect(),
                        )
                    })
                    .collect()
            }
            None => parse_toolsets_ts(&std::fs::read_to_string(
                dir.join("src/generated/toolsets.ts"),
            )?),
        };
        Ok(Self {
            defs: defs_from_document(&api)?,
            toolsets: toolsets_with_args(&lists, &args)?,
        })
    }
}

/// Tool params by tool name from a `tool-args.schema.json` document (the
/// tool name is each def's `$comment`, which is dropped from the params).
pub fn toolsets_with_args(
    lists: &[(String, Vec<String>)],
    args_doc: &Value,
) -> Result<Vec<crate::ToolsetInfo>> {
    let mut by_tool = std::collections::HashMap::new();
    for s in args_doc
        .get("$defs")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.values())
    {
        let mut params = s.clone();
        let tool = str_field(s, "$comment").to_string();
        if let Value::Object(m) = &mut params {
            m.remove("$comment");
            if m.is_empty() {
                params = Value::Bool(true);
            }
        }
        by_tool.insert(tool, params);
    }
    lists
        .iter()
        .map(|(name, tools)| {
            let tools = tools
                .iter()
                .map(|t| {
                    by_tool
                        .get(t)
                        .map(|p| crate::ToolInfo {
                            name: t.clone(),
                            params: p.clone(),
                        })
                        .ok_or_else(|| Error::other(format!("tool {t} has no argument schema")))
                })
                .collect::<Result<_>>()?;
            Ok(crate::ToolsetInfo {
                name: name.clone(),
                tools,
            })
        })
        .collect()
}

/// Reads the `export const <name> = [...] as const;` lists of a generated
/// `toolsets.ts`, in file order.
pub fn parse_toolsets_ts(text: &str) -> Vec<(String, Vec<String>)> {
    let decl = regex::Regex::new(r"(?s)export const (\w+) = \[(.*?)\] as const;").unwrap();
    let item = regex::Regex::new(r"'((?:[^'\\]|\\.)*)'").unwrap();
    decl.captures_iter(text)
        .map(|c| {
            let tools = item
                .captures_iter(&c[2])
                .map(|i| i[1].replace("\\'", "'").replace("\\\\", "\\"))
                .collect();
            (c[1].to_string(), tools)
        })
        .collect()
}
