//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/internal/domutils`
//! — the tree-normalization passes the commonmark plugin runs before
//! rendering (`add_space.go`, `adjacent.go`, `alternatives.go`,
//! `domutils.go`, `empty_code.go`, `list_end_comment.go`, `list_items.go`,
//! `redundant.go`, `span.go`, `swap.go`).
//!
//! Fidelity notes:
//!
//! - Go's `defer finder(child)` inside child loops (see
//!   `alternatives.LeafBlockAlternatives`) visits children in *reverse*
//!   order after the current frame completes; this port reproduces that
//!   explicitly. `preRenderRemove` in `base.rs` uses the same trick.
//! - The "skip span" helpers (`getFirstChildNode` & friends) don't really
//!   skip spans — `dom.GetNextNeighborNode(span)` descends into the span's
//!   first child. Ported as-is.
//! - `swapTagsOfNodes` panics on non-element nodes in Go; every call site
//!   here only matches element names, so the swap is performed
//!   unconditionally (harmless for the reachable inputs).

use crate::builtin::fetch::markdown::dom::{
    self, all_child_nodes, all_nodes, append_child, get_next_neighbor_element,
    get_next_neighbor_node, get_next_neighbor_node_excluding_own_child, get_prev_neighbor_node,
    get_prev_neighbor_node_excluding_own_child, insert_before, name_is_block_node, new_comment,
    new_element, new_text, next_sibling, node_name, remove_child, remove_node, unwrap_node,
    wrap_node, Handle, NodeType,
};

/// `domutils.ListEndCommentData`.
pub const LIST_END_COMMENT_DATA: &str = "THE END";

// ---------------------------------------------------------------------------
// domutils.go — text-node neighbor helpers
// ---------------------------------------------------------------------------

/// `domutils.getNextTextNode`.
fn get_next_text_node(start_node: &Handle) -> Option<Handle> {
    let mut node = get_next_neighbor_node_excluding_own_child(start_node)?;
    loop {
        if node.borrow().node_type == NodeType::Text {
            return Some(node);
        }
        if node_name(&node) == "span" {
            // A span has no special meaning. So we just skip it...
            node = get_next_neighbor_node(&node)?;
            continue;
        }
        return None;
    }
}

/// `domutils.getPrevTextNode`.
fn get_prev_text_node(start_node: &Handle) -> Option<Handle> {
    let mut node = get_prev_neighbor_node_excluding_own_child(start_node)?;
    loop {
        if node.borrow().node_type == NodeType::Text {
            return Some(node);
        }
        if node_name(&node) == "span" {
            // A span has no special meaning. So we just skip it...
            node = get_prev_neighbor_node(&node)?;
            continue;
        }
        return None;
    }
}

// ---------------------------------------------------------------------------
// adjacent.go — MergeAdjacent / MergeAdjacentTextNodes
// ---------------------------------------------------------------------------

/// `domutils.collectAdjacentNodes`.
fn collect_adjacent_nodes(node: &Handle, match_fn: &dyn Fn(&Handle) -> bool) -> Vec<Handle> {
    let mut collected: Vec<Handle> = Vec::new();
    let mut current = next_sibling(node);
    while let Some(n) = current {
        if node_name(&n) == "span" {
            // A span has no special meaning. So we just skip it...
            current = get_next_neighbor_node(&n);
        } else if match_fn(&n) {
            collected.push(n.clone());
            current = get_next_neighbor_node_excluding_own_child(&n);
        } else {
            // Return the collected nodes.
            return collected;
        }
    }
    collected
}

/// `domutils.mergeChildren`.
fn merge_children(destination_node: &Handle, nodes: &[Handle]) {
    for node in nodes {
        // We move all the children to the `destinationNode`.
        let children = all_child_nodes(node);
        for child in &children {
            remove_node(child);
            append_child(destination_node, child.clone());
        }
        remove_node(node);
    }
}

/// `domutils.MergeAdjacent`.
pub fn merge_adjacent(doc: &Handle, match_fn: &dyn Fn(&Handle) -> bool) {
    let mut node = Some(doc.clone());
    while let Some(n) = node {
        if match_fn(&n) {
            let next_nodes = collect_adjacent_nodes(&n, match_fn);
            merge_children(&n, &next_nodes);
        }
        node = get_next_neighbor_element(&n);
    }
}

