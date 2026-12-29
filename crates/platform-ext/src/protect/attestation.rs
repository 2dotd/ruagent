//! Port of `pkg/protect/attestation.go`: DSSE envelopes over in-toto
//! Statement v1 with a lenient publication predicate.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::remote::name::{parse_reference, Pin};

use super::{Error, ErrorKind, Key, Result};

/// Go `PayloadType`: the DSSE payloadType of the signed body.
pub const PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";
/// Go `StatementType`.
pub const STATEMENT_TYPE: &str = "https://in-toto.io/Statement/v1";
/// Go `PredicateTypePublication`: the URI is the version.
pub const PREDICATE_TYPE_PUBLICATION: &str = "https://docker.com/docker-agent/share/publication/v1";
const DIGEST_ALGORITHM: &str = "sha256";

/// Go `Envelope`: a DSSE envelope; `payload` holds the base64 statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    #[serde(default)]
    pub payload: String,
    #[serde(rename = "payloadType", default)]
    pub payload_type: String,
    #[serde(default)]
    pub signatures: Vec<Signature>,
}

/// Go `Signature`: `keyid` is an unauthenticated hint, never trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    #[serde(rename = "keyid", default, skip_serializing_if = "String::is_empty")]
    pub key_id: String,
    #[serde(default)]
    pub sig: String,
}

/// Go `Subject`: a name and a digest set of bare-hex digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subject {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub digest: BTreeMap<String, String>,
}

/// Go `Statement`: strict statement half, lenient predicate half.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Statement {
    pub type_: String,
    pub subject: Vec<Subject>,
    pub predicate_type: String,
    /// Populated only when `predicate_understood` is set.
    pub predicate: Predicate,
    /// The predicate exactly as received (`None` when absent); re-emitted by
    /// [`Statement::marshal`] so unknown fields survive a round-trip.
    pub predicate_raw: Option<String>,
    pub predicate_understood: bool,
}

/// Go `Predicate`: publication metadata. Unknown fields (and known fields of
/// an unexpected JSON type) land in `unknown` as their JSON text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Predicate {
    pub registry: String,
    pub repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tag: String,
    pub created: String,
    #[serde(skip)]
    pub unknown: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct StatementWireOut<'a> {
    #[serde(rename = "_type")]
    type_: &'a str,
    subject: &'a [Subject],
    #[serde(rename = "predicateType")]
    predicate_type: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    predicate: Option<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatementWireIn {
    #[serde(rename = "_type", default)]
    type_: String,
    #[serde(default)]
    subject: Option<Vec<Subject>>,
    #[serde(rename = "predicateType", default)]
    predicate_type: String,
    #[serde(default)]
    predicate: Option<Box<RawValue>>,
}

/// Go `NewStatement`: describes `data` published at `reference` at `created`.
pub fn new_statement<Tz: TimeZone>(
    reference: &str,
    data: &[u8],
    created: DateTime<Tz>,
) -> Result<Statement> {
    let parsed = parse_reference(reference)
        .map_err(|e| Error::other(format!("parsing reference {reference}: {e}")))?;
    let tag = match &parsed.pin {
        Pin::Tag(t) => t.clone(),
        Pin::Digest(_) => String::new(),
    };
    let predicate = Predicate {
        registry: parsed.registry.clone(),
        repository: parsed.repository.clone(),
        tag,
        created: created
            .with_timezone(&Utc)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        unknown: BTreeMap::new(),
    };
    let raw = serde_json::to_string(&predicate)
        .map_err(|e| Error::other(format!("marshaling predicate: {e}")))?;
    Ok(Statement {
        type_: STATEMENT_TYPE.into(),
        subject: vec![Subject {
            name: parsed.name(),
            digest: subject_digest(data),
        }],
        predicate_type: PREDICATE_TYPE_PUBLICATION.into(),
        predicate,
        predicate_raw: Some(raw),
        predicate_understood: true,
    })
}

