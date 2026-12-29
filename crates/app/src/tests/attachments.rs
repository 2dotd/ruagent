//! Ports of docker-agent `pkg/app/app_test.go`: `TestApp_DropAttachedFile`,
//! `TestResolveAttachedFile_RelativePath`,
//! `TestApp_SubscribeWith_FanOutToMultipleSubscribers`.

use std::path::Path;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, RwLock};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::Event;
use ruagent_runtime::session::store::{InMemorySessionStore, Store};
use ruagent_runtime::session::{Session, SharedSession};

use super::support::{new_app, wait_until, WAIT};
use crate::app::{resolve_attached_file, App, Opt};
use crate::mock::MockRuntime;

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
        .block_on(f)
}

fn p(dir: &Path, parts: &[&str]) -> String {
    let mut path = dir.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn app_with_attachments(
    store: Option<Arc<InMemorySessionStore>>,
    paths: &[String],
) -> (Arc<App>, SharedSession) {
    let session = Session::new().with_attached_files(paths);
    let mut rt = MockRuntime::new();
    if let Some(store) = store {
        block(store.add_session(&session)).expect("seed the session into the store");
        rt = rt.with_store(store);
    }
    let sess = Arc::new(RwLock::new(session));
    let app = App::new(
        &Context::background(),
        Arc::new(rt),
        Arc::clone(&sess),
        Vec::<Opt>::new(),
    );
    (app, sess)
}

fn attached(sess: &SharedSession) -> Vec<String> {
    sess.read()
        .expect("session lock poisoned")
        .attached_files_snapshot()
}

/// Go `TestApp_DropAttachedFile/drops by exact path and syncs the store`.
#[test]
fn drop_attached_file_by_exact_path_syncs_store() {
    let dir = tempfile::tempdir().unwrap();
    let foo = p(dir.path(), &["foo.go"]);
    let bar = p(dir.path(), &["bar.go"]);
    let store = Arc::new(InMemorySessionStore::new());
    let (app, sess) = app_with_attachments(Some(Arc::clone(&store)), &[foo.clone(), bar.clone()]);

    let ctx = Context::background();
    let dropped = app.drop_attached_file(&ctx, &foo).unwrap();
    assert_eq!(dropped, foo);
    assert_eq!(attached(&sess), vec![bar.clone()]);

    let id = sess.read().unwrap().id.clone();
    let stored = block(store.get_session(&id)).unwrap();
    assert_eq!(stored.attached_files_snapshot(), vec![bar]);
}

/// Go `TestApp_DropAttachedFile/drops by unique base name`.
#[test]
fn drop_attached_file_by_unique_base_name() {
    let dir = tempfile::tempdir().unwrap();
    let foo = p(dir.path(), &["dir", "foo.go"]);
    let bar = p(dir.path(), &["dir", "bar.go"]);
    let (app, sess) = app_with_attachments(None, &[foo.clone(), bar.clone()]);
    let dropped = app
        .drop_attached_file(&Context::background(), "foo.go")
        .unwrap();
    assert_eq!(dropped, foo);
    assert_eq!(attached(&sess), vec![bar]);
}

/// Go `TestApp_DropAttachedFile/rejects ambiguous base names`.
#[test]
fn drop_attached_file_rejects_ambiguous_base_names() {
    let dir = tempfile::tempdir().unwrap();
    let (app, sess) = app_with_attachments(
        None,
        &[
            p(dir.path(), &["a", "foo.go"]),
            p(dir.path(), &["b", "foo.go"]),
        ],
    );
    let err = app
        .drop_attached_file(&Context::background(), "foo.go")
        .unwrap_err();
    assert!(
        err.to_string().contains("matches 2 attached files"),
        "{err}"
    );
    assert_eq!(attached(&sess).len(), 2);
}

/// Go `TestApp_DropAttachedFile/rejects unknown files and blank input`.
#[test]
fn drop_attached_file_rejects_unknown_and_blank() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = app_with_attachments(None, &[p(dir.path(), &["foo.go"])]);
    let ctx = Context::background();
    let err = app
        .drop_attached_file(&ctx, &p(dir.path(), &["other.go"]))
        .unwrap_err();
    assert!(err.to_string().contains("not attached"), "{err}");
    let err = app.drop_attached_file(&ctx, "   ").unwrap_err();
    assert!(err.to_string().contains("no file specified"), "{err}");
}

/// Go `TestApp_DropAttachedFile/reports when nothing is attached`.
#[test]
fn drop_attached_file_reports_nothing_attached() {
    let (app, _) = app_with_attachments(None, &[]);
    let err = app
        .drop_attached_file(&Context::background(), "foo.go")
        .unwrap_err();
    assert!(err.to_string().contains("no files are attached"), "{err}");
}

// Go subtest "returns error when no session": skipped — the session field
// is non-nullable (ledger DEVIATIONS).

/// Go `TestResolveAttachedFile_RelativePath`.
#[test]
fn resolve_attached_file_relative_path() {
    let abs = std::path::absolute("notes.md")
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let resolved = resolve_attached_file(std::slice::from_ref(&abs), "notes.md").unwrap();
    assert_eq!(resolved, abs);
}

/// Go `TestApp_SubscribeWith_FanOutToMultipleSubscribers`.
#[test]
fn subscribe_with_fan_out_to_multiple_subscribers() {
    let ctx = Context::background().child();
    let app = new_app(&Context::background());

    let mut receivers = Vec::new();
    let mut cancels = Vec::new();
    for _ in 0..2 {
        let sub_ctx = ctx.child();
        let (tx, rx) = std_mpsc::sync_channel::<Event>(16);
        let sub_app = Arc::clone(&app);
        let thread_ctx = sub_ctx.clone();
        std::thread::spawn(move || {
            sub_app.subscribe_with(&thread_ctx, move |e| {
                let _ = tx.try_send(e);
            })
        });
        receivers.push(rx);
        cancels.push(sub_ctx);
    }
    wait_until(|| app.registry.len() == 2, "both subscribers to register");

    app.send_event(
        &ctx,
        Event::SessionTitle {
            ctx: AgentContext::new(""),
            session_id: "sess".into(),
            title: "hello".into(),
            version: 0,
            source: String::new(),
        },
    );
    for rx in receivers {
        let msg = rx
            .recv_timeout(WAIT)
            .expect("subscriber did not receive event");
        let Event::SessionTitle { title, .. } = msg else {
            panic!("expected SessionTitle, got {msg:?}");
        };
        assert_eq!(title, "hello");
    }
    for c in cancels {
        c.cancel.cancel();
    }
}
