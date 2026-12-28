//! Stand-in for `pkg/tui/elicitform` (`field.go`, `schema.go`,
//! `validation.go`), needed by `ui/elicitation.rs`. Replaced when
//! `pkg/tui/elicitform` is ported to `ruagent-tui`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Boolean,
    Enum,
    MultiSelect,
    Number,
    Integer,
    String,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub title: String,
    pub field_type: FieldType,
    pub description: String,
    pub required: bool,
    pub enum_values: Vec<String>,
    pub enum_titles: Vec<String>,
    pub enum_descriptions: Vec<String>,
    pub default: Option<Value>,
    pub min_length: usize,
    pub max_length: usize,
    pub min_items: usize,
    pub max_items: usize,
    pub format: String,
    pub pattern: String,
    pub minimum: f64,
    pub maximum: f64,
    pub has_minimum: bool,
    pub has_maximum: bool,
}

impl Field {
    pub fn option_labels(&self) -> &[String] {
        if self.enum_titles.len() == self.enum_values.len() && !self.enum_titles.is_empty() {
            &self.enum_titles
        } else {
            &self.enum_values
        }
    }

    pub fn is_text(&self) -> bool {
        !matches!(
            self.field_type,
            FieldType::Boolean | FieldType::Enum | FieldType::MultiSelect
        )
    }

    pub fn is_secret(&self) -> bool {
        self.format == "password"
    }
}

#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub text: String,
    pub bool_val: bool,
    pub choice: usize,
    pub checked: Vec<bool>,
}

pub fn default_answer(f: &Field) -> Answer {
    match f.field_type {
        FieldType::Boolean => Answer {
            bool_val: f.default.as_ref().and_then(Value::as_bool).unwrap_or(false),
            ..Default::default()
        },
        FieldType::Enum => {
            let choice = f
                .default
                .as_ref()
                .and_then(Value::as_str)
                .and_then(|s| f.enum_values.iter().position(|v| v == s))
                .unwrap_or(0);
            Answer {
                choice,
                ..Default::default()
            }
        }
        FieldType::MultiSelect => {
            let defaults: Vec<&str> = f
                .default
                .as_ref()
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let checked = f
                .enum_values
                .iter()
                .map(|v| defaults.contains(&v.as_str()))
                .collect();
            Answer {
                checked,
                ..Default::default()
            }
        }
        _ => {
            let text = match &f.default {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
            };
            Answer {
                text,
                ..Default::default()
            }
        }
    }
}

pub fn parse_schema(schema: Option<&Value>) -> Vec<Field> {
    let Some(Value::Object(schema_map)) = schema else {
        return Vec::new();
    };
    if let Some(Value::Object(properties)) = schema_map.get("properties") {
        return parse_object_schema(schema_map, properties);
    }
    parse_primitive_schema(schema_map)
}

fn parse_object_schema(
    schema_map: &Map<String, Value>,
    properties: &Map<String, Value>,
) -> Vec<Field> {
    let required_set: HashSet<&str> = schema_map
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut fields: Vec<Field> = properties
        .iter()
        .filter_map(|(name, prop_val)| {
            prop_val
                .as_object()
                .map(|prop| parse_field(name, prop, required_set.contains(name.as_str())))
        })
        .collect();

    fields.sort_by(|a, b| {
        b.required
            .cmp(&a.required)
            .then_with(|| a.name.cmp(&b.name))
    });
    fields
}

fn parse_primitive_schema(schema_map: &Map<String, Value>) -> Vec<Field> {
    let schema_type = schema_map
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("");
    if schema_type.is_empty() || schema_type == "object" {
        return Vec::new();
    }
    let name = schema_map
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("value");
    vec![parse_field(name, schema_map, true)]
}

fn parse_field(name: &str, prop: &Map<String, Value>, required: bool) -> Field {
    let raw_type = prop
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("string");

    let mut field_type = match raw_type {
        "boolean" => FieldType::Boolean,
        "number" => FieldType::Number,
        "integer" => FieldType::Integer,
        _ => FieldType::String,
    };

    let mut enum_values = Vec::new();
    let mut enum_titles = Vec::new();
    let mut enum_descriptions = Vec::new();

    if let Some(arr) = prop.get("enum").and_then(Value::as_array) {
        if !arr.is_empty() {
            field_type = FieldType::Enum;
            for v in arr {
                if let Some(s) = v.as_str() {
                    enum_values.push(s.to_string());
                }
            }
        }
    } else if raw_type == "string"
        && parse_choices(
            prop.get("oneOf"),
            &mut enum_values,
            &mut enum_titles,
            &mut enum_descriptions,
        )
    {
        field_type = FieldType::Enum;
    }

    if raw_type == "array" {
        if let Some(items) = prop.get("items").and_then(Value::as_object) {
            if let Some(arr) = items.get("enum").and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        enum_values.push(s.to_string());
                    }
                }
            } else {
                parse_choices(
                    items.get("anyOf"),
                    &mut enum_values,
                    &mut enum_titles,
                    &mut enum_descriptions,
                );
            }
            if !enum_values.is_empty() {
                field_type = FieldType::MultiSelect;
            }
        }
    }

    let get_str = |k: &str| {
        prop.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let get_usize = |k: &str| prop.get(k).and_then(Value::as_f64).map(|v| v as usize).unwrap_or(0);

    let minimum = prop.get("minimum").and_then(Value::as_f64);
    let maximum = prop.get("maximum").and_then(Value::as_f64);

    Field {
        name: name.to_string(),
        title: get_str("title"),
        field_type,
        description: get_str("description"),
        required,
        enum_values,
        enum_titles,
        enum_descriptions,
        default: prop.get("default").cloned(),
        min_length: get_usize("minLength"),
        max_length: get_usize("maxLength"),
        min_items: get_usize("minItems"),
        max_items: get_usize("maxItems"),
        format: get_str("format"),
        pattern: get_str("pattern"),
        minimum: minimum.unwrap_or(0.0),
        maximum: maximum.unwrap_or(0.0),
        has_minimum: minimum.is_some(),
        has_maximum: maximum.is_some(),
    }
}

