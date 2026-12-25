//! OSC 7501 status protocol types and encoding.
//! Ported from `docker-agent/pkg/programstatus/status.go`.

use base64::Engine as _;

/// Status describes one aggregate application state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub state: String,
    pub kind: String,
    pub msg: String,
}

impl Status {
    /// New with all fields empty (Go zero value).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sequence encodes a root record, replacing all its previous keys.
    /// OSC 7501 escape sequence for terminal status reporting.
    pub fn sequence(&self) -> String {
        let mut body = format!("state={}:app=docker-agent", self.state);
        if self.state == "blocked" {
            body.push_str(&format!(":kind={}", self.kind));
        }
        if !self.msg.is_empty() {
            let encoded = base64::engine::general_purpose::STANDARD.encode(single_line(&self.msg));
            body.push_str(&format!(":msg={}", encoded));
        }
        format!("\x1b]7501;{}\x1b\\", body)
    }
}

/// Strip ANSI escape codes, replace control chars with spaces, truncate at 2048 bytes,
/// and trim whitespace. Ported from Go `singleLine`.
fn single_line(text: &str) -> String {
    // Strip ANSI escape sequences (simple regex-free approach).
    let stripped = strip_ansi(text);
    let mut result = String::new();
    let mut byte_count = 0;

    for ch in stripped.chars() {
        if ch.is_control() {
            if byte_count + 1 > 2048 {
                break;
            }
            result.push(' ');
            byte_count += 1;
        } else {
            let ch_len = ch.len_utf8();
            if byte_count + ch_len > 2048 {
                break;
            }
            result.push(ch);
            byte_count += ch_len;
        }
    }
    result.trim().to_string()
}

