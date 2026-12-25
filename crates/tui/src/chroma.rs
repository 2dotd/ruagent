//! Subset of `github.com/alecthomas/chroma/v2` style handling: token types
//! with their numeric hierarchy, style entries parsed from the
//! "#fg bg:#bg bold" mini-language, and `Style.Get` inheritance.

use std::collections::HashMap;

/// `chroma.TokenType`: categories are multiples of 1000, sub-categories of 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TokenType(pub i32);

#[allow(non_upper_case_globals)]
impl TokenType {
    pub const Background: TokenType = TokenType(-1);
    pub const Error: TokenType = TokenType(-11);
    pub const Other: TokenType = TokenType(-12);
    pub const None: TokenType = TokenType(-13);
    pub const Keyword: TokenType = TokenType(1000);
    pub const KeywordConstant: TokenType = TokenType(1001);
    pub const KeywordDeclaration: TokenType = TokenType(1002);
    pub const KeywordNamespace: TokenType = TokenType(1003);
    pub const KeywordPseudo: TokenType = TokenType(1004);
    pub const KeywordReserved: TokenType = TokenType(1005);
    pub const KeywordType: TokenType = TokenType(1006);
    pub const Name: TokenType = TokenType(2000);
    pub const NameAttribute: TokenType = TokenType(2001);
    pub const NameClass: TokenType = TokenType(2002);
    pub const NameConstant: TokenType = TokenType(2003);
    pub const NameDecorator: TokenType = TokenType(2004);
    pub const NameEntity: TokenType = TokenType(2005);
    pub const NameException: TokenType = TokenType(2006);
    pub const NameKeyword: TokenType = TokenType(2007);
    pub const NameLabel: TokenType = TokenType(2008);
    pub const NameNamespace: TokenType = TokenType(2009);
    pub const NameOperator: TokenType = TokenType(2010);
    pub const NameOther: TokenType = TokenType(2011);
    pub const NamePseudo: TokenType = TokenType(2012);
    pub const NameProperty: TokenType = TokenType(2013);
    pub const NameTag: TokenType = TokenType(2014);
    pub const NameBuiltin: TokenType = TokenType(2100);
    pub const NameBuiltinPseudo: TokenType = TokenType(2101);
    pub const NameVariable: TokenType = TokenType(2200);
    pub const NameFunction: TokenType = TokenType(2300);
    pub const Literal: TokenType = TokenType(3000);
    pub const LiteralString: TokenType = TokenType(3100);
    pub const LiteralStringDoc: TokenType = TokenType(3107);
    pub const LiteralStringEscape: TokenType = TokenType(3109);
    pub const LiteralStringRegex: TokenType = TokenType(3114);
    pub const LiteralNumber: TokenType = TokenType(3200);
    pub const Operator: TokenType = TokenType(4000);
    pub const OperatorWord: TokenType = TokenType(4001);
    pub const Punctuation: TokenType = TokenType(5000);
    pub const Comment: TokenType = TokenType(6000);
    pub const CommentPreproc: TokenType = TokenType(6100);
    pub const Generic: TokenType = TokenType(7000);
    pub const GenericDeleted: TokenType = TokenType(7001);
    pub const GenericEmph: TokenType = TokenType(7002);
    pub const GenericHeading: TokenType = TokenType(7004);
    pub const GenericInserted: TokenType = TokenType(7005);
    pub const GenericStrong: TokenType = TokenType(7008);
    pub const GenericSubheading: TokenType = TokenType(7009);
    pub const Text: TokenType = TokenType(8000);
    pub const TextWhitespace: TokenType = TokenType(8001);

    /// Go integer division truncates toward zero, as Rust's does.
    pub fn category(self) -> TokenType {
        TokenType(self.0 / 1000 * 1000)
    }

    pub fn sub_category(self) -> TokenType {
        TokenType(self.0 / 100 * 100)
    }
}

