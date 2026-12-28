//! DOM layer: a faithful port of the node model and helpers that
//! `github.com/JohannesKaufmann/html-to-markdown/v2` builds on.
//!
//! Upstream uses `golang.org/x/net/html.Node` (a doubly-linked tree with a
//! unified `Data` string used both for an element's tag name and for a text /
//! comment node's content, plus `Attr []Attribute`) and the
//! `github.com/JohannesKaufmann/dom` helper package on top of it
//! (`dom.go`, `attr.go`, `change.go`, `neighbors.go`, `tags.go`).
//!
//! This module reproduces that model with an acyclic Rust tree:
//!
//! - [`Node`] mirrors `html.Node`: [`NodeType`], `data`, `attr`, `parent`.
//! - Children live in an ordered [`RefCell<Vec<Handle>>`]; siblings are
//!   derived from the parent's child list (Go keeps explicit sibling
//!   pointers, but the logical structure is identical and this avoids
//!   reference cycles).
//! - `parent` is a [`Weak`] reference so the tree can be dropped cleanly.
//!
//! Neighbor traversal (`get_next_neighbor_node` & friends) ports
//! `dom.UNSTABLE_initGetNeighbor` exactly.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use markup5ever_rcdom::{Node as RcDomNode, NodeData as RcNodeData, RcDom};

/// Shared handle to a DOM node.
pub type Handle = Rc<RefCell<Node>>;
/// Weak handle, used for the parent back-reference.
pub type WeakHandle = Weak<RefCell<Node>>;

/// Mirrors `golang.org/x/net/html.NodeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeType {
    /// `html.ErrorNode` — unreachable through `html5ever` (its tokenizer
    /// folds bogus content into comments); kept for model completeness.
    #[allow(dead_code)]
    Error,
    /// `html.TextNode`
    Text,
    /// `html.DocumentNode`
    Document,
    /// `html.ElementNode`
    Element,
    /// `html.CommentNode`
    Comment,
    /// `html.DoctypeNode`
    Doctype,
}

/// Mirrors `golang.org/x/net/html.Node`. `data` is the tag name for element
/// and doctype nodes and the raw content for text / comment nodes — the same
/// dual purpose Go's `Node.Data` has.
#[derive(Debug, Clone)]
pub struct Node {
    pub node_type: NodeType,
    pub data: String,
    /// Element attributes as `(key, value)` pairs, in document order.
    pub attr: Vec<(String, String)>,
    pub parent: Option<WeakHandle>,
    pub children: RefCell<Vec<Handle>>,
}

impl Node {
    fn new(node_type: NodeType, data: &str) -> Self {
        Node {
            node_type,
            data: data.to_string(),
            attr: Vec::new(),
            parent: None,
            children: RefCell::new(Vec::new()),
        }
    }
}

/// Create a fresh, detached node.
pub fn new_node(node_type: NodeType, data: &str) -> Handle {
    Rc::new(RefCell::new(Node::new(node_type, data)))
}

/// `&html.Node{Type: TextNode, Data: data}`.
pub fn new_text(data: &str) -> Handle {
    new_node(NodeType::Text, data)
}

/// `&html.Node{Type: ElementNode, Data: name}`.
pub fn new_element(name: &str) -> Handle {
    new_node(NodeType::Element, name)
}

/// `&html.Node{Type: CommentNode, Data: data}`.
pub fn new_comment(data: &str) -> Handle {
    new_node(NodeType::Comment, data)
}

// ---------------------------------------------------------------------------
// Navigation primitives
// ---------------------------------------------------------------------------

/// `node.Parent`
pub fn parent(node: &Handle) -> Option<Handle> {
    let weak = node.borrow().parent.clone();
    weak.and_then(|w| w.upgrade())
}

/// `node.FirstChild`
pub fn first_child(node: &Handle) -> Option<Handle> {
    node.borrow().children.borrow().first().cloned()
}

/// `node.LastChild`
pub fn last_child(node: &Handle) -> Option<Handle> {
    node.borrow().children.borrow().last().cloned()
}

fn is_element(node: &Handle) -> bool {
    node.borrow().node_type == NodeType::Element
}

