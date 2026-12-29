//! Port of the naming helpers in `toolsets.go` and `typescript.go`.

use regex::Regex;
use serde_json::Value;

/// Go `initialisms`.
const INITIALISMS: &[(&str, &str)] = &[
    ("a2a", "A2A"),
    ("api", "API"),
    ("id", "ID"),
    ("lsp", "LSP"),
    ("mcp", "MCP"),
    ("openapi", "OpenAPI"),
    ("rag", "RAG"),
    ("url", "URL"),
];

/// Go `pascalName`: snake_case → PascalCase with Go's initialisms.
pub fn pascal_name(snake: &str) -> String {
    let mut b = String::new();
    for part in snake.split('_') {
        if let Some((_, i)) = INITIALISMS.iter().find(|(k, _)| *k == part) {
            b.push_str(i);
        } else if let Some(c) = part.chars().next() {
            b.extend(c.to_uppercase());
            b.push_str(&part[c.len_utf8()..]);
        }
    }
    b
}

/// Go `camelName`.
pub fn camel_name(snake: &str) -> String {
    match snake.split_once('_') {
        Some((first, rest)) if !rest.is_empty() => format!("{first}{}", pascal_name(rest)),
        Some((first, _)) => first.to_string(),
        None => snake.to_string(),
    }
}

/// Go `literal`: a TypeScript literal for a JSON scalar.
pub fn literal(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(format!(
            "'{}'",
            s.replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n")
        )),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(format_number(n)),
        _ => None,
    }
}

/// Go `fmt.Sprint(float64)` / `strconv.FormatFloat(f, 'g', -1, 64)` for the
/// values schemas carry.
pub fn format_number(n: &serde_json::Number) -> String {
    if n.is_i64() || n.is_u64() {
        return n.to_string();
    }
    let f = n.as_f64().unwrap_or_default();
    if f.fract() == 0.0 && f.abs() < 1e21 {
        format!("{f:.0}")
    } else {
        let s = format!("{f:e}");
        // Rust `1e21` → Go `1e+21`.
        match s.split_once('e') {
            Some((m, e)) if !e.starts_with('-') && f.abs() >= 1e21 => format!("{m}e+{e:0>2}"),
            Some((m, e)) if f.abs() < 1e-4 => {
                let (sign, digits) = e.split_at(usize::from(e.starts_with('-')));
                format!(
                    "{m}e{}{digits:0>2}",
                    if sign.is_empty() { "+" } else { sign }
                )
            }
            _ => f.to_string(),
        }
    }
}

/// Go `propertyKey`: bare identifier or quoted literal.
pub fn property_key(name: &str) -> String {
    let ident = Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").unwrap();
    if ident.is_match(name) {
        name.to_string()
    } else {
        literal(&Value::String(name.into())).unwrap_or_default()
    }
}

/// Go `jsDoc`.
pub fn js_doc(indent: &str, text: &str) -> String {
    let text = text.replace("*/", "*\\/");
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() == 1 {
        return format!("{indent}/** {} */\n", lines[0]);
    }
    let mut b = format!("{indent}/**\n");
    for l in lines {
        b.push_str(format!("{indent} * {l}").trim_end_matches(' '));
        b.push('\n');
    }
    b.push_str(&format!("{indent} */\n"));
    b
}

/// Go `joinNonEmpty`.
pub fn join_non_empty(sep: &str, parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(sep)
}
