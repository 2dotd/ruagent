//! Port of `lint/tui_animation_duration.go`: visual effects in the TUIs
//! (`crates/tui`, `crates/leantui`, `crates/board`) must derive their phase
//! from elapsed animation time, not from a counter stepped once per tick.
//! Timers may wake the UI; only a fixed counter step with evidence of
//! visual use is reported, plus any read of the legacy `TickMsg.frame`.
//!
//! Deviation: Go links handlers and renderers through type information
//! across the package. This port is syntactic and crate-wide: fields are
//! identified by name, locals by their declaration inside a function, and
//! a message type by its name (`animation::TickMsg`, or a crate type
//! returned from a `tea::tick`/`tea::every` callback). Rust shapes stand in
//! for the Go ones:
//!
//! | Go | Rust |
//! |---|---|
//! | `func f(tick anim.TickMsg)` | `fn f(tick: &TickMsg)` |
//! | `switch msg.(type) { case T: }`, `if t, ok := msg.(T); ok` | `if let Some(t) = msg.downcast_ref::<T>()`, `if msg.is::<T>()` |
//! | `time.NewTicker`, `case <-t.C:`, `for range t.C` | `tokio::time::interval`, `select!` arm on `t.tick()`, a loop awaiting `t.tick()` |
//! | `x++`, `x += 1`, `x = (x + 1) % n` | `x += 1`, `x = (x + 1) % n`, `x = x.wrapping_add(1)` |
//! | `frames[i]`, `strings.Repeat("·", n)` | `frames[i]`, `frames.get(i)`, `"·".repeat(n)` |

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use proc_macro2::Span;
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::Visit;

use super::{is_test_path, parse, rust_files, under_dir, Cop, Pass, Severity};

const FRAME_MSG: &str =
    "animation.TickMsg.Frame counts ticks; use ElapsedBounds and elapsed-time animation helpers";

type Pos = (usize, usize);

fn pos(span: Span) -> Pos {
    let s = span.start();
    (s.line, s.column)
}

/// Go `isTUIAnimationPackage`.
fn in_scope(path: &str) -> bool {
    if under_dir(path, "crates/tui/src/animation") {
        return false; // The runtime owns the legacy TickMsg.frame field.
    }
    ["crates/tui", "crates/leantui", "crates/board"]
        .iter()
        .any(|d| under_dir(path, d))
}

/// Go `types.Object` for the variables the cop tracks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Obj {
    Field(String),
    /// A module-level item (Go package-scope var).
    Global(String),
    Local {
        file: Arc<str>,
        func: Pos,
        name: String,
        decl: Pos,
    },
}

impl Obj {
    fn name(&self) -> &str {
        match self {
            Obj::Field(n) | Obj::Global(n) => n,
            Obj::Local { name, .. } => name,
        }
    }
}

/// Go `visualAnimationName`.
fn visual_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("frame") || n.contains("spinner") || n.contains("phase")
}

fn unparen(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::Paren(p) => e = &p.expr,
            syn::Expr::Group(g) => e = &g.expr,
            _ => return e,
        }
    }
}

/// Go `info.Types[e].Value != nil`: a literal, a SCREAMING_CASE const, or
/// an arithmetic/cast/negation of those.
fn is_const(e: &syn::Expr) -> bool {
    match unparen(e) {
        syn::Expr::Lit(l) => matches!(l.lit, syn::Lit::Int(_) | syn::Lit::Float(_)),
        syn::Expr::Path(p) => p.path.segments.last().is_some_and(|s| {
            let n = s.ident.to_string();
            n.chars().any(|c| c.is_ascii_uppercase())
                && n.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        }),
        syn::Expr::Unary(u) => matches!(u.op, syn::UnOp::Neg(_)) && is_const(&u.expr),
        syn::Expr::Cast(c) => is_const(&c.expr),
        syn::Expr::Binary(b) => is_const(&b.left) && is_const(&b.right),
        _ => false,
    }
}

