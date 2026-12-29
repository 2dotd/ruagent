use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ruagent_config::types::Command;
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::context::Context;
use ruagent_runtime::runtime::QueuedMessage as RuntimeQueuedMessage;
use ruagent_runtime::session::SharedSession;
use ruagent_tools::skills::Skill;

use crate::animation::Runtime as AnimationRuntime;
use crate::messages::{Attachment, SendMsg};

use super::super::app::{ChatApp, TitleUpdateError};
use super::super::chat::{cleanup, ChatPage, QueuedMessage};
use super::{new_test_chat_page, MockChatApp};

#[tokio::test]
async fn cleanup_cancels_paused_run_and_drains() {
    for is_retry in [false, true] {
        let (tx, rx) = tokio::sync::oneshot::channel::<Context>();
        let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
        let mut mock = MockChatApp::default();
        if is_retry {
            let tx_c = Arc::clone(&tx);
            mock.on_retry = Some(Box::new(move |ctx| {
                if let Some(s) = tx_c.lock().unwrap().take() {
                    let _ = s.send(ctx.clone());
                }
            }));
        } else {
            let tx_c = Arc::clone(&tx);
            mock.on_run = Some(Box::new(move |ctx, _| {
                if let Some(s) = tx_c.lock().unwrap().take() {
                    let _ = s.send(ctx.clone());
                }
            }));
        }

        let app: Arc<dyn ChatApp> = Arc::new(mock);
        let sess = app.session().unwrap();
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            super::new_session_state(&sess),
            vec![],
        );

        if is_retry {
            let _ = p.handle_retry();
        } else {
            let _ = p.process_message(SendMsg {
                content: "pause this run".to_string(),
                ..Default::default()
            });
        }
        let run_ctx = rx.await.unwrap();
        assert!(!run_ctx.is_cancelled());

        let _ = p.handle_send_msg(SendMsg {
            content: "must not start".to_string(),
            queue: true,
            ..Default::default()
        });
        assert_eq!(p.message_queue.len(), 1);

        cleanup(&mut p);
        cleanup(&mut p);

        assert!(run_ctx.is_cancelled());
        assert!(p.input_scope.ctx.is_cancelled());
        assert!(p.msg_cancel.is_none());
        assert_eq!(p.message_queue.len(), 1);
        assert_eq!(
            p.message_queue[0].content,
            QueuedMessage {
                content: "must not start".to_string(),
                order: 1,
                ..Default::default()
            }
            .content
        );
        assert!(!p.stream_cancelled);
    }
}

#[test]
fn cleanup_idle_and_repeated() {
    let mut p = new_test_chat_page();
    let page_ctx = p.page_ctx.clone();

    cleanup(&mut p);
    cleanup(&mut p);

    assert!(page_ctx.is_cancelled());
    assert!(p.msg_cancel.is_none());
}

/// Blocks the background launch at skill resolution (Go
/// `delayedForegroundRuntime.CurrentAgentSkillsToolset`) and records the
/// context the launch hands to `run` / `run_skill_fork`.
struct DelayedForegroundApp {
    inner: MockChatApp,
    fork: bool,
    resolving: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    launched: Mutex<Option<std::sync::mpsc::Sender<Context>>>,
}

impl DelayedForegroundApp {
    fn launch(&self, ctx: &Context) {
        if let Some(tx) = self.launched.lock().unwrap().take() {
            let _ = tx.send(ctx.clone());
        }
    }
}

