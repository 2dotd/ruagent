//! Port of `zod.go`: Zod v4 schemas for tool arguments and the per-toolset
//! tool-name lists.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value;

use crate::names::{literal, pascal_name, property_key};
use crate::schema::{
    is_empty_schema, is_false, list, obj, required, single_type, tool_args_document, types,
    with_type, ANNOTATIONS,
};
use crate::typescript::HEADER;
use crate::{is_reserved, Error, ErrorKind, Files, Result, ALLOWED_SHADOWS};

pub const TOOL_ARGS_FILE: &str = "toolArgs.ts";
pub const TOOLSETS_FILE: &str = "toolsets.ts";

/// Go `toolInfo`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub name: String,
    pub params: Value,
}

/// Go `toolsetInfo`: `name` is the camelCase export name.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsetInfo {
    pub name: String,
    pub tools: Vec<ToolInfo>,
}

/// Go `toolArgs`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolArgs {
    pub tool: String,
    pub name: String,
    pub schema: Value,
}

fn zod_err(msg: impl Into<String>) -> Error {
    Error::new(
        ErrorKind::UnsupportedZod,
        format!("unsupported by the Zod emitter: {}", msg.into()),
    )
}

/// Go `uniqueToolArgs`: tools offered by several toolsets must take the
/// same arguments.
pub fn unique_tool_args(toolsets: &[ToolsetInfo]) -> Result<Vec<ToolArgs>> {
    let mut seen: BTreeMap<String, ToolArgs> = BTreeMap::new();
    for ts in toolsets {
        for tool in &ts.tools {
            let args = ToolArgs {
                tool: tool.name.clone(),
                name: format!("{}Args", pascal_name(&tool.name)),
                schema: tool.params.clone(),
            };
            if let Some(prev) = seen.get(&tool.name) {
                if prev.schema != args.schema {
                    return Err(Error::other(format!(
                        "tool {} takes different arguments in different toolsets",
                        tool.name
                    )));
                }
                continue;
            }
            seen.insert(tool.name.clone(), args);
        }
    }
    Ok(seen.into_values().collect())
}

/// Go `emitZod`. `taken` holds names other generated files already export.
pub fn emit_zod(
    toolsets: &[ToolsetInfo],
    args: &[ToolArgs],
    taken: &HashSet<String>,
) -> Result<Files> {
    let mut exported: BTreeSet<String> = BTreeSet::new();
    let mut claim = |name: &str| -> Result<()> {
        if is_reserved(name) && !ALLOWED_SHADOWS.contains(&name) {
            return Err(Error::other(format!("{name} shadows a global")));
        }
        if taken.contains(name) || !exported.insert(name.to_string()) {
            return Err(Error::other(format!("{name} is exported twice")));
        }
        Ok(())
    };

    let mut schemas = format!("{HEADER}\nimport {{ z }} from 'zod';\n\nimport type {{ ToolName }} from './toolsets.ts';\n");
    for a in args {
        claim(&format!("{}Schema", a.name))?;
        claim(&a.name)?;
        let expr = zod_of(&a.schema, "").map_err(|e| e.wrap(format!("tool {}", a.tool)))?;
        schemas.push_str(&format!(
            "\n/** Arguments of the `{}` tool. */\nexport const {}Schema = {expr};\nexport type {} = z.infer<typeof {}Schema>;\n",
            a.tool, a.name, a.name, a.name
        ));
    }
    schemas.push_str("\n/** Argument schemas by tool name. */\nexport const toolArgsSchemas = {\n");
    for a in args {
        schemas.push_str(&format!("  {}: {}Schema,\n", property_key(&a.tool), a.name));
    }
    schemas.push_str("} as const satisfies Record<ToolName, z.ZodType>;\n");
    claim("toolArgsSchemas")?;

    let mut names = HEADER.to_string();
    let mut sorted: Vec<&ToolsetInfo> = toolsets.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut members = Vec::new();
    for ts in sorted {
        claim(&ts.name)?;
        let quoted: Vec<String> = ts
            .tools
            .iter()
            .map(|t| literal(&Value::String(t.name.clone())).unwrap_or_default())
            .collect();
        let line = format!(
            "export const {} = [{}] as const;",
            ts.name,
            quoted.join(", ")
        );
        if line.len() <= 100 {
            names.push_str(&format!("\n{line}\n"));
        } else {
            names.push_str(&format!(
                "\nexport const {} = [\n  {},\n] as const;\n",
                ts.name,
                quoted.join(",\n  ")
            ));
        }
        members.push(format!("(typeof {})[number]", ts.name));
    }
    claim("ToolName")?;
    names.push_str(&format!(
        "\n/** Name of a tool offered by a builtin toolset. */\nexport type ToolName =\n  | {};\n",
        members.join("\n  | ")
    ));
    Ok(Files::from([
        (TOOL_ARGS_FILE.to_string(), schemas),
        (TOOLSETS_FILE.to_string(), names),
    ]))
}

