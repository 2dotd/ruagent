//! Ported from docker-agent `pkg/remote/pull_test.go` and `push_test.go`
//! against an in-memory fake registry (Go uses ggcr's `registry.New`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use base64::Engine as _;
use wiremock::{MockServer, Request, Respond, ResponseTemplate};

use super::*;
use crate::content::image::OCI_UNCOMPRESSED_LAYER;
use crate::content::Layer;

/// Minimal OCI distribution registry.
#[derive(Default)]
struct FakeRegistry {
    manifests: Mutex<BTreeMap<String, (Vec<u8>, String)>>,
    blobs: Mutex<BTreeMap<String, Vec<u8>>>,
    uploads: AtomicUsize,
    /// Status for unauthenticated manifest/blob requests (0 = allow).
    anon_reject: u16,
    user: String,
    pass: String,
    /// Issue Bearer challenges and accept this token.
    bearer: Option<String>,
    anon_hits: AtomicUsize,
    auth_hits: AtomicUsize,
    host: Mutex<String>,
}

impl FakeRegistry {
    fn put_image(&self, repo: &str, tag: &str, img: &Image) -> String {
        let raw = img.raw_manifest();
        let d = content::image::sha256_digest(&raw);
        let mut b = self.blobs.lock().unwrap();
        b.insert(
            content::image::sha256_digest(&img.config),
            img.config.clone(),
        );
        for l in &img.layers {
            b.insert(l.digest(), l.blob.clone());
        }
        let mut m = self.manifests.lock().unwrap();
        m.insert(
            format!("{repo}:{tag}"),
            (raw.clone(), img.media_type.clone()),
        );
        m.insert(format!("{repo}:{d}"), (raw, img.media_type.clone()));
        d
    }

    fn authorized(&self, req: &Request) -> Option<ResponseTemplate> {
        let h = req
            .headers
            .get("Authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if let Some(tok) = &self.bearer {
            if h == format!("Bearer {tok}") {
                self.auth_hits.fetch_add(1, Ordering::SeqCst);
                return None;
            }
            self.anon_hits.fetch_add(1, Ordering::SeqCst);
            return Some(ResponseTemplate::new(401).insert_header(
                "WWW-Authenticate",
                format!(
                    "Bearer realm=\"http://{}/token\",service=\"fake\"",
                    self.host.lock().unwrap()
                ),
            ));
        }
        if self.anon_reject == 0 {
            self.anon_hits.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        let Some(b) = h.strip_prefix("Basic ") else {
            self.anon_hits.fetch_add(1, Ordering::SeqCst);
            let mut r = ResponseTemplate::new(self.anon_reject);
            if self.anon_reject == 401 {
                r = r.insert_header("WWW-Authenticate", "Basic realm=\"test\"");
            }
            return Some(r);
        };
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b)
            .unwrap_or_default();
        if String::from_utf8_lossy(&raw) != format!("{}:{}", self.user, self.pass) {
            return Some(ResponseTemplate::new(403));
        }
        self.auth_hits.fetch_add(1, Ordering::SeqCst);
        None
    }
}

struct Handler(Arc<FakeRegistry>);

