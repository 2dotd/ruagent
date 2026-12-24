//! Minimal expr-lang (github.com/expr-lang/expr) evaluator for aqua
//! `version_constraint` / `version_filter` expressions. Covers literals,
//! identifiers, function calls, `[..]` arrays, `not`/`!`, `and`/`&&`,
//! `or`/`||`, `==`/`!=`/`<`/`<=`/`>`/`>=`, `in`, `matches`, `contains`,
//! `startsWith`, `endsWith` — the operators aqua registries use.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Str(String),
    Num(f64),
    List(Vec<Value>),
    Nil,
}

pub type Func = Box<dyn Fn(&[Value]) -> Result<Value, String> + Send + Sync>;

#[derive(Default)]
pub struct Env {
    vars: HashMap<String, Value>,
    funcs: HashMap<String, Func>,
}

impl Env {
    pub fn var(mut self, name: &str, v: Value) -> Self {
        self.vars.insert(name.into(), v);
        self
    }
    pub fn func(mut self, name: &str, f: Func) -> Self {
        self.funcs.insert(name.into(), f);
        self
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "==", "!=", "<=", ">=", "&&", "||", "<", ">", "!", "(", ")", "[", "]", ",",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    'outer: while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' || c == '`' {
            let mut s = String::new();
            i += 1;
            while i < cs.len() && cs[i] != c {
                if cs[i] == '\\' && c != '`' && i + 1 < cs.len() {
                    i += 1;
                    s.push(match cs[i] {
                        'n' => '\n',
                        't' => '\t',
                        o => o,
                    });
                } else {
                    s.push(cs[i]);
                }
                i += 1;
            }
            if i >= cs.len() {
                return Err("literal not terminated".into());
            }
            i += 1;
            toks.push(Tok::Str(s));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            let s: String = cs[start..i].iter().collect();
            toks.push(Tok::Num(
                s.parse().map_err(|_| format!("invalid number {s}"))?,
            ));
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_' || cs[i] == '$') {
                i += 1;
            }
            toks.push(Tok::Ident(cs[start..i].iter().collect()));
            continue;
        }
        for op in OPS {
            let oc: Vec<char> = op.chars().collect();
            if cs[i..].starts_with(&oc) {
                toks.push(Tok::Op(op));
                i += oc.len();
                continue 'outer;
            }
        }
        return Err(format!("unexpected token {c:?}"));
    }
    Ok(toks)
}

#[derive(Debug)]
enum Ast {
    Lit(Value),
    Ident(String),
    Call(String, Vec<Ast>),
    List(Vec<Ast>),
    Not(Box<Ast>),
    Bin(String, Box<Ast>, Box<Ast>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

const WORD_OPS: &[&str] = &["in", "matches", "contains", "startsWith", "endsWith"];

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    fn expect_op(&mut self, op: &str) -> Result<(), String> {
        match self.next() {
            Some(Tok::Op(o)) if o == op => Ok(()),
            other => Err(format!("expected {op}, got {other:?}")),
        }
    }

    fn binop(&self) -> Option<(String, u8)> {
        match self.peek()? {
            Tok::Op("||") => Some(("or".into(), 1)),
            Tok::Op("&&") => Some(("and".into(), 2)),
            Tok::Op(o @ ("==" | "!=" | "<" | "<=" | ">" | ">=")) => Some((o.to_string(), 3)),
            Tok::Ident(w) if w == "or" => Some(("or".into(), 1)),
            Tok::Ident(w) if w == "and" => Some(("and".into(), 2)),
            Tok::Ident(w) if WORD_OPS.contains(&w.as_str()) => Some((w.clone(), 3)),
            _ => None,
        }
    }

    fn expr(&mut self, min: u8) -> Result<Ast, String> {
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = self.binop() {
            if prec < min {
                break;
            }
            self.pos += 1;
            let rhs = self.expr(prec + 1)?;
            lhs = Ast::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Ast, String> {
        match self.peek() {
            Some(Tok::Op("!")) => {
                self.pos += 1;
                Ok(Ast::Not(Box::new(self.unary()?)))
            }
            Some(Tok::Ident(w)) if w == "not" => {
                self.pos += 1;
                Ok(Ast::Not(Box::new(self.unary()?)))
            }
            _ => self.primary(),
        }
    }

    fn args(&mut self, close: &'static str) -> Result<Vec<Ast>, String> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == close) {
            self.pos += 1;
            return Ok(args);
        }
        loop {
            args.push(self.expr(0)?);
            match self.next() {
                Some(Tok::Op(",")) => continue,
                Some(Tok::Op(o)) if o == close => return Ok(args),
                other => return Err(format!("expected , or {close}, got {other:?}")),
            }
        }
    }

    fn primary(&mut self) -> Result<Ast, String> {
        match self.next() {
            Some(Tok::Str(s)) => Ok(Ast::Lit(Value::Str(s))),
            Some(Tok::Num(n)) => Ok(Ast::Lit(Value::Num(n))),
            Some(Tok::Op("(")) => {
                let e = self.expr(0)?;
                self.expect_op(")")?;
                Ok(e)
            }
            Some(Tok::Op("[")) => Ok(Ast::List(self.args("]")?)),
            Some(Tok::Ident(id)) => match id.as_str() {
                "true" => Ok(Ast::Lit(Value::Bool(true))),
                "false" => Ok(Ast::Lit(Value::Bool(false))),
                "nil" => Ok(Ast::Lit(Value::Nil)),
                _ if matches!(self.peek(), Some(Tok::Op("("))) => {
                    self.pos += 1;
                    Ok(Ast::Call(id, self.args(")")?))
                }
                _ => Ok(Ast::Ident(id)),
            },
            other => Err(format!("unexpected token {other:?}")),
        }
    }
}

fn as_str(v: &Value) -> Result<&str, String> {
    match v {
        Value::Str(s) => Ok(s),
        other => Err(format!("expected string, got {other:?}")),
    }
}

fn as_bool(v: &Value) -> Result<bool, String> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(format!("expected bool, got {other:?}")),
    }
}

