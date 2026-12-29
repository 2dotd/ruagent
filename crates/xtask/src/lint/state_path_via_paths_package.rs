//! Port of `lint/state_path_via_paths_package.go`: production code outside
//! `crates/support/src/paths` must not hard-code `".cagent"`; state dirs come
//! from `ruagent_support::paths` so embedders can relocate them.

use syn::visit::Visit;

use super::{line_of, under_dir, Cop, Pass};

pub struct StatePathViaPathsPackage;

impl Cop for StatePathViaPathsPackage {
    fn name(&self) -> &'static str {
        "Lint/StatePathViaPathsPackage"
    }
    fn scope(&self, path: &str) -> bool {
        !(under_dir(path, "crates/support/src/paths") || path == "crates/support/src/paths.rs")
    }
    fn run(&self, p: &mut Pass<'_>) {
        struct V(Vec<usize>);
        impl<'ast> Visit<'ast> for V {
            fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
                if l.value() == ".cagent" {
                    self.0.push(line_of(l.span()));
                }
            }
        }
        let mut v = V(Vec::new());
        v.visit_file(p.file);
        for line in v.0 {
            p.report(line, r#"use ruagent_support::paths (data/cache/config dir) instead of hard-coding ".cagent""#);
        }
    }
}
