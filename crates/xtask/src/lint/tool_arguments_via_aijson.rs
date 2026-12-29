//! Port of `lint/tool_arguments_via_aijson.go`: tool-call arguments are
//! decoded with `ruagent_tools::handler::unmarshal_tool_arguments` (the
//! shared aijson repair path), never with a raw `serde_json::from_*` on
//! `<call>.function.arguments`.

use syn::visit::Visit;

use super::{line_of, path_tail, under_dir, Cop, Pass};

pub struct ToolArgumentsViaAijson;

/// `x.function.arguments` anywhere inside `e` (through `&`, `.as_bytes()`, …).
fn mentions_function_arguments(e: &syn::Expr) -> bool {
    struct F(bool);
    impl<'ast> Visit<'ast> for F {
        fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
            if let (syn::Member::Named(m), syn::Expr::Field(inner)) = (&f.member, &*f.base) {
                if m == "arguments"
                    && matches!(&inner.member, syn::Member::Named(n) if n == "function")
                {
                    self.0 = true;
                }
            }
            syn::visit::visit_expr_field(self, f);
        }
    }
    let mut f = F(false);
    f.visit_expr(e);
    f.0
}

impl Cop for ToolArgumentsViaAijson {
    fn name(&self) -> &'static str {
        "Lint/ToolArgumentsViaAIJSON"
    }
    fn scope(&self, path: &str) -> bool {
        // Same exemptions as Go (model adapters re-encode provider wire
        // formats; the TUI only pretty-prints) plus the decoder itself.
        !(under_dir(path, "crates/model")
            || under_dir(path, "crates/tui")
            || under_dir(path, "crates/examples/src/renderer.rs")
            || under_dir(path, "crates/tools/src/aijson")
            || path == "crates/tools/src/aijson.rs")
    }
    fn run(&self, p: &mut Pass<'_>) {
        struct V(Vec<usize>);
        impl<'ast> Visit<'ast> for V {
            fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
                if let syn::Expr::Path(f) = &*c.func {
                    let t = path_tail(&f.path, 2);
                    let decoder = t.len() == 2
                        && (t[0] == "serde_json" || t[0] == "json")
                        && matches!(t[1].as_str(), "from_str" | "from_slice" | "from_reader");
                    if decoder && c.args.first().is_some_and(mentions_function_arguments) {
                        self.0.push(line_of(f.path.segments[0].ident.span()));
                    }
                }
                syn::visit::visit_expr_call(self, c);
            }
        }
        let mut v = V(Vec::new());
        v.visit_file(p.file);
        for line in v.0 {
            p.report(line, "decode tool-call arguments with tools.UnmarshalToolArguments (ruagent_tools::handler::unmarshal_tool_arguments), not serde_json");
        }
    }
}