fn eval(ast: &Ast, env: &Env) -> Result<Value, String> {
    Ok(match ast {
        Ast::Lit(v) => v.clone(),
        Ast::Ident(id) => env
            .vars
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown name {id}"))?,
        Ast::List(items) => Value::List(
            items
                .iter()
                .map(|a| eval(a, env))
                .collect::<Result<_, _>>()?,
        ),
        Ast::Call(name, args) => {
            let f = env
                .funcs
                .get(name)
                .ok_or_else(|| format!("unknown func {name}"))?;
            let args = args
                .iter()
                .map(|a| eval(a, env))
                .collect::<Result<Vec<_>, _>>()?;
            f(&args)?
        }
        Ast::Not(a) => Value::Bool(!as_bool(&eval(a, env)?)?),
        Ast::Bin(op, l, r) => {
            let lv = eval(l, env)?;
            match op.as_str() {
                "or" => return Ok(Value::Bool(as_bool(&lv)? || as_bool(&eval(r, env)?)?)),
                "and" => return Ok(Value::Bool(as_bool(&lv)? && as_bool(&eval(r, env)?)?)),
                _ => {}
            }
            let rv = eval(r, env)?;
            match op.as_str() {
                "==" => Value::Bool(lv == rv),
                "!=" => Value::Bool(lv != rv),
                "<" | "<=" | ">" | ">=" => {
                    let ord = match (&lv, &rv) {
                        (Value::Num(a), Value::Num(b)) => a.partial_cmp(b),
                        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
                        _ => None,
                    }
                    .ok_or_else(|| format!("invalid operation: {lv:?} {op} {rv:?}"))?;
                    Value::Bool(match op.as_str() {
                        "<" => ord.is_lt(),
                        "<=" => ord.is_le(),
                        ">" => ord.is_gt(),
                        _ => ord.is_ge(),
                    })
                }
                "in" => match &rv {
                    Value::List(items) => Value::Bool(items.contains(&lv)),
                    other => return Err(format!("operator in not defined on {other:?}")),
                },
                "matches" => {
                    let re = regex::Regex::new(as_str(&rv)?).map_err(|e| e.to_string())?;
                    Value::Bool(re.is_match(as_str(&lv)?))
                }
                "contains" => Value::Bool(as_str(&lv)?.contains(as_str(&rv)?)),
                "startsWith" => Value::Bool(as_str(&lv)?.starts_with(as_str(&rv)?)),
                "endsWith" => Value::Bool(as_str(&lv)?.ends_with(as_str(&rv)?)),
                other => return Err(format!("unknown operator {other}")),
            }
        }
    })
}

/// Compiles and evaluates `src` against `env` (Go `expr.Eval`).
pub fn eval_str(src: &str, env: &Env) -> Result<Value, String> {
    let mut p = Parser {
        toks: lex(src)?,
        pos: 0,
    };
    let ast = p.expr(0)?;
    if p.pos != p.toks.len() {
        return Err(format!("unexpected token {:?}", p.toks[p.pos]));
    }
    eval(&ast, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(s: &str) -> Result<Value, String> {
        let env = Env::default().var("Version", Value::Str("v1.2.3".into()));
        eval_str(s, &env)
    }

    #[test]
    fn operators() {
        let t = Value::Bool(true);
        assert_eq!(ev(r#"Version endsWith ".3""#).unwrap(), t);
        assert_eq!(ev(r#"Version contains "2.""#).unwrap(), t);
        assert_eq!(ev(r#"Version matches "^v1\\.""#).unwrap(), t);
        assert_eq!(ev(r#"!(Version == "x") && not false"#).unwrap(), t);
        assert_eq!(ev(r#"1 < 2 || false"#).unwrap(), t);
        assert_eq!(ev(r#"Version in []"#).unwrap(), Value::Bool(false));
    }

    #[test]
    fn errors() {
        assert!(ev("Version ==").is_err());
        assert!(ev("Unknown == 1").is_err());
        assert!(ev(r#""unterminated"#).is_err());
        assert!(ev("1 2").is_err());
        assert!(ev("foo()").is_err());
        assert!(ev(r#""a" and true"#).is_err());
    }
}
