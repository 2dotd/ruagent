//! Port of `work_projection.go`: maps source messages into human-bounded
//! exchanges for the compact Work presentation.

#![allow(clippy::mutable_key_type)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::messages::VisibleReplies;
use crate::types::{MessageType, ToolStatus};

use super::common::{lock_msg, MsgKey, SharedMessage};

#[derive(Debug, Clone, Default)]
pub(crate) struct WorkExchange {
    pub boundary: isize,
    pub work: Vec<usize>,
    pub response: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct WorkProjection {
    pub exchanges: Vec<WorkExchange>,
    pub by_source: HashMap<usize, usize>,
    pub owner: HashMap<usize, usize>,
}

struct ReplyGroup {
    gid: u64,
    sources: Vec<usize>,
    has_prose: bool,
}

fn visible_reply_limit(visible: VisibleReplies) -> isize {
    match visible {
        VisibleReplies::Latest => 1,
        VisibleReplies::Five => 5,
        VisibleReplies::All => -1,
        _ => 3,
    }
}

pub(crate) fn has_visible_work_prose(content: &str) -> bool {
    !content.trim().is_empty()
}

pub(crate) fn session_opener_eligible(msg: &crate::types::Message) -> bool {
    match msg.kind {
        MessageType::User => true,
        MessageType::Assistant => has_visible_work_prose(&msg.content),
        _ => false,
    }
}

pub(crate) fn resolve_session_opener(
    messages: &[SharedMessage],
    current: Option<&SharedMessage>,
) -> Option<SharedMessage> {
    if let Some(current) = current {
        if messages.iter().any(|m| Arc::ptr_eq(m, current)) {
            let eligible = {
                let guard = lock_msg(current);
                session_opener_eligible(&guard)
            };
            if eligible {
                return Some(Arc::clone(current));
            }
        }
    }
    for msg in messages {
        let eligible = {
            let guard = lock_msg(msg);
            session_opener_eligible(&guard)
        };
        if eligible {
            return Some(Arc::clone(msg));
        }
    }
    None
}

fn finish_exchange(
    projection: &mut WorkProjection,
    current: usize,
    groups: &mut Vec<ReplyGroup>,
    limit: isize,
) {
    let mut remaining = groups.iter().filter(|g| g.has_prose).count() as isize;
    let mut work = Vec::new();
    let mut response = Vec::new();
    for group in groups.iter() {
        if group.has_prose && limit > 0 && remaining > limit {
            work.extend(group.sources.iter().copied());
        } else {
            response.extend(group.sources.iter().copied());
        }
        if group.has_prose {
            remaining -= 1;
        }
    }
    groups.clear();
    let exchange = &mut projection.exchanges[current];
    exchange.work.extend(work);
    exchange.response.extend(response);
    exchange.work.sort_unstable();
    exchange.response.sort_unstable();
    for &source in &exchange.work {
        projection.by_source.insert(source, current);
        projection.owner.insert(source, current);
    }
    for &source in &exchange.response {
        projection.owner.insert(source, current);
    }
}

pub(crate) fn project_work_with_visible_replies(
    messages: &[SharedMessage],
    visible: VisibleReplies,
    opener: Option<&SharedMessage>,
    ordinary_only: &HashSet<MsgKey>,
) -> WorkProjection {
    let mut projection = WorkProjection::default();
    let limit = visible_reply_limit(visible);
    let opener_index = opener
        .and_then(|opener| messages.iter().position(|m| Arc::ptr_eq(m, opener)))
        .map(|i| i as isize)
        .unwrap_or(-1);
    let mut current: isize = -1;
    let mut groups: Vec<ReplyGroup> = Vec::new();
    let mut groups_by_id: HashMap<(String, String), u64> = HashMap::new();
    let mut fallback: Option<u64> = None;
    let mut fallback_sender = String::new();
    let mut next_gid: u64 = 0;

    let start_exchange = |projection: &mut WorkProjection,
                          current: &mut isize,
                          groups: &mut Vec<ReplyGroup>,
                          groups_by_id: &mut HashMap<(String, String), u64>,
                          fallback: &mut Option<u64>,
                          boundary: isize| {
        projection.exchanges.push(WorkExchange {
            boundary,
            ..Default::default()
        });
        *current = projection.exchanges.len() as isize - 1;
        groups_by_id.clear();
        groups.clear();
        *fallback = None;
    };

    for (i, msg) in messages.iter().enumerate() {
        let key = MsgKey::new(msg);
        if ordinary_only.contains(&key) {
            continue;
        }
        let (kind, tool_status, content, session_id, message_id, sender) = {
            let m = lock_msg(msg);
            (
                m.kind,
                m.tool_status,
                m.content.clone(),
                m.session_id.clone(),
                m.message_id.clone(),
                m.sender.clone(),
            )
        };
        if kind == MessageType::User {
            if current >= 0 {
                finish_exchange(&mut projection, current as usize, &mut groups, limit);
            }
            start_exchange(
                &mut projection,
                &mut current,
                &mut groups,
                &mut groups_by_id,
                &mut fallback,
                i as isize,
            );
            continue;
        }
        if current < 0 {
            start_exchange(
                &mut projection,
                &mut current,
                &mut groups,
                &mut groups_by_id,
                &mut fallback,
                -1,
            );
        }
        match kind {
            MessageType::AgentReturn | MessageType::AgentHandoff | MessageType::AgentDelegation => {
                fallback = None;
                projection.exchanges[current as usize].work.push(i);
            }
            MessageType::Assistant => {
                if i as isize == opener_index {
                    fallback = None;
                    projection.exchanges[current as usize].response.push(i);
                    continue;
                }
                let gid;
                if !message_id.is_empty() {
                    fallback = None;
                    if groups_by_id.is_empty() {
                        groups_by_id.clear();
                    }
                    let id_key = (session_id, message_id);
                    if let Some(&existing_gid) = groups_by_id.get(&id_key) {
                        gid = existing_gid;
                        if let Some(idx) = groups.iter().position(|g| g.gid == gid) {
                            if idx < groups.len() - 1 {
                                let group = groups.remove(idx);
                                groups.push(group);
                            }
                        }
                    } else {
                        gid = next_gid;
                        next_gid += 1;
                        groups_by_id.insert(id_key, gid);
                        groups.push(ReplyGroup {
                            gid,
                            sources: Vec::new(),
                            has_prose: false,
                        });
                    }
                } else {
                    let need_new = match fallback {
                        Some(gid) => {
                            fallback_sender != sender || !groups.iter().any(|g| g.gid == gid)
                        }
                        None => true,
                    };
                    if need_new {
                        gid = next_gid;
                        next_gid += 1;
                        fallback = Some(gid);
                        fallback_sender = sender;
                        groups.push(ReplyGroup {
                            gid,
                            sources: Vec::new(),
                            has_prose: false,
                        });
                    } else {
                        gid = fallback.unwrap();
                    }
                }
                if let Some(group) = groups.iter_mut().find(|g| g.gid == gid) {
                    group.sources.push(i);
                    group.has_prose = group.has_prose || has_visible_work_prose(&content);
                }
            }
            MessageType::AssistantReasoningBlock => {
                fallback = None;
                projection.exchanges[current as usize].work.push(i);
            }
            MessageType::ToolCall if tool_status != ToolStatus::Confirmation => {
                fallback = None;
                projection.exchanges[current as usize].work.push(i);
            }
            MessageType::ToolResult | MessageType::ShellOutput => {
                projection.exchanges[current as usize].work.push(i);
            }
            _ => {}
        }
    }
    if current >= 0 {
        finish_exchange(&mut projection, current as usize, &mut groups, limit);
    }
    projection
}
