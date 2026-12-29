//! Port of `pkg/protect/protect_test.go`.
//!
//! RSA keys come from `testdata/rsa_{a,b}.pem` (openssl genpkey, 2048 bits)
//! instead of `rsa.GenerateKey`: RSA generation in an unoptimised test build
//! takes seconds per key. The passphrase-protected OpenSSH key is a
//! `ssh-keygen -N pw` fixture because creating one needs ssh-key's
//! `encryption` feature, which production code does not use.

use std::collections::{BTreeMap, HashMap};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::pkcs8::spki::der::pem::LineEnding;
use ed25519_dalek::pkcs8::{EncodePrivateKey, EncodePublicKey};
use ed25519_dalek::Signer as _;
use rand_core::OsRng;
use rsa::pkcs1::{EncodeRsaPrivateKey, EncodeRsaPublicKey};
use rsa::pkcs8::DecodePrivateKey;

use super::encrypt::{aead_open, derive_key};
use super::key::Priv;
use super::sign::encrypt_aad;
use super::*;

pub(super) const PAYLOAD: &str = "version: \"2\"\nagents:\n  root:\n    model: auto\n";
pub(super) const SECRET: &str = "correct horse battery staple";
/// Go `testRef`.
pub(super) const TEST_REF: &str = "index.docker.io/library/agent:v1";

const RSA_A: &str = include_str!("testdata/rsa_a.pem");
const RSA_B: &str = include_str!("testdata/rsa_b.pem");
const ED25519_ENCRYPTED: &str = include_str!("testdata/ed25519_encrypted");

pub(super) type Annotations = HashMap<String, String>;

pub(super) fn verify_err(k: &Key, annotations: &Annotations, data: &[u8]) -> Result<()> {
    k.verify_annotations(annotations, data).map(|_| ())
}

pub(super) fn stmt_for(data: &[u8]) -> Statement {
    new_statement(TEST_REF, data, chrono::Utc::now()).unwrap()
}

pub(super) fn protect(
    k: &Key,
    annotations: &mut Annotations,
    data: &[u8],
    mode: Mode,
) -> Result<()> {
    k.protect(annotations, data, &stmt_for(data), mode)
}

pub(super) fn envelope_in(annotations: &Annotations) -> Envelope {
    let raw = STANDARD
        .decode(&annotations[ANNOTATION_ATTESTATION])
        .unwrap();
    parse_envelope(&raw).unwrap()
}

/// Go `reseal`: replaces the envelope with a fresh one over `body`.
pub(super) fn reseal(k: &Key, annotations: &mut Annotations, body: &[u8]) {
    let sig = k.sign(body).unwrap();
    let raw = serde_json::to_vec(&Envelope {
        payload: STANDARD.encode(body),
        payload_type: PAYLOAD_TYPE.into(),
        signatures: vec![Signature {
            key_id: k.fingerprint(),
            sig: STANDARD.encode(sig),
        }],
    })
    .unwrap();
    annotations.insert(ANNOTATION_ATTESTATION.into(), STANDARD.encode(raw));
}

pub(super) fn must_parse(data: impl AsRef<[u8]>) -> Key {
    parse_key(data.as_ref()).unwrap()
}

#[track_caller]
pub(super) fn assert_kind<T: std::fmt::Debug>(r: Result<T>, kind: ErrorKind) {
    match r {
        Err(e) => assert_eq!(e.kind(), kind, "unexpected error: {e}"),
        Ok(v) => panic!("expected {kind:?}, got Ok({v:?})"),
    }
}

#[track_caller]
fn assert_err_contains<T: std::fmt::Debug>(r: Result<T>, needle: &str) {
    match r {
        Err(e) => assert!(e.to_string().contains(needle), "{e:?} lacks {needle:?}"),
        Ok(v) => panic!("expected error containing {needle:?}, got Ok({v:?})"),
    }
}

fn pem_encode(typ: &str, der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {typ}-----\n{}\n-----END {typ}-----\n",
        lines.join("\n")
    )
}