/// Go `emitToolArgsJSONSchema`: argument schemas as `$defs`, each with the
/// tool name as `$comment`.
pub fn emit_tool_args_json_schema(args: &[ToolArgs]) -> String {
    tool_args_document(args.iter().map(|a| {
        let mut s = a.schema.clone();
        if let Value::Object(m) = &mut s {
            m.insert("$comment".into(), Value::String(a.tool.clone()));
        } else {
            s = serde_json::json!({"$comment": a.tool});
        }
        (a.name.clone(), s)
    }))
}

/// Go `zodKeywords`.
const ZOD_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "anyOf",
    "oneOf",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
];

/// Go `onlyKeywords`: fails on keywords besides annotations and `allowed`.
fn only_keywords(s: &Value, allowed: &[&str]) -> Result<()> {
    let Some(m) = obj(s) else { return Ok(()) };
    let mut unsupported: Vec<&str> = m
        .keys()
        .map(String::as_str)
        .filter(|k| !ANNOTATIONS.contains(k) && !allowed.contains(k))
        .collect();
    if unsupported.is_empty() {
        return Ok(());
    }
    unsupported.sort();
    Err(zod_err(unsupported.join(", ")))
}

fn has_json_type(v: &Value, t: &str) -> bool {
    match v {
        Value::Null => t == "null",
        Value::String(_) => t == "string",
        Value::Bool(_) => t == "boolean",
        Value::Number(n) => {
            t == "number"
                || t == "integer"
                    && (n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0))
        }
        _ => false,
    }
}

/// Go `matchesType`.
fn matches_type(s: &Value, values: &[Value]) -> Result<()> {
    let declared = match single_type(s) {
        "" => types(s),
        t => vec![t.to_string()],
    };
    if declared.is_empty() {
        return Ok(());
    }
    for v in values {
        if !declared.iter().any(|t| has_json_type(v, t)) {
            return Err(zod_err(format!("{v} is not of type {declared:?}")));
        }
    }
    Ok(())
}

fn lit(v: &Value) -> Result<String> {
    literal(v).ok_or_else(|| Error::other(format!("unsupported literal {v}")))
}

fn num(s: &Value, k: &str) -> Option<String> {
    s.get(k)
        .and_then(Value::as_number)
        .map(crate::names::format_number)
}

fn number_bounds(s: &Value) -> String {
    [
        ("min", "minimum"),
        ("max", "maximum"),
        ("gt", "exclusiveMinimum"),
        ("lt", "exclusiveMaximum"),
        ("multipleOf", "multipleOf"),
    ]
    .iter()
    .filter_map(|(m, k)| num(s, k).map(|v| format!(".{m}({v})")))
    .collect()
}

fn bounds(s: &Value, min: &str, max: &str) -> String {
    let mut b = String::new();
    if let Some(v) = num(s, min) {
        b.push_str(&format!(".min({v})"));
    }
    if let Some(v) = num(s, max) {
        b.push_str(&format!(".max({v})"));
    }
    b
}

