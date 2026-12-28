//! Tests for `steering.rs` — ports the pure halves of docker-agent
//! `pkg/acp/steering_test.go` plus edge cases for `parse_steer_request`
//! and the `TurnSteering` transitions (see docs/port/acp.md ledger).
//!
//! The Go tests that drive the full `Agent.Steer` RPC (`steer` helper →
//! `HandleExtensionMethod`) and the fake-runtime drain assertions stay
//! pending with the Agent/session layer; their state-machine halves port
//! here 1:1.

use pretty_assertions::assert_eq;
use ruagent_runtime::runtime::QueuedMessage;
use serde_json::{json, Value};

use super::*;
use crate::sdk::helpers::text_block;

fn qmsg(id: &str) -> QueuedMessage {
    QueuedMessage {
        id: id.to_string(),
        content: id.to_string(),
        multi_content: Vec::new(),
        recall: false,
    }
}

fn ids(msgs: &[QueuedMessage]) -> Vec<&str> {
    msgs.iter().map(|m| m.id.as_str()).collect()
}

// --- wire types ---

#[test]
fn steer_outcome_wire_strings() {
    for (outcome, wire) in [
        (SteerOutcome::Injected, "injected"),
        (SteerOutcome::StartedNewTurn, "startedNewTurn"),
        (SteerOutcome::PromptRequired, "promptRequired"),
    ] {
        assert_eq!(
            serde_json::to_string(&outcome).unwrap(),
            format!("\"{wire}\"")
        );
        assert_eq!(
            serde_json::from_str::<SteerOutcome>(&format!("\"{wire}\"")).unwrap(),
            outcome
        );
    }
}

#[test]
fn steer_response_omits_empty_reason() {
    // Go `reason,omitempty` — steering.go:42.
    let resp = SteerResponse {
        outcome: SteerOutcome::PromptRequired,
        reason: String::new(),
    };
    assert_eq!(
        serde_json::to_string(&resp).unwrap(),
        r#"{"outcome":"promptRequired"}"#
    );
    let resp = SteerResponse {
        outcome: SteerOutcome::PromptRequired,
        reason: "noRunningTurn".to_string(),
    };
    assert_eq!(
        serde_json::to_string(&resp).unwrap(),
        r#"{"outcome":"promptRequired","reason":"noRunningTurn"}"#
    );
}

// --- parse_steer_request ---

#[test]
fn parse_steer_request_accepts_wire_shape() {
    let params = json!({
        "sessionId": "sess-1",
        "prompt": [{"type": "text", "text": "hello"}],
        "_meta": {"steering": {"idleBehavior": "promptRequired"}, "other": 1},
    });
    let (req, idle) = parse_steer_request(params.to_string().as_bytes()).unwrap();
    assert_eq!(req.session_id, "sess-1");
    assert_eq!(req.prompt, vec![text_block("hello")]);
    assert_eq!(req.meta.as_ref().unwrap().len(), 2);
    assert_eq!(idle, IDLE_BEHAVIOR_PROMPT_REQUIRED);

    // `_meta` round-trips under its wire name and is omitted when unset.
    let mut req = req;
    req.meta = None;
    let value: Value = serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
    assert!(value.get("_meta").is_none());
    assert_eq!(value["sessionId"], "sess-1");
}

#[test]
fn parse_steer_request_rejects_missing_session_id() {
    // Go steering_test.go:114 — `{"prompt":[...]}` without sessionId → -32602.
    let params = json!({"prompt": [{"type": "text", "text": "x"}]});
    let err = parse_steer_request(params.to_string().as_bytes()).unwrap_err();
    assert_eq!(err.code, -32602);
    assert_eq!(
        err.data,
        Some(json!({"error": "steer params require a non-empty sessionId"}))
    );
}

#[test]
fn parse_steer_request_rejects_empty_prompt() {
    // Go steering_test.go:115 — empty prompt array → -32602.
    let params = json!({"sessionId": "sess-1", "prompt": []});
    let err = parse_steer_request(params.to_string().as_bytes()).unwrap_err();
    assert_eq!(err.code, -32602);
    assert_eq!(
        err.data,
        Some(json!({"error": "steer params require a non-empty prompt array"}))
    );
}

#[test]
fn parse_steer_request_rejects_malformed_json() {
    // Go: `json.Unmarshal` error → NewInvalidParams({"error": ...}), -32602.
    let err = parse_steer_request(b"{not json").unwrap_err();
    assert_eq!(err.code, -32602);
    assert!(err.data.unwrap().get("error").unwrap().is_string());
}

