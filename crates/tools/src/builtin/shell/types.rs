//! Port of `pkg/tools/builtin/shell/types`.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Go `RunShellArgs`. Deserialization accepts the `command` alias through the
/// same exact-key resolver the safety classifier uses, so the executed command
/// is always the classified one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RunShellArgs {
    pub cmd: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl<'de> Deserialize<'de> for RunShellArgs {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let fields: HashMap<String, Value> = HashMap::deserialize(d)?;
        let cwd = match fields.get("cwd") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return Err(serde::de::Error::custom("cwd must be a string")),
        };
        let timeout = match fields.get("timeout") {
            None | Some(Value::Null) => 0,
            Some(v) => v.as_i64().ok_or_else(|| serde::de::Error::custom("timeout must be an integer"))?,
        };
        Ok(Self {
            cmd: crate::support::safety::command_arg(Some(&fields)).unwrap_or_default(),
            cwd,
            timeout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of TestRunShellArgs_UnmarshalJSON_AcceptsCmdAndCommand.
    #[test]
    fn accepts_cmd_and_command() {
        let rows = [
            (r#"{"cmd":"ls"}"#, "ls"),
            (r#"{"command":"pwd"}"#, "pwd"),
            (r#"{"cmd":"a","command":"b"}"#, "a"),
            (r#"{"cmd":"  ","command":"b"}"#, "b"),
            (r#"{"CMD":"rm -rf x"}"#, ""),
            (r#"{}"#, ""),
        ];
        for (j, want) in rows {
            let a: RunShellArgs = serde_json::from_str(j).unwrap();
            assert_eq!(a.cmd, want, "{j}");
        }
        let a: RunShellArgs = serde_json::from_str(r#"{"cmd":"x","cwd":"sub","timeout":5}"#).unwrap();
        assert_eq!((a.cwd.as_str(), a.timeout), ("sub", 5));
        assert!(serde_json::from_str::<RunShellArgs>(r#"{"cmd":"x","timeout":"5"}"#).is_err());
    }
}
