//! Port of `lint/otel_tracer_name.go`: an OpenTelemetry tracer name is the
//! instrumentation scope, so `global::tracer(..)` takes `APP_NAME` (the
//! shared application tracer) or a package-scoped name.
//!
//! Deviation: Go requires the current package's import path. ruagent keeps
//! docker-agent's Go scope names for trace compatibility, so a scoped name is
//! a `github.com/docker/docker-agent/pkg/...` path held in a named const;
//! inline literals and `"cagent"` are flagged.

use std::collections::BTreeMap;

use syn::visit::Visit;

use super::{line_of, path_tail, Cop, Pass};

pub const SCOPE_PREFIX: &str = "github.com/docker/docker-agent/pkg/";

pub struct OtelTracerName;

fn file_consts(file: &syn::File) -> BTreeMap<String, String> {
    struct V(BTreeMap<String, String>);
    impl<'ast> Visit<'ast> for V {
        fn visit_item_const(&mut self, c: &'ast syn::ItemConst) {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &*c.expr
            {
                self.0.insert(c.ident.to_string(), s.value());
            }
        }
    }
    let mut v = V(BTreeMap::new());
    v.visit_file(file);
    v.0
}

impl Cop for OtelTracerName {
    fn name(&self) -> &'static str {
        "Lint/OTelTracerName"
    }
    fn run(&self, p: &mut Pass<'_>) {
        if !p.src.contains("tracer") {
            return;
        }
        let consts = file_consts(p.file);
        struct V<'a> {
            consts: &'a BTreeMap<String, String>,
            out: Vec<(usize, String)>,
        }
        impl<'ast> Visit<'ast> for V<'_> {
            fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
                if let syn::Expr::Path(f) = &*c.func {
                    if path_tail(&f.path, 2) == ["global", "tracer"] {
                        if let Some(arg) = c.args.first() {
                            let line = line_of(f.path.segments[0].ident.span());
                            match arg {
                                syn::Expr::Lit(syn::ExprLit {
                                    lit: syn::Lit::Str(s),
                                    ..
                                }) => {
                                    let msg = if s.value() == "cagent" {
                                        r#"use global::tracer(APP_NAME) instead of global::tracer("cagent") for the shared application tracer"#.to_string()
                                    } else {
                                        format!("tracer name {:?} must be APP_NAME or a named const holding a {SCOPE_PREFIX}... scope", s.value())
                                    };
                                    self.out.push((line, msg));
                                }
                                syn::Expr::Path(p) => {
                                    let name = p
                                        .path
                                        .segments
                                        .last()
                                        .map(|s| s.ident.to_string())
                                        .unwrap_or_default();
                                    let ok = name == "APP_NAME"
                                        || scoped_or_foreign(self.consts.get(&name));
                                    if !ok {
                                        self.out.push((line, format!("tracer name {name} must be APP_NAME or a {SCOPE_PREFIX}... scope")));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                syn::visit::visit_expr_call(self, c);
            }
        }
        let mut v = V {
            consts: &consts,
            out: Vec::new(),
        };
        v.visit_file(p.file);
        for (line, msg) in v.out {
            p.report(line, msg);
        }
    }
}

/// A const defined in another file is trusted here; a local one must hold
/// a scoped path.
fn scoped_or_foreign(value: Option<&String>) -> bool {
    !matches!(value, Some(v) if !v.starts_with(SCOPE_PREFIX))
}
