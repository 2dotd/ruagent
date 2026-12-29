//! Port of docker-agent `pkg/runtime/artifacts/resolve.go`.
//!
//! Deviations:
//! - Go confines reads through `os.Root`; Rust std has no rooted handle, so
//!   the read canonicalizes the workspace root, rejects every symlinked
//!   path component with `symlink_metadata`, then re-checks after opening
//!   that the path still names the opened file (device + inode on Unix,
//!   Go `os.SameFile`). That post-open check is what closes the
//!   check/open race, exactly as in Go.
//! - `ErrGeneratedFileUnavailable` becomes the [`GeneratedFileUnavailable`]
//!   error type: every refusal returns it, with the cause in its message
//!   for debug logs.
//! - `GeneratedFileRef::root` is a string (Go's open `ArtifactRootKind`),
//!   so foreign kinds stay representable and refusable.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::session::generated_media_manifest::{
    fs_valid_path, is_generated_blob_not_found, GeneratedFile,
};
use crate::session::resolve_working_dir;

use super::Service;

/// Go `ErrGeneratedFileUnavailable` message.
pub const ERR_GENERATED_FILE_UNAVAILABLE: &str = "generated file unavailable";

/// Go `ErrGeneratedFileUnavailable`: the single caller-visible failure of
/// [`Service::resolve_generated_file`]. Every refusal (unknown root kind,
/// missing manifest record, root mismatch, workspace escape, symlink
/// replacement, missing file) collapses into it so UIs can only ever say
/// "unavailable"; the cause is for debug logs.
#[derive(Debug, thiserror::Error)]
#[error("{ERR_GENERATED_FILE_UNAVAILABLE}: {0}")]
pub struct GeneratedFileUnavailable(pub String);

fn unavailable(cause: impl std::fmt::Display) -> GeneratedFileUnavailable {
    GeneratedFileUnavailable(cause.to_string())
}

/// Go `GeneratedFileRef`: one persisted generated-media reference, as
/// carried by `DocumentSource`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GeneratedFileRef {
    /// The session the file was materialized under (the owner, never the
    /// viewer).
    pub owner_session_id: String,
    /// Root kind `path` is interpreted against; only "workspace" resolves.
    pub root: String,
    /// Recorded workspace-relative slash-separated final path.
    pub path: String,
}

/// Go `ResolvedGeneratedFile`: resolved bytes and a display path. Portable
/// blobs remain readable without workspace provenance; then `path` is the
/// recorded relative artifact path, not a canonical absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedGeneratedFile {
    pub data: Vec<u8>,
    pub path: String,
}

/// Go `generatedFileCache`: resolved workspace provenance per owner
/// session. Manifest authorization is deliberately not cached: deleting a
/// session must immediately revoke its references.
#[derive(Default)]
pub(super) struct GeneratedFileCache {
    roots: Mutex<HashMap<String, String>>,
}

impl GeneratedFileCache {
    fn root(&self, owner_id: &str) -> Option<String> {
        self.roots.lock().unwrap().get(owner_id).cloned()
    }

    pub(super) fn set_root(&self, owner_id: &str, root: &str) {
        self.roots
            .lock()
            .unwrap()
            .insert(owner_id.to_string(), root.to_string());
    }
}

type Resolved<T> = Result<T, GeneratedFileUnavailable>;

impl Service {
    /// Go `ResolveGeneratedFile`: resolves one recorded reference to its
    /// bytes and validated canonical path. The only supported read path for
    /// generated media: the (owner, path) pair must be in the manifest, the
    /// root kind must match the record, and a workspace path must still be a
    /// plain regular file inside the owning session's workspace. A reference
    /// alone, however forged, never selects a file. Safe for concurrent use.
    pub async fn resolve_generated_file(
        &self,
        r: &GeneratedFileRef,
    ) -> Resolved<ResolvedGeneratedFile> {
        if r.owner_session_id.is_empty() {
            return Err(unavailable("reference without an owner session"));
        }
        if r.root != crate::session::ARTIFACT_ROOT_WORKSPACE {
            return Err(unavailable(format!("unresolvable root kind {:?}", r.root)));
        }
        if !fs_valid_path(&r.path)
            || r.path.contains(['\\', ':', '\0', '\r', '\n'])
            || r.path == "."
            || r.path.starts_with('~')
        {
            return Err(unavailable("invalid workspace path"));
        }

        let record = self.lookup_generated_file(r).await?;
        if record.root != r.root {
            return Err(unavailable(format!(
                "reference root {:?} does not match recorded root {:?}",
                r.root, record.root
            )));
        }

        if let Some(blobs) = self
            .store
            .as_deref()
            .and_then(|s| s.generated_media_blob_store())
        {
            match blobs
                .lookup_generated_blob(&r.owner_session_id, &r.path)
                .await
            {
                Ok(data) => {
                    return Ok(ResolvedGeneratedFile {
                        data,
                        path: self.generated_file_display_path(r).await,
                    })
                }
                Err(e) if is_generated_blob_not_found(&e) => {}
                Err(e) => return Err(unavailable(format!("loading portable media: {e}"))),
            }
        }

        let workspace_root = self
            .generated_file_workspace_root(&r.owner_session_id)
            .await?;
        let (data, canonical) =
            read_workspace_generated_file(&workspace_root, &r.path).map_err(unavailable)?;
        Ok(ResolvedGeneratedFile {
            data,
            path: canonical,
        })
    }

