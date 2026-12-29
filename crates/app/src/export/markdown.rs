//! Markdown to HTML for exported assistant messages: the port of the
//! goldmark parser `pkg/app/export` configures (`goldmark.New` with
//! `extension.GFM`, no `html.WithUnsafe`).
//!
//! No Markdown crate is a workspace dependency, so this renders the
//! CommonMark + GFM subset assistant replies use: ATX and setext headings,
//! paragraphs, fenced and indented code, block quotes, bullet/ordered/task
//! lists, thematic breaks, tables, emphasis, strong, strikethrough, code
//! spans, links, images, autolinks (incl. GFM bare URLs), and hard breaks.
//! Safe mode is goldmark's: raw HTML (block and inline) becomes
//! `<!-- raw HTML omitted -->`, and dangerous link destinations
//! (`javascript:`, `vbscript:`, `file:`, non-image `data:`) are emptied.
//! Edge cases of CommonMark's delimiter and list rules are simplified.

/// Go `markdown.Convert`.
pub(super) fn render(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    render_blocks(&lines, &mut out);
    out
}

const RAW_HTML_OMITTED: &str = "<!-- raw HTML omitted -->";

fn render_blocks(lines: &[&str], out: &mut String) {
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if indent >= 4 {
            // Indented code block.
            let mut code = Vec::new();
            while i < lines.len() && (lines[i].trim().is_empty() || indent_of(lines[i]) >= 4) {
                code.push(lines[i].get(4..).unwrap_or("").to_string());
                i += 1;
            }
            while code.last().is_some_and(|l| l.trim().is_empty()) {
                code.pop();
            }
            out.push_str("<pre><code>");
            for l in &code {
                out.push_str(&escape(l));
                out.push('\n');
            }
            out.push_str("</code></pre>\n");
            continue;
        }
        if let Some((fence, info)) = fence_open(trimmed) {
            i += 1;
            let mut code = String::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if t.starts_with(&fence)
                    && t.trim_end()
                        .chars()
                        .all(|c| c == fence.chars().next().unwrap_or('`'))
                {
                    i += 1;
                    break;
                }
                code.push_str(&escape(strip_indent(lines[i], indent)));
                code.push('\n');
                i += 1;
            }
            let lang = info.split_whitespace().next().unwrap_or("");
            if lang.is_empty() {
                out.push_str("<pre><code>");
            } else {
                out.push_str(&format!("<pre><code class=\"language-{}\">", escape(lang)));
            }
            out.push_str(&code);
            out.push_str("</code></pre>\n");
            continue;
        }
        if let Some((level, content)) = atx_heading(trimmed) {
            out.push_str(&format!("<h{level}>{}</h{level}>\n", inline(content)));
            i += 1;
            continue;
        }
        if is_thematic_break(trimmed) {
            out.push_str("<hr>\n");
            i += 1;
            continue;
        }
        if let Some(end) = html_block(lines, i) {
            out.push_str(RAW_HTML_OMITTED);
            out.push('\n');
            i = end;
            continue;
        }
        if trimmed.starts_with('>') {
            let mut inner = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() {
                let t = lines[i].trim_start();
                let content = t
                    .strip_prefix('>')
                    .map(|r| r.strip_prefix(' ').unwrap_or(r));
                inner.push(content.unwrap_or(t));
                i += 1;
            }
            out.push_str("<blockquote>\n");
            render_blocks(&inner, out);
            out.push_str("</blockquote>\n");
            continue;
        }
        if list_marker(trimmed).is_some() {
            i = render_list(lines, i, out);
            continue;
        }
        if i + 1 < lines.len() && is_table_delimiter(lines[i + 1]) && line.contains('|') {
            i = render_table(lines, i, out);
            continue;
        }

        // Paragraph, possibly a setext heading.
        let mut para = vec![trimmed];
        i += 1;
        let mut setext = None;
        while i < lines.len() {
            let t = lines[i].trim_start();
            if t.is_empty() {
                break;
            }
            let tt = t.trim_end();
            if !tt.is_empty() && tt.chars().all(|c| c == '=') {
                setext = Some(1);
                i += 1;
                break;
            }
            if !tt.is_empty() && tt.chars().all(|c| c == '-') && indent_of(lines[i]) < 4 {
                setext = Some(2);
                i += 1;
                break;
            }
            if fence_open(t).is_some()
                || atx_heading(t).is_some()
                || is_thematic_break(t)
                || t.starts_with('>')
                || html_block(lines, i).is_some()
                || list_marker(t).is_some_and(|m| !m.ordered || m.start == 1)
            {
                break;
            }
            para.push(t);
            i += 1;
        }
        let content = inline(&para.join("\n"));
        match setext {
            Some(level) => out.push_str(&format!("<h{level}>{content}</h{level}>\n")),
            None => out.push_str(&format!("<p>{content}</p>\n")),
        }
    }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn strip_indent(line: &str, n: usize) -> &str {
    let k = indent_of(line).min(n);
    &line[k..]
}