/// `domutils.MergeAdjacentTextNodes`.
pub fn merge_adjacent_text_nodes(n: &Handle) {
    let children = all_child_nodes(n);
    let mut prev: Option<Handle> = None;
    for c in &children {
        let prev_is_text = prev
            .as_ref()
            .is_some_and(|p| p.borrow().node_type == NodeType::Text);
        if c.borrow().node_type == NodeType::Text && prev_is_text {
            // Combine adjacent text nodes.
            let data = c.borrow().data.clone();
            if let Some(p) = &prev {
                p.borrow_mut().data.push_str(&data);
            }
            remove_child(n, c);
        } else {
            merge_adjacent_text_nodes(c);
            prev = Some(c.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// redundant.go — RemoveRedundant
// ---------------------------------------------------------------------------

/// `domutils.hasSameTypeAncestor`.
fn has_same_type_ancestor(n: &Handle, match_fn: &dyn Fn(&Handle, &Handle) -> bool) -> bool {
    if !match_fn(n, n) {
        return false;
    }
    let mut p = dom::parent(n);
    while let Some(current) = p {
        if match_fn(n, &current) {
            return true;
        }
        p = dom::parent(&current);
    }
    false
}

/// `domutils.RemoveRedundant`.
pub fn remove_redundant(doc: &Handle, match_fn: &dyn Fn(&Handle, &Handle) -> bool) {
    for node in all_nodes(doc) {
        if has_same_type_ancestor(&node, match_fn) {
            unwrap_node(&node);
        }
    }
}

// ---------------------------------------------------------------------------
// empty_code.go — RemoveEmptyCode
// ---------------------------------------------------------------------------

/// `domutils.hasTextChildNodes`.
fn has_text_child_nodes(start_node: &Handle) -> bool {
    let mut found = false;
    fn finder(node: &Handle, found: &mut bool) {
        if *found {
            return;
        }
        if node.borrow().node_type == NodeType::Text && !node.borrow().data.is_empty() {
            *found = true;
            return;
        }
        for child in all_child_nodes(node) {
            finder(&child, found);
        }
    }
    finder(start_node, &mut found);
    found
}

/// `domutils.RemoveEmptyCode`.
pub fn remove_empty_code(doc: &Handle) {
    let mut node = Some(doc.clone());
    while let Some(n) = node {
        if node_name(&n) == "code" && !has_text_child_nodes(&n) {
            let next = get_next_neighbor_node_excluding_own_child(&n);
            remove_node(&n);
            node = next;
            continue;
        }
        node = get_next_neighbor_node(&n);
    }
}

// ---------------------------------------------------------------------------
// swap.go — SwapTags
// ---------------------------------------------------------------------------

/// `domutils.swapTagsOfNodes`.
fn swap_tags_of_nodes(node1: &Handle, node2: &Handle) {
    let mut n1 = node1.borrow_mut();
    let mut n2 = node2.borrow_mut();
    std::mem::swap(&mut n1.data, &mut n2.data);
    std::mem::swap(&mut n1.attr, &mut n2.attr);
}

/// `domutils.isEmptyText`.
fn is_empty_text(node: &Handle) -> bool {
    node.borrow().node_type == NodeType::Text && node.borrow().data.trim().is_empty()
}

/// `domutils.SwapTags`.
pub fn swap_tags(
    doc: &Handle,
    is_outer_node: &dyn Fn(&Handle) -> bool,
    is_inner_node: &dyn Fn(&Handle) -> bool,
) {
    fn finder(
        node: &Handle,
        is_outer_node: &dyn Fn(&Handle) -> bool,
        is_inner_node: &dyn Fn(&Handle) -> bool,
    ) {
        if is_outer_node(node) {
            let mut childs: Vec<Handle> = all_child_nodes(node)
                .into_iter()
                .filter(|c| !is_empty_text(c))
                .collect();
            if childs.len() == 1 && is_inner_node(&childs[0]) {
                swap_tags_of_nodes(node, &childs.remove(0));
                return;
            }
        }
        for child in all_child_nodes(node) {
            finder(&child, is_outer_node, is_inner_node);
        }
    }
    finder(doc, is_outer_node, is_inner_node);
}

// ---------------------------------------------------------------------------
// add_space.go — AddSpace
// ---------------------------------------------------------------------------

/// `domutils.getFirstChildNode`.
fn get_first_child_node(start_node: &Handle, match_fn: &dyn Fn(&Handle) -> bool) -> Option<Handle> {
    let mut node = dom::first_child(start_node)?;
    loop {
        if node_name(&node) == "span" {
            // A span has no special meaning. So we just skip it...
            node = get_next_neighbor_node(&node)?;
        } else if match_fn(&node) {
            return Some(node);
        } else {
            return None;
        }
    }
}

/// `domutils.getLastChildNode`.
fn get_last_child_node(start_node: &Handle, match_fn: &dyn Fn(&Handle) -> bool) -> Option<Handle> {
    let mut node = dom::last_child(start_node)?;
    loop {
        if node_name(&node) == "span" {
            // A span has no special meaning. So we just skip it...
            node = get_prev_neighbor_node(&node)?;
        } else if match_fn(&node) {
            return Some(node);
        } else {
            return None;
        }
    }
}

/// `domutils.AddSpace` — put a space between adjacent inline nodes when the
/// outer node's first/last child is an inner match.
pub fn add_space(
    doc: &Handle,
    is_outer_node: &dyn Fn(&Handle) -> bool,
    is_inner_node: &dyn Fn(&Handle) -> bool,
) {
    let mut node = Some(doc.clone());
    while let Some(n) = node {
        if is_outer_node(&n) {
            if get_first_child_node(&n, is_inner_node).is_some() {
                if let Some(prev) = get_prev_text_node(&n) {
                    prev.borrow_mut().data.push(' ');
                }
            }
            if get_last_child_node(&n, is_inner_node).is_some() {
                if let Some(next) = get_next_text_node(&n) {
                    next.borrow_mut().data.insert(0, ' ');
                }
            }
        }
        node = get_next_neighbor_element(&n);
    }
}

// ---------------------------------------------------------------------------
// alternatives.go — LeafBlockAlternatives
// ---------------------------------------------------------------------------

/// `domutils.getMarkdownStructure`.
fn get_markdown_structure(name: &str) -> &'static str {
    match name {
        "#document" | "html" | "head" | "body" | "blockquote" | "ul" | "ol" | "li" => {
            // A container block can also contain other blocks.
            "container_block"
        }
        // Note: "p" would also be part of "leaf_block"
        "hr" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            // Leaf blocks can contain inline content but NOT other blocks.
            "leaf_block"
        }
        "#text" | "span" | "code" | "b" | "strong" | "i" | "em" | "a" | "img" | "br" => "inline",
        // Since "div"/"p" are just placing newlines, we dont categorize them.
        "div" | "p" => "",
        _ => "",
    }
}

/// `domutils.headingAlternative`.
fn heading_alternative(node: &Handle) {
    node.borrow_mut().data = "strong".to_string();

    let new_child = new_element("br");
    if let Some(p) = dom::parent(node) {
        insert_before(&p, new_child, next_sibling(node).as_ref());
    }
}

/// `domutils.blockquoteAlternative`.
fn blockquote_alternative(node: &Handle) {
    let new_before = new_text(" \"");
    if let Some(p) = dom::parent(node) {
        insert_before(&p, new_before, Some(node));
    }

    node.borrow_mut().data = "span".to_string();

    let new_after = new_text("\" ");
    if let Some(p) = dom::parent(node) {
        insert_before(&p, new_after, next_sibling(node).as_ref());
    }
}

/// `domutils.preAlternative`.
fn pre_alternative(node: &Handle) {
    node.borrow_mut().data = "code".to_string();
}

/// `domutils.hrAlternative`.
fn hr_alternative(node: &Handle) {
    remove_node(node);
}

/// `domutils.alternatives`.
fn alternative_for(name: &str) -> Option<fn(&Handle)> {
    match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(heading_alternative),
        "blockquote" => Some(blockquote_alternative),
        "pre" => Some(pre_alternative),
        "hr" => Some(hr_alternative),
        _ => None,
    }
}

/// `domutils.LeafBlockAlternatives`.
pub fn leaf_block_alternatives(doc: &Handle) {
    fn finder(node: &Handle, is_inside_leaf_block: bool, is_inside_inline: bool) {
        let name = node_name(node);
        let structure = get_markdown_structure(&name);
        if (structure == "container_block" || structure == "leaf_block")
            && (is_inside_leaf_block || is_inside_inline)
        {
            // A block inside an inline OR a block inside a leaf-block is not
            // valid markdown so cannot be rendered. Instead of this weird
            // output (## Heading > My Quote) we try to find alternatives
            // (## Heading "My Quote").
            if let Some(fn_) = alternative_for(&name) {
                fn_(node);
            } else {
                node.borrow_mut().data = "span".to_string();
            }
        }

        let is_inside_leaf_block = structure == "leaf_block" || is_inside_leaf_block;
        let is_inside_inline = structure == "inline" || is_inside_inline;

        // Go defers the child calls, so they run in reverse order after this
        // frame completes.
        let children = all_child_nodes(node);
        for child in children.iter().rev() {
            finder(child, is_inside_leaf_block, is_inside_inline);
        }
    }
    finder(doc, false, false);
}

// ---------------------------------------------------------------------------
// list_items.go — MoveListItems
// ---------------------------------------------------------------------------

/// `domutils.MoveListItems` — moves non-"li" nodes into the previous "li"
/// nodes.
pub fn move_list_items(n: &Handle) {
    let is_list = n.borrow().node_type == NodeType::Element
        && (n.borrow().data == "ol" || n.borrow().data == "ul");
    if is_list {
        let mut previous_li: Option<Handle> = None;

        // Collect children to avoid modifying the slice while iterating.
        let children = all_child_nodes(n);

        for child in &children {
            let is_element = child.borrow().node_type == NodeType::Element;
            if is_element && child.borrow().data == "li" {
                previous_li = Some(child.clone());
            } else if child.borrow().node_type == NodeType::Text
                && child.borrow().data.trim().is_empty()
            {
                // Skip the node, probably just formatting of code.
            } else {
                // We expect that inside an "ol"/"ul" there are *only* "li"
                // nodes. But sometimes that is not the case...
                if let Some(prev_li) = &previous_li {
                    // There is a previous "li" node, so we move this content
                    // into the other "li" node.
                    remove_child(n, child);
                    append_child(prev_li, child.clone());
                } else {
                    // There is no previous "li" node, so we wrap this node
                    // with its own "li" node.
                    let new_node = new_element("li");
                    previous_li = Some(wrap_node(child, new_node));
                }
            }
        }
    }

    for c in all_child_nodes(n) {
        move_list_items(&c);
    }
}

// ---------------------------------------------------------------------------
// list_end_comment.go — AddListEndComments
// ---------------------------------------------------------------------------

/// `domutils.nameIsList`.
fn name_is_list(node: &Handle) -> bool {
    let name = node_name(node);
    name == "ul" || name == "ol"
}

/// `domutils.insertComment`.
fn insert_comment(list_node: &Handle) {
    let comment = new_comment(LIST_END_COMMENT_DATA);
    if let Some(p) = dom::parent(list_node) {
        insert_before(&p, comment, next_sibling(list_node).as_ref());
    }
}

/// `domutils.nextNameIsList`.
fn next_name_is_list(start_node: &Handle) -> bool {
    let mut node = get_next_neighbor_node_excluding_own_child(start_node);
    while let Some(n) = node {
        let name = node_name(&n);
        if name == "ul" || name == "ol" {
            return true;
        }
        if name == "li" {
            return false;
        }
        if name == "#comment" && n.borrow().data == LIST_END_COMMENT_DATA {
            return false;
        }
        // If there is any text between two lists they are automatically not
        // connected anymore.
        if n.borrow().node_type == NodeType::Text {
            return false;
        }
        if name == "hr" {
            // A divider already separates two lists...
            return false;
        }
        node = get_next_neighbor_node(&n);
    }
    false
}

/// `domutils.AddListEndComments`.
pub fn add_list_end_comments(doc: &Handle) {
    let mut node = Some(doc.clone());
    while let Some(n) = node {
        if name_is_list(&n) && next_name_is_list(&n) {
            insert_comment(&n);
        }
        node = get_next_neighbor_element(&n);
    }
}

// ---------------------------------------------------------------------------
// span.go — RenameFakeSpans
// ---------------------------------------------------------------------------

/// `domutils.isFakeSpan`.
fn is_fake_span(node: &Handle) -> bool {
    if node_name(node) != "span" {
        return false;
    }

    fn contains_block(node: &Handle) -> bool {
        if name_is_block_node(&node_name(node)) {
            return true;
        }
        all_child_nodes(node).iter().any(contains_block)
    }

    contains_block(node)
}

/// `domutils.RenameFakeSpans` — rename all "span" nodes to "div" if any
/// block element is found as a child.
pub fn rename_fake_spans(doc: &Handle) {
    fn finder(node: &Handle) {
        if is_fake_span(node) {
            node.borrow_mut().data = "div".to_string();
        }
        for child in all_child_nodes(node) {
            finder(&child);
        }
    }
    finder(doc);
}
