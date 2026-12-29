use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};
use ruagent_runtime::runtime::QueuedMessage;
use ruagent_runtime::session::Session;

use crate::animation::Runtime as AnimationRuntime;
use crate::core::layout::Model as _;
use crate::messages::{RoutedMsg, SendMsg};
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, Page as _};
use super::MockChatApp;

#[tokio::test]
async fn async_input_routes_to_originating_tab() {
    for follow in [false, true] {
        for fail in [false, true] {
            let (tx_started, rx_started) = std::sync::mpsc::channel();
            let (tx_release, rx_release) = std::sync::mpsc::channel::<()>();
            let tx_started = Arc::new(std::sync::Mutex::new(Some(tx_started)));
            let rx_release = Arc::new(std::sync::Mutex::new(Some(rx_release)));

            let mut mock = MockChatApp::default();
            let gate = move |_ctx: &Context, content: &str| {
                if let Some(tx) = tx_started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = rx_release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                if fail {
                    Err("queue rejected".to_string())
                } else {
                    Ok(QueuedMessage {
                        id: "q-1".to_string(),
                        content: content.to_string(),
                        ..Default::default()
                    })
                }
            };
            if follow {
                mock.follow_up_fn = Some(Box::new(gate));
            } else {
                mock.steer_fn = Some(Box::new(gate));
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
            p.set_routing_id("origin".to_string());
            p.working = true;

            let cmd = p.handle_send_msg(SendMsg {
                content: "original input".to_string(),
                follow_up: follow,
                ..Default::default()
            });
            let handle = tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current().block_on(cmd.0.unwrap())
            });
            rx_started.recv().unwrap();
            p.set_routing_id("different".to_string());
            let _ = tx_release.send(());

            let result = handle.await.unwrap().unwrap();
            let routed = result
                .downcast::<RoutedMsg>()
                .expect("result must carry RoutedMsg");
            assert_eq!(routed.session_id, "origin");
            let _ = p.update(routed.inner);
            if fail {
                assert_eq!(p.message_queue.len(), 1);
            } else {
                assert_eq!(p.pending_messages.len(), 1);
            }
            cleanup(&mut p);
        }
    }
}

#[tokio::test]
async fn async_input_rejects_replacement_page() {
    for follow in [false, true] {
        let mock = MockChatApp {
            steer_fn: Some(Box::new(|_, _| Err("rejected".to_string()))),
            follow_up_fn: Some(Box::new(|_, _| Err("rejected".to_string()))),
            ..Default::default()
        };
        let app: Arc<dyn ChatApp> = Arc::new(mock);
        let sess = app.session().unwrap();
        let ss = super::new_session_state(&sess);

        let mut old = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(Arc::clone(&app)),
            Arc::clone(&ss),
            vec![],
        );
        old.working = true;
        let cmd = old.handle_send_msg(SendMsg {
            content: "old input".to_string(),
            follow_up: follow,
            ..Default::default()
        });
        let result = cmd.0.unwrap().await.unwrap();
        cleanup(&mut old);

        let mut replacement = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            ss,
            vec![],
        );
        replacement.working = true;
        let next = replacement.update(result);
        assert!(next.is_none());
        assert!(replacement.message_queue.is_empty());
        assert!(replacement.pending_messages.is_empty());
        cleanup(&mut replacement);
    }
}

/// DEVIATION: Go's recording runtime drops a cancelled entry from its steer
/// or follow-up list; `MockChatApp` records the rollback in
/// `cancelled_pending`, so the accepted entry must appear there.
#[tokio::test]
async fn async_input_retired_while_enqueue_is_blocked() {
    for follow in [false, true] {
        let (tx_started, rx_started) = std::sync::mpsc::channel();
        let (tx_release, rx_release) = std::sync::mpsc::channel::<()>();
        let tx_started = std::sync::Mutex::new(Some(tx_started));
        let rx_release = std::sync::Mutex::new(Some(rx_release));
        let gate = move |_ctx: &Context, content: &str| {
            if let Some(tx) = tx_started.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = rx_release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(QueuedMessage {
                id: "q-1".to_string(),
                content: content.to_string(),
                ..Default::default()
            })
        };
        let mut mock = MockChatApp::default();
        if follow {
            mock.follow_up_fn = Some(Box::new(gate));
        } else {
            mock.steer_fn = Some(Box::new(gate));
        }
        let mock = Arc::new(mock);
        let app: Arc<dyn ChatApp> = Arc::clone(&mock) as Arc<dyn ChatApp>;
        let sess = app.session().unwrap();
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            super::new_session_state(&sess),
            vec![],
        );
        p.working = true;
        let cmd = p.handle_send_msg(SendMsg {
            content: "old input".to_string(),
            follow_up: follow,
            ..Default::default()
        });
        let handle = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(cmd.0.unwrap())
        });
        rx_started.recv().unwrap();
        cleanup(&mut p);
        let _ = tx_release.send(());
        assert!(handle.await.unwrap().is_none());
        assert_eq!(
            *mock.cancelled_pending.lock().unwrap(),
            vec![("q-1".to_string(), follow)],
            "the entry accepted after retirement is rolled back"
        );
    }
}

#[tokio::test]
async fn async_input_retired_before_command_starts() {
    for follow in [false, true] {
        let mock = Arc::new(MockChatApp::default());
        let app: Arc<dyn ChatApp> = Arc::clone(&mock) as Arc<dyn ChatApp>;
        let sess = Arc::new(std::sync::RwLock::new(Session::default()));
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            super::new_session_state(&sess),
            vec![],
        );
        p.working = true;
        let cmd = p.handle_send_msg(SendMsg {
            content: "cancelled".to_string(),
            follow_up: follow,
            ..Default::default()
        });
        cleanup(&mut p);
        assert!(cmd.0.unwrap().await.is_none());
        assert!(mock.steered.lock().unwrap().is_empty());
        assert!(mock.followed_up.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn stale_input_result_does_not_redispatch_timers() {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let ss = super::new_session_state(&sess);

    let mut old = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(Arc::clone(&app)),
        Arc::clone(&ss),
        vec![],
    );
    old.working = true;
    let cmd = old.handle_send_msg(SendMsg {
        content: "old".to_string(),
        ..Default::default()
    });
    let result = cmd.0.unwrap().await.unwrap();
    cleanup(&mut old);

    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        ss,
        vec![],
    );
    let prior = p.update_effects(tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "child".to_string(),
    }));
    assert!(!prior.local.is_none());
    let effects = p.update_effects(result);
    assert!(effects.cmd(true).is_none());
    cleanup(&mut p);
}
