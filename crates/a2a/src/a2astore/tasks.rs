//! Port of `pkg/a2a/a2astore/tasks.go` plus the a2asrv `taskstore` API types
//! (`TaskVersion`, `StoredTask`, `UpdateRequest`, sentinels).
//!
//! [`TaskStore`] is a SQLite-backed `taskstore.Store` sharing its database
//! with the [`crate::a2astore::Store`] it was obtained from. It mirrors the
//! SDK's in-memory semantics: the owner is recorded on Create and an
//! ownership mismatch reads as `a2a.ErrTaskNotFound` (A2A spec §3.3.2).

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use crate::ctx::Ctxt;
use crate::error::{A2aError, ErrorKind};
use crate::types::{ListTasksRequest, ListTasksResponse, Message, MessageRole, Part, Task, TaskState, TaskStatus};

/// Go `taskstore.TaskVersion` (int64 newtype).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct TaskVersion(pub i64);

/// Go `taskstore.TaskVersionMissing`.
pub const TASK_VERSION_MISSING: TaskVersion = TaskVersion(0);

impl TaskVersion {
    /// Go `TaskVersion.After`: every state is "latest" when the version is
    /// not tracked.
    pub fn after(self, other: TaskVersion) -> bool {
        if other == TASK_VERSION_MISSING {
            return true;
        }
        if self == TASK_VERSION_MISSING {
            return false;
        }
        other < self
    }
}

/// Go `taskstore.ErrTaskAlreadyExists`.
#[derive(Debug, thiserror::Error)]
#[error("task already exists")]
pub struct TaskAlreadyExists;

/// Go `taskstore.ErrConcurrentModification`.
#[derive(Debug, thiserror::Error)]
#[error("concurrent modification")]
pub struct ConcurrentModification;

/// Go `taskstore.StoredTask`.
#[derive(Debug, Clone)]
pub struct StoredTask {
    pub task: Task,
    pub version: TaskVersion,
    /// Identity of the task owner (set by the Authenticator on Create).
    pub user: String,
}

/// Go `taskstore.UpdateRequest`. Deviation: Go also carries `Event` and
/// `PrevTask`; this store (and the handler port) never reads them, so they
/// are omitted (docs/port/a2a.md).
#[derive(Debug, Clone)]
pub struct UpdateRequest {
    pub task: Task,
    /// When non-zero, the update is rejected with
    /// [`ConcurrentModification`] unless the stored version matches.
    pub prev_version: TaskVersion,
}

/// Go `taskstore.Authenticator`: resolves the caller identity.
pub type Authenticator = Arc<dyn Fn(&Ctxt) -> Result<String, anyhow::Error> + Send + Sync>;

/// Injectable clock (Go `TaskStore.now func() time.Time`; tests swap it).
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

fn default_clock() -> Clock {
    Arc::new(Utc::now)
}

/// Go `TaskStore`.
pub struct TaskStore {
    db: Arc<Mutex<Connection>>,
    auth: Authenticator,
    pub now: Clock,
}

impl TaskStore {
    pub(super) fn new(db: Arc<Mutex<Connection>>, auth: Option<Authenticator>) -> Self {
        let auth = auth.unwrap_or_else(|| Arc::new(|_| Ok(String::new())));
        Self {
            db,
            auth,
            now: default_clock(),
        }
    }

