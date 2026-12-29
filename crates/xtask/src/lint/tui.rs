//! Ports of `lint/tui_view_purity.go` and `lint/tui_key_bindings.go` for
//! the Rust TUIs (`crates/tui`, `crates/leantui`). Unlike bubbletea's
//! value receivers, the Rust `view(&mut self)` can mutate, so the purity
//! contract needs the cop here too.

use syn::visit::Visit;

use super::{line_of, under_dir, Cop, Pass, Severity};

fn in_tui(path: &str) -> bool {
    under_dir(path, "crates/tui") || under_dir(path, "crates/leantui")
}

fn self_field(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Field(f) => match (&*f.base, &f.member) {
            (syn::Expr::Path(p), syn::Member::Named(n)) if p.path.is_ident("self") => {
                Some(n.to_string())
            }
            _ => None,
        },
        _ => None,
    }
}

/// Go `isSliceCachePattern`: resetting a click-zone cache (`Vec::new()`,
/// `vec![]`, `Default::default()`) is allowed.
fn is_cache_reset(rhs: &syn::Expr) -> bool {
    match rhs {
        syn::Expr::Macro(m) => m.mac.path.is_ident("vec") && m.mac.tokens.is_empty(),
        syn::Expr::Call(c) if c.args.is_empty() => match &*c.func {
            syn::Expr::Path(p) => {
                let s: Vec<String> = p
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                s.ends_with(&["Vec".into(), "new".into()])
                    || s.ends_with(&["Default".into(), "default".into()])
            }
            _ => false,
        },
        _ => false,
    }
}

pub struct TuiViewPurity;

impl Cop for TuiViewPurity {
    fn name(&self) -> &'static str {
        "Lint/TUIViewPurity"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self, path: &str) -> bool {
        in_tui(path)
    }
    fn run(&self, p: &mut Pass<'_>) {
        struct Fns(Vec<(usize, String)>);
        struct Body<'a>(&'a mut Vec<(usize, String)>);
        impl<'ast> Visit<'ast> for Body<'_> {
            fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
                if let Some(f) = self_field(&a.left) {
                    if !is_cache_reset(&a.right) {
                        self.0.push((line_of(a.eq_token.span), f));
                    }
                }
                syn::visit::visit_expr_assign(self, a);
            }
        }
        impl<'ast> Visit<'ast> for Fns {
            fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
                let sig = &f.sig;
                let mut_self = matches!(sig.inputs.first(), Some(syn::FnArg::Receiver(r)) if r.mutability.is_some());
                let returns_string = matches!(&sig.output, syn::ReturnType::Type(_, t) if matches!(&**t, syn::Type::Path(p) if p.path.is_ident("String")));
                if sig.ident == "view" && mut_self && sig.inputs.len() == 1 && returns_string {
                    Body(&mut self.0).visit_block(&f.block);
                }
            }
        }
        let mut v = Fns(Vec::new());
        v.visit_file(p.file);
        for (line, field) in v.0 {
            p.report(line, format!("view() must not mutate self.{field}; move the side effect to update or compute it in a local variable"));
        }
    }
}

/// Go `tuiNamedKeys`.
const NAMED_KEYS: &[&str] = &[
    "backspace",
    "begin",
    "capslock",
    "comma",
    "delete",
    "div",
    "down",
    "end",
    "enter",
    "equal",
    "esc",
    "find",
    "home",
    "insert",
    "left",
    "menu",
    "minus",
    "mul",
    "mute",
    "numlock",
    "pause",
    "period",
    "pgdown",
    "pgup",
    "plus",
    "printscreen",
    "right",
    "scrolllock",
    "select",
    "sep",
    "space",
    "tab",
    "up",
];

/// Go `isNamedKey`: a named key or any modifier combination.
pub fn is_named_key(key: &str) -> bool {
    let parts: Vec<&str> = key.split('+').collect();
    parts.len() > 1 || NAMED_KEYS.contains(parts.last().unwrap_or(&""))
}

/// `x.to_string()` / `x.string()`, optionally `.as_str()`-ed.
fn is_string_call(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::MethodCall(m) if m.args.is_empty() && m.method == "as_str" => {
            is_string_call(&m.receiver)
        }
        syn::Expr::MethodCall(m) => {
            m.args.is_empty() && (m.method == "to_string" || m.method == "string")
        }
        syn::Expr::Reference(r) => is_string_call(&r.expr),
        _ => false,
    }
}

fn lit(e: &syn::Expr) -> Option<&syn::LitStr> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s),
        _ => None,
    }
}

pub struct TuiKeyBindings;

impl Cop for TuiKeyBindings {
    fn name(&self) -> &'static str {
        "Lint/TUIKeyBindings"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self, path: &str) -> bool {
        in_tui(path)
    }
    fn run(&self, p: &mut Pass<'_>) {
        struct V(Vec<(usize, String)>);
        impl V {
            fn check(&mut self, l: &syn::LitStr) {
                if is_named_key(&l.value()) {
                    self.0.push((line_of(l.span()), l.value()));
                }
            }
            fn check_pat(&mut self, pat: &syn::Pat) {
                match pat {
                    syn::Pat::Lit(syn::PatLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }) => self.check(s),
                    syn::Pat::Or(o) => o.cases.iter().for_each(|c| self.check_pat(c)),
                    _ => {}
                }
            }
        }
        impl<'ast> Visit<'ast> for V {
            fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
                if matches!(b.op, syn::BinOp::Eq(_) | syn::BinOp::Ne(_)) {
                    if is_string_call(&b.left) {
                        if let Some(l) = lit(&b.right) {
                            self.check(l);
                        }
                    }
                    if is_string_call(&b.right) {
                        if let Some(l) = lit(&b.left) {
                            self.check(l);
                        }
                    }
                }
                syn::visit::visit_expr_binary(self, b);
            }
            fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
                if is_string_call(&m.expr) {
                    for arm in &m.arms {
                        self.check_pat(&arm.pat);
                    }
                }
                syn::visit::visit_expr_match(self, m);
            }
        }
        let mut v = V(Vec::new());
        v.visit_file(p.file);
        for (line, key) in v.0 {
            p.report(line, format!("match named key {key:?} with key::matches and a key binding instead of the key's string form"));
        }
    }
}
