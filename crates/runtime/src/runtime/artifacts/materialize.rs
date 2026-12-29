//! Port of docker-agent `pkg/runtime/artifacts/materialize.go`.
//!
//! Deviations:
//! - Go's `Service` is a struct literal with exported `Store`/`Now`/`Write`
//!   fields; Rust keeps them public and adds [`Service::new`] wiring the
//!   production defaults (`Utc::now`, `workspacemedia::write`).
//! - `slog.DebugContext` becomes `tracing::debug!`; no context parameter.
//! - Go mutates the caller's `[]chat.MediaDelta` through the prompt
//!   fallback; Rust takes `&mut [MediaDelta]` for the same effect.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ruagent_core::chat::{
    sanitize_display_name, truncate_utf8_bytes, ArtifactRootKind, Document, DocumentSource,
    MediaDelta, MessagePart, MessagePartType,
};
use ruagent_core::{Error as CoreError, Result};
use ruagent_platform::workspacemedia::{self, WriteResult};

use super::display::{sanitize_mime_type, FALLBACK_DISPLAY_NAME, MAX_WARNING_BYTES};
use super::escape::GeneratedMediaItem;
use super::generated_media_prompt_filename::apply_user_prompt_requested_path;
use super::media_save_failure::{save_failure_reason, RETRY_WITH_DEBUG_ADVICE};
use super::resolve::GeneratedFileCache;
use crate::session::store::Store;
use crate::session::{
    resolve_working_dir, GeneratedFile, Lookup, Session, ARTIFACT_ROOT_WORKSPACE,
};

/// Go `Service.Write`'s function type.
pub type WriteFn = Arc<
    dyn Fn(&str, &str, &[u8], &str) -> std::result::Result<WriteResult, workspacemedia::Error>
        + Send
        + Sync,
>;

/// Go `Service.Now`'s function type.
pub type NowFn = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Go `Service`: stores and resolves generated media under its owning
/// session. `store`, `now`, and `write` are fixed before use; cached
/// provenance is concurrency-safe.
pub struct Service {
    pub store: Option<Arc<dyn Store>>,
    pub now: NowFn,
    pub write: WriteFn,
    pub(super) roots: GeneratedFileCache,
}

impl Service {
    /// A service over `store` with the production clock and writer.
    pub fn new(store: Option<Arc<dyn Store>>) -> Self {
        Self {
            store,
            now: Arc::new(Utc::now),
            write: Arc::new(workspacemedia::write),
            roots: GeneratedFileCache::default(),
        }
    }