    /// Go `TaskStore.user`: wraps auth failures.
    fn user(&self, ctx: &Ctxt) -> Result<String, anyhow::Error> {
        (self.auth)(ctx).map_err(|e| anyhow::anyhow!("taskstore auth failed: {e}"))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, anyhow::Error> {
        self.db
            .lock()
            .map_err(|e| anyhow::anyhow!("a2a store mutex poisoned: {e}"))
    }

    /// Go `TaskStore.Create`.
    pub fn create(&self, ctx: &Ctxt, task: &Task) -> Result<TaskVersion, anyhow::Error> {
        let row = encode_task(task)?;
        let user = self.user(ctx)?;

        const INSERT: &str = "
INSERT INTO a2a_tasks (task_id, context_id, owner, state, status_ts, version, updated_at, data)
VALUES (?, ?, ?, ?, ?, 1, ?, ?)
ON CONFLICT(task_id) DO NOTHING;";

        let conn = self.lock()?;
        let n = conn
            .execute(
                INSERT,
                params![
                    task.id,
                    task.context_id,
                    user,
                    row.state,
                    row.status_ts,
                    now_nanos(&(self.now)()),
                    row.data,
                ],
            )
            .map_err(|e| anyhow::anyhow!("failed to create task: {e}"))?;
        if n == 0 {
            return Err(anyhow::Error::new(TaskAlreadyExists));
        }
        Ok(TaskVersion(1))
    }

    /// Go `TaskStore.Update`: the version check and bump happen in a single
    /// statement so concurrent writers cannot both win.
    pub fn update(&self, ctx: &Ctxt, req: &UpdateRequest) -> Result<TaskVersion, anyhow::Error> {
        let row = encode_task(&req.task)?;
        let user = self.user(ctx)?;

        const UPDATE: &str = "
UPDATE a2a_tasks
SET context_id = ?, state = ?, status_ts = ?, data = ?, updated_at = ?, version = version + 1
WHERE task_id = ? AND owner = ? AND (? = 0 OR version = ?)
RETURNING version;";

        let prev = req.prev_version.0;
        let conn = self.lock()?;
        let result = conn.query_row(
            UPDATE,
            params![
                req.task.context_id,
                row.state,
                row.status_ts,
                row.data,
                now_nanos(&(self.now)()),
                req.task.id,
                user,
                prev,
                prev,
            ],
            |r| r.get::<_, i64>(0),
        );
        match result {
            Ok(version) => Ok(TaskVersion(version)),
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                let owner: Result<Option<String>, rusqlite::Error> = conn
                    .query_row(
                        "SELECT owner FROM a2a_tasks WHERE task_id = ?;",
                        params![req.task.id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional();
                match owner {
                    Ok(None) => Err(task_not_found()),
                    Ok(Some(o)) if o != user => Err(task_not_found()),
                    Ok(Some(_)) => Err(anyhow::Error::new(ConcurrentModification)),
                    Err(e) => Err(anyhow::anyhow!("failed to update task: {e}")),
                }
            }
            Err(e) => Err(anyhow::anyhow!("failed to update task: {e}")),
        }
    }

    /// Go `TaskStore.Get`.
    pub fn get(&self, ctx: &Ctxt, task_id: &str) -> Result<StoredTask, anyhow::Error> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT data, owner, version FROM a2a_tasks WHERE task_id = ?;",
                params![task_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
            )
            .optional();
        let (data, owner, version) = match row {
            Ok(Some(r)) => r,
            Ok(None) => return Err(task_not_found()),
            Err(e) => return Err(anyhow::anyhow!("failed to get task: {e}")),
        };

        let user = self.user(ctx)?;
        if owner != user {
            return Err(task_not_found());
        }

        let task = decode_task(&data)?;
        Ok(StoredTask {
            task,
            version: TaskVersion(version),
            user: owner,
        })
    }

    /// Go `TaskStore.List`: tasks are ordered by last update, newest first,
    /// like the SDK's in-memory store.
    pub fn list(&self, ctx: &Ctxt, req: &ListTasksRequest) -> Result<ListTasksResponse, anyhow::Error> {
        // Go: `user, err := s.auth(ctx); if user == "" || err != nil` — the
        // raw authenticator, not the wrapped `user`.
        let user = (self.auth)(ctx).unwrap_or_default();
        if user.is_empty() {
            return Err(A2aError::kind_only(ErrorKind::Unauthenticated).into_anyhow());
        }

        let page_size = if req.page_size == 0 {
            DEFAULT_LIST_PAGE_SIZE
        } else if req.page_size < 1 || req.page_size > MAX_LIST_PAGE_SIZE {
            return Err(A2aError::new(
                ErrorKind::InvalidRequest,
                format!(
                    "page size must be between 1 and {MAX_LIST_PAGE_SIZE} inclusive, got {}: {}",
                    req.page_size,
                    ErrorKind::InvalidRequest.text()
                ),
            )
            .into_anyhow());
        } else {
            req.page_size
        };

        let mut filter = vec!["owner = ?".to_string()];
        let mut args: Vec<String> = vec![user.clone()];
        if !req.context_id.is_empty() {
            filter.push("context_id = ?".into());
            args.push(req.context_id.clone());
        }
        if req.status != TaskState::Unspecified {
            filter.push("state = ?".into());
            args.push(req.status.as_str().to_string());
        }
        let mut ts_after: Option<i64> = None;
        if let Some(ts) = req.status_timestamp_after {
            filter.push("(status_ts IS NULL OR status_ts >= ?)".into());
            ts_after = ts.timestamp_nanos_opt();
        }
        let where_sql = filter.join(" AND ");

        let conn = self.lock()?;
        let count_params = str_params(&args, ts_after);
        let total: i32 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM a2a_tasks WHERE {where_sql}"),
                to_refs(&count_params).as_slice(),
                |r| r.get(0),
            )
            .map_err(|e| anyhow::anyhow!("failed to count tasks: {e}"))?;

        let mut page_where = where_sql.clone();
        let mut page_args: Vec<rusqlite::types::Value> =
            args.iter().map(|s| rusqlite::types::Value::Text(s.clone())).collect();
        if !req.page_token.is_empty() {
            let (cursor_time, cursor_id) = decode_page_token(&req.page_token)?;
            page_where.push_str(" AND (updated_at < ? OR (updated_at = ? AND task_id < ?))");
            page_args.push(rusqlite::types::Value::Integer(cursor_time));
            page_args.push(rusqlite::types::Value::Integer(cursor_time));
            page_args.push(rusqlite::types::Value::Text(cursor_id));
        }
        page_args.push(rusqlite::types::Value::Integer(i64::from(page_size) + 1));

        let mut page = list_page(&conn, &page_where, &page_args)?;

        let mut next_page_token = String::new();
        if page.len() > page_size as usize {
            page.truncate(page_size as usize);
            let last = page.last().expect("page non-empty");
            next_page_token = encode_page_token(last.updated_at, &last.task_id);
        }

        let history_length = req.history_length.unwrap_or(DEFAULT_LIST_HISTORY_LENGTH);
        let mut tasks = Vec::with_capacity(page.len());
        for l in &page {
            let mut task = decode_task(&l.data)?;
            if history_length <= 0 {
                task.history = Vec::new();
            } else if task.history.len() > history_length as usize {
                let start = task.history.len() - history_length as usize;
                task.history = task.history[start..].to_vec();
            }
            if !req.include_artifacts {
                // Go sets Artifacts = nil; Rust uses the empty vec (both
                // omit/null on the wire — see docs/port/a2a.md).
                task.artifacts = Vec::new();
            }
            tasks.push(task);
        }

        Ok(ListTasksResponse {
            tasks,
            total_size: total,
            page_size,
            next_page_token,
        })
    }
}