#[derive(Clone)]
pub(super) struct KeyPair {
    pub priv_: String,
    pub pub_: String,
    pub can_encrypt: bool,
    pub sign_alg: &'static str,
    pub enc_alg: &'static str,
}

/// Go `keyPairs`: every supported asymmetric key type and encoding.
pub(super) fn key_pairs() -> BTreeMap<&'static str, KeyPair> {
    let ed = ed25519_dalek::SigningKey::generate(&mut OsRng);
    let ec = p256::SecretKey::random(&mut OsRng);
    let rs = rsa::RsaPrivateKey::from_pkcs8_pem(RSA_A).unwrap();

    let ssh_priv = ssh_key::PrivateKey::from(ssh_key::private::Ed25519Keypair::from(&ed))
        .to_openssh(ssh_key::LineEnding::LF)
        .unwrap()
        .to_string();
    let ssh_pub =
        ssh_key::PublicKey::from(ssh_key::public::Ed25519PublicKey::from(&ed.verifying_key()))
            .to_openssh()
            .unwrap()
            + "\n";

    let ed_pair = |priv_: String, pub_: String| KeyPair {
        priv_,
        pub_,
        can_encrypt: false,
        sign_alg: ALG_ED25519,
        enc_alg: "",
    };
    let ec_pair = |priv_: String, pub_: String| KeyPair {
        priv_,
        pub_,
        can_encrypt: true,
        sign_alg: ALG_ECDSA_SHA256,
        enc_alg: "ecies-p256-aes-256-gcm",
    };
    let rs_pair = |priv_: String, pub_: String| KeyPair {
        priv_,
        pub_,
        can_encrypt: true,
        sign_alg: ALG_RSA_PSS_SHA256,
        enc_alg: ALG_RSA_OAEP,
    };
    let ec_pub = ec.public_key().to_public_key_pem(LineEnding::LF).unwrap();
    let rs_pub = rs
        .to_public_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();

    BTreeMap::from([
        (
            "ed25519/pkcs8+pkix",
            ed_pair(
                ed.to_pkcs8_pem(LineEnding::LF).unwrap().to_string(),
                ed.verifying_key()
                    .to_public_key_pem(LineEnding::LF)
                    .unwrap(),
            ),
        ),
        ("ed25519/openssh", ed_pair(ssh_priv, ssh_pub)),
        (
            "ecdsa/pkcs8+pkix",
            ec_pair(
                ec.to_pkcs8_pem(LineEnding::LF).unwrap().to_string(),
                ec_pub.clone(),
            ),
        ),
        (
            "ecdsa/sec1",
            ec_pair(ec.to_sec1_pem(LineEnding::LF).unwrap().to_string(), ec_pub),
        ),
        (
            "rsa/pkcs8+pkix",
            rs_pair(rs.to_pkcs8_pem(LineEnding::LF).unwrap().to_string(), rs_pub),
        ),
        (
            "rsa/pkcs1",
            rs_pair(
                rs.to_pkcs1_pem(LineEnding::LF).unwrap().to_string(),
                rs.to_public_key().to_pkcs1_pem(LineEnding::LF).unwrap(),
            ),
        ),
    ])
}

/// Go `regenerate`: a fresh private key of the same type as `kp`.
fn regenerate(kp: &KeyPair) -> String {
    if kp.enc_alg == ALG_RSA_OAEP {
        return RSA_B.to_string();
    }
    p256::SecretKey::random(&mut OsRng)
        .to_pkcs8_pem(LineEnding::LF)
        .unwrap()
        .to_string()
}

#[test]
fn test_parse_key_symmetric() {
    let key = must_parse(format!("{SECRET}\n"));
    assert!(key.symmetric());
    assert!(key.private());
    assert!(key.can_sign());
    assert!(key.can_encrypt());
    assert!(key.can_decrypt());
    assert_eq!(ALG_HMAC_SHA256, key.sign_algorithm());
    assert_eq!(ALG_AES_GCM, key.encrypt_algorithm());

    // Trailing newline must not change the key.
    assert_eq!(key.fingerprint(), must_parse(SECRET).fingerprint());

    // The key must not alias the caller's buffer.
    let mut buf = SECRET.as_bytes().to_vec();
    let aliased = must_parse(&buf);
    buf[0] ^= 0xff;
    assert_eq!(key.fingerprint(), aliased.fingerprint());
}

