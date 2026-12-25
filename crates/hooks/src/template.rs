//! Minimal port of Go `text/template`, enough for hook prompts and the
//! add_context builtin: text and `{{ }}` actions with trim markers and
//! comments, field chains (`.A.B`), literals, pipelines, parenthesised
//! sub-pipelines, `if`/`else if`/`else`, `with`, `range`, and the builtin
//! functions `and or not len index print printf println eq ne lt le gt ge`
//! plus caller-supplied ones. `define`/`template`/`block` and variables are
//! not supported (parse error). Fields use Go struct names (`.SessionID`),
//! as in Go; map keys use their JSON names.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::Value;

/// Template data. `Struct` keeps its JSON form for `toJSON`.
#[derive(Debug, Clone, PartialEq)]
pub enum TVal {
    /// Go nil pointer / interface.
    Nil,
    /// A missing map key under the default `missingkey` option.
    NoValue,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<TVal>),
    Map(BTreeMap<String, TVal>),
    Struct(Arc<StructVal>),
}

#[derive(Debug, PartialEq)]
pub struct StructVal {
    pub fields: Vec<(&'static str, TVal)>,
    pub json: Value,
}

impl TVal {
    pub fn structure(fields: Vec<(&'static str, TVal)>, json: Value) -> TVal {
        TVal::Struct(Arc::new(StructVal { fields, json }))
    }

    /// JSON objects become maps (keyed by JSON name).
    pub fn from_json(v: &Value) -> TVal {
        match v {
            Value::Null => TVal::Nil,
            Value::Bool(b) => TVal::Bool(*b),
            Value::Number(n) => n
                .as_i64()
                .map(TVal::Int)
                .unwrap_or_else(|| TVal::Float(n.as_f64().unwrap_or(0.0))),
            Value::String(s) => TVal::Str(s.clone()),
            Value::Array(a) => TVal::List(a.iter().map(TVal::from_json).collect()),
            Value::Object(o) => {
                TVal::Map(o.iter().map(|(k, v)| (k.clone(), TVal::from_json(v))).collect())
            }
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            TVal::Nil | TVal::NoValue => Value::Null,
            TVal::Bool(b) => Value::Bool(*b),
            TVal::Int(i) => Value::from(*i),
            TVal::Float(f) => Value::from(*f),
            TVal::Str(s) => Value::String(s.clone()),
            TVal::List(l) => Value::Array(l.iter().map(TVal::to_json).collect()),
            TVal::Map(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
            TVal::Struct(s) => s.json.clone(),
        }
    }

    fn truth(&self) -> bool {
        match self {
            TVal::Nil | TVal::NoValue => false,
            TVal::Bool(b) => *b,
            TVal::Int(i) => *i != 0,
            TVal::Float(f) => *f != 0.0,
            TVal::Str(s) => !s.is_empty(),
            TVal::List(l) => !l.is_empty(),
            TVal::Map(m) => !m.is_empty(),
            TVal::Struct(_) => true,
        }
    }

    /// Go `fmt` `%v`.
    pub fn format(&self) -> String {
        match self {
            TVal::Nil => "<nil>".into(),
            TVal::NoValue => "<no value>".into(),
            TVal::Bool(b) => b.to_string(),
            TVal::Int(i) => i.to_string(),
            TVal::Float(f) => format_float(*f),
            TVal::Str(s) => s.clone(),
            TVal::List(l) => {
                let items: Vec<String> = l.iter().map(TVal::format).collect();
                format!("[{}]", items.join(" "))
            }
            TVal::Map(m) => {
                let items: Vec<String> = m.iter().map(|(k, v)| format!("{k}:{}", v.format())).collect();
                format!("map[{}]", items.join(" "))
            }
            TVal::Struct(s) => {
                let items: Vec<String> = s.fields.iter().map(|(_, v)| v.format()).collect();
                format!("{{{}}}", items.join(" "))
            }
        }
    }
}

fn format_float(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e21 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

/// A caller-supplied template function.
pub type Func = Arc<dyn Fn(&[TVal]) -> Result<TVal, String> + Send + Sync>;

#[derive(Clone, Default)]
pub struct Funcs(BTreeMap<&'static str, Func>);

impl Funcs {
    pub fn with(mut self, name: &'static str, f: Func) -> Self {
        self.0.insert(name, f);
        self
    }
}

const BUILTINS: &[&str] = &[
    "and", "or", "not", "len", "index", "print", "printf", "println", "eq", "ne", "lt", "le", "gt",
    "ge",
];

#[derive(Debug, Clone)]
enum Operand {
    Dot,
    Field(Vec<String>),
    Lit(TVal),
    Ident(String),
    Sub(Box<Pipeline>, Vec<String>),
}

type Command = Vec<Operand>;
type Pipeline = Vec<Command>;

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Action(Pipeline),
    If(Pipeline, Vec<Node>, Vec<Node>),
    With(Pipeline, Vec<Node>, Vec<Node>),
    Range(Pipeline, Vec<Node>, Vec<Node>),
}

/// A parsed template.
#[derive(Clone)]
pub struct Template {
    name: String,
    nodes: Vec<Node>,
    funcs: Funcs,
    missing_key_error: bool,
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Template").field("name", &self.name).finish()
    }
}

enum Tok {
    Text(String),
    Action(String, usize),
}

fn lex(src: &str, name: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let mut rest = src;
    let mut line = 1;
    while let Some(start) = rest.find("{{") {
        let mut text = &rest[..start];
        let mut inner = &rest[start + 2..];
        if inner.starts_with("- ") || inner.starts_with("-\t") || inner.starts_with("-\n") {
            text = text.trim_end();
            inner = &inner[1..];
        }
        let Some(end) = inner.find("}}") else {
            return Err(format!("template: {name}:{line}: unclosed action"));
        };
        let mut body = &inner[..end];
        let mut after = &inner[end + 2..];
        if body.ends_with(" -") || body.ends_with("\t-") || body.ends_with("\n-") {
            body = &body[..body.len() - 1];
            after = after.trim_start();
        }
        line += text.matches('\n').count();
        toks.push(Tok::Text(text.to_string()));
        toks.push(Tok::Action(body.trim().to_string(), line));
        line += body.matches('\n').count();
        rest = after;
    }
    toks.push(Tok::Text(rest.to_string()));
    Ok(toks)
}

/// Parsed node run plus the terminator (`{{end}}`/`{{else}}` keyword and line)
/// that stopped it.
type NodesResult = Result<(Vec<Node>, Option<(String, usize)>), String>;

struct Parser<'a> {
    name: &'a str,
    funcs: &'a Funcs,
}

impl Parser<'_> {
    fn err(&self, line: usize, msg: impl std::fmt::Display) -> String {
        format!("template: {}:{line}: {msg}", self.name)
    }

