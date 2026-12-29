//! Port of `pkg/protect/annotations.go`: recording and verifying protection
//! in OCI manifest annotations.

use std::collections::HashMap;
use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use subtle::ConstantTimeEq;

use super::attestation::{fully_qualified, parse_envelope, parse_statement, Statement};
use super::{Error, ErrorKind, Key, Result};

/// Go `AnnotationAttestation`: base64 DSSE envelope, stored in clear.
pub const ANNOTATION_ATTESTATION: &str = "io.docker.agent.attestation";
/// Go `AnnotationPredicateType`: an unsigned hint, never trusted.
pub const ANNOTATION_PREDICATE_TYPE: &str = "in-toto.io/predicate-type";
/// Go `AnnotationSignatureAlgorithm`.
pub const ANNOTATION_SIGNATURE_ALGORITHM: &str = "io.docker.agent.signature.algorithm";
/// Go `AnnotationEncrypted`: base64 authenticated-encrypted YAML copy.
pub const ANNOTATION_ENCRYPTED: &str = "io.docker.agent.encrypted";
/// Go `AnnotationEncryptedAlgorithm`.
pub const ANNOTATION_ENCRYPTED_ALGORITHM: &str = "io.docker.agent.encrypted.algorithm";
/// Go `EnvelopeMediaType`.
pub const ENVELOPE_MEDIA_TYPE: &str = "application/vnd.dsse.envelope.v1+json";

/// Go `Mode`: what the publisher records in the annotations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Go `ModeSign`: a signature (asymmetric key) or MAC (secret).
    Sign,
    /// Go `ModeEncrypt`: an encrypted copy (plus a signature for
    /// asymmetric keys).
    Encrypt,
    /// Any other Go `Mode("...")` value; always refused.
    Unknown(String),
}

impl Mode {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Sign => "sign",
            Self::Encrypt => "encrypt",
            Self::Unknown(s) => s,
        }
    }
}

impl From<&str> for Mode {
    fn from(s: &str) -> Self {
        match s {
            "sign" => Self::Sign,
            "encrypt" => Self::Encrypt,
            other => Self::Unknown(other.to_string()),
        }
    }
}

/// Go `Verification`: what [`Key::verify_annotations`] actually checked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Verification {
    pub signature_algorithm: String,
    /// Empty for a public key, which can only check the copy's label.
    pub encrypted_algorithm: String,
    /// The authenticated statement; set whenever `signature_algorithm` is.
    pub statement: Statement,
}

impl Verification {
    /// Go `SignatureAlgorithmSummary`.
    pub fn signature_algorithm_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.signature_algorithm.is_empty() {
            parts.push(format!("signature ({})", self.signature_algorithm));
        }
        if !self.encrypted_algorithm.is_empty() {
            parts.push(format!("encrypted copy ({})", self.encrypted_algorithm));
        }
        parts.join(" and ")
    }

    /// Go `CheckSubject`: detects a signed artifact copied elsewhere. A no-op
    /// without an attestation or for an unparseable reference.
    pub fn check_subject(&self, reference: &str) -> Result<()> {
        if self.statement.subject_name().is_empty() {
            return Ok(());
        }
        let Ok(normalized) = fully_qualified(reference) else {
            return Ok(());
        };
        if !self.statement.names(&normalized) {
            return Err(Error::with_detail(
                ErrorKind::SubjectMismatch,
                format!(
                    "signed as {} but read from {normalized}",
                    self.statement.subject_name()
                ),
            ));
        }
        Ok(())
    }
}

impl fmt::Display for Verification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = self.signature_algorithm_summary();
        if !self.statement.subject_name().is_empty() {
            out += &format!(" for {}", self.statement);
        }
        f.write_str(&out)
    }
}

/// Go `IsProtected`.
pub fn is_protected(annotations: &HashMap<String, String>) -> bool {
    non_empty(annotations, ANNOTATION_ATTESTATION) || non_empty(annotations, ANNOTATION_ENCRYPTED)
}

fn non_empty(annotations: &HashMap<String, String>, key: &str) -> bool {
    annotations.get(key).is_some_and(|v| !v.is_empty())
}

fn get<'a>(annotations: &'a HashMap<String, String>, key: &str) -> &'a str {
    annotations.get(key).map_or("", String::as_str)
}

impl Key {
    /// Go `Supports`: whether the key can publish in `mode`.
    pub fn supports(&self, mode: &Mode) -> Result<()> {
        match mode {
            Mode::Sign if !self.can_sign() => {
                Err(Error::described(ErrorKind::CannotSign, &self.describe()))
            }
            Mode::Encrypt if !self.can_encrypt() => {
                Err(Error::described(ErrorKind::CannotEncrypt, &self.describe()))
            }
            Mode::Encrypt if !self.symmetric() && !self.can_sign() => Err(Error::described(
                ErrorKind::EncryptNeedsPriv,
                &self.describe(),
            )),
            Mode::Unknown(m) => Err(Error::other(format!("unknown protection mode {m:?}"))),
            _ => Ok(()),
        }
    }

