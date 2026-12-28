//! Port of `pkg/tools/mcp/gateway.go`: `docker:` refs run through
//! `docker mcp gateway run`, with secrets and config written to temp files
//! only while the subprocess is acquired.
//!
//! The catalog lookup (`pkg/gateway`) lives in platform-ext (ru-runtime-loop);
//! until it lands, callers supply it through [`ServerSpecResolver`].

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_platform::environment::Provider;
use ruagent_tools::capabilities::{
    ChangeSubscriber, Describer, Instructable, Named, Restartable, StartReporter, Startable,
};
use ruagent_tools::lifecycle::Policy;
use serde::{Deserialize, Serialize};

use crate::stdio::StdioMcpClient;
use crate::toolset::Toolset;

/// Go `gateway.DockerCatalogURL`.
pub const DOCKER_CATALOG_URL: &str = "https://desktop.docker.com/mcp/catalog/v3/catalog.yaml";
const SECRETS_FILE_PREFIX: &str = "mcp-secrets-";
const CONFIG_FILE_PREFIX: &str = "mcp-config-";
const STALE_TEMP_FILE_AGE: Duration = Duration::from_secs(24 * 3600);

/// Go `gateway.Secret`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret {
    pub name: String,
    pub env: String,
    #[serde(default)]
    pub example: String,
}

/// Go `gateway.Remote`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSpec {
    pub url: String,
    #[serde(default)]
    pub transport_type: String,
}

/// Go `gateway.ServerSpec` (fields used by the MCP creator).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSpec {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub remote: RemoteSpec,
    #[serde(default)]
    pub secrets: Vec<Secret>,
}

/// Seam for Go `gateway.ServerSpec(ctx, name)`.
#[async_trait]
pub trait ServerSpecResolver: Send + Sync {
    async fn server_spec(&self, ctx: &Context, name: &str) -> Result<ServerSpec>;
}

/// Go `gateway.ParseServerRef`.
pub fn parse_server_ref(r: &str) -> &str {
    r.strip_prefix("docker:").unwrap_or(r)
}

#[derive(Default)]
struct Files {
    secrets: Option<PathBuf>,
    config: Option<PathBuf>,
}

/// Go `GatewayToolset`.
pub struct GatewayToolset {
    inner: Arc<Toolset>,
    server_name: String,
    secrets: Vec<Secret>,
    config: Vec<u8>,
    env: Arc<dyn Provider>,
    files: tokio::sync::Mutex<Files>,
}

impl GatewayToolset {
    /// Go `NewGatewayToolset`: inert until Start.
    pub fn new(
        name: &str,
        server_name: &str,
        secrets: Vec<Secret>,
        config: &serde_json::Value,
        env: Arc<dyn Provider>,
        cwd: &str,
        policy: Option<Policy>,
    ) -> std::result::Result<Arc<Self>, String> {
        let mut m = serde_json::Map::new();
        m.insert(server_name.to_string(), config.clone());
        let config = serde_yaml::to_string(&serde_json::Value::Object(m))
            .map_err(|e| format!("marshaling config: {e}"))?
            .into_bytes();
        let policy = policy.unwrap_or_default();
        let client = Arc::new(StdioMcpClient::new("docker", vec![], vec![], cwd));
        let inner = Toolset::with_client(
            name,
            "docker",
            &format!("mcp(ref={server_name})"),
            client,
            policy,
        );
        Ok(Arc::new(Self {
            inner,
            server_name: server_name.to_string(),
            secrets,
            config,
            env,
            files: tokio::sync::Mutex::new(Files::default()),
        }))
    }

    pub fn toolset(&self) -> &Arc<Toolset> {
        &self.inner
    }

    async fn prepare(&self, ctx: &Context, files: &mut Files) -> std::result::Result<(), String> {
        if files.secrets.is_some() && files.config.is_some() {
            return Ok(());
        }
        run_startup_sweep();
        let secrets =
            write_secrets_to_file(ctx, &self.server_name, &self.secrets, self.env.as_ref())
                .await
                .map_err(|e| format!("writing secrets to file: {e}"))?;
        let config = match write_temp_file(CONFIG_FILE_PREFIX, &self.config) {
            Ok(p) => p,
            Err(e) => {
                let _ = remove_if_exists(Some(&secrets));
                return Err(format!("writing config to file: {e}"));
            }
        };
        let client = self
            .inner
            .client()
            .as_any()
            .downcast_ref::<StdioMcpClient>()
            .ok_or("gateway toolset requires stdio MCP client")?;
        client.set_args(vec![
            "mcp".into(),
            "gateway".into(),
            "run".into(),
            "--servers".into(),
            self.server_name.clone(),
            "--catalog".into(),
            DOCKER_CATALOG_URL.into(),
            "--secrets".into(),
            secrets.to_string_lossy().into_owned(),
            "--config".into(),
            config.to_string_lossy().into_owned(),
        ]);
        files.secrets = Some(secrets);
        files.config = Some(config);
        Ok(())
    }

