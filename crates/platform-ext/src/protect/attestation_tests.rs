//! Port of `pkg/protect/attestation_test.go`.

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{FixedOffset, TimeZone, Utc};
use ed25519_dalek::Verifier as _;
use serde_json::{json, Value};

use super::key::Pub;
use super::sign::pae_encode;
use super::tests::{
    assert_kind, envelope_in, key_pairs, must_parse, protect, reseal, stmt_for, verify_err,
    Annotations, PAYLOAD, SECRET, TEST_REF,
};
use super::*;

fn hex_digest(data: &[u8]) -> String {
    subject_digest(data)["sha256"].clone()
}

fn subjects(names: &[&str]) -> Value {
    let digest = subject_digest(PAYLOAD.as_bytes());
    Value::Array(
        names
            .iter()
            .map(|n| json!({"name": n, "digest": digest}))
            .collect(),
    )
}

fn ecdsa_pair() -> (Key, Key) {
    let kp = key_pairs()["ecdsa/pkcs8+pkix"].clone();
    (must_parse(&kp.priv_), must_parse(&kp.pub_))
}

fn ed25519_pair() -> (Key, Key) {
    let kp = key_pairs()["ed25519/pkcs8+pkix"].clone();
    (must_parse(&kp.priv_), must_parse(&kp.pub_))
}

fn signed(priv_: &Key) -> Annotations {
    let mut annotations = Annotations::new();
    protect(priv_, &mut annotations, PAYLOAD.as_bytes(), Mode::Sign).unwrap();
    annotations
}

#[test]
fn test_pae_encoding() {
    // The DSSE spec's own test vector.
    assert_eq!(
        b"DSSEv1 29 http://example.com/HelloWorld 11 hello world".as_slice(),
        pae_encode("http://example.com/HelloWorld", b"hello world")
    );
    assert_eq!(
        b"DSSEv1 28 application/vnd.in-toto+json 0 ".as_slice(),
        pae_encode(PAYLOAD_TYPE, b"")
    );
    assert_ne!(pae_encode("ab", b"cd"), pae_encode("ab c", b"d"));
}

#[test]
fn test_attestation_wire_format() {
    let (priv_, _) = ed25519_pair();
    let annotations = signed(&priv_);

    let env = envelope_in(&annotations);
    assert_eq!(PAYLOAD_TYPE, env.payload_type);
    assert_eq!(1, env.signatures.len());
    assert_eq!(priv_.fingerprint(), env.signatures[0].key_id);

    let body = STANDARD.decode(&env.payload).unwrap();
    let raw: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(STATEMENT_TYPE, raw["_type"]);
    assert_eq!(PREDICATE_TYPE_PUBLICATION, raw["predicateType"]);

    let subjects = raw["subject"].as_array().unwrap();
    assert_eq!(1, subjects.len());
    assert_eq!(TEST_REF, subjects[0]["name"]);
    let digest = subjects[0]["digest"]["sha256"].as_str().unwrap();
    // in-toto digests are bare hex, never "sha256:"-prefixed.
    assert!(!digest.contains(':'));
    assert_eq!(hex_digest(PAYLOAD.as_bytes()), digest);

    let predicate = &raw["predicate"];
    assert_eq!("index.docker.io", predicate["registry"]);
    assert_eq!("library/agent", predicate["repository"]);
    assert_eq!("v1", predicate["tag"]);

    assert_eq!(
        PREDICATE_TYPE_PUBLICATION,
        annotations[ANNOTATION_PREDICATE_TYPE]
    );
    assert_eq!(raw["predicateType"], annotations[ANNOTATION_PREDICATE_TYPE]);
}

#[test]
fn test_predicate_type_annotation_is_not_trusted() {
    let (priv_, pub_) = ecdsa_pair();
    let annotations = signed(&priv_);

    let mut lying = annotations.clone();
    lying.insert(
        ANNOTATION_PREDICATE_TYPE.into(),
        "https://example.com/something-else/v1".into(),
    );
    let v = pub_.verify_annotations(&lying, PAYLOAD.as_bytes()).unwrap();
    assert_eq!(PREDICATE_TYPE_PUBLICATION, v.statement.predicate_type);
    assert!(v.statement.predicate_understood);

    let mut stripped = annotations.clone();
    stripped.remove(ANNOTATION_PREDICATE_TYPE);
    let v = pub_
        .verify_annotations(&stripped, PAYLOAD.as_bytes())
        .unwrap();
    assert_eq!(PREDICATE_TYPE_PUBLICATION, v.statement.predicate_type);
}