fn path_segments(p: &syn::Path) -> Vec<String> {
    p.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// Go `isTicker`: `tokio::time::interval(..)` / `interval_at(..)`.
fn is_ticker_call(e: &syn::Expr) -> bool {
    let syn::Expr::Call(c) = unparen(e) else {
        return false;
    };
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs = path_segments(&p.path);
    matches!(
        segs.last().map(String::as_str),
        Some("interval" | "interval_at")
    ) && (segs.len() == 1 || segs.iter().any(|s| s == "time"))
}

/// Name of the value indexed by `x[i]` / `x.get(i)` (Go `c.variable(n.X)`).
fn base_name(e: &syn::Expr) -> Option<String> {
    match unparen(e) {
        syn::Expr::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Expr::Field(f) => match &f.member {
            syn::Member::Named(n) => Some(n.to_string()),
            syn::Member::Unnamed(_) => None,
        },
        syn::Expr::Reference(r) => base_name(&r.expr),
        _ => None,
    }
}

// ---- macros ----

struct SelectArm {
    pat: Option<syn::Pat>,
    fut: syn::Expr,
    guard: Option<syn::Expr>,
    body: syn::Expr,
}

fn parse_select(input: ParseStream) -> syn::Result<Vec<SelectArm>> {
    let mut arms = Vec::new();
    if input.peek(syn::Ident) && input.peek2(syn::Token![;]) {
        input.parse::<syn::Ident>()?; // `biased;`
        input.parse::<syn::Token![;]>()?;
    }
    while !input.is_empty() {
        if input.peek(syn::Token![else]) {
            input.parse::<syn::Token![else]>()?;
            input.parse::<syn::Token![=>]>()?;
            let body: syn::Expr = input.parse()?;
            arms.push(SelectArm {
                pat: None,
                fut: syn::parse_quote!(()),
                guard: None,
                body,
            });
        } else {
            let pat = syn::Pat::parse_single(input)?;
            input.parse::<syn::Token![=]>()?;
            let fut: syn::Expr = input.parse()?;
            let mut guard = None;
            if input.peek(syn::Token![,]) && input.peek2(syn::Token![if]) {
                input.parse::<syn::Token![,]>()?;
                input.parse::<syn::Token![if]>()?;
                guard = Some(input.parse()?);
            }
            input.parse::<syn::Token![=>]>()?;
            let body: syn::Expr = input.parse()?;
            arms.push(SelectArm {
                pat: Some(pat),
                fut,
                guard,
                body,
            });
        }
        if input.peek(syn::Token![,]) {
            input.parse::<syn::Token![,]>()?;
        }
    }
    Ok(arms)
}

/// `tokio::select!` / `futures::select!` arms (Go `select` comm clauses).
fn select_arms(m: &syn::Macro) -> Option<Vec<SelectArm>> {
    if m.path.segments.last().is_some_and(|s| s.ident == "select") {
        parse_select.parse2(m.tokens.clone()).ok()
    } else {
        None
    }
}

/// The expressions inside a macro call, when its body is a comma list
/// (`format!`, `vec!`, `write!`, …) or `select!` arms; Go has no macros, so
/// without this the cop would miss renderers inside `format!`.
fn macro_exprs(m: &syn::Macro) -> Vec<syn::Expr> {
    if let Some(arms) = select_arms(m) {
        return arms
            .into_iter()
            .flat_map(|a| [Some(a.fut), a.guard, Some(a.body)].into_iter().flatten())
            .collect();
    }
    Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
        .parse2(m.tokens.clone())
        .map(|p| p.into_iter().collect())
        .unwrap_or_default()
}

// ---- per-file names ----

/// Names that resolve to `animation::TickMsg` in one file.
#[derive(Default)]
struct Names {
    /// Aliases of the `animation` module.
    modules: HashSet<String>,
    /// Bare names bound to `animation::TickMsg`.
    ticks: HashSet<String>,
}

impl Names {
    fn of(file: &syn::File) -> Self {
        fn walk(n: &mut Names, tree: &syn::UseTree, in_anim: bool) {
            match tree {
                syn::UseTree::Path(p) => walk(n, &p.tree, in_anim || p.ident == "animation"),
                syn::UseTree::Name(x) if in_anim && x.ident == "TickMsg" => {
                    n.ticks.insert("TickMsg".into());
                }
                syn::UseTree::Name(x) if x.ident == "animation" => {
                    n.modules.insert("animation".into());
                }
                syn::UseTree::Name(x) if in_anim && x.ident == "self" => {
                    n.modules.insert("animation".into());
                }
                syn::UseTree::Rename(r) if in_anim && r.ident == "TickMsg" => {
                    n.ticks.insert(r.rename.to_string());
                }
                syn::UseTree::Rename(r)
                    if r.ident == "animation" || in_anim && r.ident == "self" =>
                {
                    n.modules.insert(r.rename.to_string());
                }
                syn::UseTree::Glob(_) if in_anim => {
                    n.ticks.insert("TickMsg".into());
                }
                syn::UseTree::Group(g) => g.items.iter().for_each(|t| walk(n, t, in_anim)),
                _ => {}
            }
        }
        struct Uses(Names);
        impl<'ast> Visit<'ast> for Uses {
            fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
                walk(&mut self.0, &u.tree, false);
            }
        }
        let mut v = Uses(Names::default());
        v.0.modules.insert("animation".into());
        v.visit_file(file);
        v.0
    }

    /// Go `sharedTick`.
    fn shared_path(&self, p: &syn::Path) -> bool {
        let segs = path_segments(p);
        match segs.as_slice() {
            [one] => self.ticks.contains(one),
            [prefix @ .., last] => {
                last == "TickMsg" && prefix.iter().any(|s| self.modules.contains(s))
            }
            [] => false,
        }
    }
}

fn type_path(t: &syn::Type) -> Option<&syn::Path> {
    match t {
        syn::Type::Reference(r) => type_path(&r.elem),
        syn::Type::Paren(p) => type_path(&p.elem),
        syn::Type::Group(g) => type_path(&g.elem),
        syn::Type::Path(p) => Some(&p.path),
        _ => None,
    }
}

