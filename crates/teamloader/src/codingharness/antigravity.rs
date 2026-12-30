//! Port of `github.com/rumpl/harness/antigravity` (`antigravity.go`,
//! `parse.go`, `validate.go`, `catalog.go`): the Antigravity (`agy`) CLI
//! driver. Effort levels come from `agy models`, cached per binary path.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::harness::{
    non_blocking_discovery, HarnessEvent, HarnessEventType as T, HarnessUsage,
    ERR_DISCOVERY_PENDING,
};
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::base::{
    self, event, json_object_string, other, str_field, CliProvider, EffortCapabilities,
    EffortDiscovery, StreamParser, StreamValidator, StreamingProvider, EFFORT_HIGH, EFFORT_LOW,
    EFFORT_MAX, EFFORT_MEDIUM, EFFORT_XHIGH,
};

const CATALOG_TIMEOUT: Duration = Duration::from_secs(5);
const CATALOG_SUCCESS_TTL: Duration = Duration::from_secs(30);
const CATALOG_FAILURE_TTL: Duration = Duration::from_secs(15);

const TIERS: &[&str] = &[
    EFFORT_LOW,
    EFFORT_MEDIUM,
    EFFORT_HIGH,
    EFFORT_XHIGH,
    EFFORT_MAX,
];

/// Go `cliProvider`: one CLI invocation's flags.
#[derive(Debug, Clone, Default)]
struct Cli {
    model: String,
    effort: String,
}

impl Cli {
    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut args: Vec<String> = [
            "agy",
            "--dangerously-skip-permissions",
            "--output-format",
            "stream-json",
        ]
        .map(String::from)
        .to_vec();
        if !self.model.is_empty() {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if !self.effort.is_empty() {
            args.extend(["--effort".into(), self.effort.clone()]);
        }
        if !session_id.is_empty() {
            args.extend(["--resume".into(), session_id.to_string()]);
        }
        args.extend(["-p".into(), prompt.to_string()]);
        args
    }
}

impl CliProvider for Cli {
    fn name(&self) -> &str {
        "antigravity"
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.args("", prompt)
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.args(session_id, prompt)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::<Parser>::default()
    }
    fn new_stream_validator(&self) -> Option<Box<dyn StreamValidator>> {
        Some(Box::new(ResultValidator))
    }
}

/// Go `antigravity.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    cli: Cli,
}

impl Provider {
    /// Go `antigravity.New` + `WithEffort`.
    pub fn new(model: &str, effort: &str) -> Self {
        Self {
            cli: Cli {
                model: model.to_string(),
                effort: effort.to_string(),
            },
        }
    }
}

#[async_trait]
impl EffortDiscovery for Provider {
    /// Go `EffortCapabilities`.
    async fn effort_capabilities(&self, ctx: &Context) -> Result<EffortCapabilities> {
        if self.cli.model.trim().is_empty() {
            return Ok(EffortCapabilities::default());
        }
        let cat = catalog().load(ctx, non_blocking_discovery(ctx)).await?;
        let Some(res) = cat.as_ref().and_then(|c| c.resolve(&self.cli.model)) else {
            return Ok(EffortCapabilities::default());
        };
        let mut current = self.cli.effort.clone();
        if current.is_empty() && !res.variant_tier.is_empty() {
            current = res.variant_tier.clone();
        }
        Ok(EffortCapabilities {
            levels: res.levels.clone(),
            current,
        })
    }
}

impl Provider {
    /// Go `resolveExecProvider`: a tiered model ID plus an explicit effort
    /// runs as the base model, since agy rejects both together.
    async fn resolve_exec_provider(&self, ctx: &Context) -> Cli {
        let mut model = self.cli.model.clone();
        let trimmed = self.cli.model.trim();
        if !self.cli.effort.is_empty() && !trimmed.is_empty() && split_tier(trimmed).is_some() {
            if let Ok(Some(cat)) = catalog().load(ctx, false).await {
                if let Some(res) = cat.resolve(trimmed) {
                    if !res.variant_tier.is_empty() {
                        model = res.base.clone();
                    }
                }
            }
        }
        Cli {
            model,
            effort: self.cli.effort.clone(),
        }
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        self.cli.name()
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.cli.print_args(prompt)
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.cli.resume_args(session_id, prompt)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        self.cli.new_parser()
    }
    fn new_stream_validator(&self) -> Option<Box<dyn StreamValidator>> {
        self.cli.new_stream_validator()
    }
    fn streaming(&self) -> Option<&dyn StreamingProvider> {
        Some(self)
    }
    fn effort_discovery(&self) -> Option<&dyn EffortDiscovery> {
        Some(self)
    }
}

