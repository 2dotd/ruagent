//! Port of `pkg/tools/catalog.go` (the `Catalog` trait is in `capabilities`).

use ruagent_core::tools::Tool;

/// Go `WithoutSearchOnly`: drops search-only tools for providers without
/// native tool search; listed catalog tools stay.
pub fn without_search_only(tools: Vec<Tool>) -> Vec<Tool> {
    if !tools.iter().any(|t| t.search_only) {
        return tools;
    }
    tools.into_iter().filter(|t| !t.search_only).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str) -> Tool {
        Tool {
            name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn without_search_only_cases() {
        let regular = vec![t("read"), t("write")];
        assert_eq!(without_search_only(regular.clone()), regular);
        assert!(without_search_only(vec![]).is_empty());
        let mixed = vec![
            t("read"),
            Tool {
                name: "search".into(),
                in_catalog: true,
                search_only: true,
                ..Default::default()
            },
            t("write"),
        ];
        let filtered = without_search_only(mixed.clone());
        assert_eq!(filtered, regular);
        assert_eq!(mixed.len(), 3, "input must not be mutated");
        let listed = vec![
            t("read"),
            Tool {
                name: "activated".into(),
                in_catalog: true,
                ..Default::default()
            },
        ];
        let out = without_search_only(listed.clone());
        assert_eq!(out.len(), 2);
        assert!(out[1].in_catalog);
    }
}
