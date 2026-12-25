//! Subset of `charm.land/glamour/v2/ansi` style types that
//! `styles.MarkdownStyle` fills in and the markdown renderer reads. Only the
//! fields docker-agent sets are present.

/// `ansi.StylePrimitive`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StylePrimitive {
    pub block_prefix: String,
    pub block_suffix: String,
    pub prefix: String,
    pub suffix: String,
    pub color: Option<String>,
    pub background_color: Option<String>,
    pub underline: Option<bool>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub crossed_out: Option<bool>,
    pub faint: Option<bool>,
    pub inverse: Option<bool>,
    pub blink: Option<bool>,
    pub format: String,
}

/// `ansi.StyleBlock`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyleBlock {
    pub primitive: StylePrimitive,
    pub indent: Option<u32>,
    pub margin: Option<u32>,
}

/// `ansi.StyleList`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyleList {
    pub block: StyleBlock,
    pub level_indent: u32,
}

/// `ansi.StyleTask`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyleTask {
    pub primitive: StylePrimitive,
    pub ticked: String,
    pub unticked: String,
}

/// `ansi.Chroma`: per-token code block styles.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Chroma {
    pub text: StylePrimitive,
    pub error: StylePrimitive,
    pub comment: StylePrimitive,
    pub comment_preproc: StylePrimitive,
    pub keyword: StylePrimitive,
    pub keyword_reserved: StylePrimitive,
    pub keyword_namespace: StylePrimitive,
    pub keyword_type: StylePrimitive,
    pub operator: StylePrimitive,
    pub punctuation: StylePrimitive,
    pub name: StylePrimitive,
    pub name_builtin: StylePrimitive,
    pub name_tag: StylePrimitive,
    pub name_attribute: StylePrimitive,
    pub name_class: StylePrimitive,
    pub name_decorator: StylePrimitive,
    pub name_function: StylePrimitive,
    pub literal_number: StylePrimitive,
    pub literal_string: StylePrimitive,
    pub literal_string_escape: StylePrimitive,
    pub generic_deleted: StylePrimitive,
    pub generic_emph: StylePrimitive,
    pub generic_inserted: StylePrimitive,
    pub generic_strong: StylePrimitive,
    pub generic_subheading: StylePrimitive,
    pub background: StylePrimitive,
}

/// `ansi.StyleCodeBlock`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyleCodeBlock {
    pub block: StyleBlock,
    pub theme: String,
    pub chroma: Option<Chroma>,
}

/// `ansi.StyleConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyleConfig {
    pub document: StyleBlock,
    pub block_quote: StyleBlock,
    pub list: StyleList,
    pub heading: StyleBlock,
    pub h1: StyleBlock,
    pub h2: StyleBlock,
    pub h3: StyleBlock,
    pub h4: StyleBlock,
    pub h5: StyleBlock,
    pub h6: StyleBlock,
    pub strikethrough: StylePrimitive,
    pub emph: StylePrimitive,
    pub strong: StylePrimitive,
    pub horizontal_rule: StylePrimitive,
    pub item: StylePrimitive,
    pub enumeration: StylePrimitive,
    pub task: StyleTask,
    pub link: StylePrimitive,
    pub link_text: StylePrimitive,
    pub image: StylePrimitive,
    pub image_text: StylePrimitive,
    pub code: StyleBlock,
    pub code_block: StyleCodeBlock,
    pub table: StyleBlock,
    pub definition_description: StylePrimitive,
}
