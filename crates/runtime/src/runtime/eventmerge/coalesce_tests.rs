//! Port of docker-agent `pkg/runtime/eventmerge/coalesce_test.go`.
//!
//! Go uses `testing/synctest` for a deterministic fake clock; this port
//! uses tokio's paused clock (`#[tokio::test(start_paused = true)]`,
//! `advance` = `tokio::time::sleep`), which gives the same determinism on
//! the current-thread runtime. Go's `synctest.Wait()` maps to `settle()`
//! (yield until the spawned coalescer has run), and the non-blocking
//! receive helpers map to `try_recv`.
//!
//! Go's `assert.Same(t, want, got)` (pointer identity) maps to
//! `assert_eq!`: Rust events are value types and `coalesce` moves them
//! through unchanged.

use std::time::Duration;

use ruagent_core::Context;
use tokio::sync::mpsc::{self, error::TryRecvError, Receiver};

use super::coalesce::MAX_PENDING_BYTES;
use super::testutil::{content, no_tool, tool_output};
use super::{coalesce, DEFAULT_WINDOW};
use crate::runtime::event::Event;
use ruagent_core::tools::ToolCall;

/// Go `window = 50 * time.Millisecond` — same value as [`DEFAULT_WINDOW`];
/// the tests use their own constant like Go does.
const WINDOW: Duration = DEFAULT_WINDOW;

/// Go `text(content)`.
fn text(content: &str) -> Event {
    Event::agent_choice("root", "s", content, "")
}

/// Go `advance`: moves the (fake) clock forward.
async fn advance(d: Duration) {
    tokio::time::sleep(d).await;
}

/// Go `synctest.Wait()`: on the current-thread runtime a few yields let
/// the spawned coalescer task reach its next blocking point, the same way
/// the synctest bubble waits for all its goroutines to block.
async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// Go `receive`: Wait + non-blocking receive; fails when no event is
/// ready (a hang would fail the test timeout).
async fn receive(out: &mut Receiver<Event>) -> Event {
    settle().await;
    match out.try_recv() {
        Ok(event) => event,
        Err(e) => panic!("expected an event, got {e:?}"),
    }
}

/// Go `assertNothing`.
async fn assert_nothing(out: &mut Receiver<Event>) {
    settle().await;
    match out.try_recv() {
        Ok(event) => panic!("unexpected event: {}", event.kind()),
        Err(TryRecvError::Disconnected) => panic!("output closed early"),
        Err(TryRecvError::Empty) => {}
    }
}

/// Go `assertClosed`.
async fn assert_closed(out: &mut Receiver<Event>) {
    settle().await;
    assert!(
        matches!(out.try_recv(), Err(TryRecvError::Disconnected)),
        "expected output to be closed"
    );
}

