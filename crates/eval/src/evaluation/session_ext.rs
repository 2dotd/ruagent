//! Evaluation parts of docker-agent `pkg/session` (`session.go` EvalCriteria /
//! EvalResult types, `evaluation.go`) that `ruagent_runtime::session` does not
//! carry yet.
//!
//! Deviation: Go stores `InputID`, `Evals`, `EvalResult` and evaluation items
//! directly on `session.Session`. Until the runtime session grows them,
//! [`EvalSession`] wraps a runtime [`Session`] and splices those fields back
//! into the JSON so the wire format (field names and order) matches Go.

use std::ops::{Deref, DerefMut};

use chrono::DateTime;
use ruagent_core::chat::Usage;
use ruagent_runtime::session::{Item, Session, Termination};
use serde::de::Error as _;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// Go `time.Time{}` in RFC 3339.
pub(crate) const GO_ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// Go `session.EvalCriteria`. Unknown fields are rejected like Go's
/// `DisallowUnknownFields` so typos in eval files are not silently ignored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalCriteria {
    /// Go `[]string` without omitempty: `None` encodes as `null` like a nil slice.
    #[serde(default)]
    pub relevance: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<Assertion>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub setup: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
}

impl EvalCriteria {
    pub fn relevance(&self) -> &[String] {
        self.relevance.as_deref().unwrap_or_default()
    }
}

/// Go `session.Assertion`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assertion {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub value: String,
}

impl Assertion {
    pub fn new(name: impl Into<String>, kind: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: kind.into(),
            value: value.into(),
        }
    }
}

/// Go `session.EvalResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvalResult {
    #[serde(default)]
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub successes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub checks: EvalResultChecks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<Termination>,
}

/// Go `session.EvalResultChecks`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvalResultChecks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<ToolCallsCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relevance: Option<RelevanceCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertions: Option<AssertionsCheck>,
}

/// Go `session.SizeCheck`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeCheck {
    pub passed: bool,
    pub actual: String,
    pub expected: String,
}

/// Go `session.ToolCallsCheck`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallsCheck {
    pub passed: bool,
    pub score: f64,
}

/// Go `session.RelevanceCheck`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RelevanceCheck {
    pub passed: bool,
    pub passed_count: f64,
    pub total: f64,
    #[serde(default)]
    pub results: Vec<RelevanceCriterionResult>,
}

/// Go `session.RelevanceCriterionResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RelevanceCriterionResult {
    pub criterion: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probability: Option<f64>,
}

/// Go `session.AssertionsCheck`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssertionsCheck {
    pub passed: bool,
    pub passed_count: i64,
    pub total: i64,
    #[serde(default)]
    pub results: Vec<AssertionResult>,
}

/// Go `session.AssertionResult` and `evaluation.AssertionResult` (identical shape).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionResult {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// Go `session.Evaluation`: one evaluator request, kept out of the chat context.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Evaluation {
    pub id: String,
    pub evaluator: String,
    pub agent_name: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    pub created_at: String,
}

/// One entry of [`EvalSession::items`] (Go `MessagesSnapshot`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ItemRef<'a> {
    Item(&'a Item),
    Evaluation(&'a Evaluation),
}

impl<'a> ItemRef<'a> {
    pub fn item(self) -> Option<&'a Item> {
        match self {
            ItemRef::Item(i) => Some(i),
            ItemRef::Evaluation(_) => None,
        }
    }
    pub fn evaluation(self) -> Option<&'a Evaluation> {
        match self {
            ItemRef::Evaluation(e) => Some(e),
            ItemRef::Item(_) => None,
        }
    }
}

/// A runtime session plus the evaluation fields Go keeps on `session.Session`.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalSession {
    pub session: Session,
    /// Go `InputID`: caller-supplied correlation ID, carried through as-is.
    pub input_id: String,
    pub evals: Option<EvalCriteria>,
    pub eval_result: Option<EvalResult>,
    /// Evaluation items keyed by the number of session items preceding them.
    evaluations: Vec<(usize, Evaluation)>,
}

impl Default for EvalSession {
    fn default() -> Self {
        Self::new(Session::new())
    }
}

impl From<Session> for EvalSession {
    fn from(s: Session) -> Self {
        Self::new(s)
    }
}

impl Deref for EvalSession {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}

impl DerefMut for EvalSession {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.session
    }
}

