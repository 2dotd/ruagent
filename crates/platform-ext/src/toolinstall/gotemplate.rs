//! Minimal Go `text/template` for aqua asset templates (archive.go
//! `renderTemplate`). Supports text, `{{.Field}}`, string literals, function
//! calls (`trimV`, builtin `print`) and pipelines (`{{.Version | trimV}}`),
//! plus `{{-`/`-}}` trim markers — the subset aqua registries use.
//! Deviation: no control structures (`if`/`range`); they fail to parse.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError(pub String);

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, Clone)]
enum Operand {
    Field(String),
    Dot,
    Str(String),
    Func(String),
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Action(Vec<Vec<Operand>>),
}

/// Field lookup and function table for one execution.
pub trait Data {
    fn field(&self, name: &str) -> Option<String>;
}

type Func = fn(&[String]) -> Result<String, String>;

fn lookup_func(name: &str) -> Option<Func> {
    match name {
        "trimV" => Some(|args| match args {
            [s] => Ok(s.strip_prefix('v').unwrap_or(s).to_string()),
            _ => Err(format!(
                "wrong number of args for trimV: want 1 got {}",
                args.len()
            )),
        }),
        "print" => Some(|args| Ok(args.concat())),
        _ => None,
    }
}

pub struct Template {
    nodes: Vec<Node>,
}

impl Template {
    pub fn parse(src: &str) -> Result<Template, TemplateError> {
        let mut nodes = Vec::new();
        let mut rest = src;
        let mut trim_next_left = false;
        while let Some(start) = rest.find("{{") {
            let mut text = &rest[..start];
            if trim_next_left {
                text = text.trim_start();
            }
            let mut inner = &rest[start + 2..];
            let trim_left =
                inner.starts_with("- ") || inner.starts_with("-\t") || inner.starts_with("-\n");
            if trim_left {
                text = text.trim_end();
                inner = &inner[1..];
            }
            if !text.is_empty() {
                nodes.push(Node::Text(text.to_string()));
            }
            let end = find_action_end(inner)
                .ok_or_else(|| TemplateError("template: asset:1: unclosed action".into()))?;
            let mut body = &inner[..end];
            trim_next_left = false;
            if body.ends_with(" -") || body.ends_with("\t-") || body.ends_with("\n-") {
                body = &body[..body.len() - 1];
                trim_next_left = true;
            }
            nodes.push(Node::Action(parse_pipeline(body.trim())?));
            rest = &inner[end + 2..];
        }
        let tail = if trim_next_left {
            rest.trim_start()
        } else {
            rest
        };
        if !tail.is_empty() {
            nodes.push(Node::Text(tail.to_string()));
        }
        Ok(Template { nodes })
    }

    pub fn execute(&self, data: &dyn Data) -> Result<String, TemplateError> {
        let mut out = String::new();
        for node in &self.nodes {
            match node {
                Node::Text(t) => out.push_str(t),
                Node::Action(cmds) => out.push_str(&exec_pipeline(cmds, data)?),
            }
        }
        Ok(out)
    }
}

/// Index of the closing `}}`, skipping over quoted strings.
fn find_action_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'`' => {
                i += 1;
                while i < b.len() && b[i] != b'`' {
                    i += 1;
                }
            }
            b'}' if b[i + 1] == b'}' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_pipeline(body: &str) -> Result<Vec<Vec<Operand>>, TemplateError> {
    if body.is_empty() {
        return Err(TemplateError(
            "template: asset:1: missing value for command".into(),
        ));
    }
    let tokens = tokenize(body)?;
    let mut cmds = vec![Vec::new()];
    for tok in tokens {
        if tok == "|" {
            cmds.push(Vec::new());
            continue;
        }
        let op = if tok == "." {
            Operand::Dot
        } else if let Some(f) = tok.strip_prefix('.') {
            if f.is_empty() || !f.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Err(TemplateError(format!(
                    "template: asset:1: bad field {tok:?}"
                )));
            }
            Operand::Field(f.to_string())
        } else if let Some(s) = tok.strip_prefix('\u{0}') {
            Operand::Str(s.to_string())
        } else if lookup_func(&tok).is_some() {
            Operand::Func(tok)
        } else {
            return Err(TemplateError(format!(
                "template: asset:1: function {tok:?} not defined"
            )));
        };
        cmds.last_mut().expect("non-empty").push(op);
    }
    if cmds.iter().any(Vec::is_empty) {
        return Err(TemplateError(
            "template: asset:1: missing command in pipeline".into(),
        ));
    }
    Ok(cmds)
}

