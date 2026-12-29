//! Port of docker-agent `pkg/config/hcl`: an HCL → YAML converter for agent
//! configuration files. The HCL surface mirrors the YAML schema:
//!
//! - Top-level keyed maps (agents, models, providers, mcps, rag) are labeled
//!   blocks: `agent "root" { ... }` becomes `agents: { root: { ... } }`.
//! - Inside an agent, `command "name" { ... }` becomes `commands: { name: ... }`.
//! - Toolsets use the label as the `type` field: `toolset "mcp" { ... }`
//!   becomes `toolsets: [{ type: mcp, ... }]`. At the top level,
//!   `toolsets "name" { ... }` defines a reusable toolset under
//!   `toolsets: { name: { ... } }`.
//! - Literal `${...}` must be escaped as `$${...}` (HCL templates interpolate).
//! - `file("path")` returns a UTF-8 file's contents; `file("path", { k = v })`
//!   renders it as an HCL template. Relative paths resolve from the HCL file's
//!   directory.
//!
//! The converter does not validate the result against the schema; that is
//! left to the YAML loader. HCL parsing/evaluation uses `hcl-rs` in place of
//! hashicorp/hcl + go-cty (deviation 9 in docs/port/config.md).

mod file;
mod source;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ::hcl::eval::{Context, Evaluate, FuncDef, ParamType};
use ::hcl::{Block, BlockLabel, Body};
use serde_yaml::{Mapping, Value};

use crate::error::{Error, Result};

pub use file::render_template;
pub use source::{is_hcl_source, read_source};

/// `hcl.LooksLikeHCL`: heuristic for callers without a filename hint (OCI
/// artifacts). Looks for a top-level labeled block opener such as
/// `agent "..." {`, which is not valid YAML.
pub fn looks_like_hcl(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        // A YAML mapping key (`agent "root":`) is not an HCL block opener.
        if trimmed.ends_with(':') {
            return false;
        }
        return TOP_LEVEL_HCL_KEYWORDS.iter().any(|kw| {
            trimmed.starts_with(&format!("{kw} \"")) || trimmed.starts_with(&format!("{kw} {{"))
        });
    }
    false
}

/// `topLevelHCLKeywords`.
const TOP_LEVEL_HCL_KEYWORDS: &[&str] = &[
    "agent",
    "model",
    "evaluator",
    "provider",
    "mcp",
    "rag",
    "metadata",
    "permissions",
    "toolsets",
    "flavors",
];

/// `hcl.ToYAML`: parses an HCL document and returns the equivalent YAML.
pub fn to_yaml(data: &[u8], filename: &str) -> Result<Vec<u8>> {
    let m = to_map(data, filename)?;
    serde_yaml::to_string(&m)
        .map(String::into_bytes)
        .map_err(|e| Error::msg(e.to_string()).wrap("encoding HCL config to YAML"))
}

