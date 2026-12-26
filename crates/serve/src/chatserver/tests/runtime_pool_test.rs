//! Port of `pkg/chatserver/runtime_pool_test.go` (docker-agent,
//! read-only).
//!
//! Deviations:
//! - Go constructs the pool with a `*team.Team` (nil in these tests) and a
//!   parent context; the Rust pool takes a runtime *factory* instead (the
//!   team-load pipeline is pending — ledger seam 3). All four Go tests
//!   exercise pooling mechanics, never team construction, so a failing
//!   factory is a faithful stand-in: the tests never hit it except where
//!   noted.
//! - `assert.Same` on interface values becomes `Arc::ptr_eq` on the
//!   pre-put `Arc<dyn RuntimeRunner>` handles.

use std::sync::Arc;

use crate::chatserver::runtime_pool::{
    err_invalid_runtime, RuntimeFactory, RuntimePool, RuntimeRunner,
};
use crate::chatserver::tests::stubs::StubRunner;

fn failing_factory() -> RuntimeFactory {
    Arc::new(|_| Err(err_invalid_runtime()))
}

/// Go `TestRuntimePool_DisabledIsNotCached`.
#[test]
fn test_runtime_pool_disabled_is_not_cached() {
    let p = RuntimePool::new(failing_factory(), 0);

    // Put with maxIdle=0 must be a no-op (we don't have a runtime to put,
    // but the channel-for behaviour itself shouldn't allocate).
    p.put("root", None);
    assert!(
        !p.idle_has_channel("root"),
        "no per-agent channels should be allocated when pooling is disabled"
    );
}

/// Go `TestRuntimePool_NegativeCapTreatedAsZero`.
#[test]
fn test_runtime_pool_negative_cap_treated_as_zero() {
    let p = RuntimePool::new(failing_factory(), -1);
    assert_eq!(p.max_idle(), 0);
}

/// Go `TestRuntimePoolReusesRunner`.
#[test]
fn test_runtime_pool_reuses_runner() {
    let p = RuntimePool::new(failing_factory(), 1);
    let first: Arc<dyn RuntimeRunner> = Arc::new(StubRunner::default());
    let second: Arc<dyn RuntimeRunner> = Arc::new(StubRunner::default());
    p.put("root", Some(Arc::clone(&first)));
    p.put("root", Some(Arc::clone(&second)));

    let runner = p.get("root").expect("recycled runner");
    assert!(
        Arc::ptr_eq(&runner, &first),
        "a full pool must retain the first runner"
    );
    assert!(
        p.take_idle("root").is_none(),
        "acquired runners must leave the pool"
    );
    assert!(
        p.take_idle("other").is_none(),
        "runners must remain agent-scoped"
    );
}

/// Go `TestRuntimePool_takeIdleNoChannel`.
#[test]
fn test_runtime_pool_take_idle_no_channel() {
    let p = RuntimePool::new(failing_factory(), 4);
    assert!(p.take_idle("anything").is_none());
}
