//! Port of docker-agent `pkg/session/generated_media_manifest.go`: the
//! generated-media manifest and portable blob storage both built-in stores
//! implement.
//!
//! Deviations:
//! - Go resolvers type-assert `session.Store` to `GeneratedMediaManifest` /
//!   `GeneratedMediaBlobStore`; Rust exposes the same capability check as
//!   `Store::generated_media_manifest` / `Store::generated_media_blob_store`
//!   (default `None`).
//! - `GeneratedFile::root` is a plain string (Go `chat.ArtifactRootKind` is
//!   an open string type) because the core enum only models the workspace
//!   kind, while the manifest must still represent and reject foreign kinds.
//! - Go sentinels become message constants plus `is_*` classifiers, the
//!   crate's flattened-error pattern (cf. `store::is_not_found`).

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ruagent_core::chat::ArtifactRootKind;
use ruagent_core::{Error as CoreError, Result};
use rusqlite::{OptionalExtension, params};

use super::store::{InMemorySessionStore, SqliteSessionStore, err_empty_id, sql_err};

/// Go `ErrGeneratedFileNotFound`: the (session, path) pair was never
/// recorded by materialization. Callers must treat it as "not a generated
/// file" and refuse to read the workspace path.
pub const ERR_GENERATED_FILE_NOT_FOUND: &str = "generated file not found in manifest";

/// Go `ErrGeneratedBlobNotFound`.
pub const ERR_GENERATED_BLOB_NOT_FOUND: &str = "generated media blob not found";

/// Go `ErrInvalidGeneratedFilePath`: a path that can never be a
/// `workspacemedia` write result for its root kind.
pub const ERR_INVALID_GENERATED_FILE_PATH: &str = "invalid generated file path";

/// Go `ErrInvalidGeneratedFileRoot`: a root kind the manifest does not
/// record.
pub const ERR_INVALID_GENERATED_FILE_ROOT: &str = "invalid generated file root kind";

/// Go `chat.ArtifactRootWorkspace` as the manifest's string root kind.
pub const ARTIFACT_ROOT_WORKSPACE: &str = "workspace";

/// The string form of a document's (optional) artifact root kind; `None`
/// is Go's empty `ArtifactRootKind`.
pub fn artifact_root_str(root: Option<&ArtifactRootKind>) -> String {
    match root {
        Some(ArtifactRootKind::Workspace) => ARTIFACT_ROOT_WORKSPACE.to_string(),
        None => String::new(),
    }
}

/// Whether an error is Go's `ErrGeneratedFileNotFound`.
pub fn is_generated_file_not_found(e: &CoreError) -> bool {
    e.to_string().contains(ERR_GENERATED_FILE_NOT_FOUND)
}

/// Whether an error is Go's `ErrGeneratedBlobNotFound`.
pub fn is_generated_blob_not_found(e: &CoreError) -> bool {
    e.to_string().contains(ERR_GENERATED_BLOB_NOT_FOUND)
}

/// Whether an error is Go's `ErrInvalidGeneratedFilePath`.
pub fn is_invalid_generated_file_path(e: &CoreError) -> bool {
    e.to_string().contains(ERR_INVALID_GENERATED_FILE_PATH)
}

/// Whether an error is Go's `ErrInvalidGeneratedFileRoot`.
pub fn is_invalid_generated_file_root(e: &CoreError) -> bool {
    e.to_string().contains(ERR_INVALID_GENERATED_FILE_ROOT)
}

/// Whether an error is Go's `ErrEmptyID`.
pub fn is_empty_id(e: &CoreError) -> bool {
    e.to_string().contains("session ID cannot be empty")
}

pub(super) fn sentinel(sentinel: &str, detail: impl std::fmt::Display) -> CoreError {
    CoreError::Other(anyhow::anyhow!("{sentinel}: {detail}"))
}

/// Go `GeneratedFile`: one manifest record, a file written by
/// materialization on behalf of the owning session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GeneratedFile {
    /// The OWNING session: active when the media was generated, permanent
    /// across branch/fork.
    pub session_id: String,
    /// Exact workspace-relative, slash-separated path written.
    pub rel_path: String,
    /// Artifact root kind the path is interpreted against; empty is
    /// normalized to [`ARTIFACT_ROOT_WORKSPACE`]. Resolution must require it
    /// to match the reference's root.
    pub root: String,
    /// Sanitized MIME type of the written content.
    pub mime_type: String,
    /// When materialization wrote the file.
    pub created_at: DateTime<Utc>,
}