/// `x.downcast_ref::<T>()` (also `downcast_mut`, `downcast`, `is`, wrapped
/// in `*`, `unwrap`, `expect`, `cloned`): the type `T`.
fn downcast_type(e: &syn::Expr, with_is: bool) -> Option<&syn::Type> {
    match unparen(e) {
        syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
            downcast_type(&u.expr, with_is)
        }
        syn::Expr::MethodCall(m) => {
            let name = m.method.to_string();
            if matches!(name.as_str(), "unwrap" | "expect" | "cloned" | "copied") {
                return downcast_type(&m.receiver, with_is);
            }
            if !(matches!(name.as_str(), "downcast_ref" | "downcast_mut" | "downcast")
                || with_is && name == "is")
            {
                return None;
            }
            match m.turbofish.as_ref()?.args.first()? {
                syn::GenericArgument::Type(t) => Some(t),
                _ => None,
            }
        }
        _ => None,
    }
}

fn pat_idents(p: &syn::Pat, out: &mut Vec<(String, Pos)>) {
    struct V<'a>(&'a mut Vec<(String, Pos)>);
    impl<'ast> Visit<'ast> for V<'_> {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            self.0.push((i.ident.to_string(), pos(i.ident.span())));
            syn::visit::visit_pat_ident(self, i);
        }
    }
    V(out).visit_pat(p);
}

fn simple_ident(p: &syn::Pat) -> Option<&syn::PatIdent> {
    match p {
        syn::Pat::Ident(i) if i.subpat.is_none() => Some(i),
        syn::Pat::Type(t) => simple_ident(&t.pat),
        _ => None,
    }
}

// ---- function scope ----

/// One function's locals: declarations, single-assignment initialisers
/// (Go `locals`) and bindings of a shared tick.
struct Scope<'n> {
    file: Arc<str>,
    func: Pos,
    names: &'n Names,
    decls: HashMap<String, Vec<Pos>>,
    inits: HashMap<Obj, Option<syn::Expr>>,
    tick_decls: HashSet<Pos>,
}

