//! Port of `lint/config_versions_registered.go` (+ the registry half of
//! `config_version_boundary.go`). Go walks `pkg/config/vN/` dirs; the Rust
//! port keeps the frozen versions as tables in `crates/config/src/legacy`
//! (`parsers!` / `upgraders!` macros bounded by `const LAST`), so the cop
//! checks that both tables list every version `0..=LAST` with matching
//! function names, and that `versions()` always registers `latest`.

use std::collections::BTreeSet;

use regex::Regex;
use syn::visit::Visit;

use super::{line_of, Cop, Pass};

pub const LEGACY: &str = "crates/config/src/legacy/mod.rs";
pub const VERSIONS: &str = "crates/config/src/versions.rs";

pub struct ConfigVersionsRegistered;

/// Go `ReportMissing`: one offense listing every missing name, none when empty.
fn report_missing(p: &mut Pass<'_>, line: usize, what: &str, missing: &[String]) {
    if !missing.is_empty() {
        p.report(
            line,
            format!(
                "{what} is missing Register call(s) for: {}",
                missing.join(", ")
            ),
        );
    }
}

fn last_version(file: &syn::File) -> Option<(u32, usize)> {
    file.items.iter().find_map(|i| match i {
        syn::Item::Const(c) if c.ident == "LAST" => match &*c.expr {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(n),
                ..
            }) => n.base10_parse().ok().map(|v| (v, line_of(c.ident.span()))),
            _ => None,
        },
        _ => None,
    })
}

/// `N => <prefix>_vN` entries of the `name!` macro whose number and
/// function suffix agree.
fn macro_versions(file: &syn::File, name: &str, prefix: &str) -> Option<(BTreeSet<u32>, usize)> {
    let re = Regex::new(&format!(r"(\d+)\s*=>\s*{prefix}_v(\d+)")).unwrap();
    file.items.iter().find_map(|i| match i {
        syn::Item::Macro(m) if m.mac.path.is_ident(name) => {
            let toks = m.mac.tokens.to_string();
            let got = re
                .captures_iter(&toks)
                .filter(|c| c[1] == c[2])
                .filter_map(|c| c[1].parse().ok())
                .collect();
            Some((got, line_of(m.mac.path.segments[0].ident.span())))
        }
        _ => None,
    })
}

impl Cop for ConfigVersionsRegistered {
    fn name(&self) -> &'static str {
        "Lint/ConfigVersionsRegistered"
    }
    fn scope(&self, path: &str) -> bool {
        path == LEGACY || path == VERSIONS
    }
    fn run(&self, p: &mut Pass<'_>) {
        if p.path == VERSIONS {
            struct Calls(bool);
            impl<'ast> Visit<'ast> for Calls {
                fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
                    if let syn::Expr::Path(f) = &*c.func {
                        let segs: Vec<String> = f
                            .path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .collect();
                        if segs.ends_with(&["latest".into(), "register".into()]) {
                            self.0 = true;
                        }
                    }
                    syn::visit::visit_expr_call(self, c);
                }
            }
            let anchor = p.file.items.iter().find_map(|i| match i {
                syn::Item::Fn(f) if f.sig.ident == "versions" => Some(f),
                _ => None,
            });
            let mut calls = Calls(false);
            let line = match anchor {
                Some(f) => {
                    calls.visit_item_fn(f);
                    line_of(f.sig.ident.span())
                }
                None => 1,
            };
            if !calls.0 {
                report_missing(p, line, "config registry", &["latest".into()]);
            }
            return;
        }
        let Some((last, last_line)) = last_version(p.file) else {
            return;
        };
        let want: BTreeSet<u32> = (0..=last).collect();
        for (mac, prefix) in [("parsers", "parse"), ("upgraders", "upgrade")] {
            let (got, line) =
                macro_versions(p.file, mac, prefix).unwrap_or((BTreeSet::new(), last_line));
            let missing: Vec<String> = want.difference(&got).map(|v| format!("v{v}")).collect();
            report_missing(p, line, &format!("config {mac} table"), &missing);
        }
    }
}
