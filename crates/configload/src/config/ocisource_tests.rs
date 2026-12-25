//! Port of `pkg/config/ocisource/ocisource_test.go`. Go stubs the package-level
//! `pullOCIArtifact`, re-homes the content store and swaps the memoizer;
//! here each test injects a fake store, fake puller and a fresh memoizer.
//! `protect.Key` is replaced by a fake [`VerificationKey`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use ruagent_support::configsize;

use super::*;

#[derive(Default)]
#[allow(clippy::type_complexity)]
struct FakeStore {
    artifacts: Mutex<HashMap<String, (Vec<u8>, BTreeMap<String, String>)>>,
}

impl FakeStore {
    fn put(&self, r: &str, data: &[u8], annotations: BTreeMap<String, String>) {
        let key = fully_qualified_reference(r).unwrap();
        self.put_key(&key, data, annotations);
    }

    fn put_key(&self, key: &str, data: &[u8], mut annotations: BTreeMap<String, String>) {
        annotations.insert("io.docker.agent.version".into(), "test".into());
        self.artifacts
            .lock()
            .unwrap()
            .insert(key.to_string(), (data.to_vec(), annotations));
    }
}

impl ContentStore for FakeStore {
    fn get_artifact(&self, key: &str) -> std::result::Result<String, StoreError> {
        let a = self.artifacts.lock().unwrap();
        let (data, _) = a.get(key).ok_or(StoreError::Corrupted)?;
        if data.len() as u64 > configsize::MAX_BYTES {
            return Err(StoreError::TooLarge(configsize::TooLarge.to_string()));
        }
        Ok(String::from_utf8_lossy(data).into_owned())
    }

    fn get_artifact_metadata(&self, key: &str) -> std::result::Result<ArtifactMetadata, StoreError> {
        let a = self.artifacts.lock().unwrap();
        let (_, annotations) = a.get(key).ok_or(StoreError::Corrupted)?;
        Ok(ArtifactMetadata {
            reference: key.to_string(),
            annotations: annotations.clone(),
            ..Default::default()
        })
    }
}

type PullFn = Box<dyn Fn() -> std::result::Result<String, String> + Send + Sync>;

struct FakePuller {
    pulls: AtomicUsize,
    f: Mutex<PullFn>,
}