impl<'n> Scope<'n> {
    fn new(file: Arc<str>, f: &FnItem<'_>, names: &'n Names) -> Self {
        #[derive(Default)]
        struct Decls {
            decls: Vec<(String, Pos)>,
            lets: Vec<(String, Pos, syn::Expr)>,
            ticks: Vec<(Vec<(String, Pos)>, syn::Expr)>,
            kills: Vec<(String, Pos)>,
        }
        impl Decls {
            fn kill(&mut self, lhs: &syn::Expr) {
                if let syn::Expr::Path(p) = unparen(lhs) {
                    if let Some(i) = p.path.get_ident() {
                        self.kills.push((i.to_string(), pos(i.span())));
                    }
                }
            }
        }
        impl<'ast> Visit<'ast> for Decls {
            fn visit_item(&mut self, _: &'ast syn::Item) {}
            fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
                self.decls.push((i.ident.to_string(), pos(i.ident.span())));
                syn::visit::visit_pat_ident(self, i);
            }
            fn visit_local(&mut self, l: &'ast syn::Local) {
                if let Some(init) = &l.init {
                    if let Some(i) = simple_ident(&l.pat) {
                        self.lets.push((
                            i.ident.to_string(),
                            pos(i.ident.span()),
                            (*init.expr).clone(),
                        ));
                    }
                    let mut ids = Vec::new();
                    pat_idents(&l.pat, &mut ids);
                    self.ticks.push((ids, (*init.expr).clone()));
                }
                syn::visit::visit_local(self, l);
            }
            fn visit_expr_let(&mut self, l: &'ast syn::ExprLet) {
                let mut ids = Vec::new();
                pat_idents(&l.pat, &mut ids);
                self.ticks.push((ids, (*l.expr).clone()));
                syn::visit::visit_expr_let(self, l);
            }
            fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
                self.kill(&a.left);
                syn::visit::visit_expr_assign(self, a);
            }
            fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
                if is_assign_op(&b.op) {
                    self.kill(&b.left);
                }
                syn::visit::visit_expr_binary(self, b);
            }
            fn visit_macro(&mut self, m: &'ast syn::Macro) {
                if let Some(arms) = select_arms(m) {
                    for a in &arms {
                        if let Some(p) = &a.pat {
                            self.visit_pat(p);
                        }
                        self.visit_expr(&a.fut);
                        if let Some(g) = &a.guard {
                            self.visit_expr(g);
                        }
                        self.visit_expr(&a.body);
                    }
                    return;
                }
                for e in macro_exprs(m) {
                    self.visit_expr(&e);
                }
            }
        }
        let mut d = Decls::default();
        let mut tick_params = Vec::new();
        for arg in f.inputs {
            if let syn::FnArg::Typed(t) = arg {
                d.visit_pat(&t.pat);
                if type_path(&t.ty).is_some_and(|p| names.shared_path(p)) {
                    pat_idents(&t.pat, &mut tick_params);
                }
            }
        }
        d.visit_block(f.block);

        let mut scope = Scope {
            file,
            func: pos(f.block.brace_token.span.open()),
            names,
            decls: HashMap::new(),
            inits: HashMap::new(),
            tick_decls: tick_params.into_iter().map(|(_, p)| p).collect(),
        };
        for (n, p) in d.decls {
            scope.decls.entry(n).or_default().push(p);
        }
        scope.decls.values_mut().for_each(|v| v.sort());
        for (n, p, init) in d.lets {
            let obj = scope.local(&n, p);
            scope.inits.entry(obj).or_insert(Some(init));
        }
        for (n, at) in d.kills {
            if let Some(obj @ Obj::Local { .. }) = scope.resolve(&n, at) {
                scope.inits.insert(obj, None);
            }
        }
        for (ids, init) in d.ticks {
            let shared = downcast_type(&init, false)
                .and_then(type_path)
                .is_some_and(|p| names.shared_path(p));
            if shared {
                scope.tick_decls.extend(ids.into_iter().map(|(_, p)| p));
            }
        }
        scope
    }

    fn local(&self, name: &str, decl: Pos) -> Obj {
        Obj::Local {
            file: self.file.clone(),
            func: self.func,
            name: name.to_string(),
            decl,
        }
    }

    fn resolve(&self, name: &str, at: Pos) -> Option<Obj> {
        if name == "_" || name == "self" {
            return None;
        }
        let decl = self
            .decls
            .get(name)
            .and_then(|v| v.iter().rev().find(|d| **d <= at).copied());
        Some(match decl {
            Some(d) => self.local(name, d),
            None => Obj::Global(name.to_string()),
        })
    }

    /// Go `c.variable`.
    fn object(&self, e: &syn::Expr) -> Option<Obj> {
        match unparen(e) {
            syn::Expr::Path(p) => {
                let i = p.path.get_ident()?;
                self.resolve(&i.to_string(), pos(i.span()))
            }
            syn::Expr::Field(f) => match &f.member {
                syn::Member::Named(n) => Some(Obj::Field(n.to_string())),
                syn::Member::Unnamed(_) => None,
            },
            _ => None,
        }
    }

    fn shared_type(&self, t: &syn::Type) -> bool {
        type_path(t).is_some_and(|p| self.names.shared_path(p))
    }

    /// Go `recordVisualUse`.
    fn record_visual(&self, e: &syn::Expr, visual: &mut HashSet<Obj>) {
        match unparen(e) {
            syn::Expr::Binary(b) => {
                self.record_visual(&b.left, visual);
                self.record_visual(&b.right, visual);
            }
            syn::Expr::Cast(c) => self.record_visual(&c.expr, visual),
            syn::Expr::Reference(r) => self.record_visual(&r.expr, visual),
            e @ (syn::Expr::Path(_) | syn::Expr::Field(_)) => {
                if let Some(obj) = self.object(e) {
                    if visual.insert(obj.clone()) {
                        if let Some(Some(init)) = self.inits.get(&obj) {
                            self.record_visual(init, visual);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_assign_op(op: &syn::BinOp) -> bool {
    use syn::BinOp::*;
    matches!(
        op,
        AddAssign(_)
            | SubAssign(_)
            | MulAssign(_)
            | DivAssign(_)
            | RemAssign(_)
            | BitXorAssign(_)
            | BitAndAssign(_)
            | BitOrAssign(_)
            | ShlAssign(_)
            | ShrAssign(_)
    )
}

// ---- functions ----

struct FnItem<'a> {
    name: &'a syn::Ident,
    inputs: &'a Punctuated<syn::FnArg, syn::Token![,]>,
    block: &'a syn::Block,
    method: bool,
}

fn for_each_fn<'a>(file: &'a syn::File, f: &mut dyn FnMut(FnItem<'a>)) {
    struct Fns<'f, 'a>(&'f mut dyn FnMut(FnItem<'a>));
    impl<'a> Visit<'a> for Fns<'_, 'a> {
        fn visit_item_fn(&mut self, i: &'a syn::ItemFn) {
            (self.0)(FnItem {
                name: &i.sig.ident,
                inputs: &i.sig.inputs,
                block: &i.block,
                method: false,
            });
            syn::visit::visit_item_fn(self, i);
        }
        fn visit_impl_item_fn(&mut self, i: &'a syn::ImplItemFn) {
            (self.0)(FnItem {
                name: &i.sig.ident,
                inputs: &i.sig.inputs,
                block: &i.block,
                method: i.sig.receiver().is_some(),
            });
            syn::visit::visit_impl_item_fn(self, i);
        }
        fn visit_trait_item_fn(&mut self, i: &'a syn::TraitItemFn) {
            if let Some(block) = &i.default {
                (self.0)(FnItem {
                    name: &i.sig.ident,
                    inputs: &i.sig.inputs,
                    block,
                    method: i.sig.receiver().is_some(),
                });
            }
            syn::visit::visit_trait_item_fn(self, i);
        }
    }
    Fns(f).visit_file(file);
}

// ---- crate-wide facts (Go `collect`) ----

#[derive(Default)]
struct Facts {
    visual: HashSet<Obj>,
    layout: HashSet<Obj>,
    /// Crate message types returned from `tea::tick`/`tea::every` callbacks.
    timer_msgs: HashSet<String>,
    tickers: HashSet<Obj>,
}

/// Message type names a `tea::tick` callback returns (Go `collectTimerMessage`).
fn timer_message_names(callback: &syn::Expr, out: &mut Vec<String>) {
    fn result(e: &syn::Expr, out: &mut Vec<String>) {
        match unparen(e) {
            syn::Expr::Call(c) if c.args.len() == 1 => result(&c.args[0], out),
            syn::Expr::Struct(s) => {
                if let Some(l) = s.path.segments.last() {
                    out.push(l.ident.to_string());
                }
            }
            syn::Expr::Path(p) => {
                if let Some(l) = p.path.segments.last() {
                    if l.ident
                        .to_string()
                        .starts_with(|c: char| c.is_ascii_uppercase())
                    {
                        out.push(l.ident.to_string());
                    }
                }
            }
            syn::Expr::Block(b) => tail(&b.block, out),
            _ => {}
        }
    }
    fn tail(b: &syn::Block, out: &mut Vec<String>) {
        if let Some(syn::Stmt::Expr(e, None)) = b.stmts.last() {
            result(e, out);
        }
    }
    struct Returns<'o>(&'o mut Vec<String>);
    impl<'ast> Visit<'ast> for Returns<'_> {
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_item(&mut self, _: &'ast syn::Item) {}
        fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
            if let Some(e) = &r.expr {
                result(e, self.0);
            }
        }
    }
    let syn::Expr::Closure(c) = unparen(callback) else {
        return;
    };
    result(&c.body, out);
    Returns(out).visit_expr(&c.body);
}

fn collect_fn(
    f: &FnItem<'_>,
    scope: &Scope<'_>,
    facts: &mut Facts,
    timer_candidates: &mut Vec<String>,
) {
    struct C<'s, 'n> {
        scope: &'s Scope<'n>,
        view: bool,
        uses: Vec<syn::Expr>,
        layout: Vec<Obj>,
        tickers: Vec<Obj>,
        timers: Vec<String>,
    }
    impl<'ast> Visit<'ast> for C<'_, '_> {
        fn visit_item(&mut self, _: &'ast syn::Item) {}
        fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
            if self.view && matches!(b.op, syn::BinOp::Add(_) | syn::BinOp::Sub(_)) {
                for operand in [&b.left, &b.right] {
                    if let Some(obj @ Obj::Field(_)) = self.scope.object(operand) {
                        self.layout.push(obj);
                    }
                }
            }
            syn::visit::visit_expr_binary(self, b);
        }
        fn visit_local(&mut self, l: &'ast syn::Local) {
            if let (Some(init), Some(i)) = (&l.init, simple_ident(&l.pat)) {
                if is_ticker_call(&init.expr) {
                    self.tickers
                        .push(self.scope.local(&i.ident.to_string(), pos(i.ident.span())));
                }
            }
            if let (Some(init), syn::Pat::Tuple(t)) = (&l.init, &l.pat) {
                if let syn::Expr::Tuple(vals) = unparen(&init.expr) {
                    for (p, v) in t.elems.iter().zip(vals.elems.iter()) {
                        if let (Some(i), true) = (simple_ident(p), is_ticker_call(v)) {
                            self.tickers
                                .push(self.scope.local(&i.ident.to_string(), pos(i.ident.span())));
                        }
                    }
                }
            }
            syn::visit::visit_local(self, l);
        }
        fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
            if is_ticker_call(&a.right) {
                if let Some(obj) = self.scope.object(&a.left) {
                    self.tickers.push(obj);
                }
            }
            syn::visit::visit_expr_assign(self, a);
        }
        fn visit_field_value(&mut self, fv: &'ast syn::FieldValue) {
            if let syn::Member::Named(n) = &fv.member {
                if is_ticker_call(&fv.expr) {
                    self.tickers.push(Obj::Field(n.to_string()));
                }
            }
            syn::visit::visit_field_value(self, fv);
        }
        fn visit_expr_index(&mut self, i: &'ast syn::ExprIndex) {
            if base_name(&i.expr).is_some_and(|n| visual_name(&n)) {
                self.uses.push((*i.index).clone());
            }
            syn::visit::visit_expr_index(self, i);
        }
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            let name = m.method.to_string();
            let recv = base_name(&m.receiver).map(|n| n.to_lowercase());
            match name.as_str() {
                "get" if m.args.len() == 1 && recv.as_deref().is_some_and(visual_name) => {
                    self.uses.push(m.args[0].clone());
                }
                "repeat"
                    if m.args.len() == 1 && matches!(unparen(&m.receiver), syn::Expr::Lit(_)) =>
                {
                    self.uses.push(m.args[0].clone());
                }
                // Lean's screen and transcript renderers forward a frame
                // step to the spinner glyph lookup in another module.
                "frame"
                    if m.args.len() > 2
                        && recv.as_deref().is_some_and(|r| r.contains("screen")) =>
                {
                    self.uses.push(m.args[2].clone());
                }
                "lines"
                    if m.args.len() > 1
                        && recv.as_deref().is_some_and(|r| r.contains("transcript")) =>
                {
                    self.uses.push(m.args[1].clone());
                }
                _ => {}
            }
            syn::visit::visit_expr_method_call(self, m);
        }
        fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
            if let syn::Expr::Path(p) = &*c.func {
                let segs = path_segments(&p.path);
                let timer = matches!(segs.last().map(String::as_str), Some("tick" | "every"))
                    && segs.iter().rev().nth(1).is_some_and(|s| s == "tea");
                if timer && c.args.len() == 2 {
                    timer_message_names(&c.args[1], &mut self.timers);
                }
                if segs.last().is_some_and(|s| s == "repeat")
                    && c.args.len() == 2
                    && is_const_str(&c.args[0])
                {
                    self.uses.push(c.args[1].clone());
                }
            }
            syn::visit::visit_expr_call(self, c);
        }
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            for e in macro_exprs(m) {
                self.visit_expr(&e);
            }
        }
    }
    let mut c = C {
        scope,
        view: f.method && f.name == "view",
        uses: Vec::new(),
        layout: Vec::new(),
        tickers: Vec::new(),
        timers: Vec::new(),
    };
    c.visit_block(f.block);
    for e in &c.uses {
        scope.record_visual(e, &mut facts.visual);
    }
    facts.layout.extend(c.layout);
    facts.tickers.extend(c.tickers);
    timer_candidates.extend(c.timers);
}