/// `node.NextSibling`
pub fn next_sibling(node: &Handle) -> Option<Handle> {
    let p = parent(node)?;
    let p_node = p.borrow();
    let children = p_node.children.borrow();
    let idx = children.iter().position(|c| Rc::ptr_eq(c, node))?;
    children.get(idx + 1).cloned()
}

/// `node.PrevSibling`
pub fn prev_sibling(node: &Handle) -> Option<Handle> {
    let p = parent(node)?;
    let p_node = p.borrow();
    let children = p_node.children.borrow();
    let idx = children.iter().position(|c| Rc::ptr_eq(c, node))?;
    if idx == 0 {
        None
    } else {
        children.get(idx - 1).cloned()
    }
}

/// `dom.FirstChildElement`
pub fn first_child_element(node: &Handle) -> Option<Handle> {
    let children: Vec<Handle> = node.borrow().children.borrow().clone();
    children.into_iter().find(is_element)
}

/// `dom.NextSiblingElement` — next sibling that is an element node.
pub fn next_sibling_element(node: &Handle) -> Option<Handle> {
    let mut sib = next_sibling(node);
    while let Some(s) = sib {
        if is_element(&s) {
            return Some(s);
        }
        sib = next_sibling(&s);
    }
    None
}

/// `dom.PrevSiblingElement` — previous sibling that is an element node.
/// Unreferenced by the frozen plugin set; kept for model completeness.
#[allow(dead_code)]
pub fn prev_sibling_element(node: &Handle) -> Option<Handle> {
    let mut sib = prev_sibling(node);
    while let Some(s) = sib {
        if is_element(&s) {
            return Some(s);
        }
        sib = prev_sibling(&s);
    }
    None
}

// ---------------------------------------------------------------------------
// Neighbor traversal — port of dom.UNSTABLE_initGetNeighbor
// ---------------------------------------------------------------------------

fn go_up_forever(_node: &Handle) -> bool {
    false
}

fn skip_first_child(_node: &Handle) -> Option<Handle> {
    None
}

/// Port of `dom.UNSTABLE_initGetNeighbor(...)(node)`: descend into the first
/// child, else take the prev/next sibling, else climb parents until one has a
/// sibling.
fn get_neighbor(
    start: &Handle,
    first_child_fn: fn(&Handle) -> Option<Handle>,
    prev_next_fn: fn(&Handle) -> Option<Handle>,
    go_up_until_fn: fn(&Handle) -> bool,
) -> Option<Handle> {
    let mut node = start.clone();

    if let Some(child) = first_child_fn(&node) {
        return Some(child);
    }
    if let Some(sibling) = prev_next_fn(&node) {
        return Some(sibling);
    }

    loop {
        let p = parent(&node)?;
        node = p;
        if go_up_until_fn(&node) {
            return None;
        }
        if let Some(sibling) = prev_next_fn(&node) {
            return Some(sibling);
        }
    }
}

/// `dom.GetNextNeighborNode`
pub fn get_next_neighbor_node(node: &Handle) -> Option<Handle> {
    get_neighbor(node, first_child, next_sibling, go_up_forever)
}

/// `dom.GetNextNeighborNodeExcludingOwnChild`
pub fn get_next_neighbor_node_excluding_own_child(node: &Handle) -> Option<Handle> {
    get_neighbor(node, skip_first_child, next_sibling, go_up_forever)
}

/// `dom.GetPrevNeighborNode`
pub fn get_prev_neighbor_node(node: &Handle) -> Option<Handle> {
    get_neighbor(node, first_child, prev_sibling, go_up_forever)
}

/// `dom.GetPrevNeighborNodeExcludingOwnChild`
pub fn get_prev_neighbor_node_excluding_own_child(node: &Handle) -> Option<Handle> {
    get_neighbor(node, skip_first_child, prev_sibling, go_up_forever)
}

/// `dom.GetNextNeighborElement`
pub fn get_next_neighbor_element(node: &Handle) -> Option<Handle> {
    get_neighbor(
        node,
        first_child_element,
        next_sibling_element,
        go_up_forever,
    )
}

