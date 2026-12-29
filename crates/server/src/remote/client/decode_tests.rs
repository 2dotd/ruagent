//! Ports of the small per-event docker-agent `pkg/runtime/remote` client
//! tests (one Go file each): the event registry decodes every wire event
//! into its typed variant over both stream paths.
//!
//! Deviation: `TestExecutionCapabilitiesClientDecodesRoster` — ruagent's
//! `AgentDetails` has no `execution_capabilities` field yet, so the roster
//! round trip pins names + current agent only (adapted).

use axum::extract::Request;
use ruagent_core::chat::Usage;
use ruagent_core::tools::{Tool, ToolCallResult};
use ruagent_core::Context;
use ruagent_runtime::runtime::event::{AgentContext, AgentDetails};
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::Evaluation;
use ruagent_tools::builtin::filesystem::types::{decode_edit_file_meta, new_edit_file_meta};

use super::{drain_until_closed, frame, new_test_client, sse_response, TestServer};
use crate::remote::MAX_SSE_LINE_BYTES;

async fn serve_frames(frames: Vec<Vec<u8>>) -> TestServer {
    TestServer::start(move |_req: Request| {
        let frames = frames.clone();
        async move { sse_response(frames) }
    })
    .await
}

/// Go `TestClientDecodesEvaluationUsage` (evaluator_usage_test.go).
#[tokio::test]
async fn test_client_decodes_evaluation_usage() {
    let evaluation = Evaluation {
        id: "request".into(),
        evaluator: "safety".into(),
        agent_name: "root".into(),
        model: "jev".into(),
        usage: Some(Usage {
            input_tokens: 12,
            ..Usage::default()
        }),
        cost: Some(0.25),
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    };
    let ctx = AgentContext::new("root");
    let event = Event::EvaluationUsage {
        ctx: ctx.clone(),
        session_id: "sess-1".into(),
        evaluation: evaluation.clone(),
    };
    let payload = serde_json::to_string(&event).unwrap();
    let srv = serve_frames(vec![frame(&payload)]).await;

    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .stream_session_events(&Context::background(), "sess-1")
        .await
        .unwrap();
    let received: Vec<_> = drain_until_closed(&mut stream, "evaluation usage")
        .await
        .into_iter()
        .filter_map(|e| match e {
            Event::EvaluationUsage {
                ctx,
                session_id,
                evaluation,
            } => Some((ctx, session_id, evaluation)),
            _ => None,
        })
        .collect();
    assert_eq!(received.len(), 1);
    let (got_ctx, got_sid, got_eval) = &received[0];
    assert_eq!(got_eval, &evaluation);
    assert_eq!(got_sid, "sess-1");
    assert_eq!(got_ctx.agent_name, "root");
    assert_eq!(got_ctx.timestamp, ctx.timestamp);
}

