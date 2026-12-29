//! Port of `toolsets.go` `collectToolsets` + `config.go` toolset specs:
//! builds every builtin toolset through the ruagent registry (or a direct
//! constructor where Go also bypasses its creator) and reads its tools.
//!
//! The result feeds `toolArgs.ts` / `toolsets.ts`, so it is also the check
//! that ruagent's tool names and argument schemas match the published SDK
//! ([`drift`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use ruagent_config::latest::{Toolset, WebhookToolConfig};
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Context;
use ruagent_platform::environment::NoEnvProvider;
use ruagent_tools::builtin;
use ruagent_tools::skills::Skill;
use serde_json::{json, Value};

use crate::names::camel_name;
use crate::{Error, Result, ToolInfo, ToolsetInfo};

type Build = fn(&Path) -> Arc<dyn ToolSet>;

/// Go `toolsetSpec`.
pub struct Spec {
    /// TypeScript identifier of the tool-name list; `camel_name(typ)` when empty.
    pub name: &'static str,
    /// The toolset's config `type`; empty for runtime-added toolsets.
    pub typ: &'static str,
    /// Passed to the creator.
    pub toolset: Toolset,
    /// Replaces the creator when it would need host resources.
    pub build: Option<Build>,
    /// Tools offered only in states a fresh toolset is not in.
    pub extra: Vec<Tool>,
}

fn spec(typ: &'static str) -> Spec {
    Spec {
        name: "",
        typ,
        toolset: Toolset::default(),
        build: None,
        extra: Vec::new(),
    }
}

fn built(name: &'static str, typ: &'static str, build: Build) -> Spec {
    Spec {
        name,
        typ,
        toolset: Toolset::default(),
        build: Some(build),
        extra: Vec::new(),
    }
}

fn catalog_extra(name: &str) -> Tool {
    Tool {
        name: name.into(),
        parameters: json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"], "additionalProperties": false}),
        ..Default::default()
    }
}

/// Go `defaultConfig().toolsets`. Go `dynamicToolsets` (a2a, api, mcp,
/// openapi, rag, script) name their tools after their config and are not built. Specs whose type has no creator in
/// `default_toolset_creators()` yet use the builtin constructor directly
/// (ledgered: datetime, git, lsp, open_url, session_context,
/// background_jobs).
pub fn default_specs() -> Vec<Spec> {
    let mut specs = vec![
        spec("background_agents"),
        built("", "background_jobs", |d| {
            builtin::backgroundjobs::BackgroundJobsToolSet::new(Vec::new(), d)
        }),
        spec("calculator"),
        built("", "datetime", |_| {
            builtin::datetime::DatetimeToolSet::new()
        }),
        built("deferred", "", |_| {
            builtin::deferred::DeferredToolSet::new()
        }),
        spec("environment"),
        spec("fetch"),
        spec("file"),
        spec("filesystem"),
        built("", "git", |d| builtin::git::GitToolSet::new(d)),
        built("handoff", "", |_| builtin::handoff::new()),
        built("", "lsp", |d| {
            builtin::lsp::LspToolSet::new("lsp", Vec::new(), Vec::new(), d.to_string_lossy(), None)
        }),
        Spec {
            extra: vec![
                catalog_extra(ruagent_mcp::mcpcatalog::TOOL_NAME_DISABLE),
                catalog_extra(ruagent_mcp::mcpcatalog::TOOL_NAME_RESET_AUTH),
            ],
            ..spec("mcp_catalog")
        },
        built("", "memory", |_| {
            builtin::memory::MemoryToolSet::new(Arc::new(
                ruagent_memory::database::inmemory::Database::new(),
            ))
        }),
        Spec {
            toolset: Toolset {
                models: vec!["provider/model".into()],
                ..Default::default()
            },
            ..spec("model_picker")
        },
        built("", "open_url", |_| {
            builtin::openurl::OpenUrlToolSet::new("https://example.com", Default::default())
        }),
        spec("plan"),
        Spec {
            name: "randomInt",
            ..spec("random")
        },
        spec("scheduler"),
        built("", "session_context", |_| {
            builtin::sessioncontext::SessionContextToolSet::new()
        }),
        spec("shell"),
        // A fork skill with supporting files exposes every skills tool.
        built("skills", "", |d| {
            let skill = Skill {
                name: "skill".into(),
                files: vec!["SKILL.md".into(), "file".into()],
                context: "fork".into(),
                ..Default::default()
            };
            builtin::skills::SkillsToolSet::new(vec![skill], d.to_string_lossy())
        }),
        built("", "tasks", |d| {
            builtin::tasks::TasksToolSet::new(d.join("tasks.json"))
        }),
        spec("think"),
        spec("todo"),
        built("transferTask", "", |_| builtin::transfertask::new()),
        spec("user_prompt"),
        Spec {
            toolset: Toolset {
                webhook_config: WebhookToolConfig {
                    url: "https://example.com".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..spec("webhook")
        },
    ];
    // Go `background_jobs` is created with `Recall: true`.
    specs[1].toolset.recall = Some(true);
    specs
}

/// Go `stripProse`: no Go/Rust prose ends up in the SDK.
fn strip_prose(s: &mut Value) {
    let Value::Object(m) = s else { return };
    for k in ["title", "description", "$comment", "examples"] {
        m.remove(k);
    }
    if let Some(Value::Object(props)) = m.get_mut("properties") {
        props.values_mut().for_each(strip_prose);
    }
    for k in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(a)) = m.get_mut(k) {
            a.iter_mut().for_each(strip_prose);
        }
    }
    for k in ["items", "additionalProperties"] {
        if let Some(v) = m.get_mut(k) {
            strip_prose(v);
        }
    }
}