fn fence_open(t: &str) -> Option<(String, &str)> {
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|&x| x == c).count();
    if n < 3 {
        return None;
    }
    let info = t[n..].trim();
    if c == '`' && info.contains('`') {
        return None;
    }
    Some((c.to_string().repeat(n), info))
}

fn atx_heading(t: &str) -> Option<(usize, &str)> {
    let level = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut content = rest.trim();
    // A closing sequence of #s preceded by a space is not content.
    let without = content.trim_end_matches('#');
    if without.is_empty() || without.ends_with(' ') {
        content = without.trim_end();
    }
    Some((level, content))
}

fn is_thematic_break(t: &str) -> bool {
    let t = t.trim_end();
    let Some(c) = t.chars().next() else {
        return false;
    };
    if !matches!(c, '-' | '*' | '_') {
        return false;
    }
    t.chars().all(|x| x == c || x == ' ' || x == '\t') && t.chars().filter(|&x| x == c).count() >= 3
}

/// CommonMark HTML blocks (types 1, 2, 6, 7): the index after the block.
fn html_block(lines: &[&str], i: usize) -> Option<usize> {
    let t = lines[i].trim_start();
    if !t.starts_with('<') || indent_of(lines[i]) >= 4 {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    for tag in ["script", "pre", "style", "textarea"] {
        if lower.starts_with(&format!("<{tag}"))
            && lower[tag.len() + 1..]
                .chars()
                .next()
                .is_none_or(|c| c == '>' || c.is_whitespace())
        {
            let close = format!("</{tag}>");
            let mut j = i;
            while j < lines.len() {
                if lines[j].to_ascii_lowercase().contains(&close) {
                    return Some(j + 1);
                }
                j += 1;
            }
            return Some(j);
        }
    }
    if lower.starts_with("<!--") {
        let mut j = i;
        while j < lines.len() {
            if lines[j].contains("-->") {
                return Some(j + 1);
            }
            j += 1;
        }
        return Some(j);
    }
    let name: String = lower
        .trim_start_matches("</")
        .trim_start_matches('<')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let block_tag = BLOCK_TAGS.contains(&name.as_str());
    // Type 7: a complete open or closing tag alone on its line.
    let type7 =
        !name.is_empty() && complete_tag(t.trim_end()).is_some_and(|n| n == t.trim_end().len());
    if !block_tag && !type7 {
        return None;
    }
    let mut j = i;
    while j < lines.len() && !lines[j].trim().is_empty() {
        j += 1;
    }
    Some(j)
}

const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "section",
    "source",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

struct Marker {
    ordered: bool,
    start: u64,
    /// The marker character (`-`, `*`, `+`, `.` or `)`).
    delim: char,
    /// Width of marker plus following space.
    width: usize,
}

fn list_marker(t: &str) -> Option<Marker> {
    let first = t.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        let rest = &t[1..];
        if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
            if is_thematic_break(t) {
                return None;
            }
            return Some(Marker {
                ordered: false,
                start: 0,
                delim: first,
                width: 1 + usize::from(!rest.is_empty()),
            });
        }
        return None;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let delim = t[digits..].chars().next()?;
    if delim != '.' && delim != ')' {
        return None;
    }
    let rest = &t[digits + 1..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some(Marker {
        ordered: true,
        start: t[..digits].parse().ok()?,
        delim,
        width: digits + 1 + usize::from(!rest.is_empty()),
    })
}

fn render_list(lines: &[&str], mut i: usize, out: &mut String) -> usize {
    let base_indent = indent_of(lines[i]);
    let first = list_marker(lines[i].trim_start()).expect("caller checked the marker");
    let mut items: Vec<Vec<String>> = Vec::new();
    let mut loose = false;
    let mut blank_before = false;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        if t.is_empty() {
            blank_before = true;
            i += 1;
            continue;
        }
        let ind = indent_of(line);
        match list_marker(t) {
            Some(m)
                if ind == base_indent && m.ordered == first.ordered && m.delim == first.delim =>
            {
                if blank_before && !items.is_empty() {
                    loose = true;
                }
                blank_before = false;
                items.push(vec![t[m.width.min(t.len())..].to_string()]);
                i += 1;
            }
            _ if ind > base_indent && !items.is_empty() => {
                if blank_before {
                    loose = true;
                    items.last_mut().expect("non-empty").push(String::new());
                }
                blank_before = false;
                let strip = (base_indent + first.width).min(ind);
                items
                    .last_mut()
                    .expect("non-empty")
                    .push(line[strip..].to_string());
                i += 1;
            }
            _ if !blank_before && !items.is_empty() && list_marker(t).is_none() => {
                // Lazy continuation of the item's paragraph.
                items.last_mut().expect("non-empty").push(t.to_string());
                i += 1;
            }
            _ => break,
        }
    }
    if first.ordered {
        if first.start == 1 {
            out.push_str("<ol>\n");
        } else {
            out.push_str(&format!("<ol start=\"{}\">\n", first.start));
        }
    } else {
        out.push_str("<ul>\n");
    }
    for item in items {
        let (task, item) = task_item(item);
        out.push_str("<li>");
        out.push_str(task);
        let refs: Vec<&str> = item.iter().map(String::as_str).collect();
        let mut inner = String::new();
        render_blocks(&refs, &mut inner);
        if loose {
            out.push('\n');
            out.push_str(&inner);
        } else {
            // Tight: paragraphs lose their <p> wrapper.
            let tight = inner.replace("<p>", "").replace("</p>\n", "\n");
            let tight = tight.strip_suffix('\n').unwrap_or(&tight);
            if tight.contains('\n') {
                out.push_str(tight);
                out.push('\n');
            } else {
                out.push_str(tight);
            }
        }
        out.push_str("</li>\n");
    }
    out.push_str(if first.ordered { "</ol>\n" } else { "</ul>\n" });
    i
}

