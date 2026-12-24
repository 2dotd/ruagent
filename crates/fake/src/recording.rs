//! Port of `pkg/recording`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::proxy::{
    start_proxy, start_recording_proxy, with_simulate_stream, with_stream_chunk_delay, Proxy,
    ProxyOption,
};
use crate::FakeError;

/// `SetupFakeProxy`: `None` when `fake_responses` is empty; `.yaml` is stripped.
pub async fn setup_fake_proxy(
    fake_responses: &str,
    stream_delay_ms: u64,
) -> Result<Option<Proxy>, FakeError> {
    if fake_responses.is_empty() {
        return Ok(None);
    }
    let path = fake_responses
        .strip_suffix(".yaml")
        .unwrap_or(fake_responses);
    let mut opts: Vec<ProxyOption> = Vec::new();
    if stream_delay_ms > 0 {
        opts.push(with_simulate_stream(true));
        opts.push(with_stream_chunk_delay(Duration::from_millis(
            stream_delay_ms,
        )));
    }
    let proxy = start_proxy(path, opts)
        .await
        .map_err(|e| FakeError::Http(format!("failed to start fake proxy: {e}")))?;
    tracing::info!(cassette = path, proxy = proxy.url(), "Fake mode enabled");
    Ok(Some(proxy))
}

/// `SetupRecordingProxy`: `"true"` (flag without value) → `cagent-recording-<unix>`.
/// Returns the cassette path (with `.yaml`) and the proxy.
pub async fn setup_recording_proxy(
    record_path: &str,
    upstream_gateway: &str,
) -> Result<Option<(String, Proxy)>, FakeError> {
    if record_path.is_empty() {
        return Ok(None);
    }
    let path = if record_path == "true" {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("cagent-recording-{secs}")
    } else {
        record_path
            .strip_suffix(".yaml")
            .unwrap_or(record_path)
            .to_owned()
    };
    let proxy = start_recording_proxy(&path, upstream_gateway)
        .await
        .map_err(|e| FakeError::Http(format!("failed to start recording proxy: {e}")))?;
    let cassette = format!("{path}.yaml");
    tracing::info!(cassette = %cassette, proxy = proxy.url(), "Recording mode enabled");
    Ok(Some((cassette, proxy)))
}