/// Go `GeneratedMediaManifest`: records which files generated-media
/// materialization wrote. It is the trust anchor for resolving an artifact
/// reference: a path may only be read back if the (owner session, path)
/// pair was recorded here by materialization itself, so session JSON alone
/// can never select an arbitrary file such as ".env". Only materialization
/// may call `add_generated_file`.
#[async_trait]
pub trait GeneratedMediaManifest: Send + Sync {
    /// Records `file`; the path is validated against the workspacemedia
    /// output shape for `file.root` (invalid path / invalid root errors).
    async fn add_generated_file(&self, file: GeneratedFile) -> Result<()>;

    /// The record for (session_id, rel_path), or a not-found error when
    /// materialization never wrote that path for that session. Invalid
    /// inputs fail rather than being normalized. Callers must additionally
    /// require the returned root to match their reference's root.
    async fn lookup_generated_file(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<GeneratedFile>;
}

/// Go `GeneratedMediaBlobStore`: portable copies of generated media. Blob
/// lookup remains manifest-gated: callers must first validate the
/// corresponding [`GeneratedFile`] record and its root kind.
#[async_trait]
pub trait GeneratedMediaBlobStore: Send + Sync {
    async fn add_generated_blob(&self, session_id: &str, rel_path: &str, data: &[u8])
    -> Result<()>;
    async fn lookup_generated_blob(&self, session_id: &str, rel_path: &str) -> Result<Vec<u8>>;
}

/// Go `normalizeGeneratedFileRoot`: the zero value means workspace, so
/// callers omitting the root and legacy rows keep their workspace meaning.
pub(super) fn normalize_generated_file_root(root: &str) -> String {
    if root.is_empty() {
        ARTIFACT_ROOT_WORKSPACE.to_string()
    } else {
        root.to_string()
    }
}

/// Go `validateGeneratedFileRecord`: fail closed on any (root, path)
/// combination workspacemedia could never have produced.
pub(super) fn validate_generated_file_record(
    session_id: &str,
    root: &str,
    rel_path: &str,
) -> Result<()> {
    validate_generated_file_key(session_id, rel_path)?;
    if normalize_generated_file_root(root) != ARTIFACT_ROOT_WORKSPACE {
        return Err(sentinel(
            ERR_INVALID_GENERATED_FILE_ROOT,
            format!("{root:?}"),
        ));
    }
    Ok(())
}

/// Go `validateGeneratedFileKey`: a key has the workspace-relative shape
/// `workspacemedia::write` guarantees; anything else (traversal, NUL, stray
/// backslashes) fails closed so tampered session JSON cannot probe
/// arbitrary files through the manifest.
pub(super) fn validate_generated_file_key(session_id: &str, rel_path: &str) -> Result<()> {
    if session_id.is_empty() {
        return Err(err_empty_id());
    }
    if rel_path.is_empty() {
        return Err(sentinel(ERR_INVALID_GENERATED_FILE_PATH, "empty path"));
    }
    if rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(sentinel(
            ERR_INVALID_GENERATED_FILE_PATH,
            format!("{rel_path:?}"),
        ));
    }
    // "." passes fs.ValidPath (it names the root itself) but can never be a
    // written file.
    if rel_path == "." || !fs_valid_path(rel_path) {
        return Err(sentinel(
            ERR_INVALID_GENERATED_FILE_PATH,
            format!("{rel_path:?}"),
        ));
    }
    Ok(())
}

/// Go `io/fs.ValidPath`: unrooted, slash-separated, no empty, "." or ".."
/// elements (the lone "." names the root and is valid).
pub fn fs_valid_path(name: &str) -> bool {
    if name == "." {
        return true;
    }
    name.split('/')
        .all(|e| !e.is_empty() && e != "." && e != "..")
}

/// Go `generatedFileKey`: NUL is rejected by validation, so it cannot
/// appear in either component.
pub(super) fn generated_file_key(session_id: &str, rel_path: &str) -> String {
    format!("{session_id}\0{rel_path}")
}

impl InMemorySessionStore {
    /// Go `deleteGeneratedFiles` + `deleteGeneratedBlobs`: prunes every
    /// record owned by `session_id`.
    pub(super) fn delete_generated_media(&self, session_id: &str) {
        delete_generated_keys(&mut self.generated_files.lock().unwrap(), session_id);
        delete_generated_keys(&mut self.generated_blobs.lock().unwrap(), session_id);
    }
}

/// Go `deleteGeneratedKeys`: drops every entry keyed under `session_id`.
fn delete_generated_keys<T>(entries: &mut std::collections::HashMap<String, T>, session_id: &str) {
    let prefix = generated_file_key(session_id, "");
    entries.retain(|k, _| !k.starts_with(&prefix));
}

