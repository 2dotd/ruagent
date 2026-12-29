//! Port of `runPushCommand` / `runPullCommand` (`cmd/root/push.go`,
//! `pull.go`) over configload `oci`, platform-ext `content`, `remote` and
//! `protect`.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::Arc;
use std::time::SystemTime;

use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::oci::{
    package_file_as_oci_to_store, PackageOptions, ProtectMode, Protector,
};
use ruagent_core::Context;
use ruagent_platform_ext::content;
use ruagent_platform_ext::protect::{self, Key, Mode, Statement};
use ruagent_platform_ext::remote;

use super::share::{effective_key, ENV_ENCRYPT_KEY};
use crate::error::{CliError, Result};

fn rt_err(e: impl std::fmt::Display) -> CliError {
    CliError::Runtime(e.to_string())
}

/// Go `resolveKey`: --key, else the env var; `None` when neither is set.
pub fn resolve_key(flag: &str) -> Result<Option<Key>> {
    let value = effective_key(flag);
    if value.is_empty() {
        return Ok(None);
    }
    protect::resolve_key(&value).map(Some).map_err(rt_err)
}

/// `protect.Key` behind configload's `Protector` seam (Go
/// `oci.WithProtection`: statement + `Key.Protect`).
struct KeyProtector(Key);

impl Protector for KeyProtector {
    fn protect(
        &self,
        annotations: &mut BTreeMap<String, String>,
        data: &[u8],
        reference: &str,
        created_at: SystemTime,
        mode: ProtectMode,
    ) -> std::result::Result<(), String> {
        let created: chrono::DateTime<chrono::Utc> = created_at.into();
        let stmt = protect::new_statement(reference, data, created).map_err(|e| e.to_string())?;
        let mut m: HashMap<String, String> = annotations.clone().into_iter().collect();
        let mode = match mode {
            ProtectMode::Sign => Mode::Sign,
            ProtectMode::Encrypt => Mode::Encrypt,
        };
        self.0
            .protect(&mut m, data, &stmt, mode)
            .map_err(|e| e.to_string())?;
        *annotations = m.into_iter().collect();
        Ok(())
    }
}

/// Go `pushFlags.protection`.
pub fn protection(key_flag: &str, encrypt: bool) -> Result<Option<(Key, ProtectMode)>> {
    let Some(key) = resolve_key(key_flag)? else {
        if encrypt {
            return Err(CliError::usage(format!(
                "--encrypt requires --key or {ENV_ENCRYPT_KEY}"
            )));
        }
        return Ok(None);
    };
    let (mode, pmode) = if encrypt {
        (Mode::Encrypt, ProtectMode::Encrypt)
    } else {
        (Mode::Sign, ProtectMode::Sign)
    };
    key.supports(&mode)
        .map_err(|e| CliError::Runtime(format!("{}: {e}", key.describe())))?;
    Ok(Some((key, pmode)))
}

/// Go `runPushCommand`.
pub fn run_push(
    ctx: &Context,
    out: &mut dyn Write,
    agent_file: &str,
    tag: &str,
    key_flag: &str,
    encrypt: bool,
) -> Result<()> {
    let mut opts = PackageOptions::new().with_versions(Some(ruagent_config::legacy::register));
    if let Some((key, mode)) = protection(key_flag, encrypt)? {
        opts = opts.with_protection(Arc::new(KeyProtector(key)), mode);
    }
    let store = content::Store::new().map_err(rt_err)?;
    let source = resolve(agent_file, None, &ResolveOptions::default())
        .map_err(|e| CliError::Runtime(format!("resolving agent file: {e}")))?;
    let store_key = remote::fully_qualified_reference(tag)
        .map_err(|e| CliError::Runtime(format!("normalizing registry reference: {e}")))?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        package_file_as_oci_to_store(ctx, &*source, &store_key, &store, opts)
            .await
            .map_err(|e| CliError::Runtime(format!("failed to build artifact: {e}")))?;
        writeln!(out, "Pushing agent {agent_file} to {tag}")?;
        remote::push(ctx, tag, &remote::Options::default())
            .await
            .map_err(|e| CliError::Runtime(format!("failed to push artifact: {e}")))?;
        writeln!(out, "Successfully pushed artifact to {tag}")?;
        Ok(())
    })
}

