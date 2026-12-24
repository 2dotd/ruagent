//! Port of `pkg/environment/store.go`: writable secret destinations.

use std::path::PathBuf;

use async_trait::async_trait;
use ruagent_core::Context;

/// A place `docker agent setup` can persist a secret.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Matches the [`super::Source`] name that reads the value back.
    fn name(&self) -> &str;
    fn description(&self) -> String;
    async fn store(&self, ctx: &Context, name: &str, value: &str) -> Result<(), String>;
}

/// Go `SecretStores`.
pub fn secret_stores() -> Vec<Box<dyn SecretStore>> {
    vec![Box::new(EnvFileStore::config())]
}

/// Plain-text `KEY=VALUE` env file (mode 0600).
#[derive(Debug, Clone)]
pub struct EnvFileStore {
    path: PathBuf,
}

impl EnvFileStore {
    /// Go `NewConfigEnvFileStore`.
    pub fn config() -> Self {
        EnvFileStore {
            path: config_env_file_path(),
        }
    }
}

#[async_trait]
impl SecretStore for EnvFileStore {
    fn name(&self) -> &str {
        "config-env-file"
    }

    fn description(&self) -> String {
        format!(
            "docker agent env file ({}, plain text)",
            self.path.display()
        )
    }

    async fn store(&self, _: &Context, name: &str, value: &str) -> Result<(), String> {
        if name.is_empty() || name.contains(['=', '\n']) {
            return Err(format!("invalid environment variable name {name:?}"));
        }
        if value.contains('\n') {
            return Err(format!("value for {name} cannot contain newlines"));
        }
        let p = &self.path;
        if let Some(dir) = p.parent() {
            create_private_dir(dir)
                .map_err(|e| format!("creating config directory for {}: {e}", p.display()))?;
        }
        let existing = match std::fs::read_to_string(p) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("reading {}: {e}", p.display())),
        };
        let content = upsert_env_line(&existing, name, value);
        ruagent_support::atomicfile::write(p, content.as_bytes(), 0o600)
            .map_err(|e| format!("writing {}: {e}", p.display()))
    }
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Replaces every `name=` line (key compared trimmed) or appends one.
fn upsert_env_line(content: &str, name: &str, value: &str) -> String {
    let new_line = format!("{name}={value}");
    let trimmed = content.trim_end_matches('\n');
    let mut lines: Vec<String> = if trimmed.is_empty() {
        vec![]
    } else {
        trimmed.split('\n').map(String::from).collect()
    };
    let mut replaced = false;
    for line in &mut lines {
        if let Some((key, _)) = line.split_once('=') {
            if key.trim() == name {
                *line = new_line.clone();
                replaced = true;
            }
        }
    }
    if !replaced {
        lines.push(new_line);
    }
    lines.join("\n") + "\n"
}

/// Go `ConfigEnvFilePath`: `<config dir>/.env`.
pub fn config_env_file_path() -> PathBuf {
    ruagent_support::paths::get_config_dir().join(".env")
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{global_lock, global_lock_blocking, TempConfigDir};
    use super::super::{default_sources, EnvFilesProvider, Provider};
    use super::*;

    fn ctx() -> Context {
        Context::background()
    }

    #[tokio::test]
    async fn creates_file_and_directory() {
        let _g = global_lock().await;
        let t = TempConfigDir::new();
        ruagent_support::paths::set_config_dir(t.dir.path().join("nested").join("cagent"));
        EnvFileStore::config()
            .store(&ctx(), "OPENAI_API_KEY", "sk-test")
            .await
            .unwrap();
        let p = t.dir.path().join("nested/cagent/.env");
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "OPENAI_API_KEY=sk-test\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[tokio::test]
    async fn updates_existing_key_and_preserves_other_lines() {
        let _g = global_lock().await;
        let t = TempConfigDir::new();
        let p = t.dir.path().join(".env");
        std::fs::write(
            &p,
            "# my keys\nOPENAI_API_KEY=old\nANTHROPIC_API_KEY=keep\n",
        )
        .unwrap();
        EnvFileStore::config()
            .store(&ctx(), "OPENAI_API_KEY", "new")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "# my keys\nOPENAI_API_KEY=new\nANTHROPIC_API_KEY=keep\n"
        );
    }

    #[tokio::test]
    async fn appends_new_key() {
        let _g = global_lock().await;
        let t = TempConfigDir::new();
        let p = t.dir.path().join(".env");
        std::fs::write(&p, "OPENAI_API_KEY=keep\n").unwrap();
        EnvFileStore::config()
            .store(&ctx(), "MISTRAL_API_KEY", "value")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "OPENAI_API_KEY=keep\nMISTRAL_API_KEY=value\n"
        );
    }

    #[tokio::test]
    async fn stored_value_is_resolvable() {
        let _g = global_lock().await;
        let _t = TempConfigDir::new();
        EnvFileStore::config()
            .store(&ctx(), "OPENAI_API_KEY", "sk-round-trip")
            .await
            .unwrap();
        let p = EnvFilesProvider::new(&[config_env_file_path()]).unwrap();
        assert_eq!(
            p.get(&ctx(), "OPENAI_API_KEY").await.as_deref(),
            Some("sk-round-trip")
        );
    }

    #[tokio::test]
    async fn rejects_invalid_input() {
        let _g = global_lock().await;
        let _t = TempConfigDir::new();
        let s = EnvFileStore::config();
        assert!(s.store(&ctx(), "", "value").await.is_err());
        assert!(s.store(&ctx(), "BAD=NAME", "value").await.is_err());
        assert!(s.store(&ctx(), "BAD\nNAME", "value").await.is_err());
        assert!(s.store(&ctx(), "NAME", "multi\nline").await.is_err());
    }

    #[test]
    fn upsert() {
        assert_eq!(upsert_env_line("", "KEY", "v"), "KEY=v\n");
        assert_eq!(upsert_env_line("KEY=old\n", "KEY", "new"), "KEY=new\n");
        assert_eq!(upsert_env_line("OTHER=x\n", "KEY", "v"), "OTHER=x\nKEY=v\n");
        assert_eq!(
            upsert_env_line("#KEY=old\n", "KEY", "v"),
            "#KEY=old\nKEY=v\n"
        );
        assert_eq!(upsert_env_line("KEY =old\n", "KEY", "new"), "KEY=new\n");
    }

    #[test]
    fn secret_stores_always_end_with_config_env_file() {
        let _g = global_lock_blocking();
        let stores = secret_stores();
        assert_eq!(stores.last().unwrap().name(), "config-env-file");
        let mut names: Vec<String> = default_sources().into_iter().map(|s| s.name).collect();
        names.push("config-env-file".into());
        for s in &stores {
            assert!(
                names.iter().any(|n| n == s.name()),
                "store {:?} has no matching default source",
                s.name()
            );
        }
    }
}
