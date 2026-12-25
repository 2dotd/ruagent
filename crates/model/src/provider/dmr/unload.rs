//! Port of `dmr/unload.go`: per-model unload endpoint resolution for
//! DMR-served models. Go delegates to `dmrmodels.UnloadURL`; the algorithm
//! (absolute override verbatim, rooted/relative override rebased onto the
//! base host, default `_unload` derived by replacing the trailing `/v1`
//! segment) lives in [`crate::provider::dmr::dmrmodels::unload_url`].

pub use super::dmrmodels::unload_url;

/// Identifies Docker Model Runner in agent configurations (Go `ProviderType`).
pub use super::dmrmodels::PROVIDER_TYPE;

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `TestUnloadURL` (unload_test.go): covers every branch of the
    /// URL-resolution algorithm in one place. Table-driven Go, so one Rust fn
    /// asserting all 10 rows inline.
    #[test]
    fn unload_url_resolution() {
        // Default derivation (no unload_api set).
        assert_eq!(
            unload_url("http://127.0.0.1:12434/engines/v1/", "").unwrap(),
            "http://127.0.0.1:12434/engines/_unload"
        );
        assert_eq!(
            unload_url("http://127.0.0.1:12434/engines/v1", "").unwrap(),
            "http://127.0.0.1:12434/engines/_unload"
        );
        assert_eq!(
            unload_url("http://_/exp/vDD4.40/engines/v1", "").unwrap(),
            "http://_/exp/vDD4.40/engines/_unload"
        );
        assert_eq!(
            unload_url("http://127.0.0.1:12434/engines/llama.cpp/v1/", "").unwrap(),
            "http://127.0.0.1:12434/engines/llama.cpp/_unload"
        );

        // Override paths and absolute URLs.
        assert_eq!(
            unload_url("http://anything", "https://api.example.com/unload").unwrap(),
            "https://api.example.com/unload"
        );
        assert_eq!(
            unload_url("http://localhost:12434/engines/v1", "/engines/_unload").unwrap(),
            "http://localhost:12434/engines/_unload"
        );
        assert_eq!(
            unload_url("http://localhost:12434/engines/v1", "engines/_unload").unwrap(),
            "http://localhost:12434/engines/_unload"
        );

        // Skip / error cases.
        assert_eq!(unload_url("", "").unwrap(), "");
        let err = unload_url("", "/engines/_unload").unwrap_err();
        assert!(err.contains("is not absolute"), "{err}");
        let err = unload_url("localhost:12434/engines/v1", "/engines/_unload").unwrap_err();
        assert!(err.contains("is not absolute"), "{err}");
    }
}