impl EvalSession {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            input_id: String::new(),
            evals: None,
            eval_result: None,
            evaluations: Vec::new(),
        }
    }

    /// Go `MessagesSnapshot`: session items with evaluation items interleaved.
    pub fn items(&self) -> Vec<ItemRef<'_>> {
        let mut out = Vec::with_capacity(self.session.messages.len() + self.evaluations.len());
        let mut evals = self.evaluations.iter().peekable();
        for (i, item) in self.session.messages.iter().enumerate() {
            while let Some((_, e)) = evals.next_if(|(anchor, _)| *anchor <= i) {
                out.push(ItemRef::Evaluation(e));
            }
            out.push(ItemRef::Item(item));
        }
        out.extend(evals.map(|(_, e)| ItemRef::Evaluation(e)));
        out
    }

    pub fn evaluations(&self) -> impl Iterator<Item = &Evaluation> {
        self.evaluations.iter().map(|(_, e)| e)
    }

    /// Go `AddEvaluation`: appends once per ID and re-derives the session cost.
    pub fn add_evaluation(&mut self, e: Evaluation) {
        if self.evaluations.iter().any(|(_, x)| x.id == e.id) {
            return;
        }
        self.evaluations.push((self.session.messages.len(), e));
        self.session.cost = self.total_cost();
    }

    /// Go `TotalCost`, including evaluator request costs.
    pub fn total_cost(&self) -> f64 {
        let evals: f64 = self.evaluations().filter_map(|e| e.cost).sum();
        (self.session.total_cost() + evals).min(f64::MAX)
    }

    pub fn tokens_and_cost(&self) -> (i64, i64, f64) {
        (
            self.session.input_tokens,
            self.session.output_tokens,
            self.session.cost,
        )
    }

    pub fn set_tokens_and_cost(&mut self, input: i64, output: i64, cost: f64) {
        self.session.input_tokens = input;
        self.session.output_tokens = output;
        self.session.cost = cost;
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.session.title = title.into();
    }

    /// Go `Duration`: time between the first and last message, in nanoseconds.
    pub fn duration_nanos(&self) -> i64 {
        let messages = self.session.get_all_messages();
        if messages.len() < 2 {
            return 0;
        }
        let parse = |s: &str| DateTime::parse_from_rfc3339(s).ok();
        let (Some(first), Some(last)) = (
            parse(&messages[0].message.created_at),
            parse(&messages[messages.len() - 1].message.created_at),
        ) else {
            return 0;
        };
        (last - first).num_nanoseconds().unwrap_or(i64::MAX)
    }
}

impl Serialize for EvalSession {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let base = serde_json::to_value(&self.session).map_err(S::Error::custom)?;
        let Value::Object(map) = base else {
            return Err(S::Error::custom("session did not encode as an object"));
        };
        let mut out = Map::new();
        for (k, v) in map {
            match k.as_str() {
                "title" => {
                    if !self.input_id.is_empty() {
                        out.insert("input_id".into(), Value::String(self.input_id.clone()));
                    }
                    out.insert(k, v);
                    if let Some(e) = &self.evals {
                        out.insert("evals".into(), serde_json::to_value(e).map_err(S::Error::custom)?);
                    }
                    if let Some(r) = &self.eval_result {
                        out.insert("eval_result".into(), serde_json::to_value(r).map_err(S::Error::custom)?);
                    }
                }
                "messages" => {
                    let items = match v {
                        Value::Array(items) => items,
                        _ => Vec::new(),
                    };
                    let mut merged = Vec::with_capacity(items.len() + self.evaluations.len());
                    let mut evals = self.evaluations.iter().peekable();
                    for (i, item) in items.into_iter().enumerate() {
                        while let Some((_, e)) = evals.next_if(|(anchor, _)| *anchor <= i) {
                            merged.push(evaluation_item(e).map_err(S::Error::custom)?);
                        }
                        merged.push(item);
                    }
                    for (_, e) in evals {
                        merged.push(evaluation_item(e).map_err(S::Error::custom)?);
                    }
                    out.insert(k, Value::Array(merged));
                }
                _ => {
                    out.insert(k, v);
                }
            }
        }
        out.serialize(s)
    }
}

fn evaluation_item(e: &Evaluation) -> serde_json::Result<Value> {
    let mut m = Map::new();
    m.insert("evaluation".into(), serde_json::to_value(e)?);
    Ok(Value::Object(m))
}

impl<'de> Deserialize<'de> for EvalSession {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut map = Map::<String, Value>::deserialize(d)?;
        let input_id = match map.remove("input_id") {
            Some(Value::String(s)) => s,
            Some(Value::Null) | None => String::new(),
            Some(_) => return Err(D::Error::custom("input_id must be a string")),
        };
        let take = |map: &mut Map<String, Value>, key: &str| match map.remove(key) {
            Some(Value::Null) | None => None,
            Some(v) => Some(v),
        };
        let evals = take(&mut map, "evals")
            .map(serde_json::from_value::<EvalCriteria>)
            .transpose()
            .map_err(D::Error::custom)?;
        let eval_result = take(&mut map, "eval_result")
            .map(serde_json::from_value::<EvalResult>)
            .transpose()
            .map_err(D::Error::custom)?;

        let mut evaluations = Vec::new();
        if let Some(Value::Array(items)) = map.remove("messages") {
            let mut kept = Vec::with_capacity(items.len());
            for item in items {
                match item.get("evaluation") {
                    Some(e) if !e.is_null() => {
                        let e = serde_json::from_value(e.clone()).map_err(D::Error::custom)?;
                        evaluations.push((kept.len(), e));
                    }
                    _ => kept.push(item),
                }
            }
            map.insert("messages".into(), Value::Array(kept));
        }
        // Go decodes partial documents (eval files often hold only "evals").
        map.entry("id").or_insert_with(|| Value::String(String::new()));
        if !matches!(map.get("created_at"), Some(Value::String(_))) {
            map.insert("created_at".into(), Value::String(GO_ZERO_TIME.into()));
        }
        let session: Session =
            serde_json::from_value(Value::Object(map)).map_err(D::Error::custom)?;
        Ok(Self {
            session,
            input_id,
            evals,
            eval_result,
            evaluations,
        })
    }
}
