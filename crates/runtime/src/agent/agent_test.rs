//! Port of docker-agent `pkg/agent/agent_test.go` (toolset lifecycle,
//! collisions, warnings, model overrides and logging).
//!
//! Go drives the hung-start cases with `testing/synctest`; the port uses
//! tokio's paused clock (`start_paused`), whose auto-advance plays the role
//! of `synctest.Wait` once every task is blocked. Go's `ErrorIs(err,
//! context.DeadlineExceeded)` maps to `Error::Cancelled` ("cancelled"):
//! `Context` has cancellation but no deadline error.
//!
//! The five `TestAgentToolsCodeMode*` tests are not ported: `codemode.Wrap`
//! (`pkg/tools/codemode`) has no `ruagent-tools` counterpart yet.

use std::any::{Any, TypeId};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::provider::Provider;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::capabilities::{Catalog, Describer, Restartable, StartReporter, Startable};
use ruagent_tools::startable::DEFAULT_START_TIMEOUT;
use tokio::time::Instant;

use crate::agent::Agent;
use crate::testutil::FakeProvider;

pub(super) fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        parameters: serde_json::json!({}),
        ..Default::default()
    }
}

pub(super) fn tool_names(ts: &[Tool]) -> Vec<String> {
    ts.iter().map(|t| t.name.clone()).collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

pub(super) fn err(msg: &str) -> Error {
    Error::Other(anyhow::anyhow!(msg.to_string()))
}

/// One `TypeId` match of Go's interface assertions.
pub(super) fn cap<C: ?Sized + 'static>(cap: TypeId, a: Arc<C>) -> Option<Box<dyn Any + Send + Sync>>
where
    Arc<C>: Send + Sync,
{
    (cap == TypeId::of::<Arc<C>>()).then(|| Box::new(a) as Box<dyn Any + Send + Sync>)
}

/// Go `stubToolSet`, `describedToolSet` and (catalog_test.go)
/// `catalogToolSet` in one fixture: always `Startable`; `Describer` when
/// `desc` is set; `Catalog` when `catalog` is set. `tools` is mutable like
/// the Go struct fields the tests reassign between turns.
#[derive(Default)]
pub(super) struct StubToolSet {
    pub start_err: Option<String>,
    pub tools: Mutex<Vec<Tool>>,
    pub list_err: Option<String>,
    pub desc: Option<String>,
    pub catalog: Option<Vec<Tool>>,
    pub catalog_err: Option<String>,
}

impl StubToolSet {
    /// Go `newStubToolSet(startErr, tools, listErr)`.
    pub fn new(start_err: Option<&str>, tools: Vec<Tool>, list_err: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            start_err: start_err.map(str::to_string),
            tools: Mutex::new(tools),
            list_err: list_err.map(str::to_string),
            ..Default::default()
        })
    }

    /// Go `newDescribedToolSet(desc, tools)`.
    pub fn described(desc: &str, tools: Vec<Tool>) -> Arc<Self> {
        Arc::new(Self {
            tools: Mutex::new(tools),
            desc: Some(desc.into()),
            ..Default::default()
        })
    }

    pub fn set_tools(&self, tools: Vec<Tool>) {
        *self.tools.lock().unwrap() = tools;
    }
}

#[async_trait]
impl ToolSet for StubToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        match &self.list_err {
            Some(e) => Err(err(e)),
            None => Ok(self.tools.lock().unwrap().clone()),
        }
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        let describer = self.desc.is_some();
        let catalog = self.catalog.is_some();
        cap(c, self.clone() as Arc<dyn Startable>)
            .or_else(|| {
                describer
                    .then(|| cap(c, self.clone() as Arc<dyn Describer>))
                    .flatten()
            })
            .or_else(|| catalog.then(|| cap(c, self as Arc<dyn Catalog>)).flatten())
    }
}

#[async_trait]
impl Startable for StubToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        self.start_err.as_deref().map_or(Ok(()), |e| Err(err(e)))
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

