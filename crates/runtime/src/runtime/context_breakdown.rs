//! Port of docker-agent `pkg/runtime/context_breakdown.go`: the estimated
//! composition of the prompt the runtime would send on the next model call
//! (the /context view).
//!
//! Deviations:
//! - Context limits come from the models catalogue only (`context_limit`):
//!   Go's declared `context_window` override and the clone-based compaction
//!   window resolution are not ported, so the compaction window is the
//!   catalogue window of the compaction model's ID.

use ruagent_core::chat::{
    detect_mime_type, is_supported_mime_type, is_text_file, Document, DocumentSource,
    Message as ChatMessage, MessagePart, MessagePartType, MessageRole, MAX_INLINE_FILE_SIZE,
};
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};
use serde::{Deserialize, Serialize};

use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::compaction::{self, Estimator};
use crate::session::{summary_message_content, SharedSession};

/// Go `ContextCategory`: token footprint + item count of one slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCategory {
    pub tokens: i64,
    pub items: usize,
}

impl ContextCategory {
    fn add(&mut self, tokens: i64) {
        self.tokens += tokens;
        self.items += 1;
    }
}

/// Go `ContextFile`: one file contributing to the context window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextFile {
    pub path: String,
    pub tokens: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

/// Go `ContextBreakdown`. All counts are estimates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub system_prompt: ContextCategory,
    pub tool_definitions: ContextCategory,
    pub prompt_files: ContextCategory,
    pub messages: ContextCategory,
    pub tool_results: ContextCategory,
    pub compaction_summary: ContextCategory,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_file_items: Vec<ContextFile>,
    /// Re-estimated from current on-disk content; informational (already
    /// counted in `messages`), not part of [`ContextBreakdown::total_tokens`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_files: Vec<ContextFile>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub latest_compaction_summary: String,
    pub context_limit: i64,
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compaction_context_limit: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub primary_context_limit: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl ContextBreakdown {
    /// Go `TotalTokens`: the estimated size of the whole prompt.
    pub fn total_tokens(&self) -> i64 {
        self.system_prompt.tokens
            + self.tool_definitions.tokens
            + self.prompt_files.tokens
            + self.messages.tokens
            + self.tool_results.tokens
            + self.compaction_summary.tokens
    }
}