impl Respond for Handler {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let reg = &self.0;
        let path = req.url.path().to_string();
        if path == "/token" {
            return ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"token": reg.bearer.clone().unwrap_or_default()}),
            );
        }
        if let Some(r) = reg.authorized(req) {
            return r;
        }
        let rest = path.strip_prefix("/v2/").unwrap_or("");
        let method = req.method.as_str();
        if let Some((repo, id)) = rest.split_once("/manifests/") {
            let key = format!("{repo}:{id}");
            if method == "PUT" {
                let mt = req
                    .headers
                    .get("Content-Type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let d = content::image::sha256_digest(&req.body);
                let mut m = reg.manifests.lock().unwrap();
                m.insert(key, (req.body.clone(), mt.clone()));
                m.insert(format!("{repo}:{d}"), (req.body.clone(), mt));
                return ResponseTemplate::new(201).insert_header("Docker-Content-Digest", d);
            }
            let Some((raw, mt)) = reg.manifests.lock().unwrap().get(&key).cloned() else {
                return ResponseTemplate::new(404);
            };
            let r = ResponseTemplate::new(200)
                .insert_header("Docker-Content-Digest", content::image::sha256_digest(&raw))
                .insert_header("Content-Type", mt);
            return if method == "HEAD" {
                r
            } else {
                r.set_body_bytes(raw)
            };
        }
        if let Some((_repo, tail)) = rest.split_once("/blobs/") {
            if tail.starts_with("uploads") {
                if method == "POST" {
                    reg.uploads.fetch_add(1, Ordering::SeqCst);
                    return ResponseTemplate::new(202)
                        .insert_header("Location", format!("/v2/{_repo}/blobs/uploads/u1"));
                }
                let d = req
                    .url
                    .query_pairs()
                    .find(|(k, _)| k == "digest")
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default();
                if content::image::sha256_digest(&req.body) != d {
                    return ResponseTemplate::new(400);
                }
                reg.blobs.lock().unwrap().insert(d, req.body.clone());
                return ResponseTemplate::new(201);
            }
            return match reg.blobs.lock().unwrap().get(tail) {
                Some(b) if method == "HEAD" => {
                    ResponseTemplate::new(200).insert_header("Content-Length", b.len().to_string())
                }
                Some(b) => ResponseTemplate::new(200).set_body_bytes(b.clone()),
                None => ResponseTemplate::new(404),
            };
        }
        ResponseTemplate::new(404)
    }
}

async fn start(reg: Arc<FakeRegistry>) -> (MockServer, String) {
    let reg_host = reg.clone();
    let reg_host = &reg_host.host;
    let server = MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(Handler(reg))
        .mount(&server)
        .await;
    let host = server.address().to_string();
    *reg_host.lock().unwrap() = host.clone();
    (server, host)
}

fn agent_image(content: &str) -> Image {
    let a: BTreeMap<String, String> =
        [("io.docker.agent.version".to_string(), "test".to_string())].into();
    Image::from_layers(vec![Layer::new_static(
        content.as_bytes().to_vec(),
        OCI_UNCOMPRESSED_LAYER,
    )])
    .with_annotations(a)
}

fn opts(store: &content::Store, keychain: Auth) -> Options {
    Options {
        store: Some(store.clone()),
        keychain: Arc::new(StaticKeychain(keychain)),
        insecure: true,
        http: reqwest::Client::new(),
        retry_backoff: std::time::Duration::from_millis(1),
    }
}

fn tmp_store() -> (tempfile::TempDir, content::Store) {
    let d = tempfile::tempdir().unwrap();
    let s = content::Store::with_base_dir(d.path()).unwrap();
    (d, s)
}

#[test]
fn fully_qualified_reference_table() {
    let z = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    for (i, want) in [
        (
            "myorg/review-pr",
            "index.docker.io/myorg/review-pr:latest".to_string(),
        ),
        (
            "index.docker.io/myorg/review-pr:latest",
            "index.docker.io/myorg/review-pr:latest".into(),
        ),
        (
            "myorg/review-pr:v1",
            "index.docker.io/myorg/review-pr:v1".into(),
        ),
        (
            &format!("myorg/review-pr@{z}") as &str,
            format!("index.docker.io/myorg/review-pr@{z}"),
        ),
        ("ghcr.io/myorg/agent:v2", "ghcr.io/myorg/agent:v2".into()),
        ("alpine", "index.docker.io/library/alpine:latest".into()),
        (
            "docker.io/alpine:3",
            "index.docker.io/library/alpine:3".into(),
        ),
        ("localhost:5000/a/b", "localhost:5000/a/b:latest".into()),
    ] {
        assert_eq!(fully_qualified_reference(i).unwrap(), want, "{i}");
    }
    assert!(fully_qualified_reference(":::invalid").is_err());
    assert!(fully_qualified_reference("UPPER/case").is_err());
}