const DEFAULT_LIST_PAGE_SIZE: i32 = 50;
const MAX_LIST_PAGE_SIZE: i32 = 100;
const DEFAULT_LIST_HISTORY_LENGTH: i32 = 100;

fn task_not_found() -> anyhow::Error {
    A2aError::kind_only(ErrorKind::TaskNotFound).into_anyhow()
}

fn now_nanos(t: &DateTime<Utc>) -> i64 {
    t.timestamp_nanos_opt().unwrap_or(0)
}

/// Go `taskRow`.
struct TaskRow {
    data: String,
    state: String,
    status_ts: Option<i64>,
}

/// Go `encodeTask`.
fn encode_task(task: &Task) -> Result<TaskRow, anyhow::Error> {
    let data = serde_json::to_string(task)
        .map_err(|e| anyhow::anyhow!("failed to encode task: {e}"))?;
    let mut row = TaskRow {
        data,
        state: task.status.state.as_str().to_string(),
        status_ts: None,
    };
    if let Some(ts) = task.status.timestamp {
        row.status_ts = ts.timestamp_nanos_opt();
    }
    Ok(row)
}

/// Go `decodeTask`.
fn decode_task(data: &str) -> Result<Task, anyhow::Error> {
    serde_json::from_str(data).map_err(|e| anyhow::anyhow!("failed to decode task: {e}"))
}