#[async_trait]
impl StreamingProvider for Provider {
    async fn run(
        &self,
        ctx: &Context,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()> {
        let cli = self.resolve_exec_provider(ctx).await;
        let res = base::run(ctx, &cli, prompt, handle).await;
        if res.is_err() && !ctx.is_cancelled() {
            catalog().invalidate();
        }
        res
    }

    async fn resume(
        &self,
        ctx: &Context,
        session_id: &str,
        prompt: &str,
        handle: &mut (dyn FnMut(HarnessEvent) + Send),
    ) -> Result<()> {
        let cli = self.resolve_exec_provider(ctx).await;
        let res = base::resume(ctx, &cli, session_id, prompt, handle).await;
        if res.is_err() && !ctx.is_cancelled() {
            catalog().invalidate();
        }
        res
    }
}

// ---- parse.go ---------------------------------------------------------------

/// Go `antigravity.parser`.
#[derive(Default)]
pub struct Parser {
    emitted_tools: HashSet<i64>,
}

impl StreamParser for Parser {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        if !line.starts_with('{') {
            return Vec::new();
        }
        let Ok(Value::Object(env)) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        match str_field(&env, "event") {
            "init" => {
                let id = str_field(&env, "conversation_id");
                if id.is_empty() {
                    return Vec::new();
                }
                let mut ev = event(T::SessionId);
                ev.session_id = id.to_string();
                vec![ev]
            }
            "step_update" => match env.get("step_update").and_then(Value::as_object) {
                Some(su) => self.parse_step_update(su),
                None => Vec::new(),
            },
            "result" => match env.get("result").and_then(Value::as_object) {
                Some(r) => self.parse_result(r),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }
}

impl Parser {
    fn parse_step_update(&mut self, su: &Map<String, Value>) -> Vec<HarnessEvent> {
        match str_field(su, "step_type") {
            "agent_response" => {
                let mut events = Vec::new();
                let thinking = str_field(su, "thinking_delta");
                if !thinking.is_empty() {
                    let mut ev = event(T::Reasoning);
                    ev.reasoning = thinking.to_string();
                    events.push(ev);
                }
                let text = str_field(su, "text_delta");
                if !text.is_empty() {
                    let mut ev = event(T::Text);
                    ev.text = text.to_string();
                    events.push(ev);
                }
                events
            }
            "tool" => self.parse_tool_step(su),
            _ => Vec::new(),
        }
    }

    fn parse_tool_step(&mut self, su: &Map<String, Value>) -> Vec<HarnessEvent> {
        let info = su.get("tool_info").and_then(Value::as_object);
        let mut name = str_field(su, "tool_name");
        if name.is_empty() {
            name = info.map(|i| str_field(i, "name")).unwrap_or("");
        }
        let index = su.get("step_index").and_then(Value::as_i64).unwrap_or(0);
        match str_field(su, "state") {
            "ACTIVE" => {
                if name.is_empty() || !self.emitted_tools.insert(index) {
                    return Vec::new();
                }
                let mut ev = event(T::ToolCall);
                ev.tool_id = index.to_string();
                ev.tool_name = name.to_string();
                ev.tool_args = json_object_string(info.and_then(|i| i.get("parameters")));
                vec![ev]
            }
            state @ ("DONE" | "ERROR") => {
                self.emitted_tools.remove(&index);
                let mut ev = event(T::ToolResult);
                ev.tool_id = index.to_string();
                ev.tool_name = name.to_string();
                ev.tool_error = state == "ERROR";
                if let Some(info) = info {
                    ev.tool_output = str_field(info, "output").to_string();
                    let msg = info
                        .get("error")
                        .and_then(Value::as_object)
                        .map(|e| str_field(e, "message"))
                        .unwrap_or("");
                    if !msg.is_empty() {
                        ev.tool_error = true;
                        if ev.tool_output.is_empty() {
                            ev.tool_output = msg.to_string();
                        }
                    }
                }
                vec![ev]
            }
            _ => Vec::new(),
        }
    }

    fn parse_result(&mut self, r: &Map<String, Value>) -> Vec<HarnessEvent> {
        let num = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_i64).unwrap_or(0);
        let usage = r
            .get("usage")
            .and_then(Value::as_object)
            .map(|u| HarnessUsage {
                input_tokens: num(u, "input_tokens"),
                output_tokens: num(u, "output_tokens"),
                cache_read_input_tokens: num(u, "cache_read_tokens"),
                ..Default::default()
            });
        self.emitted_tools.clear();
        let mut ev = event(T::Result);
        ev.result = str_field(r, "response").to_string();
        ev.usage = usage;
        vec![ev]
    }
}

// ---- validate.go ------------------------------------------------------------

/// Go `resultValidator`: an `ERROR` result fails the turn with a
/// classified message that never quotes stream contents.
struct ResultValidator;

impl StreamValidator for ResultValidator {
    fn validate_stream_line(&mut self, line: &str) -> std::result::Result<(), String> {
        if !line.starts_with('{') {
            return Ok(());
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Ok(());
        };
        let result = &v["result"];
        if v["event"].as_str() != Some("result")
            || !result.is_object()
            || !result["status"]
                .as_str()
                .unwrap_or("")
                .eq_ignore_ascii_case("ERROR")
        {
            return Ok(());
        }
        Err(classify_result_error(result["error"].as_str().unwrap_or("")).into())
    }

