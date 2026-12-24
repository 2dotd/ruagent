use std::sync::LazyLock;

use regex::bytes::Regex;
use serde_json::Value;

use super::{Class, Label, Origin};

const SAFETY_PATTERNS_JSON: &str = include_str!("safety_patterns.json");

/// Classifies a shell command against the embedded taxonomy:
/// - any destructive pattern match wins (worst blast radius);
/// - else a safe pattern must match the WHOLE command, and compound shell
///   never does, so `ls && rm -rf ~` doesn't inherit `ls`'s verdict;
/// - else (incl. empty command or load failure) Unknown.
pub fn classify_command(command: &str) -> Label {
    let patterns = match load_safety_patterns() {
        Ok(p) => p,
        Err(e) => {
            return Label {
                blast_radius: "unknown".into(),
                reason: format!("Safety pattern load failed: {e}"),
                ..Label::new(Class::Unknown, Origin::Classifier)
            }
        }
    };
    if !command.is_empty() {
        if let Some(m) = best_destructive_match(command, &patterns.destructive) {
            return Label {
                blast_radius: m.blast_radius.clone(),
                category: m.category.clone(),
                reason: format!("Command matches destructive operation: {}", m.pattern),
                ..Label::new(Class::Destructive, Origin::Classifier)
            };
        }
        if let Some(m) = best_safe_match(command, &patterns.safe) {
            return Label {
                blast_radius: "safe".into(),
                category: m.category.clone(),
                reason: format!("Command matches safe read-only pattern: {}", m.pattern),
                ..Label::new(Class::Safe, Origin::Classifier)
            };
        }
    }
    Label {
        blast_radius: "unknown".into(),
        reason: "Shell command is not positively recognised by the safety classifier.".into(),
        ..Label::new(Class::Unknown, Origin::Classifier)
    }
}

#[derive(Debug)]
pub(super) struct DestructivePattern {
    pattern: String,
    blast_radius: String,
    category: String,
    regexp: Regex,
}

#[derive(Debug)]
pub(super) struct SafePattern {
    pattern: String,
    category: String,
    deny_flags: Vec<String>,
    regexp: Regex,
}

#[derive(Debug, PartialEq)]
pub(super) struct DestructivePatternEntry {
    pub pattern: String,
    pub blast_radius: String,
    pub category: String,
}

#[derive(Debug, PartialEq)]
pub(super) struct SafePatternEntry {
    pub pattern: String,
    pub category: String,
    pub deny_flags: Vec<String>,
}

#[derive(Debug)]
pub(super) struct CompiledPatterns {
    pub destructive: Vec<DestructivePattern>,
    pub safe: Vec<SafePattern>,
}

static PATTERNS: LazyLock<Result<CompiledPatterns, String>> = LazyLock::new(|| {
    let root: Value = serde_json::from_str(SAFETY_PATTERNS_JSON)
        .map_err(|e| format!("parse shell safety patterns: {e}"))?;
    let destructive = compile_destructive(root.get("destructive"))?;
    let safe = compile_safe(root.get("safe"))?;
    Ok(CompiledPatterns { destructive, safe })
});

pub(super) fn load_safety_patterns() -> Result<&'static CompiledPatterns, &'static str> {
    PATTERNS.as_ref().map_err(String::as_str)
}

/// Compiles with ASCII-only `\b`, `\s`, `\S` and case folding to match Go's
/// RE2; byte regex so ASCII classes may run over UTF-8 input.
fn compile(re: &str) -> Result<Regex, regex::Error> {
    Regex::new(&format!("(?-u){re}"))
}

fn compile_destructive(value: Option<&Value>) -> Result<Vec<DestructivePattern>, String> {
    collect_destructive_entries(value)
        .into_iter()
        .map(|e| {
            let re = compile(&pattern_to_regexp(&normalize_command(&e.pattern)))
                .map_err(|err| format!("compile destructive pattern {:?}: {err}", e.pattern))?;
            Ok(DestructivePattern {
                blast_radius: normalize_blast_radius(&e.blast_radius).to_string(),
                pattern: e.pattern,
                category: e.category,
                regexp: re,
            })
        })
        .collect()
}

