//! Port of `pkg/permissions`: allow/ask/deny glob rules over tool names and
//! arguments (`tool:arg=glob`).

mod agentsignore;
mod ask_shadow;
mod command;
mod grant;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde_json::Value;

pub use agentsignore::{from_agents_ignore, from_agents_ignore_patterns};
pub use ask_shadow::{shadowed_ask_patterns, Shadow};
pub use command::command_allow_covers_call;
pub use grant::{
    always_allow_label, build_permission_pattern, pattern_label, scoped_permission_pattern,
};

pub type Args = HashMap<String, Value>;

pub use ruagent_config::latest::PermissionsConfig;

/// Go `Decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Decision {
    Ask,
    Allow,
    Deny,
    ForceAsk,
}

impl std::fmt::Display for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Decision::Ask => "ask",
            Decision::Allow => "allow",
            Decision::Deny => "deny",
            Decision::ForceAsk => "force_ask",
        })
    }
}

/// Go `Checker`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checker {
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
}

impl Checker {
    pub fn new(cfg: Option<&PermissionsConfig>) -> Self {
        cfg.map(|c| Self::from_rules(c.allow.clone(), c.ask.clone(), c.deny.clone()))
            .unwrap_or_default()
    }

    pub fn from_rules(allow: Vec<String>, ask: Vec<String>, deny: Vec<String>) -> Self {
        Self { allow, ask, deny }
    }

    pub fn check(&self, tool_name: &str) -> Decision {
        self.check_with_args(tool_name, None)
    }

    /// Deny > Allow > Ask(ForceAsk) > default Ask.
    pub fn check_with_args(&self, tool_name: &str, args: Option<&Args>) -> Decision {
        if match_any(&self.deny, tool_name, args) {
            return Decision::Deny;
        }
        if match_any_allow(&self.allow, tool_name, args) {
            return Decision::Allow;
        }
        if match_any(&self.ask, tool_name, args) {
            return Decision::ForceAsk;
        }
        Decision::Ask
    }

    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.ask.is_empty() && self.deny.is_empty()
    }

    pub fn allow_patterns(&self) -> &[String] {
        &self.allow
    }
    pub fn ask_patterns(&self) -> &[String] {
        &self.ask
    }
    pub fn deny_patterns(&self) -> &[String] {
        &self.deny
    }
}

/// Go `Merge`: concatenates patterns, skipping nil/empty checkers.
pub fn merge<'a>(checkers: impl IntoIterator<Item = Option<&'a Checker>>) -> Checker {
    let mut out = Checker::default();
    for c in checkers.into_iter().flatten().filter(|c| !c.is_empty()) {
        out.allow.extend(c.allow.iter().cloned());
        out.ask.extend(c.ask.iter().cloned());
        out.deny.extend(c.deny.iter().cloned());
    }
    out
}

fn match_any(patterns: &[String], tool_name: &str, args: Option<&Args>) -> bool {
    patterns
        .iter()
        .any(|p| match_tool_pattern(p, tool_name, args))
}

fn match_any_allow(patterns: &[String], tool_name: &str, args: Option<&Args>) -> bool {
    patterns.iter().any(|p| {
        match_tool_pattern(p, tool_name, args) && command::command_allow_matches(tool_name, p, args)
    })
}

fn arg_condition() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r":(\w+)=").unwrap())
}

/// Go `parsePattern`: tool part, then `:key=value` conditions; values may contain colons.
pub(crate) fn parse_pattern(pattern: &str) -> (String, HashMap<String, String>) {
    let re = arg_condition();
    let caps: Vec<_> = re.captures_iter(pattern).collect();
    let mut args = HashMap::new();
    let Some(first) = caps.first() else {
        return (pattern.to_string(), args);
    };
    let tool = pattern[..first.get(0).unwrap().start()].to_string();
    for (i, c) in caps.iter().enumerate() {
        let start = c.get(0).unwrap().end();
        let end = caps
            .get(i + 1)
            .map_or(pattern.len(), |n| n.get(0).unwrap().start());
        args.insert(c[1].to_string(), pattern[start..end].to_string());
    }
    (tool, args)
}

