//! Port of `pkg/protect/key.go`: key parsing and identity.

use ed25519_dalek::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::traits::PublicKeyParts;
use sha2::{Digest, Sha256};
use ssh_key::private::KeypairData;
use ssh_key::public::{EcdsaPublicKey, KeyData};

use super::pem;
use super::{Error, ErrorKind, Result};

/// Go `MinSecretLen`: the clear YAML plus its MAC/ciphertext is an offline
/// oracle for guessing the secret, and HKDF adds no entropy.
pub const MIN_SECRET_LEN: usize = 16;

/// Go `MinRSABits`.
pub const MIN_RSA_BITS: usize = 2048;

/// Go `FilePrefix`: a literal prefix, not a URL scheme.
pub const FILE_PREFIX: &str = "file://";

const PEM_MARKER: &str = "-----BEGIN";
const OPENSSH_KEY_TYPES: [&str; 4] = ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-"];

#[derive(Clone)]
pub(super) enum EcPriv {
    P256(p256::SecretKey),
    P384(p384::SecretKey),
    P521(p521::SecretKey),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum EcPub {
    P256(p256::PublicKey),
    P384(p384::PublicKey),
    P521(p521::PublicKey),
}

impl EcPriv {
    pub(super) fn public(&self) -> EcPub {
        match self {
            Self::P256(k) => EcPub::P256(k.public_key()),
            Self::P384(k) => EcPub::P384(k.public_key()),
            Self::P521(k) => EcPub::P521(k.public_key()),
        }
    }
}

impl EcPub {
    /// Go `elliptic.Curve.Params().Name`.
    pub(super) fn curve_name(&self) -> &'static str {
        match self {
            Self::P256(_) => "P-256",
            Self::P384(_) => "P-384",
            Self::P521(_) => "P-521",
        }
    }
}

#[derive(Clone)]
pub(super) enum Priv {
    Rsa(Box<rsa::RsaPrivateKey>),
    Ec(EcPriv),
    Ed(ed25519_dalek::SigningKey),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Pub {
    Rsa(Box<rsa::RsaPublicKey>),
    Ec(EcPub),
    Ed(ed25519_dalek::VerifyingKey),
}

/// Go `Key`: a symmetric secret or an asymmetric key (private, or
/// public-only). Exactly one of `secret` / `public` is set.
#[derive(Clone)]
pub struct Key {
    pub(super) secret: Option<Vec<u8>>,
    pub(super) private: Option<Priv>,
    pub(super) public: Option<Pub>,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print key material.
        write!(f, "Key({})", self.describe())
    }
}

/// Go `ResolveKey`: a value prefixed with [`FILE_PREFIX`] names a key file
/// (a leading `~` is expanded), anything else is the key material itself.
pub fn resolve_key(value: &str) -> Result<Key> {
    if let Some(path) = value.strip_prefix(FILE_PREFIX) {
        let expanded = ruagent_support::path::expand_home_dir(path)
            .map_err(|e| Error::other(format!("resolving key file {path}: {e}")))?;
        return load_key(&expanded);
    }
    parse_key(value.as_bytes())
}

/// Go `LoadKey`: reads and parses a key file.
pub fn load_key(path: impl AsRef<std::path::Path>) -> Result<Key> {
    let path = path.as_ref();
    let data = std::fs::read(path).map_err(|e| Error::other(format!("reading key file: {e}")))?;
    parse_key(&data).map_err(|e| e.context(format!("parsing key file {}", path.display())))
}

