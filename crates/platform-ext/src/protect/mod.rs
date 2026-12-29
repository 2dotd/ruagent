//! Port of `pkg/protect`: signs or encrypts agent YAML shipped in OCI
//! artifacts and verifies it on the way back.
//!
//! A key is either a symmetric secret or an asymmetric key (private, or
//! public-only). The kind is detected from the file contents: PEM-encoded
//! (RFC 7468) or OpenSSH keys are asymmetric; anything else is a raw secret.
//!
//! The YAML always stays in clear in the artifact layer. Depending on the
//! [`Mode`] chosen by the publisher, the manifest annotations carry a DSSE
//! envelope over an in-toto Statement v1 (MAC or digital signature) and
//! optionally an authenticated encrypted copy of the whole YAML. See the Go
//! package documentation for the full security model; this port keeps it
//! unchanged.
//!
//! Deviations (Rust crypto stack instead of Go's stdlib):
//! - ECDSA curves are P-256/P-384/P-521 (Go's `x509` also parses P-224, which
//!   Go's `ecdh` cannot encrypt to either).
//! - ECDSA hashes are left-padded to the field size before signing so P-521
//!   accepts a SHA-256 prehash (RustCrypto refuses prehashes shorter than half
//!   the field); the resulting integer is the one Go's `hashToInt` uses.
//! - Statement JSON is produced by serde_json, which does not escape `<`, `>`
//!   and `&` the way Go's `encoding/json` does. Verification always parses
//!   the exact signed bytes, so this only changes the bytes, not validity.
//! - `sk-*` (FIDO) OpenSSH public keys are refused as unsupported.

mod annotations;
mod attestation;
mod encrypt;
mod key;
mod pem;
mod sign;

#[cfg(test)]
mod attestation_tests;
#[cfg(test)]
mod tests;

pub use annotations::*;
pub use attestation::*;
pub use encrypt::*;
pub use key::*;
pub use sign::*;

use std::fmt;

/// Go's sentinel errors. Tests and callers match on the kind the way Go
/// callers use `errors.Is`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    SecretTooShort,
    InvalidSignature,
    CannotSign,
    CannotVerify,
    CannotEncrypt,
    CannotDecrypt,
    Decryption,
    MalformedAttestation,
    UnknownStatementType,
    StatementMismatch,
    SubjectMismatch,
    NotProtected,
    NotEncrypted,
    NotSigned,
    Tampered,
    AlgorithmMismatch,
    EncryptNeedsPriv,
    /// No sentinel: a plain `fmt.Errorf`/`errors.New` in Go.
    Other,
}

impl ErrorKind {
    /// The sentinel's Go message.
    pub fn message(self) -> String {
        match self {
            Self::SecretTooShort => format!(
                "symmetric secret must be at least {MIN_SECRET_LEN} bytes (generate one with `openssl rand -hex 32`)"
            ),
            Self::InvalidSignature => "signature verification failed".into(),
            Self::CannotSign => "key cannot sign: a private key or secret is required".into(),
            Self::CannotVerify => "key cannot verify signatures".into(),
            Self::CannotEncrypt => "key cannot encrypt".into(),
            Self::CannotDecrypt => {
                "key cannot decrypt: a private key or secret is required".into()
            }
            Self::Decryption => "decryption failed".into(),
            Self::MalformedAttestation => "malformed attestation annotation".into(),
            Self::UnknownStatementType => "unsupported in-toto statement type".into(),
            Self::StatementMismatch => "attestation does not describe this artifact".into(),
            Self::SubjectMismatch => {
                "attested subject does not match the reference being read".into()
            }
            Self::NotProtected => "artifact is neither signed nor encrypted".into(),
            Self::NotEncrypted => "artifact has no encrypted copy".into(),
            Self::NotSigned => "artifact is not signed: an encrypted copy alone does not prove who published it when the key is asymmetric".into(),
            Self::Tampered => "encrypted copy does not match the artifact content".into(),
            Self::AlgorithmMismatch => "algorithm mismatch".into(),
            Self::EncryptNeedsPriv => "encrypt mode with an asymmetric key requires the private key, so the artifact can also be signed".into(),
            Self::Other => String::new(),
        }
    }
}

/// A `protect` error: a sentinel kind plus the full (wrapped) message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

impl Error {
    /// The bare sentinel (Go `return ErrX`).
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            message: kind.message(),
        }
    }

    /// Go `fmt.Errorf("%w: <detail>", ErrX, ...)`.
    pub fn with_detail(kind: ErrorKind, detail: impl fmt::Display) -> Self {
        Self {
            kind,
            message: format!("{}: {detail}", kind.message()),
        }
    }

    /// Go `fmt.Errorf("%w (<describe>)", ErrX, ...)`.
    pub(crate) fn described(kind: ErrorKind, describe: &str) -> Self {
        Self {
            kind,
            message: format!("{} ({describe})", kind.message()),
        }
    }

    /// An error with no sentinel.
    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Other,
            message: message.into(),
        }
    }

    /// Prefixes the message, keeping the kind (Go `fmt.Errorf("ctx: %w", err)`).
    pub(crate) fn context(self, prefix: impl fmt::Display) -> Self {
        Self {
            kind: self.kind,
            message: format!("{prefix}: {}", self.message),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Go `errors.Is(err, ErrX)`.
    pub fn is(&self, kind: ErrorKind) -> bool {
        self.kind == kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
