//! Port of `pkg/tools/builtin/openurl/openurl_test.go` and
//! `expander_test.go`. Go's `js.NewJsExpander(MapEnvProvider)` is stood in
//! for by [`MapExpander`], which resolves `${env.NAME}` from a map (the JS
//! engine is not ported).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::*;

fn ctx() -> Context {
    Context::background()
}

struct MapExpander(HashMap<String, String>);

#[async_trait]
impl UrlExpander for MapExpander {
    async fn expand(&self, _: &Context, text: &str, _: &HashMap<String, String>) -> String {
        let re = regex::Regex::new(r"\$\{env\.([A-Za-z_][A-Za-z0-9_]*)\}").unwrap();
        re.replace_all(text, |c: &regex::Captures| {
            self.0.get(&c[1]).cloned().unwrap_or_default()
        })
        .into_owned()
    }
}

fn map_expander(k: &str, v: &str) -> Option<Arc<dyn UrlExpander>> {
    Some(Arc::new(MapExpander(HashMap::from([(
        k.to_string(),
        v.to_string(),
    )]))))
}

/// An opener that records the URL it was given.
fn recording() -> (Arc<Mutex<String>>, Options) {
    let opened = Arc::new(Mutex::new(String::new()));
    let o = opened.clone();
    let opts = Options::default().with_opener(move |_, url| {
        *o.lock().unwrap() = url.to_string();
        Ok(())
    });
    (opened, opts)
}

// Go TestOpenURL_Opens.
#[tokio::test]
async fn opens() {
    let (opened, opts) = recording();
    let tool = OpenUrlToolSet::new("https://example.com/dashboard", opts);
    let r = tool.call_tool(&ctx()).await;
    assert!(!r.is_error);
    assert_eq!(*opened.lock().unwrap(), "https://example.com/dashboard");
    assert!(r.output.contains("https://example.com/dashboard"));
}

// Go TestOpenURL_OpenerError.
#[tokio::test]
async fn opener_error() {
    let tool = OpenUrlToolSet::new(
        "https://example.com",
        Options::default().with_opener(|_, _| Err("boom".into())),
    );
    let r = tool.call_tool(&ctx()).await;
    assert!(r.is_error);
    assert!(r.output.contains("boom"));
}

// Go TestOpenURL_ExpandsEnv.
#[tokio::test]
async fn expands_env() {
    let (opened, opts) = recording();
    let tool = OpenUrlToolSet::new(
        "https://docs.example.com/${env.DOCS_VERSION}",
        opts.with_expander(map_expander("DOCS_VERSION", "v2")),
    );
    tool.call_tool(&ctx()).await;
    assert_eq!(*opened.lock().unwrap(), "https://docs.example.com/v2");
}

// Go TestOpenURL_CustomName.
#[tokio::test]
async fn custom_name() {
    let tool = OpenUrlToolSet::new(
        "https://example.com",
        Options::default().with_name("open_dashboard"),
    );
    let list = tool.tools(&ctx()).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "open_dashboard");
}

// Go TestOpenURL_DefaultName.
#[tokio::test]
async fn default_name() {
    let list = OpenUrlToolSet::new("https://example.com", Options::default())
        .tools(&ctx())
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, TOOL_NAME_OPEN_URL);
}

// Go TestOpenURL_OpenerNotCanceled: a canceled turn must not reach the
// fire-and-forget launcher.
#[tokio::test]
async fn opener_not_canceled() {
    let canceled = ctx();
    canceled.cancel.cancel();
    let saw_cancel = Arc::new(Mutex::new(None));
    let s = saw_cancel.clone();
    let tool = OpenUrlToolSet::new(
        "https://example.com",
        Options::default().with_opener(move |c, _| {
            *s.lock().unwrap() = Some(c.is_cancelled());
            Ok(())
        }),
    );
    let r = tool.call_tool(&canceled).await;
    assert!(!r.is_error);
    assert_eq!(
        *saw_cancel.lock().unwrap(),
        Some(false),
        "opener must receive a non-canceled context"
    );
}