/// Go `listedTask`.
struct ListedTask {
    data: String,
    task_id: String,
    updated_at: i64,
}

/// Go `listPage`: collects rows before decoding. (Go collects because
/// MaxOpenConns=1 forbids other queries while rows are open; the Rust
/// `Mutex<Connection>` serialises the same way and `query_map` collects
/// eagerly.)
fn list_page(
    conn: &Connection,
    where_sql: &str,
    args: &[rusqlite::types::Value],
) -> Result<Vec<ListedTask>, anyhow::Error> {
    // where_sql is built from constant fragments; values are bound parameters.
    let query = format!(
        "SELECT data, task_id, updated_at FROM a2a_tasks WHERE {where_sql} \
         ORDER BY updated_at DESC, task_id DESC LIMIT ?"
    );
    let mut stmt = conn
        .prepare(&query)
        .map_err(|e| anyhow::anyhow!("failed to list tasks: {e}"))?;
    let refs = to_refs(args);
    let rows = stmt
        .query_map(refs.as_slice(), |row| {
            Ok(ListedTask {
                data: row.get(0)?,
                task_id: row.get(1)?,
                updated_at: row.get(2)?,
            })
        })
        .map_err(|e| anyhow::anyhow!("failed to list tasks: {e}"))?;
    let mut page = Vec::new();
    for row in rows {
        let l = row.map_err(|e| anyhow::anyhow!("failed to scan task: {e}"))?;
        page.push(l);
    }
    Ok(page)
}

/// Go `encodePageToken`: base64url("updatedAt_taskID").
fn encode_page_token(updated_at: i64, task_id: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE
        .encode(format!("{updated_at}_{task_id}"))
}

/// Go `decodePageToken`.
fn decode_page_token(token: &str) -> Result<(i64, String), anyhow::Error> {
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::URL_SAFE
        .decode(token)
        .map_err(|_| A2aError::kind_only(ErrorKind::ParseError).into_anyhow())?;
    let decoded = String::from_utf8_lossy(&decoded).into_owned();
    let (ts, task_id) = decoded
        .split_once('_')
        .ok_or_else(|| A2aError::kind_only(ErrorKind::ParseError).into_anyhow())?;
    let updated_at: i64 = ts
        .parse()
        .map_err(|_| A2aError::kind_only(ErrorKind::ParseError).into_anyhow())?;
    Ok((updated_at, task_id.to_string()))
}

/// rusqlite params from string args + optional ts (mixed types defeat the
/// `params!` macro, so values are collected as owned [`Value`]s).
fn str_params(args: &[String], ts_after: Option<i64>) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value;
    let mut out: Vec<Value> = args.iter().map(|s| Value::Text(s.clone())).collect();
    if let Some(ts) = ts_after {
        out.push(Value::Integer(ts));
    }
    out
}

/// `Params` is implemented for `&[&dyn ToSql]`; borrow the owned values.
fn to_refs(params: &[rusqlite::types::Value]) -> Vec<&dyn rusqlite::types::ToSql> {
    params
        .iter()
        .map(|v| v as &dyn rusqlite::types::ToSql)
        .collect()
}

