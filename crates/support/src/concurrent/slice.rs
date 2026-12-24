use std::sync::RwLock;

use super::unpoison;

/// Concurrency-safe vector.
#[derive(Debug)]
pub struct Slice<V> {
    values: RwLock<Vec<V>>,
}

impl<V> Default for Slice<V> {
    fn default() -> Self {
        Self {
            values: RwLock::new(Vec::new()),
        }
    }
}

impl<V: Clone> Slice<V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn append(&self, value: V) {
        unpoison(self.values.write()).push(value);
    }

    pub fn get(&self, index: usize) -> Option<V> {
        unpoison(self.values.read()).get(index).cloned()
    }

    /// Returns false when `index` is out of range.
    pub fn set(&self, index: usize, value: V) -> bool {
        match unpoison(self.values.write()).get_mut(index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    pub fn length(&self) -> usize {
        unpoison(self.values.read()).len()
    }

    /// A copy of all elements.
    pub fn all(&self) -> Vec<V> {
        unpoison(self.values.read()).clone()
    }

    /// Calls `f` for each element under the read lock; `f` must not call
    /// write methods on the same slice (deadlock). Stops when `f` returns false.
    pub fn range(&self, mut f: impl FnMut(usize, &V) -> bool) {
        for (i, v) in unpoison(self.values.read()).iter().enumerate() {
            if !f(i, v) {
                break;
            }
        }
    }

    /// First element matching `predicate` with its index. Runs under the
    /// read lock (same caveat as [`Slice::range`]).
    pub fn find(&self, mut predicate: impl FnMut(&V) -> bool) -> Option<(V, usize)> {
        unpoison(self.values.read())
            .iter()
            .enumerate()
            .find(|(_, v)| predicate(v))
            .map(|(i, v)| (v.clone(), i))
    }

    /// Replaces element `index` with `f(current)`; false (and `f` not called)
    /// when out of range. `f` runs under the write lock.
    pub fn update(&self, index: usize, f: impl FnOnce(&V) -> V) -> bool {
        match unpoison(self.values.write()).get_mut(index) {
            Some(slot) => {
                *slot = f(slot);
                true
            }
            None => false,
        }
    }

    pub fn clear(&self) {
        unpoison(self.values.write()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_slice_append() {
        let s = Slice::new();
        s.append(1);
        s.append(2);
        s.append(3);
        assert_eq!(s.length(), 3);
        assert_eq!(s.all(), vec![1, 2, 3]);
    }

    #[test]
    fn test_slice_get() {
        let s = Slice::new();
        s.append("a");
        s.append("b");
        assert_eq!(s.get(0), Some("a"));
        assert_eq!(s.get(1), Some("b"));
        assert_eq!(s.get(2), None);
        assert_eq!(s.get(usize::MAX), None);
    }

    #[test]
    fn test_slice_set() {
        let s = Slice::new();
        s.append(1);
        s.append(2);
        assert!(s.set(0, 10));
        assert_eq!(s.get(0), Some(10));
        assert!(!s.set(5, 100));
        assert!(!s.set(usize::MAX, 100));
    }

    #[test]
    fn test_slice_all() {
        let s = Slice::new();
        s.append(1);
        s.append(2);
        let mut all = s.all();
        assert_eq!(all, vec![1, 2]);
        all[0] = 100;
        assert_eq!(s.get(0), Some(1));
    }

    #[test]
    fn test_slice_all_empty() {
        let s: Slice<i32> = Slice::new();
        assert!(s.all().is_empty());
    }

    #[test]
    fn test_slice_range() {
        let s = Slice::new();
        s.append(10);
        s.append(20);
        s.append(30);
        let mut collected = vec![];
        s.range(|_, v| {
            collected.push(*v);
            true
        });
        assert_eq!(collected, vec![10, 20, 30]);
        collected.clear();
        s.range(|i, v| {
            collected.push(*v);
            i < 1
        });
        assert_eq!(collected, vec![10, 20]);
    }

    #[test]
    fn test_slice_find() {
        let s = Slice::new();
        s.append("apple");
        s.append("banana");
        s.append("cherry");
        assert_eq!(s.find(|v| *v == "banana"), Some(("banana", 1)));
        assert_eq!(s.find(|v| *v == "grape"), None);
    }

    #[test]
    fn test_slice_update() {
        let s = Slice::new();
        s.append(1);
        s.append(2);
        assert!(s.update(0, |v| v * 10));
        assert_eq!(s.get(0), Some(10));
        let mut called = false;
        assert!(!s.update(5, |v| {
            called = true;
            v * 10
        }));
        assert!(!called);
    }

    #[test]
    fn test_slice_clear() {
        let s = Slice::new();
        s.append(1);
        s.clear();
        assert_eq!(s.length(), 0);
        s.append(2);
        assert_eq!(s.all(), vec![2]);
    }

    #[test]
    fn test_slice_concurrent() {
        let s = Arc::new(Slice::new());
        let hs: Vec<_> = (0..100)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || s.append(i))
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(s.length(), 100);
    }
}
