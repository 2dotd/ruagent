//! Port of `max_iterations_test.go`.

use super::support::*;
use crate::builtins::MAX_ITERATIONS;
use crate::types::{Input, DECISION_BLOCK_VALUE};

fn iteration(i: i64) -> Input {
    Input {
        iteration: i,
        ..Default::default()
    }
}

#[tokio::test]
async fn max_iterations_trips_after_limit() {
    let f = lookup(MAX_ITERATIONS);
    for i in 1..=3 {
        let out = call(&f, iteration(i), &["3"]).await.unwrap();
        assert!(out.is_none(), "iteration {i} (within limit) must not trip");
    }
    let out = call(&f, iteration(4), &["3"])
        .await
        .unwrap()
        .expect("iteration 4 (over limit) must trip");
    assert_eq!(out.decision, DECISION_BLOCK_VALUE);
    assert!(out.reason.contains('3'), "reason must include the configured limit");
}

#[tokio::test]
async fn max_iterations_no_op_without_valid_limit() {
    // Go's nil and empty slices are the same empty slice here.
    let cases: [&[&str]; 4] = [&[], &["abc"], &["0"], &["-1"]];
    for args in cases {
        let f = lookup(MAX_ITERATIONS);
        for i in 1..=50 {
            let out = call(&f, iteration(i), args).await.unwrap();
            assert!(out.is_none(), "args={args:?}: must never trip");
        }
    }
}

#[tokio::test]
async fn max_iterations_ignores_incomplete_input() {
    let f = lookup(MAX_ITERATIONS);
    // Go's nil-input call is not representable in Rust.
    let out = call(&f, Input::default(), &["1"]).await.unwrap();
    assert!(out.is_none());
}