    /// Go `generatedFileDisplayPath`.
    async fn generated_file_display_path(&self, r: &GeneratedFileRef) -> String {
        let Ok(root) = self
            .generated_file_workspace_root(&r.owner_session_id)
            .await
        else {
            return r.path.clone();
        };
        let canonical_root = fs::canonicalize(&root).unwrap_or_else(|_| PathBuf::from(&root));
        canonical_root.join(&r.path).to_string_lossy().into_owned()
    }

    /// Go `lookupGeneratedFile`: the current manifest record for `r`.
    async fn lookup_generated_file(&self, r: &GeneratedFileRef) -> Resolved<GeneratedFile> {
        let Some(manifest) = self
            .store
            .as_deref()
            .and_then(|s| s.generated_media_manifest())
        else {
            return Err(unavailable("session store has no generated-media manifest"));
        };
        manifest
            .lookup_generated_file(&r.owner_session_id, &r.path)
            .await
            .map_err(unavailable)
    }

    /// Go `generatedFileWorkspaceRoot`: the OWNING session's workspace root
    /// (persisted working dir with the bounded parent-chain fallback, never
    /// the viewer's cwd), from the cache or the session store.
    async fn generated_file_workspace_root(&self, owner_id: &str) -> Resolved<String> {
        if let Some(root) = self.roots.root(owner_id) {
            return Ok(root);
        }
        let Some(store) = self.store.as_deref() else {
            return Err(unavailable(
                "no session store to resolve the owner workspace",
            ));
        };
        let owner = store
            .get_session(owner_id)
            .await
            .map_err(|e| unavailable(format!("loading owner session: {e}")))?;
        let root = resolve_working_dir(Some(&owner), self.session_lookup())
            .await
            .map_err(unavailable)?;
        self.roots.set_root(owner_id, &root);
        Ok(root)
    }
}

/// Go `readWorkspaceGeneratedFile`: reads `rel_path` under `workspace_root`
/// with the writer's containment. No path component may be a symlink: the
/// manifest recorded a regular file, so a symlink found now (even one
/// pointing INSIDE the workspace, e.g. at ".env") means the file was
/// replaced and must not be followed.
fn read_workspace_generated_file(
    workspace_root: &str,
    rel_path: &str,
) -> Result<(Vec<u8>, String), String> {
    // The workspace root itself may legitimately be reached through
    // symlinks (e.g. macOS /tmp); canonicalize it like os.OpenRoot does.
    let root =
        fs::canonicalize(workspace_root).map_err(|e| format!("opening workspace root: {e}"))?;
    if !root.is_dir() {
        return Err("opening workspace root: not a directory".to_string());
    }
    reject_symlink_components(&root, rel_path)?;

    let target = root.join(rel_path);
    let f = File::open(&target).map_err(|e| format!("opening recorded file: {e}"))?;
    let data = read_regular_generated_file(f, &target)?;
    // The recorded relative path is symlink-free (checked above), so a plain
    // join below the canonical root stays canonical.
    Ok((data, target.to_string_lossy().into_owned()))
}

/// Go `rejectSymlinkComponents`: fails when any component of `rel_path`
/// (intermediate directory or final file) is a symlink inside `root`.
fn reject_symlink_components(root: &Path, rel_path: &str) -> Result<(), String> {
    let components: Vec<&str> = rel_path.split('/').collect();
    let mut prefix = root.to_path_buf();
    for (i, c) in components.iter().enumerate() {
        prefix.push(c);
        let shown = components[..=i].join("/");
        let fi =
            fs::symlink_metadata(&prefix).map_err(|e| format!("inspecting recorded path: {e}"))?;
        if fi.file_type().is_symlink() {
            return Err(format!(
                "recorded path component {shown:?} was replaced by a symlink"
            ));
        }
        if i < components.len() - 1 && !fi.is_dir() {
            return Err(format!(
                "recorded path component {shown:?} is not a directory"
            ));
        }
    }
    Ok(())
}

/// Go `readRegularGeneratedFile`: reads an opened file after verifying,
/// against a fresh lstat taken AFTER the open (closing the check/open race),
/// that the path still names this exact regular file.
fn read_regular_generated_file(mut f: File, path: &Path) -> Result<Vec<u8>, String> {
    let st = f
        .metadata()
        .map_err(|e| format!("inspecting recorded file: {e}"))?;
    if !st.is_file() {
        return Err(format!(
            "recorded file is not a regular file ({:?})",
            st.file_type()
        ));
    }
    let lfi =
        fs::symlink_metadata(path).map_err(|e| format!("re-inspecting recorded path: {e}"))?;
    if lfi.file_type().is_symlink() || !same_file(&lfi, &st) {
        return Err("recorded path no longer names the opened file".to_string());
    }
    let mut data = Vec::with_capacity(st.len() as usize);
    f.read_to_end(&mut data)
        .map_err(|e| format!("reading recorded file: {e}"))?;
    Ok(data)
}

/// Go `os.SameFile`.
#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}
