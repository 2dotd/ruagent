//! Port of docker-agent `pkg/config/hcl/source.go`.
//!
//! Go's `NewSource` decorator wraps a `config.Source`; that trait lives in
//! `ruagent-configload` (a higher crate), so this module exposes the
//! decorator's read step and the loader wraps its own sources with it
//! (deviation 9).

use super::{looks_like_hcl, to_yaml};
use crate::error::Result;

/// `hcl.IsHCLSource`: the `.hcl` extension wins, otherwise the content is
/// sniffed.
pub fn is_hcl_source(name: &str, data: &[u8]) -> bool {
    go_ext(name).eq_ignore_ascii_case(".hcl") || looks_like_hcl(data)
}

/// Body of Go `source.Read`: HCL documents (by name or content) are
/// converted to YAML; anything else passes through untouched.
pub fn read_source(name: &str, data: Vec<u8>) -> Result<Vec<u8>> {
    if !is_hcl_source(name, &data) {
        return Ok(data);
    }
    to_yaml(&data, name).map_err(|e| e.wrap("parsing HCL config file"))
}

/// Go `filepath.Ext`: unlike `Path::extension`, a dot-file such as `.hcl`
/// has extension `.hcl`.
fn go_ext(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rfind('.').map_or("", |i| &base[i..])
}
