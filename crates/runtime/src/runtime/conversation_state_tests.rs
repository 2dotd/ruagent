//! Important-path tests for the per-batch conversation state wiring
//! (Go tool_dispatch.go `processToolCalls`): todo lists and think
//! scratchpads are kept by the session store, and tool handlers can recall.
//! Go covers these in runtime/todo_test.go, think_test.go and the scheduler
//! runnable test; these pin the end-to-end path through the run loop.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{Capability, ToolCall, ToolCallResult, ToolSet};
use ruagent_core::{Context, Result};
use ruagent_tools::builtin::think::ThinkToolSet;
use ruagent_tools::builtin::todo::TodoToolSet;

use crate::agent::Agent;
use crate::runtime::{LocalRuntime, Runtime};
use crate::session::store::{InMemorySessionStore, Store};
use crate::session::todo_lists::TodoListKey;
use crate::session::{Session, SharedSession};
use crate::team::Team;
use crate::testutil::{FakeProvider, Script, StreamBuilder, tool_with_handler};

fn text(c: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_content(c)
            .add_stop_with_usage(3, 2),
    )
}

fn call(id: &str, name: &str, args: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_tool_call_name(id, name)
            .add_tool_call_arguments(id, args)
            .add_tool_call_stop_with_usage(3, 2),
    )
}

async fn run(rt: &LocalRuntime, sess: &SharedSession) {
    let mut rx = rt.run_stream(&Context::background(), sess.clone());
    while rx.recv().await.is_some() {}
}

fn tool_outputs(sess: &SharedSession) -> Vec<String> {
    sess.read()
        .unwrap()
        .get_all_messages()
        .into_iter()
        .filter(|m| m.message.role == ruagent_core::chat::MessageRole::Tool)
        .map(|m| m.message.content)
        .collect()
}

fn runtime(a: Arc<Agent>, store: Arc<dyn Store>) -> LocalRuntime {
    LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .with_session_store(store)
        .build()
        .unwrap()
}

/// A todo toolset that keeps its list with the conversation writes through
/// the session store, keyed by (session, agent, `cfg:N`), and the list
/// survives into the next run.
#[tokio::test]
async fn todo_lists_are_kept_by_the_session_store() {
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            call("c1", "create_todo", r#"{"description":"write the port"}"#),
            text("noted"),
            call("c2", "list_todos", "{}"),
            text("listed"),
        ],
    );
    let a = Agent::builder("root", "")
        .with_model(p)
        .with_tool_sets([TodoToolSet::new() as Arc<dyn ToolSet>])
        .build();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let rt = runtime(a, store.clone());
    let sess = Session::new().with_user_message("plan").shared();
    run(&rt, &sess).await;

    let id = sess.read().unwrap().id.clone();
    let key = TodoListKey {
        session_id: id.clone(),
        agent_name: "root".into(),
        toolset_key: "cfg:0".into(),
    };
    let list = store
        .todo_list_store()
        .unwrap()
        .read_todo_list(&Context::background(), &id, &key)
        .await
        .unwrap();
    assert_eq!(list.last_id, 1);
    assert_eq!(list.todos[0].description, "write the port");

    sess.write()
        .unwrap()
        .add_message(crate::session::Message::user("again"));
    run(&rt, &sess).await;
    let outputs = tool_outputs(&sess);
    assert!(
        outputs.last().unwrap().contains("write the port"),
        "{outputs:?}"
    );
}

/// The think scratchpad accumulates across turns of a stored conversation.
#[tokio::test]
async fn think_scratchpad_accumulates_across_turns() {
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            call("c1", "think", r#"{"thought":"first idea"}"#),
            call("c2", "think", r#"{"thought":"second idea"}"#),
            text("done"),
        ],
    );
    let a = Agent::builder("root", "")
        .with_model(p)
        .with_tool_sets([ThinkToolSet::new() as Arc<dyn ToolSet>])
        .build();
    let store: Arc<dyn Store> = Arc::new(InMemorySessionStore::new());
    let rt = runtime(a, store.clone());
    let sess = Session::new().with_user_message("think").shared();
    run(&rt, &sess).await;

    let outputs = tool_outputs(&sess);
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    assert_eq!(outputs[1], "Thoughts:\nfirst idea\nsecond idea");
}

/// Tool handlers see recall support and reach the runtime's recall path.
#[tokio::test]
async fn tool_handlers_can_recall() {
    let seen: Arc<Mutex<Vec<(bool, bool)>>> = Arc::default();
    let rec = seen.clone();
    struct Recaller(Arc<Mutex<Vec<(bool, bool)>>>);
    #[async_trait::async_trait]
    impl ruagent_core::tools::ToolHandler for Recaller {
        async fn call(
            &self,
            ctx: &Context,
            _: &ToolCall,
            rt: &dyn ruagent_core::tools::ToolRuntime,
        ) -> Result<ToolCallResult> {
            let supported = rt.supports(Capability::Recall);
            let delivered = rt.recall(ctx, "wake up").await.is_ok();
            self.0.lock().unwrap().push((supported, delivered));
            Ok(ToolCallResult::success("scheduled"))
        }
    }
    let tool = tool_with_handler("schedule", true, Arc::new(Recaller(rec)));
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![call("c1", "schedule", "{}"), text("ok"), text("woken")],
    );
    let a = Agent::builder("root", "")
        .with_model(p)
        .with_tools([tool])
        .build();
    let rt = runtime(a, Arc::new(InMemorySessionStore::new()));
    let sess = Session::new().with_user_message("go").shared();
    run(&rt, &sess).await;
    assert_eq!(*seen.lock().unwrap(), [(true, true)]);
}
