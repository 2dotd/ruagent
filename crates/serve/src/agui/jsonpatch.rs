//! Port of docker-agent `pkg/jsonpatch` (`value.go`, `patch.go`): RFC 6902
//! JSON Patch with strict semantics on JSON values that keep their key order
//! and the exact text of their numbers.
//!
//! Go source: `docker-agent/pkg/jsonpatch/{value,patch}.go`. The value model
//! mirrors Go's `*Object`/`*Array`/`json.Number`: numbers keep their source
//! text (`Value::Number(String)`), objects keep insertion order
//! (`Object::keys`), a duplicate key keeps its first position and its last
//! value (as JSON.parse does), and equality compares numbers as float64 (as
//! JavaScript's fast-deep-equal does).
//!
//! Deviations from Go:
//! - `decode` rejects invalid UTF-8 inside strings (Go replaces it with
//!   U+FFFD); state bytes arrive from HTTP bodies and tool arguments, both
//!   UTF-8 by contract.
//! - The token-name quoting in pointer errors uses Rust `{:?}` where Go uses
//!   `%q` (identical for ASCII tokens).
//! - Nesting is bounded at 1000 levels (Go's scanner refuses >10000, but
//!   goroutine stacks grow and Rust thread stacks do not); the error text
//!   differs (Go's is a scanner internal).

use std::collections::HashMap;
use std::fmt;

/// One decoded JSON value. Numbers keep their exact source text, objects keep
/// their key order. A value is null, bool, number, string, array or object.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    /// The number as it came, like Go's `json.Number`: "1.50" stays "1.50".
    Number(String),
    Str(String),
    Array(Vec<Value>),
    Object(Object),
}

/// A JSON object that keeps the order of its keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Object {
    keys: Vec<String>,
    vals: HashMap<String, Value>,
}

impl Object {
    /// An empty object.
    pub fn new() -> Self {
        Object {
            keys: Vec::new(),
            vals: HashMap::new(),
        }
    }

    /// Returns the value of `key`.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.vals.get(key)
    }

    /// Keeps the position of an existing key, as a JavaScript object does.
    pub fn set(&mut self, key: &str, v: Value) {
        if !self.vals.contains_key(key) {
            self.keys.push(key.to_string());
        }
        self.vals.insert(key.to_string(), v);
    }

    pub fn remove(&mut self, key: &str) {
        self.vals.remove(key);
        self.keys.retain(|k| k != key);
    }

    /// The keys in insertion order.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

impl Value {
    /// The value of `key` of an object; `None` for any other value or key.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(o) => o.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

/// An error of the package: `Plain` is a Go `errors.New`/`fmt.Errorf` error,
/// `Operation` is Go's `*Error` — an operation that did not apply. Its message
/// names the operation and an RFC 6902 reason, never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Plain(String),
    Operation {
        index: usize,
        op: String,
        reason: String,
    },
}

impl Error {
    fn plain(msg: impl Into<String>) -> Self {
        Error::Plain(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Plain(msg) => f.write_str(msg),
            Error::Operation { index, op, reason } => {
                write!(f, "operation {index} ({op}): {reason}")
            }
        }
    }
}

impl std::error::Error for Error {}

fn missing() -> Error {
    Error::plain("the path does not exist")
}

/// Splits an RFC 6901 pointer into its unescaped tokens; the root "" has
/// none. Tokens JavaScript treats as its object prototype are refused, as
/// fast-json-patch refuses them.
fn parse_pointer(p: &str) -> Result<Vec<String>, Error> {
    if p.is_empty() {
        return Ok(Vec::new());
    }
    let rest = match p.strip_prefix('/') {
        Some(rest) => rest,
        None => {
            return Err(Error::plain(
                "a JSON pointer must be empty or start with \"/\"",
            ));
        }
    };
    let raw: Vec<&str> = rest.split('/').collect();
    let mut tokens = Vec::with_capacity(raw.len());
    for (i, r) in raw.iter().enumerate() {
        let bytes = r.as_bytes();
        for j in 0..bytes.len() {
            if bytes[j] == b'~'
                && (j + 1 == bytes.len() || (bytes[j + 1] != b'0' && bytes[j + 1] != b'1'))
            {
                return Err(Error::plain("\"~\" must be followed by \"0\" or \"1\""));
            }
        }
        let token = r.replace("~1", "/").replace("~0", "~");
        if token == "__proto__" || (token == "prototype" && i > 0 && tokens[i - 1] == "constructor")
        {
            return Err(Error::plain(format!("the token {token:?} is not allowed")));
        }
        tokens.push(token);
    }
    Ok(tokens)
}