fn is_const_str(e: &syn::Expr) -> bool {
    matches!(
        unparen(e),
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(_),
            ..
        })
    )
}

fn type_names(file: &syn::File, out: &mut HashSet<String>) {
    struct T<'o>(&'o mut HashSet<String>);
    impl<'ast> Visit<'ast> for T<'_> {
        fn visit_item_struct(&mut self, s: &'ast syn::ItemStruct) {
            self.0.insert(s.ident.to_string());
        }
        fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
            self.0.insert(e.ident.to_string());
        }
    }
    T(out).visit_file(file);
}

fn crate_dir(path: &str) -> Option<String> {
    let mut parts = path.split('/');
    match (parts.next(), parts.next()) {
        (Some("crates"), Some(c)) => Some(format!("crates/{c}")),
        _ => None,
    }
}

fn collect_facts(root: &Path, krate: &str, current: (&str, &syn::File)) -> Facts {
    let mut files: Vec<(String, syn::File)> = Vec::new();
    for abs in rust_files(root, &[PathBuf::from(krate)]) {
        let rel = abs
            .strip_prefix(root)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_path(&rel) || rel == current.0 {
            continue;
        }
        if let Some(f) = std::fs::read_to_string(&abs)
            .ok()
            .as_deref()
            .and_then(parse)
        {
            files.push((rel, f));
        }
    }
    let mut facts = Facts::default();
    let mut structs = HashSet::new();
    let mut timers = Vec::new();
    let all = files.iter().map(|(p, f)| (p.as_str(), f)).chain([current]);
    for (path, file) in all {
        type_names(file, &mut structs);
        let names = Names::of(file);
        let path: Arc<str> = Arc::from(path);
        for_each_fn(file, &mut |f| {
            let scope = Scope::new(path.clone(), &f, &names);
            collect_fn(&f, &scope, &mut facts, &mut timers);
        });
    }
    facts.timer_msgs = timers.into_iter().filter(|t| structs.contains(t)).collect();
    facts
}

