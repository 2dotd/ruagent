//! Subset of Go `pkg/safety`: command-tool detection and shell metacharacters.

use std::collections::HashMap;

use serde_json::Value;

pub const SHELL_TOOL_NAME: &str = "shell";
pub const BACKGROUND_JOB_TOOL_NAME: &str = "run_background_job";

/// Go `IsCommandTool`.
pub fn is_command_tool(tool_name: &str) -> bool {
    tool_name == SHELL_TOOL_NAME || tool_name == BACKGROUND_JOB_TOOL_NAME
}

/// Go `CommandArg`: non-blank `cmd` wins, else the `command` alias.
pub fn command_arg(input: Option<&HashMap<String, Value>>) -> Option<String> {
    let input = input?;
    let cmd = input.get("cmd").and_then(Value::as_str);
    if let Some(c) = cmd {
        if !c.trim().is_empty() {
            return Some(c.to_string());
        }
    }
    if let Some(v) = input.get("command").and_then(Value::as_str) {
        return Some(v.to_string());
    }
    cmd.map(String::from)
}

/// Go `ContainsShellMetacharacter`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: Value) -> HashMap<String, Value> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn command_arg_precedence() {
        assert_eq!(
            command_arg(Some(&args(json!({"cmd":"ls"})))),
            Some("ls".into())
        );
        assert_eq!(
            command_arg(Some(&args(json!({"cmd":"  ","command":"rm"})))),
            Some("rm".into())
        );
        assert_eq!(
            command_arg(Some(&args(json!({"cmd":"  "})))),
            Some("  ".into())
        );
        assert_eq!(command_arg(Some(&args(json!({"cmd":1})))), None);
        assert_eq!(command_arg(None), None);
    }

    #[test]
    fn metacharacters() {
        for c in [
            "a;b", "a && b", "a|b", "a > f", "`x`", "a\nb", "$(x)", "ls (x)",
        ] {
            assert!(contains_shell_metacharacter(c), "{c}");
        }
        for c in ["ls -la", "grep '(x)' f", "grep \"(x)\" f", r"echo \(x"] {
            assert!(!contains_shell_metacharacter(c), "{c}");
        }
    }
}