/// Go `TestCoalesceDisabledReturnsInput` asserts channel identity
/// (`Coalesce` returns `in` itself). Rust receivers are not comparable,
/// so this pins the same guarantee behaviourally: window <= 0 forwards
/// without merging.
#[tokio::test]
async fn coalesce_disabled_returns_input() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, Duration::ZERO);

    tx.send(text("a")).await.unwrap();
    tx.send(text("b")).await.unwrap();
    drop(tx);

    settle().await;
    assert_eq!(receive(&mut out).await, text("a"));
    assert_eq!(receive(&mut out).await, text("b"));
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceForwardsFirstDeltaImmediately`.
#[tokio::test(start_paused = true)]
async fn coalesce_forwards_first_delta_immediately() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    let first = text("Hel");
    tx.send(first.clone()).await.unwrap();
    assert_eq!(receive(&mut out).await, first);
    drop(tx);
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceMergesDeltasWithinWindow`.
#[tokio::test(start_paused = true)]
async fn coalesce_merges_deltas_within_window() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    tx.send(text("a")).await.unwrap();
    receive(&mut out).await;

    tx.send(text("b")).await.unwrap();
    tx.send(text("c")).await.unwrap();
    settle().await;
    advance(WINDOW - Duration::from_millis(1)).await;
    assert_nothing(&mut out).await;

    advance(Duration::from_millis(1)).await;
    assert_eq!(receive(&mut out).await, text("bc"));

    tx.send(text("d")).await.unwrap();
    assert_nothing(&mut out).await;
    advance(WINDOW).await;
    assert_eq!(receive(&mut out).await, text("d"));

    advance(WINDOW).await;
    tx.send(text("e")).await.unwrap();
    assert_eq!(
        receive(&mut out).await,
        text("e"),
        "a delta after a quiet spell is not held back"
    );

    drop(tx);
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceFlushesBeforeOtherEvents`.
#[tokio::test(start_paused = true)]
async fn coalesce_flushes_before_other_events() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    tx.send(text("a")).await.unwrap();
    receive(&mut out).await;

    let stopped = Event::stream_stopped("s", "root", "normal", None);
    tx.send(text("b")).await.unwrap();
    tx.send(text("c")).await.unwrap();
    tx.send(stopped.clone()).await.unwrap();
    assert_eq!(receive(&mut out).await, text("bc"));
    // Go's assert.Same(stopped, receive(t, out)).
    assert_eq!(receive(&mut out).await, stopped);
    drop(tx);
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceKeepsParallelToolCallsApart`.
#[tokio::test(start_paused = true)]
async fn coalesce_keeps_parallel_tool_calls_apart() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    tx.send(tool_output("call-1", no_tool(), "1a", "root"))
        .await
        .unwrap();
    receive(&mut out).await;

    tx.send(tool_output("call-1", no_tool(), "1b", "root"))
        .await
        .unwrap();
    tx.send(tool_output("call-2", no_tool(), "2a", "root"))
        .await
        .unwrap();
    tx.send(tool_output("call-2", no_tool(), "2b", "root"))
        .await
        .unwrap();
    drop(tx);

    let Event::ToolCallOutput {
        tool_call_id,
        output,
        ..
    } = &receive(&mut out).await
    else {
        panic!("expected a tool call output");
    };
    assert_eq!(tool_call_id, "call-1");
    assert_eq!(output, "1b");
    let Event::ToolCallOutput {
        tool_call_id,
        output,
        ..
    } = &receive(&mut out).await
    else {
        panic!("expected a tool call output");
    };
    assert_eq!(tool_call_id, "call-2");
    assert_eq!(output, "2a2b");
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceFlushesPendingOnClose`.
#[tokio::test(start_paused = true)]
async fn coalesce_flushes_pending_on_close() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    tx.send(text("a")).await.unwrap();
    receive(&mut out).await;

    tx.send(text("b")).await.unwrap();
    tx.send(text("c")).await.unwrap();
    drop(tx);
    assert_eq!(receive(&mut out).await, text("bc"));
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceFlushesEarlyWhenPendingIsLarge`.
#[tokio::test(start_paused = true)]
async fn coalesce_flushes_early_when_pending_is_large() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    tx.send(text("a")).await.unwrap();
    receive(&mut out).await;

    let half = "x".repeat(MAX_PENDING_BYTES / 2);
    tx.send(text(&half)).await.unwrap();
    assert_nothing(&mut out).await;

    tx.send(text(&half)).await.unwrap();
    let merged = receive(&mut out).await;
    assert_eq!(content(&merged).len(), MAX_PENDING_BYTES);
    drop(tx);
    assert_closed(&mut out).await;
}

/// Go `TestCoalesceDrainsInputOnceContextIsDone`.
#[tokio::test(start_paused = true)]
async fn coalesce_drains_input_once_context_is_done() {
    // Go's unbuffered `in` maps to capacity 1 (tokio has no zero-capacity
    // channel); the drain guarantee is what the test observes.
    let ctx = Context::background();
    let (tx, rx) = mpsc::channel::<Event>(1);
    let mut out = coalesce(&ctx, rx, WINDOW);

    tx.send(text("never read")).await.unwrap();
    ctx.cancel.cancel();

    // With nobody reading `out`, the producer must still be able to
    // finish.
    for _ in 0..3 {
        tx.send(text("dropped")).await.unwrap();
    }
    tx.send(Event::stream_stopped("s", "root", "canceled", None))
        .await
        .unwrap();
    drop(tx);

    settle().await;
    // Go's unbuffered `out` can never hold an event nobody reads; the
    // capacity-1 channel can hold one, so drain any residual before
    // requiring the close. The guarantee under test — the producer
    // finishes and the output closes — is unchanged.
    while out.try_recv().is_ok() {}
    assert_closed(&mut out).await;
}