type Cache = Mutex<HashMap<PathBuf, Arc<Facts>>>;

fn facts_for(p: &Pass<'_>) -> Arc<Facts> {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let Some(krate) = crate_dir(p.path) else {
        return Arc::new(collect_facts_single(p));
    };
    let key = p.root.join(&krate);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(f) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return f.clone();
    }
    let facts = Arc::new(collect_facts(p.root, &krate, (p.path, p.file)));
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, facts.clone());
    facts
}

fn collect_facts_single(p: &Pass<'_>) -> Facts {
    let mut facts = Facts::default();
    let mut structs = HashSet::new();
    let mut timers = Vec::new();
    type_names(p.file, &mut structs);
    let names = Names::of(p.file);
    let path: Arc<str> = Arc::from(p.path);
    for_each_fn(p.file, &mut |f| {
        let scope = Scope::new(path.clone(), &f, &names);
        collect_fn(&f, &scope, &mut facts, &mut timers);
    });
    facts.timer_msgs = timers.into_iter().filter(|t| structs.contains(t)).collect();
    facts
}

// ---- check ----

struct Checker<'s, 'n> {
    scope: &'s Scope<'n>,
    facts: &'s Facts,
    writes: HashSet<Pos>,
    reported: HashSet<Pos>,
    offenses: Vec<(usize, String)>,
}

impl Checker<'_, '_> {
    /// Go `isTick` → `Some(shared)`.
    fn tick_kind(&self, t: &syn::Type) -> Option<bool> {
        if self.scope.shared_type(t) {
            return Some(true);
        }
        let last = type_path(t)?.segments.last()?.ident.to_string();
        self.facts.timer_msgs.contains(&last).then_some(false)
    }

