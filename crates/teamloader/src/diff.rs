//! Port of docker-agent `pkg/teamloader/diff.go`.
//!
//! [`ToolsetDiff`] is the result of comparing two slices of [`Toolset`]
//! (typically the currently-running set and a freshly-loaded set from
//! disk). It is a building block for hot-reload: the runtime can stop
//! removed toolsets, start added ones, and stop+start changed ones,
//! while leaving unchanged toolsets running.

use ruagent_config::latest::Toolset;
use sha2::{Digest, Sha256};

/// Result of [`diff_toolsets`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolsetDiff {
    pub added: Vec<Toolset>,
    pub removed: Vec<Toolset>,
    pub changed: Vec<ToolsetChange>,
    pub unchanged: Vec<Toolset>,
}

/// Go `ToolsetChange`: a toolset whose identity is unchanged but whose
/// configuration signature differs.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolsetChange {
    pub old: Toolset,
    pub new: Toolset,
}

/// Go `ToolsetIdentity`: a stable string that identifies a toolset
/// across reloads. Named toolsets (the common case for MCP/LSP) are
/// keyed by Type+Name. Toolsets without a name fall back to a key
/// derived from their type and connection target.
///
/// The function is deterministic and total: every toolset has a unique
/// non-empty identity even when several share the same config (the
/// fallback includes the JSON signature to break ties).
pub fn toolset_identity(t: &Toolset) -> String {
    if !t.name.is_empty() {
        return format!("{}/{}", t.r#type, t.name);
    }
    match t.r#type.as_str() {
        "mcp" => {
            if !t.r#ref.is_empty() {
                return format!("mcp/ref/{}", t.r#ref);
            }
            if !t.command.is_empty() {
                return format!("mcp/cmd/{}", t.command);
            }
            if !t.remote.url.is_empty() {
                return format!("mcp/remote/{}", t.remote.url);
            }
        }
        "lsp" => return format!("lsp/cmd/{}", t.command),
        "a2a" => return format!("a2a/{}", t.url),
        _ => {}
    }
    // Last-resort: type plus signature so two unnamed entries don't collide.
    format!("{}/{}", t.r#type, toolset_signature(t))
}

/// Go `ToolsetSignature`: hex-encoded SHA-256 of the JSON representation
/// of `t`. Two toolsets with byte-identical signatures are considered
/// configuration-identical for hot-reload purposes.
///
/// Any field present in [`Toolset`] participates in the signature, so
/// adding new fields automatically participates in change detection
/// without further wiring.
pub fn toolset_signature(t: &Toolset) -> String {
    // Deviation: Go's `json.Marshal` sorts map keys and keeps struct field
    // declaration order; serde_json with `preserve_order` matches for maps
    // and declaration order for structs, which is equally consistent within
    // the process (change detection needs consistency, not cryptographic
    // determinism).
    let serialized = serde_json::to_string(t).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Go `DiffToolsets`: compares two slices of toolset configs and returns
/// a classification of which toolsets were added, removed, changed, or
/// are unchanged.
///
/// The result preserves the order of the new slice for
/// added/changed/unchanged, and the order of the old slice for removed;
/// this is a helpful invariant for status messages.
pub fn diff_toolsets(old_list: &[Toolset], new_list: &[Toolset]) -> ToolsetDiff {
    let mut old_by_id: std::collections::HashMap<String, Toolset> =
        std::collections::HashMap::with_capacity(old_list.len());
    let mut old_order: Vec<String> = Vec::with_capacity(old_list.len());
    for t in old_list {
        let id = toolset_identity(t);
        // If two old entries share an ID (extremely unlikely, but possible
        // for fully-unnamed toolsets), the second wins for diff purposes;
        // the first will appear as removed because it has no match in new.
        if !old_by_id.contains_key(&id) {
            old_order.push(id.clone());
        }
        old_by_id.insert(id, t.clone());
    }

    let mut seen: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(new_list.len());
    let mut diff = ToolsetDiff::default();
    for t in new_list {
        let id = toolset_identity(t);
        seen.insert(id.clone());
        match old_by_id.get(&id) {
            None => diff.added.push(t.clone()),
            Some(previous) => {
                if toolset_signature(previous) == toolset_signature(t) {
                    diff.unchanged.push(t.clone());
                } else {
                    diff.changed.push(ToolsetChange {
                        old: previous.clone(),
                        new: t.clone(),
                    });
                }
            }
        }
    }
    for id in old_order {
        if !seen.contains(&id) {
            if let Some(t) = old_by_id.get(&id) {
                diff.removed.push(t.clone());
            }
        }
    }
    diff
}

impl ToolsetDiff {
    /// Go `HasChanges`: whether the diff requires any runtime action. A
    /// fast-path for the hot-reload trigger.
    pub fn has_changes(&self) -> bool {
        !self.added.is_empty() || !self.removed.is_empty() || !self.changed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go `mcpCmd`.
    fn mcp_cmd(name: &str, command: &str) -> Toolset {
        Toolset {
            r#type: "mcp".into(),
            name: name.into(),
            command: command.into(),
            ..Default::default()
        }
    }

    #[test]
    fn diff_toolsets_no_changes() {
        let a = mcp_cmd("a", "x");
        let b = mcp_cmd("b", "y");
        let diff = diff_toolsets(&[a.clone(), b.clone()], &[a, b]);
        assert!(diff.added.is_empty());
        assert!(diff.removed.is_empty());
        assert!(diff.changed.is_empty());
        assert_eq!(diff.unchanged.len(), 2);
        assert!(!diff.has_changes());
    }

    #[test]
    fn diff_toolsets_added() {
        let a = mcp_cmd("a", "x");
        let b = mcp_cmd("b", "y");
        // `a` is in both the old and the new list. Go's slice literals copy
        // `a` into each; Rust would move it, so build one array and slice the
        // old list off its first element (no clone, single move).
        let new_list = [a, b];
        let diff = diff_toolsets(&new_list[..1], &new_list);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].name, "b");
        assert!(diff.removed.is_empty());
        assert!(diff.changed.is_empty());
        assert_eq!(diff.unchanged.len(), 1);
        assert!(diff.has_changes());
    }

    #[test]
    fn diff_toolsets_removed() {
        let a = mcp_cmd("a", "x");
        let b = mcp_cmd("b", "y");
        let diff = diff_toolsets(&[a.clone(), b.clone()], &[a]);
        assert!(diff.added.is_empty());
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].name, "b");
        assert!(diff.changed.is_empty());
        assert_eq!(diff.unchanged.len(), 1);
        assert!(diff.has_changes());
    }

    #[test]
    fn diff_toolsets_changed() {
        let a1 = mcp_cmd("a", "x");
        let a2 = mcp_cmd("a", "y"); // same identity (mcp/a), different command
        let diff = diff_toolsets(&[a1], &[a2]);
        assert!(diff.added.is_empty());
        assert!(diff.removed.is_empty());
        assert_eq!(diff.changed.len(), 1);
        assert_eq!(diff.changed[0].old.command, "x");
        assert_eq!(diff.changed[0].new.command, "y");
        assert!(diff.has_changes());
    }

    #[test]
    fn diff_toolsets_preserves_order() {
        let a = mcp_cmd("a", "x");
        let b = mcp_cmd("b", "y");
        let c = mcp_cmd("c", "z");
        let d = mcp_cmd("d", "w");

        let old_list = vec![a.clone(), b.clone(), c.clone()];
        let new_list = vec![c, d, a]; // c, d, a — b removed, d added, c & a unchanged
        let diff = diff_toolsets(&old_list, &new_list);

        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].name, "d");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].name, "b");
        // Unchanged appears in new-slice order: c then a.
        assert_eq!(
            vec![diff.unchanged[0].name.clone(), diff.unchanged[1].name.clone()],
            vec!["c".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn toolset_identity_named_first() {
        let with_name = Toolset {
            r#type: "mcp".into(),
            name: "n".into(),
            command: "c".into(),
            ..Default::default()
        };
        let without_name = Toolset {
            r#type: "mcp".into(),
            command: "c".into(),
            ..Default::default()
        };
        assert_eq!(toolset_identity(&with_name), "mcp/n");
        assert_eq!(toolset_identity(&without_name), "mcp/cmd/c");
    }

    #[test]
    fn toolset_identity_ref_command_remote_fallback() {
        let reference = Toolset {
            r#type: "mcp".into(),
            r#ref: "docker:foo".into(),
            ..Default::default()
        };
        let cmd = Toolset {
            r#type: "mcp".into(),
            command: "bar".into(),
            ..Default::default()
        };
        let rem = Toolset {
            r#type: "mcp".into(),
            remote: ruagent_config::latest::Remote {
                url: "https://x".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let lsp = Toolset {
            r#type: "lsp".into(),
            command: "gopls".into(),
            ..Default::default()
        };
        assert_eq!(toolset_identity(&reference), "mcp/ref/docker:foo");
        assert_eq!(toolset_identity(&cmd), "mcp/cmd/bar");
        assert_eq!(toolset_identity(&rem), "mcp/remote/https://x");
        assert_eq!(toolset_identity(&lsp), "lsp/cmd/gopls");
    }

    #[test]
    fn toolset_signature_stable_across_equal_values() {
        let a = mcp_cmd("x", "y");
        let b = mcp_cmd("x", "y");
        assert_eq!(toolset_signature(&a), toolset_signature(&b));
    }

    #[test]
    fn toolset_signature_different_for_different_values() {
        let a = mcp_cmd("x", "one");
        let b = mcp_cmd("x", "two");
        assert_ne!(toolset_signature(&a), toolset_signature(&b));
    }
}
