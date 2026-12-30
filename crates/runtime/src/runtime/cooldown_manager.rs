//! Port of docker-agent `pkg/runtime/cooldown_manager.go`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};

pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Go `fallbackCooldownState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackCooldownState {
    /// Index into the agent's fallback list.
    pub fallback_index: usize,
    pub until: DateTime<Utc>,
}

/// Go `cooldownManager`: per-agent sticky-fallback windows. Expired
/// entries are evicted on read.
pub struct CooldownManager {
    now: Clock,
    by: Mutex<HashMap<String, FallbackCooldownState>>,
}

impl CooldownManager {
    /// Go `newCooldownManager`.
    pub fn new(now: Clock) -> Self {
        Self {
            now,
            by: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, agent: &str) -> Option<FallbackCooldownState> {
        let mut by = self.by.lock().unwrap();
        let s = *by.get(agent)?;
        if (self.now)() > s.until {
            by.remove(agent);
            return None;
        }
        Some(s)
    }

    pub fn set(&self, agent: &str, fallback_index: usize, d: Duration) {
        let until = (self.now)() + chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX);
        tracing::info!(agent, fallback_index, cooldown = ?d, %until, "Fallback cooldown activated");
        self.by.lock().unwrap().insert(
            agent.into(),
            FallbackCooldownState {
                fallback_index,
                until,
            },
        );
    }

    pub fn clear(&self, agent: &str) {
        if self.by.lock().unwrap().remove(agent).is_some() {
            tracing::debug!(agent, "Fallback cooldown cleared");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go cooldown_manager_test.go
    #[test]
    fn set_get_expire_clear() {
        let t = Arc::new(Mutex::new(Utc::now()));
        let t2 = t.clone();
        let m = CooldownManager::new(Arc::new(move || *t2.lock().unwrap()));
        assert!(m.get("a").is_none());
        m.set("a", 1, Duration::from_secs(60));
        assert_eq!(m.get("a").unwrap().fallback_index, 1);
        *t.lock().unwrap() += chrono::Duration::seconds(61);
        assert!(m.get("a").is_none(), "expired entry evicted");
        m.set("a", 0, Duration::from_secs(60));
        m.clear("a");
        assert!(m.get("a").is_none());
        m.clear("missing");
    }

    #[test]
    fn concurrent_access() {
        let m = Arc::new(CooldownManager::new(Arc::new(Utc::now)));
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let m = m.clone();
                std::thread::spawn(move || {
                    for _ in 0..100 {
                        m.set(&format!("a{}", i % 2), 0, Duration::from_secs(1));
                        let _ = m.get("a0");
                        m.clear("a1");
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
    }
}
