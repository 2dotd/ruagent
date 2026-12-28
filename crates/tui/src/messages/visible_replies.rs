//! Port of `docker-agent/pkg/tui/messages/visible_replies.go`.

/// Controls how many regular assistant replies remain visible in the transcript (`VisibleReplies`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VisibleReplies {
    Latest,
    #[default]
    Three,
    Five,
    All,
}

impl VisibleReplies {
    pub fn as_str(self) -> &'static str {
        match self {
            VisibleReplies::Latest => "latest",
            VisibleReplies::Three => "3",
            VisibleReplies::Five => "5",
            VisibleReplies::All => "all",
        }
    }

    /// Normalizes configured values, defaulting to the latest three replies (`ParseVisibleReplies`).
    pub fn parse(raw: &str) -> Self {
        match raw {
            "latest" => VisibleReplies::Latest,
            "3" => VisibleReplies::Three,
            "5" => VisibleReplies::Five,
            "all" => VisibleReplies::All,
            _ => VisibleReplies::Three,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestParseVisibleReplies
    #[test]
    fn parse_visible_replies() {
        for (value, want) in [
            ("latest", VisibleReplies::Latest),
            ("3", VisibleReplies::Three),
            ("5", VisibleReplies::Five),
            ("all", VisibleReplies::All),
            ("", VisibleReplies::Three),
            ("invalid", VisibleReplies::Three),
        ] {
            assert_eq!(VisibleReplies::parse(value), want, "{value:?}");
        }
    }
}