#[test]
fn test_attestation_verifiable_without_this_package() {
    let (priv_, _) = ed25519_pair();
    let annotations = signed(&priv_);

    let env = envelope_in(&annotations);
    let body = STANDARD.decode(&env.payload).unwrap();
    let sig = STANDARD.decode(&env.signatures[0].sig).unwrap();
    let sig = ed25519_dalek::Signature::from_slice(&sig).unwrap();

    let mut pae = format!(
        "DSSEv1 {} {} {} ",
        env.payload_type.len(),
        env.payload_type,
        body.len()
    )
    .into_bytes();
    pae.extend_from_slice(&body);
    let Some(Pub::Ed(vk)) = &priv_.public else {
        panic!("expected an Ed25519 key");
    };
    assert!(vk.verify(&pae, &sig).is_ok());
    // The signature is over the PAE, not over the bare body.
    assert!(vk.verify(&body, &sig).is_err());
}

#[test]
fn test_envelope_accepts_url_safe_base64() {
    let (priv_, pub_) = ecdsa_pair();
    let env = envelope_in(&signed(&priv_));
    let body = STANDARD.decode(&env.payload).unwrap();
    let sig = STANDARD.decode(&env.signatures[0].sig).unwrap();

    for (name, engine) in [
        ("raw std", STANDARD_NO_PAD),
        ("url", URL_SAFE),
        ("raw url", URL_SAFE_NO_PAD),
    ] {
        let reencoded = Envelope {
            payload: engine.encode(&body),
            payload_type: PAYLOAD_TYPE.into(),
            signatures: vec![Signature {
                key_id: String::new(),
                sig: engine.encode(&sig),
            }],
        };
        assert_eq!(body, pub_.verify_envelope(&reencoded).unwrap(), "{name}");
    }
}

#[test]
fn test_envelope_key_id_is_not_trusted() {
    let (priv_, pub_) = ecdsa_pair();
    let env = envelope_in(&signed(&priv_));

    let mut lying = env.clone();
    lying.signatures = vec![Signature {
        key_id: "not-our-key-id".into(),
        sig: env.signatures[0].sig.clone(),
    }];
    pub_.verify_envelope(&lying)
        .expect("a wrong keyid must not reject a valid signature");

    let mut forged = env.clone();
    forged.signatures = vec![Signature {
        key_id: priv_.fingerprint(),
        sig: STANDARD.encode(b"garbage"),
    }];
    assert_kind(pub_.verify_envelope(&forged), ErrorKind::InvalidSignature);

    let mut mixed = env.clone();
    mixed.signatures = vec![
        Signature {
            key_id: String::new(),
            sig: "not base64!".into(),
        },
        Signature {
            key_id: "someone-else".into(),
            sig: STANDARD.encode(b"garbage"),
        },
        env.signatures[0].clone(),
    ];
    pub_.verify_envelope(&mixed).unwrap();
}

#[test]
fn test_attestation_is_authenticated() {
    let payload = PAYLOAD.as_bytes();
    let (priv_, pub_) = ecdsa_pair();
    let annotations = signed(&priv_);

    // Tamper with the subject while keeping the signature.
    let mut forged = annotations.clone();
    let mut stmt = stmt_for(payload);
    stmt.subject = vec![Subject {
        name: "index.docker.io/attacker/agent:v1".into(),
        digest: subject_digest(payload),
    }];
    let body = stmt.marshal().unwrap();
    let mut env = envelope_in(&annotations);
    env.payload = STANDARD.encode(&body);
    forged.insert(
        ANNOTATION_ATTESTATION.into(),
        STANDARD.encode(serde_json::to_vec(&env).unwrap()),
    );
    assert_kind(
        verify_err(&pub_, &forged, payload),
        ErrorKind::InvalidSignature,
    );

    // Strip the attestation.
    let mut stripped = annotations.clone();
    stripped.remove(ANNOTATION_ATTESTATION);
    assert_kind(
        verify_err(&pub_, &stripped, payload),
        ErrorKind::NotProtected,
    );

    // An attestation validly signed for other content does not attest this one.
    let other = b"agents:\n  root:\n    model: other\n";
    let mut other_annotations = Annotations::new();
    protect(&priv_, &mut other_annotations, other, Mode::Sign).unwrap();
    assert_kind(
        verify_err(&pub_, &other_annotations, payload),
        ErrorKind::StatementMismatch,
    );
    verify_err(&pub_, &other_annotations, other).unwrap();

    // A foreign statement type is refused rather than guessed at.
    let mut alien = annotations.clone();
    let body = serde_json::to_vec(&json!({
        "_type": "https://example.com/NotAStatement/v1",
        "subject": subjects(&[TEST_REF]),
        "predicateType": PREDICATE_TYPE_PUBLICATION,
        "predicate": {},
    }))
    .unwrap();
    reseal(&priv_, &mut alien, &body);
    assert_kind(
        verify_err(&pub_, &alien, payload),
        ErrorKind::UnknownStatementType,
    );
}

