//! Port of `lint/http_client_transport.go`. Go flags `&http.Client{}` without
//! a `Transport`, which silently falls back to `http.DefaultTransport`. The
//! Rust analogue is a default-configured reqwest client
//! (`reqwest::Client::new()` / `::default()`, the `reqwest::get` shortcut),
//! which skips the platform `httpclient` stack (user agent, proxy, SSRF
//! guards). Builder chains are an explicit configuration and stay allowed.

use syn::visit::Visit;

use super::{line_of, path_tail, under_dir, Cop, Pass, Severity};

pub struct HttpClientTransport;

const EXEMPT: [&str; 4] = [
    "crates/platform/src/httpclient",
    "crates/mcp/src/oauthflow",
    "crates/fake",
    "crates/platform/src/desktop",
];

impl Cop for HttpClientTransport {
    fn name(&self) -> &'static str {
        "Lint/HTTPClientTransport"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self, path: &str) -> bool {
        !EXEMPT.iter().any(|d| under_dir(path, d))
    }
    fn run(&self, p: &mut Pass<'_>) {
        // Only a file that names reqwest can build a reqwest client.
        if !p.src.contains("reqwest") {
            return;
        }
        let imported = regex::Regex::new(r"use\s+reqwest::(Client\b|\{[^}]*\bClient\b)")
            .unwrap()
            .is_match(p.src);
        struct V(Vec<usize>, bool);
        impl<'ast> Visit<'ast> for V {
            fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
                if let syn::Expr::Path(f) = &*c.func {
                    let tail = path_tail(&f.path, 3);
                    let t: Vec<&str> = tail.iter().map(String::as_str).collect();
                    let bare_client = matches!(t.as_slice(), [.., "Client", "new" | "default"])
                        && (t.first() == Some(&"reqwest") || self.1 && f.path.segments.len() == 2);
                    let shortcut = matches!(t.as_slice(), ["reqwest", "get"]);
                    if c.args.is_empty() && bare_client || shortcut {
                        self.0.push(line_of(f.path.segments[0].ident.span()));
                    }
                }
                syn::visit::visit_expr_call(self, c);
            }
        }
        let mut v = V(Vec::new(), imported);
        v.visit_file(p.file);
        for line in v.0 {
            p.report(line, "build HTTP clients through ruagent_platform::httpclient (or an explicit reqwest::Client::builder()); a default client skips proxy, user-agent and SSRF guards");
        }
    }
}
