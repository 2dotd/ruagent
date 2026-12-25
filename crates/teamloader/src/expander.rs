//! Port of docker-agent `pkg/teamloader/expander.go`.
//!
//! [`EnvExpander`] expands `${...}` expressions in agent text:
//! instructions, descriptions, welcome messages, toolset instructions and
//! slash commands. It only substitutes `${env.NAME}` references from the
//! environment and bare `${NAME}` from bound values; unknown expressions
//! are left untouched so they stay visible rather than silently vanishing.
//! (Go ships a full JavaScript evaluator in `pkg/js`; see `WithExpander`.)

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use ruagent_config::types::Commands;
use ruagent_core::Context;
use ruagent_platform::environment::Provider;

/// Go `Expander`.
///
/// Deviation: Go's `Expand`/`ExpandCommands` are synchronous because
/// `environment.Provider.Get` is synchronous there; in ruagent environment
/// lookups are async, so expansion is async too.
#[async_trait]
pub trait Expander: Send + Sync {
    /// Go `Expand`: `values` holds the bound `${name}` values (Go's nil map
    /// maps to an empty map here — lookups fail either way).
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String;

    /// Go `ExpandCommands`. Deviation: Go returns nil for a nil map;
    /// [`Commands`] has no nil, so an empty set comes back.
    async fn expand_commands(&self, ctx: &Context, cmds: Commands) -> Commands;
}

/// Go `envRef`: matches `${env.NAME}` and `${NAME}` where NAME is a plain
/// identifier.
fn env_ref() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"\$\{\s*(env\.)?([A-Za-z_][A-Za-z0-9_]*)\s*\}").expect("valid regex")
    })
}

/// Go `EnvExpander`: the default [`Expander`]. Resolves `${env.NAME}` from
/// the environment and `${name}` from the bound values, and leaves any
/// other expression untouched.
pub struct EnvExpander {
    env: Arc<dyn Provider>,
}

impl EnvExpander {
    /// Go `NewEnvExpander`: resolves `${env.NAME}` and bound `${name}`
    /// placeholders without evaluating JavaScript. Unknown placeholders are
    /// left untouched.
    pub fn new(env: Arc<dyn Provider>) -> Self {
        Self { env }
    }
}

#[async_trait]
impl Expander for EnvExpander {
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        if !text.contains("${") {
            return text.to_string();
        }
        let re = env_ref();
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for caps in re.captures_iter(text) {
            let m = caps.get(0).expect("full match");
            out.push_str(&text[last..m.start()]);
            last = m.end();
            let qualified = caps.get(1).is_some(); // group 1: "env."
            let name = caps
                .get(2)
                .map(|g| g.as_str())
                .unwrap_or_default();
            if !qualified {
                // Bare ${name}: only bound values resolve.
                if let Some(v) = values.get(name) {
                    out.push_str(v);
                    continue;
                }
                out.push_str(m.as_str());
                continue;
            }
            // ${env.NAME}: resolve from the environment provider.
            match self.env.get(ctx, name).await {
                Some(v) => out.push_str(&v),
                None => out.push_str(m.as_str()),
            }
        }
        out.push_str(&text[last..]);
        out
    }

    async fn expand_commands(&self, ctx: &Context, cmds: Commands) -> Commands {
        let mut expanded =
            ruagent_config::types::Commands(std::collections::BTreeMap::new());
        for (k, cmd) in &cmds.0 {
            expanded.0.insert(
                k.clone(),
                ruagent_config::types::Command {
                    description: self.expand(ctx, &cmd.description, &HashMap::new()).await,
                    instruction: self.expand(ctx, &cmd.instruction, &HashMap::new()).await,
                    url: self.expand(ctx, &cmd.url, &HashMap::new()).await,
                    agent: cmd.agent.clone(),
                },
            );
        }
        expanded
    }
}

/// Go `ExpandMap`: expands each value without modifying the input map.
impl EnvExpander {
    pub async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut expanded = HashMap::with_capacity(values.len());
        for (key, value) in values {
            expanded.insert(key.clone(), self.expand(ctx, value, &HashMap::new()).await);
        }
        expanded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::types::Command;
    use ruagent_platform::environment::MapEnvProvider;

    #[tokio::test]
    async fn env_expander() {
        let env = Arc::new(MapEnvProvider::new([("REGION", "eu")])) as Arc<dyn Provider>;
        let exp = EnvExpander::new(env);
        let ctx = Context::background();

        assert_eq!(exp.expand(&ctx, "plain", &HashMap::new()).await, "plain");
        assert_eq!(
            exp.expand(&ctx, "in ${env.REGION}", &HashMap::new()).await,
            "in eu"
        );
        assert_eq!(
            exp.expand(&ctx, "in ${env.MISSING}", &HashMap::new()).await,
            "in ${env.MISSING}",
            "unset vars stay visible"
        );
        let mut bound = HashMap::new();
        bound.insert("name".to_string(), "bob".to_string());
        assert_eq!(exp.expand(&ctx, "hi ${name}", &bound).await, "hi bob");
        assert_eq!(
            exp.expand(&ctx, "hi ${REGION}", &HashMap::new()).await,
            "hi ${REGION}",
            "bare names only resolve bound values"
        );
        assert_eq!(
            exp.expand(&ctx, "${env.REGION || 'x'}", &HashMap::new()).await,
            "${env.REGION || 'x'}",
            "JavaScript is left for pkg/js"
        );

        let cmds = ruagent_config::types::Commands(std::collections::BTreeMap::from([(
            "c".to_string(),
            Command {
                description: "d ${env.REGION}".into(),
                instruction: "i".into(),
                agent: "root".into(),
                url: String::new(),
            },
        )]));
        let cmds = exp.expand_commands(&ctx, cmds).await;
        assert_eq!(cmds.0["c"].description, "d eu");
        assert_eq!(cmds.0["c"].agent, "root");
        assert!(exp
            .expand_commands(&ctx, ruagent_config::types::Commands::default())
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn env_expander_map() {
        let exp = EnvExpander::new(Arc::new(MapEnvProvider::new([("TOKEN", "secret")])));
        let ctx = Context::background();
        let mut input = HashMap::new();
        input.insert("Authorization".to_string(), "Bearer ${env.TOKEN}".to_string());
        input.insert("Unknown".to_string(), "${env.MISSING}".to_string());
        input.insert("JavaScript".to_string(), "${1 + 1}".to_string());
        let got = exp.expand_map(&ctx, &input).await;
        assert_eq!(got["Authorization"], "Bearer secret");
        assert_eq!(input["Authorization"], "Bearer ${env.TOKEN}");
        assert_eq!(got["Unknown"], "${env.MISSING}");
        assert_eq!(got["JavaScript"], "${1 + 1}");
        assert!(exp.expand_map(&ctx, &HashMap::new()).await.is_empty());
    }
}
