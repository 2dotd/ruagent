//! Detection seam of `docker-agent/pkg/desktop/transport` (`DesktopRunning`,
//! `SetDesktopRunningForTest`) consumed by
//! [`crate::httpclient::desktop_transport`].
//!
//! Pending: Go's cached `desktop.IsDockerDesktopRunning` probe and
//! `NewDesktopTransport` (the unix-socket PAC proxy with direct fallback).
//! Until they land, detection reports Desktop as not running, so every
//! request takes the direct path.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use ruagent_core::Context;

use crate::httpclient::desktop_transport::RoundTripper;

pub type DetectFuture = Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>;
pub type Detector = Arc<dyn Fn(&Context) -> DetectFuture + Send + Sync>;

static OVERRIDE: RwLock<Option<Detector>> = RwLock::new(None);

/// Go `DesktopRunning`.
pub async fn desktop_running(ctx: &Context) -> Result<bool, String> {
    let detector = OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).clone();
    match detector {
        Some(detect) => detect(ctx).await,
        None => Ok(false),
    }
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