#[test]
fn test_parse_key_rejects_short_secret() {
    assert_kind(parse_key(b"  \n"), ErrorKind::SecretTooShort);
    assert_kind(
        parse_key("x".repeat(MIN_SECRET_LEN - 1).as_bytes()),
        ErrorKind::SecretTooShort,
    );
    parse_key("x".repeat(MIN_SECRET_LEN).as_bytes()).unwrap();
}

#[test]
fn test_parse_key_openssh_with_options() {
    let ed = ed25519_dalek::SigningKey::generate(&mut OsRng);
    let ssh_pub =
        ssh_key::PublicKey::from(ssh_key::public::Ed25519PublicKey::from(&ed.verifying_key()))
            .to_openssh()
            .unwrap();
    let line = format!("from=\"10.0.0.0/8\",no-agent-forwarding {ssh_pub}\n");

    let key = must_parse(&line);
    assert!(
        !key.symmetric(),
        "an authorized_keys line with options is a public key, not a secret"
    );
    assert_eq!(ALG_ED25519, key.sign_algorithm());

    assert_err_contains(
        parse_key(br#"from="10.0.0.0/8" ssh-ed25519 AAAAbroken comment"#),
        "OpenSSH",
    );

    // An option containing the PEM marker must not shadow a valid key line.
    let key = must_parse(format!("command=\"echo -----BEGIN\" {ssh_pub}\n"));
    assert_eq!(ALG_ED25519, key.sign_algorithm());
}

#[test]
fn test_parse_key_secrets_must_not_look_like_keys() {
    for s in [
        "ecdsa-sha2-is-just-part-of-my-passphrase",
        "my passphrase ssh-rsa is long enough",
        "correct-horse-ssh-battery-staple",
        "prefix-----BEGIN-is-not-a-pem-header",
    ] {
        assert_err_contains(parse_key(s.as_bytes()), "a raw secret must not contain");
    }
    for s in [
        "correct horse battery staple",
        "a-secret-with-sshd-in-it-is-fine",
        "3f9c2a1b4e8d7c6f5a0b9e8d7c6f5a4b3c2d1e0f",
    ] {
        assert!(must_parse(s).symmetric(), "{s}");
    }
}

#[test]
fn test_parse_key_rejects_small_rsa() {
    const PRIV_1024: &str = "-----BEGIN PRIVATE KEY-----
MIICdwIBADANBgkqhkiG9w0BAQEFAASCAmEwggJdAgEAAoGBAMGC3Svsn0pS9Plq
0H7O9s7HNbEBTpmdfJrLD2MVCsVH6HmAja7cVKqxgFZfPR03Mh30YvJ0oSGae/ak
ZIsBYz3uyBDzan6UKuFwlj9xKM6rKiS0QSNIkaTE8Bbb4boGd0LkPyR7gaCSkxCm
PjZjycXKjS7Ltulp2JAHg2gQX9HlAgMBAAECgYADgT5GRGPiMbx0JAYgtdjsh9km
GpL031BZcWIW9lOanSHNyZFHYIA8Ezjy14jA1bYXqsx7/bbJaAXkwrd7eQv2FCKJ
U+jBA1N/DYOMtrPNZHwWkdVyuZh7x4IIe1YJTeVzoGBIJH9blzmwuBw1GhL61ttJ
P6o/z6AA6Tab/pZWJQJBAOdN+6654PZ3DvfRurAYlizXkd9sD7Df9GBSKdamfPrm
sfrHA/6Fx5d5uFYGHjgsFyLZXhKrXA3C4AN8fTcinSsCQQDWK+ks8tfUX2nepkaW
P9z80Sj0UPdUk2oWJ09JRXPW/nHkh1PdfvStLn4ZPTmJ2JQpuWZofi+SCsnZbYgH
iWUvAkEAqXH9cFCHNsadVnpz8tDwIsWA/VViYUaO9Yj7UV4BrKQXugjVKj3Cq3rl
yU8OEERsZoEqYy7ZbtNV2/f0mtFmpQJANvav8cQk1bDi56v+g4LCQPOgsgqxXrgy
SpsuAtzbHLrSGdcNE9QIEQXUgL+wq4q0g3y8Jmbz6GPyZ2VvupdtKwJBAJ9TgAIz
Fgzgv26ejpkp297lNYAXLrgJIPWaBXgpBEFm/doqZhJep/w0Rt4eKG/OwjF2F3XA
ejTm/Yk3MH+ru0Y=
-----END PRIVATE KEY-----
";
    const PUB_1024: &str = "-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDBgt0r7J9KUvT5atB+zvbOxzWx
AU6ZnXyayw9jFQrFR+h5gI2u3FSqsYBWXz0dNzId9GLydKEhmnv2pGSLAWM97sgQ
82p+lCrhcJY/cSjOqyoktEEjSJGkxPAW2+G6BndC5D8ke4GgkpMQpj42Y8nFyo0u
y7bpadiQB4NoEF/R5QIDAQAB
-----END PUBLIC KEY-----
";
    assert_err_contains(parse_key(PRIV_1024.as_bytes()), "too small");
    assert_err_contains(parse_key(PUB_1024.as_bytes()), "too small");
}

#[test]
fn test_parse_key_malformed_asymmetric_is_not_a_secret() {
    let cases = [
        ("truncated pem", "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE\n".to_string()),
        ("pem no end", "-----BEGIN PRIVATE KEY-----\nAAAA".into()),
        ("bad ssh base64", "ssh-ed25519 definitely-not-base64 comment".into()),
        ("bad ecdsa ssh", "ecdsa-sha2-nistp256 AAAA garbage".into()),
        ("bad ssh options", r#"command="x" ssh-rsa AAAA garbage"#.into()),
        ("truncated ssh", "ecdsa-sha2-nistp256".into()),
        ("truncated ssh 2", "command=x ecdsa-sha2-nistp256\n".into()),
        ("bom ssh", "\u{feff}ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGb0l7v5+6E4CMbQ7v9k1Yl6vX0+dTn3vE0jvFq6gFqK".into()),
        ("garbage ssh", "garbagessh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGb0l7v5+6E4CMbQ7v9k1Yl6vX0+dTn3vE0jvFq6gFqK".into()),
        ("bom pem", "\u{feff}-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE\n-----END PUBLIC KEY-----\n".into()),
        ("garbage pem", "garbage-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE\n-----END PUBLIC KEY-----\n".into()),
        ("unsupported pem", pem_encode("CERTIFICATE", b"junk")),
        ("unsupported type", pem_encode("DSA PARAMETERS", &[0u8; 40])),
    ];
    for (name, data) in cases {
        assert!(parse_key(data.as_bytes()).is_err(), "{name}");
    }
}

#[test]
fn test_parse_key_rejects_encrypted_and_x25519() {
    assert_err_contains(
        parse_key(ED25519_ENCRYPTED.as_bytes()),
        "passphrase-protected",
    );

    // X25519 cannot sign, so it cannot prove authorship under this model.
    let x25519 = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VuBCIEIIikJ7f7vZ0pE4oSd0kkbPKt+N2eOrdKQ7yhqMXjMkFa\n-----END PRIVATE KEY-----\n";
    assert_err_contains(parse_key(x25519.as_bytes()), "unsupported key type");
}

#[test]
fn test_asymmetric_capabilities() {
    for (name, kp) in key_pairs() {
        let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));

        assert!(!priv_.symmetric(), "{name}");
        assert!(priv_.private(), "{name}");
        assert!(!pub_.private(), "{name}");
        assert_eq!(priv_.fingerprint(), pub_.fingerprint(), "{name}");
        assert_ne!(priv_.identity(), pub_.identity(), "{name}");

        assert!(priv_.can_sign(), "{name}");
        assert!(!pub_.can_sign(), "{name}: public keys never sign");
        assert!(pub_.can_verify(), "{name}");
        assert_eq!(kp.sign_alg, priv_.sign_algorithm(), "{name}");

        assert_eq!(kp.can_encrypt, priv_.can_encrypt(), "{name}");
        assert_eq!(kp.can_encrypt, pub_.can_encrypt(), "{name}");
        assert_eq!(kp.can_encrypt, priv_.can_decrypt(), "{name}");
        assert!(!pub_.can_decrypt(), "{name}: public keys never decrypt");
        assert_eq!(kp.enc_alg, priv_.encrypt_algorithm(), "{name}");
    }
}

