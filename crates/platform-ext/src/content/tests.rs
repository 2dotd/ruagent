//! Port of docker-agent `pkg/content/store_test.go` and `artifact_test.go`.

use super::*;
use image::OCI_UNCOMPRESSED_LAYER;

fn img(data: &[u8]) -> Image {
    Image::from_layers(vec![Layer::new_static(data.to_vec(), OCI_UNCOMPRESSED_LAYER)])
}

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::with_base_dir(d.path()).unwrap();
    (d, s)
}

#[test]
fn get_artifact_size_limit() {
    let max = ruagent_support::configsize::MAX_BYTES as usize;
    for (size, too_large) in [(max, false), (max + 1, true)] {
        let (_d, s) = store();
        s.store_artifact(&img(&vec![0u8; size]), "size-test:latest").unwrap();
        match s.get_artifact("size-test:latest") {
            Ok(data) => {
                assert!(!too_large);
                assert_eq!(data.len(), size);
            }
            Err(ContentError::TooLarge(_)) => assert!(too_large),
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
}

#[test]
fn basic_operations() {
    let (_d, s) = store();
    let r = "hello-world:v1.0.0";
    let digest = s.store_artifact(&img(b"Hello, World! This is a test artifact."), r).unwrap();
    assert!(validate_digest(&digest).is_ok());
    s.get_artifact_image(r).unwrap();
    let md = s.get_artifact_metadata(r).unwrap();
    assert_eq!((md.reference.as_str(), md.digest.as_str()), (r, digest.as_str()));
    assert!(s.list_artifacts().unwrap().iter().any(|a| a.reference == r));
    assert_eq!(s.get_artifact(r).unwrap(), "Hello, World! This is a test artifact.");
}

#[test]
fn multiple_artifacts_and_tagless_reference() {
    let (_d, s) = store();
    for (i, r) in ["app1:v1.0.0", "app2:v2.0.0", "app3:latest"].iter().enumerate() {
        let d = s.store_artifact(&img(format!("Test artifact {}", i + 1).as_bytes()), r).unwrap();
        assert!(!d.is_empty());
    }
    assert!(s.list_artifacts().unwrap().len() >= 3);
    for r in ["app1:v1.0.0", "app2:v2.0.0", "app3:latest", "app3"] {
        s.get_artifact_image(r).unwrap();
    }
}

#[test]
fn digest_references_resolve() {
    let (_d, s) = store();
    let digest = s.store_artifact(&img(b"Digest resolution test"), "myrepo/agent:v1").unwrap();
    s.get_artifact_image(&digest).unwrap();
    let dr = format!("myrepo/agent@{digest}");
    s.get_artifact_image(&dr).unwrap();
    assert_eq!(s.get_artifact_metadata(&dr).unwrap().digest, digest);
}

#[test]
fn rejects_malformed_digests() {
    let (_d, s) = store();
    let sentinel_dir = tempfile::tempdir().unwrap();
    let sentinel = sentinel_dir.path().join("sentinel.tar");
    std::fs::write(&sentinel, "keep me").unwrap();
    let base = sentinel_dir.path().file_name().unwrap().to_string_lossy().to_string();
    for id in [
        "sha256:../../etc/passwd".to_string(),
        format!("sha256:../{base}/sentinel"),
        "sha256:".into(),
        "sha256:deadbeef".into(),
        "sha256:z0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde".into(),
        "repo@sha256:../../oops".into(),
    ] {
        assert!(matches!(s.get_artifact_image(&id), Err(ContentError::InvalidDigest(_))), "{id}");
        assert!(matches!(s.get_artifact_path(&id), Err(ContentError::InvalidDigest(_))), "{id}");
        assert!(matches!(s.delete_artifact(&id), Err(ContentError::InvalidDigest(_))), "{id}");
    }
    assert!(sentinel.exists());
}

#[test]
fn corrupted_store_states() {
    let (d, s) = store();
    // Missing refs entry.
    assert!(matches!(s.get_artifact("never:stored"), Err(ContentError::StoreCorrupted)));
    let digest = s.store_artifact(&img(b"x"), "a:1").unwrap();
    // Missing tarball.
    std::fs::remove_file(d.path().join(digest_filename(&digest, ".tar"))).unwrap();
    assert!(matches!(s.get_artifact("a:1"), Err(ContentError::StoreCorrupted)));
    // Garbage tarball.
    std::fs::write(d.path().join(digest_filename(&digest, ".tar")), "garbage").unwrap();
    assert!(matches!(s.get_artifact("a:1"), Err(ContentError::StoreCorrupted)));
    // Missing metadata.
    std::fs::remove_file(d.path().join(digest_filename(&digest, ".json"))).unwrap();
    assert!(matches!(s.get_artifact_metadata("a:1"), Err(ContentError::StoreCorrupted)));
    // Layerless image.
    let empty = Image::from_layers(vec![]);
    s.store_artifact(&empty, "empty:1").unwrap();
    assert!(matches!(s.get_artifact("empty:1"), Err(ContentError::StoreCorrupted)));
}

#[test]
fn delete_removes_files_and_refs() {
    let (_d, s) = store();
    let digest = s.store_artifact(&img(b"bye"), "gone:1").unwrap();
    s.delete_artifact("gone:1").unwrap();
    assert!(matches!(s.get_artifact_image(&digest), Err(ContentError::StoreCorrupted)));
    assert!(matches!(s.get_artifact_image("gone:1"), Err(ContentError::StoreCorrupted)));
}

#[test]
fn annotations_land_in_metadata() {
    let (_d, s) = store();
    let a: BTreeMap<String, String> = [("org.opencontainers.image.created".to_string(), "now".to_string())].into();
    let i = img(b"x").with_annotations(a.clone());
    s.store_artifact(&i, "ann:1").unwrap();
    assert_eq!(s.get_artifact_metadata("ann:1").unwrap().annotations, a);
}

// Go TestNewArtifactImage.
#[test]
fn artifact_image_injects_artifact_type_and_keeps_config() {
    let base = Image::from_layers(vec![Layer::new_static(b"test content".to_vec(), "application/yaml")]);
    let art = base.clone().with_artifact_type("application/vnd.test.artifact+json");
    let raw: serde_json::Value = serde_json::from_slice(&art.raw_manifest()).unwrap();
    assert_eq!(raw["artifactType"], "application/vnd.test.artifact+json");
    assert_eq!(art.config, base.config);
    assert_eq!(art.layers.len(), 1);
    assert_ne!(art.digest(), base.digest(), "digest covers the modified manifest");
    // Re-encoded manifest keys are sorted, as Go's map marshalling.
    let s = String::from_utf8(art.raw_manifest()).unwrap();
    assert!(s.find("\"artifactType\"").unwrap() < s.find("\"config\"").unwrap());
}

#[test]
fn tarball_round_trip_keeps_layers_and_media_types() {
    let i = Image::from_layers(vec![Layer::new_static(b"agent: yaml".to_vec(), "application/yaml")])
        .with_config_media_type("application/vnd.docker.agent.config.v1+json");
    let mut buf = Vec::new();
    i.save_tarball("repo/agent:v1", &mut buf).unwrap();
    let back = Image::load_tarball(buf.as_slice()).unwrap();
    assert_eq!(back.layers, i.layers);
    assert_eq!(back.config, i.config);
    assert_eq!(back.config_media_type, i.config_media_type);
}