    fn end_stream(&mut self) -> std::result::Result<(), String> {
        Ok(())
    }
}

/// Go `classifyResultError`.
fn classify_result_error(msg: &str) -> &'static str {
    let lower = msg.to_lowercase();
    if lower.contains("conflicts with --effort") {
        "antigravity: model conflicts with --effort"
    } else if lower.contains("unsupported effort") || lower.contains("invalid effort") {
        "antigravity: unsupported effort level"
    } else if lower.contains("invalid model") {
        "antigravity: invalid model selection"
    } else {
        "antigravity turn failed"
    }
}

// ---- catalog.go -------------------------------------------------------------

/// Go `catalogResolution`.
#[derive(Debug, Clone, Default)]
struct Resolution {
    base: String,
    levels: Vec<String>,
    variant_tier: String,
}

/// Go `modelCatalog`.
#[derive(Debug, Default)]
struct ModelCatalog {
    by_base: HashMap<String, Resolution>,
    by_variant: HashMap<String, Resolution>,
}

impl ModelCatalog {
    fn resolve(&self, model: &str) -> Option<&Resolution> {
        let key = model.trim().to_lowercase();
        if key.is_empty() {
            return None;
        }
        self.by_variant.get(&key).or_else(|| self.by_base.get(&key))
    }
}

/// Go `parseModels`: `id\tlabel` lines; a base model with at least two
/// tiered variants whose labels agree becomes selectable.
fn parse_models(output: &str) -> ModelCatalog {
    struct Candidate {
        base: String,
        tiers: HashMap<&'static str, String>,
    }
    let mut groups: HashMap<(String, String), Candidate> = HashMap::new();
    for line in output.split('\n') {
        let Some((id, label)) = line.strip_suffix('\r').unwrap_or(line).split_once('\t') else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() || id.contains([' ', '\t']) {
            continue;
        }
        let Some((base, tier)) = split_tier(id) else {
            continue;
        };
        let Some(base_label) = split_tier_label(label, tier) else {
            continue;
        };
        let g = groups
            .entry((base.to_lowercase(), base_label.to_lowercase()))
            .or_insert_with(|| Candidate {
                base: base.to_string(),
                tiers: HashMap::new(),
            });
        g.tiers.entry(tier).or_insert_with(|| id.to_string());
    }
    let mut by_base_id: HashMap<String, Vec<Candidate>> = HashMap::new();
    for ((base_id, _), g) in groups {
        by_base_id.entry(base_id).or_default().push(g);
    }
    let mut cat = ModelCatalog::default();
    for (base_key, cands) in by_base_id {
        if cands.len() != 1 || cands[0].tiers.len() < 2 {
            continue;
        }
        let g = &cands[0];
        let levels: Vec<String> = TIERS
            .iter()
            .filter(|t| g.tiers.contains_key(**t))
            .map(|t| t.to_string())
            .collect();
        cat.by_base.insert(
            base_key,
            Resolution {
                base: g.base.clone(),
                levels: levels.clone(),
                variant_tier: String::new(),
            },
        );
        for (tier, variant_id) in &g.tiers {
            cat.by_variant.insert(
                variant_id.to_lowercase(),
                Resolution {
                    base: g.base.clone(),
                    levels: levels.clone(),
                    variant_tier: tier.to_string(),
                },
            );
        }
    }
    cat
}

/// Go `splitTierLabel`.
fn split_tier_label(label: &str, tier: &str) -> Option<String> {
    let label = label.trim();
    let lower = label.to_lowercase();
    let suffixes: &[&str] = match tier {
        EFFORT_LOW => &["(low)"],
        EFFORT_MEDIUM => &["(medium)"],
        EFFORT_HIGH => &["(high)"],
        EFFORT_XHIGH => &["(extra high)", "(xhigh)"],
        EFFORT_MAX => &["(max)"],
        _ => return None,
    };
    suffixes.iter().find_map(|suffix| {
        if !lower.ends_with(suffix) {
            return None;
        }
        let base = label.get(..label.len() - suffix.len())?.trim();
        (!base.is_empty()).then(|| base.to_string())
    })
}

