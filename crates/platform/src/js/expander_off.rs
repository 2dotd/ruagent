//! Port of `pkg/js/expand_off.go` (build tag `docker_agent_no_js_expansion`):
//! resolves `${env.NAME}` and bound `${name}` placeholders without a
//! JavaScript engine; any other expression is kept whole.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use regex::Regex;
use ruagent_config::types::Commands;
use ruagent_core::Context;

use super::braces::find_closing_brace;
use super::lookup::env_get;
use crate::environment::Provider;

/// Go `reference`: an expression that is just `env.NAME` or `NAME`.
fn reference() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(env\.)?([A-Za-z_][A-Za-z0-9_]*)\s*$").expect("valid reference regex")
    })
}

/// Go `Expander` (engine-less).
#[derive(Clone, Default)]
pub struct Expander {
    env: Option<Arc<dyn Provider>>,
}

impl Expander {
    /// Go `NewJsExpander`.
    pub fn new(env: Arc<dyn Provider>) -> Self {
        Self { env: Some(env) }
    }

    /// Go `Expand`.
    pub fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        if !text.contains("${") {
            return text.to_owned();
        }
        expand_references(ctx, self.env.as_ref(), text, Some(values))
    }

    /// Go `ExpandMap`.
    pub fn expand_map(
        &self,
        ctx: &Context,
        kv: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        kv.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    expand_references(ctx, self.env.as_ref(), v, None),
                )
            })
            .collect()
    }

    /// Go `ExpandCommands`.
    pub fn expand_commands(&self, ctx: &Context, cmds: Commands) -> Commands {
        let mut expanded = cmds;
        let env = self.env.as_ref();
        for cmd in expanded.0.values_mut() {
            cmd.description = expand_references(ctx, env, &cmd.description, None);
            cmd.instruction = expand_references(ctx, env, &cmd.instruction, None);
            cmd.url = expand_references(ctx, env, &cmd.url, None);
        }
        expanded
    }
}

/// Go `ExpandMapFunc`: resolves `${obj.NAME}`, `${obj["NAME"]}` and
/// `${obj['NAME']}` through `lookup`.
pub fn expand_map_func(
    values: &HashMap<String, String>,
    obj_name: &str,
    lookup: Arc<dyn Fn(&str) -> String + Send + Sync>,
    preprocess: Option<&dyn Fn(&str) -> String>,
) -> HashMap<String, String> {
    let member = Regex::new(&format!(
        r#"^\s*{}(?:\.([A-Za-z_][A-Za-z0-9_]*)|\[\s*"([^"]*)"\s*\]|\[\s*'([^']*)'\s*\])\s*$"#,
        regex::escape(obj_name)
    ))
    .expect("valid member regex");
    values
        .iter()
        .map(|(k, v)| {
            let v = preprocess.map_or_else(|| v.clone(), |p| p(v));
            let out = expand(&v, |expr| {
                let m = member.captures(expr)?;
                let name = (1..=3)
                    .filter_map(|i| m.get(i))
                    .map(|g| g.as_str())
                    .find(|s| !s.is_empty())
                    .unwrap_or_default();
                Some(lookup(name))
            });
            (k.clone(), out)
        })
        .collect()
}

/// Go `expandReferences`.
fn expand_references(
    ctx: &Context,
    env: Option<&Arc<dyn Provider>>,
    text: &str,
    values: Option<&HashMap<String, String>>,
) -> String {
    expand(text, |expr| {
        let m = reference().captures(expr)?;
        let name = m.get(2).map_or("", |g| g.as_str());
        if m.get(1).is_none() {
            return values?.get(name).cloned();
        }
        Some(env_get(ctx, env?, name))
    })
}

/// Go `expand`: replaces each top-level `${...}` that `resolve` accepts and
/// keeps the others whole.
fn expand(text: &str, resolve: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(idx) = text[i..].find("${") {
        let start = i + idx;
        out.push_str(&text[i..start]);
        let Some(end) = find_closing_brace(text, start + 2) else {
            out.push_str(&text[start..]);
            return out;
        };
        match resolve(&text[start + 2..end]) {
            Some(v) => out.push_str(&v),
            None => out.push_str(&text[start..=end]),
        }
        i = end + 1;
    }
    out.push_str(&text[i..]);
    out
}
