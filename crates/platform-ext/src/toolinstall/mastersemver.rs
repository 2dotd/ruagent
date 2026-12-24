//! Masterminds/semver/v3 compatible version parsing and constraint checks
//! (lenient `v` prefix, coerced `1.2` → `1.2.0`, `||` / `,` / space groups,
//! `~`, `^`, wildcards, hyphen ranges, pre-releases excluded unless the
//! comparator names one). Ordering uses the `semver` crate.

use std::sync::LazyLock;

use regex::Regex;
use semver::{BuildMetadata, Prerelease, Version};

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^v?([0-9]+)(?:\.([0-9]+))?(?:\.([0-9]+))?(?:-([0-9A-Za-z\-]+(?:\.[0-9A-Za-z\-]+)*))?(?:\+([0-9A-Za-z\-]+(?:\.[0-9A-Za-z\-]+)*))?$").expect("valid")
});

const CV: &str = r"v?(?:[0-9]+|[xX*])(?:\.(?:[0-9]+|[xX*]))?(?:\.(?:[0-9]+|[xX*]))?(?:-[0-9A-Za-z\-]+(?:\.[0-9A-Za-z\-]+)*)?(?:\+[0-9A-Za-z\-]+(?:\.[0-9A-Za-z\-]+)*)?";

static COMPARATOR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^\s*(=|!=|>=|=>|<=|=<|>|<|~>|~|\^)?\s*({CV})\s*$"
    ))
    .expect("valid")
});
static HYPHEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^\s*({CV})\s+-\s+({CV})\s*$")).expect("valid"));
static SPLIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?:=|!=|>=|=>|<=|=<|>|<|~>|~|\^)?\s*{CV}")).expect("valid")
});

/// Go `semver.NewVersion` (lenient).
pub fn parse_version(s: &str) -> Option<Version> {
    let c = VERSION_RE.captures(s.trim())?;
    let num = |i: usize| c.get(i).map_or(Some(0), |m| m.as_str().parse::<u64>().ok());
    let mut v = Version::new(num(1)?, num(2)?, num(3)?);
    if let Some(p) = c.get(4) {
        v.pre = Prerelease::new(p.as_str()).ok()?;
    }
    if let Some(b) = c.get(5) {
        v.build = BuildMetadata::new(b.as_str()).ok()?;
    }
    Some(v)
}

/// Partial version: `None` components are wildcards / missing.
#[derive(Debug, Clone)]
struct Partial {
    major: Option<u64>,
    minor: Option<u64>,
    patch: Option<u64>,
    pre: Prerelease,
}

fn parse_partial(s: &str) -> Option<Partial> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Prerelease::new(p.split('+').next()?).ok()?),
        None => (s.split('+').next()?, Prerelease::EMPTY),
    };
    let mut parts = core.split('.').map(|p| match p {
        "x" | "X" | "*" => Some(None),
        n => n.parse::<u64>().ok().map(Some),
    });
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(None))?;
    let patch = parts.next().unwrap_or(Some(None))?;
    // A wildcard makes every later component a wildcard.
    let minor = major.and(minor);
    let patch = minor.and(patch);
    Some(Partial {
        major,
        minor,
        patch,
        pre,
    })
}

impl Partial {
    fn floor(&self) -> Version {
        let mut v = Version::new(
            self.major.unwrap_or(0),
            self.minor.unwrap_or(0),
            self.patch.unwrap_or(0),
        );
        v.pre = self.pre.clone();
        v
    }
    /// Smallest version above the wildcard range (`1.2.x` → `1.3.0`).
    fn ceil(&self) -> Option<Version> {
        match (self.major, self.minor, self.patch) {
            (None, _, _) => None,
            (Some(m), None, _) => Some(Version::new(m + 1, 0, 0)),
            (Some(m), Some(n), None) => Some(Version::new(m, n + 1, 0)),
            (Some(m), Some(n), Some(p)) => {
                let mut v = Version::new(m, n, p);
                v.pre = self.pre.clone();
                Some(v)
            }
        }
    }
    fn is_exact(&self) -> bool {
        self.patch.is_some()
    }
}

fn lt_ceil(v: &Version, p: &Partial) -> bool {
    match p.ceil() {
        None => true,
        Some(c) if p.is_exact() => v <= &c,
        Some(c) => v < &c,
    }
}

#[derive(Debug, Clone)]
struct Comparator {
    op: String,
    ver: Partial,
}