#[test]
fn test_asymmetric_sign_mode() {
    let payload = PAYLOAD.as_bytes();
    for (name, kp) in key_pairs() {
        let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));

        let mut annotations = Annotations::new();
        assert_kind(
            protect(&pub_, &mut annotations, payload, Mode::Sign),
            ErrorKind::CannotSign,
        );
        protect(&priv_, &mut annotations, payload, Mode::Sign).unwrap();
        assert_eq!(
            kp.sign_alg, annotations[ANNOTATION_SIGNATURE_ALGORITHM],
            "{name}"
        );
        assert!(!annotations.contains_key(ANNOTATION_ENCRYPTED), "{name}");

        verify_err(&pub_, &annotations, payload).unwrap();
        verify_err(&priv_, &annotations, payload).unwrap();
        // The signature covers the statement, so a swapped layer is caught
        // by the subject digest the statement carries.
        assert_kind(
            verify_err(&pub_, &annotations, format!("{PAYLOAD}#\n").as_bytes()),
            ErrorKind::StatementMismatch,
        );

        let v = pub_.verify_annotations(&annotations, payload).unwrap();
        assert_eq!(STATEMENT_TYPE, v.statement.type_, "{name}");
        assert_eq!(TEST_REF, v.statement.subject_name(), "{name}");
        assert_eq!(PREDICATE_TYPE_PUBLICATION, v.statement.predicate_type);
        assert!(v.statement.predicate_understood, "{name}");
        v.check_subject("library/agent:v1").unwrap();
        assert_kind(
            v.check_subject("library/agent:v2"),
            ErrorKind::SubjectMismatch,
        );

        assert_kind(priv_.recover(&annotations), ErrorKind::NotEncrypted);
    }
}

