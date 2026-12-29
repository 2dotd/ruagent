//! Port of `cmd/root/sandbox_cloud.go`: sandbox launch-option validation.
//!
//! Staged: `cloudAgentArgs` / `runInCloudSandbox` (the `--cloud` path) are
//! not ported; `run_in_sandbox` reports `--cloud` as not implemented.

use std::time::Duration;

use ruagent_sandbox::Options;

use super::sandbox::RunFlagSet;
use crate::error::{CliError, Result};

/// Go `validateSandboxOptions`.
pub(super) fn validate_sandbox_options(
    flags: &RunFlagSet<'_>,
    enabled: bool,
    opts: &Options,
) -> Result<()> {
    let err = |msg: String| Err(CliError::usage(msg));
    for name in ["sandbox-kit", "template"] {
        if flags.changed(name) && flags.value(name).trim().is_empty() {
            return err(format!("--{name} must not be empty"));
        }
    }
    if opts.kits.iter().any(|r| r.trim().is_empty()) {
        return err("--kit must not be empty".into());
    }
    for name in ["sandbox-kit", "kit", "kit-arg", "sandbox-ttl"] {
        if flags.changed(name) && !enabled {
            return err(format!("--{name} requires --sandbox"));
        }
    }
    if flags.changed("sandbox-ttl") && !opts.cloud {
        return err("--sandbox-ttl requires --cloud".into());
    }
    if opts.cloud && (opts.ttl.is_zero() || opts.ttl > Duration::from_secs(24 * 3600)) {
        return err("--sandbox-ttl must be greater than zero and at most 24h".into());
    }
    if !opts.kit_args.is_empty() && opts.workload.is_empty() && opts.kits.is_empty() {
        return err("--kit-arg requires --sandbox-kit or --kit".into());
    }
    if opts.cloud && flags.changed("template") && !opts.kits.is_empty() {
        return err(
            "--cloud --template cannot be combined with --kit; use --sandbox-kit for a composed workload"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "sandbox_cloud_tests.rs"]
mod tests;
