//! Generic interception decorator (frozen API). Mirrors the Go pattern of
//! embedding a toolset and rewriting `Tools()` output by tool name, e.g.
//! `acp.FilesystemToolset` swapping `read_file`/`write_file` handlers.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;

/// Per-listing tool mapper: return `None` to hide the tool, or a (possibly
/// modified) tool, typically with a replaced `handler`/`description`.
pub type ToolMapper = dyn Fn(&Context, Tool) -> Option<Tool> + Send + Sync;

/// Decorator that maps every listed tool through a [`ToolMapper`]. Lifecycle
/// and other capabilities stay reachable through `unwrap_toolset`
/// (`graph::as_`), so wrapping a startable toolset keeps it startable.
pub struct MapToolsToolSet {
    inner: Arc<dyn ToolSet>,
    mapper: Arc<ToolMapper>,
}

impl MapToolsToolSet {
    pub fn inner(&self) -> &Arc<dyn ToolSet> {
        &self.inner
    }
}

/// Wraps `inner`; `mapper` runs on every `tools()` call.
pub fn map_tools(
    inner: Arc<dyn ToolSet>,
    mapper: impl Fn(&Context, Tool) -> Option<Tool> + Send + Sync + 'static,
) -> Arc<dyn ToolSet> {
    Arc::new(MapToolsToolSet {
        inner,
        mapper: Arc::new(mapper),
    })
}

#[async_trait]
impl ToolSet for MapToolsToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        // Inner toolsets may hand out cached tools; the mapper gets owned clones.
        let listed = self.inner.tools(ctx).await?;
        Ok(listed
            .into_iter()
            .filter_map(|t| (self.mapper)(ctx, t))
            .collect())
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, Self)
    }
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::Named;
    use crate::graph::as_;
    use crate::handler::new_handler;
    use ruagent_core::tools::{NoopRuntime, ToolCall, ToolCallResult};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Inner {
        listings: AtomicUsize,
    }

    impl Named for Inner {
        fn name(&self) -> String {
            "filesystem".into()
        }
    }

    #[async_trait]
    impl ToolSet for Inner {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            self.listings.fetch_add(1, Ordering::SeqCst);
            let h = |out: &'static str| {
                new_handler(
                    serde_json::Value::Null,
                    move |_, _: serde_json::Value| async move { Ok(ToolCallResult::success(out)) },
                )
            };
            Ok(vec![
                Tool {
                    name: "read_file".into(),
                    handler: Some(h("local read")),
                    ..Default::default()
                },
                Tool {
                    name: "write_file".into(),
                    handler: Some(h("local write")),
                    ..Default::default()
                },
                Tool {
                    name: "list_directory".into(),
                    handler: Some(h("local list")),
                    ..Default::default()
                },
            ])
        }
        fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
            crate::provide_caps!(self, cap, dyn Named, Self)
        }
    }

    async fn run(t: &Tool) -> String {
        let call = ToolCall::function("1", &t.name, "{}");
        t.handler
            .as_ref()
            .unwrap()
            .call(&Context::background(), &call, &NoopRuntime)
            .await
            .unwrap()
            .output
    }

    #[tokio::test]
    async fn replaces_and_drops_by_name_like_acp() {
        let inner = Arc::new(Inner {
            listings: AtomicUsize::new(0),
        });
        let can_write = false;
        let wrapped = map_tools(inner.clone(), move |_, mut t| match t.name.as_str() {
            "read_file" => {
                t.handler = Some(new_handler(
                    serde_json::Value::Null,
                    |_, _: serde_json::Value| async { Ok(ToolCallResult::success("client read")) },
                ));
                t.description = "Read through the client".into();
                Some(t)
            }
            "write_file" if !can_write => None,
            _ => Some(t),
        });
        let listed = wrapped.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = listed.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["read_file", "list_directory"]);
        assert_eq!(run(&listed[0]).await, "client read");
        assert_eq!(listed[0].description, "Read through the client");
        assert_eq!(run(&listed[1]).await, "local list");
        // Mapping runs per listing and never mutates the inner toolset.
        wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(inner.listings.load(Ordering::SeqCst), 2);
        let raw = (inner.clone() as Arc<dyn ToolSet>)
            .tools(&Context::background())
            .await
            .unwrap();
        assert_eq!(run(&raw[0]).await, "local read");
    }

    #[tokio::test]
    async fn inner_capabilities_stay_reachable() {
        let wrapped = map_tools(
            Arc::new(Inner {
                listings: AtomicUsize::new(0),
            }),
            |_, t| Some(t),
        );
        assert_eq!(as_::<dyn Named>(&wrapped).unwrap().name(), "filesystem");
        assert!(as_::<Inner>(&wrapped).is_some());
        assert!(as_::<MapToolsToolSet>(&wrapped).is_some());
    }

    #[tokio::test]
    async fn inner_error_propagates() {
        struct Failing;
        #[async_trait]
        impl ToolSet for Failing {
            async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
                Err(ruagent_core::Error::Config("boom".into()))
            }
        }
        let wrapped = map_tools(Arc::new(Failing), |_, t| Some(t));
        assert_eq!(
            wrapped
                .tools(&Context::background())
                .await
                .unwrap_err()
                .to_string(),
            "config: boom"
        );
    }
}