/// GFM task list items: `[ ]` / `[x]` lead the item.
fn task_item(mut item: Vec<String>) -> (&'static str, Vec<String>) {
    let Some(head) = item.first_mut() else {
        return ("", item);
    };
    for (prefix, html) in [
        ("[ ] ", "<input disabled=\"\" type=\"checkbox\"> "),
        (
            "[x] ",
            "<input checked=\"\" disabled=\"\" type=\"checkbox\"> ",
        ),
        (
            "[X] ",
            "<input checked=\"\" disabled=\"\" type=\"checkbox\"> ",
        ),
    ] {
        if let Some(rest) = head.strip_prefix(prefix) {
            *head = rest.to_string();
            return (html, item);
        }
    }
    ("", item)
}

fn split_row(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_delimiter(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') {
        return false;
    }
    let cells = split_row(t);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let c = c.trim();
            let inner = c.trim_start_matches(':').trim_end_matches(':');
            !inner.is_empty() && inner.chars().all(|x| x == '-')
        })
}

fn render_table(lines: &[&str], mut i: usize, out: &mut String) -> usize {
    let header = split_row(lines[i]);
    let aligns: Vec<Option<&str>> = split_row(lines[i + 1])
        .iter()
        .map(|c| match (c.starts_with(':'), c.ends_with(':')) {
            (true, true) => Some("center"),
            (true, false) => Some("left"),
            (false, true) => Some("right"),
            _ => None,
        })
        .collect();
    let cell = |tag: &str, idx: usize, content: &str| -> String {
        match aligns.get(idx).copied().flatten() {
            Some(a) => format!(
                "<{tag} style=\"text-align:{a}\">{}</{tag}>\n",
                inline(content)
            ),
            None => format!("<{tag}>{}</{tag}>\n", inline(content)),
        }
    };
    out.push_str("<table>\n<thead>\n<tr>\n");
    for (idx, h) in header.iter().enumerate() {
        out.push_str(&cell("th", idx, h));
    }
    out.push_str("</tr>\n</thead>\n");
    i += 2;
    let mut body = String::new();
    while i < lines.len() && !lines[i].trim().is_empty() && lines[i].contains('|') {
        let row = split_row(lines[i]);
        body.push_str("<tr>\n");
        for idx in 0..header.len() {
            body.push_str(&cell("td", idx, row.get(idx).map_or("", String::as_str)));
        }
        body.push_str("</tr>\n");
        i += 1;
    }
    if !body.is_empty() {
        out.push_str("<tbody>\n");
        out.push_str(&body);
        out.push_str("</tbody>\n");
    }
    out.push_str("</table>\n");
    i
}

