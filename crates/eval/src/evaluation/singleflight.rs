//! Go `golang.org/x/sync/singleflight`: concurrent calls for one key share a
//! single execution; the key is forgotten once it completes.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::OnceCell;

pub(crate) struct Group<T> {
    calls: Mutex<HashMap<String, Arc<OnceCell<T>>>>,
}

impl<T> Default for Group<T> {
    fn default() -> Self {
        Self {
            calls: Mutex::new(HashMap::new()),
        }
    }
}

impl<T: Clone> Group<T> {
    pub(crate) async fn run<F, Fut>(&self, key: &str, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let cell = self
            .calls
            .lock()
            .unwrap()
            .entry(key.to_string())
            .or_default()
            .clone();
        let value = cell.get_or_init(f).await.clone();
        let mut calls = self.calls.lock().unwrap();
        if calls.get(key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            calls.remove(key);
        }
        value
    }
}
