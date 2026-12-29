//! Agent-level ports of docker-agent `pkg/acp/list_test.go`: the
//! `ListSessions` RPC wrapper (admission, store access, wire shape).

use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use ruagent_core::Context;
use ruagent_runtime::session::store::{SqliteSessionStore, Store, Summary};
use ruagent_runtime::session::{Message, Session as RuntimeSession};
use serde_json::{json, Value};
use tokio::io::{duplex, BufReader, BufWriter};

use super::{encode_session_list_cursor, SessionListCursor, SESSION_LIST_PAGE_SIZE};
use crate::agent::Agent;
use crate::sdk::agent::{Agent as SdkAgent, AgentSideConnection};
use crate::sdk::types_gen::{ListSessionsRequest, ListSessionsResponse};
use crate::test_support::{next_response, send_request, SummariesOnlyStore};

fn summary(id: &str, title: &str, working_dir: &str) -> Summary {
    Summary {
        id: id.into(),
        title: title.into(),
        created_at: Utc::now(),
        starred: false,
        num_messages: 0,
        cost: 0.0,
        working_dir: working_dir.into(),
        attributes: Default::default(),
    }
}

fn request(cwd: Option<&str>, cursor: Option<&str>) -> ListSessionsRequest {
    ListSessionsRequest {
        cwd: cwd.map(str::to_string),
        cursor: cursor.map(str::to_string),
        ..Default::default()
    }
}

fn ids(result: &ListSessionsResponse) -> Vec<String> {
    result
        .sessions
        .iter()
        .map(|s| s.session_id.clone())
        .collect()
}

/// Go `TestListSessionsRejectsInvalidParams` (list_test.go:172): every
/// invalid cwd/cursor fails with -32602 before the store is touched, the
/// store error surfaces, and a cancelled context is refused.
#[tokio::test]
async fn rejects_invalid_params_before_store_access() {
    let wd = tempfile::tempdir().unwrap();
    let wd = wd.path().to_str().unwrap().to_string();
    let agent = Agent::new(
        None,
        Default::default(),
        Arc::new(SummariesOnlyStore::failing(
            "must reject before store access",
        )),
    );
    for cwd in [String::new(), "relative".into(), format!("{wd}\0")] {
        let err = agent
            .list_sessions(Context::background(), request(Some(&cwd), None))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602, "cwd {cwd:?}");
    }
    let raws = [
        "",
        "not-base64!",
        "null",
        "{}",
        r#"{"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z"}"#,
        r#"{"v":1,"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a","id":"b"}"#,
        r#"{"v":2,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"invalid","id":"a"}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":""}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a","extra":true}"#,
        r#"{"v":1,"cwd":"","createdAt":"0001-01-01T00:00:00Z","id":"a"} {}"#,
    ];
    for raw in raws {
        let cursor = URL_SAFE_NO_PAD.encode(raw);
        let err = agent
            .list_sessions(Context::background(), request(None, Some(&cursor)))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32602, "cursor {raw:?}");
    }
    let cursor = encode_session_list_cursor(&SessionListCursor {
        version: 1,
        cwd: wd.clone(),
        created_at: super::zero_utc(),
        id: "a".into(),
    })
    .unwrap();
    let err = agent
        .list_sessions(Context::background(), request(None, Some(&cursor)))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("mismatched cwd"), "{err}");

    let err = agent
        .list_sessions(Context::background(), request(None, None))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("must reject before store access"),
        "{err}"
    );

    let ctx = Context::background();
    ctx.cancel.cancel();
    let err = agent
        .list_sessions(ctx, request(None, None))
        .await
        .unwrap_err();
    assert_eq!(err.code, crate::prompt::cancel_error().code);
}

struct Wire {
    writer: BufWriter<tokio::io::DuplexStream>,
    reader: BufReader<tokio::io::DuplexStream>,
    _conn: Arc<AgentSideConnection>,
}

fn wire(agent: Arc<Agent>) -> Wire {
    let (agent_write, client_read) = duplex(1 << 20);
    let (client_write, agent_read) = duplex(1 << 20);
    let conn = Arc::new(AgentSideConnection::new(
        agent.clone(),
        agent_write,
        agent_read,
    ));
    agent.set_agent_connection(&conn);
    Wire {
        writer: BufWriter::new(client_write),
        reader: BufReader::new(client_read),
        _conn: conn,
    }
}