/// Go `ParseKey`: detects the key kind from its encoding. Anything that is
/// neither PEM nor an authorized_keys line is a raw secret, unless it
/// contains a PEM boundary or an OpenSSH key-type token (fail closed: a
/// broken public key must never become an HMAC key made of public material).
pub fn parse_key(data: &[u8]) -> Result<Key> {
    if let Some(block) = pem::decode(data) {
        return parse_pem(&block, data);
    }
    let ssh_err = match parse_authorized_key(data) {
        Ok(public) => return from_public(public),
        Err(e) => e,
    };
    if contains(data, PEM_MARKER.as_bytes()) {
        return Err(Error::other(format!(
            "malformed PEM key (a raw secret must not contain {PEM_MARKER:?})"
        )));
    }
    if has_openssh_key_type(data) {
        return Err(Error::other(format!(
            "malformed OpenSSH public key: {ssh_err} (a raw secret must not contain an OpenSSH key type such as \"ssh-\")"
        )));
    }
    let secret = data.trim_ascii().to_vec();
    if secret.len() < MIN_SECRET_LEN {
        return Err(Error::new(ErrorKind::SecretTooShort));
    }
    Ok(Key {
        secret: Some(secret),
        private: None,
        public: None,
    })
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Go `hasOpenSSHKeyType`: a plain substring match, like the PEM check.
fn has_openssh_key_type(data: &[u8]) -> bool {
    OPENSSH_KEY_TYPES
        .iter()
        .any(|t| contains(data, t.as_bytes()))
}

/// Go `ssh.ParseAuthorizedKey` + `CryptoPublicKey`: the first line that
/// parses as a key, with or without leading options.
fn parse_authorized_key(data: &[u8]) -> std::result::Result<Pub, String> {
    let text = std::str::from_utf8(data).map_err(|_| "ssh: no key found".to_string())?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let key = ssh_key::PublicKey::from_openssh(line)
            .or_else(|_| ssh_key::PublicKey::from_openssh(skip_options(line)));
        if let Ok(key) = key {
            return from_ssh_public(key.key_data());
        }
    }
    Err("ssh: no key found".into())
}

/// Go `ParseAuthorizedKey`'s options scan: the options end at the first
/// space or tab outside double quotes (a backslash escapes the next byte).
fn skip_options(line: &str) -> &str {
    let (mut in_quote, mut escaped) = (false, false);
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' => in_quote = !in_quote,
            ' ' | '\t' if !in_quote => return line[i..].trim_start(),
            _ => {}
        }
    }
    ""
}

fn from_ssh_public(data: &KeyData) -> std::result::Result<Pub, String> {
    let bad = |e: &dyn std::fmt::Display| format!("ssh: {e}");
    match data {
        KeyData::Ed25519(k) => ed25519_dalek::VerifyingKey::try_from(k)
            .map(Pub::Ed)
            .map_err(|e| bad(&e)),
        KeyData::Ecdsa(k) => {
            let point = k.as_sec1_bytes();
            let ec = match k {
                EcdsaPublicKey::NistP256(_) => {
                    p256::PublicKey::from_sec1_bytes(point).map(EcPub::P256)
                }
                EcdsaPublicKey::NistP384(_) => {
                    p384::PublicKey::from_sec1_bytes(point).map(EcPub::P384)
                }
                EcdsaPublicKey::NistP521(_) => {
                    p521::PublicKey::from_sec1_bytes(point).map(EcPub::P521)
                }
            };
            ec.map(Pub::Ec).map_err(|e| bad(&e))
        }
        KeyData::Rsa(k) => rsa::RsaPublicKey::try_from(k)
            .map(|k| Pub::Rsa(Box::new(k)))
            .map_err(|e| bad(&e)),
        other => Err(format!(
            "unsupported ssh public key type {}",
            other.algorithm()
        )),
    }
}

fn parse_pem(block: &pem::Block, data: &[u8]) -> Result<Key> {
    let passphrase = || Error::other("passphrase-protected keys are not supported");
    let typ = block.typ.as_str();
    if typ.contains("ENCRYPTED") {
        return Err(passphrase());
    }
    if typ.ends_with("PRIVATE KEY") {
        // Legacy PEM encryption (RFC 1421), which Go's ssh reports as a
        // missing passphrase.
        if block
            .headers
            .iter()
            .any(|(k, v)| k == "Proc-Type" && v.contains("ENCRYPTED"))
        {
            return Err(passphrase());
        }
        let private = parse_private(typ, &block.bytes, data).map_err(|e| match e {
            PrivErr::Passphrase => passphrase(),
            PrivErr::Unsupported(what) => unsupported_key_type(&what),
            PrivErr::Parse(msg) => Error::other(format!("parsing private key: {msg}")),
        })?;
        return from_private(private);
    }
    match typ {
        "PUBLIC KEY" => {
            let public = parse_pkix(&block.bytes)
                .map_err(|e| Error::other(format!("parsing public key: {e}")))?;
            from_public(public)
        }
        "RSA PUBLIC KEY" => {
            let public = rsa::RsaPublicKey::from_pkcs1_der(&block.bytes)
                .map_err(|e| Error::other(format!("parsing RSA public key: {e}")))?;
            from_public(Pub::Rsa(Box::new(public)))
        }
        _ => Err(Error::other(format!("unsupported PEM block type {typ:?}"))),
    }
}

enum PrivErr {
    Passphrase,
    Unsupported(String),
    Parse(String),
}

