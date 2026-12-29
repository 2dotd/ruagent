use std::sync::Arc;

use ruagent_core::context::Context;

use crate::animation::Runtime as AnimationRuntime;
use crate::messages::SendMsg;

use super::super::app::ChatApp;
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