// ---------------------------------------------------------------------------
// Mutation — port of html.Node.InsertBefore / AppendChild / RemoveChild and
// the dom.change helpers.
// ---------------------------------------------------------------------------

/// Remove `child` from `parent`'s child list and clear its parent pointer.
/// (`html.Node.RemoveChild`, plus clearing sibling links which we don't store.)
pub fn remove_child(parent: &Handle, child: &Handle) {
    {
        let p_node = parent.borrow_mut();
        let mut children = p_node.children.borrow_mut();
        if let Some(idx) = children.iter().position(|c| Rc::ptr_eq(c, child)) {
            children.remove(idx);
        }
    }
    child.borrow_mut().parent = None;
}

/// Detach a node from whatever parent currently holds it (no-op if already
/// detached). Go's `AppendChild`/`InsertBefore` panic on an attached child;
/// every call site here detaches first, so we mirror that defensively.
fn detach(node: &Handle) {
    if let Some(p) = parent(node) {
        remove_child(&p, node);
    } else {
        node.borrow_mut().parent = None;
    }
}

/// `html.Node.AppendChild`
pub fn append_child(parent: &Handle, child: Handle) {
    detach(&child);
    child.borrow_mut().parent = Some(Rc::downgrade(parent));
    parent.borrow_mut().children.borrow_mut().push(child);
}

/// `html.Node.InsertBefore(newChild, oldChild)`. A `None` `old_child`
/// appends, matching Go's nil handling.
pub fn insert_before(parent: &Handle, new_child: Handle, old_child: Option<&Handle>) {
    detach(&new_child);
    new_child.borrow_mut().parent = Some(Rc::downgrade(parent));
    let p_node = parent.borrow_mut();
    let mut children = p_node.children.borrow_mut();
    let idx = match old_child {
        Some(oc) => children
            .iter()
            .position(|c| Rc::ptr_eq(c, oc))
            .unwrap_or(children.len()),
        None => children.len(),
    };
    children.insert(idx, new_child);
}

/// `dom.RemoveNode`
pub fn remove_node(node: &Handle) {
    if let Some(p) = parent(node) {
        remove_child(&p, node);
    }
}

/// `dom.UnwrapNode` — splice the node's children into its parent at the
/// node's position, then remove the node.
pub fn unwrap_node(node: &Handle) {
    let p = match parent(node) {
        Some(p) => p,
        None => return,
    };
    loop {
        let child = match first_child(node) {
            Some(c) => c,
            None => break,
        };
        remove_child(node, &child);
        insert_before(&p, child, Some(node));
    }
    remove_node(node);
}

/// `dom.WrapNode` — wrap `existing` in `new_node`, returning `new_node`.
pub fn wrap_node(existing: &Handle, new_node: Handle) -> Handle {
    let p = match parent(existing) {
        Some(p) => p,
        // Go returns existingNode (here: the existing handle) when detached.
        None => return existing.clone(),
    };
    insert_before(&p, new_node.clone(), Some(existing));
    remove_child(&p, existing);
    append_child(&new_node, existing.clone());
    new_node
}

// ---------------------------------------------------------------------------
// dom.go collection helpers
// ---------------------------------------------------------------------------

/// `dom.AllChildNodes`
pub fn all_child_nodes(node: &Handle) -> Vec<Handle> {
    node.borrow().children.borrow().clone()
}

/// `dom.AllNodes` — pre-order traversal including the start node.
pub fn all_nodes(node: &Handle) -> Vec<Handle> {
    let mut out = Vec::new();
    collect_all_nodes(node, &mut out);
    out
}

fn collect_all_nodes(node: &Handle, out: &mut Vec<Handle>) {
    out.push(node.clone());
    let children: Vec<Handle> = node.borrow().children.borrow().clone();
    for child in children {
        collect_all_nodes(&child, out);
    }
}

// ---------------------------------------------------------------------------
// attr.go accessors
// ---------------------------------------------------------------------------