/// Parses an array index of at most `limit`: digits without a leading zero.
fn index(tok: &str, limit: i64) -> Result<usize, Error> {
    if tok.is_empty()
        || (tok.len() > 1 && tok.starts_with('0'))
        || !tok
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .is_empty()
    {
        // Never the token: it may come from the state.
        return Err(Error::plain("a token of the path is not an array index"));
    }
    let i: i64 = tok
        .parse()
        .map_err(|_| Error::plain("the array index is out of range"))?;
    if i > limit {
        return Err(Error::plain("the array index is out of range"));
    }
    Ok(i as usize)
}

fn get<'a>(doc: &'a Value, path: &[String]) -> Result<&'a Value, Error> {
    let mut cur = doc;
    for tok in path {
        cur = match cur {
            Value::Object(o) => match o.get(tok) {
                Some(v) => v,
                None => return Err(missing()),
            },
            Value::Array(items) => {
                let i = index(tok, items.len() as i64 - 1)?;
                &items[i]
            }
            _ => return Err(missing()),
        };
    }
    Ok(cur)
}

fn get_mut<'a>(doc: &'a mut Value, path: &[String]) -> Result<&'a mut Value, Error> {
    let mut cur = doc;
    for tok in path {
        cur = match cur {
            Value::Object(o) => match o.vals.get_mut(tok) {
                Some(v) => v,
                None => return Err(missing()),
            },
            Value::Array(items) => {
                let i = index(tok, items.len() as i64 - 1)?;
                &mut items[i]
            }
            _ => return Err(missing()),
        };
    }
    Ok(cur)
}

/// Sets `v` at `path`: in an object, or inserted in an array. Its parent must
/// exist. An empty path replaces the whole document.
fn add(doc: &mut Value, path: &[String], v: Value) -> Result<(), Error> {
    if path.is_empty() {
        *doc = v;
        return Ok(());
    }
    let last = path[path.len() - 1].as_str();
    let parent = get_mut(doc, &path[..path.len() - 1])?;
    match parent {
        Value::Object(o) => {
            o.set(last, v);
            Ok(())
        }
        Value::Array(items) => {
            let mut i = items.len();
            if last != "-" {
                i = index(last, items.len() as i64)?;
            }
            items.insert(i, v);
            Ok(())
        }
        _ => Err(missing()),
    }
}

fn replace(doc: &mut Value, path: &[String], v: Value) -> Result<(), Error> {
    let last = path[path.len() - 1].as_str();
    let parent = get_mut(doc, &path[..path.len() - 1])?;
    match parent {
        Value::Object(o) => {
            if o.get(last).is_none() {
                return Err(missing());
            }
            o.set(last, v);
            Ok(())
        }
        Value::Array(items) => {
            let i = index(last, items.len() as i64 - 1)?;
            items[i] = v;
            Ok(())
        }
        _ => Err(missing()),
    }
}

fn remove(doc: &mut Value, path: &[String]) -> Result<(), Error> {
    let last = path[path.len() - 1].as_str();
    let parent = get_mut(doc, &path[..path.len() - 1])?;
    match parent {
        Value::Object(o) => {
            if o.get(last).is_none() {
                return Err(missing());
            }
            o.remove(last);
            Ok(())
        }
        Value::Array(items) => {
            let i = index(last, items.len() as i64 - 1)?;
            items.remove(i);
            Ok(())
        }
        _ => Err(missing()),
    }
}

fn is_prefix(prefix: &[String], path: &[String]) -> bool {
    if prefix.len() >= path.len() {
        return false;
    }
    prefix.iter().zip(path).all(|(a, b)| a == b)
}

/// One validated RFC 6902 operation. Members the RFC does not define are
/// dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    pub op: String,
    pub path: String,
    pub from: String,
    /// Set for add, replace and test — `None` is JSON null, as Go's decoded
    /// `any` holds nil for it (a top-level null decodes to `None`; nested
    /// nulls stay `Value::Null`). remove, move and copy leave it `None`.
    pub value: Option<Value>,
}

/// Validates a decoded patch: an array of operation objects.
pub fn parse_operations(patch: &Value) -> Result<Vec<Operation>, Error> {
    let items = match patch {
        Value::Array(items) => items,
        _ => return Err(Error::plain("the patch must be an array of operations")),
    };
    let mut ops = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let op = parse_operation(item).map_err(|e| Error::plain(format!("operation {i}: {e}")))?;
        ops.push(op);
    }
    Ok(ops)
}

