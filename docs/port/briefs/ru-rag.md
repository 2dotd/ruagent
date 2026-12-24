# ru-rag

**Owns:** `crates/rag/**` (new crate, create `Cargo.toml` with explicit dep versions, name `ruagent-rag`), `docs/port/rag.md`.

**Port (Go, `../docker-agent/pkg/`):** `rag`, `rag/chunk`, `rag/database`, `rag/embed`, `rag/fusion`, `rag/rerank`, `rag/strategy`, `rag/treesitter`, and `tools/builtin/rag` (as `rag::tools`). `rag/types` and `rag/prompts` are already in `crates/model`; reuse them. About 7.4k LOC, 140 Go test functions. The full brief is the `ru-rag` section of `docs/port/WAVES.md`; read it.

**Order:** `chunk`, `database`, `fusion`, `embed`, `rerank`, `strategy` (BM25 first, then vector), `rag` manager, `rag::tools`.

**Crates:** `rusqlite` (bundled), `notify`, `globset`, `tree-sitter` + `tree-sitter-go`, `tokio` JoinSet/Semaphore.

**Risks to handle (details in WAVES.md):** BM25/RRF/cosine formulas must match Go numerically. `rag/treesitter` parses Go source; record any chunk boundary differences as deviations. Keep an in-memory database for tests and wasm.

**Dependencies:** `crates/model` (Embedding/Rerank providers), `crates/tools`, `crates/configload` (still being written; depend on `crates/config` types only until it lands), `crates/platform`. Tests use fake providers.

**Tests:** port all 140 Go tests; synctest ones with `#[tokio::test(start_paused = true)]`.

**Done when:** ledger complete; tests, clippy and fmt clean; the `rag` toolset constructor is ready for `crates/teamloader` to register (tell the coordinator the signature).
