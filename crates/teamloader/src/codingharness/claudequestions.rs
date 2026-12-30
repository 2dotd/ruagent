//! Port of `pkg/codingharness/claudequestions.go`: Claude Code's
//! `AskUserQuestion` and `ExitPlanMode` put to the user through the
//! elicitation flow; every other tool is allowed (the CLI already runs
//! with permissions skipped).

use ruagent_core::elicitation::{ElicitParams, ElicitationAction, ElicitationHandler};
use ruagent_core::Context;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const CLAUDE_ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";
const CLAUDE_EXIT_PLAN_MODE_TOOL: &str = "ExitPlanMode";

// The dialog sorts fields by name: q1, q2... keep the questions in order;
// the free-form answer and the feedback come last.
const CLAUDE_RESPONSE_FIELD: &str = "response";
const CLAUDE_PLAN_DECISION: &str = "decision";
const CLAUDE_PLAN_FEEDBACK: &str = "feedback";

const CLAUDE_PLAN_APPROVE: &str = "Yes, proceed";
const CLAUDE_PLAN_KEEP_GOING: &str = "No, keep planning";

/// Go `claudePermissionDecision`: the answer `--permission-prompt-tool`
/// expects.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Decision {
    pub behavior: String,
    #[serde(rename = "updatedInput", skip_serializing_if = "Option::is_none")]
    pub updated_input: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
}

fn allow(input: Map<String, Value>) -> Decision {
    Decision {
        behavior: "allow".into(),
        updated_input: Some(input),
        message: String::new(),
    }
}

fn deny(message: impl Into<String>) -> Decision {
    Decision {
        behavior: "deny".into(),
        updated_input: None,
        message: message.into(),
    }
}