    /// Go `positiveTest` over a type assertion: the asserted type.
    fn tick_cond<'e>(&self, cond: &'e syn::Expr) -> Option<&'e syn::Type> {
        match unparen(cond) {
            syn::Expr::Let(l) => downcast_type(&l.expr, false),
            syn::Expr::MethodCall(m) if m.method == "is" => downcast_type(cond, true),
            syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
                self.tick_cond(&b.left).or_else(|| self.tick_cond(&b.right))
            }
            _ => None,
        }
    }

    /// Go `tickerChannel`: `t.tick()` on a tracked ticker.
    fn ticker_tick(&self, e: &syn::Expr) -> bool {
        let e = match unparen(e) {
            syn::Expr::Await(a) => &*a.base,
            e => e,
        };
        match unparen(e) {
            syn::Expr::MethodCall(m) if m.method == "tick" && m.args.is_empty() => {
                is_ticker_call(&m.receiver)
                    || self
                        .scope
                        .object(&m.receiver)
                        .is_some_and(|o| self.facts.tickers.contains(&o))
            }
            _ => false,
        }
    }

    fn awaits_tick(&self, stmts: &[syn::Stmt]) -> bool {
        stmts.iter().any(|s| match s {
            syn::Stmt::Expr(e @ syn::Expr::Await(_), _) => self.ticker_tick(e),
            syn::Stmt::Local(l) => l.init.as_ref().is_some_and(|i| {
                matches!(&*i.expr, syn::Expr::Await(_)) && self.ticker_tick(&i.expr)
            }),
            _ => false,
        })
    }

    /// Go `counterStep`.
    fn counter_step<'e>(&self, stmt: &'e syn::Stmt) -> Option<&'e syn::Expr> {
        let syn::Stmt::Expr(e, _) = stmt else {
            return None;
        };
        match e {
            syn::Expr::Binary(b)
                if matches!(b.op, syn::BinOp::AddAssign(_) | syn::BinOp::SubAssign(_))
                    && is_const(&b.right) =>
            {
                Some(&b.left)
            }
            syn::Expr::Assign(a) => {
                let obj = self.scope.object(&a.left)?;
                let mut rhs = unparen(&a.right);
                // Wrapping a counter does not change its fixed step, even
                // when the frame list's length is not a constant.
                if let syn::Expr::Binary(b) = rhs {
                    if matches!(b.op, syn::BinOp::Rem(_)) {
                        rhs = unparen(&b.left);
                    }
                }
                let same = |x: &syn::Expr| self.scope.object(x).as_ref() == Some(&obj);
                let step = match rhs {
                    syn::Expr::Binary(b) => match b.op {
                        syn::BinOp::Add(_) => {
                            same(&b.left) && is_const(&b.right)
                                || same(&b.right) && is_const(&b.left)
                        }
                        syn::BinOp::Sub(_) => same(&b.left) && is_const(&b.right),
                        _ => false,
                    },
                    syn::Expr::MethodCall(m) => {
                        matches!(
                            m.method.to_string().as_str(),
                            "wrapping_add" | "saturating_add" | "wrapping_sub" | "saturating_sub"
                        ) && m.args.len() == 1
                            && is_const(&m.args[0])
                            && same(&m.receiver)
                    }
                    _ => false,
                };
                step.then_some(&*a.left)
            }
            _ => None,
        }
    }

    /// Go `drivesVisual`.
    fn drives_visual(&self, obj: &Obj, dirty: bool) -> bool {
        self.facts.visual.contains(obj)
            || dirty && (self.facts.layout.contains(obj) || visual_name(obj.name()))
    }

    /// Go `checkTickBody`.
    fn check_tick_body(&mut self, body: Pos, stmts: &[syn::Stmt], shared: bool, inherited: bool) {
        let dirty = inherited || shared && marks_dirty(stmts, true);
        // A nested mark_dirty is evidence for this block's own counters,
        // but must not leak into sibling branches through their parent.
        let child = inherited || dirty && marks_dirty(stmts, false);
        for stmt in stmts {
            if let Some(obj) = self.counter_step(stmt).and_then(|t| self.scope.object(t)) {
                let persistent = match &obj {
                    Obj::Field(_) | Obj::Global(_) => true,
                    Obj::Local { decl, .. } => *decl < body,
                };
                let at = pos(stmt.span());
                if persistent && self.drives_visual(&obj, dirty) && self.reported.insert(at) {
                    self.offenses.push((at.0, format!("visual counter {} advances by a fixed amount per tick; derive its phase or progress from elapsed animation time", obj.name())));
                }
            }
            match stmt {
                syn::Stmt::Expr(syn::Expr::If(i), _) => {
                    self.check_if_branches(body, i, shared, child)
                }
                syn::Stmt::Expr(syn::Expr::Block(b), _) => {
                    self.check_tick_body(body, &b.block.stmts, shared, child)
                }
                _ => {}
            }
        }
    }

    fn check_if_branches(&mut self, body: Pos, i: &syn::ExprIf, shared: bool, dirty: bool) {
        self.check_tick_body(body, &i.then_branch.stmts, shared, dirty);
        match i.else_branch.as_ref().map(|(_, e)| &**e) {
            Some(syn::Expr::Block(b)) => self.check_tick_body(body, &b.block.stmts, shared, dirty),
            Some(syn::Expr::If(nested)) => self.check_if_branches(body, nested, shared, dirty),
            _ => {}
        }
    }

    fn arm_stmts(body: &syn::Expr) -> Vec<syn::Stmt> {
        match unparen(body) {
            syn::Expr::Block(b) => b.block.stmts.clone(),
            e => vec![syn::Stmt::Expr(e.clone(), None)],
        }
    }

    fn is_tick_frame(&self, f: &syn::ExprField) -> bool {
        if !matches!(&f.member, syn::Member::Named(n) if n == "frame") {
            return false;
        }
        if downcast_type(&f.base, false).is_some_and(|t| self.scope.shared_type(t)) {
            return true;
        }
        matches!(self.scope.object(&f.base), Some(Obj::Local { decl, .. }) if self.scope.tick_decls.contains(&decl))
    }
}

