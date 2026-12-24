//! Port of `pkg/tools/toon` plus the subset of `github.com/alpkeskin/gotoon`
//! it uses (`Encode` with default options: 2-space indent, `,` delimiter).

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use regex::Regex;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::Result;
use serde_json::{Map, Value};

pub struct ToonToolSet {
    inner: Arc<dyn ToolSet>,
    tool_regexps: Vec<Regex>,
}

/// Go `Wrap`: TOON-encodes the JSON object output of tools whose name
/// matches one of the comma-separated regexes in `spec`.
///
/// Deviation: Go `regexp.MustCompile` panics on a bad pattern; this returns the error.
pub fn wrap(inner: Arc<dyn ToolSet>, spec: &str) -> std::result::Result<Arc<dyn ToolSet>, regex::Error> {
    if spec.is_empty() {
        return Ok(inner);
    }
    let tool_regexps = spec
        .split(',')
        .map(|s| Regex::new(s.trim()))
        .collect::<std::result::Result<_, _>>()?;
    Ok(Arc::new(ToonToolSet {
        inner,
        tool_regexps,
    }))
}

impl ToonToolSet {
    fn matches(&self, name: &str) -> bool {
        self.tool_regexps.iter().any(|r| r.is_match(name))
    }
}

#[async_trait]
impl ToolSet for ToonToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        // `Tool` is cloned per listing, so inner cached slices are never re-wrapped.
        let mut tools = self.inner.tools(ctx).await?;
        for t in &mut tools {
            if self.matches(&t.name) {
                if let Some(h) = t.handler.take() {
                    t.handler = Some(Arc::new(ToonHandler(h)));
                }
            }
        }
        Ok(tools)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

struct ToonHandler(Arc<dyn ToolHandler>);

#[async_trait]
impl ToolHandler for ToonHandler {
    async fn call(&self, ctx: &Context, call: &ToolCall, rt: &dyn ToolRuntime) -> Result<ToolCallResult> {
        let mut res = self.0.call(ctx, call, rt).await?;
        if let Ok(Value::Object(o)) = serde_json::from_str::<Value>(&res.output) {
            res.output = encode(&Value::Object(o));
        }
        Ok(res)
    }
}

const DELIM: &str = ",";
const INDENT: usize = 2;

/// gotoon `Encode` with default options.
pub fn encode(v: &Value) -> String {
    if is_primitive(v) {
        return encode_primitive(v);
    }
    let mut w = Writer::default();
    match v {
        Value::Array(a) => encode_array("", a, &mut w, 0),
        Value::Object(o) => encode_object(o, &mut w, 0),
        _ => {}
    }
    w.lines.join("\n")
}

#[derive(Default)]
struct Writer {
    lines: Vec<String>,
}

impl Writer {
    fn push(&mut self, depth: usize, line: impl AsRef<str>) {
        self.lines
            .push(format!("{}{}", " ".repeat(depth * INDENT), line.as_ref()));
    }
}

fn is_primitive(v: &Value) -> bool {
    !matches!(v, Value::Array(_) | Value::Object(_))
}

fn all_primitives(a: &[Value]) -> bool {
    a.iter().all(is_primitive)
}

fn sorted_keys(o: &Map<String, Value>) -> Vec<&String> {
    let mut k: Vec<_> = o.keys().collect();
    k.sort();
    k
}

fn encode_primitive(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format_number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => encode_string(s),
        _ => "null".into(),
    }
}

// Go: integers when `f == float64(int64(f))`, else 'f' with shortest precision.
fn format_number(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18 {
        return (f as i64).to_string();
    }
    if !f.is_finite() {
        return "null".into();
    }
    format!("{f}")
}

