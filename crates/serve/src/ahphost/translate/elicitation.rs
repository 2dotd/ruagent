//! Port of `pkg/ahphost/translate/elicitation.go`: an agent's question as
//! a chat input request, and the user's answers back as form content.
//!
//! Deviations:
//! - The Rust runtime's `Event::ElicitationRequest` carries no `meta` (see
//!   `agui/elicitation.rs`), so the OAuth-flow check always sees `None`.
//! - Go `Content` returns `nil` content for a URL elicitation; the port
//!   returns an empty map — [`Elicitation::has_form`] tells the two apart.

use std::collections::{BTreeMap, HashMap};

use ruagent_runtime::runtime::Event;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::agui::elicitationform::{self, Form};
use crate::ahphost::types::{
    ChatInputAnswer, ChatInputAnswerValue, ChatInputBooleanQuestion, ChatInputMultiSelectQuestion,
    ChatInputNumberQuestion, ChatInputOption, ChatInputQuestion, ChatInputQuestionKind,
    ChatInputRequest, ChatInputSingleSelectQuestion, ChatInputTextQuestion,
};

/// An error turning a question or its answers into the other side's form.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TranslateError(pub String);

impl TranslateError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Go `Elicitation`: an agent's question, as asked — its answers turn into
/// what the agent expects.
#[derive(Debug, Clone)]
pub struct Elicitation {
    pub elicitation_id: String,
    /// None for a URL to visit.
    form: Option<Form>,
    /// Kinds of the questions, by field name.
    kinds: HashMap<String, ChatInputQuestionKind>,
}

/// Go `InputRequest`: asks an agent's question in a chat. Credential flows
/// and unsupported forms are refused, as is any event but an elicitation
/// request.
pub fn input_request(event: &Event) -> Result<(ChatInputRequest, Elicitation), TranslateError> {
    let Event::ElicitationRequest {
        message,
        mode,
        schema,
        url,
        elicitation_id,
        ..
    } = event
    else {
        return Err(TranslateError::new("not an elicitation request"));
    };
    let mut request = ChatInputRequest {
        id: elicitation_id.clone(),
        message: (!message.is_empty()).then(|| message.clone()),
        ..Default::default()
    };
    let mut elicitation = Elicitation {
        elicitation_id: elicitation_id.clone(),
        form: None,
        kinds: HashMap::new(),
    };

    if elicitationform::oauth_flow(None) {
        return Err(TranslateError::new("credential flows are not shown"));
    }
    if mode == "url" {
        if !elicitationform::valid_url(url) {
            return Err(TranslateError::new("unsupported URL"));
        }
        request.url = Some(url.clone());
        return Ok((request, elicitation));
    }

    let form = elicitationform::parse(schema.as_ref().unwrap_or(&Value::Null))
        .map_err(|e| TranslateError::new(e.to_string()))?;
    #[derive(Deserialize)]
    struct Schema {
        #[serde(default)]
        properties: Map<String, Value>,
        #[serde(default)]
        required: Vec<String>,
    }
    let parsed: Schema =
        serde_json::from_str(&form.raw).map_err(|e| TranslateError::new(e.to_string()))?;
    elicitation.form = Some(form);
    let mut names: Vec<&String> = parsed.properties.keys().collect();
    names.sort();
    for name in names {
        let raw = &parsed.properties[name];
        let field: FormField =
            serde_json::from_value(raw.clone()).map_err(|e| TranslateError::new(e.to_string()))?;
        // Go keeps `default` raw: null still "decodes" to the zero value.
        let default = raw.get("default");
        let q = field.question(name, parsed.required.contains(name), default);
        elicitation.kinds.insert(name.clone(), question_kind(&q));
        request.questions.push(q);
    }
    Ok((request, elicitation))
}