/// Simple ANSI escape sequence stripper.
/// Removes sequences like `\x1b[...m`, `\x1b[...H`, etc.
fn strip_ansi(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip escape sequence
            if let Some('[') = chars.peek() {
                chars.next(); // consume '['
                // Skip until we hit a letter (command byte)
                loop {
                    match chars.next() {
                        Some(ch) if ch.is_alphabetic() => break,
                        Some(_) => continue,
                        None => break,
                    }
                }
            } else {
                // Other escape sequences - skip one char
                chars.next();
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// Aggregate gives unanswered prompts precedence over work and results.
/// The caller supplies statuses in a stable order to break ties.
pub fn aggregate(statuses: &[Status]) -> Status {
    let mut result = Status {
        state: "idle".to_string(),
        ..Default::default()
    };
    for status in statuses {
        if priority(&status.state) > priority(&result.state) {
            result = status.clone();
        }
    }
    result
}

fn priority(state: &str) -> i32 {
    match state {
        "blocked" => 4,
        "working" => 3,
        "error" => 2,
        "done" => 1,
        _ => 0,
    }
}

/// Reporter coalesces output. All methods run on the UI loop, or after it exits.
pub struct Reporter {
    current: Status,
    last: Status,
}

impl Reporter {
    pub fn new() -> Self {
        Self {
            current: Status::default(),
            last: Status::default(),
        }
    }

    /// Set updates the desired status and reports whether it changed.
    pub fn set(&mut self, status: Status) -> bool {
        if self.current == status {
            return false;
        }
        self.current = status;
        true
    }

    /// Encode the latest state at write time, not when a command was queued.
    /// This prevents asynchronous updates from publishing stale states.
    /// Returns empty string if state hasn't changed since last call.
    pub fn encode(&mut self) -> String {
        if self.current == self.last {
            return String::new();
        }
        self.last = self.current.clone();
        self.current.sequence()
    }

    /// Finish retires transient state while preserving completed results on exit.
    pub fn finish(&mut self) -> String {
        if self.current.state.is_empty() {
            return String::new();
        }
        if self.current.state != "done" && self.current.state != "error" {
            self.set(Status {
                state: "idle".to_string(),
                ..Default::default()
            });
        }
        self.encode()
    }
}

impl Default for Reporter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sequence_working() {
        let status = Status {
            state: "working".to_string(),
            ..Default::default()
        };
        assert_eq!(status.sequence(), "\x1b]7501;state=working:app=docker-agent\x1b\\");
    }

    #[test]
    fn test_sequence_blocked_with_msg() {
        let status = Status {
            state: "blocked".to_string(),
            kind: "auth".to_string(),
            msg: "Login".to_string(),
        };
        assert_eq!(
            status.sequence(),
            "\x1b]7501;state=blocked:app=docker-agent:kind=auth:msg=TG9naW4=\x1b\\"
        );
    }

    #[test]
    fn test_sequence_done_no_kind() {
        let status = Status {
            state: "done".to_string(),
            kind: "auth".to_string(),
            ..Default::default()
        };
        let seq = status.sequence();
        assert!(!seq.contains("kind="));
    }

    #[test]
    fn test_single_line_truncation() {
        // Create a message with ANSI codes, control chars, and long content
        // Order: ANSI red, "Hello", ANSI reset, newline, "world", control char, then 1000 Chinese chars
        let long_msg = format!("\x1b[31mHello\x1b[0m\nworld\u{0080}{}", "界".repeat(1000));
        let status = Status {
            state: "blocked".to_string(),
            kind: "question".to_string(),
            msg: long_msg,
        };
        let seq = status.sequence();
        assert!(seq.len() <= 4096);

        // Decode the msg part - the sequence ends with :msg=<base64>\x1b\\
        let msg_start = seq.find(":msg=").unwrap() + 5;
        let msg_end = seq.len() - 2; // Remove trailing \x1b\\
        let encoded = &seq[msg_start..msg_end];
        use base64::Engine;
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        let decoded_str = String::from_utf8(decoded).unwrap();
        
        // After ANSI stripping and control char replacement, should start with "Hello world "
        // The ANSI codes are stripped, \n becomes space, \u0080 becomes space
        let preview: String = decoded_str.chars().take(30).collect();
        assert!(decoded_str.starts_with("Hello world "), "got: {:?}", preview);
        for ch in decoded_str.chars() {
            assert!(!ch.is_control());
        }
    }

    #[test]
    fn test_aggregate() {
        let states = vec![
            Status { state: "idle".to_string(), ..Default::default() },
            Status { state: "done".to_string(), ..Default::default() },
            Status { state: "error".to_string(), ..Default::default() },
            Status { state: "working".to_string(), ..Default::default() },
            Status {
                state: "blocked".to_string(),
                kind: "permission".to_string(),
                msg: "Approve".to_string(),
            },
        ];
        assert_eq!(aggregate(&[]), Status { state: "idle".to_string(), ..Default::default() });
        for i in 0..states.len() {
            assert_eq!(aggregate(&states[..=i]), states[i]);
        }
        let mut extended = states.clone();
        extended.push(Status {
            state: "blocked".to_string(),
            kind: "auth".to_string(),
            ..Default::default()
        });
        assert_eq!(aggregate(&extended), extended[4]); // First blocked wins
    }

    #[test]
    fn test_reporter_set_and_coalesce() {
        let mut reporter = Reporter::new();
        assert!(reporter.set(Status { state: "working".to_string(), ..Default::default() }));
        assert!(!reporter.set(Status { state: "working".to_string(), ..Default::default() }));
        reporter.set(Status { state: "done".to_string(), ..Default::default() });
        let s = reporter.encode();
        assert!(s.contains("state=done"));
        // Second call should be empty (coalesced)
        assert!(reporter.encode().is_empty());
    }

    #[test]
    fn test_reporter_finish() {
        for state in &["idle", "working", "blocked", "done", "error"] {
            let mut reporter = Reporter::new();
            reporter.set(Status { state: state.to_string(), ..Default::default() });
            let output = reporter.finish();
            let want = if *state == "done" || *state == "error" {
                *state
            } else {
                "idle"
            };
            assert!(output.contains(&format!("state={}", want)));
            assert!(!output.contains("state=clear"));
        }
    }
}