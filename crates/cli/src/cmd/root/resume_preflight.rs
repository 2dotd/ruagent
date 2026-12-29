//! Port of `cmd/root/instance_preflight.go` and `resume_hooks.go`: the
//! fail-closed checks a `--resume-instance` restore runs before any tab is
//! rebuilt (agent file unchanged, every tab's session metadata, permissions
//! and workspace unchanged, no unverifiable `.agentsignore` policy), and the
//! strict user-hooks read.
//!
//! Deviation: Go reads tab metadata through `session.ResumeMetadataStore`;
//! the Rust store has no metadata-only read, so the full session is loaded.
//! The resume reporter and the restore itself (`program_resume.go`,
//! `resume_instance.go`) need the TUI's multi-tab snapshot and are not
//! ported.

use std::path::Path;

use ruagent_config::latest::HooksConfig;
use ruagent_runtime::session::safety::PermissionsConfig;
use ruagent_runtime::session::store::Store;
use ruagent_runtime::session::Session;
use ruagent_support::programresume::instance::{
    permissions_hash, validate_instance, Instance, Tab,
};

/// Go `sessionPermissionsHash`.
pub fn session_permissions_hash(p: Option<&PermissionsConfig>) -> String {
    p.map_or_else(String::new, |p| permissions_hash(&p.allow, &p.ask, &p.deny))
}

/// Go `verifyResumeAgentFile`: still a regular file resolving to the same
/// canonical path.
pub fn verify_resume_agent_file(agent_path: &str, expected_canonical: &str) -> Result<(), String> {
    let regular = std::fs::metadata(agent_path).is_ok_and(|m| m.is_file());
    if !regular {
        return Err(format!("resume agent file {agent_path:?} is unavailable"));
    }
    match std::fs::canonicalize(agent_path) {
        Ok(c) if c.to_string_lossy() == expected_canonical => Ok(()),
        _ => Err(format!("resume agent file {agent_path:?} changed")),
    }
}

/// Go `preflightInstance`.
pub async fn preflight_instance(state: &Instance, store: Option<&dyn Store>) -> Result<(), String> {
    validate_instance(state).map_err(|e| e.to_string())?;
    let store = store.ok_or_else(|| "instance session metadata unavailable".to_string())?;
    verify_resume_agent_file(&state.agent, &state.agent_canonical)?;
    for tab in &state.tabs {
        let sess = store
            .get_session(&tab.session_id)
            .await
            .map_err(|e| format!("instance tab {:?}: {e}", tab.session_id))?;
        validate_resume_tab_session(&sess, tab)
            .await
            .map_err(|e| format!("instance tab {:?}: {e}", tab.session_id))?;
    }
    Ok(())
}

/// Go `resolveResumeWorkspace`: the session's workspace, canonicalised, an
/// existing directory, and clear of workspace policy files.
pub async fn resolve_resume_workspace(sess: &Session) -> Result<(String, String), String> {
    let dir = ruagent_runtime::session::working_dir::resolve_working_dir(Some(sess), None)
        .await
        .map_err(|e| e.to_string())?;
    let canonical = std::fs::canonicalize(&dir)
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .into_owned();
    if !Path::new(&canonical).is_dir() {
        return Err("workspace unavailable".into());
    }
    resume_workspace_policy(&[&dir, &canonical])?;
    Ok((dir, canonical))
}

/// Go `validateResumeTabSession`.
pub async fn validate_resume_tab_session(sess: &Session, tab: &Tab) -> Result<(), String> {
    if sess.id != tab.session_id
        || sess.working_dir != tab.working_dir
        || sess.safety_policy.as_str() != tab.safety
    {
        return Err("session metadata changed".into());
    }
    if session_permissions_hash(sess.permissions.as_ref()) != tab.permissions_hash {
        return Err("session permissions changed or cannot be verified".into());
    }
    let (_, canonical) = resolve_resume_workspace(sess).await?;
    if canonical != tab.canonical {
        return Err("workspace unavailable or changed".into());
    }
    Ok(())
}