/// Go `formField`: a field of an MCP form schema, as elicitationform
/// accepts it.
#[derive(Deserialize, Default)]
#[serde(default)]
struct FormField {
    r#type: String,
    title: String,
    description: String,
    format: String,
    #[serde(rename = "minLength")]
    min_length: Option<i64>,
    #[serde(rename = "maxLength")]
    max_length: Option<i64>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    #[serde(rename = "minItems")]
    min_items: Option<i64>,
    #[serde(rename = "maxItems")]
    max_items: Option<i64>,
    r#enum: Vec<String>,
    #[serde(rename = "oneOf")]
    one_of: Vec<FormChoice>,
    items: Option<FormItems>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FormItems {
    r#enum: Vec<String>,
    #[serde(rename = "anyOf")]
    any_of: Vec<FormChoice>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FormChoice {
    r#const: String,
    title: String,
    description: String,
}

/// Go `json.Unmarshal(f.Default, &def) == nil`: absent fails, null leaves
/// the zero value, a mismatched type fails.
fn decode_default<T: serde::de::DeserializeOwned + Default>(raw: Option<&Value>) -> Option<T> {
    match raw? {
        Value::Null => Some(T::default()),
        v => serde_json::from_value(v.clone()).ok(),
    }
}

impl FormField {
    fn question(&self, name: &str, required: bool, default: Option<&Value>) -> ChatInputQuestion {
        let message = [&self.description, &self.title]
            .into_iter()
            .find(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| name.to_string());
        let title = (!self.title.is_empty()).then(|| self.title.clone());
        let id = name.to_string();
        let req = Some(required);

        if self.r#type == "string" && (!self.r#enum.is_empty() || !self.one_of.is_empty()) {
            return ChatInputQuestion::SingleSelect(ChatInputSingleSelectQuestion {
                id,
                title,
                message,
                required: req,
                kind: ChatInputQuestionKind::SingleSelect,
                options: options(&self.r#enum, &self.one_of),
                ..Default::default()
            });
        }
        if self.r#type == "array" {
            if let Some(items) = &self.items {
                return ChatInputQuestion::MultiSelect(ChatInputMultiSelectQuestion {
                    id,
                    title,
                    message,
                    required: req,
                    kind: ChatInputQuestionKind::MultiSelect,
                    options: options(&items.r#enum, &items.any_of),
                    min: self.min_items,
                    max: self.max_items,
                    ..Default::default()
                });
            }
        }
        match self.r#type.as_str() {
            "boolean" => ChatInputQuestion::Boolean(ChatInputBooleanQuestion {
                id,
                title,
                message,
                required: req,
                kind: ChatInputQuestionKind::Boolean,
                default_value: decode_default(default),
            }),
            "number" | "integer" => {
                let integer = self.r#type == "integer";
                let q = ChatInputNumberQuestion {
                    id,
                    title,
                    message,
                    required: req,
                    kind: if integer {
                        ChatInputQuestionKind::Integer
                    } else {
                        ChatInputQuestionKind::Number
                    },
                    min: self.minimum,
                    max: self.maximum,
                    default_value: decode_default(default),
                };
                if integer {
                    ChatInputQuestion::Integer(q)
                } else {
                    ChatInputQuestion::Number(q)
                }
            }
            _ => ChatInputQuestion::Text(ChatInputTextQuestion {
                id,
                title,
                message,
                required: req,
                kind: ChatInputQuestionKind::Text,
                format: (!self.format.is_empty()).then(|| self.format.clone()),
                min: self.min_length,
                max: self.max_length,
                default_value: decode_default(default),
            }),
        }
    }
}

fn options(values: &[String], choices: &[FormChoice]) -> Vec<ChatInputOption> {
    let mut out: Vec<ChatInputOption> = values
        .iter()
        .map(|v| ChatInputOption {
            id: v.clone(),
            label: v.clone(),
            ..Default::default()
        })
        .collect();
    out.extend(choices.iter().map(|c| ChatInputOption {
        id: c.r#const.clone(),
        label: c.title.clone(),
        description: (!c.description.is_empty()).then(|| c.description.clone()),
        ..Default::default()
    }));
    out
}

fn question_kind(q: &ChatInputQuestion) -> ChatInputQuestionKind {
    match q {
        ChatInputQuestion::SingleSelect(v) => v.kind.clone(),
        ChatInputQuestion::MultiSelect(v) => v.kind.clone(),
        ChatInputQuestion::Boolean(v) => v.kind.clone(),
        ChatInputQuestion::Number(v) | ChatInputQuestion::Integer(v) => v.kind.clone(),
        ChatInputQuestion::Text(v) => v.kind.clone(),
        ChatInputQuestion::Unknown(_) => ChatInputQuestionKind::Unknown(String::new()),
    }
}

impl Elicitation {
    /// Whether the question is a form (false: a URL to visit, whose answer
    /// carries no content — Go's `nil` content).
    pub fn has_form(&self) -> bool {
        self.form.is_some()
    }

    /// Go `Content`: turns submitted answers into the form's content,
    /// checked against its schema — skipped questions are left out.
    pub fn content(
        &self,
        answers: &BTreeMap<String, ChatInputAnswer>,
    ) -> Result<Map<String, Value>, TranslateError> {
        let Some(form) = &self.form else {
            return Ok(Map::new());
        };
        let mut content = Map::new();
        for (name, answer) in answers {
            let Some(kind) = self.kinds.get(name) else {
                return Err(TranslateError::new(format!("unknown question {name:?}")));
            };
            let ChatInputAnswer::Submitted(answered) = answer else {
                continue;
            };
            let value = answer_value(kind, &answered.value)
                .map_err(|e| TranslateError::new(format!("question {name:?}: {e}")))?;
            content.insert(name.clone(), value);
        }
        form.validate(&content)
            .map_err(|e| TranslateError::new(e.to_string()))?;
        Ok(content)
    }
}

fn answer_value(
    kind: &ChatInputQuestionKind,
    value: &ChatInputAnswerValue,
) -> Result<Value, &'static str> {
    use ChatInputQuestionKind as K;
    match (value, kind) {
        (ChatInputAnswerValue::Text(v), K::Text) => Ok(Value::String(v.value.clone())),
        (ChatInputAnswerValue::Number(v), K::Number) => serde_json::Number::from_f64(v.value)
            .map(Value::Number)
            .ok_or("the answer does not fit the question"),
        (ChatInputAnswerValue::Number(v), K::Integer) => {
            if v.value == v.value.trunc() {
                Ok(Value::from(v.value as i64))
            } else {
                Err("not a whole number")
            }
        }
        (ChatInputAnswerValue::Boolean(v), K::Boolean) => Ok(Value::Bool(v.value)),
        (ChatInputAnswerValue::Selected(v), K::SingleSelect) if v.freeform_values.is_empty() => {
            Ok(Value::String(v.value.clone()))
        }
        (ChatInputAnswerValue::SelectedMany(v), K::MultiSelect) if v.freeform_values.is_empty() => {
            Ok(Value::Array(
                v.value.iter().cloned().map(Value::String).collect(),
            ))
        }
        _ => Err("the answer does not fit the question"),
    }
}