#[async_trait]
impl GeneratedMediaManifest for InMemorySessionStore {
    async fn add_generated_file(&self, mut file: GeneratedFile) -> Result<()> {
        validate_generated_file_record(&file.session_id, &file.root, &file.rel_path)?;
        file.root = normalize_generated_file_root(&file.root);
        let key = generated_file_key(&file.session_id, &file.rel_path);
        self.generated_files.lock().unwrap().insert(key, file);
        Ok(())
    }

    async fn lookup_generated_file(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<GeneratedFile> {
        validate_generated_file_key(session_id, rel_path)?;
        self.generated_files
            .lock()
            .unwrap()
            .get(&generated_file_key(session_id, rel_path))
            .cloned()
            .ok_or_else(|| sentinel(ERR_GENERATED_FILE_NOT_FOUND, format!("{rel_path:?}")))
    }
}

#[async_trait]
impl GeneratedMediaBlobStore for InMemorySessionStore {
    async fn add_generated_blob(
        &self,
        session_id: &str,
        rel_path: &str,
        data: &[u8],
    ) -> Result<()> {
        validate_generated_file_key(session_id, rel_path)?;
        self.generated_blobs
            .lock()
            .unwrap()
            .insert(generated_file_key(session_id, rel_path), data.to_vec());
        Ok(())
    }

    async fn lookup_generated_blob(&self, session_id: &str, rel_path: &str) -> Result<Vec<u8>> {
        validate_generated_file_key(session_id, rel_path)?;
        self.generated_blobs
            .lock()
            .unwrap()
            .get(&generated_file_key(session_id, rel_path))
            .cloned()
            .ok_or_else(|| sentinel(ERR_GENERATED_BLOB_NOT_FOUND, format!("{rel_path:?}")))
    }
}

#[async_trait]
impl GeneratedMediaBlobStore for SqliteSessionStore {
    async fn add_generated_blob(
        &self,
        session_id: &str,
        rel_path: &str,
        data: &[u8],
    ) -> Result<()> {
        validate_generated_file_key(session_id, rel_path)?;
        self.run(|c| {
            c.execute(
                "INSERT INTO generated_media_blobs (session_id, rel_path, data)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (session_id, rel_path) DO UPDATE SET data = excluded.data",
                params![session_id, rel_path, data],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }

    async fn lookup_generated_blob(&self, session_id: &str, rel_path: &str) -> Result<Vec<u8>> {
        validate_generated_file_key(session_id, rel_path)?;
        self.run(|c| {
            c.query_row(
                "SELECT data FROM generated_media_blobs WHERE session_id = ?1 AND rel_path = ?2",
                params![session_id, rel_path],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(sql_err)?
            .ok_or_else(|| sentinel(ERR_GENERATED_BLOB_NOT_FOUND, format!("{rel_path:?}")))
        })
    }
}

#[async_trait]
impl GeneratedMediaManifest for SqliteSessionStore {
    async fn add_generated_file(&self, file: GeneratedFile) -> Result<()> {
        validate_generated_file_record(&file.session_id, &file.root, &file.rel_path)?;
        self.run(|c| {
            c.execute(
                "INSERT INTO generated_media_manifest (session_id, rel_path, root_kind, mime_type, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (session_id, rel_path) DO UPDATE SET
                     root_kind = excluded.root_kind,
                     mime_type = excluded.mime_type,
                     created_at = excluded.created_at",
                params![
                    file.session_id,
                    file.rel_path,
                    normalize_generated_file_root(&file.root),
                    file.mime_type,
                    file.created_at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
                ],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }

    async fn lookup_generated_file(
        &self,
        session_id: &str,
        rel_path: &str,
    ) -> Result<GeneratedFile> {
        validate_generated_file_key(session_id, rel_path)?;
        let row = self.run(|c| {
            c.query_row(
                "SELECT root_kind, mime_type, created_at FROM generated_media_manifest
                 WHERE session_id = ?1 AND rel_path = ?2",
                params![session_id, rel_path],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sql_err)
        })?;
        let Some((root, mime_type, created_at)) = row else {
            return Err(sentinel(
                ERR_GENERATED_FILE_NOT_FOUND,
                format!("{rel_path:?}"),
            ));
        };
        Ok(GeneratedFile {
            session_id: session_id.to_string(),
            rel_path: rel_path.to_string(),
            root: normalize_generated_file_root(&root),
            mime_type,
            // Go `parseCreatedAt`: unparsable timestamps read back as zero.
            created_at: DateTime::parse_from_rfc3339(&created_at)
                .map(|t| t.with_timezone(&Utc))
                .unwrap_or_default(),
        })
    }
}
