//! Port of `pkg/tui/components/latex`: renders supported LaTeX math
//! expressions as terminal-friendly Unicode text.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::ansi::string_width;

const SYMBOLS: &[(&str, &str)] = &[
    ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ϵ"), ("varepsilon", "ε"), ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("vartheta", "ϑ"), ("iota", "ι"), ("kappa", "κ"), ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"), ("pi", "π"), ("rho", "ρ"), ("sigma", "σ"), ("tau", "τ"), ("upsilon", "υ"), ("phi", "ϕ"), ("varphi", "φ"), ("chi", "χ"), ("psi", "ψ"), ("omega", "ω"),
    ("Gamma", "Γ"), ("Delta", "Δ"), ("Theta", "Θ"), ("Lambda", "Λ"), ("Xi", "Ξ"), ("Pi", "Π"), ("Sigma", "Σ"), ("Phi", "Φ"), ("Psi", "Ψ"), ("Omega", "Ω"),
    ("pm", "±"), ("mp", "∓"), ("times", "×"), ("div", "÷"), ("cdot", "·"), ("ast", "∗"), ("star", "⋆"), ("circ", "∘"), ("bullet", "•"), ("oplus", "⊕"), ("ominus", "⊖"), ("otimes", "⊗"), ("oslash", "⊘"), ("odot", "⊙"),
    ("cap", "∩"), ("cup", "∪"), ("bigcap", "⋂"), ("bigcup", "⋃"), ("bigwedge", "⋀"), ("bigvee", "⋁"), ("setminus", "∖"), ("in", "∈"), ("notin", "∉"), ("ni", "∋"), ("subset", "⊂"), ("supset", "⊃"), ("subseteq", "⊆"), ("supseteq", "⊇"),
    ("le", "≤"), ("leq", "≤"), ("leqslant", "≤"), ("ge", "≥"), ("geq", "≥"), ("geqslant", "≥"), ("ne", "≠"), ("neq", "≠"), ("equiv", "≡"), ("approx", "≈"), ("sim", "∼"), ("simeq", "≃"), ("cong", "≅"), ("propto", "∝"), ("parallel", "∥"), ("perp", "⊥"), ("mid", "∣"),
    ("forall", "∀"), ("exists", "∃"), ("nexists", "∄"), ("neg", "¬"), ("land", "∧"), ("wedge", "∧"), ("lor", "∨"), ("vee", "∨"), ("to", "→"), ("rightarrow", "→"), ("longrightarrow", "→"), ("leftarrow", "←"), ("longleftarrow", "←"), ("gets", "←"), ("leftrightarrow", "↔"), ("mapsto", "↦"), ("Rightarrow", "⇒"), ("Leftarrow", "⇐"), ("Leftrightarrow", "⇔"), ("implies", "⇒"), ("iff", "⇔"),
    ("partial", "∂"), ("nabla", "∇"), ("int", "∫"), ("iint", "∬"), ("iiint", "∭"), ("oint", "∮"), ("sum", "∑"), ("prod", "∏"), ("coprod", "∐"), ("infty", "∞"), ("emptyset", "∅"), ("varnothing", "∅"), ("angle", "∠"), ("therefore", "∴"), ("because", "∵"), ("aleph", "ℵ"), ("hbar", "ℏ"), ("ell", "ℓ"),
    ("ldots", "…"), ("dots", "…"), ("cdots", "⋯"), ("vdots", "⋮"), ("ddots", "⋱"), ("langle", "⟨"), ("rangle", "⟩"), ("vert", "|"), ("lvert", "|"), ("rvert", "|"), ("Vert", "‖"), ("lVert", "‖"), ("rVert", "‖"), ("lbrace", "{"), ("rbrace", "}"), ("lfloor", "⌊"), ("rfloor", "⌋"), ("lceil", "⌈"), ("rceil", "⌉"), ("prime", "′"),
];
const SUPERSCRIPTS: &[(char, char)] = &[('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'), ('9', '⁹'), ('+', '⁺'), ('-', '⁻'), ('=', '⁼'), ('(', '⁽'), (')', '⁾'), ('a', 'ᵃ'), ('b', 'ᵇ'), ('c', 'ᶜ'), ('d', 'ᵈ'), ('e', 'ᵉ'), ('f', 'ᶠ'), ('g', 'ᵍ'), ('h', 'ʰ'), ('i', 'ⁱ'), ('j', 'ʲ'), ('k', 'ᵏ'), ('l', 'ˡ'), ('m', 'ᵐ'), ('n', 'ⁿ'), ('o', 'ᵒ'), ('p', 'ᵖ'), ('r', 'ʳ'), ('s', 'ˢ'), ('t', 'ᵗ'), ('u', 'ᵘ'), ('v', 'ᵛ'), ('w', 'ʷ'), ('x', 'ˣ'), ('y', 'ʸ'), ('z', 'ᶻ')];
const SUBSCRIPTS: &[(char, char)] = &[('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'), ('9', '₉'), ('+', '₊'), ('-', '₋'), ('=', '₌'), ('(', '₍'), (')', '₎'), ('a', 'ₐ'), ('e', 'ₑ'), ('h', 'ₕ'), ('i', 'ᵢ'), ('j', 'ⱼ'), ('k', 'ₖ'), ('l', 'ₗ'), ('m', 'ₘ'), ('n', 'ₙ'), ('o', 'ₒ'), ('p', 'ₚ'), ('r', 'ᵣ'), ('s', 'ₛ'), ('t', 'ₜ'), ('u', 'ᵤ'), ('v', 'ᵥ'), ('x', 'ₓ')];
const BLACKBOARD: &[(char, char)] = &[('C', 'ℂ'), ('H', 'ℍ'), ('N', 'ℕ'), ('P', 'ℙ'), ('Q', 'ℚ'), ('R', 'ℝ'), ('Z', 'ℤ')];