// ─── inlines ───────────────────────────────────────────────────────────────

/// goldmark's HTML escaping of text.
pub(super) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// goldmark `html.IsDangerousURL`.
fn is_dangerous_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if let Some(data) = lower.strip_prefix("data:") {
        return !["image/png", "image/gif", "image/jpeg", "image/webp"]
            .iter()
            .any(|t| data.starts_with(t));
    }
    ["javascript:", "vbscript:", "file:"]
        .iter()
        .any(|p| lower.starts_with(p))
}

/// Link destinations as goldmark writes them: dangerous ones emptied,
/// then percent-encoded where needed and HTML-escaped.
fn link_dest(url: &str) -> String {
    if is_dangerous_url(url) {
        return String::new();
    }
    let mut out = String::new();
    for c in url.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '"' => out.push_str("%22"),
            '\\' => out.push_str("%5C"),
            _ => out.push(c),
        }
    }
    escape(&out)
}

fn inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    inline_into(&chars, &mut out);
    out
}

fn inline_into(c: &[char], out: &mut String) {
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        match ch {
            '\\' if i + 1 < c.len() && c[i + 1] == '\n' => {
                out.push_str("<br>\n");
                i += 2;
            }
            '\\' if i + 1 < c.len() && c[i + 1].is_ascii_punctuation() => {
                out.push_str(&escape(&c[i + 1].to_string()));
                i += 2;
            }
            '`' => {
                let n = run(c, i, '`');
                if let Some(end) = find_run(c, i + n, '`', n) {
                    let code: String = c[i + n..end].iter().collect();
                    let code = code.replace('\n', " ");
                    let code = if code.len() > 2
                        && code.starts_with(' ')
                        && code.ends_with(' ')
                        && code.trim() != ""
                    {
                        code[1..code.len() - 1].to_string()
                    } else {
                        code
                    };
                    out.push_str(&format!("<code>{}</code>", escape(&code)));
                    i = end + n;
                } else {
                    out.push_str(&"`".repeat(n));
                    i += n;
                }
            }
            '!' if c.get(i + 1) == Some(&'[') => {
                if let Some((alt, url, title, end)) = link_at(c, i + 1) {
                    let mut alt_html = String::new();
                    inline_into(&alt, &mut alt_html);
                    let alt_text = strip_tags(&alt_html);
                    out.push_str(&format!(
                        "<img src=\"{}\" alt=\"{}\"",
                        link_dest(&url),
                        alt_text
                    ));
                    if let Some(t) = title {
                        out.push_str(&format!(" title=\"{}\"", escape(&t)));
                    }
                    out.push('>');
                    i = end;
                } else {
                    out.push('!');
                    i += 1;
                }
            }
            '[' => {
                if let Some((label, url, title, end)) = link_at(c, i) {
                    out.push_str(&format!("<a href=\"{}\"", link_dest(&url)));
                    if let Some(t) = title {
                        out.push_str(&format!(" title=\"{}\"", escape(&t)));
                    }
                    out.push('>');
                    inline_into(&label, out);
                    out.push_str("</a>");
                    i = end;
                } else {
                    out.push('[');
                    i += 1;
                }
            }
            '<' => {
                let rest: String = c[i..].iter().collect();
                if let Some(end) = autolink(&rest) {
                    let url = &rest[1..end - 1];
                    let href = if url.contains('@') && !url.contains(':') {
                        format!("mailto:{url}")
                    } else {
                        url.to_string()
                    };
                    out.push_str(&format!(
                        "<a href=\"{}\">{}</a>",
                        link_dest(&href),
                        escape(url)
                    ));
                    i += rest[..end].chars().count();
                } else if let Some(end) = complete_tag(&rest) {
                    out.push_str(RAW_HTML_OMITTED);
                    i += rest[..end].chars().count();
                } else {
                    out.push_str("&lt;");
                    i += 1;
                }
            }
            '*' | '_' => {
                let n = run(c, i, ch);
                let word_before = i > 0 && c[i - 1].is_alphanumeric();
                if ch == '_' && word_before {
                    out.push_str(&ch.to_string().repeat(n));
                    i += n;
                    continue;
                }
                let opens = c.get(i + n).is_some_and(|x| !x.is_whitespace());
                let width = if n >= 2 { 2 } else { 1 };
                match opens
                    .then(|| find_closer(c, i + width, ch, width))
                    .flatten()
                {
                    Some(end) => {
                        let tag = if width == 2 { "strong" } else { "em" };
                        out.push_str(&format!("<{tag}>"));
                        inline_into(&c[i + width..end], out);
                        out.push_str(&format!("</{tag}>"));
                        i = end + width;
                    }
                    None => {
                        out.push_str(&ch.to_string().repeat(n));
                        i += n;
                    }
                }
            }
            '~' if c.get(i + 1) == Some(&'~') => match find_closer(c, i + 2, '~', 2) {
                Some(end) => {
                    out.push_str("<del>");
                    inline_into(&c[i + 2..end], out);
                    out.push_str("</del>");
                    i = end + 2;
                }
                None => {
                    out.push_str("~~");
                    i += 2;
                }
            },
            '\n' => {
                // Two trailing spaces make a hard break.
                if out.ends_with("  ") {
                    let trimmed = out.trim_end_matches(' ').len();
                    out.truncate(trimmed);
                    out.push_str("<br>\n");
                } else {
                    let trimmed = out.trim_end_matches(' ').len();
                    out.truncate(trimmed);
                    out.push('\n');
                }
                i += 1;
            }
            'h' | 'w' if i == 0 || !c[i - 1].is_alphanumeric() => {
                let rest: String = c[i..].iter().collect();
                if let Some(url) = bare_url(&rest) {
                    let href = if url.starts_with("www.") {
                        format!("http://{url}")
                    } else {
                        url.to_string()
                    };
                    out.push_str(&format!(
                        "<a href=\"{}\">{}</a>",
                        link_dest(&href),
                        escape(url)
                    ));
                    i += url.chars().count();
                } else {
                    out.push(ch);
                    i += 1;
                }
            }
            _ => {
                out.push_str(&escape(&ch.to_string()));
                i += 1;
            }
        }
    }
}

