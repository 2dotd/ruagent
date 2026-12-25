# ruagent-support::lrucache port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/lrucache/lrucache.go` | `src/lrucache.rs` (`Lru<K, V>`) | done |
| `pkg/lrucache/lrucache_test.go` | `src/lrucache.rs` tests | done (14 tests) |

## Patterns

- Go `container/list` + map becomes `VecDeque<K>` (front = MRU, back = LRU) + `HashMap<K, V>`.
- Go `Get(key) (V, bool)` becomes `get(&Q) -> Option<&V>` with `K: Borrow<Q>` (HashMap-style ergonomics).
- Go `Range(fn(key, value) bool)` becomes `range(impl FnMut(&K, &V) -> bool)`, iterating LRU → MRU.
- Go `maxSize < 1 → 1` clamp preserved in `new`.

## Deviations

- Rust `usize` cannot express Go's negative `maxSize`/`EnsureCapacity` values; the clamp/ignore semantics are identical for all expressible values (`new(0)` → 1; smaller `ensure_capacity` ignored). Go's `EnsureCapacity(-1)` no-op case is covered by `ensure_capacity(0)`.
- Promotion is O(n) (`VecDeque::position` + `push_front`) instead of Go's O(1) `list.MoveToFront`; acceptable for a small cache. `K: Clone` is required to mirror keys into the order list.
- `Range` passes `&K`/`&V` instead of Go's by-value args (avoids requiring `Clone` on values).

## Test coverage

All 14 Go test functions ported 1:1:
GetReturnsStoredValues, GetMissReturnsZero→None, PutEvictsLeastRecentlyUsed, GetPromotesEntry,
PutOnExistingKeyUpdatesAndPromotes, Delete, Clear, NonPositiveSizeIsClampedToOne,
RangeVisitsAllEntriesInLRUOrder, RangeStopsWhenFnReturnsFalse, RangeOnEmptyCacheIsNoOp,
LenTracksEntryCount, EnsureCapacityGrows, EnsureCapacityNeverShrinks.
