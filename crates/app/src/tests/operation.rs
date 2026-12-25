//! Port of docker-agent `pkg/app/operation_test.go` (1 test). Ledger:
//! `docs/port/app.md`.
//!
//! Go's `operationEvent` copies a lifecycle event and sets its
//! `OperationID` field. `ruagent_runtime::Event` has no operation field yet
//! (ledger PENDING #1), so the port builds the same identity through the
//! [`bus::Stamped`] envelope `send_event` produces — the tag rides beside
//! the event, never inside it.

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::Event;

use crate::bus;
use crate::tests::support::new_app;

/// Go `operationEvent(ctx, msg)`: the Rust envelope equivalent.
fn stamped(ctx: &Context, event: Event) -> bus::Stamped {
    bus::Stamped {
        generation: 0,
        operation: bus::operation_of(ctx, &event),
        event,
    }
}

/// Go `&runtime.RoutingDecisionEvent{}`.
fn routing_decision() -> Event {
    Event::RoutingDecision {
        ctx: AgentContext::new("root"),
        session_id: String::new(),
        decision: None,
    }
}

/// Go `&runtime.AgentRouteEvent{}`.
fn agent_route() -> Event {
    Event::AgentRoute {
        ctx: AgentContext::new("root"),
        session_id: String::new(),
        invocation_id: String::new(),
        step_id: String::new(),
        phase: String::new(),
        from_agent: String::new(),
        to_agent: String::new(),
        evaluator: String::new(),
        selected: String::new(),
        probability: None,
        model: String::new(),
        fallback_reason: String::new(),
    }
}

/// Go `&runtime.ElicitationClosedEvent{ElicitationID: id}`.
fn elicitation_closed(id: &str) -> Event {
    Event::ElicitationClosed {
        ctx: AgentContext::new("root"),
        elicitation_id: id.into(),
        session_id: String::new(),
    }
}

/// Go `TestOperationIdentity`.
#[test]
fn operation_identity() {
    let ctx = Context::background();
    let app = new_app(&ctx);
    let sid = app.session().read().expect("session lock").id.clone();

    let first = app.begin_operation(&ctx);
    let stop = Event::stream_stopped(&sid, "root", "canceled", None);
    let tagged = stamped(&first, stop);
    assert!(app.is_current_operation(&tagged));

    let second = app.begin_operation(&ctx);
    assert!(!app.is_current_operation(&tagged));

    for route in [routing_decision(), agent_route()] {
        let kind = route.kind();
        assert!(
            !app.is_current_operation(&stamped(&first, route.clone())),
            "{} from the replaced run",
            kind
        );
        assert!(
            app.is_current_operation(&stamped(&second, route)),
            "{} from the new run",
            kind
        );
    }
    assert!(app.is_current_operation(&stamped(
        &second,
        Event::stream_started(&sid, "root")
    )));

    // Go: assert.Zero(t, stop.OperationID, "do not mutate shared events") —
    // the envelope carries the tag and the event is never mutated; the wire
    // format has no operation key at all (ledger PENDING #1).
    let wire = serde_json::to_string(&tagged.event).expect("event serializes");
    assert!(
        !wire.contains("operation"),
        "wire format must not leak the operation tag"
    );

    // Go: detached closures outlive the foreground operation — untagged
    // events (operation == 0) are always current.
    assert!(app.is_current_operation(&stamped(&second, elicitation_closed(
        "job"
    ))));
}
