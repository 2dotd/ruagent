//! Ports of docker-agent `pkg/app` optional-runtime-capability tests:
//! thinking levels / live sessions (`app_test.go`) and
//! `generated_file_test.go`.

use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::artifacts::{GeneratedFileRef, ResolvedGeneratedFile};
use ruagent_runtime::runtime::{Event, LiveSession, ERR_UNSUPPORTED};
use ruagent_support::effort::Level;

use super::support::{test_session, WAIT};
use crate::app::{App, Opt};
use crate::mock::MockRuntime;

fn app_with(rt: MockRuntime) -> (Arc<App>, Arc<MockRuntime>) {
    let rt = Arc::new(rt);
    let app = App::new(
        &Context::background(),
        rt.clone(),
        test_session(),
        Vec::<Opt>::new(),
    );
    (app, rt)
}

/// Go `TestApp_CurrentAgentThinkingLevels_UnsupportedRuntime`.
#[test]
fn current_agent_thinking_levels_unsupported_runtime() {
    let (app, _) = app_with(MockRuntime::new());
    let ctx = Context::background();
    assert!(
        app.current_agent_thinking_levels(&ctx).is_empty(),
        "runtimes without a thinking-levels resolution degrade to no /effort candidates"
    );
    let err = app.resolve_current_agent_thinking_levels(&ctx).unwrap_err();
    assert_eq!(err.to_string(), ERR_UNSUPPORTED);
}

/// Go `TestApp_CurrentAgentThinkingLevels_PassesThroughRuntimeLevels`.
#[test]
fn current_agent_thinking_levels_passes_through_runtime_levels() {
    let want = vec![Level::Low, Level::Medium, Level::High];
    let (app, _) = app_with(MockRuntime::thinking_levels(want.clone(), None));
    let ctx = Context::background();
    assert_eq!(app.current_agent_thinking_levels(&ctx), want);
    assert_eq!(
        app.resolve_current_agent_thinking_levels(&ctx).unwrap(),
        want
    );
}

/// Go `TestApp_ResolveCurrentAgentThinkingLevels_PreservesPendingError`
/// (Go's `harness.ErrDiscoveryPending` sentinel is carried as its text).
#[test]
fn resolve_current_agent_thinking_levels_preserves_pending_error() {
    let pending = "model discovery pending";
    let (app, _) = app_with(MockRuntime::thinking_levels(Vec::new(), Some(pending)));
    let err = app
        .resolve_current_agent_thinking_levels(&Context::background())
        .unwrap_err();
    assert_eq!(err.to_string(), pending);
}

/// Go `TestApp_LiveSessions_UnsupportedRuntime`.
#[test]
fn live_sessions_unsupported_runtime() {
    let (app, _) = app_with(MockRuntime::new());
    assert!(
        app.live_sessions(&Context::background()).is_empty(),
        "runtimes without live-session tracking degrade to an empty team view"
    );
}

/// Go `TestApp_CompactLiveSession_UnsupportedRuntime`.
#[test]
fn compact_live_session_unsupported_runtime() {
    let (app, _) = app_with(MockRuntime::new());
    let err = app
        .compact_live_session(&Context::background(), "some-session", "")
        .unwrap_err();
    assert_eq!(err.to_string(), ERR_UNSUPPORTED);
}

/// Go `TestApp_LiveSessions_PassesCurrentSession`.
#[test]
fn live_sessions_passes_current_session() {
    let sess = test_session();
    let sid = sess.read().unwrap().id.clone();
    let rt = Arc::new(MockRuntime::with_live_sessions(
        vec![
            LiveSession {
                session_id: sid,
                agent_name: "root".into(),
                current: true,
                ..Default::default()
            },
            LiveSession {
                session_id: "child-1".into(),
                agent_name: "worker".into(),
                ..Default::default()
            },
        ],
        None,
    ));
    let app = App::new(
        &Context::background(),
        rt.clone(),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );
    let rows = app.live_sessions(&Context::background());
    assert_eq!(rows.len(), 2);
    assert!(
        Arc::ptr_eq(&rt.live_last_current().unwrap(), &sess),
        "the app's current session drives the root row"
    );
}

/// Go `TestApp_CompactLiveSession_BridgesEventsIntoStream`.
#[test]
fn compact_live_session_bridges_events_into_stream() {
    let (app, rt) = app_with(MockRuntime::with_live_sessions(Vec::new(), None));
    app.compact_live_session(&Context::background(), "child-1", "")
        .unwrap();
    assert_eq!(rt.live_compacted_id(), "child-1");
    let stamped = app
        .bus_recv(WAIT)
        .expect("compaction event was not bridged into the app event stream");
    let Event::SessionCompaction {
        session_id, status, ..
    } = &stamped.event
    else {
        panic!("expected SessionCompaction, got {:?}", stamped.event);
    };
    assert_eq!(session_id, "child-1");
    assert_eq!(status, "completed");
}

/// Go `TestApp_CompactLiveSession_ForwardsRuntimeError`.
#[test]
fn compact_live_session_forwards_runtime_error() {
    let (app, _) = app_with(MockRuntime::with_live_sessions(
        Vec::new(),
        Some("session x is not live"),
    ));
    let err = app
        .compact_live_session(&Context::background(), "x", "")
        .unwrap_err();
    assert!(err.to_string().contains("not live"), "{err}");
}

fn cat_ref() -> GeneratedFileRef {
    GeneratedFileRef {
        owner_session_id: "sess".into(),
        root: "workspace".into(),
        path: "cat.png".into(),
    }
}

/// Go `TestApp_ResolveGeneratedFile_ForwardsToCapableRuntime`.
#[test]
fn resolve_generated_file_forwards_to_capable_runtime() {
    let resolved = ResolvedGeneratedFile {
        data: b"png".to_vec(),
        path: "/ws/cat.png".into(),
    };
    let (app, rt) = app_with(MockRuntime::resolving(resolved.clone()));
    assert!(app.can_resolve_generated_files());
    let got = app
        .resolve_generated_file(&Context::background(), &cat_ref())
        .unwrap();
    assert_eq!(got, resolved);
    assert_eq!(rt.resolved_refs(), vec![cat_ref()]);
}

/// Go `TestApp_ResolveGeneratedFile_UnsupportedWithoutCapability`.
#[test]
fn resolve_generated_file_unsupported_without_capability() {
    let (app, _) = app_with(MockRuntime::new());
    assert!(!app.can_resolve_generated_files());
    let err = app
        .resolve_generated_file(&Context::background(), &cat_ref())
        .unwrap_err();
    assert_eq!(err.to_string(), ERR_UNSUPPORTED);
}