fn encode_string(s: &str) -> String {
    if is_safe_unquoted(s) {
        s.to_string()
    } else {
        format!("\"{}\"", escape(s))
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn is_numeric_like(s: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?$|^0\d+$").unwrap())
        .is_match(s)
}

fn is_safe_unquoted(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && !matches!(s, "true" | "false" | "null")
        && !is_numeric_like(s)
        && !s.contains(':')
        && !s.contains('"')
        && !s.contains('\\')
        && !s.contains(['[', ']', '{', '}'])
        && !s.contains(['\n', '\r', '\t'])
        && !s.contains(DELIM)
        && !s.starts_with('-')
}

fn encode_key(k: &str) -> String {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    if RE
        .get_or_init(|| Regex::new(r"^[A-Za-z_][\w.]*$").unwrap())
        .is_match(k)
    {
        k.to_string()
    } else {
        format!("\"{}\"", escape(k))
    }
}

fn header(len: usize, key: &str, fields: &[&String]) -> String {
    let mut s = String::new();
    if !key.is_empty() {
        s.push_str(&encode_key(key));
    }
    s.push_str(&format!("[{len}]"));
    if !fields.is_empty() {
        let f: Vec<String> = fields.iter().map(|f| encode_key(f)).collect();
        s.push_str(&format!("{{{}}}", f.join(DELIM)));
    }
    s.push(':');
    s
}

fn join_values<'a>(vals: impl Iterator<Item = &'a Value>) -> String {
    vals.map(encode_primitive).collect::<Vec<_>>().join(DELIM)
}

fn inline_array(vals: &[Value], key: &str) -> String {
    let h = header(vals.len(), key, &[]);
    if vals.is_empty() {
        h
    } else {
        format!("{h} {}", join_values(vals.iter()))
    }
}

fn encode_object(o: &Map<String, Value>, w: &mut Writer, depth: usize) {
    for k in sorted_keys(o) {
        encode_kv(k, &o[k], w, depth);
    }
}

fn encode_kv(key: &str, v: &Value, w: &mut Writer, depth: usize) {
    let ek = encode_key(key);
    match v {
        Value::Array(a) => encode_array(key, a, w, depth),
        Value::Object(o) => {
            w.push(depth, format!("{ek}:"));
            if !o.is_empty() {
                encode_object(o, w, depth + 1);
            }
        }
        p => w.push(depth, format!("{ek}: {}", encode_primitive(p))),
    }
}

fn tabular_header(objs: &[&Map<String, Value>]) -> Option<Vec<String>> {
    let first = objs.first()?;
    if first.is_empty() {
        return None;
    }
    let keys: Vec<String> = sorted_keys(first).into_iter().cloned().collect();
    let ok = objs.iter().all(|o| {
        o.len() == keys.len() && keys.iter().all(|k| o.get(k).is_some_and(is_primitive))
    });
    ok.then_some(keys)
}

fn as_objects(a: &[Value]) -> Option<Vec<&Map<String, Value>>> {
    a.iter().map(Value::as_object).collect()
}

fn write_rows(objs: &[&Map<String, Value>], keys: &[String], w: &mut Writer, depth: usize) {
    for o in objs {
        w.push(depth, join_values(keys.iter().map(|k| &o[k])));
    }
}

fn encode_array(key: &str, a: &[Value], w: &mut Writer, depth: usize) {
    if a.is_empty() {
        w.push(depth, header(0, key, &[]));
        return;
    }
    if all_primitives(a) {
        w.push(depth, inline_array(a, key));
        return;
    }
    let all_arrays = a.iter().all(Value::is_array);
    if all_arrays
        && a.iter()
            .all(|v| v.as_array().is_some_and(|x| all_primitives(x)))
    {
        w.push(depth, header(a.len(), key, &[]));
        for v in a {
            w.push(depth + 1, format!("- {}", inline_array(v.as_array().unwrap(), "")));
        }
        return;
    }
    if let Some(objs) = as_objects(a) {
        if let Some(keys) = tabular_header(&objs) {
            let refs: Vec<&String> = keys.iter().collect();
            w.push(depth, header(a.len(), key, &refs));
            write_rows(&objs, &keys, w, depth + 1);
            return;
        }
    }
    encode_list(key, a, w, depth);
}

fn encode_list(key: &str, a: &[Value], w: &mut Writer, depth: usize) {
    w.push(depth, header(a.len(), key, &[]));
    for item in a {
        match item {
            Value::Array(x) => {
                if all_primitives(x) {
                    w.push(depth + 1, format!("- {}", inline_array(x, "")));
                }
            }
            Value::Object(o) => encode_object_list_item(o, w, depth + 1),
            p => w.push(depth + 1, format!("- {}", encode_primitive(p))),
        }
    }
}

fn encode_object_list_item(o: &Map<String, Value>, w: &mut Writer, depth: usize) {
    let keys = sorted_keys(o);
    let Some(first) = keys.first() else {
        w.push(depth, "-");
        return;
    };
    let ek = encode_key(first);
    match &o[*first] {
        Value::Array(arr) => {
            if all_primitives(arr) {
                w.push(depth, format!("- {}", inline_array(arr, first)));
            } else if let Some(objs) = as_objects(arr) {
                if let Some(hk) = tabular_header(&objs) {
                    let refs: Vec<&String> = hk.iter().collect();
                    w.push(depth, format!("- {}", header(arr.len(), first, &refs)));
                    write_rows(&objs, &hk, w, depth + 1);
                } else {
                    w.push(depth, format!("- {ek}[{}]:", arr.len()));
                    for o in objs {
                        encode_object_list_item(o, w, depth + 1);
                    }
                }
            } else {
                w.push(depth, format!("- {ek}[{}]:", arr.len()));
                for item in arr {
                    match item {
                        Value::Array(x) if all_primitives(x) => {
                            w.push(depth + 1, format!("- {}", inline_array(x, "")))
                        }
                        Value::Array(_) => {}
                        Value::Object(io) => encode_object_list_item(io, w, depth + 1),
                        p => w.push(depth + 1, format!("- {}", encode_primitive(p))),
                    }
                }
            }
        }
        Value::Object(nested) => {
            w.push(depth, format!("- {ek}:"));
            if !nested.is_empty() {
                encode_object(nested, w, depth + 2);
            }
        }
        p => w.push(depth, format!("- {ek}: {}", encode_primitive(p))),
    }
    for k in &keys[1..] {
        encode_kv(k, &o[*k], w, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::NoopRuntime;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixed(String, Arc<AtomicUsize>);
    #[async_trait]
    impl ToolHandler for Fixed {
        async fn call(&self, _: &Context, _: &ToolCall, _: &dyn ToolRuntime) -> Result<ToolCallResult> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(ToolCallResult::success(self.0.clone()))
        }
    }

    struct Mock(Vec<Tool>);
    #[async_trait]
    impl ToolSet for Mock {
        async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
            Ok(self.0.clone())
        }
    }

    fn tool(output: &str, calls: Arc<AtomicUsize>) -> Tool {
        Tool {
            name: "test_tool".into(),
            handler: Some(Arc::new(Fixed(output.into(), calls))),
            ..Default::default()
        }
    }

    async fn run(ts: &Arc<dyn ToolSet>) -> String {
        let ctx = Context::background();
        let tools = ts.tools(&ctx).await.unwrap();
        assert_eq!(tools.len(), 1);
        let h = tools[0].handler.clone().unwrap();
        h.call(&ctx, &ToolCall::default(), &NoopRuntime).await.unwrap().output
    }

    // Port of TestToon.
    #[tokio::test]
    async fn toon_rows() {
        let rows = [
            ("json", r#"{"key": "value", "number": 42}"#, "test_tool", "key: value\nnumber: 42"),
            ("not json", "plain text output", "test_tool", "plain text output"),
            (
                "not matched",
                r#"{"key": "value", "number": 42}"#,
                "other_tool",
                r#"{"key": "value", "number": 42}"#,
            ),
        ];
        for (name, out, filter, want) in rows {
            let inner: Arc<dyn ToolSet> =
                Arc::new(Mock(vec![tool(out, Arc::new(AtomicUsize::new(0)))]));
            let w = wrap(inner, filter).unwrap();
            assert_eq!(run(&w).await, want, "{name}");
        }
    }

    // Port of TestToonDoesNotMutateInnerSlice.
    #[tokio::test]
    async fn does_not_mutate_inner_slice() {
        let calls = Arc::new(AtomicUsize::new(0));
        let inner = Arc::new(Mock(vec![tool(r#"{"key": "value"}"#, calls.clone())]));
        let w = wrap(inner.clone(), "test_.*,.*_tool").unwrap();
        for _ in 0..3 {
            assert_eq!(run(&w).await, "key: value");
        }
        let raw: Arc<dyn ToolSet> = inner;
        assert_eq!(run(&raw).await, r#"{"key": "value"}"#);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn empty_spec_returns_inner_and_bad_regex_errors() {
        let inner: Arc<dyn ToolSet> = Arc::new(Mock(vec![]));
        assert!(Arc::ptr_eq(&wrap(inner.clone(), "").unwrap(), &inner));
        assert!(wrap(inner, "(").is_err());
    }

    // gotoon README examples.
    #[test]
    fn encoder_matches_gotoon_examples() {
        let v = json!({"users": [{"id": 1, "name": "Alice", "role": "admin"}, {"id": 2, "name": "Bob", "role": "user"}]});
        assert_eq!(encode(&v), "users[2]{id,name,role}:\n  1,Alice,admin\n  2,Bob,user");
        assert_eq!(encode(&json!({"tags": ["admin", "ops", "dev"]})), "tags[3]: admin,ops,dev");
        assert_eq!(
            encode(&json!({"user": {"id": 123, "name": "Ada"}})),
            "user:\n  id: 123\n  name: Ada"
        );
        assert_eq!(
            encode(&json!({"items": [1, "text", {"key": "value"}]})),
            "items[3]:\n  - 1\n  - text\n  - key: value"
        );
        assert_eq!(
            encode(&json!({"items": [{"sku": "A1", "qty": 2, "price": 9.99}, {"sku": "B2", "qty": 1, "price": 14.5}]})),
            "items[2]{price,qty,sku}:\n  9.99,2,A1\n  14.5,1,B2"
        );
    }

    #[test]
    fn quoting_rules() {
        let v = json!({"a": "", "b": " pad ", "c": "true", "d": "42", "e": "x:y", "f": "a,b", "g": "-x", "h": "hello 👋", "i": null, "my key": 1.5, "j": []});
        assert_eq!(
            encode(&v),
            "a: \"\"\nb: \" pad \"\nc: \"true\"\nd: \"42\"\ne: \"x:y\"\nf: \"a,b\"\ng: \"-x\"\nh: hello 👋\ni: null\nj[0]:\n\"my key\": 1.5"
        );
    }
}