impl Describer for StubToolSet {
    fn describe(&self) -> String {
        self.desc.clone().unwrap_or_default()
    }
}

#[async_trait]
impl Catalog for StubToolSet {
    async fn catalog_tools(&self, _: &Context) -> Result<Vec<Tool>> {
        match &self.catalog_err {
            Some(e) => Err(err(e)),
            None => Ok(self.catalog.clone().unwrap_or_default()),
        }
    }
}

/// Go `flappyToolSet`: scripted `Start` results (`None` = success).
struct FlappyToolSet {
    errs: Mutex<VecDeque<Option<&'static str>>>,
    stubs: Vec<Tool>,
}

#[async_trait]
impl ToolSet for FlappyToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(self.stubs.clone())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        cap(c, self as Arc<dyn Startable>)
    }
}

#[async_trait]
impl Startable for FlappyToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        match self.errs.lock().unwrap().pop_front().flatten() {
            Some(e) => Err(err(e)),
            None => Ok(()),
        }
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        Ok(())
    }
}

/// Go `reconnectingToolSet`: the first listing kills the session; live
/// state is reported through `StartReporter`, recovery goes through
/// `Restartable`.
#[derive(Default)]
struct ReconnectingToolSet {
    state: Mutex<ReconnectingState>,
    stubs: Vec<Tool>,
}

#[derive(Default)]
struct ReconnectingState {
    started: bool,
    start_calls: usize,
    restart_calls: usize,
    list_calls: usize,
}

#[async_trait]
impl ToolSet for ReconnectingToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let mut st = self.state.lock().unwrap();
        if !st.started {
            return Err(err("toolset not started"));
        }
        st.list_calls += 1;
        if st.list_calls == 1 {
            st.started = false;
        }
        Ok(self.stubs.clone())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        cap(c, self.clone() as Arc<dyn Startable>)
            .or_else(|| cap(c, self.clone() as Arc<dyn StartReporter>))
            .or_else(|| cap(c, self as Arc<dyn Restartable>))
    }
}

#[async_trait]
impl Startable for ReconnectingToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.start_calls += 1;
        st.started = true;
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.state.lock().unwrap().started = false;
        Ok(())
    }
}

#[async_trait]
impl StartReporter for ReconnectingToolSet {
    async fn is_started(&self) -> bool {
        self.state.lock().unwrap().started
    }
}

#[async_trait]
impl Restartable for ReconnectingToolSet {
    async fn restart(&self, _: &Context) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.restart_calls += 1;
        st.started = true;
        Ok(())
    }
}

/// Go `hungStartToolSet`: `Start` blocks until released; `entered` fires on
/// the first call so tests line up with the in-flight attempt.
struct HungStartToolSet {
    tools: Vec<Tool>,
    entered: tokio::sync::Notify,
    release: tokio::sync::watch::Sender<bool>,
    calls: AtomicUsize,
    stops: AtomicUsize,
}

impl HungStartToolSet {
    fn new(tools: Vec<Tool>) -> Arc<Self> {
        Arc::new(Self {
            tools,
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::watch::channel(false).0,
            calls: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
        })
    }
    fn release(&self) {
        self.release.send_replace(true);
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn stops(&self) -> usize {
        self.stops.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ToolSet for HungStartToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(self.tools.clone())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        cap(c, self as Arc<dyn Startable>)
    }
}

#[async_trait]
impl Startable for HungStartToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.entered.notify_one();
        }
        let mut rx = self.release.subscribe();
        let _ = rx.wait_for(|released| *released).await;
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Go `stopRecordingToolSet`: starts immediately, records `Stop` calls.
#[derive(Default)]
struct StopRecordingToolSet {
    stop_err: Option<&'static str>,
    stops: AtomicUsize,
}

#[async_trait]
impl ToolSet for StopRecordingToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }
    fn provide(self: Arc<Self>, c: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        cap(c, self as Arc<dyn Startable>)
    }
}