fn run(c: &[char], i: usize, ch: char) -> usize {
    c[i..].iter().take_while(|&&x| x == ch).count()
}

fn find_run(c: &[char], from: usize, ch: char, n: usize) -> Option<usize> {
    let mut j = from;
    while j < c.len() {
        if c[j] == ch {
            let m = run(c, j, ch);
            if m == n {
                return Some(j);
            }
            j += m;
        } else {
            j += 1;
        }
    }
    None
}

/// A closing delimiter run of `width` `ch`s not preceded by whitespace.
fn find_closer(c: &[char], from: usize, ch: char, width: usize) -> Option<usize> {
    let mut j = from;
    while j + width <= c.len() {
        if c[j] == '`' {
            let n = run(c, j, '`');
            if let Some(end) = find_run(c, j + n, '`', n) {
                j = end + n;
                continue;
            }
        }
        if c[j] == '\\' {
            j += 2;
            continue;
        }
        if c[j..j + width].iter().all(|&x| x == ch) && j > from && !c[j - 1].is_whitespace() {
            let after = c.get(j + width);
            let word_after = ch == '_' && after.is_some_and(|x| x.is_alphanumeric());
            // `**` must not match inside a longer run meant for an `*` closer.
            if !word_after && (width != 1 || after != Some(&ch)) {
                return Some(j);
            }
            if width == 1 && after == Some(&ch) {
                j += run(c, j, ch);
                continue;
            }
        }
        j += 1;
    }
    None
}