/// Go `paramsSchema`: nil parameters take no arguments.
pub fn params_schema(params: &Value) -> Value {
    if params.is_null() {
        return json!({"type": "object", "properties": {}, "additionalProperties": false});
    }
    let mut s = params.clone();
    strip_prose(&mut s);
    s
}

/// Go `addDescriptionParam`.
fn add_description_param(params: &mut Value) -> Result<()> {
    let name = ruagent_tools::description::DESCRIPTION_PARAM;
    let Value::Object(m) = params else {
        return Err(Error::other("parameters are not an object"));
    };
    let props = m.entry("properties").or_insert_with(|| json!({}));
    let Value::Object(props) = props else {
        return Err(Error::other("properties are not an object"));
    };
    if props.contains_key(name) {
        return Err(Error::other(format!("already takes a {name:?} argument")));
    }
    props.insert(name.into(), json!({"type": "string"}));
    Ok(())
}

/// Go `collectToolsets`: builds every spec in `dir` and reads its tools.
pub async fn collect_toolsets(
    ctx: &Context,
    specs: &[Spec],
    dir: &Path,
) -> Result<Vec<ToolsetInfo>> {
    let creators = ruagent_teamloader::toolsets::creators::default_toolset_creators();
    let mut run_config = RuntimeConfig::default();
    run_config.config.working_dir = dir.to_string_lossy().into_owned();
    run_config.env_provider_override = Some(Arc::new(NoEnvProvider));
    let mut out = Vec::new();
    for spec in specs {
        let name = if spec.name.is_empty() {
            camel_name(spec.typ)
        } else {
            spec.name.to_string()
        };
        let set = match spec.build {
            Some(build) => build(dir),
            None => {
                let create = creators.get(spec.typ).ok_or_else(|| {
                    Error::other(format!(
                        "toolset {name}: no creator for type {:?}",
                        spec.typ
                    ))
                })?;
                let mut ts = spec.toolset.clone();
                ts.r#type = spec.typ.into();
                create(ctx, &ts, &dir.to_string_lossy(), &run_config, "sdk")
                    .await
                    .map_err(|e| Error::other(format!("toolset {name}: {e}")))?
            }
        };
        let mut list = set
            .tools(ctx)
            .await
            .map_err(|e| Error::other(format!("toolset {name}: listing tools: {e}")))?;
        list.extend(spec.extra.iter().cloned());
        if list.is_empty() {
            return Err(Error::other(format!("toolset {name} has no tools")));
        }
        let mut info = ToolsetInfo {
            name: name.clone(),
            tools: Vec::new(),
        };
        for tool in list {
            let mut params = params_schema(&tool.parameters);
            if tool.add_description_parameter {
                add_description_param(&mut params)
                    .map_err(|e| e.wrap(format!("tool {}", tool.name)))?;
            }
            info.tools.push(ToolInfo {
                name: tool.name,
                params,
            });
        }
        out.push(info);
    }
    Ok(out)
}

/// One difference between the Rust toolsets and a reference (the published SDK).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Drift {
    MissingToolset(String),
    ExtraToolset(String),
    ToolNames {
        toolset: String,
        rust: Vec<String>,
        reference: Vec<String>,
    },
    Arguments {
        tool: String,
    },
}

/// Differences between `rust` and `reference`, sorted.
pub fn drift(rust: &[ToolsetInfo], reference: &[ToolsetInfo]) -> Vec<Drift> {
    let r: BTreeMap<&str, &ToolsetInfo> = rust.iter().map(|t| (t.name.as_str(), t)).collect();
    let p: BTreeMap<&str, &ToolsetInfo> = reference.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut out = Vec::new();
    for (name, want) in &p {
        let Some(got) = r.get(name) else {
            out.push(Drift::MissingToolset(name.to_string()));
            continue;
        };
        let names = |t: &ToolsetInfo| t.tools.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
        if names(got) != names(want) {
            out.push(Drift::ToolNames {
                toolset: name.to_string(),
                rust: names(got),
                reference: names(want),
            });
        }
        for w in &want.tools {
            if let Some(g) = got.tools.iter().find(|g| g.name == w.name) {
                if crate::schema::canonical(&g.params) != crate::schema::canonical(&w.params) {
                    out.push(Drift::Arguments {
                        tool: w.name.clone(),
                    });
                }
            }
        }
    }
    for name in r.keys().filter(|n| !p.contains_key(*n)) {
        out.push(Drift::ExtraToolset(name.to_string()));
    }
    out.sort();
    out.dedup();
    out
}