impl FakePuller {
    fn new(f: impl Fn() -> std::result::Result<String, String> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            pulls: AtomicUsize::new(0),
            f: Mutex::new(Box::new(f)),
        })
    }

    fn ok() -> Arc<Self> {
        Self::new(|| Ok(String::new()))
    }

    fn failing() -> Arc<Self> {
        Self::new(|| Err("registry unreachable".into()))
    }

    fn set(&self, f: impl Fn() -> std::result::Result<String, String> + Send + Sync + 'static) {
        *self.f.lock().unwrap() = Box::new(f);
    }

    fn count(&self) -> usize {
        self.pulls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Puller for FakePuller {
    async fn pull(&self, _: &Context, _: &str, _: bool) -> std::result::Result<String, String> {
        self.pulls.fetch_add(1, Ordering::SeqCst);
        (self.f.lock().unwrap())()
    }
}

const SIG: &str = "test.signature";
const ENC: &str = "test.encrypted";

/// Fake `protect.Key`: a signature names the secret and the attested subject;
/// `can_decrypt` models a private key that also checks the encrypted copy.
struct FakeKey {
    secret: &'static str,
    can_decrypt: bool,
}

impl FakeKey {
    fn protect(&self, subject: &str, data: &[u8], encrypt: bool) -> BTreeMap<String, String> {
        let subject = fully_qualified_reference(subject).unwrap();
        let mut a = BTreeMap::from([(SIG.to_string(), format!("{}|{subject}", self.secret))]);
        if encrypt {
            a.insert(ENC.into(), format!("{}|{}", self.secret, String::from_utf8_lossy(data)));
        }
        a
    }
}

impl VerificationKey for FakeKey {
    fn identity(&self) -> String {
        format!("{}#{}", self.secret, if self.can_decrypt { "private" } else { "public" })
    }

    fn verify(&self, a: &BTreeMap<String, String>, data: &[u8], reference: &str) -> std::result::Result<(), String> {
        let sig = a.get(SIG).ok_or("artifact is not protected")?;
        let (secret, subject) = sig.split_once('|').ok_or("invalid signature")?;
        if secret != self.secret {
            return Err(if a.contains_key(ENC) { "decryption failed" } else { "invalid signature" }.into());
        }
        if self.can_decrypt {
            if let Some(enc) = a.get(ENC) {
                if enc != &format!("{}|{}", self.secret, String::from_utf8_lossy(data)) {
                    return Err("artifact tampered".into());
                }
            }
        }
        if subject != fully_qualified_reference(reference).map_err(|e| e.to_string())? {
            return Err("attested subject does not match".into());
        }
        Ok(())
    }
}

struct Env {
    store: Arc<FakeStore>,
    puller: Arc<FakePuller>,
    memo: Arc<Memoizer<Vec<u8>>>,
}

impl Env {
    fn new(puller: Arc<FakePuller>) -> Self {
        Self {
            store: Arc::default(),
            puller,
            memo: Arc::new(Memoizer::new(Some(Duration::from_secs(60)))),
        }
    }

    fn source(&self, r: &str) -> OciSource {
        new(r)
            .with_backend(self.store.clone(), self.puller.clone())
            .with_memoizer(self.memo.clone())
    }
}

fn ctx() -> Context {
    Context::background()
}

#[tokio::test]
async fn test_oci_source_read_oversized_artifact_is_not_redownloaded() {
    let env = Env::new(FakePuller::ok());
    let r = "test-oversized/agent:latest";
    env.store.put(r, &vec![0u8; configsize::MAX_BYTES as usize + 1], BTreeMap::new());
    let err = env.source(r).read(&ctx()).await.unwrap_err();
    assert!(err.is_too_large(), "{err}");
    assert!(!err.to_string().contains("corrupted"), "{err}");
    assert_eq!(env.puller.count(), 1, "an oversized artifact must not trigger a forced re-pull");
}

#[test]
fn test_oci_source_digest_reference_serves_from_cache() {
    let digest = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let r = "registry.example.com/test-digest-cache/agent:latest";
    let digest_ref = format!("registry.example.com/test-digest-cache/agent@{digest}");
    assert!(is_digest_reference(&digest_ref));
    assert!(!is_digest_reference(r));
    assert_eq!(
        fully_qualified_reference(&digest_ref).unwrap(),
        format!("registry.example.com/test-digest-cache/agent@{digest}")
    );
}

#[tokio::test]
async fn test_oci_source_digest_reference_skips_pull() {
    let env = Env::new(FakePuller::failing());
    let digest = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let digest_ref = format!("registry.example.com/test-digest-cache/agent@{digest}");
    env.store.put(&digest_ref, b"version: v1\nname: test-agent", BTreeMap::new());
    let data = env.source(&digest_ref).read(&ctx()).await.unwrap();
    assert_eq!(data, b"version: v1\nname: test-agent");
    assert_eq!(env.puller.count(), 0, "digest-pinned local artifacts need no network");
}

#[tokio::test]
async fn test_oci_source_read_memoizes_successful_reads() {
    let env = Env::new(FakePuller::ok());
    let data = b"version: v1\nname: memoized-agent";
    let r = "test-memoize/agent:latest";
    env.store.put(r, data, BTreeMap::new());
    let src = env.source(r);
    for _ in 0..3 {
        assert_eq!(src.read(&ctx()).await.unwrap(), data);
    }
    assert_eq!(env.puller.count(), 1, "repeated reads of the same ref must pull only once");
    let got = env.source("index.docker.io/test-memoize/agent:latest").read(&ctx()).await.unwrap();
    assert_eq!(got, data);
    assert_eq!(env.puller.count(), 1, "equivalent refs must share the cache entry");
}

#[tokio::test]
async fn test_oci_source_read_does_not_cache_failures() {
    let env = Env::new(FakePuller::failing());
    let r = "test-memoize-errors/agent:latest";
    let src = env.source(r);
    let err = src.read(&ctx()).await.unwrap_err();
    assert!(err.to_string().starts_with("failed to pull OCI image test-memoize-errors/agent:latest"), "{err}");

    let data = b"version: v1\nname: retried-agent";
    env.store.put(r, data, BTreeMap::new());
    env.puller.set(|| Ok(String::new()));
    assert_eq!(src.read(&ctx()).await.unwrap(), data);
    assert_eq!(env.puller.count(), 2, "a failed read must be retried, not served from cache");
}

#[tokio::test]
async fn test_oci_source_read_cache_is_scoped_to_registry() {
    let env = Env::new(FakePuller::ok());
    let data = b"version: v1\nname: scoped-agent";
    env.store.put("registry-a.example.com/test-scoped/agent:latest", data, BTreeMap::new());
    env.store.put("registry-b.example.com/test-scoped/agent:latest", data, BTreeMap::new());
    env.source("registry-a.example.com/test-scoped/agent:latest").read(&ctx()).await.unwrap();
    env.source("registry-b.example.com/test-scoped/agent:latest").read(&ctx()).await.unwrap();
    assert_eq!(env.puller.count(), 2, "refs differing only by registry must not share a cache entry");
}

#[tokio::test]
async fn test_oci_source_read_fallback_is_scoped_to_registry() {
    let env = Env::new(FakePuller::failing());
    let a = "registry-a.example.com/test-fallback/agent:latest";
    let b = "registry-b.example.com/test-fallback/agent:latest";
    env.store.put(a, b"version: v1\nname: registry-a", BTreeMap::new());
    env.store.put(b, b"version: v1\nname: registry-b", BTreeMap::new());
    assert_eq!(env.source(a).read(&ctx()).await.unwrap(), b"version: v1\nname: registry-a");
    assert_eq!(env.source(b).read(&ctx()).await.unwrap(), b"version: v1\nname: registry-b");
    assert_eq!(
        env.store.get_artifact("test-fallback/agent:latest").unwrap_err(),
        StoreError::Corrupted,
        "registry-less legacy keys must not be populated or used as fallback"
    );
}

#[tokio::test]
async fn test_oci_source_read_does_not_cache_degraded_fallback() {
    let env = Env::new(FakePuller::failing());
    let data = b"version: v1\nname: degraded-agent";
    let r = "test-degraded/agent:latest";
    env.store.put(r, data, BTreeMap::new());
    let src = env.source(r);
    for i in 1..=2 {
        assert_eq!(src.read(&ctx()).await.unwrap(), data);
        assert_eq!(env.puller.count(), i, "a degraded read must not be cached");
    }
    env.puller.set(|| Ok(String::new()));
    for _ in 0..2 {
        assert_eq!(src.read(&ctx()).await.unwrap(), data);
    }
    assert_eq!(env.puller.count(), 3, "a validated read must be cached again");
}

#[tokio::test]
async fn test_oci_source_read_verifies_protection() {
    let env = Env::new(FakePuller::ok());
    let key: Arc<dyn VerificationKey> = Arc::new(FakeKey { secret: "a shared secret long enough", can_decrypt: true });
    let wrong: Arc<dyn VerificationKey> = Arc::new(FakeKey { secret: "a wrong secret long enough", can_decrypt: true });
    let fk = FakeKey { secret: "a shared secret long enough", can_decrypt: true };
    let data = b"version: v1\nname: signed-agent";
    let (signed, encrypted, unsigned) = (
        "test-signed/agent:latest",
        "test-encrypted/agent:latest",
        "test-unsigned/agent:latest",
    );
    env.store.put(signed, data, fk.protect(signed, data, false));
    env.store.put(encrypted, data, fk.protect(encrypted, data, true));
    env.store.put(unsigned, data, BTreeMap::new());

    assert_eq!(env.source(signed).with_verification_key(key.clone()).read(&ctx()).await.unwrap(), data);
    let err = env.source(signed).with_verification_key(wrong.clone()).read(&ctx()).await.unwrap_err();
    assert!(err.to_string().contains("invalid signature"), "{err}");
    assert_eq!(env.source(signed).read(&ctx()).await.unwrap(), data);
    assert_eq!(env.source(encrypted).with_verification_key(key.clone()).read(&ctx()).await.unwrap(), data);
    let err = env.source(encrypted).with_verification_key(wrong).read(&ctx()).await.unwrap_err();
    assert!(err.to_string().contains("decryption failed"), "{err}");
    let err = env.source(unsigned).with_verification_key(key).read(&ctx()).await.unwrap_err();
    assert_eq!(err.to_string(), "failed to load agent from OCI source test-unsigned/agent:latest: verifying test-unsigned/agent:latest: artifact is not protected");
}

#[tokio::test]
async fn test_oci_source_read_rejects_copied_artifact() {
    let env = Env::new(FakePuller::ok());
    let fk = FakeKey { secret: "a shared secret long enough", can_decrypt: true };
    let data = b"version: v1\nname: copied-agent";
    env.store.put("test-copy/agent:latest", data, fk.protect("test-origin/agent:latest", data, false));
    let err = env
        .source("test-copy/agent:latest")
        .with_verification_key(Arc::new(fk))
        .read(&ctx())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("subject does not match"), "{err}");
}