impl ChatApp for DelayedForegroundApp {
    fn session(&self) -> Option<SharedSession> {
        self.inner.session()
    }
    fn is_read_only(&self) -> bool {
        self.inner.is_read_only()
    }
    fn should_exit_after_first_response(&self) -> bool {
        self.inner.should_exit_after_first_response()
    }
    fn begin_operation(&self, ctx: &Context) -> Context {
        self.inner.begin_operation(ctx)
    }
    fn run(&self, ctx: &Context, _message: &str, _attachments: &[Attachment]) {
        self.launch(ctx);
    }
    fn run_with_message(&self, ctx: &Context, msg: ChatMessage) {
        self.inner.run_with_message(ctx, msg)
    }
    fn retry(&self, ctx: &Context) {
        self.inner.retry(ctx)
    }
    fn compact_session(&self, ctx: &Context, additional_prompt: &str) {
        self.inner.compact_session(ctx, additional_prompt)
    }
    fn run_bang_command(&self, ctx: &Context, command: &str) -> String {
        self.inner.run_bang_command(ctx, command)
    }
    fn resolve_input(&self, ctx: &Context, content: &str) -> String {
        self.inner.resolve_input(ctx, content)
    }
    fn resolve_input_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
    ) -> String {
        self.inner.resolve_input_for_session(ctx, sess, content)
    }
    fn skill_command_fork(&self, _ctx: &Context, content: &str) -> Option<(String, String)> {
        if let Some(tx) = self.resolving.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.release.lock().unwrap().take() {
            let _ = rx.recv();
        }
        self.fork
            .then(|| (content.trim_start_matches('/').to_string(), String::new()))
    }
    fn run_skill_fork(
        &self,
        ctx: &Context,
        _skill_name: &str,
        _task: &str,
        _attachments: &[Attachment],
    ) {
        self.launch(ctx);
    }
    fn current_agent_commands(&self, ctx: &Context) -> HashMap<String, Command> {
        self.inner.current_agent_commands(ctx)
    }
    fn current_agent_skills(&self, ctx: &Context) -> Vec<Skill> {
        self.inner.current_agent_skills(ctx)
    }
    fn queue_steering_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<RuntimeQueuedMessage, String> {
        self.inner
            .queue_steering_message_for_session(ctx, sess, content, attachments)
    }
    fn queue_follow_up_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<RuntimeQueuedMessage, String> {
        self.inner
            .queue_follow_up_message_for_session(ctx, sess, content, attachments)
    }
    fn cancel_pending_message(
        &self,
        ctx: &Context,
        msg: &RuntimeQueuedMessage,
        follow_up: bool,
    ) -> bool {
        self.inner.cancel_pending_message(ctx, msg, follow_up)
    }
    fn update_session_title(&self, ctx: &Context, title: &str) -> Result<(), TitleUpdateError> {
        self.inner.update_session_title(ctx, title)
    }
}

/// DEVIATION: Go's `a.NewSession()` cancels the handle the launch passed to
/// `Run`/`RunSkillFork`; Rust apps receive the launch context itself, so the
/// test cancels the recorded launch context.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn process_message_captures_run_cancel() {
    for fork in [false, true] {
        let (tx_resolving, rx_resolving) = std::sync::mpsc::channel();
        let (tx_release, rx_release) = std::sync::mpsc::channel();
        let (tx_launched, rx_launched) = std::sync::mpsc::channel();
        let app: Arc<dyn ChatApp> = Arc::new(DelayedForegroundApp {
            inner: MockChatApp::default(),
            fork,
            resolving: Mutex::new(Some(tx_resolving)),
            release: Mutex::new(Some(rx_release)),
            launched: Mutex::new(Some(tx_launched)),
        });
        let sess = app.session().unwrap();
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            super::new_session_state(&sess),
            vec![],
        );
        let _ = p.process_message(SendMsg {
            content: "/work".to_string(),
            ..Default::default()
        });
        tokio::task::spawn_blocking(move || rx_resolving.recv().unwrap())
            .await
            .unwrap();

        cleanup(&mut p);
        // Another turn replaces the page's cancel slot before dispatch.
        let replacement = Context::background().child();
        p.msg_cancel = Some(replacement.clone());
        let _ = tx_release.send(());
        let launched = tokio::task::spawn_blocking(move || rx_launched.recv().unwrap())
            .await
            .unwrap();

        launched.cancel.cancel();
        assert!(
            !replacement.is_cancelled(),
            "the old launch must retain its own cancel function"
        );
        cleanup(&mut p);
    }
}
