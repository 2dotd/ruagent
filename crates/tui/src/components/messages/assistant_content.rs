//! Port of `assistant_content.go`: identity-tracked assistant and reasoning
//! content streaming, reconciliation, and generated media adoption.

use crate::tea::{self, Cmd};
use crate::types::{AssistantMedia, Message, MessageType};

use super::common::{lock_msg, view_ptr, with_message_view, with_reasoning_block};
use super::work_projection::has_visible_work_prose;
use super::Model;

impl Model {
    fn track_message_identity(&mut self, session_id: &str, message_id: &str) {
        for last in self.messages.iter().rev() {
            let guard = lock_msg(last);
            if guard.kind == MessageType::Spinner {
                continue;
            }
            if guard.session_id != session_id || guard.message_id != message_id {
                drop(guard);
                self.break_message_group();
            }
            return;
        }
    }

    /// Keeps separate attempts and interleaved sessions distinct.
    pub fn append_assistant_content(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        content: &str,
    ) -> Cmd {
        self.track_message_identity(session_id, message_id);
        if has_visible_work_prose(content) {
            self.finish_reasoning_preview(agent_name, session_id, "");
        }
        let cmd = self.append_to_last_message_inner(agent_name, content);
        if let Some(last) = self.last_message() {
            let mut guard = lock_msg(&last);
            guard.session_id = session_id.to_string();
            guard.message_id = message_id.to_string();
        }
        cmd
    }

    /// Uses the same logical boundary as assistant content.
    pub fn append_reasoning_content(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        content: &str,
    ) -> Cmd {
        self.track_message_identity(session_id, message_id);
        let cmd = self.append_reasoning(agent_name, content);
        if let Some(last) = self.last_message() {
            let mut guard = lock_msg(&last);
            guard.session_id = session_id.to_string();
            guard.message_id = message_id.to_string();
        }
        cmd
    }

    /// Clears every matching segment, including copyable backing text.
    pub fn reset_reasoning_content(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
    ) -> Cmd {
        let materialize = self.materialize_deferred_tail();
        let mut i = self.messages.len();
        while i > 0 {
            i -= 1;
            let matches = {
                let guard = lock_msg(&self.messages[i]);
                guard.kind == MessageType::AssistantReasoningBlock
                    && guard.session_id == session_id
                    && guard.message_id == message_id
                    && guard.sender == agent_name
            };
            if !matches {
                continue;
            }
            let view = self.views[i].clone();
            let vp = view_ptr(&view);
            self.work.live_reasoning.remove(&vp);
            let tool_count = with_reasoning_block(&view, |block| {
                block.set_reasoning_active(false);
                block.clear_reasoning();
                block.tool_count()
            })
            .unwrap_or(0);
            lock_msg(&self.messages[i]).content.clear();
            if tool_count == 0 {
                super::common::view_stop_animation(&view);
                self.messages.remove(i);
                self.views.remove(i);
                if i < self.group_start {
                    self.group_start -= 1;
                }
            }
        }
        self.invalidate_all_items();
        tea::batch(vec![materialize, self.compact_work_cmd()])
    }

    /// Replaces incomplete streamed text with the saved answer.
    /// The saved answer also completes the reply for display transforms.
    pub fn reconcile_assistant_content(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        content: &str,
    ) -> Cmd {
        let cmd =
            self.reconcile_assistant_content_inner(session_id, message_id, agent_name, content);
        self.complete_reply(session_id, message_id, agent_name);
        cmd
    }

    pub(crate) fn complete_reply(&mut self, session_id: &str, message_id: &str, agent_name: &str) {
        self.complete_replies(|msg| {
            msg.session_id == session_id && msg.message_id == message_id && msg.sender == agent_name
        });
    }

    /// Ends streaming for the replies of a session whose last stream stopped.
    pub fn complete_session(&mut self, session_id: &str) -> Cmd {
        if self.markdown.is_none() {
            return Cmd::none();
        }
        let mut cmd = Cmd::none();
        if self.deferred_tail_index >= 0
            && (self.deferred_tail_index as usize) < self.messages.len()
        {
            let idx = self.deferred_tail_index as usize;
            if lock_msg(&self.messages[idx]).session_id == session_id {
                cmd = self.materialize_deferred_tail_for_interaction();
            }
        }
        self.complete_replies(|msg| msg.session_id == session_id);
        cmd
    }

    pub(crate) fn complete_replies(&mut self, mut matcher: impl FnMut(&Message) -> bool) {
        if self.markdown.is_none() {
            return;
        }
        let mut changed = Vec::new();
        for (i, msg) in self.messages.iter().enumerate() {
            let matches = {
                let guard = lock_msg(msg);
                guard.kind == MessageType::Assistant && matcher(&guard)
            };
            if !matches {
                continue;
            }
            if let Some(true) = with_message_view(&self.views[i], |mv| {
                if mv.streaming() {
                    mv.set_streaming(false);
                    true
                } else {
                    false
                }
            }) {
                changed.push(i);
            }
        }
        self.refresh_items(&changed);
    }

