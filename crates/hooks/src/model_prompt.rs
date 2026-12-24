//! Port of `pkg/hooks/model_prompt.go` (+ `_off.go`): model-hook prompts are
//! templates over [`Input`], addressed with Go field names.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

#[cfg(feature = "hook-templates")]
use crate::template::Template;
use crate::template::{Funcs, TVal};
use crate::types::{Input, ModelEndpoint};

fn s(v: &str) -> TVal {
    TVal::Str(v.to_string())
}

fn json_of<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn endpoint(m: &ModelEndpoint) -> TVal {
    TVal::structure(
        vec![
            ("Provider", s(&m.provider)),
            ("Model", s(&m.model)),
            ("BaseURL", s(&m.base_url)),
            ("UnloadAPI", s(&m.unload_api)),
        ],
        json_of(m),
    )
}

fn opt_json(v: &Option<Value>) -> TVal {
    v.as_ref().map(TVal::from_json).unwrap_or(TVal::Nil)
}

/// Template view of an [`Input`]. Nested chat messages and documents are
/// exposed as JSON-keyed maps rather than Go structs.
pub fn input_data(i: &Input) -> TVal {
    let strings = |v: &[String]| TVal::List(v.iter().map(|x| s(x)).collect());
    let prompt_file = match &i.prompt_file {
        Some(p) => TVal::structure(
            vec![("Path", s(&p.path)), ("Content", s(&p.content))],
            json_of(p),
        ),
        None => TVal::Nil,
    };
    let skill = match &i.skill {
        Some(k) => TVal::structure(
            vec![
                ("Name", s(&k.name)),
                ("Source", s(&k.source)),
                ("Path", s(&k.path)),
                ("Content", s(&k.content)),
            ],
            json_of(k),
        ),
        None => TVal::Nil,
    };
    let conversation = TVal::List(
        i.conversation
            .iter()
            .map(|m| {
                TVal::structure(vec![("Role", s(&m.role)), ("Content", s(&m.content))], json_of(m))
            })
            .collect(),
    );
    let usage = match &i.usage {
        Some(u) => TVal::structure(
            vec![
                ("InputTokens", TVal::Int(u.input_tokens)),
                ("OutputTokens", TVal::Int(u.output_tokens)),
                ("CachedInputTokens", TVal::Int(u.cached_input_tokens)),
                ("CacheWriteTokens", TVal::Int(u.cache_write_tokens)),
                ("ReasoningTokens", TVal::Int(u.reasoning_tokens)),
            ],
            json_of(u),
        ),
        None => TVal::Nil,
    };
    let tool_input = TVal::Map(
        i.tool_input
            .iter()
            .map(|(k, v)| (k.clone(), TVal::from_json(v)))
            .collect::<BTreeMap<_, _>>(),
    );
    let list = |v: Value| match TVal::from_json(&v) {
        TVal::Nil => TVal::List(Vec::new()),
        other => other,
    };
    TVal::structure(
        vec![
            ("PromptFile", prompt_file),
            ("Skill", skill),
            ("SessionID", s(&i.session_id)),
            ("Cwd", s(&i.cwd)),
            ("HookEventName", s(i.hook_event_name.as_str())),
            ("AgentName", s(&i.agent_name)),
            ("ModelID", s(&i.model_id)),
            ("Compaction", TVal::Bool(i.compaction)),
            ("Iteration", TVal::Int(i.iteration)),
            ("InvocationID", s(&i.invocation_id)),
            ("StepID", s(&i.step_id)),
            ("TaskInput", s(&i.task_input)),
            ("PreviousOutput", s(&i.previous_output)),
            ("Output", s(&i.output)),
            ("Conversation", conversation),
            ("LastUserMessage", s(&i.last_user_message)),
            ("ToolCategory", s(&i.tool_category)),
            ("ToolName", s(&i.tool_name)),
            ("ToolUseID", s(&i.tool_use_id)),
            ("ToolInput", tool_input),
            ("ToolInputHidden", TVal::Bool(i.tool_input_hidden)),
            ("SafetyPolicy", s(&i.safety_policy)),
            ("ToolResponse", opt_json(&i.tool_response)),
            ("ToolError", TVal::Bool(i.tool_error)),
            ("ToolResultMeta", opt_json(&i.tool_result_meta)),
            ("ToolDocuments", list(json_of(&i.tool_documents))),
            ("Messages", list(json_of(&i.messages))),
            ("Source", s(&i.source)),
            ("Reason", s(&i.reason)),
            ("StopResponse", s(&i.stop_response)),
            ("Prompt", s(&i.prompt)),
            ("SteeringMessages", strings(&i.steering_messages)),
            ("ParentSessionID", s(&i.parent_session_id)),
            ("NotificationLevel", s(&i.notification_level)),
            ("NotificationMessage", s(&i.notification_message)),
            ("FromAgent", s(&i.from_agent)),
            ("ToAgent", s(&i.to_agent)),
            ("AgentSwitchKind", s(&i.agent_switch_kind)),
            ("FromAgentModels", TVal::List(i.from_agent_models.iter().map(endpoint).collect())),
            ("PreviousMaxIterations", TVal::Int(i.previous_max_iterations)),
            ("NewMaxIterations", TVal::Int(i.new_max_iterations)),
            ("ApprovalDecision", s(&i.approval_decision)),
            ("ApprovalSource", s(&i.approval_source)),
            ("SafetyLabel", s(&i.safety_label)),
            ("Usage", usage),
            ("Cost", i.cost.map(TVal::Float).unwrap_or(TVal::Nil)),
            ("InputTokens", TVal::Int(i.input_tokens)),
            ("OutputTokens", TVal::Int(i.output_tokens)),
            ("ContextLimit", TVal::Int(i.context_limit)),
            ("CompactionReason", s(&i.compaction_reason)),
            ("Summary", s(&i.summary)),
            ("WorktreePath", s(&i.worktree_path)),
            ("WorktreeBranch", s(&i.worktree_branch)),
            ("WorktreeSourceDir", s(&i.worktree_source_dir)),
        ],
        json_of(i),
    )
}

