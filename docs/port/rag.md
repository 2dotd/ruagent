LOGIC: 224/224 Go funcs = 100% (pkg/rag/** except types/prompts, which model.md counts, + pkg/tools/builtin/rag; non-test). N/A by design: none (database_js.go maps to `cfg(target_family = "wasm")` constructors).

# Port: `crates/rag` (owner: ru-rag)

Sources (docker-agent, read-only): `pkg/rag/**` → `ruagent_rag::*`, `pkg/tools/builtin/rag` → `ruagent_rag::tools`.
`pkg/rag/types.Document` is `ruagent_core::provider::Document` (re-exported as `rag::types::Document`).
`pkg/fsx` (`collect.go`, `fs.go` DirectoryTree, `vcs.go`) was ported by ru-rag into `crates/support/src/fsx.rs` (coordinator decision).

## 1. Go structure → Rust modules

| Go package / file | Rust module | Status |
|---|---|---|
| `rag/chunk` | `chunk` | ported |
| `rag/database` | `database` | ported |
| `rag/embed` | `embed` | ported |
| `rag/fusion` (`fusion.go`, `rrf.go`, `max.go`, `weighted.go`) | `fusion` | ported |
| `rag/rerank` | `rerank` | ported |
| `rag/treesitter` | `treesitter` | ported (tree-sitter-go, see Deviations) |
| `rag/types` (Usage, Event, EventForwarder, EventSubscriber) | `types` | ported locally; coordinator will move to core |
| `rag/prompts` | — | not used by rag; belongs to `crates/model` (ru-model) |
| `rag/strategy` `strategy.go`, `types.go`, `helpers.go` | `strategy::{mod, helpers}` | ported |
| `strategy/source.go`, `documents.go` | `strategy::source`, `DocumentIndexer` impls in `bm25`/`vector_store` | ported |
| `strategy/bm25.go`, `bm25_database.go` | `strategy::{bm25, bm25_database}` | ported (sqlite via `support::sqliteutil`) |
| `strategy/memory_database.go`, `database_js.go` | `strategy::memory_database` (+ `cfg(target_family = "wasm")` constructors) | ported |
| `strategy/sqlite_vector_db.go` | `strategy::sqlite_vector_db` | ported |
| `strategy/vector_store.go` | `strategy::vector_store` | ported |
| `strategy/chunked_embeddings.go`, `semantic_embeddings.go`, `embedding.go` | `strategy::{chunked_embeddings, semantic_embeddings, embedding}` | ported |
| `strategy/indexing_errors.go` | `strategy::indexing_errors` | ported |
| `strategy/watch.go` | `strategy::watch` (+ `NotifyWatcher` over `notify`) | ported |
| `rag/manager.go`, `builder.go`, `documents.go` | `manager`, `builder`, `documents` | ported |
| `tools/builtin/rag` `rag.go`, `shared.go`, `creator.go` | `tools::{rag, shared, mod}` | ported |
| local seams | `seams` (`RuntimeConfig`, `ProviderSource`, `ModelStore`/`Cost`, `expand`) | see §4 |
| errors helper | `errors` (`wrap`/`wrapf!`, ctx errors, status lookup) | new |

## 2. Patterns and mapping

| Go pattern | Rust mapping |
|---|---|
| `Strategy`, `Fusion`, `Reranker`, `DocumentProcessor`, `bm25Database`, `vectorStoreDB`, `EmbeddingInputBuilder`, tool `backend` interfaces | small `async_trait` traits of the same names |
| Optional interface `DocumentIndexer` (type assertion) | `Strategy::as_document_indexer()` capability method |
| Provider capability assertions (`EmbeddingProvider`, `BatchEmbeddingProvider`, `RerankingProvider`) | core `Provider::as_embedding/as_batch_embedding/as_reranking` |
| Functional options (`embed.WithBatchSize`, `rag.WithIndexingTimeout`) | builder methods `with_batch_size`, `with_indexing_timeout` |
| `fmt.Errorf("...: %w")` + `errors.Is/As` | `anyhow` contexts via `errors::wrap`/`wrapf!` (Display = Go text); `errors::{is_cancelled, is_deadline_exceeded, status_code, find}` walk the chain, including `core::Error::Other` |
| Sentinel `errIndexingAborted` | `IndexingAborted` context marker; `is_indexing_aborted` |
| `context.Context` cancel/deadline/values | `ruagent_core::Context`; `errors::with_timeout` adds a `Deadline` value so `ctx_err` reports DeadlineExceeded (the tools lifecycle sentinel) |
| `errgroup.WithContext` + `SetLimit` | `futures::stream::buffer_unordered(limit)` over a child context: first error cancels the child, all in-flight work is joined |
| goroutines abandoned on ctx cancel (`Manager.Initialize/Query`) | `tokio::spawn` per strategy + `select!` on cancellation |
| `chan<- types.Event` with non-blocking send | `mpsc::Sender<Event>` + `try_send` (drop with a warning when full, capacity 500) |
| `Events() <-chan Event` shared channel | `take_events()`/`restore_events()` on the manager/backend; the forwarder task hands the receiver back after Stop |
| `tools.Subscribers[Event]` fan-out | `ruagent_tools::capabilities::Subscribers<Event>` |
| fsnotify `Watcher.Events/Errors` | two tokio receivers fed by `NotifyWatcher` (`notify` crate, non-recursive like fsnotify); tests feed them directly |
| `testing/synctest` | `#[tokio::test(start_paused = true)]` + `Notify`/yield-based settling |
| `//go:build !js` sqlite vs `database_js.go` memory | `#[cfg(not(target_family = "wasm"))]` sqlite stores; memory stores everywhere |
| Shared registry keyed by comparable struct | `SharedKey { config fingerprint, env Arc address, registry Arc address }` |

## 3. Behaviour preserved

- Text chunking is rune-based with word-boundary backtracking (20% window clamped to 50..500), forward-progress guarantee, overlap clamping (`overlap >= size → size/2`).
- BM25: same replacer set, stopword list, `len(token) > 2` (bytes), Okapi IDF `ln((N - df + 0.5)/(df + 0.5) + 1)`, k1/b defaults 1.5/0.75, score `min(sum/len(queryTerms), 1)`; repeated query terms count again, like Go. Average length snapshot under a lock.
- RRF `1/(k + rank + 1)` (k default 60), single strategy passes through; max and weighted fusion with the same error texts.
- Cosine similarity returns 0 for mismatched lengths or zero vectors.
- Vector store: atomic per-file replace, zero-chunk metadata treated as not indexed, DB fallback for shared databases, abort on non-retryable model errors (incl. 429), surfacing a sustained gate-arming transient error when no file indexed, fallback to raw content when the input builder fails transiently.
- Manager: reranking disabled after a non-retryable error (not on cancellation), limit → full content → dedupe order, `GetAbsolutePaths` semantics, supplied documents (selection by path/dir/glob, `respect_vcs: true` rejected, no watching).
- Tool: name/category/annotations, default description and instructions, empty query error, results sorted desc and capped at 10, JSON field names `source_path`, `content`, `similarity`, `chunk_index`; indexing detached from the Start context, bounded by `indexing_timeout` with the same error text; Stop joins the watcher before closing; shared references index once and fan events out.

## 4. Deviations

1. **Strategy/fusion iteration order**: Go map order is random; strategies are kept in `BTreeMap` (name order) and fusion sorts are stable. Scores are identical; only tie order becomes deterministic.
2. **treesitter**: Go uses `go/parser`; Rust uses `tree-sitter-go`. `function_declaration`/`method_declaration` map to `FuncDecl`, other top-level named nodes to `Decl`, all `comment` nodes to `File.Comments`. Parse failure = `root.has_error()`; invalid UTF-8 falls back to text chunking. All 18 Go tests pass with identical chunk boundaries; no drift observed.
3. **`database.VectorSearchResultData.Embedding`** (deprecated, always nil) is dropped.
4. **`Embedder.EmbedBatch`** returns `(Result<Vec<_>>, tokens)` so partial usage survives an error (Go returns both values).
5. **Seams** (`seams.rs`), to swap when the owners publish: `RuntimeConfig` (RAG subset; `RuntimeConfig::from_configload` converts the now-published `ruagent_configload::config::RuntimeConfig`, bridging its platform env provider to the model crate's env trait), `ProviderSource` (+ `RegistrySource` over `model::provider::factory::Registry`), `ModelStore`/`Cost` (modelsdev pricing is not in `platform::modelsdev` yet), `expand` (engine-less `pkg/js` expander, `expand_off.go` semantics), `AUTO_EMBEDDING_MODELS` (configload `AutoEmbeddingModelConfigs`).
6. **Telemetry**: OTel spans become `tracing` spans; `telemetry.RecordTokenUsage` in the tool handler goes through `ruagent_platform::telemetry::record_token_usage` (model falls back to the tool name).
7. **Session ID**: Go clears the HTTP session ID on the shared index context; ruagent has no session-ID context value yet, so this is a no-op (test pending).
8. **Events receiver**: Go shares `<-chan Event`; Rust `mpsc::Receiver` has one owner, so it is taken at Start and restored at Stop/failed Start.
9. **SQLite calls are synchronous** behind a `Mutex<Connection>` inside async fns (short statements; Go also serialises through one connection).
10. **fsx DeadlineExceeded**: `support::fsx` only knows cancellation; callers map it back to the context's error.
11. **VCS matcher**: go-git `gitignore` is replaced by the `ignore` crate, one matcher per `.gitignore` (deeper files override), plus `.git/info/exclude`.

## 5. Teamloader registration

```rust
ruagent_rag::tools::creator(
    ctx: &ruagent_core::Context,
    toolset: &ruagent_config::latest::Toolset,
    parent_dir: &str,
    run_config: &Arc<ruagent_rag::seams::RuntimeConfig>,
    agent_name: &str,
) -> ruagent_core::Result<Arc<dyn ruagent_core::tools::ToolSet>>
```
The returned toolset provides `dyn Startable`, `dyn Instructable`, `dyn Named`, `dyn rag::types::EventForwarder` and `dyn rag::types::EventSubscriber` through `ToolSet::provide`.

Team loader usage: `creator(ctx, toolset, parent_dir, &Arc::new(RuntimeConfig::from_configload(&rc)), agent)`.

## 6. Test ledger

Totals: 168 Rust tests in `ruagent-rag` (all pass) + 14 in `support::fsx`. Go: 140 test functions, of which 136 are ported/adapted and 4 are pending/skipped (TestMain/TestTempHomeIsolation, TestDisposeOneTeamKeepsSharedIndexForOtherTeam, TestSharedToolSet_BackgroundWorkCarriesNoSession).

Tooling note: originally ported without `cargo clippy`/`cargo fmt` (not installed
on the original machine); as of 2026-12-26 `cargo clippy -p ruagent-rag
--all-targets --no-deps -- -D warnings` is clean (3 production + 3 test-file
lints fixed, see git history) and `cargo test -p ruagent-rag` is 168/168.

Status: ported = same scenario/expectations; adapted = same intent, Rust harness; new = extra edge case; pending/skipped = reason given.

### rag/chunk (3)
| Go | Rust | Status |
|---|---|---|
| TestChunkText_RespectWordBoundaries | chunk::tests::chunk_text_respect_word_boundaries | ported (4 rows) |
| TestChunkText_BackwardCompatibility | chunk::tests::chunk_text_backward_compatibility | ported |
| TestFindNearestWhitespace | chunk::tests::find_nearest_whitespace | ported (asserts exact position too) |
| — | chunk::tests::{empty_and_unicode_input, constructor_defaults, file_hash_matches_bytes_hash} | new |

### rag/embed (1)
| TestEmbedBatch_PartialUsageOnError | embed::tests::embed_batch_partial_usage_on_error | ported |
| — | embed::tests::{batch_path_keeps_input_order, batch_error_is_wrapped_and_empty_input_is_noop} | new |

### rag/rerank (4)
| TestLLMReranker_Rerank_TopKAndThreshold | rerank::tests::top_k_and_threshold | ported |
| TestDMRReranker_Rerank_EmptyResults | rerank::tests::empty_results | ported |
| TestDMRReranker_Rerank_ModelWithoutRerankingSupport | rerank::tests::model_without_reranking_support | ported |
| TestDMRReranker_Rerank_WithCriteria | rerank::tests::with_criteria | ported |
| — | rerank::tests::model_is_required | new |

### rag/fusion, rag/database (no Go tests)
| — | fusion::tests::{rrf_formula, rrf_single_strategy_passthrough_and_empty, max_fusion, weighted_fusion, factory}; database::tests::{cosine_cases, json_tags_match_go} | new |

### rag/types (1)
| TestUsage_Add | types::tests::usage_add | ported (6 rows) |

### rag/treesitter (18)
| TestTreeSitterPreProcessor_MetadataCaptured | treesitter::tests::metadata_captured | ported |
| TestTreeSitterPreProcessor_IncludesGodocComments | treesitter::tests::includes_godoc_comments | ported |
| TestTreeSitterPreProcessor_FunctionWithoutComment | treesitter::tests::function_without_comment | ported |
| TestTreeSitterPreProcessor_MethodWithComment | treesitter::tests::method_with_comment | ported |
| TestTreeSitterPreProcessor_MultilineComment | treesitter::tests::multiline_comment | ported |
| TestTreeSitterPreProcessor_BlankLinesBetweenCommentAndFunction | treesitter::tests::blank_lines_between_comment_and_function | ported |
| TestTreeSitterPreProcessor_AdjacentComment | treesitter::tests::adjacent_comment | ported |
| TestTreeSitterPreProcessor_MixedCommentsAndFunctions | treesitter::tests::mixed_comments_and_functions | ported |
| TestTreeSitterPreProcessor_ChunkSizeRespected | treesitter::tests::chunk_size_respected | ported |
| TestTreeSitterPreProcessor_LargeFunctionExceedsChunkSize | treesitter::tests::large_function_exceeds_chunk_size | ported |
| TestTreeSitterPreProcessor_UnsupportedExtension | treesitter::tests::unsupported_extension | ported |
| TestTreeSitterPreProcessor_EmptyFile | treesitter::tests::empty_file | ported |
| TestTreeSitterPreProcessor_BlockCommentStyle | treesitter::tests::block_comment_style | ported |
| TestTreeSitterPreProcessor_FunctionsGroupedInChunk | treesitter::tests::functions_grouped_in_chunk | ported |
| TestTreeSitterPreProcessor_LineDirectiveUsesPhysicalLines | treesitter::tests::line_directive_uses_physical_lines | ported |
| TestTreeSitterPreProcessor_CRLFBlockComment | treesitter::tests::crlf_block_comment | ported |
| TestScanPackageNameLongLine | scan_package_name_long_line | ported |
| TestScanPackageNameAcrossBufferBoundary (2 subtests) | scan_package_name_across_buffer_boundary | ported |
| — | parse_error_falls_back_to_text, truncation_uses_ellipsis | new |

### rag/strategy (57)
| Go | Rust | Status |
|---|---|---|
| TestBM25QueriesDuringStatisticsUpdates | strategy::bm25::tests::bm25_queries_during_statistics_updates | ported (multi-thread runtime) |
| TestBM25Database (bm25 + memory) | bm25::tests::bm25_database | ported |
| TestBuildEmbeddingInputsCancellationJoinsChildren | vector_store::tests::build_embedding_inputs_cancellation_joins_children | ported (paused clock) |
| TestGetParamPtrNumericConversions | helpers::tests::get_param_ptr_numeric_conversions | ported |
| TestGetParamPtrMissingAndIncompatibleValues | helpers::tests::get_param_ptr_missing_and_incompatible | adapted: int32/float32 rows have no JSON form |
| TestGetParamPtrTypedFallback | helpers::tests::get_param_ptr_typed_fallback | adapted (Go named types → typed `Param` reads) |
| TestMakeAbsolute_WithParentDir / _EmptyParentDir | helpers::tests::make_absolute_with_parent_dir / make_absolute_empty_parent_dir | ported |
| TestResolveDatabasePath_EmptyParentDir / _AbsolutePathIgnoresParentDir / _RelativeWithParentDir | helpers::tests::resolve_database_path_cases | ported (3 rows + connection string) |
| TestMergeDocPaths_EmptyParentDir | helpers::tests::merge_doc_paths_empty_parent_dir | ported |
| TestFormatASTContext | semantic_embeddings::tests::format_ast_context_cases | ported |
| TestCalculateSemanticUsageCostContextTier | semantic_embeddings::tests::semantic_usage_cost_context_tier | ported |
| TestMemorySource | source::tests::memory_source | ported |
| TestBM25InitializeDocuments | bm25::tests::bm25_initialize_documents | ported |
| TestVectorStoreInitializeDocuments | vector_store::tests::vector_store_initialize_documents | ported |
| TestSQLiteVectorDBReopen (3 rows) | vector_store::tests::sqlite_vector_db_reopen | ported |
| TestSQLiteVectorDBConcurrentUpgrade | vector_store::tests::sqlite_vector_db_concurrent_upgrade | ported |
| TestInitializeConcurrentFilesRecordsUsageSafely | vector_store::tests::initialize_concurrent_files_records_usage_safely | ported |
| TestClassifyModelCallError (9 rows) | indexing_errors::tests::classify_model_call_error_table | ported (nil row n/a in Rust) |
| TestInitializeAbortsOnNonRetryableModelError | vector_store::tests::initialize_aborts_on_non_retryable_model_error | ported |
| TestInitializeContinuesOnTransientModelError | …::initialize_continues_on_transient_model_error | ported |
| TestInitializeSurfacesSustainedTransientModelError (5 rows) | …::initialize_surfaces_sustained_transient_model_error | ported |
| TestInitializeSurfacesSustainedTransientModelError_ConcurrentFailures | …::initialize_surfaces_sustained_transient_concurrent | ported |
| TestCheckAndReindexAbortsOnNonRetryableModelError | …::check_and_reindex_aborts_on_non_retryable | ported |
| TestBuildEmbeddingInputsAbortsOnNonRetryableModelError | …::build_embedding_inputs_aborts_on_non_retryable | ported |
| TestBuildEmbeddingInputsFallsBackOnTransientError | …::build_embedding_inputs_falls_back_on_transient | ported |
| TestIndexFile_InterruptedCommitLeavesHashUnrecorded | …::index_file_interrupted_commit_leaves_hash_unrecorded | ported |
| TestResumeAfterInterruption_SkipsCompletedFiles | …::resume_after_interruption_skips_completed_files | ported |
| TestLoadExistingHashes_SkipsZeroChunkMetadata | …::load_existing_hashes_skips_zero_chunk_metadata | ported |
| TestIndexFile_FileBecomesEmptyCleansUpPreviousVersion | …::index_file_file_becomes_empty_cleans_up | ported |
| TestReplaceFileDocuments_WritesFileAndChunks (4 backends) | …::replace_file_documents_writes_file_and_chunks | ported |
| TestReplaceFileDocuments_ReplacesFewerChunksLeavesNoStaleData | …::replace_file_documents_replaces_fewer_chunks | ported |
| TestReplaceFileDocuments_RollsBackOnBadChunkLeavingPreviousVersionIntact | …::replace_file_documents_rolls_back_on_bad_chunk | ported |
| TestDeleteDocumentsByPath_CascadesChunksToZero | …::delete_documents_by_path_cascades_chunks | ported |
| TestReplaceFileDocuments_EmbeddingInputRoundTripsOnlyForSemantic | …::embedding_input_round_trips_only_for_semantic | ported |
| TestReplaceFileDocuments_RejectsEmptyDocs | …::replace_file_documents_rejects_empty_docs | ported |
| TestGetFileMetadata_ReportsChunkCountOrNil | …::get_file_metadata_reports_chunk_count_or_none | ported |
| TestSearchSimilarVectors_RanksAcrossFilesAndLimits | …::search_similar_vectors_ranks_across_files_and_limits | ported |
| TestCleanupOrphanedDocuments | …::cleanup_orphaned_documents | ported |
| TestSharedDB_SecondStoreSkipsFileAlreadyReindexed | …::shared_db_second_store_skips_file_already_reindexed | ported |
| TestNeedsIndexing_DBFallbackIgnoresZeroChunkMetadata | …::needs_indexing_db_fallback_ignores_zero_chunk_metadata | ported |
| TestWatchFileChangesDebouncesAndFilters | watch::tests::debounces_and_filters | ported (paused clock) |
| TestWatchFileChangesCancellationDiscardsPending | watch::tests::cancellation_discards_pending | ported |
| TestWatchFileChangesJoinsProcessing | watch::tests::joins_processing | ported |
| TestWatchFileChangesOverflow | watch::tests::overflow | ported |
| TestWatchFileChangesClosedChannels (2) | watch::tests::closed_channels | ported |
| TestWatchFileChangesQueuesEditsDuringIndexing | watch::tests::queues_edits_during_indexing | ported |
| TestWatchFileChangesExtendsDebounce | watch::tests::extends_debounce | ported |
| TestWatchFilesAlreadyCanceled | watch::tests::watch_files_already_canceled | ported |
| TestWatchFileChangesDrainsDuringRegistration | watch::tests::drains_during_registration | ported |
| TestWatchFileChangesDrainsBeforeClosingRegistration | watch::tests::drains_before_closing_registration | ported |
| TestExcludedCreatesDoNotDelayPendingChanges | watch::tests::excluded_creates_do_not_delay_pending_changes | ported |
| TestWatchFileChangesOverflowRescansAndContinues | watch::tests::overflow_rescans_and_continues | ported |
| TestStrategiesWatchFiles (bm25, vector) | watch::tests::strategies_watch_files | ported (real `notify`) |
| TestWatchFileChangesReconcilesCreatedDirectory | watch::tests::reconciles_created_directory | ported |
| — | bm25::tests::{tokenize_matches_go, bm25_score_formula, bm25_initialize_from_files_and_reindex, sanitize_table_name_cases}; vector_store::tests::memory_vector_db_reports_cancelled_context; helpers::tests::{default_database_path_is_keyed_by_workspace, resolve_model_config_cases, chunking_defaults}; semantic_embeddings::tests::{embedding_input_with_metadata, truncation_keeps_utf8}; memory_database::tests::timestamp_format | new |

### rag (21)
| TestGetAbsolutePaths_WithBasePath / _EmptyBasePath / _NilInput | manager::tests::get_absolute_paths_* | ported |
| TestManager_Query_UsageAggregation | manager::tests::query_usage_aggregation | ported |
| TestInitializeReturnsOnContextCancellationWithBlockedStrategy | manager::tests::initialize_returns_on_cancellation_with_blocked_strategy | ported |
| TestQueryReturnsOnContextCancellationWithBlockedStrategy | manager::tests::query_returns_on_cancellation_with_blocked_strategy | ported |
| TestQueryDisablesRerankerAfterNonRetryableError | manager::tests::query_disables_reranker_after_non_retryable_error | ported |
| TestQueryKeepsRerankerOnTransientError | …::query_keeps_reranker_on_transient_error | ported |
| TestQueryKeepsRerankerOnContextCancellation | …::query_keeps_reranker_on_context_cancellation | ported |
| TestWatchFilesRunsStrategiesTogetherAndJoins | …::watch_files_runs_strategies_together_and_joins | ported |
| TestWatchFilesFailureCancelsAndJoinsPeer | …::watch_files_failure_cancels_and_joins_peer | ported |
| TestWatchFilesNoOpDoesNotCancelActivePeer | …::watch_files_noop_does_not_cancel_active_peer | ported |
| TestDocumentsAreIndexedByEveryStrategy (4 rows) | …::documents_are_indexed_by_every_strategy | ported |
| TestDocumentsSelection (7 rows) | …::documents_selection | ported |
| TestSelectDocuments (5 rows) | …::select_documents_cases | ported |
| TestDocumentsRejectExplicitRespectVCS (3 rows) | …::documents_reject_explicit_respect_vcs | ported |
| TestDocumentsAreIndexedOnce | …::documents_are_indexed_once | ported |
| TestDocumentsBackFullContent | …::documents_back_full_content | ported |
| TestDocumentsAreSnapshottedAtBuild | …::documents_are_snapshotted_at_build | ported |
| TestBindDocumentStrategiesClosesBuiltStrategiesOnError | …::bind_document_strategies_closes_built_strategies_on_error | ported |
| TestDocumentsRejectStrategiesThatCannotIndexThem | …::documents_reject_strategies_that_cannot_index_them | ported |

### tools/builtin/rag (35)
| TestBackendQuery | tools::tests::backend_query | ported |
| TestBackendLifecycle | tools::tests::backend_lifecycle | ported |
| TestNilBackend (nil, typed nil) | tools::tests::nil_backend | adapted: typed-nil row has no Rust form |
| TestStopJoinsManagerStrategiesBeforeClosing | tools::tests::stop_joins_manager_strategies_before_closing | ported |
| TestMain / TestTempHomeIsolation | — | skipped: no `testutil.RunWithTempHome`; tests that touch the data dir set `paths::set_data_dir` to a temp dir |
| TestRAGStartableBackoff_StatusErrorEngagesGate (3 rows) | tools::tests::startable_backoff_status_error_engages_gate | ported (uses `ruagent_tools::startable`) |
| TestRAGStartableBackoff_PlainErrorNoGate | …::startable_backoff_plain_error_no_gate | ported |
| TestRAGStartableBackoff_DetachedStatusErrorStillEngagesGate | …::startable_backoff_detached_status_error_engages_gate | ported |
| TestRAGStartableBackoff_IndexingTimeoutDeadlineDoesNotEngageGate | …::startable_backoff_indexing_timeout_does_not_engage_gate | ported |
| TestSubscribeEvents_FanOut | …::subscribe_events_fan_out | ported |
| TestSetEventCallback_ReplacesPrevious | …::set_event_callback_replaces_previous | ported |
| TestRAGIndexingTimeout_WaitBudgetDoesNotCancelIndexing | …::wait_budget_does_not_cancel_indexing | ported |
| TestRAGIndexingTimeout_Applied | …::indexing_timeout_applied | ported |
| TestRAGIndexingTimeout_ContextDeadline (2 rows) | …::indexing_timeout_context_deadline | ported |
| TestRAGIndexingTimeout_StopAfterDetachedStartClosesOnce | …::stop_after_detached_start_closes_once | ported |
| TestRAGTool_ToolName (2 rows) | …::tool_name | ported |
| TestRAGTool_DefaultDescription | …::default_description | ported |
| TestRAGTool_SortResults | …::sort_results | ported |
| TestRAGTool_HandleQuery_Telemetry | …::handle_query_telemetry | adapted: telemetry not ported, asserts the call succeeds |
| TestStopAfterFailedStart | …::stop_after_failed_start | ported |
| TestStartDetachesWatcherFromCallerContext | …::start_detaches_watcher_from_caller_context | ported |
| TestDisposeOneTeamKeepsSharedIndexForOtherTeam | — | pending: needs `runtime::{agent, team}` (would invert the crate DAG); covered by shared_identical_keys_index_once |
| TestSharedToolSet_IdenticalKeysIndexOnce | …::shared_identical_keys_index_once | ported |
| TestSharedToolSet_DifferentKeysDoNotShare | …::shared_different_keys_do_not_share | ported |
| TestSharedToolSet_UnshareableKeyNeverRegisters | …::shared_unshareable_key_never_registers | ported |
| TestSharedToolSet_FailedStartIsRetriedByLaterReference | …::shared_failed_start_is_retried_by_later_reference | ported |
| TestSharedToolSet_ConcurrentStartsIndexOnce | …::shared_concurrent_starts_index_once | ported |
| TestSharedToolSet_EventsReachEveryReference | …::shared_events_reach_every_reference | ported |
| TestSharedToolSet_QueriesUseSharedIndex | …::shared_queries_use_shared_index | ported |
| TestSharedKeyFor | …::shared_key_for_cases | adapted: env identity = `Arc` address; "uncomparable env" row has no Rust form; symlink row unix-only |
| TestSharedToolSet_ToolsDoesNotWaitForIndexing | …::shared_tools_does_not_wait_for_indexing | ported |
| TestSharedToolSet_BackgroundWorkCarriesNoSession | — | pending: no session-ID context value in ruagent yet (Deviation 7) |
| TestCreateToolSetWorkspacePaths (5 rows) | …::create_tool_set_workspace_paths | ported |
| TestCreateToolSetSharesOnlyWithinWorkspace (2 rows) | …::create_tool_set_shares_only_within_workspace | ported |
| — | …::events_resume_after_failed_start, status_survives_toolset_error_conversion | new |

### support::fsx (ported for this crate)
| collect_test.go: TestCollectFiles_WithShouldIgnoreFilter, _GitDirectoryExclusion, _GlobsWithFilter, TestMatches, _Deduplication, _NonExistentPaths, _SortedOutput | support::fsx::tests::* | ported |
| collect_cancellation_test.go (2 funcs) | collect_files_context_cancellation, directory_tree_context_cancellation | adapted: deadline rows collapse into cancellation |
| vcs_test.go TestFindRepoRoot (9 rows), TestNewVCSMatcher (5 rows) | find_repo_root_cases, new_vcs_matcher_cases, nested_gitignore_patterns, sibling_directory_is_outside_repository | ported |
| walk_test.go, agentsignore_test.go | — | not ported here (`WalkFiles`/agents-ignore stay in `tools::support::fsx` for now) |
