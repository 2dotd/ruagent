//! Port of `pkg/environment/secrets.go`: files under `/run/secrets`.

use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use ruagent_core::Context;

use super::Provider;

/// Reads `<root>/<name>`, refusing anything that escapes `root` — lexically
/// or through symlinks (Go uses `os.OpenRoot`).
#[derive(Debug, Clone)]
pub struct RunSecretsProvider {
    root: PathBuf,
}

impl Default for RunSecretsProvider {
    fn default() -> Self {
        RunSecretsProvider {
            root: PathBuf::from("/run/secrets"),
        }
    }
}

impl RunSecretsProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        RunSecretsProvider { root: root.into() }
    }

    fn resolve(&self, name: &str) -> Option<PathBuf> {
        let rel = Path::new(name);
        let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
        for c in rel.components() {
            match c {
                Component::Normal(p) => parts.push(p),
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if parts.is_empty() {
            return None;
        }
        let root = std::fs::canonicalize(&self.root).ok()?;
        let target =
            std::fs::canonicalize(parts.iter().fold(root.clone(), |p, s| p.join(s))).ok()?;
        target.starts_with(&root).then_some(target)
    }
}

#[async_trait]
impl Provider for RunSecretsProvider {
    async fn get(&self, _: &Context, name: &str) -> Option<String> {
        let path = self.resolve(name)?;
        match std::fs::read(&path) {
            Ok(buf) => Some(String::from_utf8_lossy(&buf).into_owned()),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::debug!(name, error = %e, "Failed to read secret");
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_secrets_provider() {
        for (name, value, want) in [
            ("env var KEY", Some("VALUE"), "VALUE"),
            ("empty", Some(""), ""),
            ("none", None, ""),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            if let Some(v) = value {
                std::fs::write(tmp.path().join("KEY"), v).unwrap();
            }
            let got = RunSecretsProvider::with_root(tmp.path())
                .get(&Context::background(), "KEY")
                .await;
            assert_eq!(got.unwrap_or_default(), want, "{name}");
        }
    }

    #[tokio::test]
    async fn missing_root() {
        let p = RunSecretsProvider::with_root("/nonexistent-ruagent-secrets");
        assert_eq!(p.get(&Context::background(), "KEY").await, None);
    }

    #[tokio::test]
    async fn path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let secrets = tmp.path().join("secrets");
        std::fs::create_dir(&secrets).unwrap();
        std::fs::write(secrets.join("api_key"), "SECRET_VALUE").unwrap();
        let sensitive = tmp.path().join("sensitive.txt");
        std::fs::write(&sensitive, "SENSITIVE_DATA").unwrap();
        let p = RunSecretsProvider::with_root(&secrets);
        let ctx = Context::background();
        assert_eq!(
            p.get(&ctx, "api_key").await.as_deref(),
            Some("SECRET_VALUE")
        );
        assert_eq!(p.get(&ctx, "../sensitive.txt").await, None);
        assert_eq!(p.get(&ctx, "../../sensitive.txt").await, None);
        assert_eq!(p.get(&ctx, sensitive.to_str().unwrap()).await, None);
        std::fs::create_dir(secrets.join("subdir")).unwrap();
        std::fs::write(secrets.join("subdir").join("subsecret"), "SUB_VALUE").unwrap();
        assert_eq!(
            p.get(&ctx, "subdir/../api_key").await.as_deref(),
            Some("SECRET_VALUE")
        );
        assert_eq!(
            p.get(&ctx, "subdir/subsecret").await.as_deref(),
            Some("SUB_VALUE")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let secrets = tmp.path().join("secrets");
        std::fs::create_dir(&secrets).unwrap();
        let sensitive = tmp.path().join("sensitive.txt");
        std::fs::write(&sensitive, "SENSITIVE_DATA").unwrap();
        std::os::unix::fs::symlink(&sensitive, secrets.join("escape")).unwrap();
        assert_eq!(
            RunSecretsProvider::with_root(&secrets)
                .get(&Context::background(), "escape")
                .await,
            None
        );
    }
}