#[async_trait]
impl Startable for StopRecordingToolSet {
    async fn start(&self, _: &Context) -> Result<()> {
        Ok(())
    }
    async fn stop(&self, _: &Context) -> Result<()> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.stop_err.map_or(Ok(()), |e| Err(err(e)))
    }
}

fn ctx() -> Context {
    Context::background()
}

/// Go `synctest.Wait()`: with the clock paused, sleeping lets every other
/// task run until it is durably blocked.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

#[tokio::test]
async fn test_agent_tools() {
    struct Row {
        name: &'static str,
        toolsets: Vec<Arc<dyn ToolSet>>,
        want_tool_count: usize,
        want_warnings: usize,
    }
    let rows = vec![
        Row {
            name: "partial success",
            toolsets: vec![
                StubToolSet::new(None, vec![tool("good")], None),
                StubToolSet::new(Some("boom"), vec![], None),
            ],
            want_tool_count: 1,
            want_warnings: 1,
        },
        Row {
            name: "all fail on start",
            toolsets: vec![
                StubToolSet::new(Some("fail1"), vec![], None),
                StubToolSet::new(Some("fail2"), vec![], None),
            ],
            want_tool_count: 0,
            want_warnings: 2,
        },
        Row {
            name: "list failure becomes warning",
            toolsets: vec![StubToolSet::new(None, vec![], Some("list boom"))],
            want_tool_count: 0,
            want_warnings: 1,
        },
        Row {
            name: "no toolsets",
            toolsets: vec![],
            want_tool_count: 0,
            want_warnings: 0,
        },
        // #2251: the same names from two toolsets collapse to a unique set;
        // each dropped duplicate surfaces one warning.
        Row {
            name: "duplicate names across toolsets are deduped",
            toolsets: vec![
                StubToolSet::new(None, vec![tool("read_file"), tool("write_file")], None),
                StubToolSet::new(None, vec![tool("read_file"), tool("write_file")], None),
            ],
            want_tool_count: 2,
            want_warnings: 2,
        },
    ];
    for row in rows {
        let a = Agent::builder("root", "test")
            .with_tool_sets(row.toolsets)
            .build();
        let got = a.tools(&ctx()).await.unwrap();
        assert_eq!(got.len(), row.want_tool_count, "{}", row.name);
        assert_eq!(a.drain_warnings().len(), row.want_warnings, "{}", row.name);
    }
}

#[tokio::test]
async fn test_agent_no_duplicate_list_warnings() {
    let stub = StubToolSet::new(None, vec![], Some("toolset not started"));
    let a = Agent::builder("root", "test")
        .with_tool_sets([stub as _])
        .build();

    a.tools(&ctx()).await.unwrap();
    let warnings = a.drain_warnings();
    assert_eq!(
        warnings.len(),
        1,
        "turn 1: one warning on first list failure"
    );
    assert!(warnings[0].contains("list failed"), "{warnings:?}");

    a.tools(&ctx()).await.unwrap();
    assert!(
        a.drain_warnings().is_empty(),
        "turn 2: no duplicate warning"
    );
    a.tools(&ctx()).await.unwrap();
    assert!(
        a.drain_warnings().is_empty(),
        "turn 3: no duplicate warning"
    );
}

#[tokio::test]
async fn test_agent_tools_dedupe_keeps_first_in_order() {
    let described = |name: &str, desc: &str| Tool {
        description: desc.into(),
        ..tool(name)
    };
    let first = StubToolSet::new(
        None,
        vec![
            described("read_file", "from first"),
            described("fetch", "from first"),
        ],
        None,
    );
    let second = StubToolSet::new(
        None,
        vec![
            described("read_file", "from second"),
            described("write_file", "from second"),
        ],
        None,
    );
    let a = Agent::builder("root", "test")
        .with_tool_sets([first as _, second as _])
        .build();
    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(tool_names(&got), ["read_file", "fetch", "write_file"]);
    assert_eq!(got[0].description, "from first", "first occurrence wins");
}