impl<'ast> Visit<'ast> for Checker<'_, '_> {
    fn visit_item(&mut self, _: &'ast syn::Item) {}
    fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
        self.writes.insert(pos(a.left.span()));
        syn::visit::visit_expr_assign(self, a);
    }
    fn visit_expr_field(&mut self, f: &'ast syn::ExprField) {
        let at = pos(f.span());
        if self.is_tick_frame(f) && !self.writes.contains(&at) {
            self.offenses.push((at.0, FRAME_MSG.into()));
        }
        syn::visit::visit_expr_field(self, f);
    }
    fn visit_expr_if(&mut self, i: &'ast syn::ExprIf) {
        if let Some(kind) = self.tick_cond(&i.cond).and_then(|t| self.tick_kind(t)) {
            let body = pos(i.then_branch.brace_token.span.open());
            self.check_tick_body(body, &i.then_branch.stmts, kind, false);
        }
        syn::visit::visit_expr_if(self, i);
    }
    fn visit_expr_loop(&mut self, l: &'ast syn::ExprLoop) {
        if self.awaits_tick(&l.body.stmts) {
            self.check_tick_body(
                pos(l.body.brace_token.span.open()),
                &l.body.stmts,
                false,
                false,
            );
        }
        syn::visit::visit_expr_loop(self, l);
    }
    fn visit_expr_while(&mut self, w: &'ast syn::ExprWhile) {
        if self.ticker_tick(&w.cond) || self.awaits_tick(&w.body.stmts) {
            self.check_tick_body(
                pos(w.body.brace_token.span.open()),
                &w.body.stmts,
                false,
                false,
            );
        }
        syn::visit::visit_expr_while(self, w);
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Some(arms) = select_arms(m) {
            for a in &arms {
                if self.ticker_tick(&a.fut) {
                    let at = a
                        .pat
                        .as_ref()
                        .map_or_else(|| pos(a.fut.span()), |p| pos(p.span()));
                    self.check_tick_body(at, &Self::arm_stmts(&a.body), false, false);
                }
                self.visit_expr(&a.fut);
                if let Some(g) = &a.guard {
                    self.visit_expr(g);
                }
                self.visit_expr(&a.body);
            }
            return;
        }
        for e in macro_exprs(m) {
            self.visit_expr(&e);
        }
    }
}

/// Go `marksDirty`.
fn marks_dirty(stmts: &[syn::Stmt], nested: bool) -> bool {
    struct V {
        nested: bool,
        found: bool,
    }
    impl<'ast> Visit<'ast> for V {
        fn visit_item(&mut self, _: &'ast syn::Item) {}
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_expr(&mut self, e: &'ast syn::Expr) {
            if self.found {
                return;
            }
            let control = matches!(
                e,
                syn::Expr::If(_)
                    | syn::Expr::ForLoop(_)
                    | syn::Expr::While(_)
                    | syn::Expr::Loop(_)
                    | syn::Expr::Match(_)
            );
            if control && !self.nested {
                return;
            }
            if let syn::Expr::MethodCall(m) = e {
                if m.method == "mark_dirty" && m.args.is_empty() {
                    self.found = true;
                    return;
                }
            }
            syn::visit::visit_expr(self, e);
        }
    }
    let mut v = V {
        nested,
        found: false,
    };
    for s in stmts {
        v.visit_stmt(s);
        if v.found {
            return true;
        }
    }
    false
}

pub struct TuiAnimationDuration;

impl Cop for TuiAnimationDuration {
    fn name(&self) -> &'static str {
        "Lint/TUIAnimationDuration"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self, path: &str) -> bool {
        in_scope(path)
    }
    fn run(&self, p: &mut Pass<'_>) {
        let facts = facts_for(p);
        let names = Names::of(p.file);
        let path: Arc<str> = Arc::from(p.path);
        let mut offenses = Vec::new();
        for_each_fn(p.file, &mut |f| {
            let scope = Scope::new(path.clone(), &f, &names);
            let mut c = Checker {
                scope: &scope,
                facts: &facts,
                writes: HashSet::new(),
                reported: HashSet::new(),
                offenses: Vec::new(),
            };
            let tick_param = f.inputs.iter().find_map(|a| match a {
                syn::FnArg::Typed(t) => c.tick_kind(&t.ty),
                syn::FnArg::Receiver(_) => None,
            });
            if let Some(shared) = tick_param {
                c.check_tick_body(
                    pos(f.block.brace_token.span.open()),
                    &f.block.stmts,
                    shared,
                    false,
                );
            }
            c.visit_block(f.block);
            offenses.append(&mut c.offenses);
        });
        offenses.sort();
        offenses.dedup();
        for (line, msg) in offenses {
            p.report(line, msg);
        }
    }
}