#[test]
fn is_digest_reference_table() {
    let z = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    assert!(!is_digest_reference("myorg/review-pr:latest"));
    assert!(!is_digest_reference("myorg/review-pr"));
    assert!(is_digest_reference(&format!("myorg/review-pr@{z}")));
    assert!(is_digest_reference(&format!(
        "index.docker.io/myorg/review-pr@{z}"
    )));
    assert!(!is_digest_reference(":::invalid"));
}

#[test]
fn schemes() {
    for (r, s) in [
        ("localhost:5000/a", "http"),
        ("127.0.0.1:5000/a", "http"),
        ("10.1.2.3/a", "http"),
        ("ghcr.io/a", "https"),
        ("a", "https"),
    ] {
        assert_eq!(parse_reference(r).unwrap().scheme(), s, "{r}");
    }
}

// Go TestShouldRetryWithCredentials.
#[test]
fn retry_with_credentials_statuses() {
    let te = |s| {
        RegistryError::Transport(TransportError {
            method: "GET".into(),
            url: "u".into(),
            status: s,
            body: String::new(),
        })
    };
    for (s, want) in [
        (401, true),
        (403, true),
        (429, true),
        (404, false),
        (500, false),
    ] {
        assert_eq!(should_retry_with_credentials(&te(s)), want, "{s}");
    }
    assert!(!should_retry_with_credentials(&RegistryError::Other(
        "x".into()
    )));
}

// Go TestSessionDigestAnonymousFirst.
#[tokio::test]
async fn digest_is_anonymous_first() {
    let reg = Arc::new(FakeRegistry::default());
    let (_s, host) = start(reg.clone()).await;
    let d = reg.put_image("anon", "latest", &agent_image("x"));
    let (_t, store) = tmp_store();
    let o = opts(
        &store,
        Auth::Basic {
            username: "bad".into(),
            password: "creds".into(),
        },
    );
    let mut r = parse_reference(&format!("{host}/anon:latest")).unwrap();
    r.insecure = true;
    let mut s = Session::new(&o, &r);
    assert_eq!(s.digest(&Context::background()).await.unwrap(), d);
    assert!(reg.anon_hits.load(Ordering::SeqCst) > 0);
    assert_eq!(reg.auth_hits.load(Ordering::SeqCst), 0);
    assert!(!s.fell_back());
}

// Go TestSessionCredentialFallback.
#[tokio::test]
async fn credential_fallback_for_401_403_429() {
    for status in [401, 403, 429] {
        let reg = Arc::new(FakeRegistry {
            anon_reject: status,
            user: "u".into(),
            pass: "p".into(),
            ..Default::default()
        });
        let (_s, host) = start(reg.clone()).await;
        reg.put_image("priv", "latest", &agent_image("secret agent"));
        let (_t, store) = tmp_store();
        let o = opts(
            &store,
            Auth::Basic {
                username: "u".into(),
                password: "p".into(),
            },
        );
        let d = pull(
            &Context::background(),
            &format!("{host}/priv:latest"),
            false,
            &o,
        )
        .await
        .unwrap();
        assert_eq!(store.get_artifact(&d).unwrap(), "secret agent", "{status}");
        assert!(reg.auth_hits.load(Ordering::SeqCst) > 0, "{status}");
    }
    // Wrong credentials surface the error.
    let reg = Arc::new(FakeRegistry {
        anon_reject: 401,
        user: "u".into(),
        pass: "p".into(),
        ..Default::default()
    });
    let (_s, host) = start(reg.clone()).await;
    reg.put_image("priv", "latest", &agent_image("x"));
    let (_t, store) = tmp_store();
    let o = opts(
        &store,
        Auth::Basic {
            username: "u".into(),
            password: "wrong".into(),
        },
    );
    let e = pull(
        &Context::background(),
        &format!("{host}/priv:latest"),
        false,
        &o,
    )
    .await
    .unwrap_err();
    assert!(e.contains("403"), "{e}");
}

