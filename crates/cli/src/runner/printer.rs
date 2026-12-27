//! Port of `pkg/cli/printer.go`: plain-text rendering of a non-TUI run.

use std::io::{BufRead, Write};

use ruagent_core::tools::ToolCall;
use serde_json::Value;

/// Go `ConfirmationResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Approve,
    ApproveBalanced,
    ApproveSession,
    Reject,
    Abort,
}

/// Go `Printer`. `tty` mirrors Go's `isTTYOut`; it also decides whether text
/// is bolded, as `fatih/color` disables styling off a terminal.
pub struct Printer<'a> {
    out: &'a mut dyn Write,
    tty: bool,
}

impl<'a> Printer<'a> {
    pub fn new(out: &'a mut dyn Write, tty: bool) -> Self {
        Self { out, tty }
    }

    pub fn print(&mut self, s: &str) {
        let _ = self.out.write_all(s.as_bytes());
        let _ = self.out.flush();
    }

    pub fn println(&mut self, s: &str) {
        self.print(s);
        self.print("\n");
    }

    /// The underlying writer, for output that bypasses the printer's
    /// formatting (Go `last.print(out.out, ...)`).
    pub fn writer(&mut self) -> &mut dyn Write {
        &mut *self.out
    }

    fn bold(&self, s: &str) -> String {
        bold(s, self.tty)
    }

    pub fn print_welcome_message(&mut self, app_name: &str) {
        let s = format!(
            "\n------- Welcome to {}! -------\n(Ctrl+C to stop the agent and exit)\n\n",
            self.bold(app_name)
        );
        self.print(&s);
    }

    pub fn print_warning(&mut self, message: &str) {
        self.print(&format!("\n⚠️  {message}\n"));
    }

    pub fn print_agent_name(&mut self, name: &str) {
        if !self.tty {
            return;
        }
        let s = format!("\n--- Agent: {} ---\n", self.bold(name));
        self.print(&s);
    }

    pub fn print_tool_call(&mut self, call: &ToolCall) {
        let s = format!(
            "\nCalling {}{}\n",
            self.bold(&call.function.name),
            format_tool_call_arguments(&call.function.arguments, self.tty)
        );
        self.print(&s);
    }

    pub fn print_tool_call_response(&mut self, name: &str, response: &str) {
        let s = format!(
            "\n{} response{}\n",
            self.bold(name),
            format_tool_call_response(response, self.tty)
        );
        self.print(&s);
    }

    /// Go `PrintToolCallWithConfirmation`. Deviation: Go reads a single key
    /// in raw terminal mode first; here the line-based fallback is used.
    pub fn print_tool_call_with_confirmation(
        &mut self,
        call: &ToolCall,
        input: &mut dyn BufRead,
    ) -> Confirmation {
        let title = self.bold("🛠️ Tool call requires confirmation 🛠️");
        self.print(&format!("\n{title}\n"));
        self.print_tool_call(call);
        let prompt = self.bold("Can I run this tool? ([y]es/[b]alanced/[a]ll/[n]o): ");
        self.print(&format!("\n{prompt}"));
        if !self.tty {
            return Confirmation::Reject;
        }
        match read_line(input).as_deref().map(str::trim) {
            Some("y") => Confirmation::Approve,
            Some("b") => Confirmation::ApproveBalanced,
            Some("a") => Confirmation::ApproveSession,
            _ => Confirmation::Reject,
        }
    }

    /// Go `PromptMaxIterationsContinue`.
    pub fn prompt_max_iterations_continue(
        &mut self,
        max_iterations: i32,
        input: &mut dyn BufRead,
    ) -> Confirmation {
        self.print(&format!(
            "\n⚠️  Maximum iterations ({max_iterations}) reached. The agent may be stuck in a loop.\n"
        ));
        self.println("This can happen with smaller or less capable models.");
        self.println("\nDo you want to continue for 10 more iterations? (y/n):");
        match read_line(input) {
            None => {
                self.println("\nFailed to read input, stopping the agent...");
                Confirmation::Abort
            }
            Some(line) => match line.trim().to_lowercase().as_str() {
                "y" | "yes" => {
                    self.print("✓ Continuing...\n\n");
                    Confirmation::Approve
                }
                _ => {
                    self.print("Stopping the agent...\n\n");
                    Confirmation::Reject
                }
            },
        }
    }
}

/// Reads one line; `None` on EOF or error (Go `input.ReadLine` errors).
pub fn read_line(input: &mut dyn BufRead) -> Option<String> {
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

fn bold(s: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[1m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

/// Go `formatToolCallArguments`.
pub fn format_tool_call_arguments(arguments: &str, tty: bool) -> String {
    if arguments.is_empty() {
        return "()".into();
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(Value::Object(kv)) => {
            if kv.is_empty() {
                return "()".into();
            }
            let parts: Vec<String> = kv.iter().map(|(k, v)| format_json_value(k, v, tty)).collect();
            join_parts(&parts)
        }
        Ok(other) => format!("({})", indent_json(&other)),
        Err(_) => format!("({arguments})"),
    }
}

/// Go `formatToolCallResponse`.
pub fn format_tool_call_response(response: &str, tty: bool) -> String {
    if response.is_empty() {
        return " → ()".into();
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(response) {
        return format!(" → {}", format_parsed_json(&parsed, tty));
    }
    if response.contains('\n') {
        let lines: Vec<&str> = response.trim().split('\n').collect();
        if lines.len() <= 3 {
            return format!(" → {}", go_quote(response));
        }
        let mut formatted: Vec<&str> = Vec::new();
        let mut last_was_empty = false;
        for line in lines {
            if line.trim().is_empty() {
                if !last_was_empty {
                    formatted.push("");
                    last_was_empty = true;
                }
            } else {
                formatted.push(line);
                last_was_empty = false;
            }
        }
        return format!(" → (\n{}\n)", formatted.join("\n"));
    }
    format!(" → {}", go_quote(response))
}

fn format_parsed_json(data: &Value, tty: bool) -> String {
    match data {
        Value::Object(m) => {
            if m.is_empty() {
                return "()".into();
            }
            let parts: Vec<String> = m.iter().map(|(k, v)| format_json_value(k, v, tty)).collect();
            join_parts(&parts)
        }
        other => format!("({})", indent_json(other)),
    }
}

fn join_parts(parts: &[String]) -> String {
    let multiline = parts.iter().any(|p| p.contains('\n'));
    if parts.len() == 1 && !multiline {
        format!("({})", parts[0])
    } else {
        format!("(\n  {}\n)", parts.join("\n  "))
    }
}

fn format_json_value(key: &str, value: &Value, tty: bool) -> String {
    let k = bold(key, tty);
    match value {
        Value::String(s) => format!("{k}: {}", go_quote(s)),
        Value::Array(a) if a.is_empty() => format!("{k}: []"),
        Value::Array(a) if a.len() == 1 => format!("{k}: {}", compact_json(value)),
        Value::Array(_) | Value::Object(_) => format!("{k}: {}", indent_json(value)),
        _ => format!("{k}: {}", compact_json(value)),
    }
}

fn compact_json(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn indent_json(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Go `strconv.Quote` (`%q`): printable runes kept, the usual escapes for
/// the rest.
pub fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_control() => {
                if (c as u32) <= 0xffff {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                } else {
                    out.push_str(&format!("\\U{:08x}", c as u32));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