/// Go `SubjectDigest`: bare hex, no "sha256:" prefix.
pub fn subject_digest(data: &[u8]) -> BTreeMap<String, String> {
    BTreeMap::from([(DIGEST_ALGORITHM.to_string(), sha256_hex(data))])
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Strips insignificant whitespace, as Go's `json.Marshal` does for a
/// `json.RawMessage`.
fn compact_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let (mut in_string, mut escaped) = (false, false);
    for c in raw.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if !c.is_ascii_whitespace() {
            out.push(c);
        }
    }
    out
}

impl Statement {
    /// Go `Marshal`: the statement JSON to sign and store.
    pub fn marshal(&self) -> Result<Vec<u8>> {
        let predicate = match &self.predicate_raw {
            Some(raw) => compact_json(raw),
            None => serde_json::to_string(&self.predicate)
                .map_err(|e| Error::other(format!("marshaling predicate: {e}")))?,
        };
        let raw = RawValue::from_string(predicate)
            .map_err(|e| Error::other(format!("marshaling predicate: {e}")))?;
        serde_json::to_vec(&StatementWireOut {
            type_: &self.type_,
            subject: &self.subject,
            predicate_type: &self.predicate_type,
            predicate: Some(&raw),
        })
        .map_err(|e| Error::other(e.to_string()))
    }

    /// Go `describes`: some subject digest matches `data`.
    pub(super) fn describes(&self, data: &[u8]) -> bool {
        let want = sha256_hex(data);
        self.subject
            .iter()
            .any(|s| s.digest.get(DIGEST_ALGORITHM) == Some(&want))
    }

    /// Go `names`: some subject is the fully qualified `reference`.
    pub(super) fn names(&self, reference: &str) -> bool {
        self.subject.iter().any(|s| s.name == reference)
    }

    /// Go `SubjectName`: the first subject's name, for display.
    pub fn subject_name(&self) -> &str {
        self.subject.first().map_or("", |s| s.name.as_str())
    }

    /// Go `Digest`: the first subject's digest as "sha256:<hex>".
    pub fn digest(&self) -> String {
        self.subject
            .first()
            .and_then(|s| s.digest.get(DIGEST_ALGORITHM))
            .map_or(String::new(), |d| format!("{DIGEST_ALGORITHM}:{d}"))
    }
}

impl fmt::Display for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = self.subject_name().to_string();
        let digest = self.digest();
        if !digest.is_empty() {
            out += &format!(" {digest}");
        }
        if !self.predicate_understood {
            return write!(
                f,
                "{out} (predicate {} not understood)",
                self.predicate_type
            );
        }
        if !self.predicate.created.is_empty() {
            out += &format!(" created {}", self.predicate.created);
        }
        f.write_str(&out)
    }
}

/// Go `ParseStatement`: decodes the exact bytes the signature covered.
pub fn parse_statement(raw: &[u8]) -> Result<Statement> {
    let wire: StatementWireIn = serde_json::from_slice(raw)
        .map_err(|e| Error::with_detail(ErrorKind::MalformedAttestation, e))?;
    if wire.type_ != STATEMENT_TYPE {
        return Err(Error::with_detail(
            ErrorKind::UnknownStatementType,
            format!("got {:?}, want {STATEMENT_TYPE:?}", wire.type_),
        ));
    }
    let subject = wire.subject.unwrap_or_default();
    if subject.is_empty() {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            "statement has no subject",
        ));
    }
    for s in &subject {
        validate_subject(s)?;
    }
    let predicate_raw = wire.predicate.map(|p| p.get().to_string());
    let (predicate, predicate_understood) = if wire.predicate_type == PREDICATE_TYPE_PUBLICATION {
        parse_predicate(predicate_raw.as_deref())
    } else {
        (Predicate::default(), false)
    };
    Ok(Statement {
        type_: wire.type_,
        subject,
        predicate_type: wire.predicate_type,
        predicate,
        predicate_raw,
        predicate_understood,
    })
}

