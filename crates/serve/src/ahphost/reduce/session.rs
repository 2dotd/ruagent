//! Session reducer (Go `reducers.go`: `ApplyActionToSession` plus the
//! customization helpers it uses).

use std::collections::{HashMap, HashSet};

use super::helpers::{with_input_needed_status, with_status_flag};
use super::ReduceOutcome;
use crate::ahphost::types::{
    ChatSummary, ChildCustomization, Customization, CustomizationEnablement,
    McpServerCustomization, McpServerStartingState, McpServerState, McpServerStatus,
    McpServerStoppedState, PartialChatSummary, SessionInputRequest, SessionLifecycle, SessionState,
    SessionStatus, StateAction, URI,
};

// ─── Customization helpers ─────────────────────────────────────────────

/// Go `customizationID`.
fn customization_id(c: &Customization) -> Option<&str> {
    match c {
        Customization::Plugin(v) => Some(&v.id),
        Customization::Directory(v) => Some(&v.id),
        Customization::McpServer(v) => Some(&v.id),
        Customization::Unknown(_) => None,
    }
}

/// Go `sessionInputRequestID`.
fn session_input_request_id(r: &SessionInputRequest) -> Option<&str> {
    match r {
        SessionInputRequest::ChatInput(v) => Some(&v.id),
        SessionInputRequest::ToolConfirmation(v) => Some(&v.id),
        SessionInputRequest::ToolClientExecution(v) => Some(&v.id),
        SessionInputRequest::ToolAuthentication(v) => Some(&v.id),
        SessionInputRequest::Unknown(_) => None,
    }
}

/// Go `childCustomizationID`.
fn child_customization_id(c: &ChildCustomization) -> Option<&str> {
    match c {
        ChildCustomization::Agent(v) => Some(&v.id),
        ChildCustomization::Skill(v) => Some(&v.id),
        ChildCustomization::Prompt(v) => Some(&v.id),
        ChildCustomization::Rule(v) => Some(&v.id),
        ChildCustomization::Hook(v) => Some(&v.id),
        ChildCustomization::McpServer(v) => Some(&v.id),
        ChildCustomization::Unknown(_) => None,
    }
}

/// Go `containerChildren`: plugins and directories hold children.
fn container_children(c: &mut Customization) -> Option<&mut Vec<ChildCustomization>> {
    match c {
        Customization::Plugin(v) => Some(&mut v.children),
        Customization::Directory(v) => Some(&mut v.children),
        _ => None,
    }
}

/// Go `effectiveEnablement`: the first decision wins; none means enabled.
fn effective_enablement(enablement: &[CustomizationEnablement]) -> bool {
    match enablement.first() {
        None => true,
        Some(CustomizationEnablement::Global(d)) => d.enabled,
        Some(CustomizationEnablement::Workspace(d)) => d.enabled,
        Some(CustomizationEnablement::Session(d)) => d.enabled,
        Some(CustomizationEnablement::Null) => true,
    }
}

/// Go `applyContainerEnablement`.
fn apply_container_enablement(c: &mut Customization, enablement: &[CustomizationEnablement]) {
    let enabled = effective_enablement(enablement);
    match c {
        Customization::Plugin(v) => v.enablement = enablement.to_vec(),
        Customization::Directory(v) => v.enabled = enabled,
        Customization::McpServer(v) => v.enablement = enablement.to_vec(),
        Customization::Unknown(_) => {}
    }
}

/// Go `applyChildEnablement`.
fn apply_child_enablement(c: &mut ChildCustomization, enablement: &[CustomizationEnablement]) {
    let enabled = Some(effective_enablement(enablement));
    match c {
        ChildCustomization::Agent(v) => v.enabled = enabled,
        ChildCustomization::Skill(v) => v.enabled = enabled,
        ChildCustomization::Prompt(v) => v.enabled = enabled,
        ChildCustomization::Rule(v) => v.enabled = enabled,
        ChildCustomization::Hook(v) => v.enabled = enabled,
        ChildCustomization::McpServer(v) => v.enablement = enablement.to_vec(),
        ChildCustomization::Unknown(_) => {}
    }
}