/// Go `promptFuncs`: `toJSON` and `truncate`.
fn prompt_funcs() -> Funcs {
    Funcs::default()
        .with(
            "toJSON",
            Arc::new(|args: &[TVal]| {
                let v = args.first().ok_or("wrong number of args for toJSON")?;
                serde_json::to_string(&v.to_json())
                    .map(TVal::Str)
                    .map_err(|e| e.to_string())
            }),
        )
        .with(
            "truncate",
            Arc::new(|args: &[TVal]| {
                let (Some(TVal::Int(n)), Some(v)) = (args.first(), args.get(1)) else {
                    return Err("truncate expects (int, string)".into());
                };
                let s = v.format();
                let n = usize::try_from(*n).unwrap_or(0);
                if n == 0 || s.len() <= n {
                    return Ok(TVal::Str(s));
                }
                // Go cuts bytes; cutting on a char boundary keeps valid UTF-8.
                let mut end = n;
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                Ok(TVal::Str(format!("{}…", &s[..end])))
            }),
        )
}

/// A compiled model-hook prompt.
pub type PromptRenderer = Arc<dyn Fn(&Input) -> Result<String, String> + Send + Sync>;

/// Go `parsePrompt`.
#[cfg(feature = "hook-templates")]
pub(crate) fn parse_prompt(prompt: &str) -> Result<PromptRenderer, String> {
    let tpl = Template::parse("hook-prompt", prompt, prompt_funcs())
        .map_err(|e| format!("parse prompt template: {e}"))?;
    Ok(Arc::new(move |input: &Input| tpl.execute(&input_data(input))))
}

#[cfg(not(feature = "hook-templates"))]
pub(crate) fn parse_prompt(_prompt: &str) -> Result<PromptRenderer, String> {
    let _ = prompt_funcs;
    Err(crate::config::ERR_HOOK_TEMPLATES_DISABLED.to_string())
}
