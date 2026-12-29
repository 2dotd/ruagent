//! Port of `docker-agent/pkg/tui/page/chat/generated_media.go`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use ruagent_core::chat::{
    is_image_mime_type, sanitize_display_name, ArtifactRootKind, MessagePart, MessagePartType,
    MessageRole,
};
use ruagent_core::context::Context;
use ruagent_runtime::session::Session;
use ruagent_runtime::sessiontitle::title_message_text;

use crate::image as tuiimage;
use crate::messages::RoutedMsg;
use crate::tea::{self, Cmd};
use crate::types::AssistantMedia;

use super::app::{ChatApp, GeneratedFileRef};
use super::chat::ChatPage;

static GENERATED_MEDIA_IDS: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub(crate) struct GeneratedMediaRequest {
    pub(crate) id: u64,
    pub(crate) ref_item: GeneratedFileRef,
    pub(crate) name: String,
    pub(crate) mime_type: String,
}

#[derive(Debug, Clone)]
pub(crate) struct GeneratedMediaResolvedMsg {
    pub(crate) media: Vec<AssistantMedia>,
}

/// Cuts assistant content at `<tool_call>` like Go `chat.VisibleAssistantContent`.
pub(crate) fn visible_assistant_content(content: &str) -> String {
    let msg = ruagent_core::chat::Message {
        role: MessageRole::Assistant,
        content: content.to_string(),
        ..Default::default()
    };
    title_message_text(&msg)
}

impl ChatPage {
    pub(crate) fn handle_message_added(
        &mut self,
        session_id: &str,
        agent_name: &str,
        message: Option<&ruagent_runtime::session::Message>,
    ) -> Cmd {
        let Some(msg) = message else {
            return Cmd::none();
        };
        if self.stream_cancelled || msg.message.role != MessageRole::Assistant || msg.implicit {
            return Cmd::none();
        }

        let content_sess = self.content_session(session_id);
        let identity = self
            .content_identity
            .resolve(&content_sess, &msg.message.message_id);
        if !msg.message.content.is_empty() {
            self.content_identity.finish(&content_sess);
        }
        let eff_agent = if msg.agent_name.is_empty() {
            agent_name
        } else {
            &msg.agent_name
        };

        let can_resolve = self
            .app
            .as_ref()
            .is_some_and(|a| a.can_resolve_generated_files());
        let (placeholders, requests) = if can_resolve {
            let (ph, reqs) = self.generated_image_media(
                &identity.session_id,
                &identity.message_id,
                &msg.message.multi_content,
            );
            self.messages.adopt_assistant_media_identity(
                &identity.session_id,
                &identity.message_id,
                eff_agent,
                &ph,
            );
            (ph, reqs)
        } else {
            (Vec::new(), Vec::new())
        };

        let content = visible_assistant_content(&msg.message.content);
        let mut content_cmd = Cmd::none();
        if !content.is_empty() {
            content_cmd = self.messages.reconcile_assistant_content(
                &identity.session_id,
                &identity.message_id,
                eff_agent,
                &content,
            );
            self.has_received_assistant_content = true;
            let _ = self.set_pending_response(false);
        }
        if !can_resolve || placeholders.is_empty() {
            return content_cmd;
        }

        self.track_content_session(session_id);
        self.has_received_assistant_content = true;
        let _ = self.set_pending_response(false);

        let activity_cmd = self.sidebar.set_agent_activity(eff_agent);
        let media_cmd = self.messages.append_assistant_media_content(
            &identity.session_id,
            &identity.message_id,
            eff_agent,
            placeholders,
        );
        let resolve_cmd = self.resolve_generated_media_cmd(requests);
        tea::batch(vec![content_cmd, activity_cmd, media_cmd, resolve_cmd])
    }

    pub(crate) fn collect_restored_generated_media(
        &mut self,
        sess: &Session,
    ) -> (
        Option<HashMap<usize, Vec<AssistantMedia>>>,
        Vec<GeneratedMediaRequest>,
    ) {
        if !self
            .app
            .as_ref()
            .is_some_and(|a| a.can_resolve_generated_files())
        {
            return (None, Vec::new());
        }
        let mut restored: Option<HashMap<usize, Vec<AssistantMedia>>> = None;
        let mut requests = Vec::new();
        for (pos, item) in sess.messages.iter().enumerate() {
            let Some(msg) = item.message.as_ref() else {
                continue;
            };
            if msg.implicit || msg.message.role != MessageRole::Assistant {
                continue;
            }
            let (placeholders, reqs) = self.generated_image_media(
                &sess.id,
                &msg.message.message_id,
                &msg.message.multi_content,
            );
            if placeholders.is_empty() {
                continue;
            }
            restored
                .get_or_insert_with(HashMap::new)
                .insert(pos, placeholders);
            requests.extend(reqs);
        }
        (restored, requests)
    }

