//! Port of `pkg/ahphost/trust/trust.go`: workspace trust, the root setting
//! that lists the folders agents, terminals and file writes may work in.

use std::{
    collections::BTreeMap,
    fs::Metadata,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::protocol::{errorf, ActionKind, Error, Hub, Rule, Server};
use super::types::{
    ActionType, ConfigPropertySchema, ConfigSchema, RootConfigChangedAction, RootConfigState,
    ERROR_CODE_PERMISSION_DENIED, ROOT_RESOURCE_URI,
};
use super::wire;

#[cfg(test)]
mod tests;

/// Go `Key`: the root setting VS Code's agent host defines for workspace
/// trust; clients built for it send their trust decisions there.
pub const KEY: &str = "workspaceTrust";

impl ActionKind for RootConfigChangedAction {
    fn action_type() -> ActionType {
        ActionType::RootConfigChanged
    }
}

/// Go `Trust`: reads the trust clients set in the root config.
#[derive(Clone)]
pub struct Trust {
    hub: Arc<Hub>,
}

impl Trust {
    /// Go `New`: publishes the setting, disabled, in the root config.
    pub fn new(hub: Arc<Hub>) -> Self {
        hub.r#do(|tx| tx.root().config = Some(root_config()));
        Self { hub }
    }

    /// Go `Trust.Register`.
    pub fn register(&self, s: &Server) {
        s.on_action::<RootConfigChangedAction, _>(|_ctx, channel, a| {
            let a = Arc::new(a);
            Rule {
                validate: Some(Arc::new(move |_| {
                    if channel != ROOT_RESOURCE_URI {
                        return Err(Error::new(0, "not the root channel"));
                    }
                    validate_root_config(&a).map_err(|e| Error::new(0, e))
                })),
                effect: None,
            }
        });
    }

    /// Go `Trust.Allows`: whether dir is a trusted folder or under one.
    /// While trust is disabled, every folder is.
    pub fn allows(&self, dir: &str) -> bool {
        let trust = self.hub.r#do(|tx| {
            let root = tx.root();
            // Values are validated when set.
            decode_workspace_trust(root.config.as_ref().and_then(|c| c.values.get(KEY)))
                .unwrap_or_default()
        });
        trust.allows(dir)
    }

    /// Go `Trust.Check`: refuses a folder that trust does not cover.
    pub fn check(&self, dir: &str) -> Result<(), Error> {
        if self.allows(dir) {
            return Ok(());
        }
        Err(errorf(
            ERROR_CODE_PERMISSION_DENIED,
            format!("{} is not a trusted folder", wire::file_uri(dir)),
        ))
    }
}

/// Go `workspaceTrust`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub(crate) struct WorkspaceTrust {
    pub(crate) enabled: bool,
    #[serde(rename = "trustedUris")]
    pub(crate) trusted_uris: Vec<String>,
}

/// Go `rootConfig`.
fn root_config() -> RootConfigState {
    let untrusting = serde_json::to_value(WorkspaceTrust::default()).unwrap_or(Value::Null);
    let prop = |ty: &str, title: &str| ConfigPropertySchema {
        r#type: ty.into(),
        title: title.into(),
        ..Default::default()
    };
    let schema = ConfigPropertySchema {
        r#type: "object".into(),
        title: "Workspace Trust".into(),
        description: Some(
            "When enabled, sessions start only in trusted folders and their subfolders.".into(),
        ),
        default: Some(untrusting.clone()),
        // Like VS Code: set by the client's trust prompt, not edited as a setting.
        read_only: Some(true),
        properties: BTreeMap::from([
            ("enabled".to_string(), prop("boolean", "Enabled")),
            (
                "trustedUris".to_string(),
                ConfigPropertySchema {
                    items: Some(Box::new(prop("string", "Folder URI"))),
                    ..prop("array", "Trusted Folders")
                },
            ),
        ]),
        required: vec!["enabled".into(), "trustedUris".into()],
        ..Default::default()
    };
    RootConfigState {
        schema: ConfigSchema {
            r#type: "object".into(),
            properties: BTreeMap::from([(KEY.to_string(), schema)]),
            required: Vec::new(),
        },
        values: BTreeMap::from([(KEY.to_string(), untrusting)]),
    }
}

/// Go `validateRootConfig`: accepts a change that sets only known
/// settings, each to a well-formed value.
pub(crate) fn validate_root_config(a: &RootConfigChangedAction) -> Result<(), String> {
    for (key, value) in &a.config {
        match key.as_str() {
            KEY => {
                decode_workspace_trust(Some(value)).map_err(|e| format!("{key}: {e}"))?;
            }
            _ => return Err(format!("unknown setting {key:?}")),
        }
    }
    Ok(())
}

/// Go `decodeWorkspaceTrust`: absent means the default.
fn decode_workspace_trust(raw: Option<&Value>) -> Result<WorkspaceTrust, String> {
    let Some(raw) = raw else {
        return Ok(WorkspaceTrust::default());
    };
    #[derive(Deserialize)]
    struct Probe {
        enabled: Option<bool>,
        #[serde(rename = "trustedUris")]
        trusted_uris: Option<Vec<String>>,
    }
    let v: Probe = Probe::deserialize(raw).map_err(|e| e.to_string())?;
    let (Some(enabled), Some(trusted_uris)) = (v.enabled, v.trusted_uris) else {
        return Err("enabled and trustedUris are required".into());
    };
    for uri in &trusted_uris {
        wire::file_path(uri).map_err(|e| e.to_string())?;
    }
    Ok(WorkspaceTrust {
        enabled,
        trusted_uris,
    })
}

impl WorkspaceTrust {
    /// Go `workspaceTrust.allows`: whether dir, or a folder it is in, is a
    /// trusted folder. Folders are compared as the file system identifies
    /// them, links resolved, so a link in a trusted folder does not reach
    /// outside it, and path case matters exactly where the file system
    /// says it does.
    pub(crate) fn allows(&self, dir: &str) -> bool {
        if !self.enabled {
            return true;
        }
        let roots: Vec<(PathBuf, Metadata)> = self
            .trusted_uris
            .iter()
            .filter_map(|uri| wire::file_path(uri).ok())
            .filter_map(|root| std::fs::metadata(&root).ok().map(|info| (root, info)))
            .filter(|(_, info)| info.is_dir())
            .collect();
        let real = wire::real_path(dir);
        let mut p: Option<&Path> = Some(&real);
        while let Some(cur) = p {
            if let Ok(info) = std::fs::metadata(cur) {
                if roots
                    .iter()
                    .any(|(root, root_info)| same_file(cur, &info, root, root_info))
                {
                    return true;
                }
            }
            p = cur.parent();
        }
        false
    }
}

/// Go `os.SameFile`.
#[cfg(unix)]
fn same_file(_: &Path, a: &Metadata, _: &Path, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// Std exposes no stable file IDs off unix; canonical paths identify the
/// folder as the file system resolves it.
#[cfg(not(unix))]
fn same_file(a: &Path, _: &Metadata, b: &Path, _: &Metadata) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}