#[tokio::test]
async fn test_oci_source_read_cache_distinguishes_private_and_public_key() {
    let env = Env::new(FakePuller::ok());
    let pub_key: Arc<dyn VerificationKey> = Arc::new(FakeKey { secret: "k", can_decrypt: false });
    let priv_key: Arc<dyn VerificationKey> = Arc::new(FakeKey { secret: "k", can_decrypt: true });
    let data = b"version: v1\nname: swapped-copy";
    let r = "test-halves/agent:latest";
    let mut a = FakeKey { secret: "k", can_decrypt: true }.protect(r, data, true);
    a.insert(ENC.into(), "k|something else".into());
    env.store.put(r, data, a);

    assert_eq!(env.source(r).with_verification_key(pub_key).read(&ctx()).await.unwrap(), data);
    let err = env.source(r).with_verification_key(priv_key).read(&ctx()).await.unwrap_err();
    assert!(err.to_string().contains("tampered"), "{err}");
}

#[tokio::test]
async fn test_oci_source_force_repull_on_corruption() {
    // Local metadata exists but the layer is unreadable: one forced re-pull.
    struct Corrupt(AtomicUsize);
    impl ContentStore for Corrupt {
        fn get_artifact(&self, _: &str) -> std::result::Result<String, StoreError> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(StoreError::Corrupted)
            } else {
                Ok("version: v1".into())
            }
        }
        fn get_artifact_metadata(&self, _: &str) -> std::result::Result<ArtifactMetadata, StoreError> {
            Ok(ArtifactMetadata::default())
        }
    }
    let puller = FakePuller::ok();
    let src = new("test-corrupt/agent:latest")
        .with_backend(Arc::new(Corrupt(AtomicUsize::new(0))), puller.clone())
        .with_memoizer(Arc::new(Memoizer::new(None)));
    assert_eq!(src.read(&ctx()).await.unwrap(), b"version: v1");
    assert_eq!(puller.count(), 2);
}