#[tokio::test]
async fn bearer_token_is_negotiated_and_reused() {
    let reg = Arc::new(FakeRegistry {
        bearer: Some("tok".into()),
        ..Default::default()
    });
    let (_s, host) = start(reg.clone()).await;
    reg.put_image("b", "v1", &agent_image("bearer"));
    let (_t, store) = tmp_store();
    let o = opts(&store, Auth::Anonymous);
    let d = pull(&Context::background(), &format!("{host}/b:v1"), false, &o)
        .await
        .unwrap();
    assert_eq!(store.get_artifact(&d).unwrap(), "bearer");
    // One challenge, then every request reuses the token.
    assert_eq!(reg.anon_hits.load(Ordering::SeqCst), 1);
}

// Go TestPullIntegration + short-circuit on unchanged digest.
#[tokio::test]
async fn pull_stores_under_fully_qualified_ref_and_short_circuits() {
    let reg = Arc::new(FakeRegistry::default());
    let (_s, host) = start(reg.clone()).await;
    let remote = reg.put_image("team/agent", "v1", &agent_image("agent: v1"));
    let (_t, store) = tmp_store();
    let o = opts(&store, Auth::Anonymous);
    let r = format!("{host}/team/agent:v1");
    let d = pull(&Context::background(), &r, false, &o).await.unwrap();
    assert_eq!(
        d, remote,
        "local digest equals the registry manifest digest"
    );
    assert_eq!(
        store
            .get_artifact(&format!("{host}/team/agent:v1"))
            .unwrap(),
        "agent: v1"
    );
    let before = reg.anon_hits.load(Ordering::SeqCst);
    assert_eq!(
        pull(&Context::background(), &r, false, &o).await.unwrap(),
        remote
    );
    assert_eq!(
        reg.anon_hits.load(Ordering::SeqCst) - before,
        1,
        "only the HEAD on an unchanged digest"
    );
    // Force re-downloads.
    pull(&Context::background(), &r, true, &o).await.unwrap();
    assert!(reg.anon_hits.load(Ordering::SeqCst) - before > 2);
}

#[tokio::test]
async fn pull_rejects_foreign_artifacts_and_missing_refs() {
    let reg = Arc::new(FakeRegistry::default());
    let (_s, host) = start(reg.clone()).await;
    reg.put_image(
        "plain",
        "latest",
        &Image::from_layers(vec![Layer::new_static(
            b"x".to_vec(),
            OCI_UNCOMPRESSED_LAYER,
        )]),
    );
    let (_t, store) = tmp_store();
    let o = opts(&store, Auth::Anonymous);
    let e = pull(
        &Context::background(),
        &format!("{host}/plain:latest"),
        false,
        &o,
    )
    .await
    .unwrap_err();
    assert!(
        e.contains("wasn't created by `docker agent share push`"),
        "{e}"
    );
    let e = pull(
        &Context::background(),
        &format!("{host}/missing:latest"),
        false,
        &o,
    )
    .await
    .unwrap_err();
    assert!(e.starts_with("resolving remote digest for"), "{e}");
    assert!(e.contains("404"), "{e}");
}

// Go TestPullKeepsRegistryScopedReferences.
#[tokio::test]
async fn same_repo_on_two_registries_stays_distinct() {
    let (a, b) = (
        Arc::new(FakeRegistry::default()),
        Arc::new(FakeRegistry::default()),
    );
    let (_sa, ha) = start(a.clone()).await;
    let (_sb, hb) = start(b.clone()).await;
    a.put_image("agent", "latest", &agent_image("from A"));
    b.put_image("agent", "latest", &agent_image("from B"));
    let (_t, store) = tmp_store();
    let o = opts(&store, Auth::Anonymous);
    pull(&Context::background(), &format!("{ha}/agent"), false, &o)
        .await
        .unwrap();
    pull(&Context::background(), &format!("{hb}/agent"), false, &o)
        .await
        .unwrap();
    assert_eq!(
        store.get_artifact(&format!("{ha}/agent:latest")).unwrap(),
        "from A"
    );
    assert_eq!(
        store.get_artifact(&format!("{hb}/agent:latest")).unwrap(),
        "from B"
    );
}