    /// Parses nodes until `{{end}}`/`{{else}}`; returns the terminator.
    fn nodes(
        &self,
        toks: &mut std::iter::Peekable<std::vec::IntoIter<Tok>>,
    ) -> NodesResult {
        let mut out = Vec::new();
        while let Some(tok) = toks.next() {
            match tok {
                Tok::Text(t) => {
                    if !t.is_empty() {
                        out.push(Node::Text(t));
                    }
                }
                Tok::Action(a, line) => {
                    if a.starts_with("/*") {
                        if !a.ends_with("*/") {
                            return Err(self.err(line, "unclosed comment"));
                        }
                        continue;
                    }
                    let (kw, rest) = split_keyword(&a);
                    match kw {
                        "end" | "else" => return Ok((out, Some((a.clone(), line)))),
                        "if" | "with" | "range" => out.push(self.control(kw, rest, line, toks)?),
                        "define" | "template" | "block" | "break" | "continue" => {
                            return Err(self.err(line, format!("{kw:?} is not supported")))
                        }
                        _ => {
                            if a.is_empty() {
                                return Err(self.err(line, "missing value for command"));
                            }
                            out.push(Node::Action(self.pipeline(&a, line)?));
                        }
                    }
                }
            }
        }
        Ok((out, None))
    }

