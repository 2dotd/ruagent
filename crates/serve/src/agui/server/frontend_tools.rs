//! Server-side frontend-tool handling from Go `pkg/agui/frontend_tools.go`.
//!
//! The record-only primitives live in `agui::frontend_tools`; this module
//! matches client tool results, persists them, checks offered tool names and
//! supplies the data needed to reserve wire IDs for a run.

// The core currently calls name checking; matching, persistence and wire-ID
// hooks are compiled for the next resolve-session integration step.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use axum::http::StatusCode;
use ruagent_core::chat::{MessagePart, MessagePartType};
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::{Session, SharedSession};
use ruagent_runtime::team::Team;

use crate::agui::content::{Attachments, ContentPart};
use crate::agui::frontend_tools::{
    frontend_result, legacy_wire_ids, pending_frontend_calls, records_calls, stored_calls, Answers,
    CallRecord, CALLS_ATTRIBUTE, UNANSWERED_TOOL_RESULT,
};
use crate::agui::input::ToolMessage;
use crate::agui::state::STATE_TOOL_NAMES;
use crate::agui::translator::SaveCalls;

impl ToolResultMessage for ToolMessage {
    fn tool_call_id(&self) -> &str {
        &self.tool_call_id
    }

    fn input_index(&self) -> usize {
        self.index
    }

    fn parts(&self) -> &[ContentPart] {
        &self.parts
    }

    fn is_error(&self) -> bool {
        self.is_error
    }

    fn error_text(&self) -> &str {
        &self.error_text
    }
}

/// The text used when a successful frontend tool result has no content.
const EMPTY_TOOL_RESULT: &str = "(no output)";

/// The part of Go `toolMessage` consumed by `matchToolResults`.
///
/// Keeping this as a trait lets input decoding own its concrete message type
/// while preserving the Go boundary: matching never reads the rest of the
/// request.
pub trait ToolResultMessage {
    fn tool_call_id(&self) -> &str;
    fn input_index(&self) -> usize;
    fn parts(&self) -> &[ContentPart];
    fn is_error(&self) -> bool;
    fn error_text(&self) -> &str;
}

/// Go `matchToolResults`: maps input tool messages to frontend calls pending
/// on the thread. It does not mutate the session.
pub fn match_tool_results<M: ToolResultMessage>(
    sess: &Session,
    results: &[M],
) -> Result<Answers, String> {
    let (pending, done, stored) = pending_frontend_calls(sess);
    // No frontend call can be pending on a thread from a pre-record server.
    let legacy = !records_calls(sess);
    let by_wire: HashMap<String, CallRecord> = stored_calls(sess)
        .into_iter()
        .map(|record| (record.wire.clone(), record))
        .collect();
    let pending_wires: HashSet<&str> = pending.iter().map(|call| call.wire.as_str()).collect();

    let mut given: HashMap<&str, &M> = HashMap::new();
    for message in results {
        let wire = message.tool_call_id();
        let record = by_wire.get(wire);
        let is_pending = record.is_some() && pending_wires.contains(wire);
        if is_pending {
            // Input decoding rejects duplicates. Keeping the latest here
            // matches assigning into Go's map if a caller bypasses it.
            given.insert(wire, message);
            continue;
        }
        let already_stored = match record {
            Some(record) => !record.frontend || stored.contains(&record.id),
            None => legacy || stored.contains(wire),
        };
        if already_stored {
            continue;
        }
        if record.is_none() {
            return Err(format!(
                "messages: tool call {wire:?} is unknown on this thread"
            ));
        }
        return Err(format!("messages: tool call {wire:?} is not pending"));
    }

    let mut out = Answers {
        given: given.len(),
        history: !results.is_empty() && given.is_empty(),
        ..Answers::default()
    };
    let mut client_results = Vec::new();
    for call in pending {
        let Some(message) = given.get(call.wire.as_str()) else {
            out.unanswered.push(call.clone());
            out.results.push(frontend_result(
                &call.agent,
                &call.id,
                UNANSWERED_TOOL_RESULT,
                true,
            ));
            continue;
        };
        out.answered.push(call.wire.clone());
        let (content, multi, warnings) = materialize(*message);
        out.warnings.extend(warnings);
        let mut result = frontend_result(&call.agent, &call.id, &content, message.is_error());
        result.message.multi_content = multi;
        client_results.push(result);
    }
    // Client answers come last, so a failed store always leaves one pending
    // for a retry, exactly as in Go.
    out.results.extend(client_results);
    for call in done {
        if !results
            .iter()
            .any(|message| message.tool_call_id() == call.wire)
        {
            out.restream.push(call);
        }
    }
    Ok(out)
}

