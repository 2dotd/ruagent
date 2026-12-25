//! Go `path.Match`: `*` and `?` never match `/`; `[...]` classes with `^`/`!`
//! negation and ranges; `\` escapes. A malformed pattern is an error.

#[derive(Debug, PartialEq, Eq)]
pub struct BadPattern;

pub fn path_match(pattern: &str, name: &str) -> Result<bool, BadPattern> {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    validate(&p)?;
    Ok(m(&p, &n))
}

fn validate(p: &[char]) -> Result<(), BadPattern> {
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            '\\' => {
                if i + 1 >= p.len() {
                    return Err(BadPattern);
                }
                i += 2;
            }
            '[' => {
                let (_, next) = class(p, i, None).ok_or(BadPattern)?;
                i = next;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Parses the class at `p[i]=='['`; with `c` reports whether it matches.
fn class(p: &[char], i: usize, c: Option<char>) -> Option<(bool, usize)> {
    let mut j = i + 1;
    let negate = j < p.len() && (p[j] == '^' || p[j] == '!');
    if negate {
        j += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        if j >= p.len() {
            return None;
        }
        if p[j] == ']' && !first {
            j += 1;
            break;
        }
        first = false;
        let mut lo = p[j];
        if lo == '\\' {
            j += 1;
            lo = *p.get(j)?;
        }
        j += 1;
        let mut hi = lo;
        if j + 1 < p.len() && p[j] == '-' && p[j + 1] != ']' {
            j += 1;
            hi = p[j];
            if hi == '\\' {
                j += 1;
                hi = *p.get(j)?;
            }
            j += 1;
        }
        if let Some(c) = c {
            if lo <= c && c <= hi {
                matched = true;
            }
        }
    }
    Some((matched != negate, j))
}

fn m(p: &[char], n: &[char]) -> bool {
    if p.is_empty() {
        return n.is_empty();
    }
    match p[0] {
        '*' => {
            let rest = &p[1..];
            for k in 0..=n.len() {
                if m(rest, &n[k..]) {
                    return true;
                }
                if k < n.len() && n[k] == '/' {
                    return false;
                }
            }
            false
        }
        '?' => !n.is_empty() && n[0] != '/' && m(&p[1..], &n[1..]),
        '[' => {
            if n.is_empty() || n[0] == '/' {
                return false;
            }
            match class(p, 0, Some(n[0])) {
                Some((true, next)) => m(&p[next..], &n[1..]),
                _ => false,
            }
        }
        '\\' => p.len() > 1 && !n.is_empty() && p[1] == n[0] && m(&p[2..], &n[1..]),
        c => !n.is_empty() && n[0] == c && m(&p[1..], &n[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_path_match_rows() {
        let rows = [
            ("abc", "abc", true),
            ("*", "abc", true),
            ("*c", "abc", true),
            ("a*", "a", true),
            ("a*/b", "abc/b", true),
            ("a*/b", "a/c/b", false),
            ("a?c", "abc", true),
            ("a[b-d]c", "acc", true),
            ("a[^b]c", "abc", false),
            ("a[!b]c", "axc", true),
            ("*.go", "dir/x.go", false),
            ("*.go", "x.go", true),
            ("a\\*b", "a*b", true),
            ("ünï*", "ünïcode", true),
        ];
        for (p, n, want) in rows {
            assert_eq!(path_match(p, n), Ok(want), "{p} {n}");
        }
        assert_eq!(path_match("[", "a"), Err(BadPattern));
        assert_eq!(path_match("a\\", "a"), Err(BadPattern));
    }
}
