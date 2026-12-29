//! Port of `pkg/ahphost/trust/trust_test.go`.

use std::collections::BTreeMap;

use serde_json::Value;

use super::*;

fn path_str(p: &Path) -> &str {
    p.to_str().expect("utf-8 temp path")
}

#[test]
fn workspace_trust_allows() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["repo/sub", "repository"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let trust = WorkspaceTrust {
        enabled: true,
        trusted_uris: vec![wire::file_uri(path_str(&root.join("repo")))],
    };

    assert!(
        WorkspaceTrust::default().allows("/anywhere"),
        "disabled trust allows everything"
    );
    assert!(trust.allows(path_str(&root.join("repo"))));
    assert!(trust.allows(path_str(&root.join("repo").join("sub"))));
    assert!(
        !trust.allows(path_str(&root.join("repository"))),
        "a shared prefix is not a parent"
    );
    assert!(!trust.allows(path_str(root)));
}

#[test]
fn validate_root_config_checks_values() {
    let change = |key: &str, value: &str| RootConfigChangedAction {
        config: BTreeMap::from([(
            key.to_string(),
            serde_json::from_str::<Value>(value).unwrap(),
        )]),
        ..Default::default()
    };
    let tmp = tempfile::tempdir().unwrap();

    validate_root_config(&change(
        KEY,
        &format!(
            r#"{{"enabled":true,"trustedUris":["{}"]}}"#,
            wire::file_uri(path_str(tmp.path()))
        ),
    ))
    .unwrap();
    assert!(validate_root_config(&change(KEY, r#"{"enabled":true}"#)).is_err());
    assert!(validate_root_config(&change(
        KEY,
        r#"{"enabled":true,"trustedUris":["https://example.com"]}"#
    ))
    .is_err());
    assert!(validate_root_config(&change("somethingElse", "true")).is_err());
}
