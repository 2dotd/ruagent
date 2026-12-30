//! Port of `pkg/evaluator/usage_test.go`.

use std::sync::{Arc, Mutex};

use super::*;

#[test]
fn usage_observer_context() {
    let outer = Arc::new(Mutex::new(Vec::new()));
    let inner = Arc::new(Mutex::new(Vec::new()));
    let (o, i) = (outer.clone(), inner.clone());
    let bg = Context::background();
    let parent = with_usage_observer(&bg, Some(Arc::new(move |r| o.lock().unwrap().push(r))));
    let child = with_usage_observer(&parent, Some(Arc::new(move |r| i.lock().unwrap().push(r))));
    let record = UsageRecord {
        model: "resolved".into(),
        usage: Some(Usage {
            input_tokens: 12,
            ..Default::default()
        }),
        cost: None,
    };
    observe_usage(&bg, &record);
    observe_usage(&with_usage_observer(&parent, None), &record);
    observe_usage(&child, &record);
    assert!(outer.lock().unwrap().is_empty());
    assert_eq!(*inner.lock().unwrap(), vec![record.clone()]);
    observe_usage(&parent, &record);
    assert_eq!(*outer.lock().unwrap(), vec![record]);
}

#[test]
fn usage_observer_copies_values() {
    let record = UsageRecord {
        usage: Some(Usage {
            input_tokens: 12,
            output_tokens: 3,
        }),
        cost: Some(1.0),
        ..Default::default()
    };
    let ctx = with_usage_observer(
        &Context::background(),
        Some(Arc::new(|mut r: UsageRecord| {
            r.usage.as_mut().unwrap().input_tokens = 100;
            r.cost = Some(100.0);
        })),
    );
    observe_usage(&ctx, &record);
    assert_eq!(record.usage.unwrap().input_tokens, 12);
    assert_eq!(record.cost, Some(1.0));
}

#[test]
fn result_cost_json() {
    let mut r = EvaluatorResult::default();
    assert!(!serde_json::to_string(&r).unwrap().contains("\"cost\""));
    r.cost = Some(0.0);
    let s = serde_json::to_string(&r).unwrap();
    assert!(s.contains("\"cost\":0"), "{s}");
}

#[test]
fn terminal_errors_are_detected_through_context() {
    let e =
        anyhow::Error::new(TerminalError(anyhow::anyhow!("budget exhausted"))).context("evaluate");
    assert!(is_terminal(&e));
    assert!(!is_terminal(&anyhow::anyhow!("transient")));
    assert!(probability_sum_within(0.9995, 1e-3));
    assert!(!probability_sum_within(0.99, 1e-3));
}
