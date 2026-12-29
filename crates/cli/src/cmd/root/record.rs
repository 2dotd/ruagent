//! Port of `cmd/root/record.go`: the `--fake` / `--record` proxies become
//! the models gateway.
//!
//! Deviation: Go also appends evaluator client options (empty gateway plus
//! the replay/recording transport); the evaluator transport seam is not
//! ported, so evaluator traffic follows the gateway override.

use ruagent_fake::recording;
use ruagent_fake::Proxy;

use crate::error::{CliError, Result};

/// Go `setupFakeProxy`: `None` when `fake_responses` is empty.
pub async fn setup_fake_proxy(
    fake_responses: &str,
    stream_delay_ms: u64,
    models_gateway: &mut String,
) -> Result<Option<Proxy>> {
    let proxy = recording::setup_fake_proxy(fake_responses, stream_delay_ms)
        .await
        .map_err(|e| CliError::Runtime(format!("starting fake proxy: {e}")))?;
    if let Some(p) = &proxy {
        *models_gateway = p.url().to_string();
    }
    Ok(proxy)
}

/// Go `setupRecordingProxy`: the configured gateway becomes the proxy's
/// upstream, so recording keeps routing (and auth) through it. Returns the
/// cassette path (empty when not recording).
pub async fn setup_recording_proxy(
    record_path: &str,
    models_gateway: &mut String,
) -> Result<(String, Option<Proxy>)> {
    let Some((cassette, proxy)) = recording::setup_recording_proxy(record_path, models_gateway)
        .await
        .map_err(|e| CliError::Runtime(format!("starting recording proxy: {e}")))?
    else {
        return Ok((String::new(), None));
    };
    *models_gateway = proxy.url().to_string();
    Ok((cassette, Some(proxy)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn setup_recording_proxy_empty_path() {
        let mut gateway = String::new();
        let (cassette, proxy) = setup_recording_proxy("", &mut gateway).await.unwrap();
        assert!(cassette.is_empty());
        assert!(proxy.is_none());
        assert!(gateway.is_empty(), "ModelsGateway should not be set");
    }

    #[tokio::test]
    async fn setup_recording_proxy_auto_generates_filename() {
        let _g = crate::test_lock::lock().await;
        let dir = tempfile::TempDir::new().unwrap();
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let mut gateway = String::new();
        let res = setup_recording_proxy("true", &mut gateway).await;
        let (cassette, proxy) = res.unwrap();
        assert!(cassette.starts_with("cagent-recording-"), "{cassette}");
        assert!(cassette.ends_with(".yaml"));
        assert!(!gateway.is_empty(), "ModelsGateway should be set");
        proxy.unwrap().cleanup().await.unwrap();
        std::env::set_current_dir(prev).unwrap();
    }

    #[tokio::test]
    async fn setup_recording_proxy_creates_proxy() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("test-recording");
        let path = path.to_str().unwrap();
        let mut gateway = String::new();
        let (cassette, proxy) = setup_recording_proxy(path, &mut gateway).await.unwrap();
        assert_eq!(cassette, format!("{path}.yaml"));
        assert!(gateway.starts_with("http://"), "{gateway}");
        proxy.unwrap().cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn setup_fake_proxy_empty_and_replay() {
        let mut gateway = "https://upstream.test".to_string();
        assert!(setup_fake_proxy("", 0, &mut gateway)
            .await
            .unwrap()
            .is_none());
        assert_eq!(gateway, "https://upstream.test");

        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("offline");
        std::fs::write(
            path.with_extension("yaml"),
            "version: 2\ninteractions: []\n",
        )
        .unwrap();
        let proxy = setup_fake_proxy(path.to_str().unwrap(), 0, &mut gateway)
            .await
            .unwrap()
            .expect("proxy");
        assert_eq!(gateway, proxy.url());
    }
}
