//! Detection seam of `docker-agent/pkg/desktop/transport` (`DesktopRunning`,
//! `SetDesktopRunningForTest`) consumed by
//! [`crate::httpclient::desktop_transport`].
//!
//! Detection is Go's cached `desktop.IsDockerDesktopRunning` probe (1 min,
//! refreshed in the background once stale). `NewDesktopTransport` is in
//! [`super::proxy`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use ruagent_core::Context;

use crate::httpclient::desktop_transport::RoundTripper;

pub type DetectFuture = Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
pub type Detector = Arc<dyn Fn(&Context) -> DetectFuture + Send + Sync>;

static OVERRIDE: RwLock<Option<Detector>> = RwLock::new(None);

/// Go `desktopDetectionCache`.
#[derive(Default)]
struct Detection {
    value: Option<(bool, std::time::Instant)>,
    refreshing: bool,
}

static DETECTION: std::sync::Mutex<Detection> = std::sync::Mutex::new(Detection {
    value: None,
    refreshing: false,
});

const DETECTION_TTL: std::time::Duration = std::time::Duration::from_secs(60);

async fn detect() -> bool {
    let running = super::backend::is_docker_desktop_running().await;
    let mut d = DETECTION.lock().unwrap_or_else(|e| e.into_inner());
    d.value = Some((running, std::time::Instant::now() + DETECTION_TTL));
    d.refreshing = false;
    running
}

/// Go `DesktopRunning`: a stale answer is served while one refresh runs.
pub async fn desktop_running(ctx: &Context) -> Result<bool, String> {
    let detector = OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(detect) = detector {
        return detect(ctx).await;
    }
    {
        let mut d = DETECTION.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((value, expires)) = d.value {
            if std::time::Instant::now() < expires || d.refreshing {
                return Ok(value);
            }
            d.refreshing = true;
            tokio::spawn(detect());
            return Ok(value);
        }
    }
    Ok(detect().await)
}

/// Go `NewDesktopTransport`: through Desktop's proxy socket, falling back
/// to `direct` while the socket is unreachable. Loopback hosts always go
/// direct.
pub fn new_desktop_transport(direct: Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper> {
    Arc::new(super::proxy::FallbackTransport::new(direct))
}

/// Go `SetDesktopRunningForTest`: overrides detection and returns a closure
/// restoring the previous detector.
pub fn set_desktop_running_for_test(detect: Detector) -> impl FnOnce() {
    let previous = OVERRIDE
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .replace(detect);
    move || {
        *OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = previous;
    }
}

/// Go `New`: [`new_with_direct_transport`] over the default
/// (environment-proxied) direct transport.
pub async fn new(ctx: &Context) -> Arc<dyn RoundTripper> {
    new_with_direct_transport(
        ctx,
        Arc::new(crate::httpclient::desktop_transport::ReqwestTransport::with_environment_proxy()),
    )
    .await
}

/// Go `NewWithDirectTransport`: Desktop's proxy transport when Desktop is
/// running, `direct` otherwise.
pub async fn new_with_direct_transport(
    ctx: &Context,
    direct: Arc<dyn RoundTripper>,
) -> Arc<dyn RoundTripper> {
    if matches!(desktop_running(ctx).await, Ok(true)) {
        new_desktop_transport(direct)
    } else {
        direct
    }
}