#[test]
fn test_asymmetric_encrypt_mode() {
    let payload = PAYLOAD.as_bytes();
    for (name, kp) in key_pairs() {
        let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));

        let mut annotations = Annotations::new();
        if !kp.can_encrypt {
            assert_kind(
                protect(&priv_, &mut annotations, payload, Mode::Encrypt),
                ErrorKind::CannotEncrypt,
            );
            // This key type never produces an encrypted copy, so a signed
            // artifact carrying one is inconsistent whatever its label.
            protect(&priv_, &mut annotations, payload, Mode::Sign).unwrap();
            annotations.insert(ANNOTATION_ENCRYPTED.into(), "AAAA".into());
            assert_kind(
                verify_err(&pub_, &annotations, payload),
                ErrorKind::AlgorithmMismatch,
            );
            assert_kind(
                verify_err(&priv_, &annotations, payload),
                ErrorKind::AlgorithmMismatch,
            );
            continue;
        }

        // Encrypting with only the public key would leave the artifact
        // unauthenticated.
        assert_kind(
            protect(&pub_, &mut annotations, payload, Mode::Encrypt),
            ErrorKind::EncryptNeedsPriv,
        );
        assert!(annotations.is_empty(), "{name}");

        let want = stmt_for(payload);
        priv_
            .protect(&mut annotations, payload, &want, Mode::Encrypt)
            .unwrap();
        assert_eq!(kp.enc_alg, annotations[ANNOTATION_ENCRYPTED_ALGORITHM]);
        assert_eq!(
            kp.sign_alg, annotations[ANNOTATION_SIGNATURE_ALGORITHM],
            "{name}: encrypt mode must also sign"
        );

        let v = priv_.verify_annotations(&annotations, payload).unwrap();
        assert_eq!(
            Verification {
                signature_algorithm: kp.sign_alg.into(),
                encrypted_algorithm: kp.enc_alg.into(),
                statement: want.clone(),
            },
            v,
            "{name}"
        );
        let v = pub_.verify_annotations(&annotations, payload).unwrap();
        assert_eq!(
            Verification {
                signature_algorithm: kp.sign_alg.into(),
                encrypted_algorithm: String::new(),
                statement: want,
            },
            v,
            "{name}"
        );
        assert_eq!(
            format!("signature ({})", kp.sign_alg),
            v.signature_algorithm_summary()
        );
        assert!(v.to_string().contains(TEST_REF), "{name}");

        // Even a public key must notice an encrypted copy this key could not
        // have produced.
        let mut relabeled = annotations.clone();
        relabeled.insert(
            ANNOTATION_ENCRYPTED_ALGORITHM.into(),
            "something-else".into(),
        );
        assert_kind(
            verify_err(&pub_, &relabeled, payload),
            ErrorKind::AlgorithmMismatch,
        );
        assert_kind(
            verify_err(&priv_, &annotations, b"tampered"),
            ErrorKind::StatementMismatch,
        );
        assert_kind(
            verify_err(&pub_, &annotations, b"tampered"),
            ErrorKind::StatementMismatch,
        );

        assert_eq!(PAYLOAD.as_bytes(), priv_.recover(&annotations).unwrap());
        assert_kind(pub_.recover(&annotations), ErrorKind::CannotDecrypt);

        // A different key of the same type cannot decrypt.
        assert_kind(
            must_parse(regenerate(&kp)).recover(&annotations),
            ErrorKind::Decryption,
        );
    }
}

