//! Port of `pkg/environment/expand.go` plus Go's `os.Expand` and
//! `path.NormalizeEnvRefs` (the JS-template `${env.VAR}` alias).

use std::collections::BTreeMap;

use ruagent_core::Context;

use super::Provider;

/// Go `fmt.Errorf("environment variable %q not set", name)`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("environment variable {0:?} not set")]
pub struct ExpandError(pub String);

/// Go `os.Expand`: replaces `$NAME` / `${NAME}` using `mapping`.
pub fn os_expand(s: &str, mut mapping: impl FnMut(&str) -> String) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut j = 0;
    while j < b.len() {
        if b[j] == b'$' && j + 1 < b.len() {
            out.push_str(&s[i..j]);
            let (name, w) = shell_name(&s[j + 1..]);
            if name.is_empty() && w > 0 {
                // Bad syntax ("${}", unterminated "${"): drop it, as Go does.
            } else if name.is_empty() {
                out.push('$');
            } else {
                out.push_str(&mapping(name));
            }
            j += w;
            i = j + 1;
        }
        j += 1;
    }
    if i < b.len() {
        out.push_str(&s[i..]);
    }
    out
}

fn is_shell_special(c: u8) -> bool {
    matches!(
        c,
        b'*' | b'#' | b'$' | b'@' | b'!' | b'?' | b'-' | b'0'..=b'9'
    )
}

/// Go `getShellName`.
fn shell_name(s: &str) -> (&str, usize) {
    let b = s.as_bytes();
    if b[0] == b'{' {
        if b.len() > 2 && is_shell_special(b[1]) && b[2] == b'}' {
            return (&s[1..2], 3);
        }
        return match s[1..].find('}') {
            Some(0) => ("", 2),
            Some(end) => (&s[1..1 + end], end + 2),
            None => ("", 1),
        };
    }
    if is_shell_special(b[0]) {
        return (&s[..1], 1);
    }
    let end = b
        .iter()
        .position(|c| !(c.is_ascii_alphanumeric() || *c == b'_'))
        .unwrap_or(b.len());
    (&s[..end], end)
}

