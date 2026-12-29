//! Port of docker-agent `pkg/config/types` (shared across config versions).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_yaml::Value;

/// An agent slash command. YAML accepts a bare string (the instruction) or an
/// object with `description` / `instruction` / `agent` / `url`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// Shown in completion dialogs; empty for the simple string form.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Prompt sent to the agent (supports !`cmd` bang commands and $1 args).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
    /// Switches the active agent to this sub-agent before sending.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Opens this URL instead of prompting; `{{session_id}}` is substituted.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

impl Command {
    /// Go `Command.DisplayText` (pkg/config/types/commands.go): the text to
    /// show in completion dialogs. Description wins, then Instruction; for
    /// agent-only commands it falls back to a short "Open"/"Switch to" hint
    /// so the dialog still shows something meaningful; empty when nothing
    /// is set.
    pub fn display_text(&self) -> String {
        if !self.description.is_empty() {
            return self.description.clone();
        }
        if !self.instruction.is_empty() {
            return self.instruction.clone();
        }
        if !self.url.is_empty() {
            return format!("Open {}", self.url);
        }
        if !self.agent.is_empty() {
            return format!("Switch to {}", self.agent);
        }
        String::new()
    }
}

/// Go `types.Commands`: name → command. Accepts a map or a list of
/// single-entry maps; any other shape decodes to an empty set (as in Go).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Commands(pub BTreeMap<String, Command>);

impl Commands {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::ops::Deref for Commands {
    type Target = BTreeMap<String, Command>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Commands {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

fn parse_command_value(v: &Value) -> Result<Command, String> {
    match v {
        Value::String(s) => Ok(Command {
            instruction: s.clone(),
            ..Default::default()
        }),
        Value::Mapping(m) => {
            let get = |k: &str| {
                m.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let (desc, mut inst, agent, url) = (
                get("description"),
                get("instruction"),
                get("agent"),
                get("url"),
            );
            if inst.is_empty() && desc.is_empty() && agent.is_empty() && url.is_empty() {
                return Err(
                    "command must have at least 'instruction', 'description', 'agent' or 'url'"
                        .into(),
                );
            }
            if inst.is_empty() && agent.is_empty() && url.is_empty() {
                inst = desc.clone();
            }
            Ok(Command {
                description: desc,
                instruction: inst,
                agent,
                url,
            })
        }
        other => Err(format!(
            "invalid command value type: {}",
            go_type_name(other)
        )),
    }
}

/// Approximates Go's `%T` of a goccy-decoded value, used in error text.
pub(crate) fn go_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "<nil>",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float64",
        Value::Number(n) if n.is_u64() => "uint64",
        Value::Number(_) => "int64",
        Value::String(_) => "string",
        Value::Sequence(_) => "[]interface {}",
        Value::Mapping(_) => "map[string]interface {}",
        Value::Tagged(_) => "string",
    }
}

fn insert_commands(
    out: &mut BTreeMap<String, Command>,
    m: &serde_yaml::Mapping,
) -> Result<(), String> {
    for (k, v) in m {
        let name = match k {
            Value::String(s) => s.clone(),
            other => serde_yaml::to_string(other)
                .unwrap_or_default()
                .trim()
                .to_string(),
        };
        let cmd = parse_command_value(v).map_err(|e| format!("command {name:?}: {e}"))?;
        out.insert(name, cmd);
    }
    Ok(())
}

impl<'de> Deserialize<'de> for Commands {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let mut out = BTreeMap::new();
        match &v {
            Value::Mapping(m) => insert_commands(&mut out, m).map_err(serde::de::Error::custom)?,
            Value::Sequence(items) if items.iter().all(Value::is_mapping) => {
                for item in items {
                    insert_commands(&mut out, item.as_mapping().unwrap())
                        .map_err(serde::de::Error::custom)?;
                }
            }
            _ => {}
        }
        Ok(Commands(out))
    }
}

/// Go `types.StringOrList`: a single string or a list of strings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct StringOrList(pub Vec<String>);

impl<'de> Deserialize<'de> for StringOrList {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Many(Vec<String>),
            One(String),
        }
        match Either::deserialize(d)? {
            Either::Many(v) => Ok(StringOrList(v)),
            Either::One(s) => Ok(StringOrList(vec![s])),
        }
    }
}

/// Go `types.TryCloneThroughJSON`: re-decodes `old` as `New` through JSON,
/// dropping unknown fields exactly like `encoding/json`.
pub fn try_clone_through_json<Old: Serialize, New: serde::de::DeserializeOwned>(
    old: &Old,
) -> Result<New, String> {
    let v = serde_json::to_value(old).map_err(|e| format!("marshalling old: {e}"))?;
    let yaml: Value = serde_yaml::to_value(&v).map_err(|e| format!("marshalling old: {e}"))?;
    crate::strict::lenient(|| crate::strict::from_value(yaml))
        .map_err(|e| format!("unmarshalling new: {e}"))
}