fn compile_safe(value: Option<&Value>) -> Result<Vec<SafePattern>, String> {
    collect_safe_entries(value)
        .into_iter()
        .map(|e| {
            let re = compile(&pattern_to_safe_regexp(&normalize_command(&e.pattern)))
                .map_err(|err| format!("compile safe pattern {:?}: {err}", e.pattern))?;
            Ok(SafePattern {
                pattern: e.pattern,
                category: e.category,
                deny_flags: e.deny_flags,
                regexp: re,
            })
        })
        .collect()
}

fn best_destructive_match<'a>(
    command: &str,
    patterns: &'a [DestructivePattern],
) -> Option<&'a DestructivePattern> {
    let normalized = normalize_command(command);
    let mut best = None;
    let mut best_severity = 0;
    for p in patterns {
        if !p.regexp.is_match(normalized.as_bytes()) {
            continue;
        }
        let severity = blast_radius_severity(&p.blast_radius);
        if severity > best_severity {
            best_severity = severity;
            best = Some(p);
        }
    }
    best
}

/// First matching safe pattern. Never vouches for a command with shell
/// metacharacters, so `grep foo|rm -rf ~` can't inherit a safe verdict.
fn best_safe_match<'a>(command: &str, patterns: &'a [SafePattern]) -> Option<&'a SafePattern> {
    if contains_shell_metacharacter(command) {
        return None;
    }
    let normalized = normalize_command(command);
    patterns.iter().find(|p| {
        p.regexp.is_match(normalized.as_bytes()) && !carries_deny_flag(&normalized, &p.deny_flags)
    })
}

/// Whether the command uses a deny-listed flag — exec/write escape hatches
/// in read-only commands (`rg --pre`, `git log --output=`). Quotes are
/// stripped to catch concatenation; false positives only cost a prompt.
pub(super) fn carries_deny_flag(normalized: &str, flags: &[String]) -> bool {
    if flags.is_empty() {
        return false;
    }
    if contains_flag_expansion(normalized) {
        return true;
    }
    for tok in normalized.split_whitespace() {
        let tok = tok.replace(['\'', '"'], "");
        for flag in flags {
            if tok == *flag || tok.starts_with(&format!("{flag}=")) {
                return true;
            }
            // Short flags can be clustered or carry an attached value.
            let fb = flag.as_bytes();
            if fb.len() == 2
                && fb[0] == b'-'
                && tok.starts_with('-')
                && !tok.starts_with("--")
                && tok[1..].contains(fb[1] as char)
            {
                return true;
            }
        }
    }
    false
}