/// Go `TestListSessionsWireMetadata` (list_test.go:240): the wire result
/// omits `updatedAt`, `nextCursor` and empty `additionalDirectories`.
#[tokio::test]
async fn wire_metadata() {
    let wd = tempfile::tempdir().unwrap();
    let wd = wd.path().to_str().unwrap().to_string();
    let store = SummariesOnlyStore::new(vec![summary("known", "title", &wd)]);
    let agent = Arc::new(Agent::new(None, Default::default(), Arc::new(store)));
    let mut w = wire(agent);
    let absent = std::path::Path::new(&wd).join("absent");
    for (i, filter) in [wd.clone(), absent.to_str().unwrap().to_string()]
        .iter()
        .enumerate()
    {
        let id = i as i64;
        send_request(&mut w.writer, id, "session/list", json!({"cwd": filter})).await;
        let resp = next_response(&mut w.reader, id).await;
        let text = resp["result"].to_string();
        assert!(!text.contains("updatedAt"), "{text}");
        assert!(!text.contains("nextCursor"), "{text}");
        assert!(!text.contains("additionalDirectories"), "{text}");
        if i == 1 {
            assert_eq!(resp["result"], json!({"sessions": []}));
        } else {
            assert!(text.contains("known"), "{text}");
        }
    }
}

/// Go `TestListSessionsDoesNotLoadCorruptMessageHistory` (list_test.go:279):
/// a corrupt message payload does not break listing (summaries never read
/// `message_json`).
#[tokio::test]
async fn does_not_load_corrupt_message_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let store = SqliteSessionStore::open(&path).unwrap();
    let work = tempfile::tempdir().unwrap();
    let sess = RuntimeSession::new().with_working_dir(work.path().to_str().unwrap());
    store.add_session(&sess).await.unwrap();
    let id = store
        .add_message(&sess.id, &Message::user("hello"))
        .await
        .unwrap();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE session_items SET message_json = ?1 WHERE id = ?2",
            rusqlite::params!["not-json", id],
        )
        .unwrap();
    }
    let agent = Agent::new(None, Default::default(), Arc::new(store));
    let result = agent
        .list_sessions(Context::background(), request(None, None))
        .await
        .unwrap();
    assert_eq!(ids(&result), vec![sess.id.clone()]);
}

/// Go `TestListSessionsCursorRejectsChangedFilterOnWire` (list_test.go:299):
/// a cursor minted for one cwd filter fails with -32602 on the wire when
/// replayed without it.
#[tokio::test]
async fn cursor_rejects_changed_filter_on_wire() {
    let wd = tempfile::tempdir().unwrap();
    let wd = wd.path().to_str().unwrap().to_string();
    let summaries = (0..=SESSION_LIST_PAGE_SIZE)
        .map(|i| {
            let mut s = summary(&format!("s-{i:03}"), "", &wd);
            s.created_at = super::zero_utc();
            s
        })
        .collect();
    let agent = Arc::new(Agent::new(
        None,
        Default::default(),
        Arc::new(SummariesOnlyStore::new(summaries)),
    ));
    let first = agent
        .list_sessions(Context::background(), request(Some(&wd), None))
        .await
        .unwrap();
    let next = first.next_cursor.expect("full page has a next cursor");
    let mut w = wire(agent);
    send_request(&mut w.writer, 1, "session/list", json!({"cursor": next})).await;
    let resp = next_response(&mut w.reader, 1).await;
    assert_eq!(resp["error"]["code"], Value::from(-32602), "{resp}");
}

/// Edge: a stopped agent refuses listing (Go `beginOperation`).
#[tokio::test]
async fn stopped_agent_refuses_listing() {
    let agent = Agent::new(
        None,
        Default::default(),
        Arc::new(SummariesOnlyStore::default()),
    );
    agent.stop(&Context::background()).await.unwrap();
    let err = agent
        .list_sessions(Context::background(), request(None, None))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("agent stopped"), "{err}");
}
