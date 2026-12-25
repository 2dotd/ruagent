//! Port of docker-agent `pkg/lrucache` (`pkg/lrucache/lrucache.go`).
//!
//! A small generic Least-Recently-Used cache: bounded to a fixed maximum
//! number of entries, evicting the least recently used entry when full.
//! NOT safe for concurrent use; callers must provide their own
//! synchronization.
//!
//! Note that [`Lru::get`] is a mutating operation: it promotes the looked-up
//! entry to most-recently-used. Callers using a `RwLock` must therefore
//! acquire the write lock around `get`, not the read lock.

use std::borrow::Borrow;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// An LRU cache holding at most `max_size` entries.
///
/// Front of the internal order is the most-recently-used entry; back is the
/// least-recently-used and the next eviction candidate.
pub struct Lru<K, V> {
    max_size: usize,
    items: HashMap<K, V>,
    /// Front = MRU, back = LRU.
    order: VecDeque<K>,
}

impl<K, V> Lru<K, V>
where
    K: Eq + Hash + Clone,
{
    /// Creates an LRU cache that holds at most `max_size` entries. A
    /// non-positive `max_size` is clamped to 1 so the cache always retains at
    /// least one entry.
    pub fn new(max_size: usize) -> Self {
        Self {
            max_size: max_size.max(1),
            items: HashMap::with_capacity(max_size.max(1)),
            order: VecDeque::new(),
        }
    }

    /// Retrieves a value, promoting it to most-recently-used. Returns the
    /// value if found, `None` otherwise.
    ///
    /// `get` mutates the cache (it updates the recency order), so callers
    /// using an `RwLock` must hold the write lock, not the read lock.
    pub fn get<Q>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if self.items.contains_key(key) {
            self.promote(key);
            self.items.get(key)
        } else {
            None
        }
    }

    /// Adds or updates a key-value pair. If the cache is at capacity the
    /// least recently used entry is evicted to make room.
    pub fn put(&mut self, key: K, value: V) {
        if self.items.contains_key(&key) {
            self.promote(&key);
            self.items.insert(key, value);
            return;
        }

        if self.items.len() >= self.max_size {
            if let Some(oldest) = self.order.pop_back() {
                self.items.remove(&oldest);
            }
        }

        self.order.push_front(key.clone());
        self.items.insert(key, value);
    }

    /// Removes the entry for `key`, if any.
    pub fn delete<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if self.items.remove(key).is_some() {
            if let Some(pos) = self.order.iter().position(|k| k.borrow() == key) {
                self.order.remove(pos);
            }
        }
    }

    /// Removes all entries while retaining the underlying capacity.
    pub fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
    }

    /// Returns the number of entries currently in the cache.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns true when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Calls `f` on every entry, from least-recently-used to
    /// most-recently-used. Iteration stops if `f` returns false. Mutating
    /// the cache from `f` is not supported.
    pub fn range(&self, mut f: impl FnMut(&K, &V) -> bool) {
        for key in self.order.iter().rev() {
            if let Some(value) = self.items.get(key) {
                if !f(key, value) {
                    return;
                }
            }
        }
    }

    /// Grows the cache to hold at least `max_size` entries. Shrinking is not
    /// supported: a smaller value than the current capacity is ignored.
    /// Growing never evicts, so a cache sized to its working set cannot
    /// thrash.
    pub fn ensure_capacity(&mut self, max_size: usize) {
        self.max_size = self.max_size.max(max_size);
    }

    /// Moves `key` to the front (most-recently-used) of the order list.
    fn promote<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if let Some(pos) = self.order.iter().position(|k| k.borrow() == key) {
            let k = self.order.remove(pos).expect("position just found");
            self.order.push_front(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lru_get_returns_stored_values() {
        let mut c = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);

        for (k, want) in [("a", 1), ("b", 2), ("c", 3)] {
            assert_eq!(c.get(k), Some(&want), "expected {k:?} to be present");
        }
    }

    #[test]
    fn test_lru_get_miss_returns_none() {
        let mut c: Lru<&str, i32> = Lru::new(2);
        assert_eq!(c.get("missing"), None);
    }

    #[test]
    fn test_lru_put_evicts_least_recently_used() {
        let mut c = Lru::new(2);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);

        assert_eq!(c.get("a"), None, "'a' should have been evicted");
        assert_eq!(c.get("b"), Some(&2), "expected key to be present");
        assert_eq!(c.get("c"), Some(&3), "expected key to be present");
    }

    #[test]
    fn test_lru_get_promotes_entry() {
        let mut c = Lru::new(2);
        c.put("a", 1);
        c.put("b", 2);
        c.get("a"); // promote 'a' so 'b' becomes LRU
        c.put("c", 3);

        assert_eq!(
            c.get("b"),
            None,
            "'b' should have been evicted after 'a' was promoted"
        );
        assert_eq!(c.get("a"), Some(&1), "expected key to be present");
    }

    #[test]
    fn test_lru_put_on_existing_key_updates_and_promotes() {
        let mut c = Lru::new(2);
        c.put("a", 1);
        c.put("b", 2);
        c.put("a", 10); // update + promote
        c.put("c", 3); // should evict 'b'

        assert_eq!(c.get("a"), Some(&10), "expected key to be present");
        assert_eq!(c.get("b"), None, "'b' should have been evicted");
        assert_eq!(c.get("c"), Some(&3), "expected key to be present");
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn test_lru_delete() {
        let mut c = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);

        c.delete("a");
        assert_eq!(c.get("a"), None);
        assert_eq!(c.len(), 1);

        c.delete("missing"); // no-op on absent key
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn test_lru_clear() {
        let mut c = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);

        c.clear();
        assert_eq!(c.len(), 0);
        assert_eq!(c.get("a"), None);

        // Still usable after clear.
        c.put("c", 3);
        assert_eq!(c.get("c"), Some(&3), "expected key to be present");
    }

    #[test]
    fn test_lru_non_positive_size_is_clamped_to_one() {
        let mut c = Lru::new(0);
        c.put("a", 1);
        c.put("b", 2);

        assert_eq!(c.len(), 1);
        assert_eq!(c.get("a"), None, "'a' should have been evicted at capacity 1");
        assert_eq!(c.get("b"), Some(&2), "expected key to be present");
    }

    #[test]
    fn test_lru_range_visits_all_entries_in_lru_order() {
        let mut c = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);
        c.get("a"); // promote 'a' so order is: b (lru), c, a (mru)

        let mut keys = Vec::new();
        c.range(|k, _| {
            keys.push(*k);
            true
        });
        assert_eq!(keys, vec!["b", "c", "a"]);
    }

    #[test]
    fn test_lru_range_stops_when_fn_returns_false() {
        let mut c: Lru<&str, i32> = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);

        let mut visited = 0;
        c.range(|_, _| {
            visited += 1;
            false
        });
        assert_eq!(visited, 1);
    }

    #[test]
    fn test_lru_range_on_empty_cache_is_no_op() {
        let c: Lru<&str, i32> = Lru::new(3);

        let mut visited = 0;
        c.range(|_, _| {
            visited += 1;
            true
        });
        assert_eq!(visited, 0);
    }

    #[test]
    fn test_lru_len_tracks_entry_count() {
        let mut c = Lru::new(3);
        assert_eq!(c.len(), 0);

        c.put("a", 1);
        c.put("b", 2);
        assert_eq!(c.len(), 2);

        c.put("a", 10); // update, no growth
        assert_eq!(c.len(), 2);

        c.put("c", 3);
        c.put("d", 4); // evicts oldest, len stays at max_size
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn test_lru_ensure_capacity_grows() {
        let mut c = Lru::new(2);
        c.put("a", 1);
        c.put("b", 2);

        c.ensure_capacity(4);
        c.put("c", 3);
        c.put("d", 4);

        assert_eq!(c.len(), 4);
        for (k, want) in [("a", 1), ("b", 2), ("c", 3), ("d", 4)] {
            assert_eq!(c.get(k), Some(&want), "expected key to be present");
        }

        c.put("e", 5); // beyond grown capacity: evicts LRU again
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn test_lru_ensure_capacity_never_shrinks() {
        let mut c = Lru::new(3);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);

        c.ensure_capacity(1);
        c.ensure_capacity(0); // Go passes -1; Rust usize cannot express it, smaller is ignored anyway

        // No eviction happened and capacity is still 3.
        assert_eq!(c.len(), 3);
        c.put("d", 4);
        assert_eq!(c.len(), 3, "capacity should remain 3");
        for (k, want) in [("b", 2), ("c", 3), ("d", 4)] {
            assert_eq!(c.get(k), Some(&want), "expected key to be present");
        }
    }
}