/// Go `zodOf`: a Zod v4 expression. Objects are strict unless the schema
/// allows additional properties.
pub fn zod_of(s: &Value, indent: &str) -> Result<String> {
    only_keywords(s, ZOD_KEYWORDS)?;
    let Some(m) = obj(s) else {
        return if is_empty_schema(s) {
            Ok("z.unknown()".into())
        } else {
            Err(zod_err("false schema"))
        };
    };
    if let Some(c) = m.get("const") {
        only_keywords(s, &["const", "type"])?;
        matches_type(s, std::slice::from_ref(c))?;
        return Ok(format!("z.literal({})", lit(c)?));
    }
    let enum_values = list(s, "enum");
    if !enum_values.is_empty() {
        only_keywords(s, &["enum", "type"])?;
        matches_type(s, enum_values)?;
        let literals: Vec<String> = enum_values.iter().map(lit).collect::<Result<_>>()?;
        if enum_values.iter().all(Value::is_string) {
            return Ok(format!("z.enum([{}])", literals.join(", ")));
        }
        let members: Vec<String> = literals.iter().map(|l| format!("z.literal({l})")).collect();
        return Ok(format!("z.union([{}])", members.join(", ")));
    }
    let alts: Vec<&Value> = list(s, "anyOf").iter().chain(list(s, "oneOf")).collect();
    if !alts.is_empty() {
        only_keywords(s, &["anyOf", "oneOf"])?;
        let members: Vec<String> = alts
            .iter()
            .map(|a| zod_of(a, indent))
            .collect::<Result<_>>()?;
        if members.len() == 1 {
            return Ok(members.into_iter().next().unwrap_or_default());
        }
        return Ok(format!("z.union([{}])", members.join(", ")));
    }
    let ts = types(s);
    if !ts.is_empty() {
        let mut nullable = ts.iter().any(|t| t == "null");
        let members: Vec<String> = ts
            .iter()
            .filter(|t| *t != "null")
            .map(|t| zod_of(&with_type(s, t), indent))
            .collect::<Result<_>>()?;
        let mut expr = match members.len() {
            0 => {
                nullable = false;
                "z.null()".to_string()
            }
            1 => members[0].clone(),
            _ => format!("z.union([{}])", members.join(", ")),
        };
        if nullable {
            expr.push_str(".nullable()");
        }
        return Ok(expr);
    }
    match single_type(s) {
        "string" => Ok(format!("z.string(){}", bounds(s, "minLength", "maxLength"))),
        "integer" => Ok(format!("z.int(){}", number_bounds(s))),
        "number" => Ok(format!("z.number(){}", number_bounds(s))),
        "boolean" => Ok("z.boolean()".into()),
        "null" => Ok("z.null()".into()),
        "array" => {
            let items = match m.get("items") {
                Some(i) => zod_of(i, indent)?,
                None => "z.unknown()".into(),
            };
            Ok(format!(
                "z.array({items}){}",
                bounds(s, "minItems", "maxItems")
            ))
        }
        "object" => zod_object(s, indent),
        "" if is_empty_schema(s) => Ok("z.unknown()".into()),
        t => Err(zod_err(format!("type {t:?}"))),
    }
}

fn zod_object(s: &Value, indent: &str) -> Result<String> {
    let props = s.get("properties").and_then(Value::as_object);
    for name in required(s) {
        if !props.is_some_and(|p| p.contains_key(name)) {
            return Err(zod_err(format!(
                "required property {name:?} is not declared"
            )));
        }
    }
    let extra = s.get("additionalProperties");
    let Some(props) = props.filter(|p| !p.is_empty()) else {
        return match extra {
            Some(e) if is_false(e) => Ok("z.strictObject({})".into()),
            None => Ok("z.record(z.string(), z.unknown())".into()),
            Some(e) if is_empty_schema(e) => Ok("z.record(z.string(), z.unknown())".into()),
            Some(e) => Ok(format!("z.record(z.string(), {})", zod_of(e, indent)?)),
        };
    };
    let constructor = match extra {
        Some(e) if is_false(e) => "z.strictObject",
        Some(e) if !is_empty_schema(e) => {
            return Err(zod_err("properties with typed additionalProperties"))
        }
        _ => "z.looseObject",
    };
    let inner = format!("{indent}  ");
    let req = required(s);
    let mut b = format!("{constructor}({{\n");
    for (name, p) in props {
        let mut expr = zod_of(p, &inner).map_err(|e| e.wrap(format!("property {name}")))?;
        if !req.contains(&name.as_str()) {
            expr.push_str(".optional()");
        }
        b.push_str(&format!("{inner}{}: {expr},\n", property_key(name)));
    }
    b.push_str(&format!("{indent}}})"));
    Ok(b)
}