/// Splits on whitespace and `|`; string literals come back prefixed with NUL
/// so they can't collide with identifiers.
fn tokenize(body: &str) -> Result<Vec<String>, TemplateError> {
    let mut out = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '|' {
            chars.next();
            out.push("|".into());
        } else if c == '"' || c == '`' {
            chars.next();
            let mut s = String::from('\u{0}');
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == c {
                    closed = true;
                    break;
                }
                if ch == '\\' && c == '"' {
                    match chars.next() {
                        Some('n') => s.push('\n'),
                        Some('t') => s.push('\t'),
                        Some(o) => s.push(o),
                        None => break,
                    }
                    continue;
                }
                s.push(ch);
            }
            if !closed {
                return Err(TemplateError(
                    "template: asset:1: unterminated quoted string".into(),
                ));
            }
            out.push(s);
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '|' {
                    break;
                }
                s.push(ch);
                chars.next();
            }
            out.push(s);
        }
    }
    Ok(out)
}

fn eval_operand(op: &Operand, data: &dyn Data) -> Result<String, TemplateError> {
    match op {
        Operand::Field(f) => data.field(f).ok_or_else(|| {
            TemplateError(format!(
                "template: asset:1: executing \"asset\" at <.{f}>: can't evaluate field {f}"
            ))
        }),
        Operand::Str(s) => Ok(s.clone()),
        Operand::Dot => Err(TemplateError(
            "template: asset:1: cannot print struct value".into(),
        )),
        Operand::Func(name) => call(name, &[]),
    }
}

fn call(name: &str, args: &[String]) -> Result<String, TemplateError> {
    let f = lookup_func(name).expect("checked at parse time");
    f(args).map_err(|e| {
        TemplateError(format!(
            "template: asset:1: executing \"asset\": error calling {name}: {e}"
        ))
    })
}

fn exec_pipeline(cmds: &[Vec<Operand>], data: &dyn Data) -> Result<String, TemplateError> {
    let mut piped: Option<String> = None;
    for cmd in cmds {
        let value = match &cmd[0] {
            Operand::Func(name) => {
                let mut args = cmd[1..]
                    .iter()
                    .map(|a| eval_operand(a, data))
                    .collect::<Result<Vec<_>, _>>()?;
                args.extend(piped.take());
                call(name, &args)?
            }
            single => {
                if cmd.len() > 1 || piped.is_some() {
                    return Err(TemplateError(
                        "template: asset:1: can't give argument to non-function".into(),
                    ));
                }
                eval_operand(single, data)?
            }
        };
        piped = Some(value);
    }
    Ok(piped.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct D;
    impl Data for D {
        fn field(&self, name: &str) -> Option<String> {
            (name == "Version").then(|| "v1.2.3".to_string())
        }
    }

    fn render(s: &str) -> Result<String, TemplateError> {
        Template::parse(s)?.execute(&D)
    }

    #[test]
    fn pipeline_and_literals() {
        assert_eq!(render("{{.Version | trimV}}").unwrap(), "1.2.3");
        assert_eq!(render("a{{\"x\"}}b").unwrap(), "axb");
        assert_eq!(render("{{print \"a\" .Version}}").unwrap(), "av1.2.3");
        assert_eq!(render("x {{- .Version -}} y").unwrap(), "xv1.2.3y");
    }

    #[test]
    fn errors() {
        assert!(render("{{.Version").is_err(), "unclosed");
        assert!(render("{{nope .Version}}").is_err(), "unknown func");
        assert!(render("{{.Missing}}").is_err(), "unknown field");
        assert!(render("{{}}").is_err(), "empty action");
        assert!(render("{{\"abc}}").is_err(), "unterminated string");
        assert!(
            render("{{.Version .Version}}").is_err(),
            "arg to non-function"
        );
    }

    #[test]
    fn unicode_text_is_preserved() {
        assert_eq!(render("ツール-{{.Version}}-é").unwrap(), "ツール-v1.2.3-é");
    }
}