// Go TestOpenURL_RejectsUnsafeURLs (5 subcases), with the REAL default
// opener: validation rejects before any process is spawned.
#[tokio::test]
async fn rejects_unsafe_urls() {
    for (name, url, expander) in [
        ("leading dash flag", "-foo", None),
        ("double dash flag", "--version", None),
        ("schemeless host", "example.com", None),
        ("empty", "", None),
        (
            "env expands to flag",
            "${env.FLAG}",
            map_expander("FLAG", "-malicious"),
        ),
    ] {
        let tool = OpenUrlToolSet::new(url, Options::default().with_expander(expander));
        let r = tool.call_tool(&ctx()).await;
        assert!(r.is_error, "{name}: unsafe URL {url:?} must be rejected");
    }
}

// Go TestCreateToolSet_RequiresURL.
#[test]
fn create_requires_url() {
    let ts = latest::Toolset {
        r#type: "open_url".into(),
        ..Default::default()
    };
    assert!(OpenUrlToolSet::create(&ts, None).is_err());
}

// Go TestCreateToolSet_OK.
#[tokio::test]
async fn create_ok() {
    let ts = latest::Toolset {
        r#type: "open_url".into(),
        url: "https://example.com".into(),
        ..Default::default()
    };
    let tool = OpenUrlToolSet::create(&ts, None).unwrap();
    assert_eq!(tool.tools(&ctx()).await.unwrap().len(), 1);
    let as_toolset: Arc<dyn ToolSet> = tool;
    assert!(crate::graph::as_::<dyn Instructable>(&as_toolset).is_some());
}

struct RecordingExpander(AtomicUsize);

#[async_trait]
impl UrlExpander for RecordingExpander {
    async fn expand(&self, _: &Context, _: &str, _: &HashMap<String, String>) -> String {
        self.0.fetch_add(1, Ordering::SeqCst);
        "https://example.com/resolved".into()
    }
}

// Go TestURLExpanderAtCallSite: expansion happens per call, not in Tools().
#[tokio::test]
async fn url_expander_at_call_site() {
    let expander = Arc::new(RecordingExpander(AtomicUsize::new(0)));
    let (opened, opts) = recording();
    let tool = OpenUrlToolSet::new(
        "https://example.com/${env.VALUE}",
        opts.with_expander(Some(expander.clone())),
    );
    tool.tools(&ctx()).await.unwrap();
    assert_eq!(expander.0.load(Ordering::SeqCst), 0);
    for _ in 0..2 {
        tool.call_tool(&ctx()).await;
    }
    assert_eq!(expander.0.load(Ordering::SeqCst), 2);
    assert_eq!(*opened.lock().unwrap(), "https://example.com/resolved");
}

// Go TestNilURLExpanderSkipsExpansion: nil and typed-nil both collapse into
// `None`, which opens the URL unexpanded.
#[tokio::test]
async fn nil_url_expander_skips_expansion() {
    let (opened, opts) = recording();
    let tool = OpenUrlToolSet::new("https://example.com/${env.VALUE}", opts.with_expander(None));
    tool.call_tool(&ctx()).await;
    assert!(!tool.has_expander());
    assert_eq!(*opened.lock().unwrap(), "https://example.com/${env.VALUE}");
}

// Port-side: the tool handler takes no arguments and opens through the
// configured opener.
#[tokio::test]
async fn handler_ignores_arguments() {
    let (opened, opts) = recording();
    let tool = OpenUrlToolSet::new("https://example.com/x", opts);
    let list = tool.tools(&ctx()).await.unwrap();
    let call = ruagent_core::tools::ToolCall {
        function: ruagent_core::tools::FunctionCall {
            name: TOOL_NAME_OPEN_URL.into(),
            arguments: String::new(),
        },
        ..Default::default()
    };
    let r = list[0]
        .handler
        .clone()
        .unwrap()
        .call(&ctx(), &call, &ruagent_core::tools::NoopRuntime)
        .await
        .unwrap();
    assert_eq!(r.output, "Opened https://example.com/x");
    assert_eq!(*opened.lock().unwrap(), "https://example.com/x");
    assert_eq!(list[0].output_schema["type"], "string");
    assert_eq!(list[0].annotations.title, "Open URL");
}
