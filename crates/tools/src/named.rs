//! Port of `pkg/tools/named.go` (+ `DescribeToolSet` from `startable.go`).

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;

use crate::capabilities::{Describer, Named};
use crate::graph::as_;

/// Go `GetName`: first `Named` down the wrapper chain, else "".
pub fn get_name(ts: &Arc<dyn ToolSet>) -> String {
    as_::<dyn Named>(ts).map(|n| n.name()).unwrap_or_default()
}

/// Go `WithName`: no-op for an empty name or an already-named chain.
pub fn with_name(ts: Arc<dyn ToolSet>, name: &str) -> Arc<dyn ToolSet> {
    if name.is_empty() {
        return ts;
    }
    if as_::<dyn Named>(&ts).is_some_and(|n| !n.name().is_empty()) {
        return ts;
    }
    Arc::new(NamedToolSet {
        inner: ts,
        name: name.to_string(),
    })
}

pub struct NamedToolSet {
    inner: Arc<dyn ToolSet>,
    name: String,
}

impl Named for NamedToolSet {
    fn name(&self) -> String {
        self.name.clone()
    }
}

#[async_trait]
impl ToolSet for NamedToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.tools(ctx).await
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Named, Self)
    }
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `DescribeToolSet`. Deviation: Go falls back to the `%T` type name;
/// `dyn ToolSet` has no type name, so the fallback is the toolset name, then
/// "toolset".
pub fn describe_toolset(ts: &Arc<dyn ToolSet>) -> String {
    if let Some(d) = as_::<dyn Describer>(ts) {
        let desc = d.describe();
        if !desc.is_empty() {
            return desc;
        }
    }
    let name = get_name(ts);
    if name.is_empty() {
        "toolset".to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    #[async_trait]
    impl ToolSet for Fake {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            crate::provide_caps!(self, cap, Self)
        }
    }

    struct NamedFake(&'static str);
    impl Named for NamedFake {
        fn name(&self) -> String {
            self.0.into()
        }
    }
    #[async_trait]
    impl ToolSet for NamedFake {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            crate::provide_caps!(self, cap, dyn Named, Self)
        }
    }

    struct Wrapper(Arc<dyn ToolSet>);
    #[async_trait]
    impl ToolSet for Wrapper {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(vec![])
        }
        fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn adds_name_to_bare_toolset() {
        assert_eq!(get_name(&with_name(Arc::new(Fake), "shell")), "shell");
    }

    #[test]
    fn no_op_when_name_already_set() {
        let original: Arc<dyn ToolSet> = Arc::new(NamedFake("github-mcp"));
        let wrapped = with_name(original.clone(), "mcp");
        assert_eq!(get_name(&wrapped), "github-mcp");
        assert!(
            Arc::ptr_eq(&original, &wrapped),
            "WithName must not wrap a toolset that already has a Name"
        );
    }

    #[test]
    fn empty_name_is_no_op() {
        assert_eq!(get_name(&with_name(Arc::new(Fake), "")), "");
    }

    #[test]
    fn unwrap_reaches_inner_capabilities() {
        let inner = Arc::new(Fake);
        let wrapped = with_name(Arc::new(Wrapper(inner.clone())), "shell");
        assert_eq!(get_name(&wrapped), "shell");
        let got = as_::<Fake>(&wrapped).expect("as_ must walk through the WithName wrapper");
        assert!(Arc::ptr_eq(&got, &inner));
    }

    #[test]
    fn describe_falls_back_to_name() {
        assert_eq!(
            describe_toolset(&with_name(Arc::new(Fake), "shell")),
            "shell"
        );
        assert_eq!(
            describe_toolset(&(Arc::new(Fake) as Arc<dyn ToolSet>)),
            "toolset"
        );
    }
}
