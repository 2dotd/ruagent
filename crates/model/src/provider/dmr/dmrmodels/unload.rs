//! Port of `dmrmodels/unload.go`: DMR unload endpoint resolution.

/// Identifies Docker Model Runner in agent configurations (Go
/// `ProviderType`).
pub const PROVIDER_TYPE: &str = "dmr";

/// Go `UnloadURL`: resolves an absolute or host-relative override, defaulting
/// to the engine's `_unload` endpoint. Empty inputs disable unloading.
pub fn unload_url(base_url: &str, unload_api: &str) -> Result<String, String> {
    if unload_api.starts_with("http://") || unload_api.starts_with("https://") {
        return Ok(unload_api.to_string());
    }
    if base_url.is_empty() && unload_api.is_empty() {
        return Ok(String::new());
    }
    let mut u = reqwest::Url::parse(base_url).map_err(|_| not_absolute(base_url))?;
    if u.scheme().is_empty() || u.host_str().unwrap_or("").is_empty() {
        return Err(not_absolute(base_url));
    }
    let path = u.path().to_string();
    let new_path = if unload_api.is_empty() {
        // Go: TrimSuffix(TrimSuffix(u.Path, "/"), "/v1") + "/_unload"
        let trimmed = path.strip_suffix('/').unwrap_or(path.as_str());
        let trimmed = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
        format!("{trimmed}/_unload")
    } else if unload_api.starts_with('/') {
        unload_api.to_string()
    } else {
        format!("/{unload_api}")
    };
    u.set_path(&new_path);
    Ok(u.to_string())
}

fn not_absolute(base_url: &str) -> String {
    format!("base_url {base_url:?} is not absolute; cannot resolve unload endpoint")
}