const RELATIONS: &str = "le leq leqslant ge geq geqslant ne neq equiv approx sim simeq cong propto parallel perp mid in notin ni subset supset subseteq supseteq to rightarrow longrightarrow leftarrow longleftarrow gets leftrightarrow mapsto Rightarrow Leftarrow Leftrightarrow implies iff";
const OPERATORS: &str = "arccos arcsin arctan arg cos cosh cot coth csc deg det dim exp gcd hom inf ker lg lim liminf limsup ln log max min Pr sec sin sinh sup tan tanh";
const WRAPPERS: &str = "emph mathcal mathbf mathfrak mathit mathrm mathnormal mathscr mathsf mathtt mathup mbox overbrace pmb smash substack text textbf textit textmd textnormal textrm textsc textsf textsl texttt textup underbrace bm boldsymbol";
const SPACING: &str = ", : ; space > enspace enskip medspace quad qquad thickspace thinspace";
const IGNORED: &str = "displaystyle limits nolimits scriptstyle scriptscriptstyle textstyle big Big bigg Bigg bigl Bigl biggl Biggl bigr Bigr biggr Biggr";
const ALIGNED_ENVS: &str =
    "aligned align align* alignedat alignat alignat* gather gathered multline multline* split";
const MATRIX_ENVS: &str = "array matrix smallmatrix pmatrix bmatrix Bmatrix vmatrix Vmatrix";

const NEGATIONS: &[(&str, &str)] = &[
    ("=", "≠"),
    ("∈", "∉"),
    ("≤", "≰"),
    ("≥", "≱"),
    ("⊂", "⊄"),
    ("⊆", "⊈"),
    ("→", "↛"),
];

const ACCENTS: &[(&str, &str)] = &[
    ("acute", "\u{0301}"),
    ("bar", "\u{0305}"),
    ("breve", "\u{0306}"),
    ("check", "\u{030C}"),
    ("ddot", "\u{0308}"),
    ("dot", "\u{0307}"),
    ("grave", "\u{0300}"),
    ("hat", "\u{0302}"),
    ("overline", "\u{0305}"),
    ("overrightarrow", "\u{20D7}"),
    ("tilde", "\u{0303}"),
    ("underline", "\u{0332}"),
    ("vec", "\u{20D7}"),
    ("widehat", "\u{0302}"),
    ("widetilde", "\u{0303}"),
];

