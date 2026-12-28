//! Port of `docker-agent/pkg/tui/internal/termfeatures/keyboard.go`.

/// Returns true for terminals that can distinguish `Shift+Enter` from `Enter`
/// even when they do not report Kitty keyboard flags (`SupportsModifiedEnter`).
pub fn supports_modified_enter<F>(getenv: Option<F>) -> bool
where
    F: Fn(&str) -> String,
{
    let Some(getenv) = getenv else {
        return false;
    };

    let term_program = getenv("TERM_PROGRAM").to_lowercase();
    let term = getenv("TERM").to_lowercase();

    term_program == "wezterm"
        || !getenv("WEZTERM_PANE").is_empty()
        || !getenv("WEZTERM_UNIX_SOCKET").is_empty()
        || term.contains("wezterm")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    // TestSupportsModifiedEnter
    #[test]
    fn test_supports_modified_enter() {
        type Case<'a> = (&'a str, Option<&'a [(&'a str, &'a str)]>, bool);
        let cases: [Case<'_>; 6] = [
            ("wezterm term program", Some(&[("TERM_PROGRAM", "WezTerm")]), true),
            ("wezterm pane", Some(&[("WEZTERM_PANE", "1")]), true),
            (
                "wezterm socket",
                Some(&[("WEZTERM_UNIX_SOCKET", "/tmp/wezterm.sock")]),
                true,
            ),
            ("wezterm term", Some(&[("TERM", "wezterm")]), true),
            (
                "other terminal",
                Some(&[("TERM_PROGRAM", "Apple_Terminal"), ("TERM", "xterm-256color")]),
                false,
            ),
            ("nil getenv", None, false),
        ];

        for (name, env, want) in cases {
            let got = match env {
                Some(pairs) => {
                    let map: HashMap<&str, &str> = pairs.iter().copied().collect();
                    supports_modified_enter(Some(move |k: &str| {
                        map.get(k).copied().unwrap_or("").to_string()
                    }))
                }
                None => supports_modified_enter::<fn(&str) -> String>(None),
            };
            assert_eq!(got, want, "{name}");
        }
    }
}
