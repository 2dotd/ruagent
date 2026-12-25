//! Port of `tuitest/matchers.go`.

/// A frame predicate with a human-readable description.
pub trait Matcher: Send + Sync {
    fn matches(&self, frame: &str) -> bool;
    fn describe(&self) -> String;
}

struct FnMatcher<F> {
    f: F,
    desc: String,
}

impl<F: Fn(&str) -> bool + Send + Sync> Matcher for FnMatcher<F> {
    fn matches(&self, frame: &str) -> bool {
        (self.f)(frame)
    }
    fn describe(&self) -> String {
        self.desc.clone()
    }
}

fn matcher(desc: String, f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Box<dyn Matcher> {
    Box::new(FnMatcher { f, desc })
}

/// Frame contains `substr`.
pub fn contains(substr: &str) -> Box<dyn Matcher> {
    let s = substr.to_string();
    matcher(format!("frame to contain {substr:?}"), move |f| f.contains(&s))
}

/// Frame contains every one of `substrs`.
pub fn contains_all(substrs: &[&str]) -> Box<dyn Matcher> {
    let v: Vec<String> = substrs.iter().map(|s| s.to_string()).collect();
    matcher(format!("frame to contain all of {v:?}"), move |f| v.iter().all(|s| f.contains(s)))
}

/// Frame does not contain `substr`.
pub fn absent(substr: &str) -> Box<dyn Matcher> {
    let s = substr.to_string();
    matcher(format!("frame to NOT contain {substr:?}"), move |f| !f.contains(&s))
}

/// Frame matches the regex `pattern` (panics on an invalid pattern, like Go).
pub fn matches(pattern: &str) -> Box<dyn Matcher> {
    let re = regex::Regex::new(pattern).expect("tuitest: invalid pattern");
    matcher(format!("frame to match /{pattern}/"), move |f| re.is_match(f))
}

/// Negates `m`.
pub fn not(m: Box<dyn Matcher>) -> Box<dyn Matcher> {
    let desc = format!("NOT {}", m.describe());
    matcher(desc, move |f| !m.matches(f))
}