/// Go `decideClaudePermission`.
pub async fn decide(
    ctx: &Context,
    elicit: &ElicitationHandler,
    tool_name: &str,
    input: Map<String, Value>,
) -> Decision {
    match tool_name {
        CLAUDE_ASK_USER_QUESTION_TOOL => ask_questions(ctx, elicit, input).await,
        CLAUDE_EXIT_PLAN_MODE_TOOL => approve_plan(ctx, elicit, input).await,
        _ => allow(input),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Question {
    question: String,
    header: String,
    options: Vec<Opt>,
    #[serde(rename = "multiSelect")]
    multi_select: bool,
    // Kind/Min/Max: a newer schema that also asks for free text or a number.
    kind: String,
    min: Option<f64>,
    max: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Opt {
    label: String,
    description: String,
}

/// Go `askClaudeQuestions`.
async fn ask_questions(
    ctx: &Context,
    elicit: &ElicitationHandler,
    input: Map<String, Value>,
) -> Decision {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Payload {
        questions: Vec<Question>,
    }
    let payload: Payload = serde_json::from_value(Value::Object(input.clone())).unwrap_or_default();
    if payload.questions.is_empty() {
        return deny("docker-agent could not read these questions, so the user never saw them.");
    }
    let result = match elicit(ctx.clone(), questions_elicitation(&payload.questions)).await {
        Ok(r) => r,
        Err(e) => return deny(format!("docker-agent could not ask the user: {e}")),
    };
    match result.action {
        ElicitationAction::Accept => {}
        ElicitationAction::Decline => {
            return deny("These questions were declined without an answer.")
        }
        ElicitationAction::Cancel => {
            return deny("The user dismissed these questions without answering.")
        }
    }
    let mut updated = input;
    updated.insert(
        "answers".into(),
        Value::Object(answers(&payload.questions, &result.content)),
    );
    if let Some(resp) = result
        .content
        .get(CLAUDE_RESPONSE_FIELD)
        .and_then(Value::as_str)
    {
        if !resp.trim().is_empty() {
            updated.insert("response".into(), json!(resp.trim()));
        }
    }
    allow(updated)
}

fn question_field(i: usize) -> String {
    format!("q{}", i + 1)
}

/// Go `claudeQuestionsElicitation`: one form, a field per question; the
/// free answer replaces the choices, like Claude Code's "Other".
fn questions_elicitation(questions: &[Question]) -> ElicitParams {
    let mut properties = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let mut field = match q.kind.as_str() {
            "text" => json!({"type": "string", "description": "Type your answer"}),
            "number" => {
                let mut f = json!({"type": "number", "description": "Enter a number"});
                if let Some(min) = q.min {
                    f["minimum"] = json!(min);
                }
                if let Some(max) = q.max {
                    f["maximum"] = json!(max);
                }
                f
            }
            _ if q.multi_select => {
                json!({"type": "array", "items": {"anyOf": choices(&q.options)}})
            }
            _ => json!({"type": "string", "oneOf": choices(&q.options)}),
        };
        field["title"] = json!(q.question);
        properties.insert(question_field(i), field);
    }
    properties.insert(
        CLAUDE_RESPONSE_FIELD.into(),
        json!({"type": "string", "title": "Or answer in your own words", "description": "Replaces the choices above"}),
    );
    let (mut message, mut title) = (
        "Claude Code has a question for you.".to_string(),
        "Question".to_string(),
    );
    if questions.len() == 1 && !questions[0].header.is_empty() {
        title = questions[0].header.clone();
    }
    if questions.len() > 1 {
        message = format!("Claude Code has {} questions for you.", questions.len());
        title = "Questions".into();
    }
    ElicitParams {
        message,
        requested_schema: Some(json!({"type": "object", "properties": properties})),
        meta: Some(json!({"cagent/title": title})),
        ..Default::default()
    }
}

/// Go `claudeChoices`: the label is both the value and what is shown.
fn choices(options: &[Opt]) -> Vec<Value> {
    options
        .iter()
        .map(|o| {
            let mut c = json!({"const": o.label, "title": o.label});
            if !o.description.is_empty() && o.description != o.label {
                c["description"] = json!(o.description);
            }
            c
        })
        .collect()
}

/// Go `claudeAnswers`: question text to the chosen label, multi-select
/// labels joined by ", ".
fn answers(
    questions: &[Question],
    content: &std::collections::BTreeMap<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let answer = match content.get(&question_field(i)) {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                let picked: Vec<&str> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .collect();
                (!picked.is_empty()).then(|| picked.join(", "))
            }
            Some(Value::String(s)) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            // Go strconv.FormatFloat(v, 'f', -1, 64).
            Some(Value::Number(n)) => Some(match (n.as_i64(), n.as_f64()) {
                (Some(i), _) => i.to_string(),
                (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
                (None, Some(f)) => f.to_string(),
                _ => n.to_string(),
            }),
            Some(other) => Some(other.to_string()),
        };
        if let Some(a) = answer {
            out.insert(q.question.clone(), json!(a));
        }
    }
    out
}

/// Go `approveClaudePlan`.
async fn approve_plan(
    ctx: &Context,
    elicit: &ElicitationHandler,
    input: Map<String, Value>,
) -> Decision {
    let plan = input
        .get("plan")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let message = if plan.is_empty() {
        "Claude Code wants to leave plan mode and start working.".to_string()
    } else {
        format!("Claude Code wants to proceed with this plan:\n\n{plan}")
    };
    let params = ElicitParams {
        message,
        requested_schema: Some(json!({
            "type": "object",
            "properties": {
                CLAUDE_PLAN_DECISION: {
                    "type": "string",
                    "title": "Proceed with this plan?",
                    "enum": [CLAUDE_PLAN_APPROVE, CLAUDE_PLAN_KEEP_GOING],
                },
                CLAUDE_PLAN_FEEDBACK: {
                    "type": "string",
                    "title": "What should change? (optional)",
                    "description": "Sent to Claude Code when you keep planning",
                },
            },
        })),
        meta: Some(json!({"cagent/title": "Plan"})),
        ..Default::default()
    };
    let result = match elicit(ctx.clone(), params).await {
        Ok(r) => r,
        Err(e) => return deny(format!("docker-agent could not ask the user: {e}")),
    };
    if result.action != ElicitationAction::Accept {
        return deny("The user did not approve the plan. Stay in plan mode.");
    }
    if result
        .content
        .get(CLAUDE_PLAN_DECISION)
        .and_then(Value::as_str)
        == Some(CLAUDE_PLAN_KEEP_GOING)
    {
        let mut message = "The user wants to keep planning.".to_string();
        if let Some(fb) = result
            .content
            .get(CLAUDE_PLAN_FEEDBACK)
            .and_then(Value::as_str)
        {
            if !fb.trim().is_empty() {
                message.push_str(" Their feedback: ");
                message.push_str(fb.trim());
            }
        }
        return deny(message);
    }
    allow(input)
}