/// Go `TestClientOversizedEditContextDoesNotDisconnectStream`
/// (editdiff_test.go): a 17 MiB edit context is truncated by the meta
/// builder, so the frame fits under the SSE line cap and the stream keeps
/// delivering the following events.
#[tokio::test]
async fn test_client_oversized_edit_context_does_not_disconnect_stream() {
    let context = format!("{}\n", "x".repeat(17 << 20));
    let meta = new_edit_file_meta(
        "file.txt",
        &format!("{context}old\n"),
        &format!("{context}new\n"),
    )
    .unwrap();
    let event = Event::tool_call_response(
        "edit",
        Tool {
            name: "edit_file".into(),
            ..Tool::default()
        },
        Some(ToolCallResult {
            output: "edited".into(),
            meta: Some(serde_json::to_value(&meta).unwrap()),
            ..ToolCallResult::default()
        }),
        "edited",
        "root",
    );
    let data = serde_json::to_string(&event).unwrap();
    assert!(data.len() + "data: \n\n".len() < MAX_SSE_LINE_BYTES);

    let srv = serve_frames(vec![
        frame(&data),
        frame(r#"{"type":"warning","message":"after diff"}"#),
        frame(r#"{"type":"stream_stopped"}"#),
    ])
    .await;
    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .run_agent(&Context::background(), "session", "agent.yaml", &[], "")
        .await
        .unwrap();
    let received = drain_until_closed(&mut stream, "edit diff").await;
    assert_eq!(received.len(), 3, "{received:?}");
    let Event::ToolCallResponse { result, .. } = &received[0] else {
        panic!("want ToolCallResponse, got {:?}", received[0]);
    };
    let decoded = decode_edit_file_meta(result.as_ref().and_then(|r| r.meta.as_ref())).unwrap();
    assert!(decoded.truncated);
    assert!(decoded.hunks.as_ref().is_some_and(|h| !h.is_empty()));
    assert!(matches!(received[1], Event::Warning { .. }));
    assert!(matches!(received[2], Event::StreamStopped { .. }));
}

/// Go `TestClientStreamBackgroundAgentStatus`
/// (background_agent_status_test.go).
#[tokio::test]
async fn test_client_stream_background_agent_status() {
    let frames = [true, false]
        .into_iter()
        .map(|running| {
            // Go `runtime.BackgroundAgentStatus("child", "worker", running)`.
            let ev = Event::BackgroundAgentStatus {
                ctx: AgentContext::new("worker"),
                session_id: "child".into(),
                running,
            };
            frame(&serde_json::to_string(&ev).unwrap())
        })
        .collect();
    let srv = serve_frames(frames).await;
    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .stream_session_events(&Context::background(), "parent")
        .await
        .unwrap();
    let mut statuses = Vec::new();
    for ev in drain_until_closed(&mut stream, "background status").await {
        let Event::BackgroundAgentStatus {
            ctx,
            session_id,
            running,
        } = ev
        else {
            panic!("unexpected event {ev:?}");
        };
        assert_eq!(session_id, "child");
        assert_eq!(ctx.agent_name, "worker");
        statuses.push(running);
    }
    assert_eq!(statuses, vec![true, false]);
}

/// Go `TestClient_DecodesPlanChangedEvent` (plan_events_test.go).
#[tokio::test]
async fn test_client_decodes_plan_changed_event() {
    let srv = serve_frames(vec![frame(
        r#"{"type":"plan_changed","scope":"shared","name":"release","action":"status","version":4}"#,
    )])
    .await;
    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .stream_session_events(&Context::background(), "s")
        .await
        .unwrap();
    let got = drain_until_closed(&mut stream, "plan_changed")
        .await
        .into_iter()
        .find_map(|ev| match ev {
            Event::PlanChanged {
                scope,
                name,
                action,
                version,
                ..
            } => Some((scope, name, action, version)),
            _ => None,
        })
        .expect("plan_changed must decode to Event::PlanChanged");
    assert_eq!(got, ("shared".into(), "release".into(), "status".into(), 4));
}

/// Go `TestExecutionCapabilitiesClientDecodesRoster`
/// (capabilities_client_test.go) — adapted, see module docs.
#[tokio::test]
async fn test_execution_capabilities_client_decodes_roster() {
    let details = |name: &str| AgentDetails {
        name: name.into(),
        ..AgentDetails::default()
    };
    let roster = Event::team_info(
        vec![details("native"), details("external"), details("legacy")],
        "native",
    );
    let payload = serde_json::to_string(&roster).unwrap();
    let srv = serve_frames(vec![frame(&payload)]).await;
    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .run_agent(&Context::background(), "session", "team", &[], "")
        .await
        .unwrap();
    let decoded = drain_until_closed(&mut stream, "team info")
        .await
        .into_iter()
        .rfind(|ev| matches!(ev, Event::TeamInfo { .. }))
        .expect("team_info decoded");
    let (
        Event::TeamInfo {
            ctx: want_ctx,
            available_agents: want_agents,
            current_agent: want_current,
        },
        Event::TeamInfo {
            ctx,
            available_agents,
            current_agent,
        },
    ) = (&roster, &decoded)
    else {
        unreachable!()
    };
    assert_eq!(current_agent, want_current);
    assert_eq!(available_agents, want_agents);
    assert_eq!(ctx.timestamp, want_ctx.timestamp);
}

/// Go `TestSessionRecoveredEventContract` (recovery_event_test.go).
#[tokio::test]
async fn test_session_recovered_event_contract() {
    // Go `runtime.SessionRecovered("root")`.
    let event = Event::SessionRecovered {
        ctx: AgentContext::new(""),
        session_id: "root".into(),
    };
    let data = serde_json::to_string(&event).unwrap();
    let wire: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&data).unwrap();
    assert_eq!(wire["type"], "session_recovered");
    assert_eq!(wire["session_id"], "root");
    assert!(
        !wire.contains_key("reason"),
        "reset is not a stop or a completed turn"
    );

    let srv = serve_frames(vec![frame(&data)]).await;
    let client = new_test_client(&srv.url, []);
    let mut stream = client
        .stream_session_events(&Context::background(), "root")
        .await
        .unwrap();
    let got = drain_until_closed(&mut stream, "session recovered").await;
    assert_eq!(got.len(), 1);
    let Event::SessionRecovered { session_id, .. } = &got[0] else {
        panic!("want SessionRecovered, got {:?}", got[0]);
    };
    assert_eq!(session_id, "root");
}