/// `hcl.ToMap`: parses an HCL document into a generic map mirroring the
/// equivalent YAML document. Plain maps are key-sorted (Go marshals
/// `map[string]any` sorted); label-keyed maps keep declaration order (Go
/// `yaml.MapSlice`).
pub fn to_map(data: &[u8], filename: &str) -> Result<Mapping> {
    let text = std::str::from_utf8(data)
        .map_err(|e| Error::msg(format!("parsing HCL {filename}: {e}")))?;
    let body: Body =
        ::hcl::parse(text).map_err(|e| Error::msg(format!("parsing HCL {filename}: {e}")))?;

    let _guard = file::BaseDirGuard::set(base_dir(filename));
    let mut ctx = Context::new();
    ctx.declare_func(
        "file",
        FuncDef::builder()
            .param(ParamType::String)
            .variadic_param(ParamType::Any)
            .build(file::file_function),
    );

    let mut diags = Diagnostics::default();
    let out = convert_body(&body, &ctx, filename, &mut diags);
    if let Some(err) = diags.error() {
        return Err(Error::msg(format!("converting HCL {filename}: {err}")));
    }
    Ok(match finish(Node::Map(out)) {
        Value::Mapping(m) => m,
        _ => unreachable!("a body always converts to a mapping"),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockMode {
    /// One label; output is a label-keyed, declaration-ordered map.
    MapByLabel,
    /// No label; may appear at most once.
    Singleton,
    /// Blocks aggregate into a list; `label_field` (if set) receives the label.
    List,
}

#[derive(Clone, Copy, Debug)]
struct BlockRule {
    mode: BlockMode,
    out_key: &'static str,
    label_field: Option<&'static str>,
}

impl BlockRule {
    const fn map(out_key: &'static str) -> Self {
        BlockRule {
            mode: BlockMode::MapByLabel,
            out_key,
            label_field: None,
        }
    }
    const fn singleton(out_key: &'static str) -> Self {
        BlockRule {
            mode: BlockMode::Singleton,
            out_key,
            label_field: None,
        }
    }
    const fn list(out_key: &'static str) -> Self {
        BlockRule {
            mode: BlockMode::List,
            out_key,
            label_field: None,
        }
    }

    fn expected_labels(&self) -> usize {
        usize::from(self.mode == BlockMode::MapByLabel || self.label_field.is_some())
    }
}

/// `blockRules`. Unlisted names default to a singleton (0 labels) or a
/// label-keyed map (1 label) under the same key.
const BLOCK_RULES: &[(&str, BlockRule)] = &[
    // Top-level keyed maps (and equivalents inside agents).
    ("agent", BlockRule::map("agents")),
    ("model", BlockRule::map("models")),
    ("evaluator", BlockRule::map("evaluators")),
    ("provider", BlockRule::map("providers")),
    ("mcp", BlockRule::map("mcps")),
    ("rag", BlockRule::map("rag")),
    ("command", BlockRule::map("commands")),
    ("skill", BlockRule::map("skills")),
    // Reusable toolset definitions; distinct from the agent-level `toolset` list.
    ("toolsets", BlockRule::map("toolsets")),
    ("budgets", BlockRule::map("budgets")),
    ("flavors", BlockRule::map("flavors")),
    // Script toolsets: map of scripted shell commands.
    ("shell", BlockRule::map("shell")),
    // Toolsets are a list with the label encoded as `type`.
    (
        "toolset",
        BlockRule {
            mode: BlockMode::List,
            out_key: "toolsets",
            label_field: Some("type"),
        },
    ),
    // Singletons.
    ("permissions", BlockRule::singleton("permissions")),
    ("metadata", BlockRule::singleton("metadata")),
    ("hooks", BlockRule::singleton("hooks")),
    ("fallback", BlockRule::singleton("fallback")),
    ("cache", BlockRule::singleton("cache")),
    (
        "structured_output",
        BlockRule::singleton("structured_output"),
    ),
    ("skills", BlockRule::singleton("skills")),
    ("lifecycle", BlockRule::singleton("lifecycle")),
    ("remote", BlockRule::singleton("remote")),
    ("oauth", BlockRule::singleton("oauth")),
    ("api_config", BlockRule::singleton("api_config")),
    ("rag_config", BlockRule::singleton("rag_config")),
    ("thinking_budget", BlockRule::singleton("thinking_budget")),
    ("task_budget", BlockRule::singleton("task_budget")),
    ("defer", BlockRule::singleton("defer")),
    ("fusion", BlockRule::singleton("fusion")),
    ("reranking", BlockRule::singleton("reranking")),
    ("chunking", BlockRule::singleton("chunking")),
    ("database", BlockRule::singleton("database")),
    // 0-label blocks aggregated into lists.
    ("post_edit", BlockRule::list("post_edit")),
    ("strategy", BlockRule::list("strategies")),
    ("routing", BlockRule::list("routing")),
    ("hook", BlockRule::list("hooks")),
    ("pre_tool_use", BlockRule::list("pre_tool_use")),
    ("post_tool_use", BlockRule::list("post_tool_use")),
    ("session_start", BlockRule::list("session_start")),
    ("session_end", BlockRule::list("session_end")),
    ("permission_request", BlockRule::list("permission_request")),
    (
        "tool_response_transform",
        BlockRule::list("tool_response_transform"),
    ),
    (
        "tool_input_transform",
        BlockRule::list("tool_input_transform"),
    ),
    ("tool_guard", BlockRule::list("tool_guard")),
    ("before_agent_run", BlockRule::list("before_agent_run")),
    (
        "after_agent_complete",
        BlockRule::list("after_agent_complete"),
    ),
];

/// `lookupRule`.
fn lookup_rule(name: &str, labels: usize) -> BlockRule {
    if let Some((_, rule)) = BLOCK_RULES.iter().find(|(n, _)| *n == name) {
        return *rule;
    }
    // An empty out_key means "the block name" (resolved by the caller).
    if labels == 1 {
        BlockRule::map("")
    } else {
        BlockRule::singleton("")
    }
}

/// `hcl.LabelKeyedMapOutKeys`: YAML keys produced by label-keyed map rules,
/// so tests can check the HCL conventions cover the schema's keyed maps.
pub fn label_keyed_map_out_keys() -> BTreeSet<&'static str> {
    BLOCK_RULES
        .iter()
        .filter(|(_, r)| r.mode == BlockMode::MapByLabel)
        .map(|(_, r)| r.out_key)
        .collect()
}

/// Intermediate tree; mirrors the Go value kinds the converter type-asserts
/// on (`map[string]any`, `[]any`, `yaml.MapSlice`, scalars).
#[derive(Debug)]
enum Node {
    Value(Value),
    Map(BTreeMap<String, Node>),
    List(Vec<Node>),
    Labeled(Vec<(String, Node)>),
}

fn finish(node: Node) -> Value {
    match node {
        Node::Value(v) => v,
        Node::Map(m) => Value::Mapping(
            m.into_iter()
                .map(|(k, v)| (Value::String(k), finish(v)))
                .collect(),
        ),
        Node::List(l) => Value::Sequence(l.into_iter().map(finish).collect()),
        Node::Labeled(items) => Value::Mapping(
            items
                .into_iter()
                .map(|(k, v)| (Value::String(k), finish(v)))
                .collect(),
        ),
    }
}

/// Go `hcl.Diagnostics`: every error is collected; `Error()` reports the
/// first plus a count of the rest.
#[derive(Default)]
struct Diagnostics(Vec<String>);

impl Diagnostics {
    fn push(&mut self, filename: &str, summary: &str, detail: String) {
        self.0.push(format!("{filename}: {summary}; {detail}"));
    }

    fn error(&self) -> Option<String> {
        match self.0.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            [first, rest @ ..] => Some(format!("{first}, and {} other diagnostic(s)", rest.len())),
        }
    }
}

/// `convertBody`: attributes become values, blocks merge by their rule.
fn convert_body(
    body: &Body,
    ctx: &Context,
    filename: &str,
    diags: &mut Diagnostics,
) -> BTreeMap<String, Node> {
    let mut out = BTreeMap::new();
    for attr in body.attributes() {
        match attr.expr.evaluate(ctx) {
            Ok(v) => {
                out.insert(attr.key.to_string(), Node::Value(hcl_to_yaml(v)));
            }
            Err(e) => diags.push(filename, "Invalid expression", e.to_string()),
        }
    }
    for block in body.blocks() {
        merge_block(&mut out, block, ctx, filename, diags);
    }
    out
}

fn label_str(label: &BlockLabel) -> &str {
    match label {
        BlockLabel::String(s) => s,
        BlockLabel::Identifier(id) => id.as_str(),
    }
}

/// `mergeBlock`: validates the label count, detects per-rule duplicates and
/// merges the converted body into `out`.
fn merge_block(
    out: &mut BTreeMap<String, Node>,
    block: &Block,
    ctx: &Context,
    filename: &str,
    diags: &mut Diagnostics,
) {
    let name = block.identifier();
    let rule = lookup_rule(name, block.labels.len());
    let out_key = if rule.out_key.is_empty() {
        name
    } else {
        rule.out_key
    };

    let got = block.labels.len();
    let want = rule.expected_labels();
    if got != want {
        if want == 0 {
            diags.push(
                filename,
                "Unexpected block label",
                format!("Block {name:?} does not take any label."),
            );
        } else {
            diags.push(
                filename,
                "Block label required",
                format!("Block {name:?} expects exactly one label."),
            );
        }
        return;
    }

    let before = diags.0.len();
    let mut body = convert_body(&block.body, ctx, filename, diags);
    if diags.0.len() > before {
        return;
    }

    match rule.mode {
        BlockMode::Singleton => {
            if out.contains_key(out_key) {
                diags.push(
                    filename,
                    "Duplicate block",
                    format!("Block {name:?} can only appear once in this scope."),
                );
                return;
            }
            out.insert(out_key.to_owned(), Node::Map(body));
        }
        BlockMode::List => {
            if let Some(field) = rule.label_field {
                let label = label_str(&block.labels[0]).to_owned();
                body.insert(field.to_owned(), Node::Value(Value::String(label)));
            }
            // Go `list, _ := out[key].([]any)`: an attribute list of the same
            // name is extended; any other value is replaced.
            let mut list = match out.remove(out_key) {
                Some(Node::List(l)) => l,
                Some(Node::Value(Value::Sequence(seq))) => {
                    seq.into_iter().map(Node::Value).collect()
                }
                _ => Vec::new(),
            };
            list.push(Node::Map(body));
            out.insert(out_key.to_owned(), Node::List(list));
        }
        BlockMode::MapByLabel => {
            let label = label_str(&block.labels[0]).to_owned();
            let mut slice = match out.remove(out_key) {
                Some(Node::Labeled(items)) => items,
                _ => Vec::new(),
            };
            if slice.iter().any(|(k, _)| *k == label) {
                diags.push(
                    filename,
                    "Duplicate block",
                    format!("Block {name:?} with label {label:?} is defined more than once."),
                );
                out.insert(out_key.to_owned(), Node::Labeled(slice));
                return;
            }
            slice.push((label, Node::Map(body)));
            out.insert(out_key.to_owned(), Node::Labeled(slice));
        }
    }
}

/// Go `filepath.Dir`, except an empty filename means "no base directory".
fn base_dir(filename: &str) -> Option<PathBuf> {
    if filename.is_empty() {
        return None;
    }
    Some(match Path::new(filename).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    })
}

/// `ctyToGo`: HCL values → YAML values. Integral numbers become integers
/// (Go: exact `big.Float.Int64`), other numbers floats; object keys sort like
/// a marshalled Go map.
fn hcl_to_yaml(val: ::hcl::Value) -> Value {
    match val {
        ::hcl::Value::Null => Value::Null,
        ::hcl::Value::Bool(b) => Value::Bool(b),
        ::hcl::Value::String(s) => Value::String(s),
        ::hcl::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Number(i.into())
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64 {
                    Value::Number((f as i64).into())
                } else {
                    Value::Number(f.into())
                }
            }
        }
        ::hcl::Value::Array(items) => Value::Sequence(items.into_iter().map(hcl_to_yaml).collect()),
        ::hcl::Value::Object(obj) => {
            let sorted: BTreeMap<String, ::hcl::Value> = obj.into_iter().collect();
            Value::Mapping(
                sorted
                    .into_iter()
                    .map(|(k, v)| (Value::String(k), hcl_to_yaml(v)))
                    .collect(),
            )
        }
    }
}

#[cfg(test)]
mod tests;
