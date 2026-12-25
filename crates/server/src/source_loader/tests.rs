//! Port of `source_loader_test.go` (synctest → current-thread runtime with
//! `start_paused` + yields; `synctest.Wait` → [`settle`], `synctest.Sleep` →
//! `tokio::time::sleep`).
//!
//! Go `TestTeamloaderAdoptsEncryptedConfigThroughSourceLoader` is NOT ported
//! yet: it needs the teamloader seam (`LoadWithConfig`), which ruagent-
//! teamloader has not landed — see docs/port/server.md "Pending".

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use pretty_assertions::assert_eq;
use ruagent_configload::config::{DynSource, EncryptedConfigSource, Source};
use ruagent_core::Context;

use super::*;

/// Let spawned background tasks (retry / refresh loops) make progress, the
/// way `synctest.Wait` does: yields only, no clock advance.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

/// Go `mockSource`.
struct MockSource {
    name: String,
    parent_dir: String,
    inner: Mutex<MockState>,
}

struct MockState {
    data: Vec<u8>,
    err: Option<String>,
    read_count: usize,
}

impl MockSource {
    fn new(name: &str, data: &[u8]) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            parent_dir: String::new(),
            inner: Mutex::new(MockState { data: data.to_vec(), err: None, read_count: 0 }),
        })
    }

    fn failing(name: &str, err: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            parent_dir: String::new(),
            inner: Mutex::new(MockState {
                data: Vec::new(),
                err: Some(err.into()),
                read_count: 0,
            }),
        })
    }

    fn set_data(&self, data: &[u8]) {
        self.inner.lock().unwrap().data = data.to_vec();
    }

    fn set_err(&self, err: Option<&str>) {
        self.inner.lock().unwrap().err = err.map(str::to_string);
    }

    fn get_read_count(&self) -> usize {
        self.inner.lock().unwrap().read_count
    }
}

#[async_trait]
impl Source for MockSource {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn parent_dir(&self) -> String {
        self.parent_dir.clone()
    }

    async fn read(&self, _ctx: &Context) -> Result<Vec<u8>> {
        let mut g = self.inner.lock().unwrap();
        g.read_count += 1;
        match &g.err {
            // Go returns the same error value every time; the mock keeps the
            // text and re-renders it (Error::Message round-trips exactly).
            Some(msg) => Err(Error::msg(msg.clone())),
            None => Ok(g.data.clone()),
        }
    }
}

/// Go `encryptedMockSource`: a mockSource that also carries an agent config
/// envelope, like the URL source a trusted Docker /gordon-agent fetch
/// produces.
struct EncryptedMockSource {
    mock: Arc<MockSource>,
    enc: RwLock<String>,
}

impl EncryptedMockSource {
    fn new(name: &str, data: &[u8], enc: &str) -> Arc<Self> {
        Arc::new(Self { mock: MockSource::new(name, data), enc: RwLock::new(enc.into()) })
    }

    fn set_encrypted_config(&self, enc: &str) {
        *self.enc.write().unwrap() = enc.into();
    }
}

#[async_trait]
impl Source for EncryptedMockSource {
    fn name(&self) -> String {
        self.mock.name()
    }

    fn parent_dir(&self) -> String {
        self.mock.parent_dir()
    }

    async fn read(&self, ctx: &Context) -> Result<Vec<u8>> {
        Source::read(&*self.mock, ctx).await
    }

    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        Some(self)
    }
}

impl EncryptedConfigSource for EncryptedMockSource {
    fn encrypted_config(&self) -> String {
        self.enc.read().unwrap().clone()
    }
}

#[tokio::test(start_paused = true)]
async fn read_with_refresh_interval_before_expiry() {
    // Go TestSourceLoader_Read_WithRefreshInterval_BeforeExpiry
    let inner = MockSource::new("test.yaml", b"test data");
    let ctx = Context::background();
    let refresh_interval = Duration::from_millis(100);
    let sl = SourceLoader::new(&ctx, inner.clone(), refresh_interval).await;
    settle().await;

    // Read should return cached data immediately
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"test data");
    assert_eq!(inner.get_read_count(), 1); // No additional read

    // Immediate second read - should return cached data
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"test data");
    assert_eq!(inner.get_read_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn read_with_refresh_interval_after_expiry() {
    // Go TestSourceLoader_Read_WithRefreshInterval_AfterExpiry
    let inner = MockSource::new("test.yaml", b"test data");
    let ctx = Context::background();
    let refresh_interval = Duration::from_millis(100);
    let sl = SourceLoader::new(&ctx, inner.clone(), refresh_interval).await;

    settle().await;
    tokio::time::sleep(Duration::from_millis(110)).await;
    settle().await;

    // The background refresh loop has re-read the source
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"test data");
    assert_eq!(inner.get_read_count(), 2);
}