/// Go `toolMessage.materialize`.
fn materialize<M: ToolResultMessage>(message: &M) -> (String, Vec<MessagePart>, Vec<String>) {
    let mut attachments = Attachments::default();
    let mut text = attachments.add(message.input_index(), message.parts());
    if message.is_error() {
        let suffix = format!("Error: {}", message.error_text());
        text = match text.trim() {
            "" => suffix,
            _ => format!("{}\n\n{suffix}", text.trim()),
        };
    }
    if !attachments.used {
        if text.trim().is_empty() {
            text = EMPTY_TOOL_RESULT.into();
        }
        return (text, Vec::new(), attachments.warnings);
    }

    // Tool multi-content always starts with the complete text, then the
    // documents. `Attachments` interleaves text notes for user prompts.
    let mut multi = vec![MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.clone(),
        image_url: None,
        file: None,
        document: None,
    }];
    multi.extend(
        attachments
            .parts
            .into_iter()
            .filter(|part| part.kind == Some(MessagePartType::Document)),
    );
    (text, multi, attachments.warnings)
}

/// Wire IDs already used by the stored thread and the client history. Go
/// `trackCalls` inserts these into the translator before a run starts.
pub fn reserved_wire_ids(sess: &Session, client_ids: &[String]) -> HashSet<String> {
    stored_calls(sess)
        .into_iter()
        .map(|record| record.wire)
        .chain(legacy_wire_ids(sess))
        .chain(client_ids.iter().cloned())
        .collect()
}

/// Installs the frontend tools decoded for this run. Runtime session forks
/// deliberately drop `client_tools`, so sub-agents never receive them.
pub fn install_frontend_tools(sess: &SharedSession, tools: &[Tool]) {
    sess.write().unwrap().client_tools = tools.to_vec();
}

/// Matches and durably stores the frontend results of one request before the
/// run starts. Validation changes nothing; a write failure leaves the first
/// unwritten result and every later result pending for a retry.
pub async fn match_and_store_results(
    store: &dyn Store,
    sess: &SharedSession,
    thread_id: &str,
    results: &[ToolMessage],
) -> Result<Answers, String> {
    let answers = {
        let session = sess.read().unwrap();
        match_tool_results(&session, results)?
    };
    store_answers(store, sess, thread_id, &answers).await?;
    Ok(answers)
}

/// Applies Go `callSaver`'s merge to the in-memory session and returns the
/// snapshot that must be written to the store. A resumed run may submit its
/// paused calls again, so records with the same wire ID are replaced.
pub fn record_calls(sess: &mut Session, records: Vec<CallRecord>) -> Result<Session, String> {
    let replaced: HashSet<&str> = records.iter().map(|record| record.wire.as_str()).collect();
    let mut kept = stored_calls(sess);
    kept.retain(|record| !replaced.contains(record.wire.as_str()));
    kept.extend(records);
    let raw = serde_json::to_string(&kept).map_err(|error| error.to_string())?;
    sess.set_attribute(CALLS_ATTRIBUTE, raw);
    Ok(sess.clone())
}

/// Go `callSaver`, split at the translator's synchronous callback boundary:
/// merge the records into the live session, then persist that exact snapshot.
pub async fn save_call_records(
    store: &dyn Store,
    sess: &SharedSession,
    records: Vec<CallRecord>,
) -> Result<(), String> {
    let snapshot = {
        let mut session = sess.write().unwrap();
        record_calls(&mut session, records)?
    };
    store
        .update_session(&snapshot)
        .await
        .map_err(|error| error.to_string())
}

/// Go `callSaver`: a translator callback that updates the live session and
/// durably writes the same snapshot before the terminal event is built.
/// Rust stores are async while the translated callback is synchronous, so
/// persistence runs on a short-lived runtime on another thread; this avoids
/// nesting or blocking the request's Tokio executor.
pub fn call_saver(store: Arc<dyn Store>, sess: SharedSession) -> SaveCalls {
    Arc::new(move |records| {
        let snapshot = {
            let mut session = sess.write().unwrap();
            record_calls(&mut session, records)?
        };
        let store = Arc::clone(&store);
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime
                .block_on(store.update_session(&snapshot))
                .map_err(|error| error.to_string())
        })
        .join()
        .map_err(|_| "failed to store the tool calls: persistence thread panicked".to_string())?
    })
}

