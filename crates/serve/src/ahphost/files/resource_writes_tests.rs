//! Port of `pkg/ahphost/files/resource_writes_test.go`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use super::resource_writes::{place_data, ERROR_CODE_CONFLICT};
use super::resources_tests::start_host;
use crate::ahphost::ahptest::{eventually, WAIT_TIMEOUT};
use crate::ahphost::trust;
use crate::ahphost::types::{
    ActionType, ContentEncoding, CreateResourceWatchParams, CreateResourceWatchResult,
    JsonRpcError, ResourceChange, ResourceCopyParams, ResourceDeleteParams, ResourceMkdirParams,
    ResourceMoveParams, ResourceRequestParams, ResourceResolveParams, ResourceResolveResult,
    ResourceWriteMode, ResourceWriteParams, RootConfigChangedAction, SnapshotState, StateAction,
    ERROR_CODE_ALREADY_EXISTS, ERROR_CODE_NOT_FOUND, ERROR_CODE_PERMISSION_DENIED,
    ROOT_RESOURCE_URI,
};
use crate::ahphost::wire;

fn uri(p: &Path) -> String {
    wire::file_uri(p.to_str().expect("utf-8 path"))
}

fn code<T: std::fmt::Debug>(r: Result<T, JsonRpcError>) -> i32 {
    r.expect_err("want a JSON-RPC error").code
}

#[test]
fn place_data_modes() {
    for (mode, position, want) in [
        (None, 0, "XY"),
        (Some(ResourceWriteMode::Truncate), 2, "abXY"),
        (Some(ResourceWriteMode::Append), 0, "abcdXY"),
        (Some(ResourceWriteMode::Append), 1, "abcXYd"),
        (Some(ResourceWriteMode::Insert), 1, "aXYbcd"),
    ] {
        let mut placed = place_data(&b"abcd"[..], 4, b"XY", mode.as_ref(), position).unwrap();
        let mut got = String::new();
        placed.read_to_string(&mut got).unwrap();
        assert_eq!(got, want, "{mode:?} at {position}");
    }
    assert!(place_data(&b"abcd"[..], 4, b"XY", None, 9).is_err());
}