/// Go `toggleMcpServerSkill`.
fn toggle_mcp_server_skill(
    server: &mut McpServerCustomization,
    id: &str,
    enablement: &[CustomizationEnablement],
) -> bool {
    match server.children.iter_mut().find(|c| c.id == id) {
        Some(child) => {
            child.enabled = Some(effective_enablement(enablement));
            true
        }
        None => false,
    }
}

/// Go `applyToggle`: top-level ids first, then MCP skills and container
/// children.
fn apply_toggle(
    list: &mut [Customization],
    id: &str,
    enablement: &[CustomizationEnablement],
) -> bool {
    if let Some(c) = list.iter_mut().find(|c| customization_id(c) == Some(id)) {
        apply_container_enablement(c, enablement);
        return true;
    }
    for c in list.iter_mut() {
        if let Customization::McpServer(server) = c {
            if toggle_mcp_server_skill(server, id, enablement) {
                return true;
            }
            continue;
        }
        let Some(children) = container_children(c) else {
            continue;
        };
        if let Some(child) = children
            .iter_mut()
            .find(|c| child_customization_id(c) == Some(id))
        {
            apply_child_enablement(child, enablement);
            return true;
        }
        for child in children.iter_mut() {
            if let ChildCustomization::McpServer(server) = child {
                if toggle_mcp_server_skill(server, id, enablement) {
                    return true;
                }
            }
        }
    }
    false
}

/// Go `updateMcpServerCustomizationState`.
fn update_mcp_server_customization_state(
    state: &mut SessionState,
    id: &str,
    next_state: McpServerState,
    channel: Option<URI>,
) -> ReduceOutcome {
    let Some(mcp) = find_mcp_server_customization(state, id) else {
        return ReduceOutcome::NoOp;
    };
    mcp.state = next_state;
    mcp.channel = channel;
    ReduceOutcome::Applied
}

/// Go `findMcpServerCustomization`: searches the top-level list first, then
/// every container's children. `None` when nothing matches or the id
/// targets a non-MCP customization.
fn find_mcp_server_customization<'a>(
    state: &'a mut SessionState,
    id: &str,
) -> Option<&'a mut McpServerCustomization> {
    let list = &mut state.customizations;
    if let Some(i) = list.iter().position(|c| customization_id(c) == Some(id)) {
        return match &mut list[i] {
            Customization::McpServer(mcp) => Some(mcp),
            _ => None,
        };
    }
    let found = list.iter_mut().enumerate().find_map(|(i, c)| {
        let children = container_children(c)?;
        let j = children
            .iter()
            .position(|child| child_customization_id(child) == Some(id))?;
        Some((i, j))
    });
    let (i, j) = found?;
    match container_children(&mut list[i])?.get_mut(j)? {
        ChildCustomization::McpServer(mcp) => Some(mcp),
        _ => None,
    }
}

/// Go `mergeChatSummaryPartial`.
fn merge_chat_summary_partial(summary: &mut ChatSummary, changes: &PartialChatSummary) {
    if let Some(title) = &changes.title {
        summary.title = title.clone();
    }
    if let Some(status) = changes.status {
        summary.status = status;
    }
    if changes.activity.is_some() {
        summary.activity = changes.activity.clone();
    }
    if let Some(modified_at) = &changes.modified_at {
        summary.modified_at = modified_at.clone();
    }
    if changes.changes.is_some() {
        summary.changes = changes.changes.clone();
    }
    if changes.origin.is_some() {
        summary.origin = changes.origin.clone();
    }
    // Go: `WorkingDirectories != nil`; an empty list is indistinguishable here.
    if !changes.working_directories.is_empty() {
        summary.working_directories = changes.working_directories.clone();
    }
}

// ─── Session Reducer ───────────────────────────────────────────────────