#[test]
fn test_predicate_unknown_fields_still_verify() {
    let payload = PAYLOAD.as_bytes();
    let (priv_, pub_) = ecdsa_pair();
    let mut annotations = signed(&priv_);

    let body = serde_json::to_vec(&json!({
        "_type": STATEMENT_TYPE,
        "subject": subjects(&[TEST_REF]),
        "predicateType": PREDICATE_TYPE_PUBLICATION,
        "predicate": {
            "registry": "index.docker.io",
            "repository": "library/agent",
            "tag": "v1",
            "created": "2026-09-11T08:30:00Z",
            "builder": "docker-agent/9.9.9",
            "provenance": {"workflow": "release.yml"},
        },
    }))
    .unwrap();
    reseal(&priv_, &mut annotations, &body);

    let v = pub_.verify_annotations(&annotations, payload).unwrap();
    assert!(v.statement.predicate_understood);
    assert_eq!("2026-09-11T08:30:00Z", v.statement.predicate.created);
    assert_eq!("library/agent", v.statement.predicate.repository);
    assert_eq!(
        "\"docker-agent/9.9.9\"",
        v.statement.predicate.unknown["builder"]
    );
    assert_eq!(
        json!({"workflow": "release.yml"}),
        serde_json::from_str::<Value>(&v.statement.predicate.unknown["provenance"]).unwrap()
    );
    v.check_subject(TEST_REF).unwrap();

    // A known field carrying an unexpected type is opaque too, never fatal.
    let body = serde_json::to_vec(&json!({
        "_type": STATEMENT_TYPE,
        "subject": subjects(&[TEST_REF]),
        "predicateType": PREDICATE_TYPE_PUBLICATION,
        "predicate": {"registry": "index.docker.io", "tag": 3},
    }))
    .unwrap();
    reseal(&priv_, &mut annotations, &body);
    let v = pub_.verify_annotations(&annotations, payload).unwrap();
    assert_eq!("index.docker.io", v.statement.predicate.registry);
    assert!(v.statement.predicate.tag.is_empty());
    assert_eq!("3", v.statement.predicate.unknown["tag"]);
}

#[test]
fn test_predicate_unknown_type_is_not_fatal() {
    let payload = PAYLOAD.as_bytes();
    let (priv_, pub_) = ecdsa_pair();
    let mut annotations = signed(&priv_);

    let body = serde_json::to_vec(&json!({
        "_type": STATEMENT_TYPE,
        "subject": subjects(&[TEST_REF]),
        "predicateType": "https://docker.com/docker-agent/share/publication/v2",
        "predicate": {"shape": "we cannot know"},
    }))
    .unwrap();
    reseal(&priv_, &mut annotations, &body);

    let v = pub_.verify_annotations(&annotations, payload).unwrap();
    assert!(!v.statement.predicate_understood);
    assert!(v.statement.predicate.created.is_empty());
    assert!(v.to_string().contains("not understood"));
    v.check_subject(TEST_REF).unwrap();
    assert_kind(
        v.check_subject("attacker/agent:v1"),
        ErrorKind::SubjectMismatch,
    );
    assert_kind(
        verify_err(&pub_, &annotations, b"other"),
        ErrorKind::StatementMismatch,
    );
}

