//! Port of `pkg/tools/mcp/skills_protocol.go`: the experimental SEP-2640
//! Skills wire protocol (`skills/list`, `skills/get`,
//! `resources/directory/read`) over an initialized session.
//!
//! The custom calls go out as rmcp `CustomRequest`s (go-sdk
//! `CallCustomMethod`), and the reply is decoded into the Go wire structs
//! below so validation sees exactly what the server sent.

use std::collections::HashSet;
use std::time::Duration;

use base64::Engine as _;
use rmcp::model::{
    ClientRequest, CustomRequest, ReadResourceRequestParams, ResourceContents, ServerPeerInfo,
};
use rmcp::service::RoleClient;
use rmcp::Peer;
use ruagent_core::Context;
use ruagent_tools::lifecycle;
use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::session_client::service_error;

pub(crate) const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
pub(crate) const SKILLS_MIN_PROTOCOL_VERSION: &str = "2026-07-28";
pub(crate) const DIRECTORY_MIME_TYPE: &str = "inode/directory";
const MAX_SKILLS_LIST_ENTRIES: usize = 1000;
const MAX_DIRECTORY_ENTRIES: usize = 1000;

/// Go `skillResource`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SkillResource {
    #[serde(default)]
    pub(crate) uri: String,
    #[serde(default)]
    pub(crate) digest: String,
    #[serde(default)]
    pub(crate) size: i64,
}

/// Go `skillResources`: a manifest array or the string `"dynamic"`.
/// `present` is false only when the field was absent.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SkillResources {
    pub(crate) present: bool,
    pub(crate) dynamic: bool,
    pub(crate) manifest: Vec<SkillResource>,
}

impl<'de> Deserialize<'de> for SkillResources {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        const SHAPE: &str = "skill resources must be a manifest array or \"dynamic\"";
        match Value::deserialize(d)? {
            Value::String(s) if s == "dynamic" => Ok(Self {
                present: true,
                dynamic: true,
                manifest: Vec::new(),
            }),
            Value::String(s) => Err(D::Error::custom(format!(
                "invalid skill resources string {s:?}: expected \"dynamic\""
            ))),
            v @ Value::Array(_) => Ok(Self {
                present: true,
                dynamic: false,
                manifest: serde_json::from_value(v).map_err(D::Error::custom)?,
            }),
            _ => Err(D::Error::custom(SHAPE)),
        }
    }
}

impl Serialize for SkillResources {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.dynamic {
            s.serialize_str("dynamic")
        } else {
            self.manifest.serialize(s)
        }
    }
}

/// Go `skillEntry`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SkillEntry {
    #[serde(default)]
    pub(crate) uri: String,
    #[serde(default)]
    pub(crate) frontmatter: Option<Map<String, Value>>,
    #[serde(default)]
    pub(crate) resources: SkillResources,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<Map<String, Value>>,
}

#[derive(Serialize)]
struct CursorParams<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<&'a str>,
}

/// Go `skillListResult`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillListResult {
    #[serde(default)]
    skills: Option<Vec<SkillEntry>>,
    #[serde(default)]
    next_cursor: String,
    #[serde(default)]
    ttl_ms: i64,
    #[serde(default)]
    cache_scope: String,
}

#[derive(Serialize)]
struct UriParams<'a> {
    uri: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<&'a str>,
}

/// Go `skillGetResult`.
#[derive(Deserialize)]
struct SkillGetResult {
    #[serde(default)]
    skill: SkillEntry,
}

/// Go `*gomcp.Resource` as listed by `resources/directory/read`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DirResource {
    #[serde(default)]
    pub(crate) uri: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) mime_type: String,
}

/// Go `directoryReadResult`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryReadResult {
    #[serde(default)]
    resources: Option<Vec<Option<DirResource>>>,
    #[serde(default)]
    next_cursor: String,
}

/// go-sdk `CallCustomMethod`: sends `method` and decodes the reply.
pub(crate) async fn custom_request<P: Serialize, R: DeserializeOwned>(
    peer: &Peer<RoleClient>,
    ctx: &Context,
    method: &str,
    params: &P,
) -> lifecycle::Result<R> {
    let params = serde_json::to_value(params).map_err(lifecycle::Error::foreign)?;
    let req = ClientRequest::CustomRequest(CustomRequest::new(method, Some(params)));
    let res = tokio::select! {
        r = peer.send_request(req) => r.map_err(service_error)?,
        _ = ctx.cancelled() => return Err(lifecycle::Error::canceled()),
    };
    let raw = serde_json::to_value(res).map_err(lifecycle::Error::foreign)?;
    serde_json::from_value(raw).map_err(|e| {
        lifecycle::Error::context(
            format!("decoding {method} result"),
            lifecycle::Error::foreign(e),
        )
    })
}

/// `protocol_version >= min` (versions are ISO dates, so string order).
pub(crate) fn protocol_at_least(init: &ServerPeerInfo, min: &str) -> bool {
    init.protocol_version.as_str() >= min
}

/// Whether the server declared extension `id`.
pub(crate) fn server_extension<'a>(
    init: &'a ServerPeerInfo,
    id: &str,
) -> Option<&'a Map<String, Value>> {
    init.capabilities
        .extensions
        .as_ref()
        .and_then(|e| e.get(id))
}