/// `dom.GetAttribute` — unreferenced by the frozen plugin set; kept for
/// model completeness.
#[allow(dead_code)]
pub fn get_attribute(node: &Handle, key: &str) -> Option<String> {
    let n = node.borrow();
    for (k, v) in &n.attr {
        if k == key {
            return Some(v.clone());
        }
    }
    None
}

/// `dom.GetAttributeOr`
pub fn get_attribute_or(node: &Handle, key: &str, fallback: &str) -> String {
    let n = node.borrow();
    for (k, v) in &n.attr {
        if k == key {
            return v.clone();
        }
    }
    fallback.to_string()
}

// ---------------------------------------------------------------------------
// tags.go
// ---------------------------------------------------------------------------

/// `dom.NodeName` — `#text` / `#comment` / `#document` / `#error` for the
/// synthetic types, the tag name for elements, the doctype name for doctypes.
pub fn node_name(node: &Handle) -> String {
    let n = node.borrow();
    match n.node_type {
        NodeType::Error => "#error".to_string(),
        NodeType::Text => "#text".to_string(),
        NodeType::Document => "#document".to_string(),
        NodeType::Comment => "#comment".to_string(),
        NodeType::Doctype => n.data.clone(),
        NodeType::Element => n.data.clone(),
    }
}

const BLOCK_NODES: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "dialog",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

const INLINE_NODES: &[&str] = &[
    "#text", "a", "abbr", "acronym", "audio", "b", "bdi", "bdo", "big", "br", "button", "canvas",
    "cite", "code", "data", "datalist", "del", "dfn", "em", "embed", "i", "iframe", "img", "input",
    "ins", "kbd", "label", "map", "mark", "meter", "noscript", "object", "output", "picture",
    "progress", "q", "ruby", "s", "samp", "script", "select", "slot", "small", "span", "strong",
    "sub", "sup", "svg", "template", "textarea", "time", "u", "tt", "var", "video", "wbr",
];

/// `dom.NameIsBlockNode`
pub fn name_is_block_node(name: &str) -> bool {
    BLOCK_NODES.contains(&name)
}

/// `dom.NameIsInlineNode`
pub fn name_is_inline_node(name: &str) -> bool {
    INLINE_NODES.contains(&name)
}

// ---------------------------------------------------------------------------
// rcdom -> our tree conversion
// ---------------------------------------------------------------------------

/// Convert a parsed `markup5ever_rcdom` document into our [`Node`] tree, so
/// the rest of the port can work with the Go-shaped node model.
pub fn from_rcdom(rc: &RcDomNode) -> Handle {
    let node = match &rc.data {
        RcNodeData::Document => new_node(NodeType::Document, ""),
        RcNodeData::Doctype { name, .. } => new_node(NodeType::Doctype, name.as_ref()),
        RcNodeData::Text { contents } => new_node(NodeType::Text, &contents.borrow().to_string()),
        RcNodeData::Comment { contents } => new_node(NodeType::Comment, contents.as_ref()),
        RcNodeData::Element { name, attrs, .. } => {
            let node = new_node(NodeType::Element, name.local.as_ref());
            let attr = attrs
                .borrow()
                .iter()
                .map(|a| (a.name.local.to_string(), a.value.to_string()))
                .collect();
            node.borrow_mut().attr = attr;
            node
        }
        // x/net/html turns `<?...?>` into a bogus comment; mirror that.
        RcNodeData::ProcessingInstruction { contents, .. } => {
            new_node(NodeType::Comment, contents.as_ref())
        }
    };

    let children: Vec<Rc<RcDomNode>> = rc.children.borrow().iter().cloned().collect();
    for child in children {
        let child_handle = from_rcdom(&child);
        append_child(&node, child_handle);
    }
    node
}

/// Parse an HTML string with html5ever (the same HTML5 algorithm x/net/html
/// uses) and convert it to our tree. The returned handle is the document
/// node, matching `html.Parse`'s return value used by `ConvertString`.
pub fn parse(html: &str) -> Handle {
    use html5ever::parse_document;
    use html5ever::tendril::TendrilSink;

    let dom: RcDom = parse_document(RcDom::default(), Default::default()).one(html);
    from_rcdom(&dom.document)
}