/// Go `path.NormalizeEnvRefs`: rewrites `${ env.NAME }` to `${NAME}`.
pub fn normalize_env_refs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("${") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        match parse_js_env_ref(after) {
            Some((name, consumed)) => {
                out.push_str("${");
                out.push_str(name);
                out.push('}');
                rest = &after[consumed..];
            }
            None => {
                out.push_str("${");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Matches `\s*env\.([A-Za-z_][A-Za-z0-9_]*)\s*\}` at the start of `s`.
fn parse_js_env_ref(s: &str) -> Option<(&str, usize)> {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let t = s.trim_start_matches(is_space);
    let t = t.strip_prefix("env.")?;
    let first = t.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let end = t
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(t.len());
    let name = &t[..end];
    let tail = t[end..].trim_start_matches(is_space);
    let tail = tail.strip_prefix('}')?;
    Some((name, s.len() - tail.len()))
}

/// Go `Expand`: substitutes `${env.X}` / `${X}` / `$X`; an unset variable is an error.
pub async fn expand(ctx: &Context, value: &str, env: &dyn Provider) -> Result<String, ExpandError> {
    let value = normalize_env_refs(value);
    // Resolve every name first: the provider is async, os.Expand's mapping is not.
    let mut resolved = BTreeMap::new();
    for name in refs(&value) {
        resolved.insert(name.clone(), env.get(ctx, &name).await);
    }
    let mut err = None;
    let out = os_expand(&value, |name| match resolved.get(name).cloned().flatten() {
        Some(v) => v,
        None => {
            err = Some(ExpandError(name.to_string()));
            String::new()
        }
    });
    match err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

/// Go `ExpandAll`.
pub async fn expand_all(
    ctx: &Context,
    values: &[String],
    env: &dyn Provider,
) -> Result<Vec<String>, ExpandError> {
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        out.push(expand(ctx, v, env).await?);
    }
    Ok(out)
}

/// Go `Refs`: referenced variable names, first-seen order, de-duplicated.
pub fn refs(value: &str) -> Vec<String> {
    let value = normalize_env_refs(value);
    let mut names: Vec<String> = Vec::new();
    os_expand(&value, |name| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
        String::new()
    });
    names
}

/// Go `ToValues`: sorted `KEY=VALUE` strings.
pub fn to_values<'a, I: IntoIterator<Item = (&'a String, &'a String)>>(env: I) -> Vec<String> {
    let mut v: Vec<String> = env.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::super::testutil;
    use super::super::{MapEnvProvider, OsEnvProvider};
    use super::*;

    #[tokio::test]
    async fn expand_all_os_env() {
        let _g = testutil::global_lock().await;
        testutil::set_env("RUAGENT_X_USER", "alice");
        testutil::set_env("RUAGENT_X_HOME", "/home/alice");
        let input = vec![
            "Hello $RUAGENT_X_USER".into(),
            "Your home is at $RUAGENT_X_HOME".into(),
            "No variable here".into(),
        ];
        let got = expand_all(&Context::background(), &input, &OsEnvProvider)
            .await
            .unwrap();
        assert_eq!(
            got,
            vec![
                "Hello alice",
                "Your home is at /home/alice",
                "No variable here"
            ]
        );
        testutil::unset_env("RUAGENT_X_USER");
        testutil::unset_env("RUAGENT_X_HOME");
    }

    #[tokio::test]
    async fn expand_all_error() {
        let err = expand_all(
            &Context::background(),
            &["$VAR_THAT_DOES_NOT_EXIST_12345".into()],
            &OsEnvProvider,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "environment variable \"VAR_THAT_DOES_NOT_EXIST_12345\" not set"
        );
    }

    #[tokio::test]
    async fn expand_all_empty_value() {
        let env = MapEnvProvider::new([("EMPTY_VAR", "")]);
        assert_eq!(
            expand_all(&Context::background(), &["$EMPTY_VAR".into()], &env)
                .await
                .unwrap(),
            vec![""]
        );
    }

    #[tokio::test]
    async fn expand_js_env_ref_alias() {
        let env = MapEnvProvider::new([("USER", "alice")]);
        for input in ["${env.USER}", "${ env.USER }", "hi ${env.USER}!"] {
            let got = expand(&Context::background(), input, &env).await.unwrap();
            assert!(got.contains("alice"), "{input} -> {got}");
        }
    }

    #[test]
    fn refs_cases() {
        let cases: &[(&str, &[&str])] = &[
            ("", &[]),
            ("huggingface.co/unsloth/model:Q3_K_M", &[]),
            ("${env.NEMOTRON3_MODEL}", &["NEMOTRON3_MODEL"]),
            ("${DMR_BASE_URL}", &["DMR_BASE_URL"]),
            ("$MODEL", &["MODEL"]),
            ("http://${env.HOST}:${PORT}/v1", &["HOST", "PORT"]),
            ("${env.X}-${X}", &["X"]),
        ];
        for (input, want) in cases {
            assert_eq!(refs(input), *want, "{input}");
        }
    }

    #[test]
    fn os_expand_edge_cases() {
        let m = |n: &str| format!("<{n}>");
        assert_eq!(os_expand("a$", m), "a$");
        assert_eq!(os_expand("$ x", m), "$ x");
        assert_eq!(os_expand("${}x", m), "x");
        assert_eq!(os_expand("${unterminated", m), "unterminated");
        assert_eq!(os_expand("$1$@ ${*}", m), "<1><@> <*>");
        assert_eq!(os_expand("€$A€", m), "€<A>€");
    }

    #[test]
    fn normalize_refs() {
        assert_eq!(
            normalize_env_refs("${env.A} ${ env.B_1 } ${env.1x} ${A}"),
            "${A} ${B_1} ${env.1x} ${A}"
        );
        assert_eq!(normalize_env_refs("${env.A"), "${env.A");
    }

    #[test]
    fn to_values_sorted() {
        let m = std::collections::BTreeMap::from([
            ("B".to_string(), "2".to_string()),
            ("A".to_string(), "1".to_string()),
        ]);
        assert_eq!(to_values(&m), vec!["A=1", "B=2"]);
    }
}
