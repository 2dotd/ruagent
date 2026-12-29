//! Port of `pkg/tools/a2a/streaming_sender_test.go`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use futures::stream::{self, BoxStream, StreamExt};
use ruagent_core::context::Context;
use ruagent_core::tools::NoopRuntime;
use ruagent_core::{Error, Result};

use super::client::{
    Artifact, Event, Message, MessageRole, Part, SendMessageRequest, StreamingSender, TaskStatus,
};
use super::testserver::{ctx, hello_call};
use super::toolset::extract_text;
use super::A2aToolset;

/// Go `streamingSenderFunc`.
struct SenderFn<F>(F);

impl<F> StreamingSender for SenderFn<F>
where
    F: Fn(SendMessageRequest) -> Vec<Result<Event>> + Send + Sync,
{
    fn send_streaming_message<'a>(
        &'a self,
        _ctx: &'a Context,
        req: SendMessageRequest,
    ) -> BoxStream<'a, Result<Event>> {
        stream::iter((self.0)(req)).boxed()
    }
}

fn agent_message(text: &str) -> Message {
    Message::new(MessageRole::Agent, vec![Part::new_text(text)])
}

#[tokio::test]
async fn streaming_sender_contract() {
    let cases: Vec<(&str, Vec<Event>, &str, bool)> = vec![
        ("empty", vec![], "No response from agent", true),
        (
            "message",
            vec![Event::Message(agent_message("hello"))],
            "hello",
            false,
        ),
        (
            "mixed",
            vec![
                Event::StatusUpdate {
                    status: TaskStatus {
                        message: Some(agent_message("one")),
                    },
                },
                Event::ArtifactUpdate {
                    artifact: Some(Artifact {
                        parts: vec![Some(Part::new_text("two"))],
                    }),
                },
                Event::Task {
                    status: TaskStatus {
                        message: Some(agent_message("three")),
                    },
                },
            ],
            "onetwothree",
            false,
        ),
    ];
    for (name, events, want, is_error) in cases {
        let calls = Arc::new(AtomicUsize::new(0));
        let tool = A2aToolset::new("test", "https://example.com", None, Default::default());
        let counter = calls.clone();
        tool.state().client = Some(Arc::new(SenderFn(move |req: SendMessageRequest| {
            counter.fetch_add(1, Ordering::SeqCst);
            assert_eq!(req.message.role, MessageRole::User);
            assert_eq!(extract_text(&Event::Message(req.message)), "hello");
            events.iter().cloned().map(Ok).collect()
        })));
        let result = tool
            .create_handler()
            .call(&ctx(), &hello_call(), &NoopRuntime)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(result.output, want, "{name}");
        assert_eq!(result.is_error, is_error, "{name}");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{name}");
    }
}

/// Go `TestStreamingSenderStopsOnError`: the handler stops reading at the
/// first error (Go: `yield` returns false). The port's sender hands the
/// stream over whole, so "stopped" is that nothing after the error is
/// read.
#[tokio::test]
async fn streaming_sender_stops_on_error() {
    let read_past_error = Arc::new(AtomicBool::new(false));
    let tool = A2aToolset::new("test", "https://example.com", None, Default::default());
    struct Failing(Arc<AtomicBool>);
    impl StreamingSender for Failing {
        fn send_streaming_message<'a>(
            &'a self,
            _ctx: &'a Context,
            _req: SendMessageRequest,
        ) -> BoxStream<'a, Result<Event>> {
            let flag = self.0.clone();
            stream::iter(vec![
                Ok(Event::Message(agent_message("partial"))),
                Err(Error::Other(anyhow::anyhow!("stream failed"))),
            ])
            .chain(stream::once(async move {
                flag.store(true, Ordering::SeqCst);
                Ok(Event::Message(agent_message("after")))
            }))
            .boxed()
        }
    }
    tool.state().client = Some(Arc::new(Failing(read_past_error.clone())));

    let err = tool
        .create_handler()
        .call(&ctx(), &hello_call(), &NoopRuntime)
        .await
        .expect_err("the stream error fails the call");
    assert!(
        format!("{err:#}").contains("stream failed"),
        "the sentinel is in the chain: {err:#}"
    );
    assert!(
        !read_past_error.load(Ordering::SeqCst),
        "stopped at the error"
    );

    tool.stop_toolset();
    let err = tool
        .create_handler()
        .call(&ctx(), &hello_call(), &NoopRuntime)
        .await
        .expect_err("stopped toolset");
    assert_eq!(err.to_string(), "A2A client not initialized");
}
