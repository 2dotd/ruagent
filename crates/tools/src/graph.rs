//! Port of `pkg/tools/graph.go` and `As` from `startable.go`.

use std::collections::HashSet;
use std::sync::Arc;

use ruagent_core::tools::{as_cap, ToolSet};

/// Go `As[T]`: outermost first, then down the `unwrap_toolset` chain.
pub fn as_<C: ?Sized + 'static>(ts: &Arc<dyn ToolSet>) -> Option<Arc<C>>
where
    Arc<C>: Send + Sync,
{
    let mut cur = Some(ts.clone());
    while let Some(t) = cur {
        if let Some(c) = as_cap::<C>(&t) {
            return Some(c);
        }
        cur = t.unwrap_toolset();
    }
    None
}

fn key(ts: &Arc<dyn ToolSet>) -> usize {
    Arc::as_ptr(ts) as *const () as usize
}

/// Go `Walk`: depth-first, decorated child before composite children; shared
/// nodes are visited once (by allocation), which also breaks cycles.
/// Returning false skips the node's descendants.
pub fn walk(root: &Arc<dyn ToolSet>, visit: &mut dyn FnMut(&Arc<dyn ToolSet>) -> bool) {
    fn go(
        ts: &Arc<dyn ToolSet>,
        seen: &mut HashSet<usize>,
        visit: &mut dyn FnMut(&Arc<dyn ToolSet>) -> bool,
    ) {
        if !seen.insert(key(ts)) || !visit(ts) {
            return;
        }
        if let Some(inner) = ts.unwrap_toolset() {
            go(&inner, seen, visit);
        }
        for child in ts.children() {
            go(&child, seen, visit);
        }
    }
    go(root, &mut HashSet::new(), visit);
}

/// Go `Find[T]`: first capability in traversal order.
pub fn find<C: ?Sized + 'static>(root: &Arc<dyn ToolSet>) -> Option<Arc<C>>
where
    Arc<C>: Send + Sync,
{
    let mut found = None;
    walk(root, &mut |ts| {
        if found.is_some() {
            return false;
        }
        if let Some(c) = as_cap::<C>(ts) {
            found = Some(c);
            return false;
        }
        true
    });
    found
}

/// Go `FindAll[T]`.
pub fn find_all<C: ?Sized + 'static>(root: &Arc<dyn ToolSet>) -> Vec<Arc<C>>
where
    Arc<C>: Send + Sync,
{
    let mut out = Vec::new();
    walk(root, &mut |ts| {
        if let Some(c) = as_cap::<C>(ts) {
            out.push(c);
        }
        true
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ruagent_core::context::Context;
    use ruagent_core::tools::Tool;
    use std::any::{Any, TypeId};
    use std::sync::Mutex;

    trait Marker: Send + Sync {
        fn name(&self) -> String;
    }

    struct Graph {
        name: &'static str,
        marked: bool,
        inner: Option<Arc<dyn ToolSet>>,
        children: Mutex<Vec<Arc<dyn ToolSet>>>,
    }

    impl Graph {
        fn new(name: &'static str) -> Arc<Self> {
            Arc::new(Self {
                name,
                marked: false,
                inner: None,
                children: Mutex::new(vec![]),
            })
        }
        fn with(
            name: &'static str,
            marked: bool,
            inner: Option<Arc<dyn ToolSet>>,
            children: Vec<Arc<dyn ToolSet>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                name,
                marked,
                inner,
                children: Mutex::new(children),
            })
        }
    }

    impl Marker for Graph {
        fn name(&self) -> String {
            self.name.to_string()
        }
    }

    #[async_trait]
    impl ToolSet for Graph {
        async fn tools(&self, _: &Context) -> ruagent_core::Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            if self.marked {
                crate::provide_caps!(self, cap, dyn Marker, Self)
            } else {
                crate::provide_caps!(self, cap, Self)
            }
        }
        fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
            self.inner.clone()
        }
        fn children(&self) -> Vec<Arc<dyn ToolSet>> {
            self.children.lock().unwrap().clone()
        }
    }

    fn names(root: &Arc<dyn ToolSet>, prune: bool) -> Vec<String> {
        let mut v = vec![];
        walk(root, &mut |ts| {
            v.push(as_cap::<Graph>(ts).unwrap().name.to_string());
            !prune
        });
        v
    }

    #[test]
    fn walk_traverses_decorators_before_composite_children() {
        let leaf: Arc<dyn ToolSet> = Graph::new("leaf");
        let decorated: Arc<dyn ToolSet> = Graph::with("decorated", false, Some(leaf), vec![]);
        let root: Arc<dyn ToolSet> = Graph::with(
            "root",
            false,
            Some(decorated),
            vec![Graph::new("first"), Graph::new("second")],
        );
        assert_eq!(
            names(&root, false),
            ["root", "decorated", "leaf", "first", "second"]
        );
    }

    #[test]
    fn walk_prunes_descendants() {
        let root: Arc<dyn ToolSet> = Graph::with("root", false, None, vec![Graph::new("child")]);
        assert_eq!(names(&root, true), ["root"]);
    }

    #[test]
    fn walk_visits_shared_nodes_once_and_breaks_cycles() {
        let root = Graph::new("root");
        let shared = Graph::new("shared");
        let root_dyn: Arc<dyn ToolSet> = root.clone();
        let shared_dyn: Arc<dyn ToolSet> = shared.clone();
        *root.children.lock().unwrap() = vec![shared_dyn.clone(), shared_dyn];
        *shared.children.lock().unwrap() = vec![root_dyn.clone()];
        assert_eq!(names(&root_dyn, false), ["root", "shared"]);
        // Break the cycle so the test doesn't leak.
        shared.children.lock().unwrap().clear();
    }

    #[test]
    fn find_uses_deterministic_outer_first_order() {
        let decorated: Arc<dyn ToolSet> = Graph::with("decorated-match", true, None, vec![]);
        let child: Arc<dyn ToolSet> = Graph::with("child-match", true, None, vec![]);
        let root: Arc<dyn ToolSet> = Graph::with("root", false, Some(decorated), vec![child]);
        assert_eq!(find::<dyn Marker>(&root).unwrap().name(), "decorated-match");
    }

    #[test]
    fn find_all_returns_every_match_once_in_graph_order() {
        let first: Arc<dyn ToolSet> = Graph::with("first", true, None, vec![]);
        let second: Arc<dyn ToolSet> = Graph::with("second", true, None, vec![]);
        let root: Arc<dyn ToolSet> =
            Graph::with("root", false, None, vec![first.clone(), second, first]);
        let got: Vec<String> = find_all::<dyn Marker>(&root)
            .iter()
            .map(|m| m.name())
            .collect();
        assert_eq!(got, ["first", "second"]);
    }

    #[test]
    fn as_walks_unwrap_chain() {
        let inner: Arc<dyn ToolSet> = Graph::with("inner", true, None, vec![]);
        let outer: Arc<dyn ToolSet> = Graph::with("outer", false, Some(inner), vec![]);
        assert_eq!(as_::<dyn Marker>(&outer).unwrap().name(), "inner");
        // Composite children are not part of the As chain.
        let comp: Arc<dyn ToolSet> =
            Graph::with("c", false, None, vec![Graph::with("x", true, None, vec![])]);
        assert!(as_::<dyn Marker>(&comp).is_none());
    }
}
