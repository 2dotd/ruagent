//! OSC 7577 report and clear sequences for terminal session restoration.
//! Ported from `docker-agent/pkg/programresume/report.go`.

use base64::Engine as _;
use sha2::{Sha256, Digest as _};

/// Environment variable name for the OSC 7577 token.
pub const TOKEN_ENV: &str = "OSC7577_TOKEN";

/// ValidToken checks if a token is valid (22-64 chars, alphanumeric + _ -).
pub fn valid_token(s: &str) -> bool {
    if s.len() < 22 || s.len() > 64 {
        return false;
    }
    s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// validText checks if a string is valid UTF-8 with no control characters.
fn valid_text(s: &str) -> bool {
    // std::str is guaranteed to be valid UTF-8
    !s.chars().any(|c| c.is_control())
}

/// Report returns an OSC 7577 escape sequence for a session report,
/// or an empty string if the command cannot be safely represented.
pub fn report(token: &str, pid: i32, now: i64, argv: &[String], cwd: &str) -> String {
    if !valid_token(token) || pid <= 0 || now <= 0 || argv.is_empty() || argv.len() > 64 || !is_abs_path(&argv[0]) || !is_abs_path(cwd) || !valid_text(cwd) {
        return String::new();
    }
    let mut encoded = Vec::with_capacity(argv.len());
    for arg in argv {
        if !valid_text(arg) {
            return String::new();
        }
        encoded.push(base64::engine::general_purpose::STANDARD.encode(arg.as_bytes()));
    }
    let body = format!(
        "pid={}:time={}:argv={}:cwd={}",
        pid,
        now,
        encoded.join(","),
        base64::engine::general_purpose::STANDARD.encode(cwd.as_bytes())
    );
    let result = sequence(token, &body);
    if result.len() > 2048 {
        return String::new();
    }
    result
}

/// Clear returns an OSC 7577 escape sequence to clear a session's report.
pub fn clear(token: &str, pid: i32, now: i64) -> String {
    if !valid_token(token) || pid <= 0 || now <= 0 {
        return String::new();
    }
    sequence(token, &format!("pid={}:time={}:clear=1", pid, now))
}

/// sequence generates the OSC 7577 escape sequence with HMAC-SHA256 authentication.
fn sequence(token: &str, body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    hasher.update(b":");
    hasher.update(token.as_bytes());
    let sum = hasher.finalize();
    let mac: String = sum.iter().map(|b| format!("{:02x}", b)).collect();
    format!("\x1b]7577;{}:mac={}\x1b\\", body, mac)
}

/// is_abs_path checks if a path is absolute (Unix-style).
fn is_abs_path(p: &str) -> bool {
    p.starts_with('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_spec_clear_vector() {
        let result = clear("dummy-token-replace-me", 74877, 1795543200);
        assert_eq!(
            result,
            "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
        );
    }

    #[test]
    fn test_report_validation() {
        let token = "dummy-token-replace-me";
        let now = 1795543200i64;
        let dir = TempDir::new().unwrap();
        let executable = dir.path().join("docker-agent").to_string_lossy().to_string();

        let result = report(token, 1, now, &[executable.clone(), "run".to_string(), "a;$(touch x)".to_string()], dir.path().to_str().unwrap());
        let expected_argv = format!(
            "argv={}",
            base64::engine::general_purpose::STANDARD.encode(executable.as_bytes())
        );
        assert!(result.contains(&expected_argv));
        assert!(result.contains(",cnVu,YTskKHRvdWNoIHgp:cwd="));

        // Invalid cases
        let invalid_cases: Vec<(&str, i32, Vec<String>, &str)> = vec![
            ("bad", 1, vec![executable.clone()], dir.path().to_str().unwrap()),
            (token, 0, vec![executable.clone()], dir.path().to_str().unwrap()),
            (token, 1, vec!["./x".to_string()], dir.path().to_str().unwrap()),
            (token, 1, vec![executable.clone(), "bad\nargument".to_string()], dir.path().to_str().unwrap()),
            (token, 1, vec![executable.clone()], "relative"),
            (token, 1, vec![executable.clone(), "a".repeat(2100)], dir.path().to_str().unwrap()),
            // \xff is not valid UTF-8 in Rust strings; the Go test uses raw bytes.
            // We skip this case in Rust since String is always valid UTF-8.
        ];
        for (t, p, argv, cwd) in invalid_cases {
            assert!(report(t, p, now, &argv, cwd).is_empty(), "should reject token={} pid={} argv={:?} cwd={}", t, p, argv, cwd);
        }

        assert!(!valid_token(&"!".repeat(22)));
        assert!(!valid_token(&"a".repeat(65)));
    }

    #[test]
    fn test_valid_token() {
        assert!(valid_token(&"a".repeat(22)));
        assert!(valid_token(&"a".repeat(64)));
        assert!(valid_token("abcdefghijklmnopqrstuvwxyz")); // 26 chars, all lowercase
        assert!(!valid_token(&"a".repeat(21)));
        assert!(!valid_token(&"a".repeat(65)));
        assert!(!valid_token("has space"));
        assert!(!valid_token("has.dot"));
    }

    #[test]
    fn test_report_empty_token() {
        let dir = TempDir::new().unwrap();
        let exe = dir.path().join("agent").to_string_lossy().to_string();
        assert!(report("", 1, 1234, &[exe], dir.path().to_str().unwrap()).is_empty());
    }
}