fn parse_choices(
    v: Option<&Value>,
    values: &mut Vec<String>,
    titles: &mut Vec<String>,
    descriptions: &mut Vec<String>,
) -> bool {
    let Some(arr) = v.and_then(Value::as_array) else {
        return false;
    };
    for c in arr {
        let Some(choice) = c.as_object() else {
            continue;
        };
        let Some(val) = choice.get("const").and_then(Value::as_str) else {
            continue;
        };
        let title = choice
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(val);
        let desc = choice
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        values.push(val.to_string());
        titles.push(title.to_string());
        descriptions.push(desc.to_string());
    }
    !values.is_empty()
}

pub fn collect(
    fields: &[Field],
    mut answer_fn: impl FnMut(usize) -> Answer,
) -> (BTreeMap<String, Value>, HashMap<usize, String>, Option<usize>) {
    let mut content = BTreeMap::new();
    let mut errs = HashMap::new();
    let mut first = None;
    for (i, f) in fields.iter().enumerate() {
        match resolve(f, answer_fn(i)) {
            Ok(Some(val)) => {
                content.insert(f.name.clone(), val);
            }
            Ok(None) => {}
            Err(msg) => {
                errs.insert(i, msg);
                if first.is_none() {
                    first = Some(i);
                }
            }
        }
    }
    (content, errs, first)
}

pub fn free_form(text: &str) -> Option<BTreeMap<String, Value>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut map = BTreeMap::new();
    map.insert("response".to_string(), Value::String(trimmed.to_string()));
    Some(map)
}

fn resolve(f: &Field, a: Answer) -> Result<Option<Value>, String> {
    match f.field_type {
        FieldType::Boolean => Ok(Some(Value::Bool(a.bool_val))),
        FieldType::Enum => {
            if a.choice >= f.enum_values.len() {
                if f.required {
                    return Err("Selection required".to_string());
                }
                return Ok(None);
            }
            Ok(Some(Value::String(f.enum_values[a.choice].clone())))
        }
        FieldType::MultiSelect => {
            let mut selected = Vec::new();
            for (j, checked) in a.checked.iter().enumerate() {
                if *checked && j < f.enum_values.len() {
                    selected.push(Value::String(f.enum_values[j].clone()));
                }
            }
            if selected.len() < f.min_items {
                return Err(format!("Select at least {}", f.min_items));
            }
            if f.max_items > 0 && selected.len() > f.max_items {
                return Err(format!("Select at most {}", f.max_items));
            }
            Ok(Some(Value::Array(selected)))
        }
        _ => {
            let trimmed = a.text.trim();
            if trimmed.is_empty() {
                if f.required {
                    return Err("This field is required".to_string());
                }
                return Ok(None);
            }
            let val = if f.is_secret() { &a.text } else { trimmed };
            parse_text(val, f).map(Some)
        }
    }
}

fn parse_text(val: &str, f: &Field) -> Result<Value, String> {
    match f.field_type {
        FieldType::Number => {
            let n: f64 = val
                .parse()
                .map_err(|_| "Must be a valid number".to_string())?;
            validate_number(n, f)?;
            serde_json::Number::from_f64(n)
                .map(Value::Number)
                .ok_or_else(|| "Must be a valid number".to_string())
        }
        FieldType::Integer => {
            let n: i64 = val
                .parse()
                .map_err(|_| "Must be a whole number".to_string())?;
            validate_number(n as f64, f)?;
            Ok(Value::Number(n.into()))
        }
        _ => {
            validate_string(val, f)?;
            Ok(Value::String(val.to_string()))
        }
    }
}

fn validate_number(val: f64, f: &Field) -> Result<(), String> {
    if f.has_minimum && val < f.minimum {
        return Err(format!("Must be at least {}", f.minimum));
    }
    if f.has_maximum && val > f.maximum {
        return Err(format!("Must be at most {}", f.maximum));
    }
    Ok(())
}

static PATTERN_CACHE: LazyLock<Mutex<HashMap<String, Regex>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn validate_string(val: &str, f: &Field) -> Result<(), String> {
    let n = val.chars().count();
    if f.min_length > 0 && n < f.min_length {
        return Err(format!("Must be at least {} characters", f.min_length));
    }
    if f.max_length > 0 && n > f.max_length {
        return Err(format!("Must be at most {} characters", f.max_length));
    }
    if !f.pattern.is_empty() {
        let mut cache = PATTERN_CACHE.lock().expect("pattern cache lock");
        let re = if let Some(re) = cache.get(&f.pattern) {
            re.clone()
        } else {
            let compiled =
                Regex::new(&f.pattern).map_err(|_| "Invalid pattern in schema".to_string())?;
            cache.insert(f.pattern.clone(), compiled.clone());
            compiled
        };
        if !re.is_match(val) {
            return Err("Invalid format".to_string());
        }
    }
    Ok(())
}