    /// Go `Protect`: records the protection for `data` according to `mode`.
    pub fn protect(
        &self,
        annotations: &mut HashMap<String, String>,
        data: &[u8],
        stmt: &Statement,
        mode: Mode,
    ) -> Result<()> {
        self.supports(&mode)?;
        if !stmt.describes(data) {
            return Err(Error::with_detail(
                ErrorKind::StatementMismatch,
                "no subject digest matches the agent YAML",
            ));
        }
        if mode == Mode::Sign || !self.symmetric() {
            self.sign_annotations(annotations, stmt)?;
        }
        if mode == Mode::Encrypt {
            let blob = self.encrypt(data)?;
            annotations.insert(ANNOTATION_ENCRYPTED.into(), STANDARD.encode(blob));
            annotations.insert(
                ANNOTATION_ENCRYPTED_ALGORITHM.into(),
                self.encrypt_algorithm(),
            );
        }
        Ok(())
    }

    /// Go `sign`: records a DSSE envelope over the statement.
    fn sign_annotations(
        &self,
        annotations: &mut HashMap<String, String>,
        stmt: &Statement,
    ) -> Result<()> {
        let env = self.sign_statement(stmt)?;
        let raw = serde_json::to_vec(&env)
            .map_err(|e| Error::other(format!("marshaling attestation: {e}")))?;
        annotations.insert(ANNOTATION_ATTESTATION.into(), STANDARD.encode(raw));
        annotations.insert(
            ANNOTATION_PREDICATE_TYPE.into(),
            stmt.predicate_type.clone(),
        );
        annotations.insert(
            ANNOTATION_SIGNATURE_ALGORITHM.into(),
            self.sign_algorithm().into(),
        );
        Ok(())
    }

    /// Go `VerifyAnnotations`: checks that `data` is what a holder of this
    /// key published and reports what was checked.
    pub fn verify_annotations(
        &self,
        annotations: &HashMap<String, String>,
        data: &[u8],
    ) -> Result<Verification> {
        let mut v = Verification::default();
        let signed = non_empty(annotations, ANNOTATION_ATTESTATION);
        let encrypted = non_empty(annotations, ANNOTATION_ENCRYPTED);
        if !signed && !encrypted {
            return Err(Error::new(ErrorKind::NotProtected));
        }
        if !signed && !self.symmetric() {
            return Err(Error::new(ErrorKind::NotSigned));
        }
        if signed {
            v.statement = self.verify_attestation(annotations, data)?;
            v.signature_algorithm = self.sign_algorithm().into();
        }
        if encrypted {
            self.check_encrypted_algorithm(annotations)?;
            if !self.can_decrypt() {
                return Ok(v);
            }
            let plain = self.recover(annotations)?;
            if !bool::from(plain.ct_eq(data)) {
                return Err(Error::new(ErrorKind::Tampered));
            }
            v.encrypted_algorithm = self.encrypt_algorithm();
        }
        Ok(v)
    }

    /// Go `verifyAttestation`: verify first, then parse the exact bytes the
    /// signature covered, then bind them to `data`.
    fn verify_attestation(
        &self,
        annotations: &HashMap<String, String>,
        data: &[u8],
    ) -> Result<Statement> {
        if !self.can_verify() {
            return Err(Error::described(ErrorKind::CannotVerify, &self.describe()));
        }
        let alg = get(annotations, ANNOTATION_SIGNATURE_ALGORITHM);
        if alg != self.sign_algorithm() {
            return Err(Error::with_detail(
                ErrorKind::AlgorithmMismatch,
                format!(
                    "artifact signed with {alg:?} but key supports {:?}",
                    self.sign_algorithm()
                ),
            ));
        }
        let raw = STANDARD
            .decode(get(annotations, ANNOTATION_ATTESTATION))
            .map_err(|e| Error::with_detail(ErrorKind::MalformedAttestation, e))?;
        let env = parse_envelope(&raw)?;
        let body = self.verify_envelope(&env)?;
        let stmt = parse_statement(&body)?;
        if !stmt.describes(data) {
            return Err(Error::with_detail(
                ErrorKind::StatementMismatch,
                format!(
                    "attested digest is {} but the agent YAML is sha256:{}",
                    stmt.digest(),
                    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(data))
                ),
            ));
        }
        Ok(stmt)
    }

    fn check_encrypted_algorithm(&self, annotations: &HashMap<String, String>) -> Result<()> {
        let alg = get(annotations, ANNOTATION_ENCRYPTED_ALGORITHM);
        if !self.can_encrypt() {
            return Err(Error::with_detail(
                ErrorKind::AlgorithmMismatch,
                format!(
                    "artifact carries an encrypted copy ({alg:?}) but {} cannot have produced one",
                    self.describe()
                ),
            ));
        }
        if alg != self.encrypt_algorithm() {
            return Err(Error::with_detail(
                ErrorKind::AlgorithmMismatch,
                format!(
                    "artifact encrypted with {alg:?} but key supports {:?}",
                    self.encrypt_algorithm()
                ),
            ));
        }
        Ok(())
    }

    /// Go `Recover`: decrypts the encrypted copy from the annotations alone.
    /// Does not check the signature; use [`Key::verify_annotations`].
    pub fn recover(&self, annotations: &HashMap<String, String>) -> Result<Vec<u8>> {
        let encoded = get(annotations, ANNOTATION_ENCRYPTED);
        if encoded.is_empty() {
            return Err(Error::new(ErrorKind::NotEncrypted));
        }
        if !self.can_decrypt() {
            return Err(Error::described(ErrorKind::CannotDecrypt, &self.describe()));
        }
        self.check_encrypted_algorithm(annotations)?;
        let blob = STANDARD.decode(encoded).map_err(|e| {
            Error::with_detail(
                ErrorKind::Decryption,
                format!("malformed encrypted annotation: {e}"),
            )
        })?;
        self.decrypt(&blob)
    }
}