fn match_tool_pattern(pattern: &str, tool_name: &str, args: Option<&Args>) -> bool {
    let (tool_pattern, arg_patterns) = parse_pattern(pattern);
    if !match_glob(&tool_pattern, tool_name) {
        return false;
    }
    arg_patterns
        .iter()
        .all(|(name, pat)| match args.and_then(|a| a.get(name)) {
            Some(v) => match_glob(pat, &arg_to_string(v)),
            None => false,
        })
}

/// Go `fmt.Sprintf("%v", v)` for JSON values.
pub(crate) fn arg_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "<nil>".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                n.to_string()
            } else {
                go_float(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(arg_to_string).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{k}:{}", arg_to_string(&m[*k])))
                .collect();
            format!("map[{}]", parts.join(" "))
        }
    }
}

/// Go `%v` float formatting: shortest digits, %e when exp < -4 || exp >= 6.
pub(crate) fn go_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let sci = format!("{f:e}");
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mant}e{sign}{:02}", exp.abs())
    } else {
        format!("{f}")
    }
}

/// Go `matchGlob`: case-insensitive; `*` and `?` span `/` and newlines;
/// `\` escapes; `[...]` classes.
pub(crate) fn match_glob(pattern: &str, value: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let value = value.to_lowercase();
    if let Some(prefix) = pattern.strip_suffix('*') {
        if !prefix.contains(['*', '?', '[', '\\']) {
            return value.starts_with(prefix);
        }
    }
    compile_glob(&pattern).is_some_and(|re| re.is_match(&value))
}

fn compile_glob(pattern: &str) -> Option<Regex> {
    static CACHE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(re) = cache.lock().unwrap().get(pattern) {
        return Some(re.clone());
    }
    let re = glob_to_regex(pattern)?;
    cache
        .lock()
        .unwrap()
        .insert(pattern.to_string(), re.clone());
    Some(re)
}

fn glob_to_regex(pattern: &str) -> Option<Regex> {
    let b = pattern.as_bytes();
    let mut out = String::from(r"(?s)\A");
    let mut lit = 0usize;
    let flush = |out: &mut String, lit: usize, end: usize| {
        if lit < end {
            out.push_str(&regex::escape(&pattern[lit..end]));
        }
    };
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'*' => {
                flush(&mut out, lit, i);
                out.push_str(".*");
                i += 1;
                lit = i;
            }
            b'?' => {
                flush(&mut out, lit, i);
                out.push('.');
                i += 1;
                lit = i;
            }
            b'\\' => {
                if i + 1 == b.len() {
                    i += 1;
                    continue;
                }
                flush(&mut out, lit, i);
                // The escaped char (possibly multi-byte) starts the next literal run.
                i += 1;
                lit = i;
                i += pattern[i..].chars().next().map_or(1, char::len_utf8);
            }
            b'[' => match class_end(b, i) {
                None => i += 1,
                Some(end) => {
                    flush(&mut out, lit, i);
                    write_class(&mut out, &pattern[i..=end]);
                    i = end + 1;
                    lit = i;
                }
            },
            _ => i += 1,
        }
    }
    flush(&mut out, lit, b.len());
    out.push_str(r"\z");
    Regex::new(&out).ok()
}

fn write_class(out: &mut String, class: &str) {
    let mut body = &class[1..class.len() - 1];
    out.push('[');
    if let Some(rest) = body.strip_prefix('^') {
        out.push('^');
        body = rest;
    }
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            i += 1;
            write_class_char(out, chars[i]);
        } else if c == '-' {
            out.push('-');
        } else {
            write_class_char(out, c);
        }
        i += 1;
    }
    out.push(']');
}

fn write_class_char(out: &mut String, c: char) {
    if r"\]^-[&~".contains(c) {
        out.push('\\');
    }
    out.push(c);
}

fn class_end(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b']' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests;
