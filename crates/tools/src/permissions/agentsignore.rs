//! Port of `pkg/permissions/agentsignore.go`: `.agentsignore` → deny rules on path tools.

use std::path::Path;

use super::Checker;
use crate::support::fsx;

const PATH_TOOL_ARGS: [(&str, &str); 8] = [
    ("read_file", "path"),
    ("write_file", "path"),
    ("edit_file", "path"),
    ("create_directory", "path"),
    ("remove_directory", "path"),
    ("list_directory", "path"),
    ("directory_tree", "path"),
    ("search_files_content", "path"),
];

pub fn from_agents_ignore(start_dir: &Path) -> Option<Checker> {
    let path = fsx::find_agents_ignore(start_dir)?;
    let patterns = fsx::read_agents_ignore_globs(&path).ok()?;
    from_agents_ignore_patterns(&patterns)
}

pub fn from_agents_ignore_patterns(patterns: &[String]) -> Option<Checker> {
    let mut deny = Vec::new();
    for p in patterns {
        for glob in permission_globs_for(p) {
            for (tool, arg) in PATH_TOOL_ARGS {
                deny.push(format!("{tool}:{arg}={glob}"));
            }
        }
    }
    (!deny.is_empty()).then(|| Checker::from_rules(vec![], vec![], deny))
}

pub(crate) fn permission_globs_for(pattern: &str) -> Vec<String> {
    let p = pattern.trim();
    if p.is_empty() || p.starts_with('#') || p.starts_with('!') {
        return Vec::new();
    }
    let p = p.strip_suffix('/').unwrap_or(p);
    let p = p.strip_prefix('/').unwrap_or(p);
    if p.is_empty() {
        return Vec::new();
    }
    let base = p.replace('\\', "/");
    let mut globs = vec![base.clone(), format!("{base}/*")];
    if !base.contains('/') {
        globs.push(format!("*/{base}"));
        globs.push(format!("*/{base}/*"));
    }
    globs
}