/// Go `Subject.validate`.
fn validate_subject(s: &Subject) -> Result<()> {
    if s.name.is_empty() {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            "subject has no name",
        ));
    }
    let Some(digest) = s.digest.get(DIGEST_ALGORITHM) else {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            format!("subject {} has no {DIGEST_ALGORITHM} digest", s.name),
        ));
    };
    if !hex::decode(digest).is_ok_and(|d| d.len() == 32) {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            format!(
                "subject {} has a malformed {DIGEST_ALGORITHM} digest {digest:?}",
                s.name
            ),
        ));
    }
    Ok(())
}

/// Go `parsePredicate`: known fields read leniently, everything else opaque.
fn parse_predicate(raw: Option<&str>) -> (Predicate, bool) {
    let Some(raw) = raw else {
        return (Predicate::default(), false);
    };
    let Ok(Some(fields)) = serde_json::from_str::<Option<HashMap<String, Box<RawValue>>>>(raw)
    else {
        return (Predicate::default(), false);
    };
    let mut p = Predicate::default();
    for (field, value) in fields {
        let target = match field.as_str() {
            "registry" => Some(&mut p.registry),
            "repository" => Some(&mut p.repository),
            "tag" => Some(&mut p.tag),
            "created" => Some(&mut p.created),
            _ => None,
        };
        if let Some(target) = target {
            if let Ok(s) = serde_json::from_str::<String>(value.get()) {
                *target = s;
                continue;
            }
        }
        p.unknown.insert(field, value.get().to_string());
    }
    (p, true)
}

/// Go `ParseEnvelope`: nothing in it is authenticated yet.
pub fn parse_envelope(raw: &[u8]) -> Result<Envelope> {
    let env: Envelope = serde_json::from_slice(raw)
        .map_err(|e| Error::with_detail(ErrorKind::MalformedAttestation, e))?;
    if env.payload_type != PAYLOAD_TYPE {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            format!(
                "payloadType is {:?}, want {PAYLOAD_TYPE:?}",
                env.payload_type
            ),
        ));
    }
    if env.signatures.is_empty() {
        return Err(Error::with_detail(
            ErrorKind::MalformedAttestation,
            "envelope carries no signature",
        ));
    }
    Ok(env)
}

/// Go `decodeBase64`: standard or URL-safe, padded or not.
pub(super) fn decode_base64(s: &str) -> std::result::Result<Vec<u8>, String> {
    [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
        .iter()
        .find_map(|e| e.decode(s).ok())
        .ok_or_else(|| "not valid base64".to_string())
}

/// Go `fullyQualified`, mirroring `remote::fully_qualified_reference`.
pub(super) fn fully_qualified(reference: &str) -> Result<String> {
    parse_reference(reference)
        .map(|r| r.name())
        .map_err(|e| Error::other(format!("parsing reference {reference}: {e}")))
}

impl Key {
    /// Go `SignStatement`: a DSSE envelope over `stmt`.
    pub fn sign_statement(&self, stmt: &Statement) -> Result<Envelope> {
        let body = stmt.marshal()?;
        let sig = self.sign(&body)?;
        Ok(Envelope {
            payload: STANDARD.encode(&body),
            payload_type: PAYLOAD_TYPE.into(),
            signatures: vec![Signature {
                key_id: self.fingerprint(),
                sig: STANDARD.encode(sig),
            }],
        })
    }

    /// Go `VerifyEnvelope`: returns the exact payload bytes the signature
    /// covered. Every signature is tried; `keyid` never selects one.
    pub fn verify_envelope(&self, env: &Envelope) -> Result<Vec<u8>> {
        if !self.can_verify() {
            return Err(Error::described(ErrorKind::CannotVerify, &self.describe()));
        }
        let body = decode_base64(&env.payload).map_err(|e| {
            Error::with_detail(
                ErrorKind::MalformedAttestation,
                format!("malformed payload: {e}"),
            )
        })?;
        for signature in &env.signatures {
            let Ok(sig) = decode_base64(&signature.sig) else {
                continue;
            };
            if self.verify(&body, &sig).is_ok() {
                return Ok(body);
            }
        }
        Err(Error::new(ErrorKind::InvalidSignature))
    }
}
