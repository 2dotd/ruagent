//! Port of `pkg/ahphost/files/resources_test.go`.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;

use super::resources::{resource_read, MAX_READ_BYTES};
use super::Files;
use crate::ahphost::ahptest::Host;
use crate::ahphost::trust::Trust;
use crate::ahphost::types::{
    ContentEncoding, ResourceListParams, ResourceListResult, ResourceReadParams,
    ResourceReadResult, ResourceRequestParams, ResourceResolveParams, ResourceResolveResult,
    ResourceType, ERROR_CODE_NOT_FOUND, ROOT_RESOURCE_URI,
};
use crate::ahphost::wire;

fn uri(p: &Path) -> String {
    wire::file_uri(p.to_str().expect("utf-8 path"))
}

/// Go `writeTree`.
pub(super) fn write_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::create_dir(d.join("sub")).unwrap();
    std::fs::write(d.join("b.txt"), "héllo").unwrap();
    std::fs::write(d.join("a.bin"), [0xff, 0x00, 0xfe]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(d.join("sub"), d.join("link")).unwrap();
    dir
}

/// Go `startHost`: serves files under workspace trust.
pub(super) fn start_host() -> Host {
    Host::serve(|s| {
        let folders = Trust::new(s.hub().clone());
        folders.register(s);
        Files::new(s.hub().clone(), Arc::new(folders)).register(s);
    })
}

#[tokio::test]
async fn resource_list() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = write_tree();
    let dir = tmp.path();
    let list = |p: &Path| ResourceListParams {
        channel: ROOT_RESOURCE_URI.into(),
        uri: uri(p),
        ..Default::default()
    };

    let result: ResourceListResult = client.request_as("resourceList", list(dir)).await.unwrap();
    let got: Vec<(&str, &str)> = result
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.r#type.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("a.bin", "file"),
            ("b.txt", "file"),
            ("link", "directory"),
            ("sub", "directory"),
        ]
    );

    let err = client
        .request("resourceList", list(&dir.join("nope")))
        .await
        .unwrap_err();
    assert_eq!(err.code, ERROR_CODE_NOT_FOUND);
    assert!(client
        .request("resourceList", list(&dir.join("b.txt")))
        .await
        .is_err());
}

#[tokio::test]
async fn resource_resolve() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = write_tree();
    let dir = tmp.path();
    let resolve = |name: &str, follow: Option<bool>| ResourceResolveParams {
        channel: ROOT_RESOURCE_URI.into(),
        uri: uri(&dir.join(name)),
        follow_symlinks: follow,
        ..Default::default()
    };

    let file: ResourceResolveResult = client
        .request_as("resourceResolve", resolve("b.txt", Some(true)))
        .await
        .unwrap();
    assert_eq!(file.r#type, ResourceType::File);
    assert_eq!(file.size, Some("héllo".len() as i64));

    let target = std::fs::canonicalize(dir.join("sub")).unwrap();
    let followed: ResourceResolveResult = client
        .request_as("resourceResolve", resolve("link", Some(true)))
        .await
        .unwrap();
    assert_eq!(followed.r#type, ResourceType::Directory);
    assert_eq!(followed.uri, uri(&target));
    let link: ResourceResolveResult = client
        .request_as("resourceResolve", resolve("link", Some(false)))
        .await
        .unwrap();
    assert_eq!(link.r#type, ResourceType::Symlink);

    let err = client
        .request("resourceResolve", resolve("nope", None))
        .await
        .unwrap_err();
    assert_eq!(err.code, ERROR_CODE_NOT_FOUND);
}

#[tokio::test]
async fn resource_read_over_rpc() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = write_tree();
    let dir = tmp.path();
    let read = |name: &str, mut p: ResourceReadParams| {
        p.channel = ROOT_RESOURCE_URI.into();
        p.uri = uri(&dir.join(name));
        let client = &client;
        async move {
            client
                .request_as::<ResourceReadResult>("resourceRead", p)
                .await
                .unwrap()
        }
    };

    let text = read("b.txt", ResourceReadParams::default()).await;
    assert_eq!(text.encoding, ContentEncoding::Utf8);
    assert_eq!(text.data, "héllo");
    assert_eq!(text.size, None);

    let binary = read("a.bin", ResourceReadParams::default()).await;
    assert_eq!(binary.encoding, ContentEncoding::Base64);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&binary.data)
        .unwrap();
    assert_eq!(decoded, [0xff, 0x00, 0xfe]);

    // Bytes 0-1 end inside "é": the UTF-8 answer stops before it.
    let partial = read(
        "b.txt",
        ResourceReadParams {
            length: Some(2),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(partial.data, "h");
    assert_eq!(partial.size, Some("héllo".len() as i64));
}

#[test]
fn resource_read_caps_large_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("big.txt");
    std::fs::write(&path, "x".repeat(MAX_READ_BYTES as usize + 10)).unwrap();

    let result = resource_read(ResourceReadParams {
        uri: uri(&path),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(result.data.len(), MAX_READ_BYTES as usize);
    assert_eq!(result.size, Some(MAX_READ_BYTES + 10));
}

#[tokio::test]
async fn resource_request_grants_access_without_trust() {
    let h = start_host();
    let (client, _) = h.connect(&[]).await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = uri(tmp.path());

    for (read, write) in [(Some(true), None), (None, Some(true))] {
        client
            .request(
                "resourceRequest",
                ResourceRequestParams {
                    channel: ROOT_RESOURCE_URI.into(),
                    uri: dir.clone(),
                    read,
                    write,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
}