/// Go `storeAnswers`: stores tool results in order, then appends each one to
/// the live session. A failed write leaves that result and every later result
/// absent, making the request retryable.
pub async fn store_answers(
    store: &dyn Store,
    sess: &SharedSession,
    thread_id: &str,
    answers: &Answers,
) -> Result<(), String> {
    for call in &answers.unanswered {
        tracing::warn!(
            thread_id,
            tool_call_id = %call.wire,
            tool = %call.name,
            "AG-UI frontend tool call left unanswered"
        );
    }
    let session_id = sess.read().unwrap().id.clone();
    for message in &answers.results {
        if let Err(error) = store.add_message(&session_id, message).await {
            tracing::error!(thread_id, error = %error, "Failed to store AG-UI tool result");
            return Err("failed to store the tool results".into());
        }
        sess.write().unwrap().add_message(message.clone());
    }
    Ok(())
}

/// A frontend-tool or reserved-state-tool name conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolNameError {
    pub status: StatusCode,
    pub message: String,
}

impl ToolNameError {
    fn bad_request(message: String) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message,
        }
    }

    fn internal(message: String) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message,
        }
    }
}

/// Go `checkToolNames`: rejects frontend tools colliding with any agent that
/// may own the thread, and reserves the state tool names when enabled.
pub async fn check_tool_names(
    ctx: &Context,
    team: &Team,
    entry_agent: &str,
    frontend: &[Tool],
    shared_state: bool,
) -> Result<(), ToolNameError> {
    if frontend.is_empty() && !shared_state {
        return Ok(());
    }
    let taken = session_tool_names(ctx, team, entry_agent).await?;
    if shared_state {
        for name in STATE_TOOL_NAMES {
            if let Some(owner) = taken.get(name) {
                tracing::error!(
                    agent = owner,
                    tool = name,
                    "An agent tool takes the name of a shared state tool"
                );
                return Err(ToolNameError::internal(format!(
                    "agent {owner:?} has a tool named {name:?}, which --shared-state reserves: rename or remove it"
                )));
            }
        }
    }
    for (index, tool) in frontend.iter().enumerate() {
        if shared_state && STATE_TOOL_NAMES.contains(&tool.name.as_str()) {
            return Err(ToolNameError::bad_request(format!(
                "tools[{index}]: name {:?} is reserved for the shared state",
                tool.name
            )));
        }
        if let Some(owner) = taken.get(&tool.name) {
            return Err(ToolNameError::bad_request(format!(
                "tools[{index}]: name {:?} is a tool of agent {owner:?}",
                tool.name
            )));
        }
    }
    Ok(())
}

/// Go `sessionToolNames`: names tools of the entry agent and every agent to
/// which that agent can route or hand off the thread.
async fn session_tool_names(
    ctx: &Context,
    team: &Team,
    entry_agent: &str,
) -> Result<HashMap<String, String>, ToolNameError> {
    let entry = team
        .agent_or_default(entry_agent)
        .map_err(|error| ToolNameError::internal(error.to_string()))?;
    let mut taken = HashMap::new();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::from([entry]);
    while let Some(agent) = queue.pop_front() {
        let ptr = Arc::as_ptr(&agent) as usize;
        if !seen.insert(ptr) {
            continue;
        }
        let list = agent.tools(ctx).await.map_err(|error| {
            tracing::error!(agent = agent.name(), error = %error, "Failed to list agent tools");
            ToolNameError::internal("failed to list the tools of the agent".into())
        })?;
        for tool in list {
            taken
                .entry(tool.name)
                .or_insert_with(|| agent.name().to_string());
        }
        queue.extend(route_targets(team, &agent));
    }
    Ok(taken)
}