#[test]
fn test_content_store_adapter() {
    let d = tempfile::TempDir::new().unwrap();
    let store = content::Store::with_base_dir(d.path()).unwrap();
    let cs: &dyn ContentStore = &store;
    assert_eq!(cs.get_artifact("index.docker.io/test/missing:latest").unwrap_err(), StoreError::Corrupted);
    let img = content::image::Image::from_layers(vec![content::image::Layer::new_static(b"version: v1".to_vec(), "application/yaml")])
        .with_annotations(BTreeMap::from([("io.docker.agent.version".to_string(), "test".to_string())]));
    store.store_artifact(&img, "index.docker.io/test/agent:latest").unwrap();
    assert_eq!(cs.get_artifact("index.docker.io/test/agent:latest").unwrap(), "version: v1");
    assert_eq!(cs.get_artifact_metadata("index.docker.io/test/agent:latest").unwrap().annotations["io.docker.agent.version"], "test");
}
#[tokio::test]
async fn test_oci_source_invalid_reference() {
    let err = new("Not A Ref").read(&ctx()).await.unwrap_err();
    assert!(err.to_string().starts_with("normalizing OCI reference Not A Ref: parsing registry reference"), "{err}");
}

#[test]
fn test_fake_store_key_is_unused_by_default() {
    let s = FakeStore::default();
    s.put_key("k", b"x", BTreeMap::new());
    assert!(s.get_artifact("k").is_ok());
}