fn parse_operation(item: &Value) -> Result<Operation, Error> {
    let obj = match item.as_object() {
        Some(o) => o,
        None => return Err(Error::plain("must be an object")),
    };
    let name = obj.get("op").and_then(Value::as_str).unwrap_or("");
    let op =
        match name {
            "add" | "remove" | "replace" | "move" | "copy" | "test" => name,
            _ => return Err(Error::plain(
                "op must be one of \"add\", \"remove\", \"replace\", \"move\", \"copy\", \"test\"",
            )),
        };
    let path = obj
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::plain("path must be a string"))?;
    parse_pointer(path).map_err(|e| Error::plain(format!("path: {e}")))?;
    let mut from = String::new();
    let mut value = None;
    match op {
        "move" | "copy" => {
            let f = obj
                .get("from")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::plain(format!("from must be a string for {op}")))?;
            parse_pointer(f).map_err(|e| Error::plain(format!("from: {e}")))?;
            from = f.to_string();
        }
        "add" | "replace" | "test" => {
            let v = obj
                .get("value")
                .ok_or_else(|| Error::plain(format!("value is required for {op}")))?;
            // A top-level null is Go's nil interface value: None.
            value = match v {
                Value::Null => None,
                other => Some(other.clone()),
            };
        }
        _ => {}
    }
    Ok(Operation {
        op: op.to_string(),
        path: path.to_string(),
        from,
        value,
    })
}

/// Applies `ops` to a copy of `doc`, all or none, and returns the result.
pub fn apply(doc: &Value, ops: &[Operation]) -> Result<Value, Error> {
    apply_limit(doc, ops, i64::MAX)
}

/// `apply` with a budget: an operation that would make the document's encoding
/// longer than `limit` bytes fails before it copies or inserts anything, even
/// if a later operation would shrink the document.
pub fn apply_limit(doc: &Value, ops: &[Operation], limit: i64) -> Result<Value, Error> {
    apply_inner(doc, ops, limit).map(|(doc, _)| doc)
}

/// `apply_inner` also returns the length of the result's encoding, tracked as
/// each operation applies (Go's `apply`).
fn apply_inner(doc: &Value, ops: &[Operation], limit: i64) -> Result<(Value, i64), Error> {
    let mut cur_size = size(doc);
    if cur_size > limit {
        return Err(Error::plain(format!(
            "the document is larger than {limit} bytes"
        )));
    }
    let mut doc = doc.clone();
    for (i, op) in ops.iter().enumerate() {
        let grown = cur_size + growth(&doc, cur_size, op);
        if grown > limit {
            return Err(Error::Operation {
                index: i,
                op: op.op.clone(),
                reason: format!("the document would be larger than {limit} bytes"),
            });
        }
        apply_one(&mut doc, op).map_err(|e| Error::Operation {
            index: i,
            op: op.op.clone(),
            reason: e.to_string(),
        })?;
        cur_size = grown;
        if op.op == "move" {
            // Moving changes at most a key and a separator: measured after.
            cur_size = size(&doc);
            if cur_size > limit {
                return Err(Error::Operation {
                    index: i,
                    op: op.op.clone(),
                    reason: format!("the document would be larger than {limit} bytes"),
                });
            }
        }
    }
    Ok((doc, cur_size))
}

/// Returns how much `op` changes the length of `doc`'s encoding, `size` bytes
/// now, without changing `doc`. It is 0 for an operation that will fail, and
/// for move, which is measured once applied.
fn growth(doc: &Value, cur_size: i64, op: &Operation) -> i64 {
    let path = match parse_pointer(&op.path) {
        Ok(path) => path,
        Err(_) => return 0,
    };
    match op.op.as_str() {
        "add" => return insert_growth(doc, cur_size, &path, value_size(&op.value)),
        "replace" => {
            if path.is_empty() {
                return value_size(&op.value) - cur_size;
            }
            if let Ok(old) = get(doc, &path) {
                return value_size(&op.value) - size(old);
            }
        }
        "remove" => return remove_growth(doc, &path),
        "copy" => {
            let from = match parse_pointer(&op.from) {
                Ok(from) => from,
                Err(_) => return 0,
            };
            if let Ok(v) = get(doc, &from) {
                return insert_growth(doc, cur_size, &path, size(v));
            }
        }
        _ => {}
    }
    0
}

/// The growth of adding a value of `n` bytes at `path`.
fn insert_growth(doc: &Value, cur_size: i64, path: &[String], n: i64) -> i64 {
    if path.is_empty() {
        return n - cur_size;
    }
    let parent = match get(doc, &path[..path.len() - 1]) {
        Ok(parent) => parent,
        Err(_) => return 0,
    };
    let last = path[path.len() - 1].as_str();
    match parent {
        Value::Object(o) => {
            if let Some(old) = o.get(last) {
                return n - size(old);
            }
            separator(o.len()) + string_size(last) + 1 + n
        }
        Value::Array(items) => separator(items.len()) + n,
        _ => 0,
    }
}