/// Padding placeholder inside matrices; survives `normalize` (not whitespace).
const PAD: char = '\u{f002}';
const OP_OPEN: char = '\u{f004}';
const OP_CLOSE: char = '\u{f005}';

struct Tables {
    symbols: HashMap<&'static str, &'static str>,
    relations: HashSet<&'static str>,
    operators: HashSet<&'static str>,
    wrappers: HashSet<&'static str>,
    spacing: HashSet<&'static str>,
    ignored: HashSet<&'static str>,
    aligned: HashSet<&'static str>,
    matrix: HashSet<&'static str>,
    superscripts: HashMap<char, char>,
    subscripts: HashMap<char, char>,
    blackboard: HashMap<char, char>,
    re_split_rows: Regex,
    re_script_ops: Regex,
    re_relation: Regex,
    re_numeric: Regex,
    re_simple: Regex,
    re_letters: Regex,
}

fn set(values: &'static str) -> HashSet<&'static str> {
    values.split_whitespace().collect()
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables {
        symbols: SYMBOLS.iter().copied().collect(),
        relations: set(RELATIONS),
        operators: set(OPERATORS),
        wrappers: set(WRAPPERS),
        spacing: set(SPACING),
        ignored: set(IGNORED),
        aligned: set(ALIGNED_ENVS),
        matrix: set(MATRIX_ENVS),
        superscripts: SUPERSCRIPTS.iter().copied().collect(),
        subscripts: SUBSCRIPTS.iter().copied().collect(),
        blackboard: BLACKBOARD.iter().copied().collect(),
        re_split_rows: Regex::new(r"\\\\(?:\[[^\]\n]*\])?").unwrap(),
        // Go's RE2 `\s` is ASCII [\t\n\f\r ]; spell it out so Rust's
        // Unicode-aware `\s` does not widen the match.
        re_script_ops: Regex::new(r"[\t\n\f\r ]*([=+\-])[\t\n\f\r ]*").unwrap(),
        re_relation: Regex::new(r"[\t\n\f\r ]*([=<>])[\t\n\f\r ]*").unwrap(),
        re_numeric: Regex::new(r"^[\p{N}.]+$").unwrap(),
        re_simple: Regex::new(r"^[\p{L}\p{Nd}.]+$").unwrap(),
        re_letters: Regex::new(r"^\p{L}*$").unwrap(),
    })
}

/// Renders `source`, returning `None` for unsupported or malformed syntax.
pub fn render(source: &str, display: bool) -> Option<String> {
    let mut p = Parser::new(source, display);
    let result = p.sequence(0);
    if !p.ok || p.pos != source.len() {
        return None;
    }
    Some(normalize(&result).replace(PAD, " "))
}