/// Go `ssh.ParseRawPrivateKey`: PKCS#1, SEC1, PKCS#8 and OpenSSH.
fn parse_private(typ: &str, der: &[u8], data: &[u8]) -> std::result::Result<Priv, PrivErr> {
    let parse = |e: &dyn std::fmt::Display| PrivErr::Parse(e.to_string());
    match typ {
        "RSA PRIVATE KEY" => rsa::RsaPrivateKey::from_pkcs1_der(der)
            .map(|k| Priv::Rsa(Box::new(k)))
            .map_err(|e| parse(&e)),
        "EC PRIVATE KEY" => p256::SecretKey::from_sec1_der(der)
            .map(EcPriv::P256)
            .or_else(|_| p384::SecretKey::from_sec1_der(der).map(EcPriv::P384))
            .or_else(|_| p521::SecretKey::from_sec1_der(der).map(EcPriv::P521))
            .map(Priv::Ec)
            .map_err(|e| parse(&e)),
        "PRIVATE KEY" => parse_pkcs8(der),
        "OPENSSH PRIVATE KEY" => {
            let text = std::str::from_utf8(data).map_err(|e| parse(&e))?;
            let key = ssh_key::PrivateKey::from_openssh(text.trim_start_matches('\u{feff}'))
                .map_err(|e| parse(&e))?;
            if key.is_encrypted() {
                return Err(PrivErr::Passphrase);
            }
            from_ssh_private(key.key_data())
        }
        other => Err(PrivErr::Parse(format!(
            "ssh: unsupported key type {other:?}"
        ))),
    }
}

const OID_X25519: &str = "1.3.101.110";
const OID_X448: &str = "1.3.101.111";

fn parse_pkcs8(der: &[u8]) -> std::result::Result<Priv, PrivErr> {
    if let Ok(k) = rsa::RsaPrivateKey::from_pkcs8_der(der) {
        return Ok(Priv::Rsa(Box::new(k)));
    }
    if let Ok(k) = p256::SecretKey::from_pkcs8_der(der) {
        return Ok(Priv::Ec(EcPriv::P256(k)));
    }
    if let Ok(k) = p384::SecretKey::from_pkcs8_der(der) {
        return Ok(Priv::Ec(EcPriv::P384(k)));
    }
    if let Ok(k) = p521::SecretKey::from_pkcs8_der(der) {
        return Ok(Priv::Ec(EcPriv::P521(k)));
    }
    match ed25519_dalek::SigningKey::from_pkcs8_der(der) {
        Ok(k) => Ok(Priv::Ed(k)),
        Err(e) => match ed25519_dalek::pkcs8::PrivateKeyInfo::try_from(der) {
            Ok(info) => {
                let oid = info.algorithm.oid.to_string();
                if oid == OID_X25519 || oid == OID_X448 {
                    Err(PrivErr::Unsupported(format!("X25519/X448 ({oid})")))
                } else {
                    Err(PrivErr::Parse(format!(
                        "x509: PKCS#8 wrapping contained private key with unknown algorithm: {oid}"
                    )))
                }
            }
            Err(_) => Err(PrivErr::Parse(e.to_string())),
        },
    }
}

fn from_ssh_private(data: &KeypairData) -> std::result::Result<Priv, PrivErr> {
    let parse = |e: &dyn std::fmt::Display| PrivErr::Parse(e.to_string());
    match data {
        KeypairData::Ed25519(k) => ed25519_dalek::SigningKey::try_from(k)
            .map(Priv::Ed)
            .map_err(|e| parse(&e)),
        KeypairData::Ecdsa(k) => {
            let secret = k.private_key_bytes();
            let ec = match k {
                ssh_key::private::EcdsaKeypair::NistP256 { .. } => {
                    p256::SecretKey::from_slice(secret).map(EcPriv::P256)
                }
                ssh_key::private::EcdsaKeypair::NistP384 { .. } => {
                    p384::SecretKey::from_slice(secret).map(EcPriv::P384)
                }
                ssh_key::private::EcdsaKeypair::NistP521 { .. } => {
                    p521::SecretKey::from_slice(secret).map(EcPriv::P521)
                }
            };
            ec.map(Priv::Ec).map_err(|e| parse(&e))
        }
        KeypairData::Rsa(k) => rsa::RsaPrivateKey::try_from(k)
            .map(|k| Priv::Rsa(Box::new(k)))
            .map_err(|e| parse(&e)),
        other => Err(PrivErr::Parse(format!(
            "ssh: unsupported key type {:?}",
            other.algorithm().map(|a| a.to_string()).unwrap_or_default()
        ))),
    }
}