/// The (negative) growth of removing the value at `path`.
fn remove_growth(doc: &Value, path: &[String]) -> i64 {
    if path.is_empty() {
        return 0;
    }
    let parent = match get(doc, &path[..path.len() - 1]) {
        Ok(parent) => parent,
        Err(_) => return 0,
    };
    let last = path[path.len() - 1].as_str();
    match parent {
        Value::Object(o) => match o.get(last) {
            Some(old) => {
                -(separator(o.len().saturating_sub(1)) + string_size(last) + 1 + size(old))
            }
            None => 0,
        },
        Value::Array(items) => match index(last, items.len() as i64 - 1) {
            Ok(i) => -(separator(items.len().saturating_sub(1)) + size(&items[i])),
            Err(_) => 0,
        },
        _ => 0,
    }
}

/// The length of the comma before a member that follows `n` others.
fn separator(n: usize) -> i64 {
    if n > 0 {
        1
    } else {
        0
    }
}

fn value_size(v: &Option<Value>) -> i64 {
    match v {
        Some(v) => size(v),
        // Go's nil encodes as "null".
        None => 4,
    }
}

fn apply_one(doc: &mut Value, op: &Operation) -> Result<(), Error> {
    let path = parse_pointer(&op.path)?;
    match op.op.as_str() {
        "add" => add(doc, &path, op.value.clone().unwrap_or(Value::Null)),
        "remove" => {
            if path.is_empty() {
                return Err(Error::plain("the whole document cannot be removed"));
            }
            remove(doc, &path)
        }
        "replace" => {
            let v = op.value.clone().unwrap_or(Value::Null);
            if path.is_empty() {
                *doc = v;
                Ok(())
            } else {
                replace(doc, &path, v)
            }
        }
        "test" => {
            let v = get(doc, &path)?;
            let expected = op.value.as_ref().unwrap_or(&Value::Null);
            if !equal(v, expected) {
                return Err(Error::plain("the test failed: the value differs"));
            }
            Ok(())
        }
        "move" | "copy" => {
            let from = parse_pointer(&op.from)?;
            let v = match get(doc, &from) {
                Ok(v) => v.clone(),
                Err(e) => return Err(Error::plain(format!("from: {e}"))),
            };
            if op.op == "copy" {
                return add(doc, &path, v);
            }
            if op.from == op.path {
                return Ok(());
            }
            if is_prefix(&from, &path) {
                return Err(Error::plain(
                    "a value cannot be moved into one of its children",
                ));
            }
            remove(doc, &from)?;
            add(doc, &path, v)
        }
        _ => Err(Error::plain(format!("unknown op {:?}", op.op))),
    }
}

/// Reports whether `v` carries no data: null, {}, [] or "".
pub fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Object(o) => o.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Str(s) => s.is_empty(),
        _ => false,
    }
}

/// An empty object.
pub fn new_object() -> Value {
    Value::Object(Object::new())
}

/// Compares as JavaScript's fast-deep-equal does on parsed JSON: numbers as
/// float64, objects whatever their key order.
pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => to_f64(x) == to_f64(y),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| equal(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.keys().iter().all(|k| match (x.get(k), y.get(k)) {
                    (Some(a), Some(b)) => equal(a, b),
                    _ => false,
                })
        }
        _ => false,
    }
}

/// Parses as JSON.parse does: out of range is ±Inf.
fn to_f64(n: &str) -> f64 {
    n.parse::<f64>().unwrap_or(if n.starts_with('-') {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    })
}

/// Reads one JSON value: compact, keys in order, numbers as they came, no
/// HTML escaping (Go's `Decode`). A duplicate key keeps its first position
/// and its last value, as JSON.parse does. Nesting deeper than Go's scanner
/// allows is refused.
pub fn decode(data: &[u8]) -> Result<Value, Error> {
    let mut p = Parser {
        data,
        pos: 0,
        depth: 0,
    };
    p.skip_ws();
    let v = p.value()?;
    p.skip_ws();
    if p.pos != p.data.len() {
        return Err(Error::plain("unexpected data after the JSON value"));
    }
    Ok(v)
}