    /// Go `Materialize`: writes each streamed [`MediaDelta`] into the owning
    /// session's workspace (its effective working dir via
    /// `resolve_working_dir`) and returns the document parts, so the
    /// persisted assistant message keeps only a relative, owner-qualified
    /// workspace reference rather than raw bytes. `sess.id` becomes the
    /// reference's permanent owner. Each successful write is recorded in the
    /// store's generated-media manifest, the trust anchor a resolver must
    /// consult before reading a workspace path back.
    ///
    /// The requested filename is the prompt-directed path when one exists,
    /// otherwise the sanitized provider display name, otherwise a generic
    /// "generated-N"; the writer owns MIME/extension correction and
    /// collision suffixing. A corrected extension surfaces a bounded notice;
    /// a prompt-directed path escaping the workspace is redirected to the
    /// sanitized basename with a bounded warning.
    ///
    /// Without a workspace root every item fails with the per-item warning
    /// (no data-dir fallback). A failure drops that one item, logs details
    /// at debug level only, and warns with nothing but safe display
    /// metadata (1-based index, total, sanitized MIME and name, fixed
    /// classified reason). One item's failure never affects its siblings.
    pub async fn materialize(
        &self,
        sess: &Session,
        media: &mut [MediaDelta],
        agent_name: &str,
        warn: Option<&(dyn Fn(String) + Send + Sync)>,
    ) -> Vec<MessagePart> {
        // Runs after marker pairing and before any write, so marker
        // precedence and the untrusted-path pipeline apply unchanged.
        apply_user_prompt_requested_path(media, &sess.get_last_user_message_content());

        let root = resolve_working_dir(Some(sess), self.session_lookup()).await;
        match &root {
            Err(e) => tracing::debug!(
                agent = agent_name,
                session_id = %sess.id,
                error = %e,
                "No workspace root for generated media; dropping every media item, keeping the rest of the turn"
            ),
            // Seed the resolver cache so live inline rendering of this
            // turn's media does not re-resolve the root from the store.
            Ok(root) => self.roots.set_root(&sess.id, root),
        }

        let total = media.len();
        let mut parts = Vec::with_capacity(total);
        for (i, m) in media.iter().enumerate() {
            let safe_name = sanitize_display_name(&m.name);
            let safe_mime_type = sanitize_mime_type(&m.mime_type);
            let root_display = root.as_deref().unwrap_or("");
            let warn_item_failed = |err: anyhow::Error| {
                tracing::debug!(
                    agent = agent_name,
                    session_id = %sess.id,
                    workspace_root = root_display,
                    mime_type = %m.mime_type,
                    index = i + 1,
                    error = %err,
                    "Failed to materialize generated media into the workspace; dropping it, keeping the rest of the turn"
                );
                let Some(warn) = warn else {
                    return;
                };
                let display_name = if safe_name.is_empty() {
                    FALLBACK_DISPLAY_NAME
                } else {
                    safe_name.as_str()
                };
                let warning = format!(
                    "Failed to save generated media item {}/{} ({}, {}). {}",
                    i + 1,
                    total,
                    safe_mime_type,
                    display_name,
                    save_failure_reason(&err)
                );
                warn(truncate_utf8_bytes(&warning, MAX_WARNING_BYTES).to_string());
            };

            let workspace_root = match &root {
                Ok(r) => r.as_str(),
                Err(e) => {
                    warn_item_failed(anyhow::anyhow!("{e}"));
                    continue;
                }
            };

            let written = self.write_generated_media(
                &GeneratedMediaItem {
                    workspace_root,
                    requested_path: &m.requested_path,
                    provider_name: &safe_name,
                    generic_name: format!("generated-{}", i + 1),
                    data: &m.data,
                    mime_type: &m.mime_type,
                    index: i + 1,
                    total,
                },
                warn,
            );
            let res = match written {
                Ok(res) => res,
                Err(e) => {
                    warn_item_failed(anyhow::Error::new(e));
                    continue;
                }
            };

            let mut manifest_recorded = true;
            if let Err(e) = self
                .record_generated_file(
                    &sess.id,
                    ARTIFACT_ROOT_WORKSPACE,
                    &res.rel_path,
                    &safe_mime_type,
                )
                .await
            {
                manifest_recorded = false;
                // Keep the saved file, but warn that missing manifest
                // authorization prevents display.
                tracing::debug!(
                    agent = agent_name,
                    session_id = %sess.id,
                    rel_path = %res.rel_path,
                    error = %e,
                    "Failed to record generated media in the manifest; the file was written but may not display inline"
                );
                if let Some(warn) = warn {
                    let warning = format!(
                        "Saved generated media {} but could not record it for display; it may not render inline. {RETRY_WITH_DEBUG_ADVICE}",
                        res.rel_path
                    );
                    warn(truncate_utf8_bytes(&warning, MAX_WARNING_BYTES).to_string());
                }
            }

            if manifest_recorded {
                if let Err(e) = self
                    .record_generated_blob(&sess.id, &res.rel_path, &m.data)
                    .await
                {
                    tracing::debug!(
                        agent = agent_name,
                        session_id = %sess.id,
                        rel_path = %res.rel_path,
                        error = %e,
                        "Failed to store portable generated media; keeping the workspace file"
                    );
                    if let Some(warn) = warn {
                        let warning = generated_blob_warning(&res.rel_path);
                        warn(truncate_utf8_bytes(&warning, MAX_WARNING_BYTES).to_string());
                    }
                }
            }

            if res.extension_corrected {
                if let Some(warn) = warn {
                    let notice = format!(
                        "Saved generated media as {}: the requested extension {:?} does not match the returned {} data",
                        res.rel_path, res.requested_extension, safe_mime_type
                    );
                    warn(truncate_utf8_bytes(&notice, MAX_WARNING_BYTES).to_string());
                }
            }

            parts.push(MessagePart {
                kind: Some(MessagePartType::Document),
                document: Some(Document {
                    name: path_base(&res.rel_path).to_string(),
                    mime_type: safe_mime_type,
                    size: m.size,
                    source: DocumentSource {
                        artifact_path: res.rel_path,
                        artifact_root: Some(ArtifactRootKind::Workspace),
                        artifact_owner_session_id: sess.id.clone(),
                        ..Default::default()
                    },
                }),
                text: String::new(),
                image_url: None,
                file: None,
            });
        }
        parts
    }

    /// Go `sessionLookup`: the store as a parent-chain `Lookup`; `None`
    /// when no store is configured.
    pub(super) fn session_lookup(&self) -> Option<Lookup> {
        let store = self.store.clone()?;
        Some(Box::new(move |id: &str| {
            let store = Arc::clone(&store);
            Box::pin(async move { store.get_session(id).await })
        }))
    }

    /// Go `recordGeneratedFile`: one manifest record after a successful
    /// write. Materialization is the only writer of the manifest; resolvers
    /// always read it back so authorization reflects current store state.
    pub(super) async fn record_generated_file(
        &self,
        session_id: &str,
        root: &str,
        final_path: &str,
        mime_type: &str,
    ) -> Result<()> {
        let Some(manifest) = self
            .store
            .as_deref()
            .and_then(|s| s.generated_media_manifest())
        else {
            return Err(CoreError::Other(anyhow::anyhow!(
                "session store does not implement the generated-media manifest"
            )));
        };
        manifest
            .add_generated_file(GeneratedFile {
                session_id: session_id.to_string(),
                rel_path: final_path.to_string(),
                root: root.to_string(),
                mime_type: mime_type.to_string(),
                created_at: (self.now)(),
            })
            .await
    }

    async fn record_generated_blob(
        &self,
        session_id: &str,
        final_path: &str,
        data: &[u8],
    ) -> Result<()> {
        let Some(blobs) = self
            .store
            .as_deref()
            .and_then(|s| s.generated_media_blob_store())
        else {
            return Err(CoreError::Other(anyhow::anyhow!(
                "session store does not implement generated-media blob storage"
            )));
        };
        blobs.add_generated_blob(session_id, final_path, data).await
    }
}

fn generated_blob_warning(final_path: &str) -> String {
    format!(
        "Saved generated media {final_path} in the workspace, but could not keep a portable copy with the session. {RETRY_WITH_DEBUG_ADVICE}"
    )
}

/// Go `path.Base` for a non-empty slash-separated relative path.
fn path_base(p: &str) -> &str {
    &p[p.rfind('/').map_or(0, |i| i + 1)..]
}
