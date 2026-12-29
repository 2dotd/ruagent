//! Port of `lint/silent_limited_read.go`: a `Read::take(n)` read (Go
//! `io.LimitReader`) stops silently at `n`, so its buffer must not be written
//! to a file as complete data without an overflow check.
//!
//! Deviation: Go walks the control-flow graph; this is per function and
//! syntactic: a `.take(..).read_to_end(&mut b)` / `read_to_string` into a
//! local `b`, a later `fs::write(_, b)`, and no `b.len()` comparison in the
//! function. Reading `limit + 1` (the overflow probe) is never flagged.

use std::collections::BTreeSet;

use syn::visit::Visit;

use super::{line_of, path_tail, Cop, Pass};

pub struct SilentLimitedRead;

fn is_plus_one(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Binary(b) => {
            matches!(b.op, syn::BinOp::Add(_))
                && matches!(&*b.right, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(i), .. }) if i.base10_digits() == "1")
        }
        syn::Expr::Paren(p) => is_plus_one(&p.expr),
        syn::Expr::Cast(c) => is_plus_one(&c.expr),
        _ => false,
    }
}

fn ident_of(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Path(p) => p.path.get_ident().map(|i| i.to_string()),
        syn::Expr::Reference(r) => ident_of(&r.expr),
        _ => None,
    }
}

#[derive(Default)]
struct Body {
    limited: BTreeSet<String>,
    checked: BTreeSet<String>,
    writes: Vec<(String, usize)>,
}

impl<'ast> Visit<'ast> for Body {
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if (m.method == "read_to_end" || m.method == "read_to_string") && m.args.len() == 1 {
            if let syn::Expr::MethodCall(t) = &*m.receiver {
                if t.method == "take" && t.args.len() == 1 && !is_plus_one(&t.args[0]) {
                    if let Some(b) = ident_of(&m.args[0]) {
                        self.limited.insert(b);
                    }
                }
            }
        }
        if m.method == "len" {
            if let Some(b) = ident_of(&m.receiver) {
                self.checked.insert(b);
            }
        }
        syn::visit::visit_expr_method_call(self, m);
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let syn::Expr::Path(f) = &*c.func {
            if path_tail(&f.path, 2) == ["fs", "write"] && c.args.len() == 2 {
                if let Some(b) = ident_of(&c.args[1]) {
                    self.writes
                        .push((b, line_of(f.path.segments[0].ident.span())));
                }
            }
        }
        syn::visit::visit_expr_call(self, c);
    }
}

impl Cop for SilentLimitedRead {
    fn name(&self) -> &'static str {
        "Lint/SilentLimitedRead"
    }
    fn run(&self, p: &mut Pass<'_>) {
        if !p.src.contains(".take(") {
            return;
        }
        struct Fns<'a>(Vec<&'a syn::Block>);
        impl<'ast> Visit<'ast> for Fns<'ast> {
            fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
                self.0.push(&f.block);
                syn::visit::visit_item_fn(self, f);
            }
            fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
                self.0.push(&f.block);
                syn::visit::visit_impl_item_fn(self, f);
            }
        }
        let mut fns = Fns(Vec::new());
        fns.visit_file(p.file);
        for block in fns.0 {
            let mut b = Body::default();
            b.visit_block(block);
            for (buf, line) in &b.writes {
                if b.limited.contains(buf) && !b.checked.contains(buf) {
                    p.report(*line, "limited read may silently truncate complete data; read limit + 1 and check for overflow before writing the file");
                }
            }
        }
    }
}