    fn clean_up(files: &mut Files) -> std::result::Result<(), String> {
        let a = remove_if_exists(files.secrets.take().as_deref());
        let b = remove_if_exists(files.config.take().as_deref());
        match (a, b) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(error = %e, "Failed to clean up MCP Gateway temp files");
                Err(e.to_string())
            }
        }
    }

    pub async fn start(&self, ctx: &Context) -> Result<()> {
        let mut files = self.files.lock().await;
        self.prepare(ctx, &mut files)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
        if let Err(e) = self.inner.start(ctx).await {
            let _ = Self::clean_up(&mut files);
            return Err(e);
        }
        Ok(())
    }

    pub async fn restart(&self, ctx: &Context) -> Result<()> {
        let mut files = self.files.lock().await;
        self.prepare(ctx, &mut files)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
        if let Err(e) = self.inner.restart(ctx).await {
            let _ = Self::clean_up(&mut files);
            return Err(e);
        }
        Ok(())
    }

    pub async fn stop(&self, ctx: &Context) -> Result<()> {
        let mut files = self.files.lock().await;
        let stop = self.inner.stop(ctx).await;
        let clean = Self::clean_up(&mut files);
        stop?;
        clean.map_err(|e| Error::Other(anyhow::anyhow!(e)))
    }

    #[cfg(test)]
    async fn files_exist(&self) -> bool {
        let f = self.files.lock().await;
        f.secrets.is_some() || f.config.is_some()
    }
}

fn remove_if_exists(p: Option<&Path>) -> std::io::Result<()> {
    match p.map(std::fs::remove_file) {
        Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Go `writeSecretsToFile`: `NAME=value` lines; missing or multi-line values fail.
pub async fn write_secrets_to_file(
    ctx: &Context,
    server: &str,
    secrets: &[Secret],
    env: &dyn Provider,
) -> std::result::Result<PathBuf, String> {
    let mut lines = Vec::new();
    for s in secrets {
        let v = env.get(ctx, &s.env).await.unwrap_or_default();
        if v.is_empty() {
            return Err(format!(
                "missing environment variable {} required by MCP server {server}",
                s.env
            ));
        }
        if v.contains(['\n', '\r']) {
            return Err(format!("secret {} contains newline characters", s.env));
        }
        lines.push(format!("{}={v}", s.name));
    }
    write_temp_file(SECRETS_FILE_PREFIX, lines.join("\n").as_bytes()).map_err(|e| e.to_string())
}

/// Go `writeTempFile` with `<prefix><pid>-<random>` names (0600 on Unix).
pub fn write_temp_file(prefix: &str, content: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let mut f = tempfile::Builder::new()
        .prefix(&format!("{prefix}{}-", std::process::id()))
        .rand_bytes(10)
        .tempfile()?;
    f.write_all(content)?;
    let (_, path) = f.keep().map_err(|e| e.error)?;
    Ok(path)
}

/// Go `parseGatewayTempName`: `(pid, ours)`.
pub fn parse_gateway_temp_name(name: &str) -> (Option<&str>, bool) {
    let Some(rest) = name
        .strip_prefix(SECRETS_FILE_PREFIX)
        .or_else(|| name.strip_prefix(CONFIG_FILE_PREFIX))
    else {
        return (None, false);
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match rest.split_once('-') {
        None => (None, digits(rest)),
        // Random suffixes from tempfile are alphanumeric (Go's are digits).
        Some((pid, random))
            if digits(pid)
                && !random.is_empty()
                && random.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            (Some(pid), true)
        }
        Some(_) => (None, false),
    }
}

/// Go `sweepStaleGatewayTempFiles`: removes other processes' files older than `max_age`.
pub fn sweep_stale_gateway_temp_files(
    dir: &Path,
    current_pid: u32,
    now: SystemTime,
    max_age: Duration,
) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let own = current_pid.to_string();
    let cutoff = now.checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut first_err = None;
    for e in entries.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let (pid, ours) = parse_gateway_temp_name(&name);
        if !ours || pid == Some(own.as_str()) {
            continue;
        }
        let Ok(modified) = e.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified >= cutoff {
            continue;
        }
        if let Err(err) = std::fs::remove_file(e.path()) {
            if err.kind() != std::io::ErrorKind::NotFound && first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    first_err.map_or(Ok(()), Err)
}

fn run_startup_sweep() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir();
        if let Err(e) = sweep_stale_gateway_temp_files(&dir, std::process::id(), SystemTime::now(), STALE_TEMP_FILE_AGE) {
            tracing::warn!(error = %e, dir = %dir.display(), "Failed to sweep stale MCP Gateway temp files");
        }
    });
}

