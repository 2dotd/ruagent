//! Output sink standing in for Go `io.Writer` in the report/progress code.
//! Each Go `fmt.Fprint*` call maps to exactly one [`Writer::write_str`] call.

use std::io::Write as _;
use std::sync::{Arc, Mutex};

pub trait Writer: Send + Sync {
    fn write_str(&self, s: &str);
}

pub type SharedWriter = Arc<dyn Writer>;

impl Writer for ruagent_support::concurrent::Buffer {
    fn write_str(&self, s: &str) {
        self.write(s.as_bytes());
    }
}

impl Writer for Mutex<String> {
    fn write_str(&self, s: &str) {
        self.lock().unwrap().push_str(s);
    }
}

/// Go `io.Discard`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Discard;

impl Writer for Discard {
    fn write_str(&self, _: &str) {}
}

/// Process stdout.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stdout;

impl Writer for Stdout {
    fn write_str(&self, s: &str) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(s.as_bytes());
        let _ = out.flush();
    }
}