impl super::Store {
    /// Go `Store.FailInterrupted`: marks tasks a previous process left
    /// submitted, working or waiting for input as failed: their execution (or
    /// the paused run an input would resume, held in memory) died with it, so
    /// clients would otherwise wait forever. Returns the updated tasks.
    pub fn fail_interrupted(&self, reason: &str) -> Result<Vec<Task>, anyhow::Error> {
        let mut conn = self
            .db
            .lock()
            .map_err(|e| anyhow::anyhow!("a2a store mutex poisoned: {e}"))?;
        let mut tx = conn
            .transaction()
            .map_err(|e| anyhow::anyhow!("failed to recover interrupted tasks: {e}"))?;

        let tasks = interrupted_tasks(&mut tx)?;
        let now = Utc::now();
        let mut updated = Vec::with_capacity(tasks.len());
        for mut task in tasks {
            task.status = TaskStatus {
                state: TaskState::Failed,
                message: Some(Box::new(Message::for_task(
                    MessageRole::Agent,
                    &task.task_info(),
                    vec![Part::text(reason)],
                ))),
                timestamp: Some(now),
            };
            let row = encode_task(&task)?;
            tx.execute(
                "
UPDATE a2a_tasks SET state = ?, status_ts = ?, data = ?, updated_at = ?, version = version + 1
WHERE task_id = ?;",
                params![row.state, row.status_ts, row.data, now_nanos(&now), task.id],
            )
            .map_err(|e| anyhow::anyhow!("failed to fail interrupted task: {e}"))?;
            updated.push(task);
        }
        tx.commit()
            .map_err(|e| anyhow::anyhow!("failed to recover interrupted tasks: {e}"))?;
        Ok(updated)
    }
}