/// Go `routeTargets`.
fn route_targets(team: &Team, agent: &Arc<Agent>) -> Vec<Arc<Agent>> {
    let mut targets = agent.handoffs();
    if let Some(forced) = agent.force_handoff() {
        targets.push(forced);
    }
    let routing = agent.routing();
    for name in routing
        .allowed_agents
        .iter()
        .chain(std::iter::once(&routing.default_agent))
    {
        if name.is_empty() {
            continue;
        }
        if let Ok(target) = team.agent(name) {
            targets.push(target);
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use pretty_assertions::assert_eq;
    use ruagent_core::chat::{Message as ChatMessage, MessageRole};
    use ruagent_core::tools::{FunctionCall, ToolCall};
    use ruagent_runtime::agent::{Agent, Routing};
    use ruagent_runtime::session::store::InMemorySessionStore;
    use ruagent_runtime::session::Message as SessionMessage;

    use super::*;
    use crate::agui::frontend_tools::{frontend_result, mark_recorded};

    #[derive(Clone)]
    struct ResultMessage {
        call: String,
        index: usize,
        parts: Vec<ContentPart>,
        error: bool,
        error_text: String,
    }

    impl ToolResultMessage for ResultMessage {
        fn tool_call_id(&self) -> &str {
            &self.call
        }
        fn input_index(&self) -> usize {
            self.index
        }
        fn parts(&self) -> &[ContentPart] {
            &self.parts
        }
        fn is_error(&self) -> bool {
            self.error
        }
        fn error_text(&self) -> &str {
            &self.error_text
        }
    }

    fn text_result(call: &str, text: &str) -> ResultMessage {
        ResultMessage {
            call: call.into(),
            index: 0,
            parts: vec![ContentPart {
                kind: "text".into(),
                text: text.into(),
                ..Default::default()
            }],
            error: false,
            error_text: String::new(),
        }
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: "{}".into(),
            },
            provider_id: String::new(),
        }
    }

    fn pending_session() -> Session {
        let mut sess = Session::new();
        mark_recorded(&mut sess);
        let records = vec![
            CallRecord {
                wire: "w1".into(),
                agent: "root".into(),
                id: "c1".into(),
                frontend: true,
            },
            CallRecord {
                wire: "w2".into(),
                agent: "root".into(),
                id: "c2".into(),
                frontend: true,
            },
        ];
        sess.set_attribute(CALLS_ATTRIBUTE, serde_json::to_string(&records).unwrap());
        sess.add_message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: vec![call("c1", "pick"), call("c2", "choose")],
                ..Default::default()
            },
        ));
        sess
    }

    // Go TestFrontendTools_TwoCallsInOneTurn: answers may arrive in another
    // order, but matching stores them in call order.
    #[test]
    fn match_results_keeps_call_order() {
        let sess = pending_session();
        let answers =
            match_tool_results(&sess, &[text_result("w2", "two"), text_result("w1", "one")])
                .unwrap();
        assert_eq!(answers.given, 2);
        assert_eq!(answers.answered, vec!["w1", "w2"]);
        assert_eq!(answers.results.len(), 2);
        assert_eq!(answers.results[0].message.tool_call_id, "c1");
        assert_eq!(answers.results[0].message.content, "one");
        assert_eq!(answers.results[1].message.tool_call_id, "c2");
        assert_eq!(answers.results[1].message.content, "two");
    }

    // Go TestFrontendTools_UnansweredCallGetsAnError.
    #[test]
    fn unanswered_calls_precede_client_results() {
        let sess = pending_session();
        let answers = match_tool_results(&sess, &[text_result("w2", "two")]).unwrap();
        assert_eq!(answers.unanswered.len(), 1);
        assert_eq!(answers.results.len(), 2);
        assert_eq!(answers.results[0].message.tool_call_id, "c1");
        assert!(answers.results[0].message.is_error);
        assert_eq!(answers.results[0].message.content, UNANSWERED_TOOL_RESULT);
        assert_eq!(answers.results[1].message.tool_call_id, "c2");
    }

    // Go TestFrontendTools_ErrorResult.
    #[test]
    fn error_result_materializes_the_error_text() {
        let sess = pending_session();
        let message = ResultMessage {
            call: "w1".into(),
            index: 3,
            parts: Vec::new(),
            error: true,
            error_text: "the user closed the picker".into(),
        };
        let answers = match_tool_results(&sess, &[message]).unwrap();
        let result = answers
            .results
            .iter()
            .find(|result| result.message.tool_call_id == "c1")
            .unwrap();
        assert_eq!(result.message.content, "Error: the user closed the picker");
        assert!(result.message.is_error);
    }

    #[test]
    fn empty_successful_result_uses_the_runtime_placeholder() {
        let sess = pending_session();
        let message = ResultMessage {
            call: "w1".into(),
            index: 3,
            parts: Vec::new(),
            error: false,
            error_text: String::new(),
        };
        let answers = match_tool_results(&sess, &[message]).unwrap();
        let result = answers
            .results
            .iter()
            .find(|result| result.message.tool_call_id == "c1")
            .unwrap();
        assert_eq!(result.message.content, EMPTY_TOOL_RESULT);
        assert!(!result.message.is_error);
    }

    // Go TestFrontendTools_RejectsInvalidAnswers: unknown and non-pending
    // wire IDs are distinct errors, while a stored result is history.
    #[test]
    fn invalid_and_historical_results_are_classified() {
        let mut sess = pending_session();
        let error = match_tool_results(&sess, &[text_result("missing", "x")]).unwrap_err();
        assert_eq!(
            error,
            "messages: tool call \"missing\" is unknown on this thread"
        );

        let mut records = stored_calls(&sess);
        records.push(CallRecord {
            wire: "old".into(),
            agent: "root".into(),
            id: "old-runtime".into(),
            frontend: true,
        });
        sess.set_attribute(CALLS_ATTRIBUTE, serde_json::to_string(&records).unwrap());
        let error = match_tool_results(&sess, &[text_result("old", "x")]).unwrap_err();
        assert_eq!(error, "messages: tool call \"old\" is not pending");

        sess.add_message(frontend_result("root", "old-runtime", "stored", false));
        let answers = match_tool_results(&sess, &[text_result("old", "stored")]).unwrap();
        assert!(answers.history);
    }

    // Go TestFrontendTools_LegacyThreadWithUnstoredResults: old threads treat
    // input results as history even without call records.
    #[test]
    fn legacy_unknown_result_is_history() {
        let sess = Session::new();
        let answers = match_tool_results(&sess, &[text_result("c1", "done")]).unwrap();
        assert!(answers.history);
        assert_eq!(answers.given, 0);
    }

    #[test]
    fn record_calls_replaces_resumed_wire_ids() {
        let mut sess = pending_session();
        let snapshot = record_calls(
            &mut sess,
            vec![CallRecord {
                wire: "w1".into(),
                agent: "root".into(),
                id: "c9".into(),
                frontend: false,
            }],
        )
        .unwrap();
        let records = stored_calls(&snapshot);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].wire, "w2");
        assert_eq!(records[1].id, "c9");
    }

    #[tokio::test]
    async fn store_answers_persists_before_appending() {
        let store = InMemorySessionStore::new();
        let sess = Arc::new(RwLock::new(Session::new()));
        let initial = sess.read().unwrap().clone();
        store.add_session(&initial).await.unwrap();
        let answers = Answers {
            results: vec![frontend_result("root", "c1", "done", false)],
            ..Answers::default()
        };
        store_answers(&store, &sess, "thread-1", &answers)
            .await
            .unwrap();
        assert_eq!(sess.read().unwrap().get_all_messages().len(), 1);
        let session_id = sess.read().unwrap().id.clone();
        let stored = store.get_session(&session_id).await.unwrap();
        assert_eq!(stored.get_all_messages().len(), 1);
    }

    #[tokio::test]
    async fn store_answers_failure_keeps_the_live_session_unchanged() {
        let store = InMemorySessionStore::new();
        let sess = Arc::new(RwLock::new(Session::new()));
        let answers = Answers {
            results: vec![frontend_result("root", "c1", "done", false)],
            ..Answers::default()
        };
        let error = store_answers(&store, &sess, "thread-1", &answers)
            .await
            .unwrap_err();
        assert_eq!(error, "failed to store the tool results");
        assert!(sess.read().unwrap().get_all_messages().is_empty());
    }

    #[tokio::test]
    async fn match_and_store_results_is_the_request_boundary() {
        let store = InMemorySessionStore::new();
        let sess = Arc::new(RwLock::new(pending_session()));
        let initial = sess.read().unwrap().clone();
        store.add_session(&initial).await.unwrap();
        let message = ToolMessage {
            tool_call_id: "w1".into(),
            index: 4,
            parts: vec![ContentPart {
                kind: "text".into(),
                text: "picked".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let answers = match_and_store_results(&store, &sess, "thread-1", &[message])
            .await
            .unwrap();
        assert_eq!(answers.given, 1);
        assert_eq!(answers.answered, ["w1"]);
        assert_eq!(answers.unanswered[0].wire, "w2");
        let session_id = sess.read().unwrap().id.clone();
        let stored = store.get_session(&session_id).await.unwrap();
        assert_eq!(stored.get_all_messages().len(), 3);
    }

    #[tokio::test]
    async fn call_records_are_persisted_with_the_live_session() {
        let store = InMemorySessionStore::new();
        let sess = Arc::new(RwLock::new(pending_session()));
        let initial = sess.read().unwrap().clone();
        store.add_session(&initial).await.unwrap();
        save_call_records(
            &store,
            &sess,
            vec![CallRecord {
                wire: "w1".into(),
                agent: "root".into(),
                id: "replacement".into(),
                frontend: false,
            }],
        )
        .await
        .unwrap();

        let session_id = sess.read().unwrap().id.clone();
        let stored = store.get_session(&session_id).await.unwrap();
        let records = stored_calls(&stored);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].wire, "w2");
        assert_eq!(records[1].id, "replacement");
    }

    #[tokio::test]
    async fn translator_call_saver_is_durable_before_returning() {
        let store = Arc::new(InMemorySessionStore::new());
        let sess = Arc::new(RwLock::new(pending_session()));
        let initial = sess.read().unwrap().clone();
        store.add_session(&initial).await.unwrap();
        let saver = call_saver(store.clone(), Arc::clone(&sess));
        saver(vec![CallRecord {
            wire: "w3".into(),
            agent: "root".into(),
            id: "c3".into(),
            frontend: true,
        }])
        .unwrap();

        let session_id = sess.read().unwrap().id.clone();
        let stored = store.get_session(&session_id).await.unwrap();
        assert!(stored_calls(&stored)
            .iter()
            .any(|record| record.wire == "w3"));
    }

    #[test]
    fn frontend_result_materializes_document_parts() {
        let sess = pending_session();
        let message = ResultMessage {
            call: "w1".into(),
            index: 5,
            parts: vec![ContentPart {
                kind: "document".into(),
                mime_type: "text/plain".into(),
                data: b"hello document".to_vec(),
                ..Default::default()
            }],
            error: false,
            error_text: String::new(),
        };
        let answers = match_tool_results(&sess, &[message]).unwrap();
        let result = answers
            .results
            .iter()
            .find(|result| result.message.tool_call_id == "c1")
            .unwrap();
        assert_eq!(result.message.multi_content.len(), 2);
        assert_eq!(
            result.message.multi_content[0].kind,
            Some(MessagePartType::Text)
        );
        assert_eq!(
            result.message.multi_content[1].kind,
            Some(MessagePartType::Document)
        );
    }

    fn named_tool(name: &str) -> Tool {
        Tool {
            name: name.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn tool_name_checks_entry_handoffs_routing_and_state_names() {
        let routed = Agent::new("routed", "");
        let handed = Agent::builder("handed", "")
            .with_tools([named_tool("handoff_tool")])
            .build();
        let root = Agent::builder("root", "")
            .with_tools([named_tool("root_tool")])
            .with_handoffs([handed.clone()])
            .with_routing(Routing {
                allowed_agents: vec!["routed".into()],
                default_agent: String::new(),
            })
            .build();
        let team = Team::new(vec![root, handed, routed]);
        let ctx = Context::background();

        let error = check_tool_names(&ctx, &team, "root", &[named_tool("handoff_tool")], false)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.message,
            "tools[0]: name \"handoff_tool\" is a tool of agent \"handed\""
        );

        let error = check_tool_names(
            &ctx,
            &team,
            "root",
            &[named_tool("update_shared_state")],
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.message.contains("is reserved for the shared state"));
    }

    #[test]
    fn reserved_ids_cover_records_legacy_history_and_client_history() {
        let mut sess = pending_session();
        sess.add_message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: vec![call("legacy", "lookup")],
                ..Default::default()
            },
        ));
        let ids = reserved_wire_ids(&sess, &["client".into()]);
        for id in ["w1", "w2", "c1", "c2", "legacy", "client"] {
            assert!(ids.contains(id), "missing {id}: {ids:?}");
        }
    }

    #[test]
    fn frontend_tools_are_installed_only_on_the_thread_session() {
        let sess = Arc::new(RwLock::new(Session::new()));
        install_frontend_tools(&sess, &[named_tool("pick_date")]);
        assert_eq!(sess.read().unwrap().client_tools[0].name, "pick_date");

        let fork = ruagent_runtime::session::branch::fork_session(&sess.read().unwrap(), 0)
            .expect("fork session");
        assert!(
            fork.client_tools.is_empty(),
            "sub-sessions get no frontend tools"
        );
    }
}