#[tokio::test]
async fn test_agent_tools_collision_warning_identifies_origins() {
    let builtin = StubToolSet::described("fetch built-in", vec![tool("fetch")]);
    let jira = StubToolSet::described("mcp(ref=jira)", vec![tool("fetch")]);
    let a = Agent::builder("root", "test")
        .with_tool_sets([builtin as _, jira as _])
        .build();
    a.tools(&ctx()).await.unwrap();

    let warnings = a.drain_warnings();
    assert_eq!(warnings.len(), 1);
    let w = &warnings[0];
    assert!(w.contains(r#"duplicate tool "fetch""#), "{w}");
    assert!(w.contains("kept from fetch built-in"), "{w}");
    assert!(w.contains("ignored from mcp(ref=jira)"), "{w}");
    assert!(
        w.contains("'name:'"),
        "warning must point at the config remedy"
    );
}

#[tokio::test]
async fn test_agent_tools_collision_warning_once_per_streak() {
    let stat = StubToolSet::described("static", vec![tool("fetch")]);
    let dynamic = StubToolSet::described("dynamic", vec![tool("fetch")]);
    let a = Agent::builder("root", "test")
        .with_tool_sets([stat.clone() as _, dynamic.clone() as _])
        .build();

    a.tools(&ctx()).await.unwrap();
    assert_eq!(a.drain_warnings().len(), 1, "turn 1: one warning");

    a.tools(&ctx()).await.unwrap();
    assert!(
        a.drain_warnings().is_empty(),
        "turn 2: persistent collision"
    );

    // Turn 3: a ToolListChanged adds a collision on "search".
    dynamic.set_tools(vec![tool("fetch"), tool("search")]);
    stat.set_tools(vec![tool("fetch"), tool("search")]);
    a.tools(&ctx()).await.unwrap();
    let warnings = a.drain_warnings();
    assert_eq!(warnings.len(), 1, "turn 3: only the new collision warns");
    assert!(warnings[0].contains(r#"duplicate tool "search""#));

    // Turn 4: resolved, the streak resets.
    dynamic.set_tools(vec![]);
    a.tools(&ctx()).await.unwrap();
    assert!(a.drain_warnings().is_empty(), "turn 4: no collision");

    // Turn 5: the collision reappears as a fresh streak.
    dynamic.set_tools(vec![tool("fetch")]);
    a.tools(&ctx()).await.unwrap();
    assert_eq!(a.drain_warnings().len(), 1, "turn 5: new streak");
}

fn provider(id: &str) -> Arc<dyn Provider> {
    FakeProvider::new(id)
}

fn model_id(a: &Agent) -> String {
    a.model().unwrap().id().to_string()
}

#[test]
fn test_model_override() {
    let a = Agent::builder("root", "test")
        .with_model(provider("openai/gpt-4o"))
        .build();
    assert_eq!(model_id(&a), "openai/gpt-4o");
    assert!(!a.has_model_override());

    a.set_model_override(vec![provider("anthropic/claude-sonnet-4-0")]);
    assert!(a.has_model_override());
    assert_eq!(model_id(&a), "anthropic/claude-sonnet-4-0");
    let configured = a.configured_models();
    assert_eq!(configured.len(), 1);
    assert_eq!(configured[0].id().to_string(), "openai/gpt-4o");

    a.set_model_override(vec![]);
    assert!(!a.has_model_override());
    assert_eq!(model_id(&a), "openai/gpt-4o");
}

#[test]
fn test_set_model_override_returns_snapshot_of_stored_value() {
    let a = Agent::builder("root", "test")
        .with_model(provider("default/x"))
        .build();
    let prev = a.snapshot_model_override();
    let ours = a.set_model_override(vec![provider("ours/x")]);
    a.set_model_override(vec![provider("others/x")]);
    assert_eq!(model_id(&a), "others/x");

    a.restore_model_override(&prev, &ours);
    assert_eq!(
        model_id(&a),
        "others/x",
        "the snapshot returned by set_model_override captures the stored pointer"
    );
}

#[test]
fn test_set_model_override_clear_returns_zero_snapshot() {
    let a = Agent::builder("root", "test")
        .with_model(provider("default/x"))
        .build();
    let cleared = a.set_model_override(vec![]);
    assert!(!a.has_model_override());

    let ours = a.set_model_override(vec![provider("ours/x")]);
    assert!(a.has_model_override());
    a.restore_model_override(&cleared, &ours);
    assert!(
        !a.has_model_override(),
        "restoring a cleared snapshot clears"
    );
}

#[test]
fn test_snapshot_and_restore_model_override() {
    let new_agent = || {
        Agent::builder("root", "test")
            .with_model(provider("openai/gpt-4o"))
            .build()
    };
    let skill = || provider("openai/gpt-4o-mini");
    let user = || provider("anthropic/claude-sonnet-4-0");

    // restores when no concurrent change
    let a = new_agent();
    let prev = a.snapshot_model_override();
    a.set_model_override(vec![skill()]);
    let ours = a.snapshot_model_override();
    assert_eq!(model_id(&a), "openai/gpt-4o-mini");
    a.restore_model_override(&prev, &ours);
    assert!(!a.has_model_override());
    assert_eq!(model_id(&a), "openai/gpt-4o");

    // restores back to a pre-existing override
    let a = new_agent();
    a.set_model_override(vec![user()]);
    let prev = a.snapshot_model_override();
    a.set_model_override(vec![skill()]);
    let ours = a.snapshot_model_override();
    assert_eq!(model_id(&a), "openai/gpt-4o-mini");
    a.restore_model_override(&prev, &ours);
    assert_eq!(model_id(&a), "anthropic/claude-sonnet-4-0");

    // keeps a concurrent change instead of restoring
    let a = new_agent();
    let prev = a.snapshot_model_override();
    a.set_model_override(vec![skill()]);
    let ours = a.snapshot_model_override();
    a.set_model_override(vec![user()]);
    a.restore_model_override(&prev, &ours);
    assert!(a.has_model_override(), "user's model choice is preserved");
    assert_eq!(model_id(&a), "anthropic/claude-sonnet-4-0");

    // keeps a concurrent clear instead of restoring
    let a = new_agent();
    a.set_model_override(vec![user()]);
    let prev = a.snapshot_model_override();
    a.set_model_override(vec![skill()]);
    let ours = a.snapshot_model_override();
    a.set_model_override(vec![]);
    a.restore_model_override(&prev, &ours);
    assert!(!a.has_model_override(), "user's revert is preserved");
}

thread_local! {
    /// The capturing test's buffer; other threads' events are dropped.
    static LOG_BUF: std::cell::RefCell<Option<Arc<Mutex<String>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Minimal `tracing` subscriber standing in for Go's `slog.TextHandler`:
/// renders each event as ` key=value ...` into the current thread's
/// [`LOG_BUF`]. Installed as the process-global default because scoped
/// dispatchers race the callsite interest cache under parallel tests.
struct LogCapture;

impl tracing::Subscriber for LogCapture {
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() <= tracing::Level::INFO && LOG_BUF.with(|b| b.borrow().is_some())
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Fields<'a>(&'a mut String);
        impl tracing::field::Visit for Fields<'_> {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                let _ = write!(self.0, " {}={v:?}", f.name());
            }
        }
        LOG_BUF.with(|b| {
            if let Some(buf) = b.borrow().as_ref() {
                let mut out = buf.lock().unwrap();
                event.record(&mut Fields(&mut out));
                out.push('\n');
            }
        });
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn test_model_logs_selection() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        tracing::subscriber::set_global_default(LogCapture)
            .expect("no other runtime test installs a global subscriber");
    });
    let buf = Arc::new(Mutex::new(String::new()));
    LOG_BUF.with(|b| *b.borrow_mut() = Some(buf.clone()));

    let a = Agent::builder("scanner", "test")
        .with_model(provider("anthropic/claude-sonnet-4-0"))
        .with_model(provider("openai/gpt-4o"))
        .build();

    let selected = a.model().unwrap();
    let out = std::mem::take(&mut *buf.lock().unwrap());
    assert!(out.contains("Model selected"), "{out}");
    assert!(out.contains("agent=scanner"), "{out}");
    assert!(out.contains(&selected.id().to_string()), "{out}");
    assert!(out.contains("pool_size=2"), "{out}");

    a.set_model_override(vec![provider("google/gemini-2.0-flash")]);
    let selected = a.model().unwrap();
    let out = buf.lock().unwrap().clone();
    assert_eq!(selected.id().to_string(), "google/gemini-2.0-flash");
    assert!(out.contains("google/gemini-2.0-flash"), "{out}");
    assert!(out.contains("pool_size=1"), "{out}");
    LOG_BUF.with(|b| *b.borrow_mut() = None);
}

