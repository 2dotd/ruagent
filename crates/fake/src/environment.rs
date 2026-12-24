//! Local copies of `pkg/environment` URL trust checks and the `pkg/httpclient`
//! encrypted-config scrubber. Neither exists in `ruagent-platform` yet
//! (`platform::environment` is pending, ru-config); switch to them once they
//! land. Behaviour is identical to Go.

use std::collections::BTreeMap;

use serde_json::value::RawValue;

use crate::transport::ProxyRequest;
use crate::FakeError;

/// `httpclient.EncryptedConfigBodyField`.
pub const ENCRYPTED_CONFIG_BODY_FIELD: &str = "encrypted_agent_config";
/// `httpclient.EncryptedConfigDigestHeader`.
pub const ENCRYPTED_CONFIG_DIGEST_HEADER: &str = "X-Cagent-Encrypted-Config-Digest";
/// `environment.DockerDesktopTokenEnv`.
pub const DOCKER_DESKTOP_TOKEN_ENV: &str = "DOCKER_TOKEN";

/// `environment.IsDockerDomainURL`: https and `docker.com` or a subdomain.
pub fn is_docker_domain_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" {
        return false;
    }
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    host == "docker.com" || host.ends_with(".docker.com")
}

/// `environment.IsTrustedDockerURL`: Docker domains over https, or loopback
/// (`localhost`, `127.0.0.1`, `::1`) over http/https.
pub fn is_trusted_docker_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https" && u.scheme() != "http" {
        return false;
    }
    match u.host_str() {
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1") => true,
        _ => is_docker_domain_url(raw),
    }
}

/// Top-level JSON object with raw (unparsed) values, re-encoded with sorted
/// keys like Go's `json.Marshal(map[string]json.RawMessage)`.
pub(crate) fn json_object(body: &[u8]) -> Option<BTreeMap<String, Box<RawValue>>> {
    serde_json::from_slice::<Option<BTreeMap<String, Box<RawValue>>>>(body)
        .ok()
        .flatten()
}

/// `httpclient.RemoveEncryptedConfig`: drops the digest header and, for JSON
/// bodies carrying it, the encrypted config field.
pub fn remove_encrypted_config(req: &mut ProxyRequest) -> Result<(), FakeError> {
    req.headers.remove(ENCRYPTED_CONFIG_DIGEST_HEADER);
    if req.body.is_empty()
        || !req
            .header("content-type")
            .to_ascii_lowercase()
            .starts_with("application/json")
    {
        return Ok(());
    }
    let Some(mut fields) = json_object(&req.body) else {
        return Ok(());
    };
    if fields.remove(ENCRYPTED_CONFIG_BODY_FIELD).is_none() {
        return Ok(());
    }
    let rewritten = serde_json::to_vec(&fields)
        .map_err(|e| FakeError::Http(format!("encode JSON body: {e}")))?;
    req.body = rewritten.into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Method;

    #[test]
    fn trusted_urls() {
        for (u, want) in [
            ("https://models.docker.com", true),
            ("https://docker.com", true),
            ("http://docker.com", false),
            ("https://evildocker.com", false),
            ("https://docker.com.evil.io", false),
            ("http://localhost:8080", true),
            ("http://127.0.0.1:1", true),
            ("http://[::1]:9", true),
            ("ftp://localhost", false),
            ("https://gateway.example.com", false),
            ("", false),
            ("not a url", false),
        ] {
            assert_eq!(is_trusted_docker_url(u), want, "{u}");
        }
    }

    fn json_req(body: &str) -> ProxyRequest {
        ProxyRequest::new(Method::POST, "https://x/")
            .with_body(body.to_owned())
            .with_header("content-type", "application/json")
            .with_header("x-cagent-encrypted-config-digest", "sha256:d")
    }

    #[test]
    fn scrubs_field_and_digest() {
        let mut r =
            json_req(r#"{"model":"m","encrypted_agent_config":"SECRET","a":{"z":1,"b":2}}"#);
        remove_encrypted_config(&mut r).unwrap();
        assert_eq!(&r.body[..], br#"{"a":{"z":1,"b":2},"model":"m"}"#);
        assert!(r.headers.get(ENCRYPTED_CONFIG_DIGEST_HEADER).is_none());
    }

    #[test]
    fn leaves_other_bodies_untouched() {
        for body in [r#"{"b":1,"a":2}"#, "not json", "[1,2]", "null"] {
            let mut r = json_req(body);
            remove_encrypted_config(&mut r).unwrap();
            assert_eq!(&r.body[..], body.as_bytes());
        }
        let mut r = ProxyRequest::new(Method::POST, "https://x/")
            .with_body(r#"{"encrypted_agent_config":1}"#);
        remove_encrypted_config(&mut r).unwrap();
        assert_eq!(
            &r.body[..],
            br#"{"encrypted_agent_config":1}"#,
            "non-JSON content type is not rewritten"
        );
    }

    #[test]
    fn big_integers_survive() {
        let mut r = json_req(r#"{"encrypted_agent_config":"x","n":9007199254740993}"#);
        remove_encrypted_config(&mut r).unwrap();
        assert_eq!(&r.body[..], br#"{"n":9007199254740993}"#);
    }
}
