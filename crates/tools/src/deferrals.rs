//! Port of `pkg/tools/deferrals.go`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use ruagent_core::tools::Tool;

/// Go `DeferralTracker`: tools absent from a session's first model call are deferred.
#[derive(Default)]
pub struct DeferralTracker {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    initial: HashMap<String, HashSet<String>>,
    load_point_by: HashMap<String, HashMap<String, String>>,
}

impl DeferralTracker {
    pub fn mark(&self, session_id: &str, tools: &[Tool]) -> Vec<Tool> {
        self.mark_at(session_id, "", tools)
    }

    pub fn mark_at(&self, session_id: &str, tool_call_id: &str, tools: &[Tool]) -> Vec<Tool> {
        let mut g = self.inner.lock().unwrap();
        let Inner {
            initial,
            load_point_by,
        } = &mut *g;
        let Some(init) = initial.get(session_id) else {
            let set = tools
                .iter()
                .filter(|t| !t.search_only)
                .map(|t| t.name.clone())
                .collect();
            initial.insert(session_id.to_string(), set);
            load_point_by.insert(session_id.to_string(), HashMap::new());
            return tools.to_vec();
        };
        let load_points = load_point_by.entry(session_id.to_string()).or_default();
        let mut marked = tools.to_vec();
        for t in marked.iter_mut() {
            if t.search_only || init.contains(&t.name) {
                continue;
            }
            if !load_points.contains_key(&t.name) {
                if tool_call_id.is_empty() {
                    continue;
                }
                load_points.insert(t.name.clone(), tool_call_id.to_string());
            }
            t.deferred = true;
            t.deferred_at_tool_call_id = load_points[&t.name].clone();
        }
        marked
    }

    /// Forgets load points after the history containing them was compacted.
    pub fn reset(&self, session_id: &str) {
        let mut g = self.inner.lock().unwrap();
        g.initial.remove(session_id);
        g.load_point_by.remove(session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str) -> Tool {
        Tool {
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn deferral_tracker() {
        let tr = DeferralTracker::default();
        let initial = tr.mark("session", &[t("read"), t("write")]);
        assert!(!initial[0].deferred && !initial[1].deferred);
        let updated = tr.mark_at("session", "call-1", &[t("read"), t("write"), t("search")]);
        assert_eq!(updated.len(), 3);
        assert!(!updated[0].deferred && !updated[1].deferred);
        assert!(updated[2].deferred);
        assert_eq!(updated[2].deferred_at_tool_call_id, "call-1");
        let still = tr.mark_at("session", "call-2", &[t("search")]);
        assert!(still[0].deferred);
        assert_eq!(still[0].deferred_at_tool_call_id, "call-1");
    }

    #[test]
    fn deferral_tracker_copy() {
        let tr = DeferralTracker::default();
        tr.mark("session", &[]);
        for input in [vec![], vec![t("read"), t("write"), t("search")]] {
            let mut marked = tr.mark_at("session", "call-1", &input);
            assert_eq!(marked.len(), input.len());
            if !marked.is_empty() {
                assert!(marked[0].deferred);
                assert!(!input[0].deferred);
                marked[0].name = "changed".into();
                assert_eq!(input[0].name, "read");
            }
        }
    }

    #[test]
    fn scopes_tools_by_session() {
        let tr = DeferralTracker::default();
        tr.mark("first", &[t("read")]);
        tr.mark("second", &[t("search")]);
        let first = tr.mark_at("first", "call-1", &[t("read"), t("search")]);
        let second = tr.mark_at("second", "call-2", &[t("read"), t("search")]);
        assert!(!first[0].deferred && first[1].deferred);
        assert!(second[0].deferred && !second[1].deferred);
    }

    #[test]
    fn records_empty_first_call() {
        let tr = DeferralTracker::default();
        assert!(tr.mark("session", &[]).is_empty());
        assert!(!tr.mark("session", &[t("read")])[0].deferred);
        assert!(tr.mark_at("session", "call-1", &[t("read")])[0].deferred);
    }

    #[test]
    fn ignores_unactivated_catalog() {
        let tr = DeferralTracker::default();
        let so = Tool {
            name: "read".into(),
            in_catalog: true,
            search_only: true,
            ..Default::default()
        };
        tr.mark("session", &[t("search_tool"), so.clone()]);
        assert!(!tr.mark_at("session", "search-call", &[so])[0].deferred);
        let act = Tool {
            name: "read".into(),
            in_catalog: true,
            ..Default::default()
        };
        let activated = tr.mark_at("session", "add-call", &[act]);
        assert!(activated[0].deferred);
        assert_eq!(activated[0].deferred_at_tool_call_id, "add-call");
    }

    #[test]
    fn reset() {
        let tr = DeferralTracker::default();
        tr.mark("one", &[t("read")]);
        tr.mark("two", &[t("read")]);
        let late = [t("read"), t("search")];
        assert!(tr.mark_at("one", "old-call", &late)[1].deferred);
        assert!(tr.mark_at("two", "other-call", &late)[1].deferred);
        tr.reset("one");
        assert!(!tr.mark_at("one", "new-call", &late)[1].deferred);
        assert!(tr.mark_at("two", "new-call", &late)[1].deferred);
        tr.reset("missing");
    }

    #[test]
    fn concurrent_sessions() {
        let tr = std::sync::Arc::new(DeferralTracker::default());
        let hs: Vec<_> = (0..16)
            .map(|i| {
                let tr = tr.clone();
                std::thread::spawn(move || {
                    let s = format!("s{i}");
                    tr.mark(&s, &[t("a")]);
                    tr.mark_at(&s, "c", &[t("a"), t("b")])[1].deferred
                })
            })
            .collect();
        assert!(hs.into_iter().all(|h| h.join().unwrap()));
    }
}
