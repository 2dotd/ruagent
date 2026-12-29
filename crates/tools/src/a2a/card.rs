//! Port of `pkg/tools/a2a/card.go`: reads A2A 1.0 and 0.3 agent cards.

use ruagent_core::{Error, Result};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::client::{AgentCard, AgentInterface, AgentSkill, V0_VERSION};

/// Go `oauthFlowNames`: OAuth flows in A2A schema order.
const OAUTH_FLOW_NAMES: [&str; 5] = [
    "authorizationCode",
    "clientCredentials",
    "implicit",
    "password",
    "deviceCode",
];

fn other(msg: impl std::fmt::Display) -> Error {
    Error::Other(anyhow::anyhow!("{msg}"))
}

/// Go `parseAgentCard`: reads A2A 1.0 and 0.3 cards. As the v0 parser
/// does, it accepts both shapes.
pub(super) fn parse_agent_card(body: &[u8]) -> Result<AgentCard> {
    let body = normalize_oauth_flows(body)?;
    let mut card = v0_card_parser(&body)?;
    if let Some(legacy) = legacy_interfaces(&body)? {
        card.supported_interfaces = legacy.into_iter().map(Some).collect();
    }
    validate_interfaces(&card.supported_interfaces)?;
    Ok(card)
}

/// Go `a2av0.NewAgentCardParser()`, the fields the toolset reads. A
/// 1.0 card's `supportedInterfaces` are kept as listed; a 0.3 card's are
/// filled by [`legacy_interfaces`].
fn v0_card_parser(body: &[u8]) -> Result<AgentCard> {
    #[derive(Deserialize)]
    struct Compat {
        #[serde(default)]
        name: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        skills: Option<Vec<AgentSkill>>,
        #[serde(default, rename = "supportedInterfaces")]
        supported_interfaces: Option<Vec<Option<AgentInterface>>>,
    }
    let compat: Compat = serde_json::from_slice(body).map_err(other)?;
    Ok(AgentCard {
        name: compat.name,
        description: compat.description,
        skills: compat.skills.unwrap_or_default(),
        supported_interfaces: compat.supported_interfaces.unwrap_or_default(),
    })
}

/// Go `normalizeOAuthFlows`: keeps one flow per 0.3 oauth2 scheme and
/// drops schemes with none — 0.3 allows any number, the SDK models exactly
/// one, and the toolset never reads them.
pub(super) fn normalize_oauth_flows(body: &[u8]) -> Result<Vec<u8>> {
    let mut card: Map<String, Value> = serde_json::from_slice(body).map_err(other)?;
    let Some(Value::Object(schemes)) = card.get("securitySchemes").cloned() else {
        // Absent or malformed: the card parser decides.
        return Ok(body.to_vec());
    };
    if schemes.values().any(|s| !s.is_object()) {
        return Ok(body.to_vec());
    }

    let mut schemes = schemes;
    let mut changed = false;
    let names: Vec<String> = schemes.keys().cloned().collect();
    for name in names {
        let Some(Value::Object(scheme)) = schemes.get_mut(&name) else {
            continue;
        };
        if scheme.get("type").and_then(Value::as_str) != Some("oauth2") {
            continue;
        }
        let flows = match scheme.get("flows") {
            Some(Value::Object(f)) => f.clone(),
            _ => Map::new(),
        };
        let first = OAUTH_FLOW_NAMES.iter().find(|n| flows.contains_key(**n));
        if first.is_some() && flows.len() == 1 {
            continue;
        }
        changed = true;
        let Some(first) = first else {
            schemes.remove(&name);
            continue;
        };
        let mut kept = Map::new();
        kept.insert((*first).to_string(), flows[*first].clone());
        scheme.insert("flows".into(), Value::Object(kept));
    }
    if !changed {
        return Ok(body.to_vec());
    }
    card.insert("securitySchemes".into(), Value::Object(schemes));
    serde_json::to_vec(&card).map_err(other)
}

/// Go `legacyInterfaces`: a 0.3 card's url and additionalInterfaces. The
/// v0 parser drops every additional entry on the primary URL, but 0.3 lets
/// other transports share it. None for a 1.0 card, or when nothing is
/// listed.
pub(super) fn legacy_interfaces(body: &[u8]) -> Result<Option<Vec<AgentInterface>>> {
    #[derive(Deserialize)]
    struct Additional {
        #[serde(default)]
        url: String,
        #[serde(default)]
        transport: String,
    }
    #[derive(Deserialize)]
    struct Legacy {
        #[serde(default, rename = "supportedInterfaces")]
        supported_interfaces: Option<Vec<Value>>,
        #[serde(default)]
        url: String,
        #[serde(default, rename = "preferredTransport")]
        preferred_transport: String,
        #[serde(default, rename = "protocolVersion")]
        protocol_version: String,
        #[serde(default, rename = "additionalInterfaces")]
        additional_interfaces: Option<Vec<Additional>>,
    }
    let legacy: Legacy = serde_json::from_slice(body).map_err(other)?;
    if legacy.supported_interfaces.is_some_and(|s| !s.is_empty()) {
        return Ok(None);
    }

    let version = if legacy.protocol_version.is_empty() {
        V0_VERSION.to_string()
    } else {
        legacy.protocol_version
    };
    let mut interfaces: Vec<AgentInterface> = Vec::new();
    let mut add = |url: &str, transport: &str| {
        let iface = AgentInterface {
            url: url.to_string(),
            protocol_binding: transport.to_string(),
            protocol_version: version.clone(),
        };
        if !interfaces.contains(&iface) {
            interfaces.push(iface);
        }
    };
    if !legacy.url.is_empty() && !legacy.preferred_transport.is_empty() {
        add(&legacy.url, &legacy.preferred_transport);
    }
    for iface in legacy.additional_interfaces.unwrap_or_default() {
        // As before the 1.0 migration: an entry missing its url or transport is skipped.
        if !iface.url.is_empty() && !iface.transport.is_empty() {
            add(&iface.url, &iface.transport);
        }
    }
    Ok((!interfaces.is_empty()).then_some(interfaces))
}

/// Go `validateInterfaces`: rejects entries the client factory would
/// dereference or cannot dial.
pub(super) fn validate_interfaces(interfaces: &[Option<AgentInterface>]) -> Result<()> {
    for (i, iface) in interfaces.iter().enumerate() {
        match iface {
            None => return Err(other(format!("supportedInterfaces[{i}] is null"))),
            Some(iface) if iface.url.is_empty() => {
                return Err(other(format!("supportedInterfaces[{i}] has no url")))
            }
            Some(iface) if iface.protocol_binding.is_empty() => {
                return Err(other(format!(
                    "supportedInterfaces[{i}] has no protocolBinding"
                )))
            }
            Some(_) => {}
        }
    }
    Ok(())
}