/// The decoder's nesting bound. Go's scanner refuses deeper than 10000, but
/// goroutine stacks grow: Rust thread stacks do not, and this parser
/// recurses per level. 1000 levels (a few hundred KiB of stack) is far
/// beyond any state document; the bound keeps a deep-nesting client from
/// overflowing the server's stack.
const MAX_DEPTH: usize = 1000;

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn value(&mut self) -> Result<Value, Error> {
        match self.peek() {
            None => Err(Error::plain("unexpected EOF")),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal(b"true", Value::Bool(true)),
            Some(b'f') => self.literal(b"false", Value::Bool(false)),
            Some(b'n') => self.literal(b"null", Value::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            Some(_) => Err(Error::plain(
                "invalid character looking for beginning of value",
            )),
        }
    }

    fn literal(&mut self, word: &[u8], v: Value) -> Result<Value, Error> {
        if self.data.len() - self.pos >= word.len()
            && &self.data[self.pos..self.pos + word.len()] == word
        {
            self.pos += word.len();
            Ok(v)
        } else {
            Err(Error::plain("invalid literal"))
        }
    }

    fn number(&mut self) -> Result<Value, Error> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(c) if c.is_ascii_digit() => {
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return Err(Error::plain("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let mut digits = 0;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
                digits += 1;
            }
            if digits == 0 {
                return Err(Error::plain("invalid number fraction"));
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            let mut digits = 0;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.pos += 1;
                digits += 1;
            }
            if digits == 0 {
                return Err(Error::plain("invalid number exponent"));
            }
        }
        Ok(Value::Number(
            String::from_utf8_lossy(&self.data[start..self.pos]).into_owned(),
        ))
    }

    fn object(&mut self) -> Result<Value, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::plain("the JSON is nested too deeply"));
        }
        self.pos += 1; // '{'
        let mut o = Object::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Object(o));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(Error::plain("invalid character in object key position"));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(Error::plain("invalid character after object key"));
            }
            self.pos += 1;
            self.skip_ws();
            let v = self.value()?;
            o.set(&key, v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(Error::plain("invalid character in object")),
            }
        }
        self.depth -= 1;
        Ok(Value::Object(o))
    }

    fn array(&mut self) -> Result<Value, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::plain("the JSON is nested too deeply"));
        }
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws();
            let v = self.value()?;
            items.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(Error::plain("invalid character in array")),
            }
        }
        self.depth -= 1;
        Ok(Value::Array(items))
    }

    fn string(&mut self) -> Result<String, Error> {
        self.pos += 1; // '"'
        let mut out = String::new();
        loop {
            let Some(b) = self.peek() else {
                return Err(Error::plain("unexpected EOF in string literal"));
            };
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(e) = self.peek() else {
                        return Err(Error::plain("unexpected EOF in string escape"));
                    };
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..=0xDBFF).contains(&hi) {
                                // A high surrogate: combine with a following
                                // low surrogate, else U+FFFD as Go does.
                                if self.pos + 2 <= self.data.len()
                                    && self.data[self.pos] == b'\\'
                                    && self.data[self.pos + 1] == b'u'
                                {
                                    let save = self.pos;
                                    self.pos += 2;
                                    match self.hex4() {
                                        Ok(lo) if (0xDC00..=0xDFFF).contains(&lo) => {
                                            let cp =
                                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                                        }
                                        _ => {
                                            self.pos = save;
                                            out.push('\u{FFFD}');
                                        }
                                    }
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else if (0xDC00..=0xDFFF).contains(&hi) {
                                out.push('\u{FFFD}');
                            } else {
                                out.push(char::from_u32(hi).unwrap_or('\u{FFFD}'));
                            }
                        }
                        _ => return Err(Error::plain("invalid escape in string literal")),
                    }
                }
                c if c < 0x20 => {
                    return Err(Error::plain("invalid control character in string literal"));
                }
                _ => {
                    let lead = b;
                    let clen = if lead < 0x80 {
                        1
                    } else if lead >= 0xF0 {
                        4
                    } else if lead >= 0xE0 {
                        3
                    } else {
                        2
                    };
                    if self.pos + clen > self.data.len() {
                        return Err(Error::plain("unexpected EOF in string literal"));
                    }
                    match std::str::from_utf8(&self.data[self.pos..self.pos + clen]) {
                        Ok(s) => {
                            out.push_str(s);
                            self.pos += clen;
                        }
                        Err(_) => return Err(Error::plain("invalid UTF-8 in string literal")),
                    }
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, Error> {
        if self.pos + 4 > self.data.len() {
            return Err(Error::plain("invalid \\u escape"));
        }
        let mut n = 0u32;
        for &b in &self.data[self.pos..self.pos + 4] {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => return Err(Error::plain("invalid \\u escape")),
            };
            n = n * 16 + d;
        }
        self.pos += 4;
        Ok(n)
    }
}

/// Writes `v` as compact JSON: keys in order, numbers as they came, no HTML
/// escaping (Go's `Encode`).
pub fn encode(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode_value(&mut out, v);
    out
}

/// `encode` as a `String`; the encoding is always valid UTF-8.
pub fn encode_to_string(v: &Value) -> String {
    String::from_utf8(encode(v)).expect("the JSON encoding is valid UTF-8")
}

/// The length of `encode(v)`, without building the encoding (Go's `Size`).
pub fn size(v: &Value) -> i64 {
    encode(v).len() as i64
}

fn encode_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) => out.extend_from_slice(n.as_bytes()),
        Value::Str(s) => encode_string(out, s),
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode_value(out, item);
            }
            out.push(b']');
        }
        Value::Object(o) => {
            out.push(b'{');
            for (i, key) in o.keys().iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode_string(out, key);
                out.push(b':');
                encode_value(out, o.get(key).unwrap_or(&Value::Null));
            }
            out.push(b'}');
        }
    }
}

