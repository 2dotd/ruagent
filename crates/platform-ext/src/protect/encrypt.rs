//! Port of `pkg/protect/encrypt.go`: AES-256-GCM, ECIES and RSA-OAEP.
//!
//! Blob layouts:
//! - aes-256-gcm: `nonce || ciphertext`
//! - ecies-*:     `ephemeralPub || nonce || ciphertext`
//! - rsa-oaep-*:  `wrappedKey || nonce || ciphertext`

use aes_gcm::aead::{Aead, AeadCore, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use rand_core::{OsRng, RngCore};
use rsa::traits::PublicKeyParts;
use rsa::Oaep;
use sha2::Sha256;

use super::key::{EcPriv, EcPub, Priv, Pub};
use super::sign::encrypt_aad;
use super::{Error, ErrorKind, Key, Result};

pub const ALG_AES_GCM: &str = "aes-256-gcm";
pub const ALG_RSA_OAEP: &str = "rsa-oaep-sha256-aes-256-gcm";
const ECIES_PREFIX: &str = "ecies-";
const ECIES_SUFFIX: &str = "-aes-256-gcm";

const AES_KEY_SIZE: usize = 32;
const NONCE_SIZE: usize = 12;

/// Go `eciesAlgorithm`: "ecies-<curve>-aes-256-gcm", curve lowercased
/// without dashes ("P-256" -> "p256").
fn ecies_algorithm(curve: &str) -> String {
    format!(
        "{ECIES_PREFIX}{}{ECIES_SUFFIX}",
        curve.replace('-', "").to_lowercase()
    )
}

impl Key {
    /// Go `EncryptAlgorithm`: "" when the key type cannot encrypt (Ed25519).
    pub fn encrypt_algorithm(&self) -> String {
        if self.symmetric() {
            return ALG_AES_GCM.into();
        }
        match &self.public {
            Some(Pub::Rsa(_)) => ALG_RSA_OAEP.into(),
            Some(Pub::Ec(k)) => ecies_algorithm(k.curve_name()),
            _ => String::new(),
        }
    }

    /// Go `CanEncrypt` (a public key is enough).
    pub fn can_encrypt(&self) -> bool {
        !self.encrypt_algorithm().is_empty()
    }

    /// Go `CanDecrypt` (private material required).
    pub fn can_decrypt(&self) -> bool {
        self.can_encrypt() && self.private()
    }

    /// Go `Encrypt`: an authenticated ciphertext of `data` that only holders
    /// of the secret or the private key can open; the algorithm label is
    /// bound as AEAD additional data.
    pub fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>> {
        if !self.can_encrypt() {
            return Err(Error::new(ErrorKind::CannotEncrypt));
        }
        let aad = encrypt_aad(&self.encrypt_algorithm());
        if let Some(secret) = &self.secret {
            let key = derive_key(secret, format!("docker-agent/{ALG_AES_GCM}").as_bytes());
            return aead_seal(&key, data, &aad);
        }
        match &self.public {
            Some(Pub::Rsa(k)) => rsa_encrypt(k, data, &aad),
            Some(Pub::Ec(k)) => ecies_encrypt(k, data, &aad),
            _ => Err(Error::new(ErrorKind::CannotEncrypt)),
        }
    }

    /// Go `Decrypt`: opens a blob produced by [`Key::encrypt`].
    pub fn decrypt(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if !self.can_decrypt() {
            return Err(Error::new(ErrorKind::CannotDecrypt));
        }
        let aad = encrypt_aad(&self.encrypt_algorithm());
        if let Some(secret) = &self.secret {
            let key = derive_key(secret, format!("docker-agent/{ALG_AES_GCM}").as_bytes());
            return aead_open(&key, blob, &aad);
        }
        match &self.private {
            Some(Priv::Rsa(k)) => rsa_decrypt(k, blob, &aad),
            Some(Priv::Ec(k)) => ecies_decrypt(k, blob, &aad),
            _ => Err(Error::new(ErrorKind::CannotDecrypt)),
        }
    }
}

/// Go `deriveKey`: HKDF-SHA256, no salt, purpose-specific info.
pub(super) fn derive_key(secret: &[u8], info: &[u8]) -> [u8; AES_KEY_SIZE] {
    let mut key = [0u8; AES_KEY_SIZE];
    Hkdf::<Sha256>::new(None, secret)
        .expand(info, &mut key)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

pub(super) fn aead_seal(key: &[u8; AES_KEY_SIZE], data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new(key.into());
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let sealed = cipher
        .encrypt(&nonce, Payload { msg: data, aad })
        .map_err(|e| Error::other(e.to_string()))?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&sealed);
    Ok(out)
}

pub(super) fn aead_open(key: &[u8; AES_KEY_SIZE], blob: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < NONCE_SIZE {
        return Err(Error::new(ErrorKind::Decryption));
    }
    let (nonce, ct) = blob.split_at(NONCE_SIZE);
    Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad })
        .map_err(|_| Error::new(ErrorKind::Decryption))
}