/// Syntax that could introduce an unseen flag. Quoted search expressions
/// are not mistaken for expansions.
pub(super) fn contains_flag_expansion(command: &str) -> bool {
    let b = command.as_bytes();
    let mut quote = 0u8;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote == b'\'' {
            if c == b'\'' {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'$' => return true,
            b'\\' => {
                if quote != b'"' {
                    return true;
                }
                i += 1;
            }
            b'"' => quote = if quote == b'"' { 0 } else { b'"' },
            b'\'' if quote == 0 => quote = b'\'',
            b'*' | b'?' | b'[' | b'{' | b'(' if quote == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    quote != 0
}

/// Patterns starting with a shell operator anchor on whitespace, since a
/// word boundary also fires inside `<EMAIL>` or `"a>b"`.
fn is_shell_metachar_anchor(c: char) -> bool {
    matches!(c, '>' | '<' | '|' | '&' | ';')
}

/// Detects chaining, redirection and substitution syntax. Quoted
/// parentheses are fine; unquoted ones can run commands via zsh `=(...)`
/// or fish `(...)`.
pub fn contains_shell_metacharacter(command: &str) -> bool {
    if command.contains([';', '&', '|', '<', '>', '`', '\n', '\r']) || command.contains("$(") {
        return true;
    }
    let b = command.as_bytes();
    let mut quote = 0u8;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote == b'\'' {
            if c == b'\'' {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'\\' => i += 1,
            b'"' => quote = if quote == b'"' { 0 } else { b'"' },
            b'\'' if quote == 0 => quote = b'\'',
            b'(' if quote == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Walks the destructive section: nested maps/arrays of
/// `{pattern, blast_radius, category?}` entries.
pub(super) fn collect_destructive_entries(value: Option<&Value>) -> Vec<DestructivePatternEntry> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .flat_map(|v| collect_destructive_entries(Some(v)))
            .collect(),
        Some(Value::Object(m)) => {
            if let (Some(Value::String(p)), Some(Value::String(br))) =
                (m.get("pattern"), m.get("blast_radius"))
            {
                return vec![DestructivePatternEntry {
                    pattern: p.clone(),
                    blast_radius: br.clone(),
                    category: m
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }];
            }
            m.values()
                .flat_map(|v| collect_destructive_entries(Some(v)))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Walks the safe section. Entries carrying `blast_radius` are rejected
/// wholesale (no recursion), so a stray destructive entry or its children
/// can never be harvested into the safe list.
pub(super) fn collect_safe_entries(value: Option<&Value>) -> Vec<SafePatternEntry> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .flat_map(|v| collect_safe_entries(Some(v)))
            .collect(),
        Some(Value::Object(m)) => {
            if let Some(Value::String(p)) = m.get("pattern") {
                if m.contains_key("blast_radius") {
                    return Vec::new();
                }
                return vec![SafePatternEntry {
                    pattern: p.clone(),
                    category: m
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    deny_flags: string_slice(m.get("deny_flags")),
                }];
            }
            m.values()
                .flat_map(|v| collect_safe_entries(Some(v)))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn string_slice(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// Destructive regex: matches anywhere in the normalised command.
pub(super) fn pattern_to_regexp(pattern: &str) -> String {
    let mut b = String::from("(?i)");
    if pattern.chars().next().is_some_and(is_shell_metachar_anchor) {
        b.push_str(r"(?:^|.*\s)");
    } else {
        b.push_str(r"(?:^|.*\b)");
    }
    translate(pattern, &mut b, |_| r"\S+");
    b.push_str(r"(?:$|\b.*)");
    b
}

/// Safe regex: anchored at both ends, with constrained placeholders.
pub(super) fn pattern_to_safe_regexp(pattern: &str) -> String {
    let mut b = String::from("(?i)^");
    translate(pattern, &mut b, |ph| match ph {
        "<number>" => "[0-9]+",
        // A $ address is literal only inside single quotes.
        "<sed-print>" => {
            r#"(?:[0-9]+(?:,[0-9]+)?p|'[0-9]+(?:,(?:[0-9]+|\$))?p'|"[0-9]+(?:,[0-9]+)?p")"#
        }
        // Forbid flags and unquoted expansions that could introduce flags.
        "<read-path>" => r#"(?:[a-z0-9_./][a-z0-9_./-]*|'[^-'][^']*'|"[^-"$\\][^"$\\]*")"#,
        _ => r"\S+",
    });
    b.push('$');
    b
}

/// `<placeholder>` → `placeholder(..)`, `...` → `.*`, everything else literal.
fn translate(pattern: &str, out: &mut String, placeholder: impl Fn(&str) -> &'static str) {
    let mut i = 0;
    while i < pattern.len() {
        let rest = &pattern[i..];
        if rest.starts_with('<') {
            if let Some(end) = rest.find('>') {
                out.push_str(placeholder(&rest[..=end]));
                i += end + 1;
                continue;
            }
        }
        if rest.starts_with("...") {
            out.push_str(".*");
            i += 3;
            continue;
        }
        let c = rest.chars().next().expect("non-empty");
        out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4])));
        i += c.len_utf8();
    }
}

/// Collapses hyphenated taxonomy levels onto the label's canonical strings.
pub(super) fn normalize_blast_radius(raw: &str) -> &'static str {
    match raw.trim().to_uppercase().as_str() {
        "LOW" => "low",
        "MEDIUM" | "LOW-MEDIUM" => "medium",
        "HIGH" | "MEDIUM-HIGH" => "high",
        _ => "unknown",
    }
}

/// "unknown" outranks "medium" on purpose: a flagged-but-unclassified hit
/// is treated as more dangerous than a confident medium.
fn blast_radius_severity(level: &str) -> u8 {
    match level {
        "high" => 4,
        "unknown" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

fn normalize_command(command: &str) -> String {
    command
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