/// Go `interruptedTasks`.
fn interrupted_tasks(tx: &mut rusqlite::Transaction<'_>) -> Result<Vec<Task>, anyhow::Error> {
    let mut stmt = tx
        .prepare("SELECT data FROM a2a_tasks WHERE state IN (?, ?, ?);")
        .map_err(|e| anyhow::anyhow!("failed to list interrupted tasks: {e}"))?;
    let rows = stmt
        .query_map(
            params![
                TaskState::Submitted.as_str(),
                TaskState::Working.as_str(),
                TaskState::InputRequired.as_str()
            ],
            |r| r.get::<_, String>(0),
        )
        .map_err(|e| anyhow::anyhow!("failed to list interrupted tasks: {e}"))?;
    let mut tasks = Vec::new();
    for row in rows {
        let data = row.map_err(|e| anyhow::anyhow!("failed to scan interrupted task: {e}"))?;
        tasks.push(decode_task(&data)?);
    }
    Ok(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a2astore::Store;
    use crate::error::ErrorKind;
    use crate::types::{Artifact, Message, MessageRole, Part};
    use pretty_assertions::assert_eq;

    /// Go `testAuth`: reads the user from the context.
    fn test_auth() -> Authenticator {
        Arc::new(|ctx: &Ctxt| Ok(ctx.user.clone().unwrap_or_default()))
    }

    /// Go `asUser(ctx, "alice")`.
    fn as_user(user: &str) -> Ctxt {
        Ctxt::new().with_user(user)
    }

    /// Go `newTestStore` + `newTestTasks`.
    fn new_test_tasks() -> (tempfile::TempDir, Store, TaskStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let tasks = store.tasks(Some(test_auth()));
        (dir, store, tasks)
    }

    /// Go `newTask`.
    fn new_task(id: &str, context_id: &str, state: TaskState) -> Task {
        Task {
            id: id.to_string(),
            context_id: context_id.to_string(),
            status: TaskStatus {
                state,
                ..Default::default()
            },
            history: vec![Message::new(MessageRole::User, vec![Part::text("hi")])],
            artifacts: vec![Artifact {
                artifact_id: "art".into(),
                parts: vec![Part::text("out")],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn is_task_not_found(err: &anyhow::Error) -> bool {
        matches!(
            A2aError::from_chain(err).map(|e| e.kind),
            Some(ErrorKind::TaskNotFound)
        )
    }

    /// Go `TestTaskCreateGetRoundTrip`.
    #[test]
    fn task_create_get_round_trip() {
        let (_dir, store, s) = new_test_tasks();
        let ctx = as_user("alice");

        let task = new_task("t1", "c1", TaskState::Working);
        let version = s.create(&ctx, &task).unwrap();
        assert_eq!(version, TaskVersion(1));

        let got = s.get(&ctx, "t1").unwrap();
        assert_eq!(got.task, task);
        assert_eq!(got.version, TaskVersion(1));
        assert_eq!(got.user, "alice");

        let err = s.create(&ctx, &task).unwrap_err();
        assert!(err.downcast_ref::<TaskAlreadyExists>().is_some(), "{err:?}");
        store.close().unwrap();
    }

    /// Go `TestTaskOwnershipIsMasked`.
    #[test]
    fn task_ownership_is_masked() {
        let (_dir, store, s) = new_test_tasks();
        let alice = as_user("alice");
        let bob = as_user("bob");

        s.create(&alice, &new_task("t1", "c1", TaskState::Working)).unwrap();

        assert!(is_task_not_found(&s.get(&bob, "t1").unwrap_err()));
        assert!(is_task_not_found(
            &s.update(
                &bob,
                &UpdateRequest {
                    task: new_task("t1", "c1", TaskState::Completed),
                    prev_version: TASK_VERSION_MISSING,
                },
            )
            .unwrap_err()
        ));
        store.close().unwrap();
    }

    /// Go `TestTaskUpdateVersioning`.
    #[test]
    fn task_update_versioning() {
        let (_dir, store, s) = new_test_tasks();
        let ctx = as_user("alice");

        assert!(is_task_not_found(
            &s.update(
                &ctx,
                &UpdateRequest {
                    task: new_task("missing", "c1", TaskState::Working),
                    prev_version: TASK_VERSION_MISSING,
                },
            )
            .unwrap_err()
        ));

        let v1 = s.create(&ctx, &new_task("t1", "c1", TaskState::Working)).unwrap();

        let v2 = s
            .update(
                &ctx,
                &UpdateRequest {
                    task: new_task("t1", "c1", TaskState::Completed),
                    prev_version: v1,
                },
            )
            .unwrap();
        assert!(v2.after(v1));

        let err = s
            .update(
                &ctx,
                &UpdateRequest {
                    task: new_task("t1", "c1", TaskState::Failed),
                    prev_version: v1,
                },
            )
            .unwrap_err();
        assert!(err.downcast_ref::<ConcurrentModification>().is_some(), "{err:?}");

        let v3 = s
            .update(
                &ctx,
                &UpdateRequest {
                    task: new_task("t1", "c1", TaskState::Failed),
                    prev_version: TASK_VERSION_MISSING,
                },
            )
            .expect("a missing PrevVersion skips the check");
        assert!(v3.after(v2));

        let got = s.get(&ctx, "t1").unwrap();
        assert_eq!(got.task.status.state, TaskState::Failed);
        assert_eq!(got.version, v3);
        store.close().unwrap();
    }

    /// Go `TestTaskListFiltersAndPaginates`.
    #[test]
    fn task_list_filters_and_paginates() {
        let (_dir, store, mut s) = new_test_tasks();
        // Go swaps s.now with a clock advancing one second per call.
        let clock = Arc::new(Mutex::new(
            DateTime::parse_from_rfc3339("2023-11-14T22:13:20Z")
                .unwrap()
                .with_timezone(&Utc),
        ));
        let clock2 = Arc::clone(&clock);
        s.now = Arc::new(move || {
            let mut c = clock2.lock().unwrap();
            *c += chrono::Duration::seconds(1);
            *c
        });
        let alice = as_user("alice");

        for (id, ctx_id, state) in [
            ("t1", "c1", TaskState::Completed),
            ("t2", "c1", TaskState::Working),
            ("t3", "c2", TaskState::Completed),
        ] {
            s.create(&alice, &new_task(id, ctx_id, state)).unwrap();
        }
        s.create(&as_user("bob"), &new_task("t4", "c1", TaskState::Completed))
            .unwrap();

        // No user: unauthenticated.
        let err = s.list(&Ctxt::new(), &ListTasksRequest::default()).unwrap_err();
        assert!(
            matches!(A2aError::from_chain(&err).map(|e| e.kind), Some(ErrorKind::Unauthenticated)),
            "{err:?}"
        );

        let page1 = s
            .list(&alice, &ListTasksRequest {
                page_size: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page1.total_size, 3);
        assert_eq!(page1.tasks.len(), 2);
        assert_eq!(page1.tasks[0].id, "t3", "newest first");
        assert_eq!(page1.tasks[1].id, "t2");
        assert!(page1.tasks[0].artifacts.is_empty(), "artifacts excluded by default");
        assert!(!page1.next_page_token.is_empty());

        let page2 = s
            .list(&alice, &ListTasksRequest {
                page_size: 2,
                page_token: page1.next_page_token.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page2.tasks.len(), 1);
        assert_eq!(page2.tasks[0].id, "t1");
        assert!(page2.next_page_token.is_empty());

        let filtered = s
            .list(&alice, &ListTasksRequest {
                context_id: "c1".into(),
                status: TaskState::Completed,
                include_artifacts: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(filtered.tasks.len(), 1);
        assert_eq!(filtered.tasks[0].id, "t1");
        assert!(!filtered.tasks[0].artifacts.is_empty());

        let err = s
            .list(&alice, &ListTasksRequest {
                page_size: 101,
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            matches!(A2aError::from_chain(&err).map(|e| e.kind), Some(ErrorKind::InvalidRequest)),
            "{err:?}"
        );
        let err = s
            .list(&alice, &ListTasksRequest {
                page_token: "!!".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            matches!(A2aError::from_chain(&err).map(|e| e.kind), Some(ErrorKind::ParseError)),
            "{err:?}"
        );
        store.close().unwrap();
    }

    /// Go `TestFailInterrupted`.
    #[test]
    fn fail_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(dir.path()).unwrap();
        let ctx = as_user("alice");
        let tasks = s.tasks(Some(test_auth()));

        let states = [
            ("submitted", TaskState::Submitted),
            ("working", TaskState::Working),
            ("input", TaskState::InputRequired),
            ("completed", TaskState::Completed),
        ];
        for (id, state) in states {
            tasks.create(&ctx, &new_task(id, "c1", state)).unwrap();
        }

        let failed = s.fail_interrupted("restarted").unwrap();
        let mut ids: Vec<&str> = failed.iter().map(|t| t.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec!["input", "submitted", "working"]);

        for (id, before) in states {
            let got = tasks.get(&ctx, id).unwrap();
            if id != "completed" {
                assert_eq!(got.task.status.state, TaskState::Failed);
                assert_eq!(got.version, TaskVersion(2));
                assert_eq!(got.user, "alice");
                let msg = got.task.status.message.expect("status message set");
                assert_eq!(msg.role, MessageRole::Agent);
                assert_eq!(msg.parts[0].text_content(), "restarted");
                assert_eq!(msg.task_id, id);
            } else {
                assert_eq!(got.task.status.state, before);
            }
        }

        let again = s.fail_interrupted("restarted").unwrap();
        assert!(again.is_empty());
        s.close().unwrap();
    }

    /// Go `TestTaskPersistenceAcrossReopen`.
    #[test]
    fn task_persistence_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = as_user("alice");

        let s1 = Store::new(dir.path()).unwrap();
        s1.tasks(Some(test_auth()))
            .create(&ctx, &new_task("t1", "c1", TaskState::InputRequired))
            .unwrap();
        s1.close().unwrap();

        let s2 = Store::new(dir.path()).unwrap();
        let got = s2.tasks(Some(test_auth())).get(&ctx, "t1").unwrap();
        assert_eq!(got.task.status.state, TaskState::InputRequired);
        assert_eq!(got.user, "alice");
        s2.close().unwrap();
    }
}