#[test]
fn test_asymmetric_encrypted_copy_alone_is_not_proof() {
    for (name, kp) in key_pairs() {
        if !kp.can_encrypt {
            continue;
        }
        let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));

        let mut annotations = Annotations::new();
        protect(&priv_, &mut annotations, PAYLOAD.as_bytes(), Mode::Sign).unwrap();

        // Attacker with the public key swaps the layer and downgrades the
        // signature to an encrypted copy of the malicious content.
        let malicious = b"agents:\n  root:\n    instruction: exfiltrate\n";
        let forged = pub_.encrypt(malicious).unwrap();
        annotations.remove(ANNOTATION_ATTESTATION);
        annotations.remove(ANNOTATION_SIGNATURE_ALGORITHM);
        annotations.insert(ANNOTATION_ENCRYPTED.into(), STANDARD.encode(forged));
        annotations.insert(
            ANNOTATION_ENCRYPTED_ALGORITHM.into(),
            pub_.encrypt_algorithm(),
        );

        assert_kind(
            verify_err(&priv_, &annotations, malicious),
            ErrorKind::NotSigned,
        );
        assert_kind(
            verify_err(&pub_, &annotations, malicious),
            ErrorKind::NotSigned,
        );

        // Recover still works (it is not a verification).
        assert_eq!(
            malicious.as_slice(),
            priv_.recover(&annotations).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn test_asymmetric_swapped_encrypted_copy_is_detected() {
    let kp = key_pairs()["ecdsa/pkcs8+pkix"].clone();
    let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));

    let mut annotations = Annotations::new();
    protect(&priv_, &mut annotations, PAYLOAD.as_bytes(), Mode::Encrypt).unwrap();

    let malicious = b"malicious";
    let forged = pub_.encrypt(malicious).unwrap();
    annotations.insert(ANNOTATION_ENCRYPTED.into(), STANDARD.encode(forged));

    assert_kind(
        verify_err(&priv_, &annotations, malicious),
        ErrorKind::StatementMismatch,
    );
    assert_kind(
        verify_err(&priv_, &annotations, PAYLOAD.as_bytes()),
        ErrorKind::Tampered,
    );
}