#[async_trait]
impl ToolSet for GatewayToolset {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.list_tools(ctx).await
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        // Lifecycle goes through the wrapper (temp files); the rest delegates.
        ruagent_tools::provide_caps!(
            self,
            cap,
            dyn Startable,
            dyn Restartable,
            dyn StartReporter,
            dyn Describer,
            dyn Named,
            dyn Instructable,
            Self
        )
        .or_else(|| self.inner.clone().provide(cap))
    }
}

#[async_trait]
impl Startable for GatewayToolset {
    async fn start(&self, ctx: &Context) -> Result<()> {
        GatewayToolset::start(self, ctx).await
    }
    async fn stop(&self, ctx: &Context) -> Result<()> {
        GatewayToolset::stop(self, ctx).await
    }
}

#[async_trait]
impl Restartable for GatewayToolset {
    async fn restart(&self, ctx: &Context) -> Result<()> {
        GatewayToolset::restart(self, ctx).await
    }
}

#[async_trait]
impl StartReporter for GatewayToolset {
    async fn is_started(&self) -> bool {
        self.inner.is_started()
    }
}

impl Describer for GatewayToolset {
    fn describe(&self) -> String {
        self.inner.describe()
    }
}

impl Named for GatewayToolset {
    fn name(&self) -> String {
        Named::name(&*self.inner)
    }
}

impl Instructable for GatewayToolset {
    fn instructions(&self) -> String {
        self.inner.instructions()
    }
}

