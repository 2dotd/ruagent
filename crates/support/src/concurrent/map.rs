use std::collections::HashMap;
use std::hash::Hash;
use std::sync::RwLock;

use super::unpoison;

/// Concurrency-safe map. Values are returned by clone.
#[derive(Debug)]
pub struct Map<K, V> {
    values: RwLock<HashMap<K, V>>,
}

impl<K, V> Default for Map<K, V> {
    fn default() -> Self {
        Self {
            values: RwLock::new(HashMap::new()),
        }
    }
}

impl<K: Eq + Hash + Clone, V: Clone> Map<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(&self, key: &K) -> Option<V> {
        unpoison(self.values.read()).get(key).cloned()
    }

    pub fn store(&self, key: K, value: V) {
        unpoison(self.values.write()).insert(key, value);
    }

    pub fn delete(&self, key: &K) {
        unpoison(self.values.write()).remove(key);
    }

    pub fn length(&self) -> usize {
        unpoison(self.values.read()).len()
    }

    /// Returns `(existing, true)` if present, otherwise stores `value` and
    /// returns `(value, false)`.
    pub fn load_or_store(&self, key: K, value: V) -> (V, bool) {
        if let Some(v) = unpoison(self.values.read()).get(&key) {
            return (v.clone(), true);
        }
        // Re-check under the write lock: another writer may have raced us.
        let mut w = unpoison(self.values.write());
        if let Some(v) = w.get(&key) {
            return (v.clone(), true);
        }
        w.insert(key, value.clone());
        (value, false)
    }

    pub fn clear(&self) {
        unpoison(self.values.write()).clear();
    }

    /// Calls `f` for each pair of a snapshot, without holding the lock, so
    /// `f` may mutate the map. Stops early when `f` returns false.
    pub fn range(&self, mut f: impl FnMut(&K, &V) -> bool) {
        let snapshot = unpoison(self.values.read()).clone();
        for (k, v) in &snapshot {
            if !f(k, v) {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_map_store_load() {
        let m = Map::new();
        m.store("a", 1);
        m.store("b", 2);
        assert_eq!(m.load(&"a"), Some(1));
        assert_eq!(m.load(&"b"), Some(2));
        assert_eq!(m.load(&"missing"), None);
    }

    #[test]
    fn test_map_store_overwrites() {
        let m = Map::new();
        m.store("k", 1);
        m.store("k", 2);
        assert_eq!(m.load(&"k"), Some(2));
        assert_eq!(m.length(), 1);
    }

    #[test]
    fn test_map_delete() {
        let m = Map::new();
        m.store("a", 1);
        m.store("b", 2);
        m.delete(&"a");
        assert_eq!(m.load(&"a"), None);
        assert_eq!(m.length(), 1);
        m.delete(&"missing");
        assert_eq!(m.length(), 1);
    }

    #[test]
    fn test_map_length() {
        let m = Map::new();
        assert_eq!(m.length(), 0);
        m.store("a", 1);
        m.store("b", 2);
        m.store("c", 3);
        assert_eq!(m.length(), 3);
    }

    #[test]
    fn test_map_range() {
        let m = Map::new();
        m.store("a", 1);
        m.store("b", 2);
        m.store("c", 3);
        let mut collected = HashMap::new();
        m.range(|k, v| {
            collected.insert(*k, *v);
            true
        });
        assert_eq!(collected, HashMap::from([("a", 1), ("b", 2), ("c", 3)]));
        let mut count = 0;
        m.range(|_, _| {
            count += 1;
            false
        });
        assert_eq!(count, 1);
    }

    #[test]
    fn test_map_range_callback_can_mutate() {
        let m: Map<String, i32> = Map::new();
        m.store("a".into(), 1);
        m.store("b".into(), 2);
        m.range(|k, _| {
            m.store(format!("{k}!"), 0);
            true
        });
        assert_eq!(m.length(), 4);
    }

    #[test]
    fn test_map_zero_value_store() {
        let m: Map<&str, i32> = Map::default();
        m.store("a", 1);
        assert_eq!(m.load(&"a"), Some(1));
    }

    #[test]
    fn test_map_load_or_store() {
        let m = Map::new();
        assert_eq!(m.load_or_store("a", 1), (1, false));
        assert_eq!(m.load_or_store("a", 2), (1, true));
        assert_eq!(m.load(&"a"), Some(1));
    }

    #[test]
    fn test_map_load_or_store_zero_value() {
        let m: Map<&str, i32> = Map::default();
        assert_eq!(m.load_or_store("a", 42), (42, false));
    }

    #[test]
    fn test_map_load_or_store_concurrent() {
        let m = Arc::new(Map::new());
        const WRITERS: i32 = 100;
        let hs: Vec<_> = (0..WRITERS)
            .map(|i| {
                let m = m.clone();
                std::thread::spawn(move || m.load_or_store(0, i))
            })
            .collect();
        let results: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        let first = results[0].0;
        assert!(results.iter().all(|(v, _)| *v == first));
        let new_count = results.iter().filter(|(_, loaded)| !loaded).count();
        assert_eq!(
            new_count, 1,
            "exactly one caller should report loaded == false"
        );
    }

    #[test]
    fn test_map_concurrent() {
        let m = Arc::new(Map::new());
        let hs: Vec<_> = (0..100)
            .map(|i| {
                let m = m.clone();
                std::thread::spawn(move || m.store(i, i * 2))
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(m.length(), 100);
        for i in 0..100 {
            assert_eq!(m.load(&i), Some(i * 2));
        }
    }

    #[test]
    fn test_map_clear() {
        let m = Map::new();
        m.store("a", 1);
        m.store("b", 2);
        m.store("c", 3);
        m.clear();
        assert_eq!(m.length(), 0);
        assert_eq!(m.load(&"a"), None);
        m.store("d", 4);
        assert_eq!(m.load(&"d"), Some(4));
    }

    #[test]
    fn test_map_clear_zero_value() {
        let m: Map<&str, i32> = Map::default();
        m.clear();
        assert_eq!(m.length(), 0);
    }

    #[test]
    fn test_map_survives_poisoned_lock() {
        let m = Arc::new(Map::new());
        m.store(1, 1);
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            m2.range(|_, _| panic!("boom"));
        })
        .join();
        // range releases the lock before calling f, so nothing is poisoned
        m.store(2, 2);
        assert_eq!(m.length(), 2);
    }
}