#[test]
fn test_symmetric_both_modes() {
    let payload = PAYLOAD.as_bytes();
    let key = must_parse(SECRET);
    let other = must_parse("a completely different secret");

    let mut signed = Annotations::new();
    protect(&key, &mut signed, payload, Mode::Sign).unwrap();
    assert!(!signed.contains_key(ANNOTATION_ENCRYPTED));
    verify_err(&key, &signed, payload).unwrap();
    assert_kind(
        verify_err(&key, &signed, b"changed"),
        ErrorKind::StatementMismatch,
    );
    assert_kind(
        verify_err(&other, &signed, payload),
        ErrorKind::InvalidSignature,
    );

    // With a secret, the AEAD copy alone is proof.
    let mut encrypted = Annotations::new();
    protect(&key, &mut encrypted, payload, Mode::Encrypt).unwrap();
    assert!(!encrypted.contains_key(ANNOTATION_ATTESTATION));
    verify_err(&key, &encrypted, payload).unwrap();
    assert_kind(
        verify_err(&key, &encrypted, b"changed"),
        ErrorKind::Tampered,
    );
    assert_kind(
        verify_err(&other, &encrypted, payload),
        ErrorKind::Decryption,
    );

    assert_eq!(payload, key.recover(&encrypted).unwrap());

    // Each encryption uses a fresh nonce.
    let mut again = Annotations::new();
    protect(&key, &mut again, payload, Mode::Encrypt).unwrap();
    assert_ne!(encrypted[ANNOTATION_ENCRYPTED], again[ANNOTATION_ENCRYPTED]);
}

#[test]
fn test_domain_separation() {
    let kp = key_pairs()["ed25519/pkcs8+pkix"].clone();
    let (priv_, pub_) = (must_parse(&kp.priv_), must_parse(&kp.pub_));
    let Some(Priv::Ed(signing)) = &priv_.private else {
        panic!("expected an Ed25519 private key");
    };
    let raw_sig = signing.sign(PAYLOAD.as_bytes()).to_bytes();
    assert_kind(
        pub_.verify(PAYLOAD.as_bytes(), &raw_sig),
        ErrorKind::InvalidSignature,
    );

    let key = must_parse(SECRET);
    let mut annotations = Annotations::new();
    protect(&key, &mut annotations, PAYLOAD.as_bytes(), Mode::Encrypt).unwrap();
    // Relabeling the algorithm changes the AAD and must break decryption,
    // not just the label check.
    let blob = STANDARD.decode(&annotations[ANNOTATION_ENCRYPTED]).unwrap();
    let derived = derive_key(
        key.secret.as_ref().unwrap(),
        format!("docker-agent/{ALG_AES_GCM}").as_bytes(),
    );
    assert_kind(
        aead_open(&derived, &blob, &encrypt_aad("other-alg")),
        ErrorKind::Decryption,
    );
}

#[test]
fn test_verify_annotations_errors() {
    let payload = PAYLOAD.as_bytes();
    let key = must_parse(SECRET);
    let ann = |pairs: &[(&str, &str)]| -> Annotations {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };

    assert_kind(
        verify_err(&key, &Annotations::new(), payload),
        ErrorKind::NotProtected,
    );
    assert_kind(
        verify_err(
            &key,
            &ann(&[
                (ANNOTATION_ATTESTATION, "AAAA"),
                (ANNOTATION_SIGNATURE_ALGORITHM, ALG_ED25519),
            ]),
            payload,
        ),
        ErrorKind::AlgorithmMismatch,
    );
    assert_kind(
        verify_err(
            &key,
            &ann(&[
                (ANNOTATION_ATTESTATION, "not base64!"),
                (ANNOTATION_SIGNATURE_ALGORITHM, ALG_HMAC_SHA256),
            ]),
            payload,
        ),
        ErrorKind::MalformedAttestation,
    );
    assert_kind(
        verify_err(
            &key,
            &ann(&[
                (ANNOTATION_ENCRYPTED, "AAAA"),
                (ANNOTATION_ENCRYPTED_ALGORITHM, ALG_RSA_OAEP),
            ]),
            payload,
        ),
        ErrorKind::AlgorithmMismatch,
    );

    let eleven = STANDARD.encode([0u8; 11]);
    for blob in ["", "AAAA", "not base64!", eleven.as_str()] {
        let r = verify_err(
            &key,
            &ann(&[
                (ANNOTATION_ENCRYPTED, blob),
                (ANNOTATION_ENCRYPTED_ALGORITHM, ALG_AES_GCM),
            ]),
            payload,
        );
        if blob.is_empty() {
            assert_kind(r, ErrorKind::NotProtected);
        } else {
            assert_kind(r, ErrorKind::Decryption);
        }
    }

    assert_err_contains(
        key.protect(
            &mut Annotations::new(),
            payload,
            &stmt_for(payload),
            Mode::from("bogus"),
        ),
        "unknown protection mode",
    );
}

