//! Port of `pkg/tools/codemode/functions.go`: TypeScript declarations for
//! the tools exposed to code-mode scripts.

use std::collections::HashSet;
use std::fmt::Write as _;

use ruagent_core::schema::{schema_property_names, schema_to_ordered_map};
use ruagent_core::tools::Tool;
use serde_json::{Map, Value};

type Schema = Map<String, Value>;

/// Go `toolToTypeScript`.
pub fn tool_to_typescript(tool: &Tool) -> String {
    let base = type_name(&tool.name);
    let input = schema_map(&tool.parameters);
    let output = schema_map(&tool.output_schema);
    let mut doc = String::new();
    write_doc_comment(&mut doc, &tool.description);
    match &input {
        Some(i) if is_object_schema(i) => {
            let _ = write!(
                doc,
                "interface {base}Input {}\n\n",
                object_type(i, i, 0, &mut HashSet::new())
            );
        }
        _ => {
            let _ = write!(
                doc,
                "type {base}Input = {};\n\n",
                schema_type(input.as_ref(), input.as_ref())
            );
        }
    }
    let _ = write!(
        doc,
        "type {base}Output = {};\n\n",
        schema_type(output.as_ref(), output.as_ref())
    );
    let _ = writeln!(
        doc,
        "declare function {base}(args: {base}Input): Promise<{base}Output>;"
    );
    doc
}

fn schema_map(schema: &Value) -> Option<Schema> {
    schema_to_ordered_map(schema).ok().flatten()
}

fn schema_type(schema: Option<&Schema>, root: Option<&Schema>) -> String {
    let empty = Schema::new();
    type_with_visited(schema, root.unwrap_or(&empty), 0, &mut HashSet::new())
}

fn type_with_visited(
    schema: Option<&Schema>,
    root: &Schema,
    level: usize,
    visiting: &mut HashSet<String>,
) -> String {
    let Some(schema) = schema else {
        return "unknown".into();
    };
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        if visiting.contains(r) {
            return "unknown".into();
        }
        if let Some(resolved) = resolve_ref(root, r) {
            visiting.insert(r.to_string());
            let t = type_with_visited(Some(&resolved), root, level, visiting);
            visiting.remove(r);
            return t;
        }
    }
    if let Some(v) = schema.get("const") {
        return literal(v);
    }
    if let Some(values) = schema
        .get("enum")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    {
        return values.iter().map(literal).collect::<Vec<_>>().join(" | ");
    }
    for (kw, sep) in [("oneOf", " | "), ("anyOf", " | "), ("allOf", " & ")] {
        if let Some(variants) = schema
            .get(kw)
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
        {
            let parts: Vec<String> = variants
                .iter()
                .filter_map(Value::as_object)
                .map(|v| type_with_visited(Some(v), root, level, visiting))
                .collect();
            if !parts.is_empty() {
                return parts.join(sep);
            }
        }
    }
    let types = schema_types(schema);
    if types.len() > 1 {
        return types
            .iter()
            .map(|t| {
                let mut copy = schema.clone();
                copy.insert("type".into(), Value::String(t.clone()));
                type_with_visited(Some(&copy), root, level, visiting)
            })
            .collect::<Vec<_>>()
            .join(" | ");
    }
    let mut typ = types.first().cloned().unwrap_or_default();
    if typ.is_empty() {
        if schema.get("properties").is_some_and(|v| !v.is_null())
            || schema
                .get("additionalProperties")
                .is_some_and(|v| !v.is_null())
        {
            typ = "object".into();
        } else if schema.get("items").is_some_and(|v| !v.is_null()) {
            typ = "array".into();
        }
    }
    match typ.as_str() {
        "object" => object_type(schema, root, level, visiting),
        "array" => {
            let items = schema.get("items").and_then(Value::as_object);
            let mut item = type_with_visited(items, root, level, visiting);
            if item.contains(" | ") || item.contains(" & ") {
                item = format!("({item})");
            }
            format!("{item}[]")
        }
        "string" => "string".into(),
        "integer" | "number" => "number".into(),
        "boolean" => "boolean".into(),
        "null" => "null".into(),
        _ => "unknown".into(),
    }
}

fn object_type(
    schema: &Schema,
    root: &Schema,
    level: usize,
    visiting: &mut HashSet<String>,
) -> String {
    let empty = Map::new();
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let required: HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let indent = "  ".repeat(level);
    let child = "  ".repeat(level + 1);
    let mut out = String::from("{\n");
    for key in schema_property_names(schema) {
        let property = properties.get(&key).and_then(Value::as_object);
        if let Some(d) = property
            .and_then(|p| p.get("description"))
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
        {
            write_line_comments(&mut out, d, &child);
        }
        out.push_str(&child);
        out.push_str(&property_name(&key));
        if !required.contains(key.as_str()) {
            out.push('?');
        }
        out.push_str(": ");
        out.push_str(&type_with_visited(property, root, level + 1, visiting));
        out.push_str(";\n");
    }
    if let Some(additional) = schema.get("additionalProperties") {
        if additional == &Value::Bool(false) {
            out.push_str(&indent);
            out.push('}');
            return out;
        }
        let t = match additional.as_object() {
            Some(a) => type_with_visited(Some(a), root, level + 1, visiting),
            None => "unknown".into(),
        };
        let _ = writeln!(out, "{child}[key: string]: {t};");
    }
    out.push_str(&indent);
    out.push('}');
    out
}

fn schema_types(schema: &Schema) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn is_object_schema(schema: &Schema) -> bool {
    schema_types(schema) == ["object"]
}

/// Go `resolveRef`: local JSON-pointer refs only.
fn resolve_ref(root: &Schema, r: &str) -> Option<Schema> {
    let pointer = r.strip_prefix("#/")?;
    let mut current = Value::Object(root.clone());
    for part in pointer.split('/') {
        let key = part.replace("~1", "/").replace("~0", "~");
        current = current.as_object()?.get(&key)?.clone();
    }
    current.as_object().cloned()
}

/// Go `typeName`: PascalCase over letters and digits, `Tool` prefix when
/// the name would start with a digit.
pub fn type_name(name: &str) -> String {
    let mut out = String::new();
    let mut upper_next = true;
    for r in name.chars() {
        if !r.is_alphabetic() && !r.is_numeric() {
            upper_next = true;
            continue;
        }
        if out.is_empty() && r.is_numeric() {
            out.push_str("Tool");
        }
        if upper_next {
            out.extend(r.to_uppercase());
            upper_next = false;
        } else {
            out.push(r);
        }
    }
    if out.is_empty() {
        return "Tool".into();
    }
    out
}

fn property_name(name: &str) -> String {
    let mut chars = name.chars();
    let ident = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident {
        name.to_string()
    } else {
        Value::String(name.into()).to_string()
    }
}

fn literal(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "unknown".into())
}

fn write_line_comments(out: &mut String, description: &str, indent: &str) {
    for line in description.split('\n') {
        let _ = writeln!(out, "{indent}// {}", line.trim());
    }
}

fn write_doc_comment(out: &mut String, description: &str) {
    out.push_str("/**\n");
    for line in description.split('\n') {
        let _ = writeln!(out, " * {}", line.trim().replace("*/", "*\\/"));
    }
    out.push_str(" */\n");
}