#[test]
fn test_statement_round_trip_preserves_unknown_predicate_fields() {
    let original = format!(
        r#"{{"_type":"https://in-toto.io/Statement/v1","subject":[{{"name":"index.docker.io/library/agent:v1","digest":{{"sha256":"{}"}}}}],"predicateType":"https://docker.com/docker-agent/share/publication/v1","predicate":{{"registry":"index.docker.io","future":"kept"}}}}"#,
        hex_digest(PAYLOAD.as_bytes())
    );
    let stmt = parse_statement(original.as_bytes()).unwrap();
    assert_eq!("\"kept\"", stmt.predicate.unknown["future"]);

    let remarshaled = stmt.marshal().unwrap();
    assert!(String::from_utf8_lossy(&remarshaled).contains(r#""future":"kept""#));

    let again = parse_statement(&remarshaled).unwrap();
    assert_eq!(stmt, again);
}

#[test]
fn test_attestation_check_subject() {
    let payload = PAYLOAD.as_bytes();
    let (priv_, pub_) = ecdsa_pair();
    let annotations = signed(&priv_);
    let v = pub_.verify_annotations(&annotations, payload).unwrap();

    for r in [TEST_REF, "library/agent:v1", "docker.io/library/agent:v1"] {
        v.check_subject(r).unwrap_or_else(|e| panic!("{r}: {e}"));
    }
    for r in [
        "library/agent:v2",
        "attacker/agent:v1",
        "ghcr.io/library/agent:v1",
    ] {
        assert_kind(v.check_subject(r), ErrorKind::SubjectMismatch);
    }
    v.check_subject("not a reference").unwrap();

    // Nothing signed, nothing to check.
    let key = must_parse(SECRET);
    let mut encrypted = Annotations::new();
    protect(&key, &mut encrypted, payload, Mode::Encrypt).unwrap();
    let ev = key.verify_annotations(&encrypted, payload).unwrap();
    assert!(ev.statement.subject_name().is_empty());
    ev.check_subject("anything/at:all").unwrap();
}

#[test]
fn test_statement_multiple_subjects() {
    let (priv_, pub_) = ed25519_pair();
    let mut annotations = signed(&priv_);

    let body = serde_json::to_vec(&json!({
        "_type": STATEMENT_TYPE,
        "subject": subjects(&["index.docker.io/library/agent:v1", "ghcr.io/library/agent:v1"]),
        "predicateType": PREDICATE_TYPE_PUBLICATION,
        "predicate": {"registry": "index.docker.io"},
    }))
    .unwrap();
    reseal(&priv_, &mut annotations, &body);

    let v = pub_
        .verify_annotations(&annotations, PAYLOAD.as_bytes())
        .unwrap();
    v.check_subject("library/agent:v1").unwrap();
    v.check_subject("ghcr.io/library/agent:v1").unwrap();
    assert_kind(
        v.check_subject("quay.io/library/agent:v1"),
        ErrorKind::SubjectMismatch,
    );
}

#[test]
fn test_statement_fields() {
    let data = PAYLOAD.as_bytes();
    let stmt = new_statement(
        "gtardif/myagent:v3",
        data,
        Utc.with_ymd_and_hms(2026, 9, 11, 8, 30, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(STATEMENT_TYPE, stmt.type_);
    assert_eq!(PREDICATE_TYPE_PUBLICATION, stmt.predicate_type);
    assert_eq!("index.docker.io/gtardif/myagent:v3", stmt.subject_name());
    assert_eq!("index.docker.io", stmt.predicate.registry);
    assert_eq!("gtardif/myagent", stmt.predicate.repository);
    assert_eq!("v3", stmt.predicate.tag);
    assert_eq!(format!("sha256:{}", hex_digest(data)), stmt.digest());
    assert_eq!("2026-09-11T08:30:00Z", stmt.predicate.created);

    // Creation dates are normalized to UTC.
    let east = FixedOffset::east_opt(5 * 3600).unwrap();
    let stmt = new_statement(
        "gtardif/myagent:v3",
        data,
        east.with_ymd_and_hms(2026, 9, 11, 13, 30, 0).unwrap(),
    )
    .unwrap();
    assert_eq!("2026-09-11T08:30:00Z", stmt.predicate.created);

    // A digest reference has no tag.
    let stmt = new_statement(
        &format!("gtardif/myagent@sha256:{}", hex_digest(data)),
        data,
        Utc::now(),
    )
    .unwrap();
    assert!(stmt.predicate.tag.is_empty());
    assert_eq!("gtardif/myagent", stmt.predicate.repository);

    assert!(new_statement("not a reference", data, Utc::now()).is_err());
}

#[test]
fn test_statement_must_describe_data() {
    let key = must_parse(SECRET);
    let mismatched = stmt_for(b"some other content");
    assert_kind(
        key.protect(
            &mut Annotations::new(),
            PAYLOAD.as_bytes(),
            &mismatched,
            Mode::Sign,
        ),
        ErrorKind::StatementMismatch,
    );
}

#[test]
fn test_parse_statement_strict_envelope() {
    let digest = hex_digest(PAYLOAD.as_bytes());
    let valid = format!(
        r#"{{"_type":"https://in-toto.io/Statement/v1","subject":[{{"name":"a:b","digest":{{"sha256":"{digest}"}}}}],"predicateType":"x","predicate":{{}}}}"#
    );
    parse_statement(valid.as_bytes()).unwrap();

    let subject_list = format!(r#"[{{"name":"a:b","digest":{{"sha256":"{digest}"}}}}]"#);
    let cases = [
        ("empty", String::new()),
        ("truncated", "{".into()),
        ("array", "[]".into()),
        (
            "unknown top field",
            valid.replacen(r#""predicate":{}"#, r#""predicate":{},"extra":true"#, 1),
        ),
        (
            "unknown subj field",
            valid.replacen(r#""name":"a:b""#, r#""name":"a:b","extra":1"#, 1),
        ),
        ("no subject", valid.replacen(&subject_list, "[]", 1)),
        ("no subject name", valid.replacen(r#""name":"a:b","#, "", 1)),
        (
            "no digest",
            valid.replacen(
                &format!(r#""digest":{{"sha256":"{digest}"}}"#),
                r#""digest":{}"#,
                1,
            ),
        ),
        (
            "foreign digest only",
            valid.replacen(
                &format!(r#""sha256":"{digest}""#),
                &format!(r#""sha512":"{digest}""#),
                1,
            ),
        ),
        ("short digest", valid.replacen(&digest, "abcd", 1)),
        (
            "non-hex digest",
            valid.replacen(&digest, &"z".repeat(64), 1),
        ),
        (
            "wrong type",
            valid.replacen(STATEMENT_TYPE, "https://example.com/v1", 1),
        ),
    ];
    for (name, raw) in cases {
        assert!(parse_statement(raw.as_bytes()).is_err(), "{name}: {raw}");
    }
}

#[test]
fn test_parse_envelope_malformed() {
    let cases = [
        ("empty", String::new()),
        ("truncated", "{".into()),
        (
            "unknown field",
            format!(
                r#"{{"payload":"e30=","payloadType":"{PAYLOAD_TYPE}","signatures":[{{"sig":"AA"}}],"extra":1}}"#
            ),
        ),
        (
            "wrong type",
            r#"{"payload":"e30=","payloadType":"application/json","signatures":[{"sig":"AA"}]}"#
                .into(),
        ),
        (
            "no payload type",
            r#"{"payload":"e30=","signatures":[{"sig":"AA"}]}"#.into(),
        ),
        (
            "no signatures",
            format!(r#"{{"payload":"e30=","payloadType":"{PAYLOAD_TYPE}","signatures":[]}}"#),
        ),
        (
            "null signatures",
            format!(r#"{{"payload":"e30=","payloadType":"{PAYLOAD_TYPE}"}}"#),
        ),
        (
            "signature is str",
            format!(r#"{{"payload":"e30=","payloadType":"{PAYLOAD_TYPE}","signatures":"AA"}}"#),
        ),
    ];
    for (name, raw) in cases {
        match parse_envelope(raw.as_bytes()) {
            Err(e) => assert!(e.is(ErrorKind::MalformedAttestation), "{name}: {e}"),
            Ok(env) => panic!("{name}: parsed {env:?}"),
        }
    }

    // A malformed payload is caught at verification, not at parse time.
    let key = must_parse(SECRET);
    let env = parse_envelope(
        format!(
            r#"{{"payload":"not base64!","payloadType":"{PAYLOAD_TYPE}","signatures":[{{"sig":"AA"}}]}}"#
        )
        .as_bytes(),
    )
    .unwrap();
    assert_kind(key.verify_envelope(&env), ErrorKind::MalformedAttestation);
}
