//! Port of `pkg/environment/prefixed.go`: `DOCKER_AGENT_ENV_<NAME>` overrides
//! `<NAME>` across every source.

use async_trait::async_trait;
use ruagent_core::Context;

use super::{DynProvider, MultiProvider, Provider};

/// Prefix that lets a value override a plain variable of the same name.
pub const ENV_OVERRIDE_PREFIX: &str = "DOCKER_AGENT_ENV_";

/// docker-agent's own settings namespace, never overridden.
const SETTINGS_PREFIX: &str = "DOCKER_AGENT_";

/// Looks up the override name in every source before the plain name; an
/// empty override never hides a later source.
#[derive(Clone)]
pub struct PrefixedProvider {
    chain: MultiProvider,
}

impl PrefixedProvider {
    pub fn new(providers: Vec<DynProvider>) -> Self {
        PrefixedProvider {
            chain: MultiProvider::new(providers),
        }
    }
}

/// Names to try, most specific first; the last is the plain name.
pub fn lookup_names(name: &str) -> Vec<String> {
    if name.starts_with(SETTINGS_PREFIX) {
        vec![name.to_string()]
    } else {
        vec![format!("{ENV_OVERRIDE_PREFIX}{name}"), name.to_string()]
    }
}

#[async_trait]
impl Provider for PrefixedProvider {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        let names = lookup_names(name);
        for candidate in &names[..names.len() - 1] {
            for p in &self.chain.providers {
                if let Some(v) = p.get(ctx, candidate).await {
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
            }
        }
        self.chain.get(ctx, name).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::MapEnvProvider;
    use super::*;

    struct Recording {
        inner: MapEnvProvider,
        looked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl Provider for Recording {
        async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
            self.looked.lock().unwrap().push(name.to_string());
            self.inner.get(ctx, name).await
        }
    }

    #[tokio::test]
    async fn prefixed_provider_get() {
        struct Case {
            name: &'static str,
            stored: &'static [(&'static str, &'static str)],
            lookup: &'static str,
            want: Option<&'static str>,
            looked: &'static [&'static str],
        }
        let cases = [
            Case {
                name: "plain name only",
                stored: &[("API_KEY", "plain")],
                lookup: "API_KEY",
                want: Some("plain"),
                looked: &["DOCKER_AGENT_ENV_API_KEY", "API_KEY"],
            },
            Case {
                name: "override only",
                stored: &[("DOCKER_AGENT_ENV_API_KEY", "override")],
                lookup: "API_KEY",
                want: Some("override"),
                looked: &["DOCKER_AGENT_ENV_API_KEY"],
            },
            Case {
                name: "override wins over plain name",
                stored: &[
                    ("API_KEY", "plain"),
                    ("DOCKER_AGENT_ENV_API_KEY", "override"),
                ],
                lookup: "API_KEY",
                want: Some("override"),
                looked: &["DOCKER_AGENT_ENV_API_KEY"],
            },
            Case {
                name: "empty override falls back to plain name",
                stored: &[("API_KEY", "plain"), ("DOCKER_AGENT_ENV_API_KEY", "")],
                lookup: "API_KEY",
                want: Some("plain"),
                looked: &["DOCKER_AGENT_ENV_API_KEY", "API_KEY"],
            },
            Case {
                name: "docker-agent settings are never overridden",
                stored: &[("DOCKER_AGENT_NO_TOKEN_EXCHANGE", "1")],
                lookup: "DOCKER_AGENT_NO_TOKEN_EXCHANGE",
                want: Some("1"),
                looked: &["DOCKER_AGENT_NO_TOKEN_EXCHANGE"],
            },
            Case {
                name: "settings namespace does not leak into plain names",
                stored: &[("DOCKER_AGENT_REMOTE_AUTH_TOKEN", "internal")],
                lookup: "REMOTE_AUTH_TOKEN",
                want: None,
                looked: &["DOCKER_AGENT_ENV_REMOTE_AUTH_TOKEN", "REMOTE_AUTH_TOKEN"],
            },
            Case {
                name: "neither name set",
                stored: &[],
                lookup: "API_KEY",
                want: None,
                looked: &["DOCKER_AGENT_ENV_API_KEY", "API_KEY"],
            },
        ];
        for c in cases {
            let rec = Arc::new(Recording {
                inner: MapEnvProvider::new(c.stored.iter().copied()),
                looked: Mutex::new(vec![]),
            });
            let got = PrefixedProvider::new(vec![rec.clone()])
                .get(&Context::background(), c.lookup)
                .await;
            assert_eq!(got.as_deref(), c.want, "{}", c.name);
            assert_eq!(*rec.looked.lock().unwrap(), c.looked, "{}", c.name);
        }
    }

    #[tokio::test]
    async fn empty_override_does_not_hide_later_sources() {
        let shell = Arc::new(MapEnvProvider::new([("DOCKER_AGENT_ENV_API_KEY", "")]));
        let env_file = Arc::new(MapEnvProvider::new([(
            "DOCKER_AGENT_ENV_API_KEY",
            "override",
        )]));
        let got = PrefixedProvider::new(vec![shell, env_file])
            .get(&Context::background(), "API_KEY")
            .await;
        assert_eq!(got.as_deref(), Some("override"));
    }
}
