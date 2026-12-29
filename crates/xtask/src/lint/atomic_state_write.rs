//! Port of `lint/atomic_state_write.go`: serialised state is persisted with
//! `ruagent_support::atomicfile`, not `fs::write`, so a crash never leaves a
//! truncated file. Flags `fs::write` (std or tokio) whose data comes from
//! `serde_json::to_{vec,string}[_pretty]` / `serde_yaml::to_string` in the
//! same function, directly or through a `let` binding. Literal writes are
//! not flagged.

use std::collections::BTreeSet;

use syn::visit::Visit;

use super::{line_of, path_tail, under_dir, Cop, Pass, Severity};

pub struct AtomicStateWrite;

fn is_marshal_path(path: &syn::Path) -> bool {
    let t = path_tail(path, 2);
    t.len() == 2
        && matches!(
            (t[0].as_str(), t[1].as_str()),
            (
                "serde_json",
                "to_vec" | "to_vec_pretty" | "to_string" | "to_string_pretty"
            ) | ("serde_yaml" | "yaml", "to_string")
        )
}

/// `e` is (or wraps, via `?`/`.unwrap()`/`&`/`.as_bytes()`/`.into_bytes()`)
/// a marshal call.
fn contains_marshal(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Call(c) => matches!(&*c.func, syn::Expr::Path(p) if is_marshal_path(&p.path)),
        syn::Expr::Try(t) => contains_marshal(&t.expr),
        syn::Expr::Reference(r) => contains_marshal(&r.expr),
        syn::Expr::Paren(p) => contains_marshal(&p.expr),
        syn::Expr::MethodCall(m) => contains_marshal(&m.receiver),
        _ => false,
    }
}

/// The ident `e` names, through the same wrappers.
fn ident_of(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Path(p) => p.path.get_ident().map(|i| i.to_string()),
        syn::Expr::Reference(r) => ident_of(&r.expr),
        syn::Expr::Paren(p) => ident_of(&p.expr),
        syn::Expr::MethodCall(m) => ident_of(&m.receiver),
        _ => None,
    }
}

struct FnBody<'a> {
    marshalled: BTreeSet<String>,
    writes: Vec<(&'a syn::Expr, usize)>,
}

impl<'ast> Visit<'ast> for FnBody<'ast> {
    fn visit_local(&mut self, l: &'ast syn::Local) {
        if let (syn::Pat::Ident(id), Some(init)) = (&l.pat, &l.init) {
            if contains_marshal(&init.expr) {
                self.marshalled.insert(id.ident.to_string());
            }
        }
        syn::visit::visit_local(self, l);
    }
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let syn::Expr::Path(f) = &*c.func {
            let t = path_tail(&f.path, 2);
            if t.len() == 2 && t[0] == "fs" && t[1] == "write" && c.args.len() == 2 {
                self.writes
                    .push((&c.args[1], line_of(f.path.segments[0].ident.span())));
            }
        }
        syn::visit::visit_expr_call(self, c);
    }
    // Nested fns are visited on their own.
    fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}
}

fn check_block(p: &mut Pass<'_>, block: &syn::Block) {
    let mut b = FnBody {
        marshalled: BTreeSet::new(),
        writes: Vec::new(),
    };
    b.visit_block(block);
    for (data, line) in b.writes {
        let hit =
            contains_marshal(data) || ident_of(data).is_some_and(|i| b.marshalled.contains(&i));
        if hit {
            p.report(line, "use atomicfile::write to persist marshalled state atomically; fs::write risks corrupt data on crash");
        }
    }
}

impl Cop for AtomicStateWrite {
    fn name(&self) -> &'static str {
        "Lint/AtomicStateWrite"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self, path: &str) -> bool {
        !under_dir(path, "crates/support/src/atomicfile")
            && path != "crates/support/src/atomicfile.rs"
    }
    fn run(&self, p: &mut Pass<'_>) {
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
            fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
                if let Some(b) = &f.default {
                    self.0.push(b);
                }
                syn::visit::visit_trait_item_fn(self, f);
            }
        }
        let mut fns = Fns(Vec::new());
        fns.visit_file(p.file);
        for block in fns.0 {
            check_block(p, block);
        }
    }
}
