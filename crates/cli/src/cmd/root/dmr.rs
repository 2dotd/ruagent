//! Port of `cmd/root/dmr.go`: the Docker connection DMR uses (CLI args for
//! every `docker model …` call), derived from the docker CLI flags or, when
//! running standalone, from the environment and `~/.docker/config.json`.
//!
//! Deviation: the Rust DMR client records the dial func instead of dialing
//! `docker system dial-stdio` (see ruagent-model `dmrmodels/docker.rs`), so
//! only the args are threaded through the context.

use std::path::{Path, PathBuf};

use ruagent_core::Context;
use ruagent_model::provider::dmr::dmrmodels::context_with_docker_connection;

/// Go `command.DefaultContextName`.
pub const DEFAULT_CONTEXT_NAME: &str = "default";

/// A docker CLI flag value plus whether it was set on the command line
/// (pflag `Changed`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flag<T> {
    pub value: T,
    pub changed: bool,
}

impl<T> Flag<T> {
    pub fn set(value: T) -> Self {
        Self {
            value,
            changed: true,
        }
    }
}

/// The docker CLI client flags `dmrDockerArgs` reads (Go
/// `cliflags.ClientOptions.InstallFlags`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerFlags {
    pub config: Flag<String>,
    pub context: Flag<String>,
    pub host: Flag<String>,
    pub tls: Flag<bool>,
    pub tlsverify: Flag<bool>,
    pub tlscacert: Flag<String>,
    pub tlscert: Flag<String>,
    pub tlskey: Flag<String>,
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Go `dockerconfig.Dir()`: `$DOCKER_CONFIG`, else `~/.docker`.
pub fn docker_config_dir() -> PathBuf {
    let dir = env("DOCKER_CONFIG");
    if !dir.is_empty() {
        return PathBuf::from(dir);
    }
    ruagent_support::paths::get_home_dir().join(".docker")
}

impl DockerFlags {
    /// The defaults docker's `InstallFlags` gives a fresh flag set
    /// (standalone mode: nothing changed).
    pub fn defaults() -> Self {
        let cert_dir = {
            let p = env("DOCKER_CERT_PATH");
            if p.is_empty() {
                docker_config_dir()
            } else {
                PathBuf::from(p)
            }
        };
        let path = |f: &str| Flag {
            value: cert_dir.join(f).to_string_lossy().into_owned(),
            changed: false,
        };
        Self {
            tlsverify: Flag {
                value: !env("DOCKER_TLS_VERIFY").is_empty(),
                changed: false,
            },
            tlscacert: path("ca.pem"),
            tlscert: path("cert.pem"),
            tlskey: path("key.pem"),
            ..Default::default()
        }
    }
}

fn absolute(p: &str) -> std::io::Result<String> {
    std::path::absolute(Path::new(p)).map(|p| p.to_string_lossy().into_owned())
}

/// Go `config.Load(dir).CurrentContext`; a missing or unreadable config is
/// the default context.
fn current_context(config_dir: &str) -> String {
    let path = Path::new(config_dir).join("config.json");
    let Ok(data) = std::fs::read(&path) else {
        return String::new();
    };
    match serde_json::from_slice::<serde_json::Value>(&data) {
        Ok(v) => v["currentContext"].as_str().unwrap_or_default().to_string(),
        Err(e) => {
            tracing::debug!(error = %e, "Failed to load Docker config");
            String::new()
        }
    }
}

/// Go `dmrDockerArgs`: `--config` (absolute), `--tls*` when changed, then
/// either `--host` (absolute unix socket) or `--context`, then the TLS file
/// flags when TLS is in play. `current_context` is the docker CLI's current
/// context when running as a plugin.
pub fn dmr_docker_args(
    flags: &DockerFlags,
    current_cli_context: Option<&str>,
) -> Result<Vec<String>, String> {
    let config_dir = if flags.config.value.is_empty() {
        docker_config_dir().to_string_lossy().into_owned()
    } else {
        flags.config.value.clone()
    };
    let config_dir =
        absolute(&config_dir).map_err(|e| format!("resolving Docker config directory: {e}"))?;
    let mut args = vec![format!("--config={config_dir}")];
    for (name, f) in [("tls", &flags.tls), ("tlsverify", &flags.tlsverify)] {
        if f.changed {
            args.push(format!("--{name}={}", f.value));
        }
    }

    let mut context_name = flags.context.value.clone();
    if context_name.is_empty() && !flags.host.changed {
        context_name = if let Some(c) = current_cli_context {
            c.to_string()
        } else if !env("DOCKER_HOST").is_empty() {
            DEFAULT_CONTEXT_NAME.to_string()
        } else if !env("DOCKER_CONTEXT").is_empty() {
            env("DOCKER_CONTEXT")
        } else {
            current_context(&config_dir)
        };
    }
    if flags.host.changed
        || (context_name == DEFAULT_CONTEXT_NAME && !env("DOCKER_HOST").is_empty())
    {
        let mut host = if flags.host.changed {
            flags.host.value.clone()
        } else {
            env("DOCKER_HOST")
        };
        if let Some(socket) = host
            .trim()
            .strip_prefix("unix://")
            .filter(|s| !s.is_empty())
        {
            let path = absolute(socket).map_err(|e| format!("resolving Docker socket: {e}"))?;
            host = format!("unix://{path}");
        }
        args.push(format!("--host={host}"));
    } else {
        let name = if context_name.is_empty() {
            DEFAULT_CONTEXT_NAME
        } else {
            &context_name
        };
        args.push(format!("--context={name}"));
    }

    let (tls, tls_verify) = (flags.tls.value, flags.tlsverify.value);
    for (name, f) in [
        ("tlscacert", &flags.tlscacert),
        ("tlscert", &flags.tlscert),
        ("tlskey", &flags.tlskey),
    ] {
        if !f.changed && !tls && !tls_verify && !flags.tlsverify.changed {
            continue;
        }
        let mut path = f.value.clone();
        if !f.changed && name != "tlscacert" && !Path::new(&path).exists() {
            path.clear();
        }
        if !path.is_empty() {
            path = absolute(&path).map_err(|e| format!("resolving Docker --{name}: {e}"))?;
        }
        args.push(format!("--{name}={path}"));
    }
    Ok(args)
}