/// Go `harnessLabel` / `agentModelLabel`.
fn agent_model_label(a: &Agent) -> String {
    if let Some(h) = a.harness().filter(|_| a.has_harness()) {
        let model = h.model.trim();
        return if model.is_empty() {
            h.r#type.clone()
        } else {
            format!("{}/{model}", h.r#type)
        };
    }
    a.model().map(|m| m.id().to_string()).unwrap_or_default()
}

impl LocalRuntime {
    /// Go `ContextBreakdown`: categorizes the session's assembled messages
    /// and adds the tool definitions and prompt files that accompany every
    /// model call. Tool-listing and prompt-file failures degrade to partial
    /// data (logged), never an error.
    pub async fn compute_context_breakdown(
        &self,
        ctx: &Context,
        sess: &SharedSession,
    ) -> Result<ContextBreakdown> {
        let a = self.resolve_session_agent(sess);
        let mut b = ContextBreakdown {
            model: agent_model_label(&a),
            ..Default::default()
        };
        if !a.has_harness() {
            if let Some(id) = self.effective_model_id(&a) {
                let primary = self.context_limit(ctx, &id).await;
                b.context_limit = primary;
                if let Some(cm) = a.compaction_model() {
                    let compaction = self.context_limit(ctx, &cm.id()).await;
                    b.compaction_model = cm.id().to_string();
                    b.primary_context_limit = primary;
                    b.compaction_context_limit = compaction;
                    // Go `effectiveContextLimit`.
                    if compaction > 0 {
                        b.context_limit = if primary <= 0 {
                            compaction
                        } else {
                            primary.min(compaction)
                        };
                    }
                }
            }
        }

        let (messages, summary, attached, session_id) = {
            let s = sess
                .read()
                .map_err(|_| Error::Other(anyhow::anyhow!("session lock poisoned")))?;
            let (messages, summary) = s.get_messages_and_last_summary(&a, &[]);
            (messages, summary, s.attached_files_snapshot(), s.id.clone())
        };
        // Calibrated against provider-reported usage on this conversation.
        let estimator = compaction::new_slice_estimator(&messages);
        let summary_content = if summary.is_empty() {
            String::new()
        } else {
            let content = summary_message_content(&summary);
            b.latest_compaction_summary = summary;
            content
        };
        for msg in &messages {
            let tokens = estimator.estimate_message_tokens(msg);
            match msg.role {
                MessageRole::System => b.system_prompt.add(tokens),
                MessageRole::Tool => b.tool_results.add(tokens),
                MessageRole::User
                    if !summary_content.is_empty() && msg.content == summary_content =>
                {
                    b.compaction_summary.add(tokens)
                }
                _ => b.messages.add(tokens),
            }
        }

        match a.tools(ctx).await {
            Ok(tools) => {
                for t in &tools {
                    b.tool_definitions.add(estimate_tool_definition_tokens(t));
                }
            }
            Err(err) => tracing::warn!(
                agent = a.name(),
                session_id = %session_id,
                error = %err,
                "Context breakdown: failed to list tools; tool definitions omitted"
            ),
        }

        let (category, items) =
            self.prompt_files_category(ctx, a.add_prompt_files(), a.add_prompt_files_depth());
        b.prompt_files = category;
        b.prompt_file_items = items;
        b.attached_files = attached_files_inventory(&estimator, &attached);
        Ok(b)
    }

    /// Go `promptFilesCategory`: sizes the add_prompt_files content as the
    /// single system message the hook would produce.
    fn prompt_files_category(
        &self,
        ctx: &Context,
        names: &[String],
        depth: i32,
    ) -> (ContextCategory, Vec<ContextFile>) {
        let mut category = ContextCategory::default();
        let mut files = Vec::new();
        if names.is_empty() {
            return (category, files);
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let work_dir = self.working_dir().to_string();
        let mut parts = Vec::new();
        let mut loaded = Vec::new();
        for name in names {
            for path in ruagent_platform_ext::promptfiles::paths_from_env(&work_dir, &home, name) {
                let content = match std::fs::read_to_string(&path) {
                    Ok(c) => c,
                    Err(err) => {
                        tracing::warn!(path = %path, error = %err, "Context breakdown: failed to read prompt file");
                        continue;
                    }
                };
                category.items += 1;
                files.push(ContextFile {
                    path: path.clone(),
                    tokens: system_tokens(&content),
                    missing: false,
                });
                loaded.push(path);
                parts.push(content);
            }
        }
        let note = ruagent_platform_ext::promptfiles::index(
            ctx,
            &work_dir,
            names,
            i64::from(depth),
            &loaded,
        );
        if !note.is_empty() {
            parts.push(note);
        }
        if !parts.is_empty() {
            category.tokens = system_tokens(&parts.join("\n\n"));
        }
        (category, files)
    }
}

fn system_tokens(content: &str) -> i64 {
    compaction::estimate_message_tokens(&ChatMessage {
        role: MessageRole::System,
        content: content.to_string(),
        ..Default::default()
    })
}

/// Go `estimateToolDefinitionTokens`: name + description + parameters
/// schema through the message heuristic.
fn estimate_tool_definition_tokens(tool: &Tool) -> i64 {
    let mut content = format!("{}{}", tool.name, tool.description);
    if !tool.parameters.is_null() {
        if let Ok(params) = serde_json::to_string(&tool.parameters) {
            content.push_str(&params);
        }
    }
    system_tokens(&content)
}

/// Go `attachedFilesInventory`: dangling files stay listed, marked missing.
fn attached_files_inventory(estimator: &Estimator, paths: &[String]) -> Vec<ContextFile> {
    paths
        .iter()
        .map(|path| match std::fs::metadata(path) {
            Ok(md) if md.is_file() => ContextFile {
                path: path.clone(),
                tokens: attached_file_tokens(estimator, path, md.len()),
                missing: false,
            },
            _ => ContextFile {
                path: path.clone(),
                tokens: 0,
                missing: true,
            },
        })
        .collect()
}

/// Go `attachedFileTokens`: text inlined verbatim (under the inline cap),
/// supported binaries at the estimator's flat attachment charge, anything
/// else never reaches the prompt.
fn attached_file_tokens(estimator: &Estimator, path: &str, size: u64) -> i64 {
    if is_text_file(path) {
        if size > MAX_INLINE_FILE_SIZE as u64 {
            return 0;
        }
        return match std::fs::read_to_string(path) {
            Ok(content) => estimator.estimate_message_tokens(&ChatMessage {
                role: MessageRole::User,
                content,
                ..Default::default()
            }),
            Err(err) => {
                tracing::warn!(path, error = %err, "Context breakdown: failed to read attached file");
                0
            }
        };
    }
    if is_supported_mime_type(&detect_mime_type(path)) {
        return estimator.estimate_message_tokens(&ChatMessage {
            role: MessageRole::User,
            multi_content: vec![MessagePart {
                kind: Some(MessagePartType::Document),
                document: Some(Document {
                    source: DocumentSource {
                        inline_data: vec![0],
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                text: String::new(),
                image_url: None,
                file: None,
            }],
            ..Default::default()
        });
    }
    0
}