/// Exposed for capability checks in tests.
pub fn subscribes(ts: &Arc<GatewayToolset>) -> bool {
    let dynts: Arc<dyn ToolSet> = ts.clone();
    ruagent_core::tools::as_cap::<dyn ChangeSubscriber>(&dynts).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_platform::environment::MapEnvProvider;
    use std::collections::BTreeMap;

    fn env(pairs: &[(&str, &str)]) -> Arc<dyn Provider> {
        let m: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Arc::new(MapEnvProvider::new(m))
    }

    #[test]
    fn parse_names() {
        assert_eq!(
            parse_server_ref("docker:github-official"),
            "github-official"
        );
        assert_eq!(parse_server_ref("fetch"), "fetch");
        assert_eq!(
            parse_gateway_temp_name("mcp-secrets-123-abc9"),
            (Some("123"), true)
        );
        assert_eq!(parse_gateway_temp_name("mcp-config-42"), (None, true));
        assert_eq!(parse_gateway_temp_name("mcp-config-x-1"), (None, false));
        assert_eq!(parse_gateway_temp_name("other-1-2"), (None, false));
        assert_eq!(parse_gateway_temp_name("mcp-secrets-"), (None, false));
    }

    #[test]
    fn sweep_removes_only_stale_foreign_files() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            "mcp-secrets-1-a",
            "mcp-config-2-b",
            "mcp-secrets-999-own",
            "unrelated",
            "mcp-secretsX-1-a",
        ] {
            std::fs::write(d.path().join(n), "x").unwrap();
        }
        std::fs::create_dir(d.path().join("mcp-config-3-dir")).unwrap();
        let later = SystemTime::now() + Duration::from_secs(48 * 3600);
        sweep_stale_gateway_temp_files(d.path(), 999, later, STALE_TEMP_FILE_AGE).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "mcp-config-3-dir",
                "mcp-secrets-999-own",
                "mcp-secretsX-1-a",
                "unrelated"
            ]
        );
        // Fresh files survive.
        std::fs::write(d.path().join("mcp-secrets-1-a"), "x").unwrap();
        sweep_stale_gateway_temp_files(d.path(), 999, SystemTime::now(), STALE_TEMP_FILE_AGE)
            .unwrap();
        assert!(d.path().join("mcp-secrets-1-a").exists());
        assert!(sweep_stale_gateway_temp_files(
            &d.path().join("missing"),
            1,
            SystemTime::now(),
            STALE_TEMP_FILE_AGE
        )
        .is_ok());
    }

    #[test]
    fn sweep_age_boundary() {
        // Go TestSweepStaleGatewayTempFiles_AgeBoundary: a maxAge different
        // from staleTempFileAge proves the parameter is honored.
        let d = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let max_age = Duration::from_secs(3600);
        let at_cutoff = d.path().join("mcp-secrets-99999-1");
        let just_past = d.path().join("mcp-config-8888");
        std::fs::write(&at_cutoff, b"x").unwrap();
        std::fs::write(&just_past, b"x").unwrap();
        let set_mtime = |p: &std::path::Path, t: SystemTime| {
            filetime::set_file_mtime(p, filetime::FileTime::from_system_time(t)).unwrap();
        };
        set_mtime(&at_cutoff, now - max_age);
        set_mtime(&just_past, now - max_age - Duration::from_secs(1));
        sweep_stale_gateway_temp_files(d.path(), 4242, now, max_age).unwrap();
        assert!(at_cutoff.exists(), "exactly maxAge old is not yet stale");
        assert!(!just_past.exists(), "one second past maxAge is stale");
    }

    #[cfg(unix)]
    #[test]
    fn sweep_ignores_symlinks() {
        // Go TestSweepStaleGatewayTempFiles_IgnoresSymlinks: the link carries
        // a sweepable stale name; only its type protects it.
        let d = tempfile::tempdir().unwrap();
        let target_dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let stale = now - STALE_TEMP_FILE_AGE - Duration::from_secs(3600);
        let target = target_dir.path().join("target");
        std::fs::write(&target, b"x").unwrap();
        filetime::set_file_mtime(&target, filetime::FileTime::from_system_time(stale)).unwrap();
        let link = d.path().join("mcp-secrets-777-x");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        sweep_stale_gateway_temp_files(d.path(), 4242, now, STALE_TEMP_FILE_AGE).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert!(target.exists(), "out-of-dir target must not be touched");
    }

    #[test]
    fn write_temp_file_content_and_permissions() {
        // Go TestWriteTempFile_ContentAndPermissions. 🔁 The temp-dir identity
        // assertion is skipped (macOS /var ↔ /private/var symlink); tempfile
        // places the file in std::env::temp_dir like Go's redirectTempDir.
        let p = write_temp_file(SECRETS_FILE_PREFIX, b"KEY=value").unwrap();
        assert!(
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{SECRETS_FILE_PREFIX}{}-", std::process::id())),
            "{}",
            p.display()
        );
        assert_eq!(std::fs::read(&p).unwrap(), b"KEY=value");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "temp files must be 0600");
        }
        std::fs::remove_file(p).unwrap();
    }

    #[tokio::test]
    async fn write_secrets_to_file_rows() {
        let ctx = Context::background();
        let secrets = vec![Secret {
            name: "github.token".into(),
            env: "GH_TOKEN".into(),
            ..Default::default()
        }];
        let p = write_secrets_to_file(
            &ctx,
            "github",
            &secrets,
            env(&[("GH_TOKEN", "t0k")]).as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "github.token=t0k");
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!("mcp-secrets-{}-", std::process::id())));
        std::fs::remove_file(p).unwrap();
        let e = write_secrets_to_file(&ctx, "github", &secrets, env(&[]).as_ref())
            .await
            .unwrap_err();
        assert_eq!(
            e,
            "missing environment variable GH_TOKEN required by MCP server github"
        );
        let e = write_secrets_to_file(
            &ctx,
            "github",
            &secrets,
            env(&[("GH_TOKEN", "a\nb")]).as_ref(),
        )
        .await
        .unwrap_err();
        assert_eq!(e, "secret GH_TOKEN contains newline characters");
    }

    #[tokio::test]
    async fn gateway_is_inert_until_start_and_failed_start_leaves_no_files() {
        let secrets = vec![Secret {
            name: "s".into(),
            env: "MISSING".into(),
            ..Default::default()
        }];
        let gt = GatewayToolset::new(
            "gh",
            "github-official",
            secrets,
            &serde_json::json!({"a": 1}),
            env(&[]),
            "",
            None,
        )
        .unwrap();
        assert!(!gt.files_exist().await);
        assert_eq!(gt.describe(), "mcp(ref=github-official)");
        assert!(gt.start(&Context::background()).await.is_err());
        assert!(!gt.files_exist().await, "secret error leaves no files");
        assert!(subscribes(&gt), "inner capabilities stay reachable");
    }
}