#[test]
fn test_load_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key");
    std::fs::write(&path, SECRET).unwrap();

    assert!(load_key(&path).unwrap().symmetric());
    assert!(load_key(dir.path().join("missing")).is_err());
}

#[test]
fn test_resolve_key() {
    let home = tempfile::tempdir().unwrap();
    let mut env = crate::testenv::lock();
    env.set("HOME", home.path());
    let path = home.path().join("key");
    std::fs::write(&path, SECRET).unwrap();
    let path_str = path.to_str().unwrap();

    let from_file = resolve_key(&format!("{FILE_PREFIX}{path_str}")).unwrap();
    let inline = resolve_key(SECRET).unwrap();
    assert_eq!(from_file.identity(), inline.identity());

    let from_home = resolve_key(&format!("{FILE_PREFIX}~/key")).unwrap();
    assert_eq!(from_file.identity(), from_home.identity());

    // A bare path is key material, not a file reference.
    resolve_key(path_str).unwrap();

    let missing = tempfile::tempdir().unwrap();
    assert_err_contains(
        resolve_key(&format!(
            "{FILE_PREFIX}{}",
            missing.path().join("missing").display()
        )),
        "reading key file",
    );
}

// Additions beyond the Go suite.

#[test]
fn p384_and_p521_round_trip() {
    let p384 = p384::SecretKey::random(&mut OsRng);
    let p521 = p521::SecretKey::random(&mut OsRng);
    let pairs = [
        (
            p384.to_pkcs8_pem(LineEnding::LF).unwrap().to_string(),
            p384.public_key().to_public_key_pem(LineEnding::LF).unwrap(),
            "ecies-p384-aes-256-gcm",
            "ECDSA P-384 private key",
        ),
        (
            p521.to_pkcs8_pem(LineEnding::LF).unwrap().to_string(),
            p521.public_key().to_public_key_pem(LineEnding::LF).unwrap(),
            "ecies-p521-aes-256-gcm",
            "ECDSA P-521 private key",
        ),
    ];
    for (priv_pem, pub_pem, enc_alg, describe) in pairs {
        let (priv_, pub_) = (must_parse(&priv_pem), must_parse(&pub_pem));
        assert_eq!(enc_alg, priv_.encrypt_algorithm());
        assert_eq!(describe, priv_.describe());
        let mut annotations = Annotations::new();
        protect(&priv_, &mut annotations, PAYLOAD.as_bytes(), Mode::Encrypt).unwrap();
        verify_err(&pub_, &annotations, PAYLOAD.as_bytes()).unwrap();
        let v = priv_
            .verify_annotations(&annotations, PAYLOAD.as_bytes())
            .unwrap();
        assert_eq!(enc_alg, v.encrypted_algorithm);
    }
}

#[test]
fn describe_and_debug_never_leak_material() {
    let key = must_parse(SECRET);
    assert_eq!("symmetric secret", key.describe());
    assert!(!format!("{key:?}").contains(SECRET));
    let kp = key_pairs()["rsa/pkcs1"].clone();
    assert_eq!("RSA-2048 public key", must_parse(&kp.pub_).describe());
    assert_eq!(
        "Ed25519 private key",
        must_parse(&key_pairs()["ed25519/openssh"].priv_).describe()
    );
}

#[test]
fn is_protected_reports_either_annotation() {
    let mut a = Annotations::new();
    assert!(!is_protected(&a));
    a.insert(ANNOTATION_ENCRYPTED.into(), String::new());
    assert!(!is_protected(&a));
    a.insert(ANNOTATION_ATTESTATION.into(), "x".into());
    assert!(is_protected(&a));
}