/// Names `os.Expand` would look up in `s` (`$NAME` / `${NAME}`), in order.
pub fn os_expand_names(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let mut names = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' && i + 1 < b.len() {
            let (name, w) = shell_name(&s[i + 1..]);
            if !(name.is_empty() && w > 0) {
                names.push(name.to_string());
            }
            i += 1 + w;
        } else {
            i += 1;
        }
    }
    names
}

/// Go `getShellName`: the variable name after `$` and its byte width.
fn shell_name(s: &str) -> (&str, usize) {
    let b = s.as_bytes();
    if b[0] == b'{' {
        if b.len() > 2 && is_shell_special(b[1]) && b[2] == b'}' {
            return (&s[1..2], 3);
        }
        return match s[1..].find('}') {
            Some(0) => ("", 2), // bad syntax "${}"
            Some(end) => (&s[1..1 + end], end + 2),
            None => ("", 1), // bad syntax, eat "${"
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

fn is_shell_special(c: u8) -> bool {
    matches!(
        c,
        b'*' | b'#' | b'$' | b'@' | b'!' | b'?' | b'-' | b'0'..=b'9'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(yaml: &str) -> Result<Commands, String> {
        serde_yaml::from_str(yaml).map_err(|e| e.to_string())
    }

    #[test]
    fn commands_map_and_list_forms() {
        let c = cmds("fix: Fix it\nplan: {description: Plan, agent: planner}\n").unwrap();
        assert_eq!(c["fix"].instruction, "Fix it");
        assert_eq!(c["plan"].agent, "planner");
        assert_eq!(c["plan"].instruction, "");
        let c = cmds("- a: one\n- b: {description: only desc}\n").unwrap();
        assert_eq!(c["a"].instruction, "one");
        assert_eq!(c["b"].instruction, "only desc");
        assert!(cmds("42").unwrap().is_empty());
    }

    #[test]
    fn commands_errors() {
        let err = cmds("x: {}\n").unwrap_err();
        assert!(
            err.contains("command \"x\": command must have at least"),
            "{err}"
        );
        let err = cmds("x: 3\n").unwrap_err();
        assert!(err.contains("invalid command value type"), "{err}");
    }

    #[test]
    fn expand_names() {
        assert_eq!(
            os_expand_names("a $FOO ${BAR}x $1 ${"),
            vec!["FOO", "BAR", "1"]
        );
        assert!(os_expand_names("no vars").is_empty());
    }

    #[test]
    fn string_or_list() {
        let one: StringOrList = serde_yaml::from_str("a").unwrap();
        assert_eq!(one.0, vec!["a"]);
        let many: StringOrList = serde_yaml::from_str("[a, b]").unwrap();
        assert_eq!(many.0, vec!["a", "b"]);
    }

    /// Delegates to the production [`Command::display_text`] (Go
    /// `Command.DisplayText`, pkg/config/types/commands.go); kept as a
    /// helper so call sites read like the Go tests.
    fn display_text(c: &Command) -> String {
        c.display_text()
    }

    /// Port of Go TestCommandsUnmarshal_Map (pkg/config/types_test.go).
    #[test]
    fn commands_unmarshal_map() {
        let c = cmds("df: \"check disk\"\nls: \"list files\"\n").unwrap();
        assert_eq!(c["df"].instruction, "check disk");
        assert_eq!(c["ls"].instruction, "list files");
    }

    /// Port of Go TestCommandsUnmarshal_List.
    #[test]
    fn commands_unmarshal_list() {
        let c = cmds("- df: \"check disk\"\n- ls: \"list files\"\n").unwrap();
        assert_eq!(c["df"].instruction, "check disk");
        assert_eq!(c["ls"].instruction, "list files");
    }

    /// Port of Go TestCommandsUnmarshal_URL.
    #[test]
    fn commands_unmarshal_url() {
        let c = cmds(
            "feedback:\n  description: \"Open the feedback site\"\n  url: https://example.com/feedback\ndesktop:\n  url: docker-desktop://dashboard\n",
        )
        .unwrap();
        assert_eq!(c["feedback"].url, "https://example.com/feedback");
        assert_eq!(c["feedback"].description, "Open the feedback site");
        assert!(c["feedback"].instruction.is_empty());
        assert_eq!(c["desktop"].url, "docker-desktop://dashboard");
        // A URL-only command falls back to the URL for its display text.
        assert_eq!(display_text(&c["desktop"]), "Open docker-desktop://dashboard");
    }
}