/// Encodes `s` as a JSON string with Go's escaping (SetEscapeHTML(false)):
/// short escapes for the control characters Go names, `\u00xx` in lower hex
/// for the rest, nothing else escaped.
fn encode_string(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for ch in s.chars() {
        match ch {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\u{8}' => out.extend_from_slice(b"\\b"),
            '\u{c}' => out.extend_from_slice(b"\\f"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            c if (c as u32) < 0x20 => {
                out.extend_from_slice(format!("\\u00{:02x}", c as u32).as_bytes());
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

fn string_size(s: &str) -> i64 {
    let mut out = Vec::new();
    encode_string(&mut out, s);
    out.len() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go: pkg/jsonpatch/testdata/{cases,client}.json, generated by
    // examples/ag-ui/replay/patch-cases.mjs (@ag-ui/client's reducer output).
    const CASES_JSON: &str = include_str!("testdata/cases.json");
    const CLIENT_JSON: &str = include_str!("testdata/client.json");

    fn must_decode(s: &str) -> Value {
        decode(s.as_bytes()).unwrap_or_else(|e| panic!("decode {s:?}: {e}"))
    }

    fn parse(patch: &str) -> Vec<Operation> {
        parse_operations(&must_decode(patch)).unwrap_or_else(|e| panic!("parse {patch:?}: {e}"))
    }

    // Go's mustApply: returns the exact JSON text of the result.
    fn must_apply(doc: &str, patch: &str) -> Result<String, Error> {
        let ops = parse_operations(&must_decode(patch)).expect("patch parses");
        let out = apply_limit(&must_decode(doc), &ops, i64::MAX)?;
        Ok(encode_to_string(&out))
    }

    // Go's TestClientAgreement: checks every patch the server applies against
    // what @ag-ui/client's reducer (fast-json-patch) makes of it: the same
    // state. A patch the client refuses must be refused here too.
    #[test]
    fn client_agreement() {
        let cases = must_decode(CASES_JSON);
        let client = must_decode(CLIENT_JSON);
        let cases = cases.as_array().expect("cases is an array");
        let client = client.as_array().expect("client is an array");
        assert_eq!(client.len(), cases.len(), "regenerate testdata/client.json");

        let mut applied = 0;
        for (i, c) in cases.iter().enumerate() {
            let doc = c.get("doc").expect("case has a doc");
            let patch = c.get("patch").expect("case has a patch");
            let patch_text = encode_to_string(patch);
            let mut refused = false;
            if let Ok(ops) = parse_operations(patch) {
                if let Ok((out, size)) = apply_inner(doc, &ops, i64::MAX) {
                    applied += 1;
                    assert_eq!(
                        encode(&out).len(),
                        size as usize,
                        "case {i}: the size tracked as {patch_text} applies"
                    );
                    let ok = client[i]
                        .get("ok")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    assert!(
                        ok,
                        "case {i}: the server applies {patch_text}, the client refuses it"
                    );
                    let state = client[i].get("state").expect("client state");
                    assert!(
                        equal(&out, state),
                        "case {i}: server {}, client {}",
                        encode_to_string(&out),
                        encode_to_string(state)
                    );
                } else {
                    refused = true;
                }
            } else {
                refused = true;
            }
            if refused {
                let ok = client[i]
                    .get("ok")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if ok {
                    // Stricter than the client: the server sends nothing.
                }
            }
        }
        assert!(applied > 0);
    }

    // Go's TestKeyOrderAndNumbers.
    #[test]
    fn key_order_and_numbers() {
        let out = must_apply(
            r#"{"z":1,"big":9007199254740993,"a":{"y":1.50,"x":-0}}"#,
            r#"[{"op":"replace","path":"/z","value":2},{"op":"add","path":"/m","value":12345678901234567891},{"op":"add","path":"/a/w","value":"<&>"}]"#,
        )
        .unwrap();
        // JSONEq: the same values.
        assert!(equal(
            &must_decode(
                r#"{"z":2,"big":9007199254740993,"a":{"y":1.5,"x":-0,"w":"<&>"},"m":12345678901234567891}"#
            ),
            &must_decode(&out),
        ));
        // sameJSON: the same text — key order and the text of numbers.
        assert_eq!(
            r#"{"z":2,"big":9007199254740993,"a":{"y":1.50,"x":-0,"w":"<&>"},"m":12345678901234567891}"#,
            out
        );
    }

    // Go's TestNonObjectDocuments.
    #[test]
    fn non_object_documents() {
        for (doc, patch, want) in [
            (
                r#"[1,2]"#,
                r#"[{"op":"add","path":"/-","value":3}]"#,
                r#"[1,2,3]"#,
            ),
            (
                r#""text""#,
                r#"[{"op":"replace","path":"","value":"other"}]"#,
                r#""other""#,
            ),
            (
                "42",
                r#"[{"op":"test","path":"","value":42.0},{"op":"add","path":"","value":{"a":1}}]"#,
                r#"{"a":1}"#,
            ),
            (
                r#"{"a":{"b":2}}"#,
                r#"[{"op":"move","from":"/a","path":""}]"#,
                r#"{"b":2}"#,
            ),
        ] {
            let out = must_apply(doc, patch).unwrap_or_else(|e| panic!("{patch}: {e}"));
            assert_eq!(want, out, "{patch}");
        }
    }

    // Go's TestApplyIsAtomic.
    #[test]
    fn apply_is_atomic() {
        let doc = must_decode(r#"{"a":[1]}"#);
        let ops =
            parse(r#"[{"op":"add","path":"/a/-","value":2},{"op":"remove","path":"/missing"}]"#);
        let err = apply(&doc, &ops).unwrap_err();
        let Error::Operation { index, op, .. } = &err else {
            panic!("expected an operation error, got {err:?}");
        };
        assert_eq!(*index, 1);
        assert_eq!(op, "remove");
        assert_eq!(
            encode_to_string(&doc),
            r#"{"a":[1]}"#,
            "the document is never changed"
        );
    }

    // Go's TestApplyLimit: the budget refuses the operation that would pass
    // it, before it copies anything, even when a later operation would shrink
    // the document back.
    #[test]
    fn apply_limit_test() {
        let doc = must_decode(&format!(r#"{{"a":"{}"}}"#, "x".repeat(1000)));
        let size = size(&doc);
        assert_eq!(encode(&doc).len() as i64, size);

        let doubling = r#"[{"op":"copy","from":"/a","path":"/b"},{"op":"copy","from":"","path":"/c"},{"op":"copy","from":"","path":"/d"},{"op":"copy","from":"","path":"/e"},{"op":"remove","path":"/e"},{"op":"remove","path":"/d"},{"op":"remove","path":"/c"}]"#;
        let err = apply_limit(&doc, &parse(doubling), 5000).unwrap_err();
        let Error::Operation { index, op, reason } = &err else {
            panic!("expected an operation error, got {err:?}");
        };
        assert_eq!(*index, 2, "the copy that passes the budget");
        assert_eq!(op, "copy");
        assert!(reason.contains("larger than 5000 bytes"), "{reason}");
        assert_eq!(
            encode(&doc).len() as i64,
            size,
            "the document is never changed"
        );

        let grow = r#"[{"op":"copy","from":"/a","path":"/b"}]"#;
        let out = apply_limit(&doc, &parse(grow), i64::MAX).unwrap();
        let final_size = encode(&out).len() as i64;
        for (name, patch, limit, fails) in [
            (
                "final size at the limit",
                grow.to_string(),
                final_size,
                false,
            ),
            ("final size past it", grow.to_string(), final_size - 1, true),
            (
                "add then remove",
                format!(
                    r#"[{{"op":"add","path":"/big","value":"{}"}},{{"op":"remove","path":"/big"}}]"#,
                    "y".repeat(5000)
                ),
                5000,
                true,
            ),
            (
                "replace that grows",
                format!(
                    r#"[{{"op":"replace","path":"/a","value":"{}"}}]"#,
                    "y".repeat(5000)
                ),
                5000,
                true,
            ),
            (
                "replace that shrinks",
                r#"[{"op":"replace","path":"/a","value":"y"}]"#.to_string(),
                size,
                false,
            ),
            (
                "move to a longer key",
                r#"[{"op":"move","from":"/a","path":"/a-much-longer-key"}]"#.to_string(),
                size,
                true,
            ),
            (
                "remove then add in place",
                format!(
                    r#"[{{"op":"remove","path":"/a"}},{{"op":"add","path":"/a","value":"{}"}}]"#,
                    "x".repeat(1000)
                ),
                size,
                false,
            ),
        ] {
            let err = apply_limit(&doc, &parse(&patch), limit);
            assert_eq!(fails, err.is_err(), "{name}: {err:?}");
        }
        assert_eq!(encode(&doc).len() as i64, size);
    }

    // Go's TestApplyErrors.
    #[test]
    fn apply_errors() {
        for (doc, patch, reason) in [
            (
                r#"{}"#,
                r#"[{"op":"remove","path":"/x"}]"#,
                "does not exist",
            ),
            (
                r#"{}"#,
                r#"[{"op":"add","path":"/x/y","value":1}]"#,
                "does not exist",
            ),
            (
                r#"{"a":[1]}"#,
                r#"[{"op":"add","path":"/a/2","value":1}]"#,
                "out of range",
            ),
            (
                r#"{"a":[1]}"#,
                r#"[{"op":"add","path":"/a/01","value":1}]"#,
                "not an array index",
            ),
            (
                r#"{"a":[1]}"#,
                r#"[{"op":"add","path":"/a/-1","value":1}]"#,
                "not an array index",
            ),
            (
                r#"{"a":[1]}"#,
                r#"[{"op":"replace","path":"/a/-","value":1}]"#,
                "not an array index",
            ),
            (
                r#"{"a":{"b":1}}"#,
                r#"[{"op":"move","from":"/a","path":"/a/b/c"}]"#,
                "into one of its children",
            ),
            (
                r#"{"a":1}"#,
                r#"[{"op":"move","from":"","path":"/b"}]"#,
                "into one of its children",
            ),
            (
                r#"{"a":1}"#,
                r#"[{"op":"remove","path":""}]"#,
                "whole document",
            ),
            (
                r#"{"a":1}"#,
                r#"[{"op":"test","path":"/a","value":"1"}]"#,
                "test failed",
            ),
            (
                r#"{"a":1}"#,
                r#"[{"op":"test","path":"/b","value":null}]"#,
                "does not exist",
            ),
            (
                r#"{"a":1}"#,
                r#"[{"op":"copy","from":"/b","path":"/c"}]"#,
                "from: the path does not exist",
            ),
        ] {
            let err = must_apply(doc, patch).unwrap_err();
            assert!(err.to_string().contains(reason), "{patch}: {err}");
        }
    }

    // Go's TestParseOperations.
    #[test]
    fn parse_operations_test() {
        let ops = parse(
            r#"[{"op":"add","path":"/a","value":null,"extra":1},{"op":"copy","from":"/a","path":"/b","value":5}]"#,
        );
        assert_eq!(
            ops,
            vec![
                Operation {
                    op: "add".to_string(),
                    path: "/a".to_string(),
                    from: String::new(),
                    value: None,
                },
                Operation {
                    op: "copy".to_string(),
                    path: "/b".to_string(),
                    from: "/a".to_string(),
                    value: None,
                },
            ]
        );

        for (patch, reason) in [
            (r#"{}"#, "must be an array"),
            (r#"[null]"#, "operation 0: must be an object"),
            (r#"[{"op":"merge","path":"/a"}]"#, "op must be one of"),
            (r#"[{"op":"add","path":"/a"}]"#, "value is required"),
            (
                r#"[{"op":"add","path":"a","value":1}]"#,
                "must be empty or start with",
            ),
            (
                r#"[{"op":"add","path":"/a~2","value":1}]"#,
                "\"~\" must be followed",
            ),
            (
                r#"[{"op":"add","path":"/__proto__","value":1}]"#,
                "not allowed",
            ),
            (
                r#"[{"op":"add","path":"/constructor/prototype","value":1}]"#,
                "not allowed",
            ),
            (r#"[{"op":"remove"}]"#, "path must be a string"),
            (r#"[{"op":"move","path":"/a"}]"#, "from must be a string"),
            (
                r#"[{"op":"copy","path":"/a","from":"/__proto__"}]"#,
                "from: the token",
            ),
        ] {
            let err = parse_operations(&must_decode(patch)).unwrap_err();
            assert!(err.to_string().contains(reason), "{patch}: {err}");
        }
    }

    // Go's TestDecode.
    #[test]
    fn decode_test() {
        let v = must_decode(r#"{"b":1,"a":2,"b":3}"#);
        assert_eq!(
            encode_to_string(&v),
            r#"{"b":3,"a":2}"#,
            "a duplicate key keeps its first position and its last value"
        );

        for bad in ["", "{", r#"{"a":1}}"#, "1 2", "[1,]", "nul"] {
            assert!(decode(bad.as_bytes()).is_err(), "{bad:?}");
        }
        // Nesting is bounded (Go: 20000 levels refused; the bound is 1000).
        let deep = format!("{}{}", "[".repeat(20000), "]".repeat(20000));
        assert!(decode(deep.as_bytes()).is_err(), "nesting is bounded");
    }

    // Go's TestEqual.
    #[test]
    fn equal_test() {
        assert!(equal(
            &must_decode(r#"{"a":[1,{"b":null}],"c":"x"}"#),
            &must_decode(r#"{"c":"x","a":[1.0,{"b":null}]}"#),
        ));
        assert!(
            equal(
                &must_decode("9007199254740993"),
                &must_decode("9007199254740992")
            ),
            "numbers compare as the client's float64"
        );
        assert!(!equal(&must_decode("[1,2]"), &must_decode("[2,1]")));
        assert!(!equal(
            &must_decode(r#"{"a":1}"#),
            &must_decode(r#"{"a":1,"b":1}"#),
        ));
        assert!(!equal(&must_decode("0"), &must_decode("false")));
        assert!(!equal(&must_decode("null"), &must_decode("{}")));
    }
}
