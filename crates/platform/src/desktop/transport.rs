//! Detection seam of `docker-agent/pkg/desktop/transport` (`DesktopRunning`,
//! `SetDesktopRunningForTest`) consumed by
//! [`crate::httpclient::desktop_transport`].
//!
//! Detection is Go's cached `desktop.IsDockerDesktopRunning` probe (1 min,
//! refreshed in the background once stale). Pending: `NewDesktopTransport`
//! (the unix-socket PAC proxy with direct fallback), so a running Desktop
//! still gets the direct transport.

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

/// Go `NewDesktopTransport`. Without the unix-socket proxy dialer this keeps
/// `direct`, as Go does when the direct transport cannot be cloned.
pub fn new_desktop_transport(direct: Arc<dyn RoundTripper>) -> Arc<dyn RoundTripper> {
    direct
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