#[test]
fn parse_steer_request_rejects_unsupported_idle_behavior() {
    // Go steering.go:69-78: present-but-wrong idleBehavior → -32602; a
    // non-string reads as "" (failed type assertion) and is rejected too.
    for raw in [
        json!("eager"),
        json!(42),
        json!(null),
        json!(["promptRequired"]),
    ] {
        let params = json!({
            "sessionId": "sess-1",
            "prompt": [{"type": "text", "text": "x"}],
            "_meta": {"steering": {"idleBehavior": raw}},
        });
        let err = parse_steer_request(params.to_string().as_bytes()).unwrap_err();
        assert_eq!(err.code, -32602, "{raw}");
        assert_eq!(
            err.data,
            Some(json!({"error": "unsupported steering idleBehavior"}))
        );
    }
}

#[test]
fn parse_steer_request_ignores_foreign_meta() {
    // Go steering.go:70-71: only a `_meta.steering` *map* with an
    // `idleBehavior` key is inspected; anything else leaves idleBehavior "".
    for meta in [
        None,
        Some(json!({})),
        Some(json!({"steering": "yes"})),
        Some(json!({"steering": null})),
        Some(json!({"steering": 7})),
        Some(json!({"steering": {}})),
        Some(json!({"other": {"idleBehavior": "eager"}})),
    ] {
        let mut params = json!({
            "sessionId": "sess-1",
            "prompt": [{"type": "text", "text": "x"}],
        });
        if let Some(m) = meta.as_ref() {
            params["_meta"] = m.clone();
        }
        let (_, idle) = parse_steer_request(params.to_string().as_bytes())
            .unwrap_or_else(|err| panic!("{meta:?}: {err}"));
        assert_eq!(idle, "", "{meta:?}");
    }
}

// --- TurnSteering transitions ---

#[test]
fn steer_while_idle_without_permission_requires_prompt() {
    // Pure half of Go TestSteerWhileIdleWithPromptRequired (steering.go:157-159).
    let mut steering = TurnSteering::new();
    assert_eq!(
        steering.steer(qmsg("hello"), false),
        SteerDecision::PromptRequired
    );
    assert_eq!(steering.turn(), 0);
    assert!(!steering.live());
    assert!(steering.queued().is_empty());
    assert!(steering.held().is_empty());
}

#[test]
fn steer_while_idle_starts_new_turn() {
    // Pure half of Go TestSteerWhileIdleStartsTurn (steering.go:160-164):
    // the steer becomes the reserved turn's prompt; the steering state is
    // untouched until the caller adopts the generation.
    let mut steering = TurnSteering::new();
    assert_eq!(
        steering.steer(qmsg("hello"), true),
        SteerDecision::StartNewTurn(qmsg("hello"))
    );
    assert_eq!(steering.turn(), 0);
    assert!(steering.held().is_empty());

    assert!(steering.start(1).is_empty());
    assert_eq!(steering.turn(), 1);
    steering.mark_live(1);
    assert!(steering.live());
    steering.drain(|_| true);
    assert!(steering.queued().is_empty());
}

#[test]
fn steer_injects_into_running_turn() {
    // Pure half of Go TestSteerInjectsIntoRunningTurn (steering.go:152-156):
    // the steer joins the live turn — held, then drained onto the queue.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    assert_eq!(
        steering.steer(qmsg("also this"), true),
        SteerDecision::Injected
    );
    assert_eq!(ids(steering.held()), ["also this"]);
    assert!(steering.queued().is_empty());

    steering.drain(|_| true);
    assert_eq!(ids(steering.queued()), ["also this"]);
    assert!(steering.held().is_empty());
}

#[test]
fn steer_holds_until_live() {
    // steering.go:187 — the drain only moves held steers while the turn's
    // prompt is in history.
    let mut steering = TurnSteering::new();
    steering.start(1);
    assert_eq!(steering.steer(qmsg("m1"), true), SteerDecision::Injected);
    steering.drain(|_| true);
    assert_eq!(ids(steering.held()), ["m1"]);
    assert!(steering.queued().is_empty());

    steering.mark_live(1);
    steering.drain(|_| true);
    assert_eq!(ids(steering.queued()), ["m1"]);
    assert!(steering.held().is_empty());
}

#[test]
fn mark_live_ignores_other_generations() {
    // steering.go:172 — only the matching generation goes live.
    let mut steering = TurnSteering::new();
    steering.start(3);
    steering.mark_live(1);
    assert!(!steering.live());
    steering.mark_live(3);
    assert!(steering.live());
}