/// Go's `unicode.IsSpace(rune(byte))`, restricted to ASCII. Go also treats
/// the bytes 0x85 and 0xA0 as spaces, which splits multi-byte characters;
/// see the Deviations section in docs/port/tui.md.
fn is_space_byte(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

struct Parser<'a> {
    source: &'a str,
    pos: usize,
    ok: bool,
    display: bool,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, display: bool) -> Self {
        Self {
            source,
            pos: 0,
            ok: true,
            display,
        }
    }

    fn bytes(&self) -> &'a [u8] {
        self.source.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.pos).copied()
    }

    fn sequence(&mut self, end: u8) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if end != 0 && c == end {
                self.pos += 1;
                return out;
            }
            match c {
                b'}' => {
                    self.ok = false;
                    return out;
                }
                b'{' => {
                    self.pos += 1;
                    let inner = self.sequence(b'}');
                    out.push_str(&inner);
                }
                b'\\' => {
                    let cmd = self.command();
                    out.push_str(&cmd);
                }
                b'^' | b'_' => {
                    self.pos += 1;
                    let value = self.argument();
                    let trimmed = out.trim_end().len();
                    out.truncate(trimmed);
                    out.push_str(&script(&value, c == b'_'));
                }
                b'=' | b'<' | b'>' => {
                    out.push(' ');
                    out.push(c as char);
                    out.push(' ');
                    self.pos += 1;
                }
                b'&' => self.pos += 1,
                b'~' => {
                    out.push(' ');
                    self.pos += 1;
                }
                _ if is_space_byte(c) => {
                    while self.peek().is_some_and(is_space_byte) {
                        self.pos += 1;
                    }
                    out.push(' ');
                }
                _ => {
                    let ch = self.source[self.pos..].chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        if end != 0 {
            self.ok = false;
        }
        out
    }

    fn command(&mut self) -> String {
        let t = tables();
        self.pos += 1;
        let Some(first) = self.peek() else {
            self.ok = false;
            return String::new();
        };
        let start = self.pos;
        if first.is_ascii_alphabetic() {
            while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
                self.pos += 1;
            }
        } else {
            // Go advances one byte; advancing one char keeps slices valid and
            // still yields an unknown command for non-ASCII input.
            self.pos += self.source[self.pos..].chars().next().unwrap().len_utf8();
        }
        let cmd = &self.source[start..self.pos];
        if cmd == "\\" {
            return "\n".into();
        }
        if cmd == " " || t.spacing.contains(cmd) {
            return " ".into();
        }
        if t.ignored.contains(cmd) {
            return String::new();
        }
        match cmd {
            "{" | "}" | "$" | "%" | "#" | "_" | "&" => return cmd.into(),
            "!" => return "\0".into(),
            "|" => return "‖".into(),
            "left" | "middle" | "right" => {
                if self.peek() == Some(b'.') {
                    self.pos += 1;
                }
                return String::new();
            }
            _ => {}
        }
        if let Some(symbol) = t.symbols.get(cmd) {
            if t.relations.contains(cmd) || cmd == "times" || cmd == "cdot" {
                return format!(" {symbol} ");
            }
            return (*symbol).into();
        }
        if t.operators.contains(cmd) {
            return format!("{OP_OPEN}{cmd}{OP_CLOSE}");
        }
        match cmd {
            "frac" | "dfrac" | "tfrac" => {
                let n = normalize(&self.argument());
                let d = normalize(&self.argument());
                if self.display && cmd != "tfrac" {
                    return stack_fraction(&n, &d);
                }
                return fraction(&n, &d);
            }
            "sqrt" => {
                let degree = self.optional();
                let value = normalize(&self.argument());
                let root = match degree.as_deref() {
                    Some("3") => "∛".to_string(),
                    Some("4") => "∜".to_string(),
                    Some(d) if d != "2" => script(d, false) + "√",
                    _ => "√".to_string(),
                };
                if simple(&value) {
                    return root + &value;
                }
                return format!("{root}({value})");
            }
            "boxed" | "fbox" => return format!("[{}]", self.argument().trim()),
            "binom" | "dbinom" | "tbinom" => {
                let n = normalize(&self.argument());
                let k = normalize(&self.argument());
                return format!("({n} choose {k})");
            }
            "mathbb" => {
                return self
                    .argument()
                    .chars()
                    .map(|r| *t.blackboard.get(&r).unwrap_or(&r))
                    .collect();
            }
            "operatorname" => {
                if self.peek() == Some(b'*') {
                    self.pos += 1;
                }
                return format!("{OP_OPEN}{}{OP_CLOSE}", normalize(&self.argument()));
            }
            "mod" | "bmod" => return " mod ".into(),
            "pmod" | "pod" => return format!(" (mod {})", normalize(&self.argument())),
            "overset" | "stackrel" => {
                let upper = self.argument();
                let value = self.argument();
                return value.trim().to_string() + &script(&upper, false);
            }
            "underset" => {
                let lower = self.argument();
                let value = self.argument();
                return value.trim().to_string() + &script(&lower, true);
            }
            "begin" => return self.environment(),
            "not" => {
                let value = self.argument();
                let value = value.trim();
                if let Some((_, n)) = NEGATIONS.iter().find(|(k, _)| *k == value) {
                    return format!(" {n} ");
                }
                return format!("{value}\u{0338}");
            }
            _ => {}
        }
        if t.wrappers.contains(cmd) {
            return self.argument();
        }
        if let Some((_, accent)) = ACCENTS.iter().find(|(k, _)| *k == cmd) {
            let value = self.argument();
            if value.chars().count() == 1 {
                return value + accent;
            }
            return format!("{cmd}({value})");
        }
        self.ok = false;
        format!("\\{cmd}")
    }

    fn argument(&mut self) -> String {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
        match self.peek() {
            None => {
                self.ok = false;
                String::new()
            }
            Some(b'{') => {
                self.pos += 1;
                self.sequence(b'}')
            }
            Some(b'\\') => self.command(),
            Some(_) => {
                let ch = self.source[self.pos..].chars().next().unwrap();
                self.pos += ch.len_utf8();
                ch.to_string()
            }
        }
    }

    fn optional(&mut self) -> Option<String> {
        while self.peek().is_some_and(is_space_byte) {
            self.pos += 1;
        }
        if self.peek() != Some(b'[') {
            return None;
        }
        let Some(end) = self.source[self.pos + 1..].find(']') else {
            self.ok = false;
            return None;
        };
        let value = &self.source[self.pos + 1..self.pos + 1 + end];
        self.pos += end + 2;
        Some(normalize(value))
    }

    fn raw_group(&mut self) -> Option<&'a str> {
        while self.peek().is_some_and(is_space_byte) {
            self.pos += 1;
        }
        if self.peek() != Some(b'{') {
            self.ok = false;
            return None;
        }
        let b = self.bytes();
        let start = self.pos + 1;
        let mut depth = 1;
        self.pos += 1;
        while self.pos < b.len() {
            match b[self.pos] {
                b'\\' => {
                    self.pos += 2.min(b.len() - self.pos);
                    continue;
                }
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let v = &self.source[start..self.pos];
                        self.pos += 1;
                        return Some(v);
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.ok = false;
        None
    }

    fn environment(&mut self) -> String {
        let t = tables();
        let Some(env) = self.raw_group() else {
            return String::new();
        };
        let marker = format!("\\end{{{env}}}");
        let Some(offset) = self.source[self.pos..].find(&marker) else {
            self.ok = false;
            return String::new();
        };
        let body = &self.source[self.pos..self.pos + offset];
        self.pos += offset + marker.len();
        if matches!(env, "equation" | "equation*" | "displaymath") {
            return self.nested(body);
        }
        let rows: Vec<&str> = t.re_split_rows.split(body).collect();
        if t.aligned.contains(env) {
            let out: Vec<String> = rows
                .iter()
                .filter_map(|row| {
                    let v = self.nested(&row.replace('&', "")).trim().to_string();
                    (!v.is_empty()).then_some(v)
                })
                .collect();
            return out.join("\n");
        }
        if env == "cases" || env == "cases*" {
            let mut out = Vec::with_capacity(rows.len());
            for (i, row) in rows.iter().enumerate() {
                let cells: Vec<&str> = row.split('&').collect();
                let value = self.nested(cells[0]).trim().to_string();
                let mut condition = String::new();
                if cells.len() > 1 {
                    condition = self.nested(cells[1]).trim().to_string();
                }
                let mut delim = "⎨";
                if i == 0 {
                    delim = "⎧";
                }
                if i == rows.len() - 1 {
                    delim = "⎩";
                }
                if !condition.is_empty() && !starts_with_condition_word(&condition) {
                    condition = format!("if {condition}");
                }
                out.push(format!("{delim} {value} {condition}"));
            }
            return out.join("\n").trim().to_string();
        }
        if t.matrix.contains(env) {
            return self.matrix(env, body);
        }
        self.ok = false;
        body.to_string()
    }

    fn nested(&mut self, source: &str) -> String {
        let mut child = Parser::new(source, self.display);
        let v = child.sequence(0);
        if !child.ok || child.pos != source.len() {
            self.ok = false;
            return source.to_string();
        }
        normalize(&v)
    }

    fn matrix(&mut self, env: &str, body: &str) -> String {
        let rows: Vec<&str> = tables().re_split_rows.split(body).collect();
        let mut cells: Vec<Vec<String>> = Vec::with_capacity(rows.len());
        let mut widths: Vec<usize> = Vec::new();
        for row in rows {
            let mut parts = Vec::new();
            for (i, part) in row.split('&').enumerate() {
                let v = self.nested(part).trim().to_string();
                if i >= widths.len() {
                    widths.push(0);
                }
                widths[i] = widths[i].max(string_width(&v));
                parts.push(v);
            }
            cells.push(parts);
        }
        let n = cells.len();
        let pad2: String = [PAD, PAD].iter().collect();
        let lines: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let parts: Vec<String> = widths
                    .iter()
                    .enumerate()
                    .map(|(j, &w)| {
                        let v = row.get(j).map(String::as_str).unwrap_or("");
                        let fill = w.saturating_sub(string_width(v));
                        format!("{v}{}", PAD.to_string().repeat(fill))
                    })
                    .collect();
                let mut content = parts.join(&pad2);
                let (left, right) = match env {
                    "pmatrix" => matrix_delims(i, n, "⎛⎜⎝", "⎞⎟⎠"),
                    "bmatrix" => matrix_delims(i, n, "⎡⎢⎣", "⎤⎥⎦"),
                    "Bmatrix" => matrix_delims(i, n, "⎧⎨⎩", "⎫⎬⎭"),
                    "vmatrix" => ('│'.to_string(), '│'.to_string()),
                    "Vmatrix" => ('║'.to_string(), '║'.to_string()),
                    _ => (String::new(), String::new()),
                };
                if !left.is_empty() {
                    content = format!("{left} {content} {right}");
                }
                content.trim_end_matches(' ').to_string()
            })
            .collect();
        lines.join("\n")
    }
}