    pub(crate) fn generated_image_media(
        &mut self,
        session_id: &str,
        message_id: &str,
        parts: &[MessagePart],
    ) -> (Vec<AssistantMedia>, Vec<GeneratedMediaRequest>) {
        let mut media = Vec::new();
        let mut requests = Vec::new();
        for part in parts {
            let Some(doc) = part.document.as_ref() else {
                continue;
            };
            if part.kind != Some(MessagePartType::Document) {
                continue;
            }
            let src = &doc.source;
            if src.artifact_path.is_empty() || src.artifact_owner_session_id.is_empty() {
                continue;
            }
            if !is_image_mime_type(&doc.mime_type) {
                continue;
            }

            let mut name = sanitize_display_name(&doc.name);
            if name.is_empty() {
                name = "generated media".to_string();
            }
            let key_message_id = if message_id.starts_with("legacy:") {
                ""
            } else {
                message_id
            };
            let root_str = match src.artifact_root {
                Some(ArtifactRootKind::Workspace) => "workspace",
                None => "",
            };
            let key = format!(
                "{:?}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
                session_id,
                key_message_id,
                src.artifact_owner_session_id,
                root_str,
                src.artifact_path,
                doc.mime_type,
                name
            );
            let is_workspace = src.artifact_root == Some(ArtifactRootKind::Workspace);
            let (id, seen) = match self.media_keys.get(&key).copied() {
                Some(existing) => (existing, true),
                None => {
                    let new_id = if is_workspace {
                        GENERATED_MEDIA_IDS.fetch_add(1, Ordering::Relaxed)
                    } else {
                        0
                    };
                    self.media_keys.insert(key.clone(), new_id);
                    (new_id, false)
                }
            };
            let item = AssistantMedia {
                id,
                key,
                image: None,
                fallback: format!("Generated image {:?} is unavailable.", name),
            };
            if is_workspace && !seen {
                requests.push(GeneratedMediaRequest {
                    id: item.id,
                    ref_item: GeneratedFileRef {
                        owner_session_id: src.artifact_owner_session_id.clone(),
                        root: src.artifact_root.clone(),
                        path: src.artifact_path.clone(),
                    },
                    name,
                    mime_type: doc.mime_type.clone(),
                });
            }
            media.push(item);
        }
        (media, requests)
    }

    pub(crate) fn resolve_generated_media_cmd(
        &mut self,
        requests: Vec<GeneratedMediaRequest>,
    ) -> Cmd {
        if requests.is_empty() {
            return Cmd::none();
        }
        let Some(application) = self.app.clone() else {
            return Cmd::none();
        };
        let ctx = self.ctx();
        let routing_id = self.routing_id.clone();
        let cmd = Cmd::from_fn(move || {
            let mut media = Vec::with_capacity(requests.len());
            for req in requests {
                media.push(resolve_generated_image(&ctx, application.as_ref(), req));
            }
            let inner = tea::msg(GeneratedMediaResolvedMsg { media });
            if routing_id.is_empty() {
                Some(inner)
            } else {
                Some(tea::msg(RoutedMsg {
                    session_id: routing_id,
                    inner,
                    valid: None,
                    scope: None,
                }))
            }
        });
        self.tab_local(cmd)
    }
}

pub(crate) fn resolve_generated_image(
    ctx: &Context,
    application: &dyn ChatApp,
    req: GeneratedMediaRequest,
) -> AssistantMedia {
    let mut fallback = format!("Generated image {:?} is unavailable.", req.name);
    let resolved = match application.resolve_generated_file(ctx, &req.ref_item) {
        Ok(r) => r,
        Err(err) => {
            tracing::debug!(name = %req.name, error = %err, "Generated file could not be resolved for display");
            return AssistantMedia {
                id: req.id,
                fallback,
                ..Default::default()
            };
        }
    };
    if !resolved.path.is_empty() && display_safe_path(&resolved.path) {
        fallback = format!("Generated image {:?} saved to: {}", req.name, resolved.path);
    }
    let Some(inline) = tuiimage::from_bytes(&req.name, &req.mime_type, &resolved.data) else {
        tracing::debug!(name = %req.name, "Generated file could not be decoded for display");
        return AssistantMedia {
            id: req.id,
            fallback,
            ..Default::default()
        };
    };
    AssistantMedia {
        id: req.id,
        image: Some(inline),
        fallback,
        ..Default::default()
    }
}

pub(crate) fn display_safe_path(path: &str) -> bool {
    !path.chars().any(|r| (r as u32) < 0x20 || r as u32 == 0x7f)
}