/// Go `TestCoalescePreservesContentAndOrder`.
#[tokio::test(start_paused = true)]
async fn coalesce_preserves_content_and_order() {
    let script = vec![
        Event::stream_started("s", "root"),
        Event::agent_choice_reasoning("root", "s", "think ", "m1"),
        Event::agent_choice_reasoning("root", "s", "hard", "m1"),
        Event::agent_choice("root", "s", "Hello ", "m1"),
        Event::agent_choice("root", "s", "world", "m1"),
        Event::tool_call(
            ToolCall {
                id: "call-1".into(),
                ..Default::default()
            },
            no_tool(),
            "root",
        ),
        tool_output("call-1", no_tool(), "out ", "root"),
        tool_output("call-1", no_tool(), "put", "root"),
        Event::agent_choice("root", "s", "Done", "m2"),
        Event::agent_choice("root", "s", ".", "m2"),
        Event::stream_stopped("s", "root", "normal", None),
    ];
    let (tx, rx) = mpsc::channel::<Event>(script.len());
    let mut out = coalesce(&Context::background(), rx, WINDOW);

    let consumer = tokio::spawn(async move {
        let mut got = Vec::new();
        while let Some(event) = out.recv().await {
            got.push(event);
        }
        got
    });
    for event in script.clone() {
        tx.send(event).await.unwrap();
        advance(Duration::from_millis(10)).await;
    }
    drop(tx);
    let got = consumer.await.unwrap();

    assert_eq!(transcript(&script), transcript(&got));
    assert!(
        got.len() < script.len(),
        "expected merging: {} of {} events",
        got.len(),
        script.len()
    );
}

/// Go `transcript`: renders a stream as type-tagged text, joining
/// consecutive deltas of the same kind and target, so a stream and its
/// merged form render identically.
fn transcript(events: &[Event]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut last = String::new();
    for event in events {
        let (key, content) = match event {
            Event::AgentChoice {
                message_id,
                content,
                ..
            } => (format!("text {message_id}"), content.as_str()),
            Event::AgentChoiceReasoning {
                message_id,
                content,
                ..
            } => (format!("reasoning {message_id}"), content.as_str()),
            Event::ToolCallOutput {
                tool_call_id,
                output,
                ..
            } => (format!("output {tool_call_id}"), output.as_str()),
            Event::PartialToolCall { tool_call, .. } => (
                format!("args {}", tool_call.id),
                tool_call.function.arguments.as_str(),
            ),
            other => {
                lines.push(other.kind().to_string());
                last = String::new();
                continue;
            }
        };
        if key == last {
            lines
                .last_mut()
                .expect("delta always follows a line")
                .push_str(content);
            continue;
        }
        lines.push(format!("{key}: {content}"));
        last = key;
    }
    lines
}

/// Go `TestCoalesceFlushesReasoningBeforeReset`.
#[tokio::test(start_paused = true)]
async fn coalesce_flushes_reasoning_before_reset() {
    let (tx, rx) = mpsc::channel::<Event>(8);
    let mut out = coalesce(&Context::background(), rx, WINDOW);
    tx.send(Event::agent_choice_reasoning("root", "s", "first", "m"))
        .await
        .unwrap();
    receive(&mut out).await;

    let reset = super::testutil::reasoning_reset("root", "s", "m");
    tx.send(Event::agent_choice_reasoning("root", "s", "old", "m"))
        .await
        .unwrap();
    tx.send(Event::agent_choice_reasoning("root", "s", " thought", "m"))
        .await
        .unwrap();
    tx.send(reset.clone()).await.unwrap();
    tx.send(Event::agent_choice_reasoning("root", "s", "new", "m"))
        .await
        .unwrap();
    drop(tx);

    assert_eq!(content(&receive(&mut out).await), "old thought");
    // Go's require.Same(reset, receive(t, out)).
    assert_eq!(receive(&mut out).await, reset);
    assert_eq!(content(&receive(&mut out).await), "new");
    assert_closed(&mut out).await;
}