// Go TestPush / TestPushNonExistentArtifact.
#[tokio::test]
async fn push_round_trips_through_registry() {
    let reg = Arc::new(FakeRegistry::default());
    let (_s, host) = start(reg.clone()).await;
    let (_t, store) = tmp_store();
    let r = format!("{host}/pushed/agent:v1");
    store
        .store_artifact(
            &agent_image("pushed content"),
            &fully_qualified_reference(&r).unwrap(),
        )
        .unwrap();
    let o = opts(&store, Auth::Anonymous);
    push(&Context::background(), &r, &o).await.unwrap();
    let (raw, mt) = reg
        .manifests
        .lock()
        .unwrap()
        .get("pushed/agent:v1")
        .cloned()
        .unwrap();
    assert_eq!(mt, content::image::OCI_MANIFEST_SCHEMA1);
    let m: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        m["artifactType"],
        "application/vnd.docker.agent.config.v1+json"
    );
    assert_eq!(m["annotations"]["io.docker.agent.version"], "test");
    // Pull it back into a fresh store.
    let (_t2, store2) = tmp_store();
    let d = pull(
        &Context::background(),
        &r,
        false,
        &opts(&store2, Auth::Anonymous),
    )
    .await
    .unwrap();
    assert_eq!(store2.get_artifact(&d).unwrap(), "pushed content");
    // Re-push skips existing blobs.
    let uploads = reg.uploads.load(Ordering::SeqCst);
    push(&Context::background(), &r, &o).await.unwrap();
    assert_eq!(reg.uploads.load(Ordering::SeqCst), uploads);

    let e = push(&Context::background(), &format!("{host}/nope:v1"), &o)
        .await
        .unwrap_err();
    assert!(e.starts_with("loading artifact from store"), "{e}");
}

// go-containerregistry's default retry transport: transient statuses are
// resent (3 attempts), permanent ones are not.
#[tokio::test]
async fn transient_statuses_are_retried() {
    use wiremock::matchers::{method, path};
    let server = MockServer::start().await;
    let digest = format!("sha256:{}", "a".repeat(64));
    wiremock::Mock::given(method("HEAD"))
        .and(path("/v2/library/flaky/manifests/latest"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&server)
        .await;
    wiremock::Mock::given(method("HEAD"))
        .and(path("/v2/library/flaky/manifests/latest"))
        .respond_with(
            ResponseTemplate::new(200).insert_header("Docker-Content-Digest", digest.as_str()),
        )
        .mount(&server)
        .await;
    wiremock::Mock::given(method("HEAD"))
        .and(path("/v2/library/down/manifests/latest"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    wiremock::Mock::given(method("HEAD"))
        .and(path("/v2/library/missing/manifests/latest"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let host = server.address().to_string();
    let ctx = Context::background();
    let reg = || {
        registry::Registry::new(reqwest::Client::new(), Auth::Anonymous)
            .with_backoff(std::time::Duration::from_millis(1))
    };
    let r = |repo: &str| {
        let mut r = parse_reference(&format!("{host}/library/{repo}:latest")).unwrap();
        r.insecure = true;
        r
    };

    let flaky = reg();
    assert_eq!(flaky.head(&ctx, &r("flaky")).await.unwrap(), digest);
    assert_eq!(flaky.requests.load(Ordering::SeqCst), 3);

    let down = reg();
    let err = down.head(&ctx, &r("down")).await.unwrap_err();
    assert!(err.to_string().contains("503"), "{err}");
    assert_eq!(
        down.requests.load(Ordering::SeqCst),
        3,
        "gives up after 3 attempts"
    );

    let missing = reg();
    assert!(missing.head(&ctx, &r("missing")).await.is_err());
    assert_eq!(
        missing.requests.load(Ordering::SeqCst),
        1,
        "404 is not retried"
    );
}
