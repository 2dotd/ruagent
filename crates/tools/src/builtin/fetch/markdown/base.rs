//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2/plugin/base`
//! (`base.go`) — the non-commonmark rules: removing unwanted nodes, merging
//! adjacent text, collapsing whitespace, the `<` / `>` text-entity transform
//! and the final trim / unescape post-render passes.
//!
//! Fidelity notes:
//!
//! - `renderers.go` (`RenderAsHTML`, `RenderAsHTMLWrapper`,
//!   `RenderAsPlaintextWrapper`) is exported for library users but is not
//!   referenced by the base or commonmark plugins, so it is not ported.
//! - `preRenderRemove` uses Go's `defer finder(child)` trick inside the child
//!   loop, which visits children in *reverse* order; this port reproduces
//!   that with an explicit reversed snapshot (removals only ever touch the
//!   visited subtree, so the order is observable only through the snapshot).
//! - `handleTextTransform`'s `strings.NewReplacer("<", "&lt;", ">", "&gt;")`
//!   is a single left-to-right pass; chained `str::replace` calls are
//!   equivalent here because neither replacement contains `<` or `>`.

use crate::builtin::fetch::markdown::collapse;
use crate::builtin::fetch::markdown::converter::{
    Context, Converter, TagType, PRIORITY_EARLY, PRIORITY_LATE, PRIORITY_STANDARD,
};
use crate::builtin::fetch::markdown::dom::{self, Handle};
use crate::builtin::fetch::markdown::domutils;
use crate::builtin::fetch::markdown::textutils;

/// `base.Init` — registers everything the base plugin contributes.
pub fn init(conv: &mut Converter) {
    conv.register_tag_type("#comment", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("head", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("script", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("style", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("link", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("meta", TagType::Remove, PRIORITY_STANDARD);

    conv.register_tag_type("iframe", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("noscript", TagType::Remove, PRIORITY_STANDARD);

    conv.register_tag_type("input", TagType::Remove, PRIORITY_STANDARD);
    conv.register_tag_type("textarea", TagType::Remove, PRIORITY_STANDARD);

    conv.register_pre_renderer(pre_render_remove, PRIORITY_EARLY);
    // Note: The priority is low, so that collapse runs _after_ all the other
    // functions.
    conv.register_pre_renderer(pre_render_collapse, PRIORITY_LATE);

    conv.register_text_transformer(handle_text_transform, PRIORITY_STANDARD);

    conv.register_post_renderer(post_render_trim_content, PRIORITY_STANDARD);
    conv.register_post_renderer(post_render_unescape_content, PRIORITY_STANDARD + 20);
}

/// `base.preRenderRemove` — remove every node whose tag type is
/// [`TagType::Remove`], then merge the text nodes that were left adjacent.
fn pre_render_remove(ctx: &Context<'_>, doc: &Handle) {
    finder(ctx, doc);

    // After removing elements it can happen that we have two #text nodes
    // right next to each other. This would cause problems with the collapse
    // so we merge them together.
    domutils::merge_adjacent_text_nodes(doc);
}

/// The `finder` closure of `preRenderRemove`. Go defers every child call
/// inside the loop, so children run LIFO (last child first).
fn finder(ctx: &Context<'_>, node: &Handle) {
    let name = dom::node_name(node);

    if ctx.get_tag_type(&name) == Some(TagType::Remove) {
        dom::remove_node(node);
        return;
    }

    // Snapshot first: Go's loop captures all child pointers before the
    // deferred removals run.
    let children = dom::all_child_nodes(node);
    for child in children.iter().rev() {
        finder(ctx, child);
    }
}

/// `base.preRenderCollapse` — collapse whitespace, treating registered block
/// tag types (and the fallback block-node table) as block boundaries.
fn pre_render_collapse(ctx: &Context<'_>, doc: &Handle) {
    collapse::collapse(doc, &|node: &Handle| {
        let tag_name = dom::node_name(node);
        match ctx.get_tag_type(&tag_name) {
            Some(tag_type) => tag_type == TagType::Block,
            None => dom::name_is_block_node(&tag_name),
        }
    });
}

/// `base.handleTextTransform` — escape `<` and `>` as character entities
/// (but deliberately *not* `&`), then run the markdown escaping.
fn handle_text_transform(ctx: &Context<'_>, content: &str) -> String {
    // We are not using `html.EscapeString` because we care about fewer
    // characters; "&" is completely fine in most cases.
    let replaced = content.replace('<', "&lt;").replace('>', "&gt;");

    // Go: `string(ctx.EscapeContent([]byte(content)))` — no UTF-8 validation,
    // but escaping preserves validity, so the lossy round-trip cannot alter
    // the bytes.
    String::from_utf8_lossy(&ctx.escape_content(replaced.as_bytes())).into_owned()
}

/// `base.postRenderTrimContent` — strip surrounding whitespace and collapse
/// excessive newlines / hard line breaks.
fn post_render_trim_content(_ctx: &Context<'_>, result: &[u8]) -> Vec<u8> {
    // Remove whitespace from the beginning & end.
    let mut result = textutils::trim_space(result).to_vec();

    // Remove too many newlines.
    result = textutils::trim_consecutive_newlines(&result);
    result = textutils::trim_unnecessary_hard_line_breaks(&result);

    result
}

/// `base.postRenderUnescapeContent` — resolve the escaping placeholders.
fn post_render_unescape_content(ctx: &Context<'_>, result: &[u8]) -> Vec<u8> {
    ctx.un_escape_content(result)
}