type Link = (Vec<char>, String, Option<String>, usize);

/// `[label](dest "title")` at `i` (the `[`).
fn link_at(c: &[char], i: usize) -> Option<Link> {
    let mut depth = 0;
    let mut j = i;
    let close = loop {
        match c.get(j)? {
            '\\' => j += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break j;
                }
            }
            _ => {}
        }
        j += 1;
    };
    if c.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut k = close + 2;
    let mut parens = 0;
    let start = k;
    while k < c.len() {
        match c[k] {
            '\\' => k += 1,
            '(' => parens += 1,
            ')' if parens == 0 => break,
            ')' => parens -= 1,
            _ => {}
        }
        k += 1;
    }
    if k >= c.len() {
        return None;
    }
    let inside: String = c[start..k].iter().collect();
    let inside = inside.trim();
    let (dest, title) = match inside.find([' ', '\t', '\n']) {
        Some(sp) => {
            let t = inside[sp..].trim();
            let title = (t.len() >= 2
                && ((t.starts_with('"') && t.ends_with('"'))
                    || (t.starts_with('\'') && t.ends_with('\''))))
            .then(|| t[1..t.len() - 1].to_string());
            title.as_ref()?;
            (&inside[..sp], title)
        }
        None => (inside, None),
    };
    let dest = dest
        .strip_prefix('<')
        .and_then(|d| d.strip_suffix('>'))
        .unwrap_or(dest);
    Some((c[i + 1..close].to_vec(), dest.to_string(), title, k + 1))
}

/// `<scheme:...>` or `<user@host>`: the byte length including brackets.
fn autolink(s: &str) -> Option<usize> {
    let end = s.find('>')?;
    let inner = &s[1..end];
    if inner.is_empty() || inner.contains([' ', '<', '\n']) {
        return None;
    }
    let scheme_ok = inner.find(':').is_some_and(|p| {
        (2..=32).contains(&p)
            && inner[..p]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            && inner.starts_with(|c: char| c.is_ascii_alphabetic())
    });
    let email_ok = !inner.contains(':') && inner.contains('@') && !inner.starts_with('@');
    (scheme_ok || email_ok).then_some(end + 1)
}

