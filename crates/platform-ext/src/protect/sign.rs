//! Port of `pkg/protect/sign.go`: DSSE PAE signatures (or MACs).

use ed25519_dalek::{Signer as _, Verifier as _};
use hmac::{Hmac, Mac};
use p256::ecdsa::signature::hazmat::{PrehashVerifier, RandomizedPrehashSigner};
use rand_core::OsRng;
use rsa::Pss;
use sha2::{Digest, Sha256};

use super::key::{EcPriv, EcPub, Priv, Pub};
use super::{Error, ErrorKind, Key, Result, PAYLOAD_TYPE};

pub const ALG_HMAC_SHA256: &str = "hmac-sha256";
pub const ALG_ED25519: &str = "ed25519";
pub const ALG_ECDSA_SHA256: &str = "ecdsa-sha256";
pub const ALG_RSA_PSS_SHA256: &str = "rsa-pss-sha256";

/// Left-pads a SHA-256 digest to the curve's field size: same integer as
/// Go's `hashToInt`, and accepted by RustCrypto for P-521 (see module docs).
fn padded(hash: &[u8], field_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; field_len.saturating_sub(hash.len())];
    out.extend_from_slice(hash);
    out
}

macro_rules! ecdsa_sign {
    ($krate:ident, $signing:expr, $hash:expr) => {{
        let field = <$krate::FieldBytes>::default().len();
        let sig: $krate::ecdsa::Signature = $signing
            .sign_prehash_with_rng(&mut OsRng, &padded($hash, field))
            .map_err(|e| Error::other(e.to_string()))?;
        Ok(sig.to_der().as_bytes().to_vec())
    }};
}

macro_rules! ecdsa_verify {
    ($krate:ident, $verifying:expr, $hash:expr, $sig:expr) => {{
        let field = <$krate::FieldBytes>::default().len();
        match $krate::ecdsa::Signature::from_der($sig) {
            Ok(sig) => $verifying
                .verify_prehash(&padded($hash, field), &sig)
                .is_ok(),
            Err(_) => false,
        }
    }};
}

fn pss() -> Pss {
    // Go PSSSaltLengthEqualsHash.
    Pss::new_with_salt::<Sha256>(Sha256::output_size())
}

impl Key {
    /// Go `SignAlgorithm`.
    pub fn sign_algorithm(&self) -> &'static str {
        if self.symmetric() {
            return ALG_HMAC_SHA256;
        }
        match &self.public {
            Some(Pub::Ed(_)) => ALG_ED25519,
            Some(Pub::Ec(_)) => ALG_ECDSA_SHA256,
            Some(Pub::Rsa(_)) => ALG_RSA_PSS_SHA256,
            None => "",
        }
    }

    /// Go `CanSign`.
    pub fn can_sign(&self) -> bool {
        !self.sign_algorithm().is_empty() && self.private()
    }

    /// Go `CanVerify`.
    pub fn can_verify(&self) -> bool {
        !self.sign_algorithm().is_empty()
    }

    /// Go `Sign`: the raw signature (or MAC) of the DSSE PAE of `data`.
    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        if !self.can_sign() {
            return Err(Error::new(ErrorKind::CannotSign));
        }
        let msg = pae_encode(PAYLOAD_TYPE, data);
        if let Some(secret) = &self.secret {
            return Ok(hmac_sha256(secret, &msg));
        }
        let hash = Sha256::digest(&msg);
        match &self.private {
            Some(Priv::Ed(k)) => Ok(k.sign(&msg).to_bytes().to_vec()),
            Some(Priv::Ec(EcPriv::P256(k))) => {
                ecdsa_sign!(p256, p256::ecdsa::SigningKey::from(k), &hash)
            }
            Some(Priv::Ec(EcPriv::P384(k))) => {
                ecdsa_sign!(p384, p384::ecdsa::SigningKey::from(k), &hash)
            }
            Some(Priv::Ec(EcPriv::P521(k))) => {
                let signing = p521::ecdsa::SigningKey::from_slice(&k.to_bytes())
                    .map_err(|e| Error::other(e.to_string()))?;
                ecdsa_sign!(p521, signing, &hash)
            }
            Some(Priv::Rsa(k)) => k
                .sign_with_rng(&mut OsRng, pss(), &hash)
                .map_err(|e| Error::other(e.to_string())),
            None => Err(Error::new(ErrorKind::CannotSign)),
        }
    }

    /// Go `Verify`: `sig` must be a valid signature over the DSSE PAE of
    /// `data` for this key.
    pub fn verify(&self, data: &[u8], sig: &[u8]) -> Result<()> {
        if !self.can_verify() {
            return Err(Error::new(ErrorKind::CannotVerify));
        }
        let msg = pae_encode(PAYLOAD_TYPE, data);
        let ok = if let Some(secret) = &self.secret {
            let mut mac = <Hmac<Sha256>>::new_from_slice(secret).expect("hmac accepts any key");
            mac.update(&msg);
            mac.verify_slice(sig).is_ok()
        } else {
            let hash = Sha256::digest(&msg);
            match &self.public {
                Some(Pub::Ed(k)) => ed25519_dalek::Signature::from_slice(sig)
                    .is_ok_and(|s| k.verify(&msg, &s).is_ok()),
                Some(Pub::Ec(EcPub::P256(k))) => {
                    ecdsa_verify!(p256, p256::ecdsa::VerifyingKey::from(k), &hash, sig)
                }
                Some(Pub::Ec(EcPub::P384(k))) => {
                    ecdsa_verify!(p384, p384::ecdsa::VerifyingKey::from(k), &hash, sig)
                }
                Some(Pub::Ec(EcPub::P521(k))) => {
                    match p521::ecdsa::VerifyingKey::from_affine(*k.as_affine()) {
                        Ok(v) => ecdsa_verify!(p521, v, &hash, sig),
                        Err(_) => false,
                    }
                }
                Some(Pub::Rsa(k)) => k.verify(pss(), &hash, sig).is_ok(),
                None => false,
            }
        };
        if !ok {
            return Err(Error::new(ErrorKind::InvalidSignature));
        }
        Ok(())
    }
}

fn hmac_sha256(secret: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256>>::new_from_slice(secret).expect("hmac accepts any key");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

/// Go `paeEncode`, the DSSE pre-authentication encoding:
/// `"DSSEv1" SP LEN(type) SP type SP LEN(body) SP body`.
pub(super) fn pae_encode(payload_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "DSSEv1 {} {payload_type} {} ",
        payload_type.len(),
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

/// Go `encryptAAD`: binds a ciphertext to this protocol and its algorithm.
pub(super) fn encrypt_aad(alg: &str) -> Vec<u8> {
    format!("docker-agent/agent-yaml/v1\0encrypt\0{alg}\0").into_bytes()
}