impl Comparator {
    fn check(&self, v: &Version) -> bool {
        let p = &self.ver;
        let floor = p.floor();
        let lo = |v: &Version| v >= &floor;
        match self.op.as_str() {
            "" | "=" => lo(v) && lt_ceil(v, p),
            "!=" => !(lo(v) && lt_ceil(v, p)),
            ">" => match p.ceil() {
                None => false,
                Some(c) if p.is_exact() => v > &c,
                Some(c) => v >= &c,
            },
            ">=" | "=>" => lo(v),
            "<" => v < &floor,
            "<=" | "=<" => lt_ceil(v, p),
            "~" | "~>" => {
                let upper = match (p.major, p.minor) {
                    (Some(m), Some(n)) => Version::new(m, n + 1, 0),
                    (Some(m), None) => Version::new(m + 1, 0, 0),
                    _ => return true,
                };
                lo(v) && v < &upper
            }
            "^" => {
                let upper = match (p.major, p.minor, p.patch) {
                    (Some(0), Some(0), Some(n)) if p.is_exact() => Version::new(0, 0, n + 1),
                    (Some(0), Some(n), _) if n > 0 || p.patch.is_none() => {
                        Version::new(0, n + 1, 0)
                    }
                    (Some(0), None, _) => Version::new(1, 0, 0),
                    (Some(m), _, _) => Version::new(m + 1, 0, 0),
                    _ => return true,
                };
                lo(v) && v < &upper
            }
            _ => false,
        }
    }
}

/// Go `semver.Constraints`: OR of AND-groups.
#[derive(Debug, Clone)]
pub struct Constraints {
    groups: Vec<Vec<Comparator>>,
}

/// Go `semver.NewConstraint`.
pub fn parse_constraint(s: &str) -> Option<Constraints> {
    let mut groups = Vec::new();
    for group in s.split("||") {
        let group = group.trim();
        if let Some(h) = HYPHEN_RE.captures(group) {
            groups.push(vec![
                Comparator {
                    op: ">=".into(),
                    ver: parse_partial(&h[1])?,
                },
                Comparator {
                    op: "<=".into(),
                    ver: parse_partial(&h[2])?,
                },
            ]);
            continue;
        }
        let mut comps = Vec::new();
        let mut last = 0;
        for m in SPLIT_RE.find_iter(group) {
            if !group[last..m.start()]
                .chars()
                .all(|c| c.is_whitespace() || c == ',')
            {
                return None;
            }
            let c = COMPARATOR_RE.captures(m.as_str())?;
            comps.push(Comparator {
                op: c.get(1).map_or("", |m| m.as_str()).to_string(),
                ver: parse_partial(&c[2])?,
            });
            last = m.end();
        }
        if comps.is_empty() || !group[last..].chars().all(|c| c.is_whitespace() || c == ',') {
            return None;
        }
        groups.push(comps);
    }
    Some(Constraints { groups })
}

impl Constraints {
    pub fn check(&self, v: &Version) -> bool {
        self.groups.iter().any(|g| {
            // Pre-releases only match a group naming a pre-release.
            if !v.pre.is_empty() && !g.iter().any(|c| !c.ver.pre.is_empty()) {
                return false;
            }
            g.iter().all(|c| c.check(v))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sat(v: &str, c: &str) -> bool {
        parse_constraint(c)
            .unwrap()
            .check(&parse_version(v).unwrap())
    }

    #[test]
    fn ranges() {
        assert!(sat("1.2.5", "~1.2.3"));
        assert!(!sat("1.3.0", "~1.2.3"));
        assert!(sat("0.2.9", "^0.2.3"));
        assert!(!sat("0.3.0", "^0.2.3"));
        assert!(sat("1.4.0", "1.2 - 1.4.5"));
        assert!(sat("1.2.9", "1.2.x"));
        assert!(!sat("1.3.0", "1.2.x"));
        assert!(sat("2.0.0", "< 1.0.0 || >= 2.0.0"));
        assert!(sat("1.5.0", ">= 1.0.0, < 2.0.0"));
        assert!(sat("1.5.0", ">= 1.0.0 < 2.0.0"));
        assert!(!sat("1.5.0", "!= 1.5.0"));
        assert!(sat("1.0.0-rc2", ">= 1.0.0-rc1"));
        assert!(sat("1.9.9", "<= 1.x"));
    }

    #[test]
    fn invalid() {
        assert!(parse_version("not-a-version").is_none());
        assert!(parse_version("").is_none());
        assert!(parse_constraint("not-a-constraint (").is_none());
        assert!(parse_constraint("").is_none());
    }
}