/// An inline HTML tag, comment or closing tag at the start: its byte length.
fn complete_tag(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.first() != Some(&b'<') {
        return None;
    }
    if s.starts_with("<!--") {
        return s.find("-->").map(|p| p + 3);
    }
    let mut j = 1;
    if b.get(j) == Some(&b'/') {
        j += 1;
    }
    if !b.get(j).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    while b
        .get(j)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-')
    {
        j += 1;
    }
    // Attributes, with quoted values.
    let mut quote: Option<u8> = None;
    while j < b.len() {
        let c = b[j];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'>' => return Some(j + 1),
            None if c == b'<' => return None,
            None => {}
        }
        j += 1;
    }
    None
}

/// GFM extended autolinks: `http(s)://…` or `www.…`.
fn bare_url(s: &str) -> Option<&str> {
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www."))
    {
        return None;
    }
    let mut end = s
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(s.len());
    while end > 0
        && s[..end].ends_with(['.', ',', ':', ';', '"', '\'', ')', '!', '?', '*', '_', '~'])
    {
        end -= 1;
    }
    let url = &s[..end];
    let host_start = url.find("://").map_or(0, |p| p + 3);
    url[host_start..].contains('.').then_some(url)
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::render;

    // Port additions: the renderer has no Go counterpart to test 1:1 (goldmark
    // is a dependency); these pin the shapes the export relies on.

    #[test]
    fn renders_common_blocks() {
        assert_eq!(render("# Title"), "<h1>Title</h1>\n");
        assert_eq!(render("a\nb"), "<p>a\nb</p>\n");
        assert_eq!(
            render("```go\nx < y\n```"),
            "<pre><code class=\"language-go\">x &lt; y\n</code></pre>\n"
        );
        assert_eq!(render("- a\n- b"), "<ul>\n<li>a</li>\n<li>b</li>\n</ul>\n");
        assert_eq!(render("2. a"), "<ol start=\"2\">\n<li>a</li>\n</ol>\n");
        assert_eq!(render("> q"), "<blockquote>\n<p>q</p>\n</blockquote>\n");
        assert_eq!(render("---"), "<hr>\n");
    }

    #[test]
    fn renders_inlines() {
        assert_eq!(
            render("**b** *i* `c` ~~s~~"),
            "<p><strong>b</strong> <em>i</em> <code>c</code> <del>s</del></p>\n"
        );
        assert_eq!(
            render("[x](https://e.com \"t\")"),
            "<p><a href=\"https://e.com\" title=\"t\">x</a></p>\n"
        );
        assert_eq!(
            render("see https://e.com."),
            "<p>see <a href=\"https://e.com\">https://e.com</a>.</p>\n"
        );
        assert_eq!(render("snake_case_name"), "<p>snake_case_name</p>\n");
    }

    #[test]
    fn renders_tables() {
        assert_eq!(
            render("| a | b |\n|:--|--:|\n| 1 | 2 |"),
            "<table>\n<thead>\n<tr>\n<th style=\"text-align:left\">a</th>\n<th style=\"text-align:right\">b</th>\n</tr>\n</thead>\n<tbody>\n<tr>\n<td style=\"text-align:left\">1</td>\n<td style=\"text-align:right\">2</td>\n</tr>\n</tbody>\n</table>\n"
        );
    }

    #[test]
    fn omits_raw_html_and_dangerous_urls() {
        assert_eq!(render("<div>x</div>"), "<!-- raw HTML omitted -->\n");
        assert_eq!(
            render("a <b>c</b>"),
            "<p>a <!-- raw HTML omitted -->c<!-- raw HTML omitted --></p>\n"
        );
        assert_eq!(
            render("[x](javascript:alert(1))"),
            "<p><a href=\"\">x</a></p>\n"
        );
        assert_eq!(
            render("![p](data:image/png;base64,AA)"),
            "<p><img src=\"data:image/png;base64,AA\" alt=\"p\"></p>\n"
        );
    }
}