/// Go `x509.ParsePKIXPublicKey`.
fn parse_pkix(der: &[u8]) -> std::result::Result<Pub, String> {
    if let Ok(k) = rsa::RsaPublicKey::from_public_key_der(der) {
        return Ok(Pub::Rsa(Box::new(k)));
    }
    if let Ok(k) = p256::PublicKey::from_public_key_der(der) {
        return Ok(Pub::Ec(EcPub::P256(k)));
    }
    if let Ok(k) = p384::PublicKey::from_public_key_der(der) {
        return Ok(Pub::Ec(EcPub::P384(k)));
    }
    if let Ok(k) = p521::PublicKey::from_public_key_der(der) {
        return Ok(Pub::Ec(EcPub::P521(k)));
    }
    ed25519_dalek::VerifyingKey::from_public_key_der(der)
        .map(Pub::Ed)
        .map_err(|e| e.to_string())
}

fn from_private(private: Priv) -> Result<Key> {
    let public = match &private {
        Priv::Rsa(k) => {
            let public = k.to_public_key();
            check_rsa(&public)?;
            Pub::Rsa(Box::new(public))
        }
        Priv::Ec(k) => Pub::Ec(k.public()),
        Priv::Ed(k) => Pub::Ed(k.verifying_key()),
    };
    Ok(Key {
        secret: None,
        private: Some(private),
        public: Some(public),
    })
}

fn from_public(public: Pub) -> Result<Key> {
    if let Pub::Rsa(k) = &public {
        check_rsa(k)?;
    }
    Ok(Key {
        secret: None,
        private: None,
        public: Some(public),
    })
}

fn rsa_bits(k: &rsa::RsaPublicKey) -> usize {
    k.n().bits()
}

fn check_rsa(public: &rsa::RsaPublicKey) -> Result<()> {
    let bits = rsa_bits(public);
    if bits < MIN_RSA_BITS {
        return Err(Error::other(format!(
            "RSA-{bits} key is too small: at least {MIN_RSA_BITS} bits required"
        )));
    }
    Ok(())
}

fn unsupported_key_type(what: &str) -> Error {
    Error::other(format!(
        "unsupported key type {what}: use an Ed25519, ECDSA or RSA key"
    ))
}

impl Key {
    /// Go `Symmetric`: the key is a raw secret.
    pub fn symmetric(&self) -> bool {
        self.secret.is_some()
    }

    /// Go `Private`: the key holds private material (a secret or a private
    /// key), as opposed to a public-only key.
    pub fn private(&self) -> bool {
        self.symmetric() || self.private.is_some()
    }

    /// Go `Fingerprint`: hex SHA-256 of the secret, or of the PKIX-encoded
    /// public key. Both halves of a pair share a fingerprint.
    pub fn fingerprint(&self) -> String {
        let material = match (&self.secret, &self.public) {
            (Some(secret), _) => secret.clone(),
            (None, Some(public)) => pkix_der(public),
            (None, None) => Vec::new(),
        };
        hex::encode(Sha256::digest(material))
    }

    /// Go `Identity`: fingerprint plus role, so the two halves of a pair
    /// (which verify differently) are told apart.
    pub fn identity(&self) -> String {
        let role = if self.private() { "private" } else { "public" };
        format!("{}/{role}", self.fingerprint())
    }

    /// Go `Describe`.
    pub fn describe(&self) -> String {
        if self.symmetric() {
            return "symmetric secret".into();
        }
        let half = if self.private.is_some() {
            "private"
        } else {
            "public"
        };
        match &self.public {
            Some(Pub::Rsa(k)) => format!("RSA-{} {half} key", rsa_bits(k)),
            Some(Pub::Ec(k)) => format!("ECDSA {} {half} key", k.curve_name()),
            Some(Pub::Ed(_)) => format!("Ed25519 {half} key"),
            None => "unknown key".into(),
        }
    }
}

/// Go `x509.MarshalPKIXPublicKey` (only fails for unsupported types, which
/// cannot be constructed here).
fn pkix_der(public: &Pub) -> Vec<u8> {
    let doc = match public {
        Pub::Rsa(k) => k.to_public_key_der(),
        Pub::Ec(EcPub::P256(k)) => k.to_public_key_der(),
        Pub::Ec(EcPub::P384(k)) => k.to_public_key_der(),
        Pub::Ec(EcPub::P521(k)) => k.to_public_key_der(),
        Pub::Ed(k) => k.to_public_key_der(),
    };
    doc.map(|d| d.as_bytes().to_vec()).unwrap_or_default()
}