/// Go `eciesInfo`: both public keys are bound into the KDF info to prevent
/// key substitution.
fn ecies_info(eph_pub: &[u8], recipient_pub: &[u8]) -> Vec<u8> {
    let mut info = b"docker-agent/ecies".to_vec();
    info.extend_from_slice(eph_pub);
    info.extend_from_slice(recipient_pub);
    info
}

macro_rules! ecies_seal {
    ($krate:ident, $recipient:expr, $data:expr, $aad:expr) => {{
        let ephemeral = $krate::ecdh::EphemeralSecret::random(&mut OsRng);
        let shared = ephemeral.diffie_hellman($recipient);
        let eph_pub = ephemeral
            .public_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec();
        let recipient_pub = $recipient.to_encoded_point(false);
        let key = derive_key(
            shared.raw_secret_bytes(),
            &ecies_info(&eph_pub, recipient_pub.as_bytes()),
        );
        let sealed = aead_seal(&key, $data, $aad)?;
        Ok([eph_pub, sealed].concat())
    }};
}

fn ecies_encrypt(recipient: &EcPub, data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    match recipient {
        EcPub::P256(k) => ecies_seal!(p256, k, data, aad),
        EcPub::P384(k) => ecies_seal!(p384, k, data, aad),
        EcPub::P521(k) => ecies_seal!(p521, k, data, aad),
    }
}

macro_rules! ecies_open {
    ($krate:ident, $private:expr, $blob:expr, $aad:expr) => {{
        let recipient_pub = $private.public_key().to_encoded_point(false);
        let pub_len = recipient_pub.len();
        if $blob.len() < pub_len {
            return Err(Error::new(ErrorKind::Decryption));
        }
        let (eph, rest) = $blob.split_at(pub_len);
        let ephemeral = $krate::PublicKey::from_sec1_bytes(eph)
            .map_err(|_| Error::new(ErrorKind::Decryption))?;
        let shared =
            $krate::ecdh::diffie_hellman($private.to_nonzero_scalar(), ephemeral.as_affine());
        let key = derive_key(
            shared.raw_secret_bytes(),
            &ecies_info(eph, recipient_pub.as_bytes()),
        );
        aead_open(&key, rest, $aad)
    }};
}

fn ecies_decrypt(private: &EcPriv, blob: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    match private {
        EcPriv::P256(k) => ecies_open!(p256, k, blob, aad),
        EcPriv::P384(k) => ecies_open!(p384, k, blob, aad),
        EcPriv::P521(k) => ecies_open!(p521, k, blob, aad),
    }
}

/// Go `rsaEncrypt`: wraps a fresh AES key with RSA-OAEP-SHA256.
fn rsa_encrypt(public: &rsa::RsaPublicKey, data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let mut key = [0u8; AES_KEY_SIZE];
    OsRng.fill_bytes(&mut key);
    let wrapped = public
        .encrypt(
            &mut OsRng,
            Oaep::new_with_label::<Sha256, _>(ALG_RSA_OAEP),
            &key,
        )
        .map_err(|e| Error::other(e.to_string()))?;
    let sealed = aead_seal(&key, data, aad)?;
    Ok([wrapped, sealed].concat())
}

fn rsa_decrypt(private: &rsa::RsaPrivateKey, blob: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let size = private.size();
    if blob.len() < size {
        return Err(Error::new(ErrorKind::Decryption));
    }
    let (wrapped, rest) = blob.split_at(size);
    let key = private
        .decrypt(Oaep::new_with_label::<Sha256, _>(ALG_RSA_OAEP), wrapped)
        .map_err(|_| Error::new(ErrorKind::Decryption))?;
    let key: [u8; AES_KEY_SIZE] = key
        .try_into()
        .map_err(|_| Error::new(ErrorKind::Decryption))?;
    aead_open(&key, rest, aad)
}