#[tokio::test]
async fn read_error() {
    // Go TestSourceLoader_Read_Error
    let expected_err = "read error";
    let inner = MockSource::failing("test.yaml", expected_err);
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner.clone(), Duration::ZERO).await;

    // Initial load failed
    assert_eq!(inner.get_read_count(), 1);

    // Read should return the error from initial load
    let err = sl.read(&ctx).await.unwrap_err();
    assert_eq!(err.to_string(), expected_err);
}

#[tokio::test(start_paused = true)]
async fn read_data_changes() {
    // Go TestSourceLoader_Read_DataChanges
    let inner = MockSource::new("test.yaml", b"initial data");
    let ctx = Context::background();
    let refresh_interval = Duration::from_millis(50);
    let sl = SourceLoader::new(&ctx, inner.clone(), refresh_interval).await;

    // First read gets initial data
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"initial data");

    // Change the data in the mock
    inner.set_data(b"updated data");

    // Immediate read still gets old cached data
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"initial data");

    settle().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    settle().await;

    // Read after interval should get updated data from background refresh
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"updated data");
}

#[tokio::test]
async fn read_zero_refresh_interval() {
    // Go TestSourceLoader_Read_ZeroRefreshInterval
    let inner = MockSource::new("test.yaml", b"test data");
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner.clone(), Duration::ZERO).await;

    let initial_read_count = inner.get_read_count();

    // Multiple reads with zero refresh interval
    for _ in 0..10 {
        let data = sl.read(&ctx).await.unwrap();
        assert_eq!(data, b"test data");
    }

    // All reads should return cached data from startup
    assert_eq!(initial_read_count, inner.get_read_count());
}

#[tokio::test(start_paused = true)]
async fn success_then_error() {
    // Go TestSourceLoader_SuccessThenError
    let inner = MockSource::new("test.yaml", b"initial data");
    let ctx = Context::background();
    let refresh_interval = Duration::from_millis(50);
    let sl = SourceLoader::new(&ctx, inner.clone(), refresh_interval).await;

    // Initial read succeeds
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"initial data");

    // Introduce error
    inner.set_err(Some("refresh error"));

    settle().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    settle().await;

    // Should still return old cached data despite refresh error
    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"initial data");
}

#[tokio::test(start_paused = true)]
async fn loader_retries_failed_startup() {
    // Go TestSourceLoaderRetriesFailedStartup
    let inner = MockSource::failing("test.yaml", "unavailable");
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner.clone(), Duration::ZERO).await;

    settle().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    settle().await;
    assert_eq!(inner.get_read_count(), 2);

    inner.set_err(None);
    inner.set_data(b"recovered");
    tokio::time::sleep(Duration::from_secs(15)).await;
    settle().await;
    assert_eq!(inner.get_read_count(), 3);

    let data = sl.read(&ctx).await.unwrap();
    assert_eq!(data, b"recovered");
}

#[test]
fn source_retry_schedule_outlives_desktop_detection_cache() {
    // Go TestSourceRetryScheduleOutlivesDesktopDetectionCache
    let total: Duration = SOURCE_RETRY_SCHEDULE.iter().sum();
    assert!(total > Duration::from_secs(60));
}

#[tokio::test]
async fn loader_forwards_encrypted_config() {
    // Go TestSourceLoaderForwardsEncryptedConfig: the regression guard for
    // API-server mode (Docker Desktop) silently dropping the agent config
    // envelope. The decorator must expose the capability through the very
    // interface teamloader asserts on, not merely have a method of the same
    // name.
    let inner: DynSource =
        EncryptedMockSource::new("gordon-agent", b"test data", "packed-signed-config");
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner, Duration::ZERO).await;

    let dyn_sl: DynSource = sl.clone();
    let ecs = dyn_sl
        .as_encrypted_config_source()
        .expect("sourceLoader must satisfy config.EncryptedConfigSource");
    assert_eq!(ecs.encrypted_config(), "packed-signed-config");
}

#[tokio::test]
async fn encrypted_config_follows_refresh() {
    // Go TestSourceLoaderEncryptedConfigFollowsRefresh: the envelope is
    // refreshed by the same Read the refresh loop performs, so a tag
    // repushed under a new signature is picked up without restarting.
    let inner = EncryptedMockSource::new("gordon-agent", b"test data", "first-envelope");
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner.clone(), Duration::ZERO).await;
    assert_eq!(sl.encrypted_config(), "first-envelope");

    inner.set_encrypted_config("second-envelope");
    assert_eq!(sl.encrypted_config(), "second-envelope");
}

#[tokio::test]
async fn encrypted_config_absent() {
    // Go TestSourceLoaderEncryptedConfigAbsent: a file or bytes source has
    // no envelope; asking for one must not panic or invent a value.
    let inner = MockSource::new("local.yaml", b"test data");
    let ctx = Context::background();
    let sl = SourceLoader::new(&ctx, inner, Duration::ZERO).await;

    assert!(sl.encrypted_config().is_empty());
}
