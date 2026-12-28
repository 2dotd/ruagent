//! Port of `pkg/tools/builtin/mcpcatalog/servers.go`: the embedded Docker
//! MCP Catalog (remote streamable-http servers only) and its cached loader.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Go `//go:embed servers.json`.
const SERVERS_JSON: &str = include_str!("servers.json");

/// Go `Catalog`: mirrors the on-disk JSON file. It exposes the curated
/// subset of the Docker MCP Catalog that consists exclusively of remote
/// servers reachable over the streamable-http transport — the format
/// docker-agent can talk to directly without a local subprocess or the MCP
/// gateway.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub source: String,
    pub source_url: String,
    pub schema_version: i64,
    pub filter: String,
    pub count: usize,
    pub servers: Vec<Server>,
}

/// Go `Server`: a curated, on-demand-activatable remote MCP server
/// description.
///
/// The catalog only carries servers reachable over streamable-http with an
/// auth model docker-agent can drive itself: either no credentials at all
/// ("none") or an OAuth flow ("oauth") handled by the underlying mcp
/// toolset.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub title: String,
    pub description: String,
    pub url: String,
    pub transport: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub readme: String,
    pub auth: Auth,
    /// Go's unexported `allowPrivateIPs`: never serialized (the embedded
    /// catalog has no such entries); tests inject it alongside synthetic
    /// loopback servers.
    #[serde(skip)]
    pub allow_private_ips: bool,
}

/// Go `Auth`: describes how to authenticate against a remote MCP server.
///
/// `type` is one of:
///   - "none"  — no credentials required
///   - "oauth" — OAuth flow handled by the underlying mcp toolset
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Auth {
    /// Go `Auth.Type`; `r#type` matches the config crate's convention for
    /// the JSON key `type`.
    #[serde(rename = "type")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<OAuthProvider>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OAuthProvider {
    pub provider: String,
    #[serde(default)]
    pub env: String,
    #[serde(default)]
    pub secret: String,
}

/// Go `loadOnce` (`sync.OnceValues`): the embedded JSON is immutable for
/// the lifetime of the binary, so it decodes exactly once.
fn load_cached() -> &'static anyhow::Result<Catalog> {
    static CACHED: OnceLock<anyhow::Result<Catalog>> = OnceLock::new();
    CACHED.get_or_init(|| {
        serde_json::from_str(SERVERS_JSON)
            .map_err(|e| anyhow::anyhow!("decoding embedded MCP catalog: {e}"))
    })
}

/// Go `Load`: returns the embedded catalog. The first call decodes the
/// JSON; subsequent calls return a copy so callers can mutate `servers`
/// (notably in tests) without affecting later callers.
///
/// Deviation: Go hands out a shallow copy with a fresh `Servers` slice
/// (`slices.Clone`); Rust's derive-`Clone` deep-copies the (immutable,
/// value-typed) `Server` entries, which gives the same isolation with no
/// shared state to alias.
pub fn load() -> anyhow::Result<Catalog> {
    match load_cached() {
        Ok(catalog) => Ok(catalog.clone()),
        // The cached error is shared behind the OnceLock and anyhow's
        // error is not cloneable; re-wrap the message (unreachable for
        // the immutable embedded JSON).
        Err(e) => Err(anyhow::anyhow!("{e}")),
    }
}

/// Go `MustLoad`: like [`load`] but panics on error. Intended for
/// construction-time use.
pub fn must_load() -> Catalog {
    load().expect("embedded MCP catalog must decode")
}
