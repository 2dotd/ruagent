//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/collapse`
//! (`collapse.go`, `is_node.go`, `whitespace.go`) — the whitespace-collapsing
//! pre-render pass, itself a port of the "turndown"/"collapse-whitespace"
//! JavaScript libraries.
//!
//! Fidelity notes:
//!
//! - `replaceAnyWhitespaceWithSpace` collapses each run of ASCII whitespace
//!   (`' '`, `'\r'`, `'\n'`, `'\t'`) to a single space; Go's startNormal /
//!   startMatch bookkeeping has the same net effect as this simpler scan.
//! - Only `IsBlockNode` is ever customized (the base plugin supplies it);
//!   `IsVoidNode` and `IsPreformattedNode` keep their defaults, so this port
//!   takes the block predicate as a parameter and hardcodes the defaults.
//! - Go's traversal compares node pointers (`node != element`); here that is
//!   [`Rc::ptr_eq`]. Go's `nextNode` can only return nil if the element has
//!   no children, which is excluded up front, so the `Option` unwraps never
//!   observe a `None` mid-traversal.

use std::rc::Rc;

use crate::builtin::fetch::markdown::dom::{self, node_name, Handle, NodeType};

/// `collapse.voidElements` (`defaultIsVoidNode`; "source" deliberately
/// removed, as upstream notes).
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "command", "embed", "hr", "img", "input", "keygen", "link",
    "meta", "param", "track", "wbr",
];

/// `collapse.defaultIsVoidNode`.
fn default_is_void_node(node: &Handle) -> bool {
    VOID_ELEMENTS.contains(&node_name(node).as_str())
}

/// `collapse.defaultIsPreformattedNode` — "pre" plus "code" (upstream
/// changed this from the JavaScript original).
fn default_is_preformatted_node(node: &Handle) -> bool {
    let name = node_name(node);
    name == "pre" || name == "code"
}

/// `collapse.replaceAnyWhitespaceWithSpace`.
fn replace_any_whitespace_with_space(source: &str) -> String {
    if source.is_empty() {
        return String::new();
    }
    let bytes = source.as_bytes();
    let is_whitespace = |b: u8| b == b' ' || b == b'\r' || b == b'\n' || b == b'\t';

    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if is_whitespace(bytes[i]) {
            // Every whitespace run collapses to exactly one space (a single
            // space run maps to itself).
            while i < bytes.len() && is_whitespace(bytes[i]) {
                i += 1;
            }
            out.push(b' ');
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("whitespace runs only contain ASCII")
}

/// `collapse.nextNode`.
fn next_node(prev: Option<&Handle>, current: &Handle) -> Option<Handle> {
    let prev_is_child_of_current = prev
        .and_then(dom::parent)
        .is_some_and(|p| Rc::ptr_eq(&p, current));

    if prev_is_child_of_current || default_is_preformatted_node(current) {
        if let Some(ns) = dom::next_sibling(current) {
            return Some(ns);
        }
        return dom::parent(current);
    }

    if let Some(fc) = dom::first_child(current) {
        return Some(fc);
    }
    if let Some(ns) = dom::next_sibling(current) {
        return Some(ns);
    }
    dom::parent(current)
}

/// `collapse.removeNode` — returns the node to continue traversal with.
fn remove_node_keep_order(node: &Handle) -> Option<Handle> {
    let next = dom::next_sibling(node).or_else(|| dom::parent(node));
    if let Some(p) = dom::parent(node) {
        dom::remove_child(&p, node);
    }
    next
}

/// `strings.TrimSuffix(s, " ")`.
fn trim_suffix_space(s: &mut String) {
    if s.ends_with(' ') {
        s.pop();
    }
}

/// `collapse.Collapse` — with `domFuncs.IsBlockNode` supplied by the caller
/// and the void/preformatted defaults applied internally.
pub fn collapse(element: &Handle, is_block_node: &dyn Fn(&Handle) -> bool) {
    if dom::first_child(element).is_none() || default_is_preformatted_node(element) {
        return;
    }

    let mut prev_text: Option<Handle> = None;
    let mut keep_leading_ws = false;

    let mut prev: Option<Handle> = None;
    let mut node = next_node(prev.as_ref(), element);

    loop {
        let Some(n) = node.take() else { break };
        if Rc::ptr_eq(&n, element) {
            break;
        }

        if n.borrow().node_type == NodeType::Text {
            let mut text = replace_any_whitespace_with_space(&n.borrow().data);

            let prev_text_allows_strip = prev_text
                .as_ref()
                .is_none_or(|p| p.borrow().data.ends_with(' '));
            if prev_text_allows_strip && !keep_leading_ws && text.starts_with(' ') {
                text = text[1..].to_string();
            }

            // `text` might be empty at this point.
            if text.is_empty() {
                node = remove_node_keep_order(&n);
                continue;
            }

            n.borrow_mut().data = text;

            prev_text = Some(n.clone());
        } else if n.borrow().node_type == NodeType::Element {
            let name = node_name(&n);
            if is_block_node(&n) || name == "br" {
                if let Some(p) = &prev_text {
                    let mut data = p.borrow().data.clone();
                    trim_suffix_space(&mut data);
                    p.borrow_mut().data = data;
                }

                prev_text = None;
                keep_leading_ws = false;
            } else if default_is_void_node(&n) || default_is_preformatted_node(&n) || name == "code"
            {
                // Avoid trimming space around non-block, non-BR void
                // elements and inline PRE.
                prev_text = None;
                keep_leading_ws = true;
            } else if prev_text.is_some() {
                // Drop protection if set previously.
                keep_leading_ws = false;
            }
        } else if n.borrow().node_type == NodeType::Comment {
            // TODO: Is this enough to keep the comments?
        } else {
            // E.g. DoctypeNode.
            node = remove_node_keep_order(&n);
            continue;
        }

        let next = next_node(prev.as_ref(), &n);
        prev = Some(n);
        node = next;
    }

    if let Some(p) = prev_text {
        let mut data = p.borrow().data.clone();
        trim_suffix_space(&mut data);
        p.borrow_mut().data = data;
        if p.borrow().data.is_empty() {
            remove_node_keep_order(&p);
        }
    }
}