/// `(?i)^(if|when|for|otherwise)\b` with Go's ASCII word boundary.
fn starts_with_condition_word(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    ["if", "when", "for", "otherwise"].iter().any(|w| {
        lower.starts_with(w)
            && !lower.as_bytes().get(w.len()).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    })
}

fn matrix_delims(i: usize, n: usize, left: &str, right: &str) -> (String, String) {
    let idx = if i == 0 {
        0
    } else if i == n - 1 {
        2
    } else {
        1
    };
    (
        left.chars().nth(idx).unwrap().to_string(),
        right.chars().nth(idx).unwrap().to_string(),
    )
}

fn simple(s: &str) -> bool {
    tables().re_simple.is_match(s)
}

fn fraction(n: &str, d: &str) -> String {
    let nn = if !simple(n) && n.chars().count() > 1 {
        format!("({n})")
    } else {
        n.to_string()
    };
    let denominator_is_simple = tables().re_numeric.is_match(d) || d.chars().count() == 1;
    let dd = if denominator_is_simple {
        d.to_string()
    } else {
        format!("({d})")
    };
    format!("{nn}/{dd}")
}

fn stack_fraction(n: &str, d: &str) -> String {
    let w = string_width(n).max(string_width(d));
    format!("{}\n{}\n{}", center(n, w), "─".repeat(w), center(d, w))
}