#[test]
fn start_adopts_generation_and_drops_queued() {
    // agent.go:242-243 — reserving a turn discards the previous steering
    // state; the dropped queued steers come back for the session layer to
    // withdraw from the runtime queue (Go's CancelSteer side effect).
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.drain(|_| true);
    assert_eq!(ids(steering.queued()), ["m1"]);

    assert_eq!(ids(&steering.start(2)), ["m1"]);
    assert_eq!(steering.turn(), 2);
    assert!(!steering.live());
    assert!(steering.queued().is_empty());
    assert!(steering.held().is_empty());
}

#[test]
fn drain_stops_when_enqueue_fails() {
    // steering.go:188-191 — a rejected `rt.Steer` stops the drain and the
    // message stays at the head of held for a later attempt.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.steer(qmsg("m2"), true);

    steering.drain(|msg| msg.id != "m1");
    assert_eq!(ids(steering.held()), ["m1", "m2"]);
    assert!(steering.queued().is_empty());

    steering.drain(|_| true);
    assert_eq!(ids(steering.queued()), ["m1", "m2"]);
    assert!(steering.held().is_empty());
}

#[test]
fn finish_wrong_generation_is_noop() {
    // steering.go:202-204 — a settle for another generation changes nothing.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.steer(qmsg("m1"), true);
    assert_eq!(
        steering.finish(2, true, Some(&mut |_| true), || Some(2)),
        FinishDecision::None
    );
    assert_eq!(steering.turn(), 1);
    assert_eq!(ids(steering.held()), ["m1"]);
}

#[test]
fn finish_unfinished_turn_discards_steers() {
    // steering.go:206 — any ending other than "finished" discards the
    // steers; no following turn is reserved.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.drain(|_| true);

    let reserved = std::cell::Cell::new(false);
    assert_eq!(
        steering.finish(1, false, Some(&mut |_| true), || {
            reserved.set(true);
            Some(2)
        }),
        FinishDecision::None
    );
    assert!(!reserved.get());
    assert_eq!(steering.turn(), 0);
    assert!(!steering.live());
    assert!(steering.queued().is_empty());
    assert!(steering.held().is_empty());
}

#[test]
fn finish_without_unread_does_not_reserve() {
    // steering.go:206 — a turn whose run read every steer ends clean.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.drain(|_| true);

    let reserved = std::cell::Cell::new(false);
    assert_eq!(
        steering.finish(1, true, Some(&mut |_| false), || {
            reserved.set(true);
            Some(2)
        }),
        FinishDecision::None
    );
    assert!(!reserved.get());
    assert_eq!(steering.turn(), 0);
    assert!(steering.queued().is_empty());
    assert!(steering.held().is_empty());
}

#[test]
fn finish_hands_unread_to_following_turn() {
    // steering.go:210-216 — the first unread steer (queued-withdrawn ones
    // first, then held) is the following turn's prompt; the rest wait as
    // held for it to go live.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.steer(qmsg("m2"), true);
    steering.steer(qmsg("m3"), true);
    // m3 stays held: the runtime queue is full for it (Go's rt.Steer error).
    steering.drain(|msg| msg.id != "m3");
    assert_eq!(ids(steering.queued()), ["m1", "m2"]);
    assert_eq!(ids(steering.held()), ["m3"]);

    assert_eq!(
        steering.finish(
            1,
            true,
            Some(&mut |msg: &QueuedMessage| msg.id == "m2"),
            || Some(2),
        ),
        FinishDecision::StartNewTurn(qmsg("m2"))
    );
    assert_eq!(steering.turn(), 2);
    assert!(!steering.live());
    assert!(steering.queued().is_empty());
    assert_eq!(ids(steering.held()), ["m3"]);
}

#[test]
fn finish_without_canceler_counts_queued_as_read() {
    // steering.go:222-230 — without the PendingMessageCanceler interface
    // Go skips the probe: queued steers are not "unread", held ones are.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.mark_live(1);
    steering.steer(qmsg("m1"), true);
    steering.steer(qmsg("m2"), true);
    // m2 stays held: the runtime queue is full for it (Go's rt.Steer error).
    steering.drain(|msg| msg.id != "m2");

    assert_eq!(
        steering.finish(1, true, None, || Some(2)),
        FinishDecision::StartNewTurn(qmsg("m2"))
    );
    assert_eq!(steering.turn(), 2);
    assert!(steering.held().is_empty());
}

#[test]
fn finish_reserve_failure_drops_steers() {
    // steering.go:210-214 — a failed reserve drops the steers ("Steers
    // dropped" warn) and leaves the state reset.
    let mut steering = TurnSteering::new();
    steering.start(1);
    steering.steer(qmsg("m1"), true);

    assert_eq!(
        steering.finish(1, true, None, || None),
        FinishDecision::None
    );
    assert_eq!(steering.turn(), 0);
    assert!(steering.queued().is_empty());
    assert!(steering.held().is_empty());
}