#[test]
fn test_model_override_concurrent_access() {
    let a = Agent::builder("root", "test")
        .with_model(provider("default/x"))
        .build();
    let writer = {
        let a = a.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                a.set_model_override(vec![provider("override/x")]);
                a.set_model_override(vec![]);
            }
        })
    };
    let reader = {
        let a = a.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                assert!(a.model().is_some());
                let _ = a.has_model_override();
            }
        })
    };
    writer.join().unwrap();
    reader.join().unwrap();
}

#[tokio::test]
async fn test_agent_re_probe_recovery_does_not_emit_notice() {
    let stub = Arc::new(FlappyToolSet {
        errs: Mutex::new(VecDeque::from([Some("server unavailable"), None])),
        stubs: vec![tool("mcp_ping")],
    });
    let a = Agent::builder("root", "test")
        .with_tool_sets([stub as _])
        .build();

    let got = a.tools(&ctx()).await.unwrap();
    assert!(got.is_empty(), "turn 1: no tools while unavailable");
    let warnings = a.drain_warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("start failed"), "{warnings:?}");

    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(got.len(), 1, "turn 2: tool available after recovery");
    assert!(a.drain_warnings().is_empty(), "turn 2: recovery is silent");
}

#[tokio::test]
async fn test_agent_no_duplicate_start_warnings() {
    let boom = Some("server unavailable");
    let stub = Arc::new(FlappyToolSet {
        errs: Mutex::new(VecDeque::from([boom, boom, boom])),
        stubs: vec![tool("mcp_ping")],
    });
    let a = Agent::builder("root", "test")
        .with_tool_sets([stub as _])
        .build();

    a.tools(&ctx()).await.unwrap();
    assert_eq!(a.drain_warnings().len(), 1, "turn 1: one warning");
    a.tools(&ctx()).await.unwrap();
    assert!(a.drain_warnings().is_empty(), "turn 2: no duplicate");
    a.tools(&ctx()).await.unwrap();
    assert!(a.drain_warnings().is_empty(), "turn 3: no duplicate");
}

