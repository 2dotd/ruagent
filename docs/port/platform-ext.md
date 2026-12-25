# ruagent-platform-ext port (ru-runtime-loop modules)

Crate: `crates/platform-ext`. This ledger covers only the modules owned by `ru-runtime-loop`: `content`, `gateway`, `remote`, `protect`. `promptfiles`, `snapshot`, `skills`, `evaluator`, `attachment` belong to `ru-hooks`; `toolinstall` predates this round.
Also owned: `crates/platform/src/httpclient/ssrf.rs` (SSRF dial guard, 9 tests).

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/content` (`store.go`, `artifact.go`) | `content`, `content::image` | done |
| `pkg/gateway` (`types.go`, `catalog.go`) | `gateway` | done |
| `pkg/remote` (`pull.go`, `push.go`) | `remote` (+ `remote::name` for the go-containerregistry `name` subset, `remote::registry` for the OCI distribution client) | done |
| `pkg/remote/transport.go` | not ported | deviation: Docker Desktop proxy transport (`desktop/transport`) is not ported; requests go direct |
| `pkg/protect` | none | **pending**: not started (stopped by FINISH.md). See hand-off below |

## Public API (for `ru-configload` seams)

- `content::Store`: `new()`, `with_base_dir(dir)`, `store_artifact(&Image, ref)`, `get_artifact_image`, `get_artifact_path`, `get_artifact_metadata`, `get_artifact`, `list_artifacts`, `delete_artifact`, `resolve_identifier`; `content::validate_digest`; `ArtifactMetadata`, `ContentError`.
- `gateway`: `server_spec(ctx, name)`, `required_env_vars(ctx, name)`, `parse_server_ref`, `prefetch(ctx)`, `Loader::{new, new_static, with_fetch}`, `with_loader(ctx, loader)`, `fetch_and_cache[_from]`, `load_from_disk`/`save_to_disk`; types `Server`, `Remote`, `Secret`, `CachedCatalog`.
- `remote`: `pull(ctx, ref, force, &Options) -> digest`, `push(ctx, ref, &Options)`, `fully_qualified_reference`, `is_digest_reference`, `Options { store, keychain, insecure, http }`, `Session`, `Keychain` (`DockerConfigKeychain`, `StaticKeychain`), `parse_reference`/`Reference`.

## Tests

| Module | Tests | Notes |
|---|---|---|
| `content` | 10 | Go `store_test.go` cases |
| `gateway` | 12 | ETag cache, stale cache on failed refresh, server lookup |
| `remote` | 13 (11 in `tests.rs`, 2 in `registry.rs`) | wiremock fake registry |
| `platform::httpclient::ssrf` | 9 | in `crates/platform` |

Skipped Go tests in `pkg/remote`: `TestMain`/`TestTempHomeIsolation` (Go test harness), `TestPullIntegration` (needs a live registry), `TestSessionFewerRequestsThanCraneCalls` and `TestSessionDigestResolvesPlatformIndex` (crane request-counting and platform index resolution; index resolution is not ported), `TestStoreArtifactCredentialFallbackOnLayerDownload` is covered by `credential_fallback_for_401_403_429`.

Validation: `cargo test -p ruagent-platform-ext` via `scripts/cargo-gate.ps1`. clippy/fmt not run (not installed on this machine).

## Hand-off: `protect` (pending)

Not started in Rust. When resumed:
- Go files: `key.go`, `sign.go`, `encrypt.go`, `attestation.go`, `annotations.go`; tests `protect_test.go`, `attestation_test.go`.
- Approved crates (brief): rsa 0.9, p256/p384/p521 0.13, ed25519-dalek 2, ssh-key 0.6, hmac, hkdf, aes-gcm, pkcs8/spki/pkcs1/sec1, subtle. They were added to `Cargo.toml` and removed again because nothing uses them yet.
- Cross-check plan: a small Go program in a `testdata/gogen` module (with `replace github.com/docker/docker-agent => <path>`) that calls the real `protect` package to emit fixtures (keys in every encoding, signatures, encrypted blobs, annotations) and to verify Rust-produced ones. `go list ./pkg/protect` works on this machine (Go 1.26 with auto toolchain).
- Format details to match: DSSE PAE `"DSSEv1 <len> <type> <len> <body>"`; AEAD AAD `"docker-agent/agent-yaml/v1\0encrypt\0<alg>\0"`; HKDF-SHA256 with no salt, info `"docker-agent/aes-256-gcm"` or `"docker-agent/ecies" || ephPub || recipientPub`; GCM blob `nonce(12) || ct`; RSA-OAEP-SHA256 label `"rsa-oaep-sha256-aes-256-gcm"`; PSS salt = hash length; ECDSA signatures ASN.1 DER; ECIES uses uncompressed SEC1 points.

## Risks

- RUSTSEC-2023-0071 (rsa crate, Marvin timing side channel on decryption) applies once `protect` uses `rsa` for OAEP decryption. Must be noted again when `protect` lands.