/// Go `resumeWorkspacePolicy`: resume cannot evaluate `.agentsignore`, so
/// any such file in a workspace or its ancestors refuses the restore.
pub fn resume_workspace_policy(dirs: &[&str]) -> Result<(), String> {
    for dir in dirs {
        let mut dir = Path::new(dir).to_path_buf();
        if !dir.is_absolute() {
            return Err("resume workspace must be absolute".into());
        }
        match std::fs::metadata(&dir) {
            Err(e) => return Err(format!("checking workspace policy {}: {e}", dir.display())),
            Ok(m) if !m.is_dir() => {
                return Err(format!(
                    "checking workspace policy {}: not a directory",
                    dir.display()
                ))
            }
            Ok(_) => {}
        }
        loop {
            let candidate = dir.join(".agentsignore");
            match std::fs::symlink_metadata(&candidate) {
                Ok(_) => {
                    return Err(format!(
                        "resume cannot verify workspace policy {}",
                        candidate.display()
                    ))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!(
                        "checking workspace policy {}: {e}",
                        candidate.display()
                    ))
                }
            }
            match dir.parent() {
                Some(p) if p != dir => dir = p.to_path_buf(),
                _ => break,
            }
        }
    }
    Ok(())
}

/// Go `resumeHooks`: the user config's `settings.hooks` parsed strictly and
/// validated, merged with the strict hook drop-ins. A missing user config is
/// fine; anything unreadable or invalid fails closed.
pub fn resume_hooks() -> Result<Option<HooksConfig>, String> {
    let path = crate::userconfig::path();
    let data = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("reading user hooks: {e}")),
        Ok(_) => std::fs::read(&path).map_err(|e| format!("reading user hooks: {e}"))?,
    };
    let mut user_hooks = None;
    if !data.is_empty() {
        let doc: serde_yaml::Value =
            serde_yaml::from_slice(&data).map_err(|e| format!("reading user hooks: {e}"))?;
        if let Some(raw) = doc.get("settings").and_then(|s| s.get("hooks")) {
            if !raw.is_null() {
                let hooks: HooksConfig = serde_yaml::from_value(raw.clone())
                    .map_err(|e| format!("invalid user hooks: {e}"))?;
                hooks
                    .validate()
                    .map_err(|e| format!("invalid user hooks: {e}"))?;
                user_hooks = Some(hooks);
            }
        }
    }
    let drop_ins = ruagent_configload::config::hooks::load_hook_drop_ins_strict()
        .map_err(|e| e.to_string())?;
    Ok(ruagent_configload::config::hooks::merge_hooks(
        user_hooks.as_ref(),
        drop_ins.as_ref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestResumeWorkspacePolicyRejectsPresentOrUninspectablePolicies`
    /// (key rows): relative dirs and an `.agentsignore` in an ancestor are
    /// refused; a clean absolute dir passes.
    #[test]
    fn workspace_policy_rows() {
        let root = tempfile::TempDir::new().unwrap();
        let clean = root.path().join("clean");
        std::fs::create_dir(&clean).unwrap();
        assert!(resume_workspace_policy(&[clean.to_str().unwrap()]).is_ok());
        assert_eq!(
            resume_workspace_policy(&["relative"]).unwrap_err(),
            "resume workspace must be absolute"
        );
        let nested = root.path().join("guarded").join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.path().join("guarded").join(".agentsignore"), "x").unwrap();
        let err = resume_workspace_policy(&[nested.to_str().unwrap()]).unwrap_err();
        assert!(
            err.starts_with("resume cannot verify workspace policy"),
            "{err}"
        );
    }

    /// Go `TestPreflightInstanceRejectsRetargetedSymlinks` (agent half):
    /// a moved symlink target is "changed", a missing file "unavailable".
    #[test]
    fn verify_agent_file_rows() {
        let dir = tempfile::TempDir::new().unwrap();
        let a = dir.path().join("a.yaml");
        std::fs::write(&a, "agents: {}").unwrap();
        let canonical = std::fs::canonicalize(&a).unwrap();
        let canonical = canonical.to_str().unwrap();
        assert!(verify_resume_agent_file(a.to_str().unwrap(), canonical).is_ok());
        let err = verify_resume_agent_file(a.to_str().unwrap(), "/elsewhere.yaml").unwrap_err();
        assert!(err.ends_with("changed"), "{err}");
        let missing = dir.path().join("missing.yaml");
        assert!(
            verify_resume_agent_file(missing.to_str().unwrap(), canonical)
                .unwrap_err()
                .ends_with("is unavailable")
        );
    }

    #[test]
    fn permissions_hash_is_empty_without_permissions() {
        assert_eq!(session_permissions_hash(None), "");
        let p = PermissionsConfig {
            allow: vec!["shell:ls".into()],
            ..Default::default()
        };
        assert!(!session_permissions_hash(Some(&p)).is_empty());
    }
}