/// Go `parseSkillsExtension`: `(supported, directoryRead)`.
pub(crate) fn parse_skills_extension(init: Option<&ServerPeerInfo>) -> (bool, bool) {
    let Some(init) = init else {
        return (false, false);
    };
    if !protocol_at_least(init, SKILLS_MIN_PROTOCOL_VERSION)
        || init.capabilities.resources.is_none()
    {
        return (false, false);
    }
    match server_extension(init, SKILLS_EXTENSION) {
        Some(cfg) => (
            true,
            cfg.get("directoryRead")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
        None => (false, false),
    }
}

/// Go `skillRPC`: the SEP-2640 calls on one session.
#[derive(Clone)]
pub(crate) struct SkillRpc {
    pub(crate) peer: Peer<RoleClient>,
}

impl SkillRpc {
    /// Go `listSkills`: drains pagination; the TTL is the smallest page TTL,
    /// and zero unless every page is publicly cacheable.
    pub(crate) async fn list_skills(
        &self,
        ctx: &Context,
    ) -> lifecycle::Result<(Vec<SkillEntry>, Duration)> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        let mut min_ttl: Option<Duration> = None;
        let mut all_public = true;
        let mut seen = HashSet::new();
        loop {
            let r: SkillListResult = custom_request(
                &self.peer,
                ctx,
                "skills/list",
                &CursorParams {
                    cursor: cursor.as_deref(),
                },
            )
            .await?;
            if r.cache_scope != "public" {
                all_public = false;
            }
            let page_ttl = Duration::from_millis(r.ttl_ms.max(0) as u64);
            min_ttl = Some(min_ttl.map_or(page_ttl, |m| m.min(page_ttl)));
            all.extend(r.skills.unwrap_or_default());
            if all.len() > MAX_SKILLS_LIST_ENTRIES {
                return Err(lifecycle::Error::msg(format!(
                    "MCP skills listing exceeded {MAX_SKILLS_LIST_ENTRIES} entries"
                )));
            }
            if r.next_cursor.is_empty() {
                let ttl = if all_public {
                    min_ttl.unwrap_or_default()
                } else {
                    Duration::ZERO
                };
                return Ok((all, ttl));
            }
            if !seen.insert(r.next_cursor.clone()) {
                return Err(lifecycle::Error::msg(
                    "MCP skills listing repeated a pagination cursor",
                ));
            }
            cursor = Some(r.next_cursor);
        }
    }

    /// Go `getSkill`.
    pub(crate) async fn get_skill(
        &self,
        ctx: &Context,
        uri: &str,
    ) -> lifecycle::Result<SkillEntry> {
        let r: SkillGetResult = custom_request(
            &self.peer,
            ctx,
            "skills/get",
            &UriParams { uri, cursor: None },
        )
        .await?;
        Ok(r.skill)
    }

    /// Go `readDirectory`.
    pub(crate) async fn read_directory(
        &self,
        ctx: &Context,
        dir_uri: &str,
    ) -> lifecycle::Result<Vec<DirResource>> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let r: DirectoryReadResult = custom_request(
                &self.peer,
                ctx,
                "resources/directory/read",
                &UriParams {
                    uri: dir_uri,
                    cursor: cursor.as_deref(),
                },
            )
            .await?;
            all.extend(r.resources.unwrap_or_default().into_iter().flatten());
            if all.len() > MAX_DIRECTORY_ENTRIES {
                return Err(lifecycle::Error::msg(format!(
                    "MCP directory listing exceeded {MAX_DIRECTORY_ENTRIES} entries"
                )));
            }
            if r.next_cursor.is_empty() {
                return Ok(all);
            }
            if !seen.insert(r.next_cursor.clone()) {
                return Err(lifecycle::Error::msg(
                    "MCP directory listing repeated a pagination cursor",
                ));
            }
            cursor = Some(r.next_cursor);
        }
    }

    /// Go `readResource`: `(raw, mimeType, isBinary)` of the content whose
    /// URI matches exactly.
    pub(crate) async fn read_resource(
        &self,
        ctx: &Context,
        uri: &str,
    ) -> lifecycle::Result<(Vec<u8>, String, bool)> {
        read_resource_contents(&self.peer, ctx, uri).await
    }
}

pub(crate) async fn read_resource_contents(
    peer: &Peer<RoleClient>,
    ctx: &Context,
    uri: &str,
) -> lifecycle::Result<(Vec<u8>, String, bool)> {
    let res = tokio::select! {
        r = peer.read_resource(ReadResourceRequestParams::new(uri)) => r.map_err(service_error)?,
        _ = ctx.cancelled() => return Err(lifecycle::Error::canceled()),
    };
    if res.contents.is_empty() {
        return Err(lifecycle::Error::msg(format!(
            "empty resources/read result for {uri:?}"
        )));
    }
    for item in &res.contents {
        match item {
            ResourceContents::TextResourceContents {
                uri: u,
                mime_type,
                text,
                ..
            } if u == uri => {
                return Ok((
                    text.clone().into_bytes(),
                    mime_type.clone().unwrap_or_default(),
                    false,
                ))
            }
            ResourceContents::BlobResourceContents {
                uri: u,
                mime_type,
                blob,
                ..
            } if u == uri => {
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(blob)
                    .map_err(lifecycle::Error::foreign)?;
                // Go: an empty blob falls back to the (empty) text.
                return Ok((
                    raw.clone(),
                    mime_type.clone().unwrap_or_default(),
                    !raw.is_empty(),
                ));
            }
            _ => {}
        }
    }
    Err(lifecycle::Error::msg(format!(
        "resources/read response did not contain {uri:?}"
    )))
}

/// JSON-RPC error code carried by `e`, if it is a server error reply.
pub(crate) fn rpc_error_code(e: &lifecycle::Error) -> Option<i32> {
    match e.find::<rmcp::ServiceError>()? {
        rmcp::ServiceError::McpError(data) => Some(data.code.0),
        _ => None,
    }
}
