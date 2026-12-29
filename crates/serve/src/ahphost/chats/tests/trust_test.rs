//! Port of `pkg/ahphost/chats/trust_test.go`.

use serde_json::json;

use super::harness::rpc_code;
use super::host_test::*;
use crate::ahphost::trust::KEY;
use crate::ahphost::types::{
    ActionType, CreateSessionParams, RootConfigChangedAction, SnapshotState, StateAction,
    ERROR_CODE_PERMISSION_DENIED, ROOT_RESOURCE_URI,
};
use crate::ahphost::wire;

#[tokio::test]
async fn workspace_trust_gates_sessions() {
    let h = start_host(None);
    let (client, init) = h.host.connect(&[ROOT_RESOURCE_URI]).await;
    let mut sub = client.attach_subscription(ROOT_RESOURCE_URI);
    let SnapshotState::RootState(root) = &init.snapshots[0].state else {
        panic!("not a root snapshot");
    };
    let config = root.config.as_ref().expect("root config");
    assert!(config.schema.properties.contains_key(KEY));

    let (trusted, untrusted) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let trusted = trusted.path().to_string_lossy().into_owned();
    let untrusted_dir = untrusted.path().to_string_lossy().into_owned();
    let set_root_config = |config: serde_json::Value| {
        StateAction::RootConfigChanged(RootConfigChangedAction {
            r#type: ActionType::RootConfigChanged,
            config: serde_json::from_value(config).unwrap(),
            ..RootConfigChangedAction::default()
        })
    };
    assert!(
        !client
            .accepted(
                &mut sub,
                ROOT_RESOURCE_URI,
                set_root_config(json!({ "unknown": 1 }))
            )
            .await
    );
    assert!(
        client
            .accepted(
                &mut sub,
                ROOT_RESOURCE_URI,
                set_root_config(json!({
                    KEY: { "enabled": true, "trustedUris": [wire::file_uri(&trusted)] },
                })),
            )
            .await
    );

    let err = client
        .request(
            "resolveSessionConfig",
            json!({ "channel": ROOT_RESOURCE_URI, "workingDirectory": wire::file_uri(&untrusted_dir) }),
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_PERMISSION_DENIED);

    let err = client
        .request(
            "createSession",
            CreateSessionParams {
                channel: "ahp-session:/untrusted".into(),
                working_directories: vec![wire::file_uri(&untrusted_dir)],
                ..CreateSessionParams::default()
            },
        )
        .await;
    assert_eq!(rpc_code(err), ERROR_CODE_PERMISSION_DENIED);

    create_session_with(
        &client,
        CreateSessionParams {
            channel: SESSION_URI.into(),
            working_directories: vec![wire::file_uri(&trusted)],
            ..CreateSessionParams::default()
        },
    )
    .await;
}