#[test]
fn test_agent_warnings_concurrent_access() {
    const WRITERS: usize = 8;
    const DRAINERS: usize = 4;
    const PER_WRITER: usize = 200;

    let a = Agent::new("root", "test");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writers: Vec<_> = (0..WRITERS)
        .map(|_| {
            let a = a.clone();
            std::thread::spawn(move || {
                for _ in 0..PER_WRITER {
                    a.add_tool_warning("boom".into());
                }
            })
        })
        .collect();
    let drainers: Vec<_> = (0..DRAINERS)
        .map(|_| {
            let (a, stop) = (a.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut drained = 0;
                while !stop.load(Ordering::SeqCst) {
                    drained += a.drain_warnings().len();
                }
                drained + a.drain_warnings().len()
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let drained: usize = drainers.into_iter().map(|d| d.join().unwrap()).sum();
    // Go asserts only the absence of races; the Rust port can also check
    // that no warning was lost or duplicated.
    assert_eq!(drained, WRITERS * PER_WRITER);
}

#[tokio::test]
async fn test_agent_tools_recovers_when_underlying_toolset_dies() {
    let stub = Arc::new(ReconnectingToolSet {
        stubs: vec![tool("mcp_ping")],
        ..Default::default()
    });
    let a = Agent::builder("root", "test")
        .with_tool_sets([stub.clone() as _])
        .build();

    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(got.len(), 1, "turn 1: available after initial start");
    assert!(a.drain_warnings().is_empty());
    {
        let st = stub.state.lock().unwrap();
        assert_eq!((st.start_calls, st.restart_calls), (1, 0));
        assert!(
            !st.started,
            "fixture simulates a session death after turn 1"
        );
    }

    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(got.len(), 1, "turn 2: available after recovery");
    assert!(a.drain_warnings().is_empty(), "silent recovery");
    let st = stub.state.lock().unwrap();
    assert_eq!((st.start_calls, st.restart_calls), (1, 1));
}

// #4001: a start already in flight (abandoned by the startup probe) must not
// block the turn, warn, or pile a second underlying Start on.
#[tokio::test(start_paused = true)]
async fn test_agent_tools_skips_start_already_in_flight() {
    let hung = HungStartToolSet::new(vec![tool("hung_tool")]);
    let ready = StubToolSet::new(None, vec![tool("ready_tool")], None);
    let a = Agent::builder("root", "test")
        .with_tool_sets([hung.clone() as _, ready as _])
        .with_tools([tool("static_tool")])
        .build();

    let owner = a.owners()[0].clone();
    let probe = tokio::spawn(async move { owner.start(&Context::background()).await });
    hung.entered.notified().await;

    let turn = {
        let a = a.clone();
        tokio::spawn(async move { a.tools(&Context::background()).await })
    };
    let got = tokio::time::timeout(Duration::from_secs(5), turn)
        .await
        .expect("Agent::tools blocked behind an in-flight toolset start")
        .unwrap()
        .unwrap();
    assert_eq!(sorted(tool_names(&got)), ["ready_tool", "static_tool"]);
    assert!(a.drain_warnings().is_empty(), "in-flight start is silent");
    assert_eq!(hung.calls(), 1, "no second underlying start");

    hung.release();
    probe.await.unwrap().unwrap();
    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(
        sorted(tool_names(&got)),
        ["hung_tool", "ready_tool", "static_tool"]
    );
    assert_eq!(hung.calls(), 1);
}

// #4001, other half: a turn-initiated start that wedges is bounded by
// DEFAULT_START_TIMEOUT and finishes silently in the background.
#[tokio::test(start_paused = true)]
async fn test_agent_tools_bounds_turn_initiated_start() {
    let hung = HungStartToolSet::new(vec![tool("hung_tool")]);
    let a = Agent::builder("root", "test")
        .with_tool_sets([hung.clone() as _])
        .with_tools([tool("static_tool")])
        .build();

    let begin = Instant::now();
    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(
        begin.elapsed(),
        DEFAULT_START_TIMEOUT,
        "gives up at the bound"
    );
    assert_eq!(tool_names(&got), ["static_tool"]);
    assert!(a.drain_warnings().is_empty(), "timed-out start is silent");

    hung.release();
    settle().await;
    let got = a.tools(&ctx()).await.unwrap();
    assert_eq!(sorted(tool_names(&got)), ["hung_tool", "static_tool"]);
    assert_eq!(hung.calls(), 1, "the abandoned attempt is the only start");
}

#[tokio::test(start_paused = true)]
async fn test_agent_stop_tool_sets_waits_for_in_flight_start() {
    let hung = HungStartToolSet::new(vec![]);
    let a = Agent::builder("root", "test")
        .with_tool_sets([hung.clone() as _])
        .build();

    let owner = a.owners()[0].clone();
    let start = tokio::spawn(async move { owner.start(&Context::background()).await });
    hung.entered.notified().await;

    let stop = {
        let a = a.clone();
        tokio::spawn(async move { a.stop_tool_sets(&Context::background()).await })
    };
    settle().await;
    assert!(
        !stop.is_finished(),
        "stop_tool_sets returned while start was still in flight"
    );

    hung.release();
    start.await.unwrap().unwrap();
    stop.await.unwrap().unwrap();
    assert_eq!(
        hung.stops(),
        1,
        "the started toolset is stopped, not leaked"
    );
}

/// Go `context.WithTimeout(ctx, d)`: a child context cancelled after `d`.
fn with_timeout(d: Duration) -> Context {
    let ctx = Context::background().child();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(d).await;
        token.cancel();
    });
    ctx
}

#[tokio::test(start_paused = true)]
async fn test_agent_stop_tool_sets_honors_context_while_start_in_flight() {
    let hung = HungStartToolSet::new(vec![]);
    let a = Agent::builder("root", "test")
        .with_tool_sets([hung.clone() as _])
        .build();

    let owner = a.owners()[0].clone();
    let start = tokio::spawn(async move { owner.start(&Context::background()).await });
    hung.entered.notified().await;

    let ctx = with_timeout(Duration::from_secs(1));
    let begin = Instant::now();
    let e = a.stop_tool_sets(&ctx).await.unwrap_err();
    assert!(e.to_string().contains("cancelled"), "{e}");
    assert_eq!(
        begin.elapsed(),
        Duration::from_secs(1),
        "gives up at the deadline"
    );
    assert_eq!(hung.stops(), 0, "no underlying stop while start is wedged");

    hung.release();
    start.await.unwrap().unwrap();
    assert_eq!(
        hung.stops(),
        1,
        "the abandoned stop request reaps the start"
    );
}

#[tokio::test]
async fn test_agent_stop_tool_sets_continues_past_stop_failure() {
    let failing_first = Arc::new(StopRecordingToolSet {
        stop_err: Some("first boom"),
        ..Default::default()
    });
    let failing_second = Arc::new(StopRecordingToolSet {
        stop_err: Some("second boom"),
        ..Default::default()
    });
    let healthy = Arc::new(StopRecordingToolSet::default());
    let a = Agent::builder("root", "test")
        .with_tool_sets([
            failing_first.clone() as _,
            failing_second.clone() as _,
            healthy.clone() as _,
        ])
        .build();
    for ts in a.owners() {
        ts.start(&ctx()).await.unwrap();
    }

    let e = a.stop_tool_sets(&ctx()).await.unwrap_err().to_string();
    assert!(e.contains("first boom"), "{e}");
    assert!(e.contains("second boom"), "{e}");
    assert_eq!(failing_first.stops.load(Ordering::SeqCst), 1);
    assert_eq!(failing_second.stops.load(Ordering::SeqCst), 1);
    assert_eq!(healthy.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn test_agent_stop_tool_sets_stops_later_toolsets_past_deadline() {
    let wedged = HungStartToolSet::new(vec![]);
    let responsive = HungStartToolSet::new(vec![]);
    responsive.release();
    let a = Agent::builder("root", "test")
        .with_tool_sets([wedged.clone() as _, responsive.clone() as _])
        .build();

    let owners = a.owners();
    let owner = owners[0].clone();
    let start = tokio::spawn(async move { owner.start(&Context::background()).await });
    wedged.entered.notified().await;
    owners[1].start(&ctx()).await.unwrap();

    let ctx = with_timeout(Duration::from_secs(1));
    let e = a.stop_tool_sets(&ctx).await.unwrap_err();
    assert!(e.to_string().contains("cancelled"), "{e}");
    assert_eq!(
        wedged.stops(),
        0,
        "no underlying stop while start is wedged"
    );
    assert_eq!(
        responsive.stops(),
        1,
        "a wedged earlier toolset must not abandon the later ones"
    );

    wedged.release();
    start.await.unwrap().unwrap();
    assert_eq!(
        wedged.stops(),
        1,
        "the abandoned stop request reaps the start"
    );
}