fn center(s: &str, w: usize) -> String {
    let pad = w.saturating_sub(string_width(s));
    format!("{}{s}{}", " ".repeat(pad / 2), " ".repeat(pad - pad / 2))
}

fn script(value: &str, sub: bool) -> String {
    let t = tables();
    let value = normalize(value);
    let value = value.trim();
    let value = t.re_script_ops.replace_all(value, "$1");
    let (table, prefix) = if sub {
        (&t.subscripts, "_")
    } else {
        (&t.superscripts, "^")
    };
    let mut b = String::new();
    for r in value.chars() {
        match table.get(&r) {
            Some(mapped) => b.push(*mapped),
            None => {
                if value.chars().count() == 1 || (sub && t.re_letters.is_match(&value)) {
                    return format!("{prefix}{value}");
                }
                return format!("{prefix}({value})");
            }
        }
    }
    b
}

fn normalize(s: &str) -> String {
    let t = tables();
    let s: String = s
        .chars()
        .filter(|&c| c != '\0' && c != OP_OPEN && c != OP_CLOSE)
        .collect();
    let lines: Vec<String> = s
        .split('\n')
        .map(|line| {
            let joined = line.split_whitespace().collect::<Vec<_>>().join(" ");
            t.re_relation.replace_all(&joined, " $1 ").into_owned()
        })
        .collect();
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests;