/// `chroma.Trilean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Trilean {
    #[default]
    Pass,
    Yes,
    No,
}

/// `chroma.StyleEntry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StyleEntry {
    pub colour: Option<(u8, u8, u8)>,
    pub background: Option<(u8, u8, u8)>,
    pub border: Option<(u8, u8, u8)>,
    pub bold: Trilean,
    pub italic: Trilean,
    pub underline: Trilean,
    pub no_inherit: bool,
}

impl StyleEntry {
    pub fn is_zero(&self) -> bool {
        *self == StyleEntry::default()
    }

    /// Fills unset fields from `ancestors`, last ancestor first.
    pub fn inherit(&self, ancestors: &[StyleEntry]) -> StyleEntry {
        let mut out = *self;
        for a in ancestors.iter().rev() {
            if out.no_inherit {
                return out;
            }
            out.colour = out.colour.or(a.colour);
            out.background = out.background.or(a.background);
            out.border = out.border.or(a.border);
            if out.bold == Trilean::Pass {
                out.bold = a.bold;
            }
            if out.italic == Trilean::Pass {
                out.italic = a.italic;
            }
            if out.underline == Trilean::Pass {
                out.underline = a.underline;
            }
        }
        out
    }
}

/// `chroma.ParseColour` for "#rgb" and "#rrggbb".
fn parse_colour(s: &str) -> Option<(u8, u8, u8)> {
    match crate::lipgloss::color(s) {
        crate::lipgloss::Color::Rgb(r, g, b) if s.starts_with('#') => Some((r, g, b)),
        _ => None,
    }
}

/// `chroma.ParseStyleEntry`.
pub fn parse_style_entry(entry: &str) -> Result<StyleEntry, String> {
    let mut out = StyleEntry::default();
    for part in entry.split_whitespace() {
        match part {
            "italic" => out.italic = Trilean::Yes,
            "noitalic" => out.italic = Trilean::No,
            "bold" => out.bold = Trilean::Yes,
            "nobold" => out.bold = Trilean::No,
            "underline" => out.underline = Trilean::Yes,
            "nounderline" => out.underline = Trilean::No,
            "inherit" => out.no_inherit = false,
            "noinherit" => out.no_inherit = true,
            "bg:" => out.background = None,
            _ if part.starts_with("bg:#") => {
                out.background =
                    Some(parse_colour(&part[3..]).ok_or(format!("invalid background colour {part:?}"))?)
            }
            _ if part.starts_with("border:#") => {
                out.border = Some(parse_colour(&part[7..]).ok_or(format!("invalid border colour {part:?}"))?)
            }
            _ if part.starts_with('#') => {
                out.colour = Some(parse_colour(part).ok_or(format!("invalid colour {part:?}"))?)
            }
            _ => return Err(format!("unknown style element {part:?}")),
        }
    }
    Ok(out)
}

/// `chroma.Style` built with `chroma.NewStyle(name, entries)`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Style {
    pub name: String,
    entries: HashMap<TokenType, StyleEntry>,
}

impl Style {
    /// `chroma.NewStyle`.
    pub fn new(name: &str, entries: &[(TokenType, String)]) -> Result<Style, String> {
        let mut map = HashMap::new();
        for (t, descriptor) in entries {
            let entry = parse_style_entry(descriptor).map_err(|e| format!("invalid entry for {t:?}: {e}"))?;
            map.insert(*t, entry);
        }
        Ok(Style {
            name: name.to_string(),
            entries: map,
        })
    }

    fn raw(&self, t: TokenType) -> StyleEntry {
        self.entries.get(&t).copied().unwrap_or_default()
    }

    /// `Style.Get`: the entry with background, text, category and
    /// sub-category inherited.
    pub fn get(&self, t: TokenType) -> StyleEntry {
        self.raw(t).inherit(&[
            self.raw(TokenType::Background),
            self.raw(TokenType::Text),
            self.raw(t.category()),
            self.raw(t.sub_category()),
        ])
    }
}