/// Go `splitTier`: `<base>-<tier>` model IDs.
fn split_tier(id: &str) -> Option<(&str, &'static str)> {
    let lower = id.to_lowercase();
    TIERS.iter().find_map(|t| {
        let suffix = format!("-{t}");
        (id.len() > suffix.len() && lower.ends_with(&suffix))
            .then(|| (&id[..id.len() - suffix.len()], *t))
    })
}

type Fetched = std::result::Result<Option<Arc<ModelCatalog>>, String>;

struct CacheEntry {
    result: Fetched,
    expires_at: Instant,
}

#[derive(Default)]
struct CacheState {
    generation: u64,
    entries: HashMap<PathBuf, CacheEntry>,
    inflight: HashMap<PathBuf, watch::Receiver<Option<Fetched>>>,
}

/// Go `catalogCache`: per-binary `agy models` results with success/failure
/// TTLs and a single in-flight fetch.
#[derive(Default)]
struct CatalogCache {
    state: Mutex<CacheState>,
}

/// Go `defaultCatalog`.
fn catalog() -> &'static Arc<CatalogCache> {
    static C: OnceLock<Arc<CatalogCache>> = OnceLock::new();
    C.get_or_init(Arc::default)
}

impl CatalogCache {
    /// Go `loadMode`.
    async fn load(
        self: &Arc<Self>,
        ctx: &Context,
        non_blocking: bool,
    ) -> Result<Option<Arc<ModelCatalog>>> {
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let bin = look_path("agy")
            .ok_or_else(|| other("exec: \"agy\": executable file not found in $PATH"))?;
        let mut rx = {
            let mut st = self.state.lock().unwrap();
            let fresh = st
                .entries
                .get(&bin)
                .filter(|e| Instant::now() < e.expires_at);
            if let Some(e) = fresh {
                return e.result.clone().map_err(other);
            }
            let rx = match st.inflight.get(&bin) {
                Some(rx) => rx.clone(),
                None => {
                    let (tx, rx) = watch::channel(None);
                    st.inflight.insert(bin.clone(), rx.clone());
                    tokio::spawn(Arc::clone(self).fetch(
                        bin.clone(),
                        st.generation,
                        tx,
                        rx.clone(),
                    ));
                    rx
                }
            };
            // Stale-while-revalidate for non-blocking lookups.
            if non_blocking {
                if let Some(Ok(Some(cat))) = st.entries.get(&bin).map(|e| &e.result) {
                    return Ok(Some(Arc::clone(cat)));
                }
                return Err(other(ERR_DISCOVERY_PENDING));
            }
            rx
        };
        tokio::select! {
            r = rx.wait_for(Option::is_some) => match r {
                Ok(v) => v.clone().expect("set").map_err(other),
                Err(_) => Err(other("antigravity model catalog fetch aborted")),
            },
            _ = ctx.cancelled() => Err(Error::Cancelled),
        }
    }

    /// Go `fetch`.
    async fn fetch(
        self: Arc<Self>,
        bin: PathBuf,
        start_gen: u64,
        tx: watch::Sender<Option<Fetched>>,
        rx: watch::Receiver<Option<Fetched>>,
    ) {
        let result = list_models(&bin)
            .await
            .map(|out| Some(Arc::new(parse_models(&out))));
        let ttl = if result.is_ok() {
            CATALOG_SUCCESS_TTL
        } else {
            CATALOG_FAILURE_TTL
        };
        {
            let mut st = self.state.lock().unwrap();
            if st.inflight.get(&bin).is_some_and(|r| r.same_channel(&rx)) {
                st.inflight.remove(&bin);
            }
            if st.generation == start_gen {
                st.entries.insert(
                    bin,
                    CacheEntry {
                        result: result.clone(),
                        expires_at: Instant::now() + ttl,
                    },
                );
            }
        }
        let _ = tx.send(Some(result));
    }

    /// Go `invalidate`.
    fn invalidate(&self) {
        let mut st = self.state.lock().unwrap();
        st.generation += 1;
        st.entries.clear();
        st.inflight.clear();
    }
}

/// Go `listModels`, bounded by [`CATALOG_TIMEOUT`].
async fn list_models(bin: &PathBuf) -> std::result::Result<String, String> {
    let out = tokio::process::Command::new(bin)
        .arg("models")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(CATALOG_TIMEOUT, out).await {
        Err(_) => Err("context deadline exceeded".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(o)) if !o.status.success() => Err(o.status.to_string()),
        Ok(Ok(o)) => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
    }
}

/// Go `exec.LookPath`.
fn look_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| is_executable(p))
}

fn is_executable(p: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}
