# ru-eval

**Owns:** `crates/eval/**` (new, `ruagent-eval`), `crates/sandbox/**` (new, `ruagent-sandbox`), `docs/port/eval.md`, `docs/port/sandbox.md`.

**Port (Go, `../docker-agent/pkg/`):** `sandbox`, `sandbox/kit`, `evaluation`. About 6.1k LOC, 240 Go test functions. The full brief is the `ru-eval` section of `docs/port/WAVES.md`; read it.

**Order:** `sandbox` (small, argv-level tests), `sandbox::kit`, then `evaluation` (build, run, judge, report).

**Shell-outs:** both packages run `docker` and the `sbx` CLI. Put every invocation behind a `CommandRunner` trait and assert argv in tests. No Docker in unit tests. `pkg/docker/portcullis` has no Rust equivalent: stub it behind a trait.

**Reuse:** `crates/runtime` session store, `crates/platform-ext` (`skills`, `promptfiles`, `toolinstall`, `evaluator` pieces), `crates/support`, `crates/config`. `crates/configload` is being written by `ru-configload`; depend on `crates/config` types until it lands.

**Compatibility:** eval result JSON and report format must keep Go field names and order. Compare against Go `testdata/` outputs. Stage host files in `tempfile` dirs only.

**Done when:** ledgered Go tests ported or adapted; tests, clippy and fmt clean for both crates.
