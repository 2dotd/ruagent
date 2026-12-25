//! Port of `keep_awake_test.go`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::support::*;
use crate::builtins::keep_awake::KeepAwake;
use crate::builtins::{register_keep_awake, Acquire, Release};
use crate::config::Config;
use crate::executor::Executor;
use crate::handler::Registry;
use crate::types::{EventType, Input};

fn event(e: EventType, id: &str) -> Input {
    Input {
        hook_event_name: e,
        session_id: id.into(),
        ..Default::default()
    }
}

#[tokio::test(start_paused = true)]
async fn keep_awake_lifecycle() {
    let enabled = Arc::new(AtomicBool::new(false));
    let acquired = Arc::new(AtomicUsize::new(0));
    let released = Arc::new(AtomicUsize::new(0));
    let (en, acq, rel) = (enabled.clone(), acquired.clone(), released.clone());
    let acquire: Acquire = Arc::new(move |_| {
        acq.fetch_add(1, Ordering::SeqCst);
        let rel = rel.clone();
        Box::pin(async move {
            Ok(Box::new(move || {
                rel.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }) as Release)
        })
    });
    let b = KeepAwake {
        enabled: Arc::new(move || en.load(Ordering::SeqCst)),
        acquire,
        releases: Mutex::new(HashMap::new()),
    };
    let fire = |e: EventType, id: &'static str| {
        let b = &b;
        async move { b.hook(ctx(), &event(e, id)).await.unwrap() }
    };

    fire(EventType::SESSION_START, "disabled").await;
    assert_eq!(acquired.load(Ordering::SeqCst), 0);
    enabled.store(true, Ordering::SeqCst);
    fire(EventType::SESSION_START, "first").await;
    fire(EventType::SESSION_START, "first").await;
    fire(EventType::SESSION_START, "second").await;
    assert_eq!(acquired.load(Ordering::SeqCst), 2);
    // Turning off the preference must not suppress cleanup of existing runs.
    enabled.store(false, Ordering::SeqCst);
    fire(EventType::SESSION_END, "first").await;
    fire(EventType::SESSION_END, "first").await;
    assert_eq!(released.load(Ordering::SeqCst), 1);
    fire(EventType::SESSION_END, "second").await;
    assert_eq!(released.load(Ordering::SeqCst), 2);
    assert!(b.releases.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn keep_awake_failure() {
    let b = KeepAwake {
        enabled: Arc::new(|| true),
        acquire: Arc::new(|_| Box::pin(async { Err(anyhow::anyhow!("inhibitor unavailable")) })),
        releases: Mutex::new(HashMap::new()),
    };
    let err = b.hook(ctx(), &event(EventType::SESSION_START, "s")).await.unwrap_err();
    assert!(err.to_string().contains("inhibitor unavailable"), "{err}");
    assert!(b.releases.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn keep_awake_registration() {
    let reg = Registry::new();
    let inj = register_keep_awake(&reg, Arc::new(|| false), None).unwrap();
    let mut cfg = Config::default();
    inj.auto_inject(&mut cfg);
    assert_eq!(cfg.session_start.len(), 1);
    assert_eq!(cfg.session_end.len(), 1);
    let exec = Executor::with_registry(Some(&cfg), "", None, Some(Arc::new(reg)));
    for e in [EventType::SESSION_START, EventType::SESSION_END] {
        let mut input = Input {
            session_id: "s".into(),
            ..Default::default()
        };
        let res = exec.dispatch(&ctx(), &e, &mut input).await.unwrap();
        assert!(res.allowed, "{e}");
        assert!(res.failed_hooks.is_empty(), "{e}");
    }
}
