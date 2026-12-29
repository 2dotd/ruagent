//! Port of docker-agent `pkg/session/session_race_test.go`.
//!
//! Go guards `Session` with an internal `mu` and these tests pin that every
//! accessor takes it (run under `-race`). A Rust `Session` is a plain value:
//! shared access goes through [`SharedSession`] (`Arc<RwLock<Session>>`), so
//! the compiler rules out the unsynchronized reads Go guards against. The
//! ports keep each concurrent shape over a `SharedSession` (writers under
//! the write lock, readers under the read lock) and every value assertion.
//!
//! Adaptations: Go's live sub-session pointer can be appended to while the
//! parent is forked; a Rust sub-session is owned by its parent item, so the
//! fork test mutates it through the parent's lock. The in-memory store keeps
//! its own copy of each session rather than Go's shared pointer, so the
//! summaries test compares against the stored session, and the caller's
//! direct `set_title` writes a separate copy.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};
use std::thread;

use ruagent_core::chat::Usage;

use super::branch::{branch_session, fork_session};
use super::store::{InMemorySessionStore, Store};
use super::{Item, Message, Session, SharedSession};

fn shared(s: Session) -> SharedSession {
    Arc::new(RwLock::new(s))
}

/// Runs `n` copies of each closure on their own threads and joins them.
fn spawn_all(n: usize, jobs: Vec<Arc<dyn Fn() + Send + Sync>>) {
    let handles: Vec<_> = (0..n)
        .flat_map(|_| jobs.iter().cloned())
        .map(|job| thread::spawn(move || job()))
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn test_session_attributes_concurrent() {
    let s = shared(Session::new().with_attributes(BTreeMap::from([(
        "daw.workspace_path".to_string(),
        "/workspace".to_string(),
    )])));
    let (a, b, c, d) = (s.clone(), s.clone(), s.clone(), s.clone());
    spawn_all(
        100,
        vec![
            Arc::new(move || {
                a.write()
                    .unwrap()
                    .set_attribute("daw.worktree_id", "worktree")
            }),
            Arc::new(move || {
                let _ = b.read().unwrap().attributes_snapshot();
            }),
            Arc::new(move || c.write().unwrap().delete_attribute("daw.worktree_id")),
            Arc::new(move || {
                serde_json::to_string(&*d.read().unwrap()).expect("marshal");
            }),
        ],
    );
    assert_eq!(
        s.read().unwrap().attributes_snapshot()["daw.workspace_path"],
        "/workspace"
    );
}

#[test]
fn test_add_message_usage_record_concurrent() {
    let s = shared(Session::new());
    let w = s.clone();
    spawn_all(
        100,
        vec![Arc::new(move || {
            let usage = Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            };
            w.write()
                .unwrap()
                .add_message_usage_record("agent", "model", 0.1, Some(&usage));
        })],
    );
    assert_eq!(
        s.read().unwrap().message_usage_history_snapshot().len(),
        100
    );
}

#[test]
fn test_compaction_input_concurrent() {
    let s = shared(Session::new());
    let (w, r) = (s.clone(), s.clone());
    spawn_all(
        100,
        vec![
            Arc::new(move || {
                w.write().unwrap().add_message(Message::user("u"));
            }),
            Arc::new(move || {
                let _ = r.read().unwrap().compaction_input();
            }),
        ],
    );
    // One ApplyCompaction-shaped writer on the same lock.
    s.write()
        .unwrap()
        .apply_compaction(0, 0, Item::summary("snap", 0));
    assert_eq!(s.read().unwrap().messages.len(), 101);
}

#[test]
fn test_add_message_returns_appended_index() {
    let mut s = Session::new();
    assert_eq!(s.add_message(Message::user("a")), 0);
    assert_eq!(s.add_message(Message::user("b")), 1);
}

#[test]
fn test_add_message_concurrent_returns_unique_indices() {
    const N: usize = 200;
    let s = shared(Session::new());
    let handles: Vec<_> = (0..N)
        .map(|_| {
            let s = s.clone();
            thread::spawn(move || s.write().unwrap().add_message(Message::user("u")))
        })
        .collect();
    let mut seen = HashSet::with_capacity(N);
    for h in handles {
        let idx = h.join().unwrap();
        assert!(seen.insert(idx), "duplicate index {idx}");
    }
    assert_eq!(seen.len(), N);
}

#[test]
fn test_branch_session_concurrent() {
    let parent = shared(Session::new().with_user_message("seed"));
    let (w, b, f) = (parent.clone(), parent.clone(), parent.clone());
    spawn_all(
        50,
        vec![
            Arc::new(move || {
                w.write().unwrap().add_message(Message::user("u"));
            }),
            Arc::new(move || {
                branch_session(&b.read().unwrap(), 1).expect("branch_session");
            }),
            Arc::new(move || {
                fork_session(&f.read().unwrap(), 1).expect("fork_session");
            }),
        ],
    );
}