    fn control(
        &self,
        kw: &str,
        rest: &str,
        line: usize,
        toks: &mut std::iter::Peekable<std::vec::IntoIter<Tok>>,
    ) -> Result<Node, String> {
        let pipe = self.pipeline(rest, line)?;
        let (body, term) = self.nodes(toks)?;
        let Some((term, tline)) = term else {
            return Err(self.err(line, format!("unexpected EOF in {kw}")));
        };
        let mut els = Vec::new();
        if term != "end" {
            let (_, after_else) = split_keyword(&term);
            let (k2, r2) = split_keyword(after_else);
            if kw == "if" && k2 == "if" {
                // `else if` chains share the outer `end`.
                els.push(self.control("if", r2, tline, toks)?);
            } else if !after_else.is_empty() {
                return Err(self.err(tline, format!("unexpected {after_else:?} in else")));
            } else {
                let (e, t2) = self.nodes(toks)?;
                match t2 {
                    Some((t, _)) if t == "end" => els = e,
                    _ => return Err(self.err(tline, format!("expected end; found {t2:?}"))),
                }
            }
        }
        Ok(match kw {
            "if" => Node::If(pipe, body, els),
            "with" => Node::With(pipe, body, els),
            _ => Node::Range(pipe, body, els),
        })
    }

    fn pipeline(&self, src: &str, line: usize) -> Result<Pipeline, String> {
        let words = tokenize(src).map_err(|e| self.err(line, e))?;
        let mut pipe = Vec::new();
        let mut cmd = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = &words[i];
            i += 1;
            if w == "|" {
                if cmd.is_empty() {
                    return Err(self.err(line, "missing command in pipeline"));
                }
                pipe.push(std::mem::take(&mut cmd));
                continue;
            }
            if w == "(" {
                let mut depth = 1;
                let start = i;
                while i < words.len() && depth > 0 {
                    match words[i].as_str() {
                        "(" => depth += 1,
                        ")" => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                if depth != 0 {
                    return Err(self.err(line, "unclosed left paren"));
                }
                let inner = words[start..i - 1].join(" ");
                let sub = self.pipeline_words(&words[start..i - 1], &inner, line)?;
                let mut chain = Vec::new();
                while i < words.len() && words[i].starts_with('.') && words[i].len() > 1 {
                    chain.extend(words[i][1..].split('.').map(str::to_string));
                    i += 1;
                }
                cmd.push(Operand::Sub(Box::new(sub), chain));
                continue;
            }
            cmd.push(self.operand(w, line)?);
        }
        if cmd.is_empty() {
            return Err(self.err(line, "missing value for command"));
        }
        pipe.push(cmd);
        Ok(pipe)
    }

    fn pipeline_words(&self, _words: &[String], src: &str, line: usize) -> Result<Pipeline, String> {
        self.pipeline(src, line)
    }

    fn operand(&self, w: &str, line: usize) -> Result<Operand, String> {
        if w == "." {
            return Ok(Operand::Dot);
        }
        if let Some(path) = w.strip_prefix('.') {
            return Ok(Operand::Field(path.split('.').map(str::to_string).collect()));
        }
        if let Some(s) = w.strip_prefix('"') {
            return unquote(s)
                .map(|s| Operand::Lit(TVal::Str(s)))
                .ok_or_else(|| self.err(line, format!("bad string {w}")));
        }
        if let Some(s) = w.strip_prefix('`') {
            return Ok(Operand::Lit(TVal::Str(s.trim_end_matches('`').to_string())));
        }
        match w {
            "true" => return Ok(Operand::Lit(TVal::Bool(true))),
            "false" => return Ok(Operand::Lit(TVal::Bool(false))),
            "nil" => return Ok(Operand::Lit(TVal::Nil)),
            _ => {}
        }
        if w.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+') {
            if let Ok(i) = w.parse::<i64>() {
                return Ok(Operand::Lit(TVal::Int(i)));
            }
            if let Ok(f) = w.parse::<f64>() {
                return Ok(Operand::Lit(TVal::Float(f)));
            }
            return Err(self.err(line, format!("bad number syntax: {w:?}")));
        }
        if w.starts_with('$') {
            return Err(self.err(line, "template variables are not supported"));
        }
        if BUILTINS.contains(&w) || self.funcs.0.contains_key(w) {
            return Ok(Operand::Ident(w.to_string()));
        }
        Err(self.err(line, format!("function {w:?} not defined")))
    }
}

fn split_keyword(a: &str) -> (&str, &str) {
    let a = a.trim();
    match a.find(|c: char| c.is_whitespace()) {
        Some(i) => (&a[..i], a[i..].trim()),
        None => (a, ""),
    }
}

/// Splits an action into words: quoted strings, `(`, `)`, `|`, and runs.
fn tokenize(src: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if matches!(c, '(' | ')' | '|') {
            out.push(c.to_string());
            i += 1;
            continue;
        }
        if c == '"' || c == '`' {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i] != c {
                if c == '"' && chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated quoted string".into());
            }
            i += 1;
            out.push(chars[start..i].iter().collect());
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], '(' | ')' | '|') {
            i += 1;
        }
        out.push(chars[start..i].iter().collect());
    }
    Ok(out)
}

