//! Port of `cmd/root/catalog_fallback_test.go`.

use super::flags::RuntimeConfig;
use super::run_exec::loader_runtime_config;

#[test]
fn cli_catalog_fallback_with_cold_cache() {
    let config = loader_runtime_config(&RuntimeConfig::default()).unwrap();
    assert!(
        config.models_dev_fallback.is_some(),
        "normal CLI builds retain their offline catalog"
    );

    let store = config.models_dev_store().unwrap();
    assert!(
        !store.all_models().is_empty(),
        "normal CLI builds retain their offline catalog"
    );
}