/// Go `ApplyActionToSession`: applies `action` to the session state in
/// place. Returns [`ReduceOutcome::OutOfScope`] for actions that target a
/// different state tree.
pub fn apply_action_to_session(state: &mut SessionState, action: &StateAction) -> ReduceOutcome {
    match action {
        StateAction::SessionReady(_) => {
            state.lifecycle = SessionLifecycle::Ready;
            ReduceOutcome::Applied
        }
        StateAction::SessionCreationFailed(a) => {
            state.lifecycle = SessionLifecycle::Failed;
            state.creation_error = Some(a.error.clone());
            ReduceOutcome::Applied
        }
        StateAction::SessionChatAdded(a) => {
            if let Some(slot) = state
                .chats
                .iter_mut()
                .find(|c| c.resource == a.summary.resource)
            {
                *slot = a.summary.clone();
                return ReduceOutcome::Applied;
            }
            state.chats.push(a.summary.clone());
            ReduceOutcome::Applied
        }
        StateAction::SessionChatRemoved(a) => {
            let Some(i) = state.chats.iter().position(|c| c.resource == a.chat) else {
                return ReduceOutcome::NoOp;
            };
            state.chats.remove(i);
            if state.default_chat.as_ref() == Some(&a.chat) {
                state.default_chat = None;
            }
            ReduceOutcome::Applied
        }
        StateAction::SessionChatUpdated(a) => {
            match state.chats.iter_mut().find(|c| c.resource == a.chat) {
                Some(summary) => {
                    merge_chat_summary_partial(summary, &a.changes);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::SessionChatsReordered(a) => {
            if a.chats.len() != state.chats.len() {
                return ReduceOutcome::NoOp;
            }
            if a.chats
                .iter()
                .zip(&state.chats)
                .all(|(resource, summary)| summary.resource == *resource)
            {
                return ReduceOutcome::NoOp;
            }
            let summaries: HashMap<&URI, &ChatSummary> =
                state.chats.iter().map(|s| (&s.resource, s)).collect();
            let mut seen: HashSet<&URI> = HashSet::with_capacity(a.chats.len());
            let mut reordered = Vec::with_capacity(a.chats.len());
            for resource in &a.chats {
                if !seen.insert(resource) {
                    return ReduceOutcome::NoOp;
                }
                let Some(summary) = summaries.get(resource) else {
                    return ReduceOutcome::NoOp;
                };
                reordered.push((*summary).clone());
            }
            state.chats = reordered;
            ReduceOutcome::Applied
        }
        StateAction::SessionDefaultChatChanged(a) => {
            state.default_chat = a.default_chat.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionTitleChanged(a) => {
            state.title = a.title.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionIsReadChanged(a) => {
            state.status = with_status_flag(state.status, SessionStatus::IS_READ, a.is_read);
            ReduceOutcome::Applied
        }
        StateAction::SessionIsArchivedChanged(a) => {
            state.status =
                with_status_flag(state.status, SessionStatus::IS_ARCHIVED, a.is_archived);
            ReduceOutcome::Applied
        }
        StateAction::SessionActivityChanged(a) => {
            state.activity = a.activity.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionChangesetsChanged(a) => {
            state.changesets = a.changesets.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionConfigChanged(a) => {
            let Some(config) = state.config.as_mut() else {
                return ReduceOutcome::NoOp;
            };
            if a.replace == Some(true) {
                config.values.clear();
            }
            for (k, v) in &a.config {
                config.values.insert(k.clone(), v.clone());
            }
            ReduceOutcome::Applied
        }
        StateAction::SessionMetaChanged(a) => {
            state.meta = a.meta.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionServerToolsChanged(a) => {
            state.server_tools = a.tools.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionActiveClientSet(a) => {
            if let Some(slot) = state
                .active_clients
                .iter_mut()
                .find(|c| c.client_id == a.active_client.client_id)
            {
                *slot = a.active_client.clone();
                return ReduceOutcome::Applied;
            }
            state.active_clients.push(a.active_client.clone());
            ReduceOutcome::Applied
        }
        StateAction::SessionActiveClientRemoved(a) => {
            match state
                .active_clients
                .iter()
                .position(|c| c.client_id == a.client_id)
            {
                Some(i) => {
                    state.active_clients.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::SessionWorkingDirectorySet(a) => {
            if state.working_directories.contains(&a.directory) {
                return ReduceOutcome::NoOp;
            }
            state.working_directories.push(a.directory.clone());
            ReduceOutcome::Applied
        }
        StateAction::SessionWorkingDirectoryRemoved(a) => {
            match state
                .working_directories
                .iter()
                .position(|d| *d == a.directory)
            {
                Some(i) => {
                    state.working_directories.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::SessionWorkingDirectoryReplaced(a) => {
            let dirs = &mut state.working_directories;
            let Some(idx) = dirs.iter().position(|d| *d == a.directory) else {
                return ReduceOutcome::NoOp;
            };
            // The replacement already sits earlier: just drop the old entry.
            if dirs[..idx].contains(&a.replacement) {
                dirs.remove(idx);
                return ReduceOutcome::Applied;
            }
            let updated = dirs
                .iter()
                .enumerate()
                .filter_map(|(i, d)| {
                    if i == idx {
                        Some(a.replacement.clone())
                    } else if *d != a.replacement {
                        Some(d.clone())
                    } else {
                        None
                    }
                })
                .collect();
            *dirs = updated;
            ReduceOutcome::Applied
        }
        StateAction::SessionInputNeededSet(a) => {
            let Some(id) = session_input_request_id(&a.request) else {
                return ReduceOutcome::NoOp;
            };
            if let Some(slot) = state
                .input_needed
                .iter_mut()
                .find(|r| session_input_request_id(r) == Some(id))
            {
                *slot = a.request.clone();
            } else {
                state.input_needed.push(a.request.clone());
            }
            state.status = with_input_needed_status(state.status, &state.input_needed);
            ReduceOutcome::Applied
        }
        StateAction::SessionInputNeededRemoved(a) => {
            let Some(i) = state
                .input_needed
                .iter()
                .position(|r| session_input_request_id(r) == Some(a.id.as_str()))
            else {
                return ReduceOutcome::NoOp;
            };
            state.input_needed.remove(i);
            state.status = with_input_needed_status(state.status, &state.input_needed);
            ReduceOutcome::Applied
        }
        StateAction::SessionCustomizationsChanged(a) => {
            state.customizations = a.customizations.clone();
            ReduceOutcome::Applied
        }
        StateAction::SessionCustomizationToggled(a) => {
            if apply_toggle(&mut state.customizations, &a.id, &a.enablement) {
                ReduceOutcome::Applied
            } else {
                ReduceOutcome::NoOp
            }
        }
        StateAction::SessionCustomizationUpdated(a) => {
            let Some(action_id) = customization_id(&a.customization) else {
                return ReduceOutcome::NoOp;
            };
            let list = &mut state.customizations;
            match list
                .iter_mut()
                .find(|c| customization_id(c) == Some(action_id))
            {
                Some(slot) => *slot = a.customization.clone(),
                None => list.push(a.customization.clone()),
            }
            ReduceOutcome::Applied
        }
        StateAction::SessionCustomizationRemoved(a) => {
            let list = &mut state.customizations;
            if let Some(i) = list
                .iter()
                .position(|c| customization_id(c) == Some(a.id.as_str()))
            {
                list.remove(i);
                return ReduceOutcome::Applied;
            }
            for c in list.iter_mut() {
                let Some(children) = container_children(c) else {
                    continue;
                };
                if let Some(j) = children
                    .iter()
                    .position(|child| child_customization_id(child) == Some(a.id.as_str()))
                {
                    children.remove(j);
                    return ReduceOutcome::Applied;
                }
            }
            ReduceOutcome::NoOp
        }
        StateAction::SessionMcpServerStateChanged(a) => {
            update_mcp_server_customization_state(state, &a.id, a.state.clone(), a.channel.clone())
        }
        StateAction::SessionMcpServerStartRequested(a) => update_mcp_server_customization_state(
            state,
            &a.id,
            McpServerState::Starting(McpServerStartingState {
                kind: McpServerStatus::Starting,
                ..Default::default()
            }),
            None,
        ),
        StateAction::SessionMcpServerBackgroundRequested(a) => {
            let Some(mcp) = find_mcp_server_customization(state, &a.id) else {
                return ReduceOutcome::NoOp;
            };
            match &mut mcp.state {
                McpServerState::Starting(starting) if starting.blocking == Some(true) => {
                    starting.blocking = Some(false);
                    ReduceOutcome::Applied
                }
                _ => ReduceOutcome::NoOp,
            }
        }
        StateAction::SessionMcpServerStopRequested(a) => update_mcp_server_customization_state(
            state,
            &a.id,
            McpServerState::Stopped(McpServerStoppedState {
                kind: McpServerStatus::Stopped,
                ..Default::default()
            }),
            None,
        ),
        _ => ReduceOutcome::OutOfScope,
    }
}