#[test]
fn test_fork_session_concurrent_with_sub_session_mutation() {
    let mut parent = Session::new().with_user_message("seed");
    parent.add_sub_session(Session::new().with_user_message("sub-seed"));
    let parent = shared(parent);
    let (w, f) = (parent.clone(), parent.clone());
    spawn_all(
        50,
        vec![
            Arc::new(move || {
                let mut p = w.write().unwrap();
                let sub = p.messages[1].sub_session.as_mut().expect("sub-session");
                sub.add_message(Message::user("u"));
            }),
            Arc::new(move || {
                fork_session(&f.read().unwrap(), 2).expect("fork_session");
            }),
        ],
    );
    let p = parent.read().unwrap();
    assert_eq!(
        p.messages[1].sub_session.as_ref().unwrap().messages.len(),
        51
    );
}

#[test]
fn test_set_title_and_set_tokens_and_cost() {
    let mut s = Session::new().with_title("initial");
    assert_eq!(s.title_snapshot(), "initial");

    s.set_title("renamed");
    assert_eq!(s.title_snapshot(), "renamed");

    s.set_tokens_and_cost(11, 22, 0.5);
    assert_eq!(s.tokens_and_cost(), (11, 22, 0.5));
}

#[test]
fn test_set_title_set_tokens_and_cost_concurrent() {
    let s = shared(Session::new());
    let handles: Vec<_> = (1..=100i64)
        .flat_map(|n| {
            let jobs: Vec<Box<dyn FnOnce() + Send>> = {
                let (a, b, c, d, e) = (s.clone(), s.clone(), s.clone(), s.clone(), s.clone());
                vec![
                    Box::new(move || a.write().unwrap().set_title("concurrent title")),
                    Box::new(move || {
                        b.write()
                            .unwrap()
                            .set_tokens_and_cost(n, 2 * n, n as f64 / 2.0)
                    }),
                    Box::new(move || {
                        let _ = c.read().unwrap().usage();
                    }),
                    Box::new(move || {
                        let _ = d.read().unwrap().title_snapshot();
                    }),
                    Box::new(move || {
                        let _ = e.read().unwrap().tokens_and_cost();
                    }),
                ]
            };
            jobs.into_iter().map(thread::spawn)
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let (input, output, cost) = s.read().unwrap().tokens_and_cost();
    assert!(
        output == 2 * input && cost == input as f64 / 2.0,
        "torn token/cost triple: input={input} output={output} cost={cost}"
    );
    assert_eq!(s.read().unwrap().title_snapshot(), "concurrent title");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_in_memory_store_granular_updates_concurrent() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = Session::new();
    store.add_session(&sess).await.unwrap();

    let mut tasks = Vec::new();
    for n in 1..=100i64 {
        let (st, id) = (store.clone(), sess.id.clone());
        tasks.push(tokio::spawn(async move {
            st.update_session_tokens(&id, n, n, n as f64).await.unwrap();
        }));
        let (st, id) = (store.clone(), sess.id.clone());
        tasks.push(tokio::spawn(async move {
            st.update_session_title(&id, "concurrent title")
                .await
                .unwrap();
        }));
        let (st, s) = (store.clone(), sess.clone());
        tasks.push(tokio::spawn(async move {
            st.update_session(&s).await.unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_in_memory_store_get_session_summaries_concurrent() {
    let store = Arc::new(InMemorySessionStore::new());
    let sess = shared(Session::new());
    let id = sess.read().unwrap().id.clone();
    let initial = sess.read().unwrap().clone();
    store.add_session(&initial).await.unwrap();

    let mut tasks = Vec::new();
    for n in 1..=100i64 {
        let (st, sid) = (store.clone(), id.clone());
        tasks.push(tokio::spawn(async move {
            st.update_session_title(&sid, "concurrent title")
                .await
                .unwrap();
        }));
        let s = sess.clone();
        tasks.push(tokio::spawn(async move {
            s.write().unwrap().set_title("direct title");
        }));
        let (st, sid) = (store.clone(), id.clone());
        tasks.push(tokio::spawn(async move {
            st.update_session_tokens(&sid, n, n, n as f64)
                .await
                .unwrap();
        }));
        let st = store.clone();
        tasks.push(tokio::spawn(async move {
            st.get_session_summaries().await.unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }

    let summaries = store.get_session_summaries().await.unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].title, "concurrent title");
    let (_, _, want_cost) = store.get_session(&id).await.unwrap().tokens_and_cost();
    assert_eq!(summaries[0].cost, want_cost);
}