#[tokio::test]
async fn resource_writes() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let at = |name: &str| uri(&dir.join(name));
    let write_params = |name: &str, data: &str| ResourceWriteParams {
        channel: ROOT_RESOURCE_URI.into(),
        uri: at(name),
        data: data.into(),
        encoding: ContentEncoding::Utf8,
        ..Default::default()
    };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();

    client
        .request(
            "resourceMkdir",
            ResourceMkdirParams {
                channel: ROOT_RESOURCE_URI.into(),
                uri: at("a/b"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    client
        .request("resourceWrite", write_params("a/b/f.txt", "hello"))
        .await
        .unwrap();
    assert_eq!(
        code(
            client
                .request(
                    "resourceWrite",
                    ResourceWriteParams {
                        create_only: Some(true),
                        ..write_params("a/b/f.txt", "x")
                    }
                )
                .await
        ),
        ERROR_CODE_ALREADY_EXISTS
    );

    let resolved: ResourceResolveResult = client
        .request_as(
            "resourceResolve",
            ResourceResolveParams {
                channel: ROOT_RESOURCE_URI.into(),
                uri: at("a/b/f.txt"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    client
        .request(
            "resourceWrite",
            ResourceWriteParams {
                mode: Some(ResourceWriteMode::Append),
                if_match: resolved.etag.clone(),
                ..write_params("a/b/f.txt", " world")
            },
        )
        .await
        .unwrap();
    assert_eq!(read("a/b/f.txt"), "hello world");
    assert_eq!(
        code(
            client
                .request(
                    "resourceWrite",
                    ResourceWriteParams {
                        if_match: resolved.etag.clone(),
                        ..write_params("a/b/f.txt", "!")
                    }
                )
                .await
        ),
        ERROR_CODE_CONFLICT
    );

    client
        .request(
            "resourceCopy",
            ResourceCopyParams {
                channel: ROOT_RESOURCE_URI.into(),
                source: at("a"),
                destination: at("c"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(read("c/b/f.txt"), "hello world");
    assert_eq!(
        code(
            client
                .request(
                    "resourceMove",
                    ResourceMoveParams {
                        channel: ROOT_RESOURCE_URI.into(),
                        source: at("a"),
                        destination: at("c"),
                        fail_if_exists: Some(true),
                        ..Default::default()
                    }
                )
                .await
        ),
        ERROR_CODE_ALREADY_EXISTS
    );
    client
        .request(
            "resourceMove",
            ResourceMoveParams {
                channel: ROOT_RESOURCE_URI.into(),
                source: at("c/b/f.txt"),
                destination: at("g.txt"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(read("g.txt"), "hello world");

    let delete = |recursive: Option<bool>| ResourceDeleteParams {
        channel: ROOT_RESOURCE_URI.into(),
        uri: at("a"),
        recursive,
        ..Default::default()
    };
    assert!(
        client
            .request("resourceDelete", delete(None))
            .await
            .is_err(),
        "a non-empty folder needs recursive"
    );
    client
        .request("resourceDelete", delete(Some(true)))
        .await
        .unwrap();
    assert!(!dir.join("a").exists());
    assert_eq!(
        code(client.request("resourceDelete", delete(None)).await),
        ERROR_CODE_NOT_FOUND
    );
}

#[tokio::test]
async fn writes_follow_workspace_trust() {
    let h = start_host();
    let (client, _) = h.connect(&[ROOT_RESOURCE_URI]).await;
    let (trusted, untrusted) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let value = serde_json::json!({"enabled": true, "trustedUris": [uri(trusted.path())]});
    assert!(
        client
            .accepted(
                ROOT_RESOURCE_URI,
                &StateAction::RootConfigChanged(RootConfigChangedAction {
                    r#type: ActionType::RootConfigChanged,
                    config: BTreeMap::from([(trust::KEY.to_string(), value)]),
                    ..Default::default()
                }),
            )
            .await
    );

    let write = |dir: &Path| ResourceWriteParams {
        channel: ROOT_RESOURCE_URI.into(),
        uri: uri(&dir.join("f")),
        data: "x".into(),
        encoding: ContentEncoding::Utf8,
        ..Default::default()
    };
    client
        .request("resourceWrite", write(trusted.path()))
        .await
        .unwrap();
    assert_eq!(
        code(
            client
                .request("resourceWrite", write(untrusted.path()))
                .await
        ),
        ERROR_CODE_PERMISSION_DENIED
    );
    let err = client
        .request(
            "resourceRequest",
            ResourceRequestParams {
                channel: ROOT_RESOURCE_URI.into(),
                uri: uri(untrusted.path()),
                write: Some(true),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(code(err), ERROR_CODE_PERMISSION_DENIED);
}

#[tokio::test]
async fn resource_watch() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    // Changes name the watched paths as given; resolve the temp dir's links
    // (macOS /var → /private/var) only for what the test compares.
    let dir = tmp.path();

    let created: CreateResourceWatchResult = client
        .request_as(
            "createResourceWatch",
            CreateResourceWatchParams {
                channel: ROOT_RESOURCE_URI.into(),
                uri: uri(dir),
                recursive: Some(true),
                excludes: Some(serde_json::json!({"items": ["**/ignored/**"]})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let snap = client.subscribe(&created.channel).await.unwrap();
    let Some(SnapshotState::ResourceWatchState(state)) = snap.snapshot.map(|s| s.state) else {
        panic!("want a resource watch snapshot");
    };
    assert!(state.recursive);

    std::fs::create_dir(dir.join("ignored")).unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    // The watch picks up the new directory before files land in it.
    wait_for_change(&client, &created.channel, &uri(&dir.join("sub"))).await;
    std::fs::write(dir.join("ignored").join("x"), "x").unwrap();
    std::fs::write(dir.join("sub").join("f.txt"), "x").unwrap();
    wait_for_change(
        &client,
        &created.channel,
        &uri(&dir.join("sub").join("f.txt")),
    )
    .await;

    client.unsubscribe(&created.channel).await;
    let hub = h.server.hub().clone();
    let channel = created.channel.clone();
    eventually("the last subscriber leaving releases the watch", || {
        hub.r#do(|tx| tx.channel(&channel).is_none())
    })
    .await;
}

/// Go `waitForChange`: waits for a change of uri, failing on a change under
/// ignored/.
async fn wait_for_change(client: &crate::ahphost::ahptest::TestClient, channel: &str, uri: &str) {
    let deadline = tokio::time::Instant::now() + WAIT_TIMEOUT;
    loop {
        assert!(tokio::time::Instant::now() < deadline, "no change of {uri}");
        let env = client.next_action().await;
        if env.channel != channel {
            continue;
        }
        let StateAction::ResourceWatchChanged(changed) = env.action else {
            panic!("want resourceWatch/changed");
        };
        #[derive(serde::Deserialize)]
        struct Batch {
            items: Vec<ResourceChange>,
        }
        let batch: Batch = serde_json::from_value(changed.changes).unwrap();
        for c in batch.items {
            assert!(!c.uri.contains("/ignored/"), "excluded change {}", c.uri);
            if c.uri == uri {
                return;
            }
        }
    }
}
