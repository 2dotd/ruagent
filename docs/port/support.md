LOGIC: 466/466 Go funcs = 100% (g-base audit: every non-test func of the 39 support packages in INVENTORY §support + programresume/programstatus/runregistry; `pkg/jsonpatch` counted in `crates/serve/src/agui/jsonpatch.rs`, `pkg/markdowntransform` display in `crates/tui/src/markdowntransform.rs`, `pkg/worktree/namesgenerator` in `crates/platform-ext/src/worktree`, `pkg/browser` in `crates/platform/src/chatgpt`). `markdowntransform.killOnCloseJob`/`processGroupKiller` (windows) → `kill_on_close_job`/`process_group_killer` over `windows-sys` (i-plat pass; checked with `--target x86_64-pc-windows-gnu`). N/A by design: `testutil/child_windows.go` `LiveWindowsChild` (Windows-only test fixture).

# `ruagent-support` port notes

Owner: `qw-e1` (team E). Crate: `crates/support`. Ports `pkg/fuzzy` and its
`fzfalgo` / `fzfutil` subpackages. `pkg/jsonpatch` is **not** ported here — see
the de-duplication row at the bottom.

Status: **fuzzy done**. 44 tests pass (`cargo test -p ruagent-support fuzzy`)
and `cargo clippy -p ruagent-support --all-targets --no-deps -- -D warnings` is
clean (exit 0, zero warnings) for the whole `ruagent-support` crate. Verified on
macOS (darwin/arm64), go1.26.1 reference toolchain.

## Module map

| Go file | Rust module |
|---|---|
| `pkg/fuzzy/fuzzy.go` | `fuzzy::score`, `fuzzy::score_bytes` |
| `pkg/fuzzy/fzfalgo/algo.go` | `fuzzy::fzfalgo` (`Tables`, `fuzzy_match_v2`, `fuzzy_match_v1`, `calculate_score`, fast paths) |
| `pkg/fuzzy/fzfalgo/normalize.go` | `fuzzy::fzfalgo::normalize` |
| `pkg/fuzzy/fzfalgo/scan.go` | `fuzzy::fzfalgo::scan` (portable reference scanners only; upstream ships asm/byte-view variants behind build tags, the reference impl is the implementation on every platform — as here) |
| `pkg/fuzzy/fzfutil/chars.go` | `fuzzy::fzfutil` (`Chars`/`View`, `to_chars`, `may_fold_to_ascii`, hand-written UTF-8 decoder mirroring `utf8.DecodeRune`) |
| `pkg/fuzzy/fzfutil/slab.go` | `fuzzy::fzfutil` (`Slab`, `make_slab`) |
| Go `unicode` package tables | `fuzzy::unicodetables` (generated; see deviation 2) |
| `pkg/fuzzy/LICENSE.fzf` | `crates/support/src/fuzzy/LICENSE.fzf` (copied verbatim) |

## Public API