/// Go `withDMRDockerConnection(ctx, nil, nil)` for the standalone binary.
pub fn with_dmr_docker_connection(ctx: &Context) -> Result<Context, String> {
    let args = dmr_docker_args(&DockerFlags::defaults(), None)?;
    Ok(context_with_docker_connection(ctx, args, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{lock, EnvGuard};

    fn clear_env() -> Vec<EnvGuard> {
        [
            "DOCKER_HOST",
            "DOCKER_CONTEXT",
            "DOCKER_TLS_VERIFY",
            "DOCKER_CERT_PATH",
        ]
        .iter()
        .map(|n| EnvGuard::set(n, ""))
        .collect()
    }

    /// Go `TestDMRDockerConnectionAnchorsPaths`: relative paths are
    /// resolved against the cwd at selection time.
    #[test]
    fn anchors_relative_paths() {
        let _g = lock();
        let _e = clear_env();
        let flags = DockerFlags {
            context: Flag::set("desktop-test".into()),
            config: Flag::set("./docker-config".into()),
            tlsverify: Flag::set(true),
            tlscacert: Flag::set("./tls/ca.pem".into()),
            tlscert: Flag::set("./tls/cert.pem".into()),
            tlskey: Flag::set("./tls/key.pem".into()),
            ..Default::default()
        };
        let cwd = std::env::current_dir().unwrap();
        let args = dmr_docker_args(&flags, None).unwrap();
        for (flag, path) in [
            ("config", "docker-config"),
            ("tlscacert", "tls/ca.pem"),
            ("tlscert", "tls/cert.pem"),
            ("tlskey", "tls/key.pem"),
        ] {
            let want = format!("--{flag}={}", cwd.join(path).display());
            assert!(args.contains(&want), "missing {want}: {args:?}");
        }
        assert!(args.contains(&"--context=desktop-test".to_string()));
        assert!(args.contains(&"--tlsverify=true".to_string()));
    }

    /// Go `TestDMRDockerConnection` key rows: context selection order and
    /// DOCKER_HOST normalisation.
    #[test]
    fn context_and_host_selection() {
        let _g = lock();
        let _e = clear_env();
        let cfg = tempfile::TempDir::new().unwrap();
        let config = Flag::set(cfg.path().to_string_lossy().into_owned());
        let base = DockerFlags {
            config: config.clone(),
            ..Default::default()
        };

        let args = dmr_docker_args(&base, None).unwrap();
        assert_eq!(args.last().unwrap(), "--context=default");

        std::fs::write(
            cfg.path().join("config.json"),
            r#"{"currentContext":"from-file"}"#,
        )
        .unwrap();
        assert_eq!(
            dmr_docker_args(&base, None).unwrap().last().unwrap(),
            "--context=from-file"
        );

        let _c = EnvGuard::set("DOCKER_CONTEXT", "from-env");
        assert_eq!(
            dmr_docker_args(&base, None).unwrap().last().unwrap(),
            "--context=from-env"
        );
        assert_eq!(
            dmr_docker_args(&base, Some("plugin-ctx"))
                .unwrap()
                .last()
                .unwrap(),
            "--context=plugin-ctx",
            "the docker CLI's current context wins"
        );

        let _h = EnvGuard::set("DOCKER_HOST", "unix://rel.sock");
        let want = format!(
            "--host=unix://{}",
            std::env::current_dir().unwrap().join("rel.sock").display()
        );
        assert_eq!(dmr_docker_args(&base, None).unwrap().last().unwrap(), &want);

        let explicit = DockerFlags {
            config,
            host: Flag::set("tcp://1.2.3.4:2376".into()),
            ..Default::default()
        };
        assert_eq!(
            dmr_docker_args(&explicit, None).unwrap().last().unwrap(),
            "--host=tcp://1.2.3.4:2376"
        );
    }

    /// Go `TestDMRDockerConnectionTLSDefaults`: unchanged cert/key defaults
    /// that do not exist are passed empty; the CA path always passes.
    #[test]
    fn tls_defaults() {
        let _g = lock();
        let _e = clear_env();
        let certs = tempfile::TempDir::new().unwrap();
        let _p = EnvGuard::set("DOCKER_CERT_PATH", certs.path().to_str().unwrap());
        let _v = EnvGuard::set("DOCKER_TLS_VERIFY", "1");
        let mut flags = DockerFlags::defaults();
        flags.config = Flag::set(certs.path().to_string_lossy().into_owned());
        let args = dmr_docker_args(&flags, None).unwrap();
        let ca = format!("--tlscacert={}", certs.path().join("ca.pem").display());
        assert!(args.contains(&ca), "{args:?}");
        assert!(args.contains(&"--tlscert=".to_string()));
        assert!(args.contains(&"--tlskey=".to_string()));

        let _v = EnvGuard::set("DOCKER_TLS_VERIFY", "");
        let args = dmr_docker_args(&DockerFlags::defaults(), None).unwrap();
        assert!(!args.iter().any(|a| a.starts_with("--tls")), "{args:?}");
    }
}
