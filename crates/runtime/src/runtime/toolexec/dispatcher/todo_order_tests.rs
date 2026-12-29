//! Port of docker-agent `pkg/runtime/toolexec/todo_order_test.go`.

use std::any::Any;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::tools::todo::{ConversationLists, List, ListUpdate, Todo};
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::{Context, Result};
use tokio::sync::Notify;

use super::harness::*;
use crate::agent::Agent;
use crate::runtime::hooks::{self, HookDispatcher};
use crate::runtime::toolexec::{Dispatcher, Emitter, ResumeChannel};
use crate::session::{self, SharedSession};

/// Go `memoryTodoLists`.
#[derive(Default)]
struct MemoryTodoLists {
    list: StdMutex<List>,
}

#[async_trait]
impl ConversationLists for MemoryTodoLists {
    async fn update_todo_list(
        &self,
        _: &Context,
        _: &(dyn Any + Send + Sync),
        update: ListUpdate<'_>,
    ) -> Result<List> {
        let mut l = self.list.lock().unwrap();
        let next = update(l.clone())?;
        *l = next.clone();
        Ok(next)
    }
    async fn read_todo_list(&self, _: &Context, _: &(dyn Any + Send + Sync)) -> Result<List> {
        Ok(self.list.lock().unwrap().clone())
    }
}

/// Go `slowTransform`: holds back the transform of one call's result until
/// another call's result is recorded, or a while has passed.
struct SlowTransform {
    inner: Arc<StubHookDispatcher>,
    slow: &'static str,
    recorded: Arc<Notify>,
}

#[async_trait]
impl HookDispatcher for SlowTransform {
    async fn dispatch(
        &self,
        ctx: &Context,
        a: &Agent,
        event: &str,
        input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        if event == hooks::EVENT_TOOL_RESPONSE_TRANSFORM && input.tool_use_id == self.slow {
            let _ =
                tokio::time::timeout(Duration::from_millis(200), self.recorded.notified()).await;
        }
        self.inner.dispatch(ctx, a, event, input).await
    }
}

/// Go `recordWatcher`: signals once `call_id`'s result is recorded.
struct RecordWatcher {
    inner: Arc<CaptureEmitter>,
    call_id: &'static str,
    seen: Arc<Notify>,
}

#[async_trait]
impl Emitter for RecordWatcher {
    fn emit(&self, e: crate::runtime::event::Event) {
        self.inner.emit(e);
    }
    async fn add_message(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        msg: session::Message,
        agent: &str,
    ) {
        let is_watched = msg.message.tool_call_id == self.call_id;
        self.inner.add_message(ctx, sess, msg, agent).await;
        if is_watched {
            // notify_one stores a permit, so a waiter arriving later still
            // sees it (Go closes a channel).
            self.seen.notify_one();
        }
    }
}

/// `add_todo`: the second call waits until the first has changed the list.
struct AddTodo {
    first_changed: Arc<Notify>,
}

#[async_trait]
impl ToolHandler for AddTodo {
    async fn call(
        &self,
        ctx: &Context,
        tc: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        if tc.id == "second" {
            self.first_changed.notified().await;
        }
        let lists = rt.todo_lists().expect("todo lists offered");
        let list = lists
            .update_todo_list(
                ctx,
                &(),
                Box::new(|mut list: List| {
                    list.last_id += 1;
                    list.todos.push(Todo {
                        id: format!("todo_{}", list.last_id),
                        status: "pending".into(),
                        ..Default::default()
                    });
                    Ok(list)
                }),
            )
            .await;
        if tc.id == "first" {
            self.first_changed.notify_one();
        }
        let list = list?;
        Ok(ToolCallResult {
            output: tc.id.clone(),
            meta: Some(serde_json::to_value(&list.todos).unwrap()),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn test_dispatcher_records_todo_results_in_list_order() {
    let seen = Arc::new(Notify::new());
    let emitter = Arc::new(RecordWatcher {
        inner: CaptureEmitter::new(),
        call_id: "second",
        seen: seen.clone(),
    });
    let tool = Tool {
        name: "add_todo".into(),
        handler: Some(Arc::new(AddTodo {
            first_changed: Arc::new(Notify::new()),
        })),
        ..Default::default()
    };
    let d = Dispatcher {
        todo_lists: Some(Arc::new(MemoryTodoLists::default())),
        ..new_dispatcher_with_emitter(
            Some(Arc::new(SlowTransform {
                inner: StubHookDispatcher::new(),
                slow: "first",
                recorded: seen,
            })),
            Arc::new(ResumeChannel::default()),
            emitter.clone(),
        )
    };
    let sess: SharedSession = Arc::new(std::sync::RwLock::new(session::Session::new()));
    sess.write().unwrap().tools_approved = true;

    let calls = [
        ToolCall::function("first", "add_todo", "{}"),
        ToolCall::function("second", "add_todo", "{}"),
    ];
    d.process(&Context::background(), &sess, &calls, &[tool])
        .await;

    let messages = emitter.inner.messages();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0].message.tool_call_id, "first",
        "a call that changed the list later records its result later"
    );
    let last: Vec<Todo> =
        serde_json::from_value(messages[1].message.tool_result_meta.clone().unwrap()).unwrap();
    assert_eq!(
        last.len(),
        2,
        "the last todo result recorded is the newest list"
    );
}