/// Go `runPullCommand`: the YAML is saved as `<ref with / → _>.yaml` in the
/// working directory; with a key it is verified first.
pub fn run_pull(
    ctx: &Context,
    out: &mut dyn Write,
    registry_ref: &str,
    force: bool,
    key_flag: &str,
) -> Result<()> {
    let key = resolve_key(key_flag)?;
    writeln!(out, "Pulling agent {registry_ref}")?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(remote::pull(
        ctx,
        registry_ref,
        force,
        &remote::Options::default(),
    ))
    .map_err(|e| CliError::Runtime(format!("failed to pull artifact: {e}")))?;
    let store = content::Store::new()
        .map_err(|e| CliError::Runtime(format!("failed to open content store: {e}")))?;
    let store_key = remote::fully_qualified_reference(registry_ref)
        .map_err(|e| CliError::Runtime(format!("failed to normalize registry reference: {e}")))?;
    let yaml = store
        .get_artifact(&store_key)
        .map_err(|e| CliError::Runtime(format!("failed to get agent yaml: {e}")))?;
    if let Some(key) = key {
        let meta = store
            .get_artifact_metadata(&store_key)
            .map_err(|e| CliError::Runtime(format!("failed to get artifact metadata: {e}")))?;
        let annotations: HashMap<String, String> = meta.annotations.into_iter().collect();
        let verified = key
            .verify_annotations(&annotations, yaml.as_bytes())
            .and_then(|v| v.check_subject(registry_ref).map(|()| v))
            .map_err(|e| CliError::Runtime(format!("verifying {registry_ref}: {e}")))?;
        writeln!(out, "Verified {}", verified.signature_algorithm_summary())?;
        print_attestation(out, &verified.statement)?;
    }
    let file_name = pulled_file_name(registry_ref);
    std::fs::write(&file_name, yaml)?;
    writeln!(out, "Agent saved to {file_name}")?;
    Ok(())
}

/// Go: `strings.ReplaceAll(registryRef, "/", "_") + ".yaml"`.
pub fn pulled_file_name(registry_ref: &str) -> String {
    format!("{}.yaml", registry_ref.replace('/', "_"))
}

/// Go `printAttestation`.
pub fn print_attestation(out: &mut dyn Write, stmt: &Statement) -> std::io::Result<()> {
    if stmt.subject_name().is_empty() {
        return Ok(());
    }
    writeln!(out, "  image:   {}", stmt.subject_name())?;
    writeln!(out, "  digest:  {}", stmt.digest())?;
    if !stmt.predicate_understood {
        return writeln!(
            out,
            "  note:    predicate {} not understood by this version",
            stmt.predicate_type
        );
    }
    if !stmt.predicate.created.is_empty() {
        writeln!(out, "  created: {}", stmt.predicate.created)?;
    }
    for (field, value) in &stmt.predicate.unknown {
        writeln!(out, "  {field}: {value}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    /// Go `TestResolveKey_Env`: the env var is the fallback; the flag wins.
    #[test]
    fn resolve_key_env() {
        let _g = crate::test_support::lock();
        let _e = crate::test_support::EnvGuard::set(ENV_ENCRYPT_KEY, "");
        assert!(resolve_key("").unwrap().is_none());
        let _k = crate::test_support::EnvGuard::set(ENV_ENCRYPT_KEY, SECRET);
        assert!(resolve_key("").unwrap().is_some());
        assert!(resolve_key("too-short").is_err(), "flag wins over the env");
    }

    /// Go `TestPushFlags_Protection`: sign by default, encrypt on request.
    #[test]
    fn push_flags_protection() {
        let _g = crate::test_support::lock();
        let _e = crate::test_support::EnvGuard::set(ENV_ENCRYPT_KEY, "");
        assert!(protection("", false).unwrap().is_none());
        assert_eq!(
            protection("", true).unwrap_err().to_string(),
            "--encrypt requires --key or DOCKER_AGENT_ENCRYPT_KEY"
        );
        let (_, mode) = protection(SECRET, false).unwrap().unwrap();
        assert_eq!(mode, ProtectMode::Sign);
        let (_, mode) = protection(SECRET, true).unwrap().unwrap();
        assert_eq!(mode, ProtectMode::Encrypt);
    }

    /// The key protector round-trips through `verify_annotations`.
    #[test]
    fn key_protector_round_trip() {
        let key = protect::resolve_key(SECRET).unwrap();
        let data = b"agents:\n  root:\n    model: openai/gpt-4o\n";
        let mut annotations = BTreeMap::new();
        KeyProtector(protect::resolve_key(SECRET).unwrap())
            .protect(
                &mut annotations,
                data,
                "docker.io/org/agent:v1",
                SystemTime::now(),
                ProtectMode::Sign,
            )
            .unwrap();
        let map: HashMap<String, String> = annotations.into_iter().collect();
        let v = key.verify_annotations(&map, data).unwrap();
        v.check_subject("docker.io/org/agent:v1").unwrap();
        assert!(key.verify_annotations(&map, b"tampered").is_err());
    }

    #[test]
    fn pulled_file_name_rows() {
        assert_eq!(pulled_file_name("org/agent:v1"), "org_agent:v1.yaml");
        assert_eq!(pulled_file_name("agent"), "agent.yaml");
    }
}