fn unquote(s: &str) -> Option<String> {
    serde_json::from_str::<String>(&format!("\"{s}")).ok()
}

impl Template {
    /// Go `template.New(name).Funcs(funcs).Parse(src)`.
    pub fn parse(name: &str, src: &str, funcs: Funcs) -> Result<Template, String> {
        let parser = Parser { name, funcs: &funcs };
        let mut toks = lex(src, name)?.into_iter().peekable();
        let (nodes, term) = parser.nodes(&mut toks)?;
        if let Some((t, line)) = term {
            return Err(parser.err(line, format!("unexpected {{{{{t}}}}}")));
        }
        Ok(Template {
            name: name.to_string(),
            nodes,
            funcs,
            missing_key_error: false,
        })
    }

    /// Go `Option("missingkey=error")`.
    pub fn missing_key_error(mut self) -> Self {
        self.missing_key_error = true;
        self
    }

    pub fn execute(&self, data: &TVal) -> Result<String, String> {
        let mut out = String::new();
        self.walk(&self.nodes, data, &mut out)?;
        Ok(out)
    }

    fn err(&self, msg: impl std::fmt::Display) -> String {
        format!("template: {}: {msg}", self.name)
    }

    fn walk(&self, nodes: &[Node], dot: &TVal, out: &mut String) -> Result<(), String> {
        for n in nodes {
            match n {
                Node::Text(t) => out.push_str(t),
                Node::Action(p) => out.push_str(&self.pipe(p, dot)?.format()),
                Node::If(p, body, els) => {
                    let v = self.pipe(p, dot)?;
                    self.walk(if v.truth() { body } else { els }, dot, out)?;
                }
                Node::With(p, body, els) => {
                    let v = self.pipe(p, dot)?;
                    if v.truth() {
                        self.walk(body, &v, out)?;
                    } else {
                        self.walk(els, dot, out)?;
                    }
                }
                Node::Range(p, body, els) => {
                    let items: Vec<TVal> = match self.pipe(p, dot)? {
                        TVal::List(l) => l,
                        TVal::Map(m) => m.into_values().collect(),
                        TVal::Nil | TVal::NoValue => Vec::new(),
                        TVal::Int(n) => (0..n).map(TVal::Int).collect(),
                        other => {
                            return Err(self.err(format!("range can't iterate over {}", other.format())))
                        }
                    };
                    if items.is_empty() {
                        self.walk(els, dot, out)?;
                    }
                    for item in &items {
                        self.walk(body, item, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn pipe(&self, p: &Pipeline, dot: &TVal) -> Result<TVal, String> {
        let mut prev: Option<TVal> = None;
        for cmd in p {
            prev = Some(self.command(cmd, dot, prev)?);
        }
        Ok(prev.unwrap_or(TVal::NoValue))
    }

    fn command(&self, cmd: &Command, dot: &TVal, prev: Option<TVal>) -> Result<TVal, String> {
        let Some(first) = cmd.first() else {
            return Ok(TVal::NoValue);
        };
        if let Operand::Ident(name) = first {
            let mut args = Vec::with_capacity(cmd.len());
            for a in &cmd[1..] {
                args.push(self.operand(a, dot)?);
            }
            args.extend(prev);
            return self.call(name, &args);
        }
        if cmd.len() > 1 || prev.is_some() {
            return Err(self.err(format!("can't give argument to non-function {first:?}")));
        }
        self.operand(first, dot)
    }

    fn operand(&self, o: &Operand, dot: &TVal) -> Result<TVal, String> {
        match o {
            Operand::Dot => Ok(dot.clone()),
            Operand::Lit(v) => Ok(v.clone()),
            Operand::Field(path) => self.field_chain(dot.clone(), path),
            Operand::Ident(name) => self.call(name, &[]),
            Operand::Sub(p, chain) => {
                let v = self.pipe(p, dot)?;
                self.field_chain(v, chain)
            }
        }
    }

    fn field_chain(&self, mut v: TVal, path: &[String]) -> Result<TVal, String> {
        for name in path {
            v = match v {
                TVal::Struct(s) => match s.fields.iter().find(|(n, _)| *n == name.as_str()) {
                    Some((_, f)) => f.clone(),
                    None => {
                        return Err(self.err(format!("can't evaluate field {name} in type struct")))
                    }
                },
                TVal::Map(m) => match m.get(name) {
                    Some(f) => f.clone(),
                    None if self.missing_key_error => {
                        return Err(self.err(format!("map has no entry for key {name:?}")))
                    }
                    None => TVal::NoValue,
                },
                TVal::Nil => {
                    return Err(self.err(format!("nil pointer evaluating .{name}")));
                }
                TVal::NoValue if !self.missing_key_error => TVal::NoValue,
                other => {
                    return Err(self.err(format!(
                        "can't evaluate field {name} in type {}",
                        type_name(&other)
                    )))
                }
            };
        }
        Ok(v)
    }

    fn call(&self, name: &str, args: &[TVal]) -> Result<TVal, String> {
        if let Some(f) = self.funcs.0.get(name) {
            return f(args).map_err(|e| self.err(format!("error calling {name}: {e}")));
        }
        builtin(name, args).map_err(|e| self.err(format!("error calling {name}: {e}")))
    }
}

fn type_name(v: &TVal) -> &'static str {
    match v {
        TVal::Nil | TVal::NoValue => "nil",
        TVal::Bool(_) => "bool",
        TVal::Int(_) => "int",
        TVal::Float(_) => "float64",
        TVal::Str(_) => "string",
        TVal::List(_) => "slice",
        TVal::Map(_) => "map",
        TVal::Struct(_) => "struct",
    }
}

fn cmp_vals(a: &TVal, b: &TVal) -> Result<std::cmp::Ordering, String> {
    use std::cmp::Ordering;
    match (a, b) {
        (TVal::Int(x), TVal::Int(y)) => Ok(x.cmp(y)),
        (TVal::Int(_) | TVal::Float(_), TVal::Int(_) | TVal::Float(_)) => {
            let f = |v: &TVal| match v {
                TVal::Int(i) => *i as f64,
                TVal::Float(f) => *f,
                _ => 0.0,
            };
            f(a).partial_cmp(&f(b)).ok_or_else(|| "incomparable".to_string())
        }
        (TVal::Str(x), TVal::Str(y)) => Ok(x.cmp(y)),
        (TVal::Bool(x), TVal::Bool(y)) if x == y => Ok(Ordering::Equal),
        (TVal::Nil, TVal::Nil) => Ok(Ordering::Equal),
        _ => Err("incompatible types for comparison".into()),
    }
}

fn builtin(name: &str, args: &[TVal]) -> Result<TVal, String> {
    let need = |n: usize| {
        if args.len() < n {
            Err(format!("wrong number of args for {name}: want at least {n} got {}", args.len()))
        } else {
            Ok(())
        }
    };
    match name {
        "and" => {
            need(1)?;
            Ok(args.iter().find(|a| !a.truth()).unwrap_or(args.last().unwrap()).clone())
        }
        "or" => {
            need(1)?;
            Ok(args.iter().find(|a| a.truth()).unwrap_or(args.last().unwrap()).clone())
        }
        "not" => {
            need(1)?;
            Ok(TVal::Bool(!args[0].truth()))
        }
        "len" => {
            need(1)?;
            match &args[0] {
                TVal::Str(s) => Ok(TVal::Int(s.len() as i64)),
                TVal::List(l) => Ok(TVal::Int(l.len() as i64)),
                TVal::Map(m) => Ok(TVal::Int(m.len() as i64)),
                other => Err(format!("len of type {}", type_name(other))),
            }
        }
        "index" => {
            need(1)?;
            let mut v = args[0].clone();
            for k in &args[1..] {
                v = match (&v, k) {
                    (TVal::Map(m), TVal::Str(s)) => m.get(s).cloned().unwrap_or(TVal::NoValue),
                    (TVal::List(l), TVal::Int(i)) => l
                        .get(usize::try_from(*i).map_err(|_| "index out of range")?)
                        .cloned()
                        .ok_or("index out of range")?,
                    _ => return Err(format!("can't index item of type {}", type_name(&v))),
                };
            }
            Ok(v)
        }
        "print" => {
            // Go Sprint: spaces only between operands when neither is a string.
            let mut s = String::new();
            for (i, a) in args.iter().enumerate() {
                if i > 0 && !matches!(a, TVal::Str(_)) && !matches!(args[i - 1], TVal::Str(_)) {
                    s.push(' ');
                }
                s.push_str(&a.format());
            }
            Ok(TVal::Str(s))
        }
        "println" => Ok(TVal::Str(
            args.iter().map(TVal::format).collect::<Vec<_>>().join(" ") + "\n",
        )),
        "printf" => {
            need(1)?;
            let TVal::Str(f) = &args[0] else {
                return Err("printf format must be a string".into());
            };
            Ok(TVal::Str(sprintf(f, &args[1..])))
        }
        "eq" => {
            need(2)?;
            Ok(TVal::Bool(
                args[1..].iter().any(|b| cmp_vals(&args[0], b) == Ok(std::cmp::Ordering::Equal)),
            ))
        }
        "ne" | "lt" | "le" | "gt" | "ge" => {
            need(2)?;
            let o = cmp_vals(&args[0], &args[1]);
            use std::cmp::Ordering::*;
            if name == "ne" {
                return Ok(TVal::Bool(o != Ok(Equal)));
            }
            let o = o?;
            Ok(TVal::Bool(match name {
                "lt" => o == Less,
                "le" => o != Greater,
                "gt" => o == Greater,
                _ => o != Less,
            }))
        }
        _ => Err(format!("function {name:?} not defined")),
    }
}

/// Go `fmt.Sprintf` for `%v %s %d %q %t %f %x %%`; extra operands are
/// appended Go-style as `%!(EXTRA ...)` and missing ones as `%!v(MISSING)`.
fn sprintf(f: &str, args: &[TVal]) -> String {
    let mut out = String::new();
    let mut it = args.iter();
    let mut chars = f.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut spec = String::new();
        while let Some(&n) = chars.peek() {
            if n.is_ascii_digit() || matches!(n, '.' | '-' | '+' | '#' | ' ') {
                spec.push(n);
                chars.next();
            } else {
                break;
            }
        }
        let Some(verb) = chars.next() else {
            out.push_str("%!(NOVERB)");
            break;
        };
        if verb == '%' {
            out.push('%');
            continue;
        }
        let Some(a) = it.next() else {
            let _ = write!(out, "%!{verb}(MISSING)");
            continue;
        };
        match verb {
            'q' => out.push_str(&serde_json::to_string(&a.format()).unwrap_or_default()),
            'x' => match a {
                TVal::Int(i) => {
                    let _ = write!(out, "{i:x}");
                }
                other => out.push_str(&hex::encode(other.format())),
            },
            'f' => match (a, spec.split_once('.')) {
                (TVal::Int(_) | TVal::Float(_), p) => {
                    let v = match a {
                        TVal::Int(i) => *i as f64,
                        TVal::Float(f) => *f,
                        _ => 0.0,
                    };
                    let prec = p.and_then(|(_, p)| p.parse().ok()).unwrap_or(6);
                    let _ = write!(out, "{v:.prec$}");
                }
                (other, _) => out.push_str(&other.format()),
            },
            _ => out.push_str(&a.format()),
        }
    }
    let extra: Vec<String> = it.map(|a| a.format()).collect();
    if !extra.is_empty() {
        let _ = write!(out, "%!(EXTRA {})", extra.join(", "));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> TVal {
        TVal::structure(
            vec![
                ("Name", TVal::Str("x".into())),
                ("Map", TVal::Map(BTreeMap::from([("k".into(), TVal::Int(1))]))),
                ("Empty", TVal::Map(BTreeMap::new())),
                ("List", TVal::List(vec![TVal::Str("a".into()), TVal::Str("b".into())])),
            ],
            Value::Null,
        )
    }

    fn render(src: &str) -> Result<String, String> {
        Template::parse("t", src, Funcs::default())?.execute(&data())
    }

    #[test]
    fn fields_control_and_funcs() {
        assert_eq!(render("{{ .Name }}-{{.Map.k}}").unwrap(), "x-1");
        assert_eq!(render("{{ if .Empty }}y{{ else }}n{{ end }}").unwrap(), "n");
        assert_eq!(render("{{ if .Empty }}a{{ else if .Name }}b{{ end }}").unwrap(), "b");
        assert_eq!(render("{{ range .List }}[{{ . }}]{{ end }}").unwrap(), "[a][b]");
        assert_eq!(render("{{ with .Name }}<{{ . }}>{{ end }}").unwrap(), "<x>");
        assert_eq!(render(r#"{{ printf "%s=%d" .Name 3 }}"#).unwrap(), "x=3");
        assert_eq!(render("{{ .List | len }}").unwrap(), "2");
        assert_eq!(render(r#"{{ eq .Name "x" }}"#).unwrap(), "true");
        assert_eq!(render("a {{- \" b \" -}} c").unwrap(), "a b c");
        assert_eq!(render("{{/* note */}}ok").unwrap(), "ok");
        assert_eq!(render("{{ .Map.missing }}").unwrap(), "<no value>");
        assert_eq!(render("{{ (index .List 1) }}").unwrap(), "b");
    }

    #[test]
    fn parse_and_exec_errors() {
        assert!(render("{{ .Name ").is_err());
        assert!(render("{{ unknown }}").is_err());
        assert!(render("{{ if .Name }}x").is_err());
        assert!(render("{{ end }}").is_err());
        assert!(render("{{ .Nope }}").is_err());
        let t = Template::parse("t", "{{ .Map.missing }}", Funcs::default())
            .unwrap()
            .missing_key_error();
        assert!(t.execute(&data()).is_err());
    }

    #[test]
    fn unicode_text_is_preserved() {
        assert_eq!(render("héllo {{ .Name }} ✓").unwrap(), "héllo x ✓");
    }
}
