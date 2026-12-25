//! Port of `pkg/a2a/a2astore/push.go`: the push-config CRUD half of
//! [`crate::a2astore::Store`] (Go `push.ConfigStore`).

use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

use crate::types::{PushAuthInfo, PushConfig};

/// Go `push.ErrPushConfigNotFound`.
#[derive(Debug, thiserror::Error)]
#[error("push config not found")]
pub struct PushConfigNotFound;

/// Go `validateConfig`: rejects configs the sender could never deliver to,
/// reporting `a2a.ErrInvalidParams` like the SDK's in-memory store.
fn validate_config(config: Option<&PushConfig>) -> Result<(), anyhow::Error> {
    let a2a_err = |detail: &str| {
        crate::error::A2aError::new(
            crate::error::ErrorKind::InvalidParams,
            format!(
                "{}: {detail}",
                crate::error::ErrorKind::InvalidParams.text()
            ),
        )
        .into_anyhow()
    };
    let Some(config) = config else {
        return Err(a2a_err("push config cannot be nil"));
    };
    if config.url.is_empty() {
        return Err(a2a_err("push config endpoint cannot be empty"));
    }
    // Don't wrap the parse error: it embeds the URL, which may carry secrets.
    // Destination IP checks happen at dial time in the sender. Go's
    // net/url semantics differ from the `url` crate here (see gourl.rs).
    let u = crate::gourl::parse(&config.url)
        .map_err(|_| a2a_err("invalid push config endpoint URL"))?;
    if u.scheme != "http" && u.scheme != "https" {
        return Err(a2a_err("push config endpoint URL must use http or https"));
    }
    if u.host.is_empty() || u.hostname.is_empty() {
        return Err(a2a_err("push config endpoint URL must include a host"));
    }
    Ok(())
}

/// Go `buildConfig`: reconstructing the optional Auth block only when
/// authentication details were stored.
fn build_config(
    task_id: &str,
    config_id: &str,
    u: &str,
    token: &str,
    tenant: &str,
    scheme: &str,
    credentials: &str,
) -> PushConfig {
    let mut config = PushConfig {
        task_id: task_id.to_string(),
        id: config_id.to_string(),
        url: u.to_string(),
        token: token.to_string(),
        tenant: tenant.to_string(),
        ..Default::default()
    };
    if !scheme.is_empty() || !credentials.is_empty() {
        config.auth = Some(PushAuthInfo {
            scheme: scheme.to_string(),
            credentials: credentials.to_string(),
        });
    }
    config
}

fn lock_db(db: &Mutex<Connection>) -> Result<std::sync::MutexGuard<'_, Connection>, anyhow::Error> {
    db.lock().map_err(|e| anyhow::anyhow!("a2a store mutex poisoned: {e}"))
}

impl super::Store {
    /// Go `Save`: creates or updates a push configuration for a task. When
    /// `config.id` is empty a time-ordered UUIDv7 is generated so a task can
    /// carry multiple callbacks. Returns a copy of the stored configuration
    /// (Go `scanCopy`; Rust ownership makes the copy free).
    pub fn save(
        &self,
        task_id: &str,
        config: Option<&PushConfig>,
    ) -> Result<PushConfig, anyhow::Error> {
        validate_config(config)?;
        let mut saved = config.cloned().unwrap_or_default();
        saved.task_id = task_id.to_string();
        if saved.id.is_empty() {
            saved.id = uuid::Uuid::now_v7().to_string();
        }

        let (scheme, credentials) = match &saved.auth {
            Some(a) => (a.scheme.clone(), a.credentials.clone()),
            None => (String::new(), String::new()),
        };

        const UPSERT: &str = r#"
INSERT INTO a2a_push_configs (task_id, config_id, url, token, tenant, auth_scheme, auth_credentials)
VALUES (?, ?, ?, ?, ?, ?, ?)
ON CONFLICT(task_id, config_id) DO UPDATE SET
	url = excluded.url,
	token = excluded.token,
	tenant = excluded.tenant,
	auth_scheme = excluded.auth_scheme,
	auth_credentials = excluded.auth_credentials;"#;

        let conn = lock_db(&self.db)?;
        conn.execute(
            UPSERT,
            params![
                task_id,
                saved.id,
                saved.url,
                saved.token,
                saved.tenant,
                scheme,
                credentials,
            ],
        )
        .map_err(|e| anyhow::anyhow!("failed to save push config: {e}"))?;

        Ok(saved)
    }

