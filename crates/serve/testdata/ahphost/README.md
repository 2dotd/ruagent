# AHP wire fixtures

Vendored JSON fixtures for the `ahphost` port (`crates/serve/src/ahphost/`).

## Upstream

- Repo: `github.com/microsoft/agent-host-protocol`
- Go module: `github.com/microsoft/agent-host-protocol/clients/go`, pinned to
  tag **`v1.1.0`** (module cache:
  `~/go/pkg/mod/github.com/microsoft/agent-host-protocol/clients/go@v1.1.0/`)
- License: MIT, `Copyright (c) Microsoft Corporation. All rights reserved.`
  (see `LICENSE` here — kept verbatim from the upstream tarball)

## Contents

| Dir | Upstream dir (v1.1.0 tarball) | Fixtures | Loaded by |
|---|---|---|---|
| `types-round-trips/` | `types/test-cases/round-trips/` | 113 + `KNOWN-FIDELITY-GAPS.md` | `src/ahphost/types/tests.rs` `round_trip_corpus` |
| `reducers/` | `types/test-cases/reducers/` | 351 | none yet — `src/ahphost/reduce/` implementation pending; commit this dir together with the tests that load it |

## Refreshing

Fetch the version-matched tag tarball and copy the dirs:

```sh
curl -sL https://codeload.github.com/microsoft/agent-host-protocol/tar.gz/refs/tags/v1.1.0 | tar xz
cp agent-host-protocol-1.1.0/types/test-cases/round-trips crates/serve/testdata/ahphost/types-round-trips
cp agent-host-protocol-1.1.0/types/test-cases/reducers  crates/serve/testdata/ahphost/reducers
```

Do NOT refresh from `main`: the `main`-branch round-trip corpus (149 fixtures)
has drifted past the v1.1.0 decode switch (5 extra types). A refresh requires
extending `decode_and_reencode` in `src/ahphost/types/tests.rs` to match the
new harness. Provenance details: `docs/port/serve-ahphost.md`
("Fixture provenance & licensing").