    fn reconcile_assistant_content_inner(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        content: &str,
    ) -> Cmd {
        if content.is_empty() {
            return Cmd::none();
        }
        self.finish_reasoning_preview(agent_name, session_id, message_id);
        let materialize = self.materialize_deferred_tail();
        let mut indices = Vec::new();
        let mut streamed = String::new();
        for (i, msg) in self.messages.iter().enumerate() {
            let guard = lock_msg(msg);
            if guard.kind == MessageType::Assistant
                && guard.session_id == session_id
                && guard.message_id == message_id
                && guard.sender == agent_name
            {
                indices.push(i);
                streamed.push_str(&guard.content);
            }
        }
        let content = content.replace('\t', "    ");
        if indices.is_empty() {
            let append =
                self.append_assistant_content(session_id, message_id, agent_name, &content);
            return tea::batch(vec![materialize, append]);
        }
        if streamed == content {
            return materialize;
        }
        let mut cmds = vec![materialize];
        if let Some(suffix) = content.strip_prefix(&streamed) {
            let i = *indices.last().unwrap();
            let updated = {
                let mut guard = lock_msg(&self.messages[i]);
                guard.content.push_str(suffix);
                guard.clone()
            };
            if let Some(cmd) = with_message_view(&self.views[i], |mv| mv.set_message(updated)) {
                cmds.push(cmd);
            }
            self.invalidate_item(i);
        } else {
            for (n, &i) in indices.iter().enumerate() {
                let updated = {
                    let mut guard = lock_msg(&self.messages[i]);
                    guard.content = if n == 0 {
                        content.clone()
                    } else {
                        String::new()
                    };
                    guard.clone()
                };
                if let Some(cmd) = with_message_view(&self.views[i], |mv| mv.set_message(updated)) {
                    cmds.push(cmd);
                }
                self.invalidate_item(i);
            }
        }
        tea::batch(cmds)
    }

    /// Keeps media joined to its logical text message.
    pub fn append_assistant_media_content(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        media: Vec<AssistantMedia>,
    ) -> Cmd {
        for (i, msg) in self.messages.iter().enumerate().rev() {
            let matched = {
                let guard = lock_msg(msg);
                let legacy_match = guard.message_id.is_empty()
                    && message_id.starts_with("legacy:")
                    && guard.assistant_media.iter().any(|existing| {
                        !existing.key.is_empty()
                            && media.iter().any(|item| item.key == existing.key)
                    });
                guard.kind == MessageType::Assistant
                    && guard.session_id == session_id
                    && (guard.message_id == message_id || legacy_match)
                    && guard.sender == agent_name
            };
            if !matched {
                continue;
            }
            let updated_opt = {
                let mut guard = lock_msg(msg);
                let mut added = Vec::new();
                for item in &media {
                    if !item.key.is_empty()
                        && guard.assistant_media.iter().any(|e| e.key == item.key)
                    {
                        continue;
                    }
                    added.push(item.clone());
                }
                if added.is_empty() {
                    None
                } else {
                    guard.assistant_media.extend(added);
                    Some(guard.clone())
                }
            };
            let Some(updated) = updated_opt else {
                return Cmd::none();
            };
            let cmd = with_message_view(&self.views[i], |mv| mv.set_message(updated))
                .unwrap_or_else(Cmd::none);
            self.invalidate_item(i);
            return cmd;
        }
        self.track_message_identity(session_id, message_id);
        let cmd = self.append_assistant_media(agent_name, media);
        if let Some(last) = self.last_message() {
            let mut guard = lock_msg(&last);
            guard.session_id = session_id.to_string();
            guard.message_id = message_id.to_string();
        }
        cmd
    }

    /// Joins legacy canonical replay to restored manifest media.
    pub fn adopt_assistant_media_identity(
        &mut self,
        session_id: &str,
        message_id: &str,
        agent_name: &str,
        media: &[AssistantMedia],
    ) {
        if !message_id.starts_with("legacy:") {
            return;
        }
        for msg in &self.messages {
            let mut guard = lock_msg(msg);
            if guard.kind != MessageType::Assistant
                || guard.session_id != session_id
                || !guard.message_id.is_empty()
                || guard.sender != agent_name
            {
                continue;
            }
            if guard.assistant_media.iter().any(|existing| {
                !existing.key.is_empty() && media.iter().any(|item| item.key == existing.key)
            }) {
                guard.message_id = message_id.to_string();
                return;
            }
        }
    }
}