    /// Go `Get`: returns the push configuration with the given configID for
    /// a task, or [`PushConfigNotFound`] if none is stored.
    pub fn get(&self, task_id: &str, config_id: &str) -> Result<PushConfig, anyhow::Error> {
        const QUERY: &str = "
SELECT url, token, tenant, auth_scheme, auth_credentials
FROM a2a_push_configs WHERE task_id = ? AND config_id = ?;";

        let conn = lock_db(&self.db)?;
        let row = conn
            .query_row(QUERY, params![task_id, config_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .optional()?;
        let Some((u, token, tenant, scheme, credentials)) = row else {
            return Err(anyhow::Error::new(PushConfigNotFound));
        };
        Ok(build_config(
            task_id, config_id, &u, &token, &tenant, &scheme, &credentials,
        ))
    }

    /// Go `List`: all push configurations registered for a task (ordered by
    /// config ID); empty when none are stored.
    pub fn list(&self, task_id: &str) -> Result<Vec<PushConfig>, anyhow::Error> {
        const QUERY: &str = "
SELECT config_id, url, token, tenant, auth_scheme, auth_credentials
FROM a2a_push_configs WHERE task_id = ? ORDER BY config_id;";

        let conn = lock_db(&self.db)?;
        let mut stmt = conn
            .prepare(QUERY)
            .map_err(|e| anyhow::anyhow!("failed to list push configs: {e}"))?;
        let rows = stmt
            .query_map(params![task_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| anyhow::anyhow!("failed to list push configs: {e}"))?;
        let mut result = Vec::new();
        for row in rows {
            let (config_id, u, token, tenant, scheme, credentials) =
                row.map_err(|e| anyhow::anyhow!("failed to scan push config: {e}"))?;
            result.push(build_config(
                task_id,
                &config_id,
                &u,
                &token,
                &tenant,
                &scheme,
                &credentials,
            ));
        }
        Ok(result)
    }

    /// Go `Delete`: removes a single push configuration. Idempotent: deleting
    /// a configuration that does not exist is not an error.
    pub fn delete(&self, task_id: &str, config_id: &str) -> Result<(), anyhow::Error> {
        const DEL: &str = "DELETE FROM a2a_push_configs WHERE task_id = ? AND config_id = ?;";
        let conn = lock_db(&self.db)?;
        conn.execute(DEL, params![task_id, config_id])
            .map_err(|e| anyhow::anyhow!("failed to delete push config: {e}"))?;
        Ok(())
    }

    /// Go `DeleteAll`: removes every push configuration registered for a task.
    pub fn delete_all(&self, task_id: &str) -> Result<(), anyhow::Error> {
        const DEL: &str = "DELETE FROM a2a_push_configs WHERE task_id = ?;";
        let conn = lock_db(&self.db)?;
        conn.execute(DEL, params![task_id])
            .map_err(|e| anyhow::anyhow!("failed to delete push configs: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a2astore::Store;
    use crate::types::PushConfig;
    use pretty_assertions::assert_eq;

    /// Go `newTestStore` (push_test.go).
    fn new_test_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(dir.path()).unwrap();
        (dir, s)
    }

    /// Go `TestSaveGeneratesIDAndRoundTrips`.
    #[test]
    fn save_generates_id_and_round_trips() {
        let (_dir, s) = new_test_store();

        let saved = s
            .save("task-1", Some(&PushConfig {
                url: "https://hook.example/cb".into(),
                ..Default::default()
            }))
            .unwrap();
        assert!(!saved.id.is_empty(), "an ID should be generated when none is provided");
        assert_eq!(saved.task_id, "task-1");
        assert_eq!(saved.url, "https://hook.example/cb");

        let got = s.get("task-1", &saved.id).unwrap();
        assert_eq!(saved, got);
        s.close().unwrap();
    }

    /// Go `TestSavePreservesProvidedIDAndAuth`.
    #[test]
    fn save_preserves_provided_id_and_auth() {
        let (_dir, s) = new_test_store();

        let cfg = PushConfig {
            id: "my-config".into(),
            url: "https://hook.example/cb".into(),
            token: "sekret".into(),
            tenant: "acme".into(),
            auth: Some(PushAuthInfo {
                scheme: "Bearer".into(),
                credentials: "abc123".into(),
            }),
            ..Default::default()
        };
        let saved = s.save("task-1", Some(&cfg)).unwrap();
        assert_eq!(saved.id, "my-config");

        let got = s.get("task-1", "my-config").unwrap();
        assert_eq!(got.token, "sekret");
        assert_eq!(got.tenant, "acme");
        let auth = got.auth.expect("auth block must round-trip");
        assert_eq!(auth.scheme, "Bearer");
        assert_eq!(auth.credentials, "abc123");
        s.close().unwrap();
    }

    /// Go `TestSaveUpsertsExistingConfig`.
    #[test]
    fn save_upserts_existing_config() {
        let (_dir, s) = new_test_store();

        s.save(
            "task-1",
            Some(&PushConfig {
                id: "c1".into(),
                url: "https://old.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        s.save(
            "task-1",
            Some(&PushConfig {
                id: "c1".into(),
                url: "https://new.example/cb".into(),
                token: "t".into(),
                ..Default::default()
            }),
        )
        .unwrap();

        let got = s.get("task-1", "c1").unwrap();
        assert_eq!(got.url, "https://new.example/cb");
        assert_eq!(got.token, "t");

        let list = s.list("task-1").unwrap();
        assert_eq!(list.len(), 1, "upsert must not create a duplicate row");
        s.close().unwrap();
    }

    /// Go `TestGetMissingReturnsNotFound`.
    #[test]
    fn get_missing_returns_not_found() {
        let (_dir, s) = new_test_store();
        let err = s.get("task-1", "nope").unwrap_err();
        assert!(err.downcast_ref::<PushConfigNotFound>().is_some(), "{err:?}");
        s.close().unwrap();
    }

    /// Go `TestListMultipleAndEmpty`.
    #[test]
    fn list_multiple_and_empty() {
        let (_dir, s) = new_test_store();

        let empty = s.list("task-1").unwrap();
        assert!(empty.is_empty());

        s.save(
            "task-1",
            Some(&PushConfig {
                id: "a".into(),
                url: "https://a.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        s.save(
            "task-1",
            Some(&PushConfig {
                id: "b".into(),
                url: "https://b.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        // A different task must not leak into task-1's list.
        s.save(
            "task-2",
            Some(&PushConfig {
                id: "c".into(),
                url: "https://c.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();

        let list = s.list("task-1").unwrap();
        assert_eq!(list.len(), 2);
        s.close().unwrap();
    }

    /// Go `TestDeleteIsIdempotent`.
    #[test]
    fn delete_is_idempotent() {
        let (_dir, s) = new_test_store();

        s.save(
            "task-1",
            Some(&PushConfig {
                id: "c1".into(),
                url: "https://a.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();

        s.delete("task-1", "c1").unwrap();
        let err = s.get("task-1", "c1").unwrap_err();
        assert!(err.downcast_ref::<PushConfigNotFound>().is_some());

        // Deleting again (or a missing one) is not an error.
        s.delete("task-1", "c1").unwrap();
        s.delete("task-1", "never-existed").unwrap();
        s.close().unwrap();
    }

    /// Go `TestDeleteAll`.
    #[test]
    fn delete_all() {
        let (_dir, s) = new_test_store();

        s.save(
            "task-1",
            Some(&PushConfig {
                id: "a".into(),
                url: "https://a.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();
        s.save(
            "task-1",
            Some(&PushConfig {
                id: "b".into(),
                url: "https://b.example/cb".into(),
                ..Default::default()
            }),
        )
        .unwrap();

        s.delete_all("task-1").unwrap();
        let list = s.list("task-1").unwrap();
        assert!(list.is_empty());
        s.close().unwrap();
    }

    /// Go `TestValidationErrors`.
    #[test]
    fn validation_errors() {
        let (_dir, s) = new_test_store();

        let cases: Vec<(&str, Option<PushConfig>)> = vec![
            ("nil", None),
            ("empty url", Some(PushConfig { id: "x".into(), ..Default::default() })),
            ("invalid url", Some(PushConfig { id: "x".into(), url: "not a url".into(), ..Default::default() })),
            ("relative path", Some(PushConfig { id: "x".into(), url: "/callback".into(), ..Default::default() })),
            ("non-http", Some(PushConfig { id: "x".into(), url: "ftp://hook.example/cb".into(), ..Default::default() })),
            ("file scheme", Some(PushConfig { id: "x".into(), url: "file:///etc/passwd".into(), ..Default::default() })),
            ("missing host", Some(PushConfig { id: "x".into(), url: "https:///cb".into(), ..Default::default() })),
            ("unparsable", Some(PushConfig { id: "x".into(), url: "https://hook.example/%zz?sig=leak".into(), ..Default::default() })),
        ];
        for (name, cfg) in cases {
            let err = s.save("task-1", cfg.as_ref()).unwrap_err();
            let a2a_err = crate::error::A2aError::from_chain(&err).expect("A2aError in chain");
            assert_eq!(
                a2a_err.kind,
                crate::error::ErrorKind::InvalidParams,
                "case {name}"
            );
            assert!(!err.to_string().contains("leak"), "case {name}: errors must not echo the URL");
        }
        s.close().unwrap();
    }

    /// Go `TestPersistenceAcrossReopen`.
    #[test]
    fn persistence_across_reopen() {
        let dir = tempfile::tempdir().unwrap();

        let s1 = Store::new(dir.path()).unwrap();
        let saved = s1
            .save(
                "task-1",
                Some(&PushConfig {
                    url: "https://hook.example/cb".into(),
                    token: "keepme".into(),
                    ..Default::default()
                }),
            )
            .unwrap();
        s1.close().unwrap();

        let s2 = Store::new(dir.path()).unwrap();
        let got = s2.get("task-1", &saved.id).unwrap();
        assert_eq!(got.token, "keepme", "config must survive a store restart");
        s2.close().unwrap();
    }

    /// Go `TestReturnedConfigIsCopy`: mutating the returned value must not
    /// affect stored state (Rust returns owned values, so this holds by
    /// construction; the test documents the guarantee).
    #[test]
    fn returned_config_is_copy() {
        let (_dir, s) = new_test_store();
        let mut saved = s
            .save(
                "task-1",
                Some(&PushConfig {
                    id: "c1".into(),
                    url: "https://a.example/cb".into(),
                    token: "orig".into(),
                    ..Default::default()
                }),
            )
            .unwrap();
        saved.token = "mutated".into();

        let got = s.get("task-1", "c1").unwrap();
        assert_eq!(got.token, "orig");
        s.close().unwrap();
    }
}