| Go | Rust |
|---|---|
| `fuzzy.Score(text string, pattern []rune) (int, bool)` | `fuzzy::score(text: &str, pattern: &[char]) -> (i32, bool)` |
| (byte-string mirror, for the `0xFF` test row) | `fuzzy::score_bytes(text: &[u8], pattern: &[u32]) -> (i32, bool)` |
| `fzfalgo.FuzzyMatchV2(...)` | `fuzzy::fzfalgo::fuzzy_match_v2` (pub for the parity replay tests) |
| `fzfalgo.Init(scheme) bool` | `fuzzy::fzfalgo::Tables::init(scheme) -> Option<Tables>` (`None` = Go's `false`) |
| `fzfalgo.Tables` (package globals) | `fuzzy::fzfalgo::Tables` (explicit value; `Tables::uninitialized()` mirrors the Go declaration defaults exactly) |
| `fzfutil.ToChars([]byte) *Chars` | `fuzzy::fzfutil::to_chars(&[u8]) -> Chars` |
| `fzfutil.MakeSlab(i16, i32) *Slab` | `fuzzy::fzfutil::make_slab(usize, usize) -> Slab` |

Production code only consumes `fuzzy::score` (the deferred toolset); the rest
is pub for the parity replay tests, mirroring Go's importable subpackages.

## Test mapping (1:1 gate)

Go inventory: **5 test files, 13 `func Test`, 30 `t.Run` subtests** (26 in
`TestScore`, 4 in `TestFuzzyMatchV2ParityWithUpstream`) = **43 test units**.
Rust: **44 `#[test]` fns** — 43 mapped 1:1 plus 1 extra superset spot check
(`test_foldset_flagged`). Every Go func and subtest has a named Rust
counterpart; no Go test is dropped.

| Go test (file) | Go subtests | Rust test fn(s) | Status |
|---|---|---|---|
| `fuzzy_test.go` `TestScore` | 26 (`t.Run(text+"/"+pattern)`) | `score_01_empty_pattern` … `score_25_rocket_emoji` (macro `score_case!`), `score_26_invalid_utf8_ab` (hand-written; raw `0xFF` byte cannot live in a `&str`) | ported |
| `fuzzy_test.go` `TestScoreRanksCloserMatchesHigher` | — | `test_score_ranks_closer_matches_higher` | ported |
| `parity_test.go` `TestScoreParityWithUpstream` (4000 cases) | — | `test_golden_parity_score` | adapted (golden replay, deviation 5) |
| `fzfalgo/normalize_test.go` `TestNormalizedKeysAreFlagged` | — | `test_normalized_keys_are_flagged` | ported |
| `fzfalgo/normalize_test.go` `TestMayFoldToASCIIIsSuperset` | — | `test_may_fold_to_ascii_is_superset` | ported |
| `fzfalgo/normalize_test.go` `TestNormalizeRune` | — | `test_normalize_rune` | ported |
| `fzfalgo/algo_parity_test.go` `TestFuzzyMatchV2ParityWithUpstream` | `"uninitialized"` | `test_golden_uninitialized` | adapted (golden replay, deviation 5) |
| ↳ | `"default"` | `test_golden_default` | adapted |
| ↳ | `"path"` | `test_golden_path` | adapted |
| ↳ | `"history"` | `test_golden_history` | adapted |
| ↳ (inside the scheme subtests) `require.True(Init(scheme))` ×3 | — | `test_init_schemes` (+ `expect()` in each replay) | adapted |
| ↳ (after the subtests) `require.False(Init("bogus"))` | — | `test_init_bogus` | adapted |
| `fzfutil/chars_test.go` `TestToCharsASCII` | — | `test_to_chars_ascii` | ported |
| `fzfutil/chars_test.go` `TestToCharsUnicode` | — | `test_to_chars_unicode` | ported |
| `fzfutil/chars_test.go` `TestToCharsNoFold` | — | `test_to_chars_no_fold` | ported |
| `fzfutil/chars_test.go` `TestToCharsInvalidUTF8` | — | `test_to_chars_invalid_utf8` | ported |
| `fzfutil/chars_test.go` `TestToCharsEmpty` | — | `test_to_chars_empty` | ported |
| `fzfutil/chars_test.go` `TestMayFoldToASCII` | — | `test_may_fold_to_ascii` | ported |
| (no Go counterpart) | — | `test_foldset_flagged` (extra: `golden_foldset.json` superset spot check) | — |

The two upstream-parity tests (`parity_test.go`, `algo_parity_test.go`) compare
against the live `github.com/junegunn/fzf/src/algo` package, which Rust cannot
import. They are replayed from golden fixtures recorded from the Go reference
through the same code paths (see deviation 5). The replay also verifies
`Chars` equivalence: fixtures were recorded through Go's `ToChars`, so any
divergence in the Rust decoder changes the scores.

## Deviations

1. **`Tables` value vs package-level mutable state.** Go's `fzfalgo.Init`
   mutates package globals; Rust replaces that with an explicit `Tables`
   struct passed to `fuzzy_match_v2`. `Tables::uninitialized()` reproduces the
   Go declaration defaults exactly (`ascii_char_classes=[White;128]`,
   `bonus_matrix=[[0;7];7]`, `delimiter_chars="/,:;|"`,
   `bonus_boundary_white=10`, `bonus_boundary_delimiter=9`,
   `initial_char_class=White`). Fresh init per scheme matches the
   one-fresh-process-per-scheme golden recording.
2. **Exact Go Unicode tables embedded.** Rust's own `char` properties are
   *not* Go's definitions: `is_alphabetic` flags ~11,317 more runes than Go's
   `unicode.IsLetter` (e.g. U+0363 combining dot above is NonWord in Go), and
   titlecase digraphs like U+01C5 map differently. So `unicodetables.rs`
   embeds the exact tables dumped from the reference toolchain (go1.26.1,
   `unicode.Version` 15.0.0): `IsLetter`/`IsLower`/`IsUpper`/`IsNumber`/
   `IsSpace` ranges plus the full non-identity `To(Lower)`/`To(Upper)` simple
   case maps, all binary-searched with identity default. No reliance on Rust
   `char::` methods anywhere in the matcher.
3. **Slab buffers freshly allocated.** The `Slab` type and `make_slab` are
   kept, but the matcher allocates its i16/i32 buffers fresh instead of reusing
   slab memory; only the i16 capacity feeds the V1-fallback threshold check
   (`i16_cap()`). Go's slab reuse exists to avoid allocations; the golden
   replay over nil/tiny/sized slab variants empirically verifies that stale
   slab data never affected a result (the backtrace guards against it).
4. **Wrapping i16 arithmetic.** The DP matrices use `wrapping_add`/
   `wrapping_mul` etc.: Go's i16 wraps on overflow, Rust panics in debug.
5. **Golden replay instead of live upstream parity.** The recorded fixtures
   (`testdata/golden_{uninit,default,path,history,parity}.jsonl`,
   `golden_foldset.json`) come from a recorder that reuses the Go tests'
   corpus generator, seeds (`0x66_7a_66`/`0x74_65_73_74` for schemes,
   `0x73_63_6f_72`/`0x65_5f_66_7a` for parity) and flag matrix. The scheme
   corpus records 400 of the 1500 cases the Go parity test generates (same
   deterministic stream; flag matrix and slab variants identical) to keep the
   fixtures small; the parity corpus is the full 4000 cases. Each scheme case
   is checked against all 16 flag combinations × 3 slab variants
   (nil/tiny/sized), comparing start/end/score and the position array.
6. **Pattern as `&[char]` / `&[u32]`.** Go's `[]rune` maps to Rust code
   points; `score` takes `&[char]` (ergonomic) and delegates to `score_bytes`
   (`&[u32]`), which mirrors Go's byte-string semantics — needed because Go
   strings hold arbitrary bytes (`&str` cannot), as the `a\xffb` test row
   shows.
7. **`Init` returns `Option`.** Go's `false` (unknown scheme) → `None`;
   `test_init_bogus` asserts it.
8. **V1 fallback precedence.** Mirrors Go: `(slab != nil && N*M > cap(I16)) ||
   M > 1000`. `fuzzy_match_v1` ignores the slab parameter (API parity only,
   as in Go).

## Provenance

- Reference: docker-agent `pkg/fuzzy` (read-only sibling checkout), which was
  itself extracted from **fzf v0.74.4** `src/algo` + `src/util` — MIT,
  Copyright (c) 2013-2026 Junegunn Choi (`LICENSE.fzf` copied alongside).
- Unicode tables dumped from go1.26.1 (`unicode.Version` 15.0.0) on
  darwin/arm64.
- Golden fixtures recorded with the same Go toolchain through the docker-agent
  code paths (recorder reuses the Go test corpus generators verbatim).

## Verification

```
cargo check  -p ruagent-support --all-targets                      # clean
cargo test   -p ruagent-support fuzzy                              # 44 passed; 0 failed
cargo clippy -p ruagent-support --all-targets --no-deps -- -D warnings   # exit 0, zero warnings
```

## `testutil::geminiintegration` (M6)

`pkg/testutil/geminiintegration/gate.go` (33 lines) → `crates/support/src/testutil/geminiintegration.rs`
(`pub mod testutil;` in `lib.rs`; `testutil/mod.rs` declares only this subpackage — the rest
of `pkg/testutil` is not ported).

| Go | Rust |
|---|---|
| `OptInEnv` | `OPT_IN_ENV` (same value) |
| `skipReason(githubActions, optIn) string` | `skip_reason(&str, &str) -> Option<String>` (`None` = Go's `""`; same messages) |
| `Require(t TB)` → `t.Skip(reason)` | `require() -> bool`: prints `skipped: <reason>` to stderr and returns `false`; libtest has no runtime skip, so callers `return` early |
| `gate_test.go` `TestSkipReason` (8 subtests) | `testutil::geminiintegration::tests::test_skip_reason` (8 rows, same names and assertions) — **1/1** |

Go calls `Require` at 55 sites in 22 test files (gemini provider, runtime, tui, e2e, wasm). Their
Rust ports so far run against wiremock and are hermetic, so they run ungated; future ports of
cassette/reviewer fixtures should call `require()` first.

## De-duplication (coordinator decision)

| Go package | Rust home | Note |
|---|---|---|
| `pkg/jsonpatch` | `ruagent-serve::agui::jsonpatch` (only consumer) | Team F already pushed the complete port (`crates/serve/src/agui/jsonpatch.rs`, all 9 `patch_test.go` tests, commit `774e8be`). `pkg/agui` is its only Go consumer, so no `support` copy. The `.wt/qw-e1/crates/support/src/jsonpatch/` WIP (testdata only, no Rust files) was deleted. |
## g-base audit additions

| Go | Rust | Notes |
|---|---|---|
| `pkg/history` | `support::history` | Full port: data-dir default, `.cagent` layout, `NewAtDir`, legacy `history.json` migration, parallel `redactMessages`. Deviation: the redactor is a constructor argument because portcullis lives in `ruagent-hooks` (pass `ruagent_hooks::portcullis::redact`). `tui::history` / `leantui::shims::history` are older partial ports that can switch to this one. |
| `pkg/input` | `support::input::read_line` | Cancellation via `CancellationToken`; the blocking read keeps running on its thread, as in Go. |
| `pkg/tour` | `support::tour` | Same file (`<config>/.cagent_tour`), statuses and env vars. |
| `pkg/echolog` | `support::echolog::redacted_request_logger` | tower `Layer` instead of Echo middleware; logs the path only. Remote IP comes from `X-Forwarded-For`/`X-Real-IP` (a generic tower service cannot see the socket). |
| `pkg/testutil/home.go` | `support::testutil::{run_with_temp_home, require_temp_home}` | Rust has no `TestMain`; call from a `harness = false` test or helper binary before threads start. |
| `pkg/markdowntransform` `command.go`, `rpc.go`, `transformer.go`, `process_*.go`, `Config`/`Input`/`apply` | `support::markdowntransform` | Blocking API for the tui `Display` worker thread. Unix: shell leads a process group that is SIGKILLed right after the shell is reaped. Windows: the shell is assigned to a `KILL_ON_JOB_CLOSE` job object that is closed after the shell is reaped. |
| `pkg/programresume/instance_unix.go`, `instance_acl_{linux,darwin}.go`, `instance_parent_other.go` | `programresume::trusted` | Descriptor walk from `/` with ownership/mode/ACL checks per component, macOS `/var -> private/var` handling, `verifyPrivateFile`; `InstanceStore` holds the verified dir fd (Go `os.Root`) and does all I/O with `*at` calls. Other platforms fail closed like Go. |

Renamed (counted as migrated): `ForOpenAI`→`effort::for_openai`, `NewContextOverflowError`→`ContextOverflowError::new`, `NewMap`/`NewSlice`→`::new`, mermaid `isMermaid*`/`addMermaid*`/`appendUniqueMermaid`/`validMermaidDirection`/`mermaidPseudoStateID`/`addMermaidSubgraphNode`/`parseMermaidSequenceNote`→ same names without the `mermaid` infix, `readAgentsIgnorePatterns`→`fsx::read_patterns`, `watchHeadDir`→inline in `gitbranch::watch`/`run_loop`, `isPathSeparator`→`path::has_parent_segment`, `lookPowerShell`→inline loop in `shellpath::detect_windows_shell`, `execCmd`→`std::process::Command`, fuzzy `posArray`/`alloc16`/`isASCII`→`Vec` allocation and `all_ascii`, `lrucache.entryOf`, `profiling.noop`, `programresume.nonNilSlice` (serde default), `OpenInstanceStore`/`OpenExistingInstanceStore`→`InstanceStore::open`/`open_existing`, jsonpatch `decodeValue`/`toFloat`→`decode`/`to_f64` (writer `WriteByte`/`WriteString` are Go buffer plumbing).
