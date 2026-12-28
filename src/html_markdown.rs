//! CF_HTML → Markdown：输入框只有纯文本，粘贴富文本时就地转成 Markdown，
//! 保留标题、强调、列表、链接、代码与表格这些常见格式。

use std::cell::RefCell;

use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

/// 从剪贴板 "HTML Format" 数据里取出 HTML 片段。
///
/// Windows 的 CF_HTML 前面有一段 `Version:0.9 ... StartFragment:...` 头，
/// StartFragment/EndFragment 是相对数据开头的字节偏移；偏移不可用时退回到第一个 `<` 起。
pub fn cf_html_fragment(data: &[u8]) -> String {
    if let (Some(start), Some(end)) = (offset(data, b"StartFragment:"), offset(data, b"EndFragment:")) {
        if start < end && end <= data.len() {
            if let Ok(fragment) = std::str::from_utf8(&data[start..end]) {
                return fragment.to_owned();
            }
        }
    }
    let text = String::from_utf8_lossy(data);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match text.find('<') {
        Some(index) => text[index..].to_owned(),
        None => text.to_owned(),
    }
}

fn offset(data: &[u8], key: &[u8]) -> Option<usize> {
    let head = &data[..data.len().min(4096)];
    let at = head.windows(key.len()).position(|window| window == key)?;
    let rest = &head[at + key.len()..];
    let digits: Vec<u8> = rest
        .iter()
        .copied()
        .skip_while(|byte| *byte == b' ')
        .take_while(|byte| byte.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// 解析出来的精简 DOM：只留元素、属性与文本。
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

enum Node {
    Element(Element),
    Text(String),
}

impl Element {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str())
    }
}

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn is_void(name: &str) -> bool {
    VOID.contains(&name)
}

/// HTML 里允许省略的结束标签：遇到这些新开始标签时，把还开着的旧元素收尾。
fn auto_closes(open: &str, next: &str) -> bool {
    match open {
        "p" => matches!(
            next,
            "address" | "article" | "aside" | "blockquote" | "details" | "div" | "dl" | "fieldset"
                | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6" | "header" | "hgroup" | "hr" | "main" | "menu" | "nav" | "ol" | "p" | "pre"
                | "section" | "table" | "ul"
        ),
        "li" => next == "li",
        "dt" | "dd" => matches!(next, "dt" | "dd"),
        "td" | "th" => matches!(next, "td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "table"),
        "tr" => matches!(next, "tr" | "thead" | "tbody" | "tfoot" | "table"),
        "thead" | "tbody" | "tfoot" => matches!(next, "thead" | "tbody" | "tfoot" | "table"),
        "option" => matches!(next, "option" | "optgroup"),
        _ => false,
    }
}

struct Builder {
    stack: RefCell<Vec<Element>>,
}

impl TokenSink for Builder {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut stack = self.stack.borrow_mut();
        match token {
            Token::CharacterTokens(text) => {
                let top = stack.last_mut().expect("root element");
                if let Some(Node::Text(existing)) = top.children.last_mut() {
                    existing.push_str(&text);
                } else {
                    top.children.push(Node::Text(text.to_string()));
                }
            }
            Token::TagToken(tag) => {
                let name: &str = tag.name.as_ref();
                let name = name.to_ascii_lowercase();
                match tag.kind {
                    TagKind::StartTag => {
                        while stack.len() > 1 && auto_closes(&stack.last().expect("open").name, &name) {
                            let done = stack.pop().expect("open");
                            stack.last_mut().expect("parent").children.push(Node::Element(done));
                        }
                        let element = Element {
                            name: name.clone(),
                            attrs: tag
                                .attrs
                                .iter()
                                .map(|attr| {
                                    let local: &str = attr.name.local.as_ref();
                                    (local.to_owned(), attr.value.to_string())
                                })
                                .collect(),
                            children: Vec::new(),
                        };
                        if tag.self_closing || is_void(&name) {
                            stack.last_mut().expect("parent").children.push(Node::Element(element));
                        } else {
                            stack.push(element);
                        }
                    }
                    TagKind::EndTag => {
                        if is_void(&name) {
                            return TokenSinkResult::Continue;
                        }
                        if let Some(index) = stack.iter().rposition(|open| open.name == name) {
                            while stack.len() > index {
                                let done = stack.pop().expect("open");
                                stack.last_mut().expect("parent").children.push(Node::Element(done));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn parse(html: &str) -> Element {
    let sink = Builder {
        stack: RefCell::new(vec![Element {
            name: "#root".to_owned(),
            attrs: Vec::new(),
            children: Vec::new(),
        }]),
    };
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut stack = tokenizer.sink.stack.into_inner();
    while stack.len() > 1 {
        let done = stack.pop().expect("open");
        stack.last_mut().expect("parent").children.push(Node::Element(done));
    }
    stack.pop().expect("root")
}

/// 把一段 HTML（片段或整页）转成 Markdown 文本。
pub fn html_to_markdown(html: &str) -> String {
    let root = parse(html);
    let mut out = String::new();
    render_blocks(&root.children, &mut out);
    finish(out)
}

fn finish(mut out: String) -> String {
    // 连续空行压成一段间距，避免块与块之间越积越多。
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_owned()
}

fn ensure_blank(out: &mut String) {
    while out.ends_with('\n') {
        out.pop();
    }
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address" | "article" | "aside" | "blockquote" | "body" | "caption" | "center" | "dd"
            | "details" | "dialog" | "dir" | "div" | "dl" | "dt" | "fieldset" | "figcaption"
            | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header"
            | "hgroup" | "hr" | "html" | "li" | "main" | "menu" | "nav" | "ol" | "p" | "pre"
            | "section" | "summary" | "table" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
            | "ul"
    )
}

fn is_skipped(name: &str) -> bool {
    matches!(
        name,
        "script" | "style" | "head" | "title" | "meta" | "link" | "noscript" | "template"
            | "svg" | "math" | "iframe" | "object" | "embed" | "canvas" | "audio" | "video"
            | "select" | "option" | "optgroup" | "textarea" | "input" | "button"
    )
}

fn render_blocks(nodes: &[Node], out: &mut String) {
    let mut inline = String::new();
    for node in nodes {
        match node {
            Node::Text(text) => push_text(&mut inline, text),
            Node::Element(element) => {
                if is_block(&element.name) {
                    flush_inline(&mut inline, out);
                    render_block(element, out);
                } else if !is_skipped(&element.name) {
                    render_inline(element, &mut inline);
                }
            }
        }
    }
    flush_inline(&mut inline, out);
}

fn flush_inline(inline: &mut String, out: &mut String) {
    let text = inline.trim_matches(|c: char| c == ' ' || c == '\n' || c == '\t');
    if !text.is_empty() {
        if !out.is_empty() && !out.ends_with("\n\n") {
            ensure_blank(out);
        }
        out.push_str(text);
        out.push_str("\n\n");
    }
    inline.clear();
}

fn push_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
}

fn inline_string(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text(text) => push_text(&mut out, text),
            Node::Element(element) => {
                if is_block(&element.name) {
                    let mut block = String::new();
                    render_block(element, &mut block);
                    let block = block.trim();
                    if !block.is_empty() && !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push_str(block);
                } else if !is_skipped(&element.name) {
                    render_inline(element, &mut out);
                }
            }
        }
    }
    out
}

fn render_block(element: &Element, out: &mut String) {
    let name = element.name.as_str();
    match name {
        "html" | "body" => render_blocks(&element.children, out),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = (name.as_bytes()[1] - b'0') as usize;
            let text = inline_string(&element.children);
            let text = text.trim();
            if !text.is_empty() {
                ensure_blank(out);
                for _ in 0..level {
                    out.push('#');
                }
                out.push(' ');
                out.push_str(text);
                out.push_str("\n\n");
            }
        }
        "blockquote" => {
            let mut inner = String::new();
            render_blocks(&element.children, &mut inner);
            let inner = inner.trim();
            if inner.is_empty() {
                return;
            }
            ensure_blank(out);
            for line in inner.lines() {
                if line.is_empty() {
                    out.push_str(">\n");
                } else {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        "pre" => render_pre(element, out),
        "ul" | "ol" => render_list(element, out),
        "hr" => {
            ensure_blank(out);
            out.push_str("---\n\n");
        }
        "table" => render_table(element, out),
        _ => render_blocks(&element.children, out),
    }
}

fn raw_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    fn walk(nodes: &[Node], out: &mut String) {
        for node in nodes {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) => {
                    if element.name == "br" {
                        out.push('\n');
                    } else if !is_skipped(&element.name) {
                        walk(&element.children, out);
                    }
                }
            }
        }
    }
    walk(nodes, &mut out);
    out
}

fn render_pre(element: &Element, out: &mut String) {
    let raw = raw_text(&element.children).replace("\r\n", "\n").replace('\r', "\n");
    let raw = raw.strip_prefix('\n').unwrap_or(&raw);
    let content = raw.trim_end_matches('\n');
    let language = code_language(element);
    let mut fence = String::from("```");
    while content.contains(&fence) {
        fence.push('`');
    }
    ensure_blank(out);
    out.push_str(&fence);
    out.push_str(&language);
    out.push('\n');
    out.push_str(content);
    out.push('\n');
    out.push_str(&fence);
    out.push_str("\n\n");
}

fn code_language(pre: &Element) -> String {
    let mut classes: Vec<&str> = vec![pre.attr("class").unwrap_or("")];
    for child in &pre.children {
        if let Node::Element(element) = child {
            if element.name == "code" || element.name == "span" {
                classes.push(element.attr("class").unwrap_or(""));
            }
        }
    }
    for class in classes {
        for token in class.split_whitespace() {
            if let Some(language) = token.strip_prefix("language-").or_else(|| token.strip_prefix("lang-")) {
                let clean: String = language
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '#'))
                    .collect();
                if !clean.is_empty() {
                    return clean;
                }
            }
        }
    }
    String::new()
}

fn render_list(element: &Element, out: &mut String) {
    let ordered = element.name == "ol";
    let mut number: usize = element
        .attr("start")
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(1);
    let mut rendered = String::new();
    for child in &element.children {
        let Node::Element(item) = child else {
            continue;
        };
        if item.name != "li" {
            continue;
        }
        let marker = if ordered {
            let marker = format!("{number}. ");
            number += 1;
            marker
        } else {
            "- ".to_owned()
        };
        let mut inner = String::new();
        render_blocks(&item.children, &mut inner);
        let inner = inner.trim_end_matches('\n');
        let indent = " ".repeat(marker.len());
        let mut lines = inner.split('\n');
        rendered.push_str(&marker);
        rendered.push_str(lines.next().unwrap_or(""));
        for line in lines {
            rendered.push('\n');
            if !line.is_empty() {
                rendered.push_str(&indent);
                rendered.push_str(line);
            }
        }
        rendered.push('\n');
    }
    let rendered = rendered.trim_end_matches('\n');
    if rendered.is_empty() {
        return;
    }
    ensure_blank(out);
    out.push_str(rendered);
    out.push_str("\n\n");
}

fn collect_rows(nodes: &[Node], rows: &mut Vec<Vec<String>>) {
    for node in nodes {
        let Node::Element(element) = node else {
            continue;
        };
        if element.name == "tr" {
            let mut row = Vec::new();
            for cell in &element.children {
                if let Node::Element(cell) = cell {
                    if cell.name == "td" || cell.name == "th" {
                        row.push(render_cell(cell));
                    }
                }
            }
            rows.push(row);
        } else if matches!(element.name.as_str(), "thead" | "tbody" | "tfoot") {
            collect_rows(&element.children, rows);
        }
    }
}

fn render_cell(cell: &Element) -> String {
    let mut inner = String::new();
    render_blocks(&cell.children, &mut inner);
    let mut parts: Vec<String> = Vec::new();
    for line in inner.lines() {
        let line = line.trim();
        if !line.is_empty() {
            parts.push(line.replace('|', "\\|"));
        }
    }
    parts.join("<br>")
}

fn render_table(element: &Element, out: &mut String) {
    let mut rows = Vec::new();
    collect_rows(&element.children, &mut rows);
    if rows.is_empty() {
        return;
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return;
    }
    ensure_blank(out);
    for (index, row) in rows.iter().enumerate() {
        out.push('|');
        for column in 0..columns {
            out.push(' ');
            out.push_str(row.get(column).map(String::as_str).unwrap_or(""));
            out.push_str(" |");
        }
        out.push('\n');
        if index == 0 {
            out.push('|');
            for _ in 0..columns {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out.push('\n');
}

fn render_inline(element: &Element, out: &mut String) {
    let name = element.name.as_str();
    match name {
        "br" => out.push_str("  \n"),
        "img" => {
            if let Some(src) = element.attr("src").map(str::trim).filter(|src| web_image(src)) {
                let alt = element.attr("alt").unwrap_or("").trim();
                out.push_str(&format!("![{alt}]({src})"));
            }
        }
        "code" | "kbd" | "samp" | "tt" => {
            let text = raw_text(&element.children);
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !text.is_empty() {
                out.push_str(&inline_code(&text));
            }
        }
        "a" => {
            let inner = inline_string(&element.children);
            let inner = inner.trim();
            let href = element.attr("href").map(str::trim).unwrap_or("");
            if web_link(href) {
                if inner.is_empty() {
                    out.push_str(href);
                } else {
                    out.push('[');
                    out.push_str(inner);
                    out.push_str("](");
                    out.push_str(href);
                    out.push(')');
                }
            } else {
                out.push_str(inner);
            }
        }
        _ => {
            if is_skipped(name) {
                return;
            }
            let inner = inline_string(&element.children);
            let style = element.attr("style").unwrap_or("");
            let (bold, italic) = emphasis(name, style);
            out.push_str(&wrap_emphasis(&inner, bold, italic));
        }
    }
}

fn inline_code(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

fn wrap_emphasis(inner: &str, bold: bool, italic: bool) -> String {
    let marker = match (bold, italic) {
        (true, true) => "***",
        (true, false) => "**",
        (false, true) => "*",
        (false, false) => return inner.to_owned(),
    };
    let core = inner.trim();
    if core.is_empty() {
        return inner.to_owned();
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    let trail = &inner[inner.trim_end().len()..];
    format!("{lead}{marker}{core}{marker}{trail}")
}

/// 标签与内联样式一起决定这段文字是不是粗体/斜体；`<b style="font-weight:normal">` 这类包装要还原。
fn emphasis(name: &str, style: &str) -> (bool, bool) {
    let mut bold = matches!(name, "b" | "strong");
    let mut italic = matches!(name, "i" | "em");
    for part in style.split(';') {
        let mut pieces = part.split(':');
        let Some(property) = pieces.next().map(|value| value.trim().to_ascii_lowercase()) else {
            continue;
        };
        let value = pieces.next().unwrap_or("").trim().to_ascii_lowercase();
        let words: Vec<&str> = value
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|word| !word.is_empty())
            .collect();
        match property.as_str() {
            "font-weight" => {
                let numeric = words.first().and_then(|word| word.parse::<u32>().ok());
                if words.iter().any(|word| matches!(*word, "bold" | "bolder")) || numeric.is_some_and(|n| n >= 600) {
                    bold = true;
                } else if words.iter().any(|word| matches!(*word, "normal" | "lighter")) || numeric.is_some_and(|n| n < 600) {
                    bold = false;
                }
            }
            "font-style" => {
                if words.iter().any(|word| matches!(*word, "italic" | "oblique")) {
                    italic = true;
                } else if words.iter().any(|word| *word == "normal") {
                    italic = false;
                }
            }
            _ => {}
        }
    }
    (bold, italic)
}

fn web_link(href: &str) -> bool {
    if href.is_empty() || href.chars().any(char::is_control) || href.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = href.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn web_image(src: &str) -> bool {
    if src.is_empty() || src.chars().any(char::is_control) || src.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = src.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_inline_formatting_and_links() {
        let html = r#"<p>Hello <b>world</b> and <i>friends</i>, see <a href="https://example.com">site</a>.</p><p>Second&nbsp;para &amp; more.</p>"#;
        assert_eq!(
            html_to_markdown(html),
            "Hello **world** and *friends*, see [site](https://example.com).\n\nSecond para & more."
        );
        assert_eq!(html_to_markdown("<p>a<br>b</p>"), "a  \nb");
        assert_eq!(html_to_markdown(""), "");
    }

    #[test]
    fn headings_and_nested_lists() {
        let html = r#"<h2>Title</h2><ul><li>one</li><li>two<ul><li>inner</li></ul></li></ul><ol start="3"><li>three</li><li>four</li></ol>"#;
        assert_eq!(
            html_to_markdown(html),
            "## Title\n\n- one\n- two\n\n  - inner\n\n3. three\n4. four"
        );
    }

    #[test]
    fn code_blocks_keep_text_verbatim_and_language() {
        let html = "<p>Use <code>cargo test</code>.</p><pre><code class=\"language-rust\">let a = 1;\n&lt;b&gt;not bold&lt;/b&gt;</code></pre>";
        assert_eq!(
            html_to_markdown(html),
            "Use `cargo test`.\n\n```rust\nlet a = 1;\n<b>not bold</b>\n```"
        );
        assert_eq!(html_to_markdown("<p><code>a`b</code></p>"), "``a`b``");
    }

    #[test]
    fn blockquotes_and_tables() {
        let html = "<blockquote><p>quoted <b>line</b></p><p>second</p></blockquote>";
        assert_eq!(html_to_markdown(html), "> quoted **line**\n>\n> second");
        let table = "<table><tr><th>名称</th><th>值</th></tr><tr><td>a|b</td><td><b>x</b></td></tr></table>";
        assert_eq!(
            html_to_markdown(table),
            "| 名称 | 值 |\n| --- | --- |\n| a\\|b | **x** |"
        );
    }

    #[test]
    fn style_stretches_are_read_and_normal_wrappers_cancel_them() {
        let html = r#"<span style="font-weight:700; color:red">粗体</span> 与 <b style="font-weight: normal">不算粗</b> 和 <span style="font-style:italic">斜体</span>"#;
        assert_eq!(html_to_markdown(html), "**粗体** 与 不算粗 和 *斜体*");
        let nested = r#"<p><b><i>both</i></b></p>"#;
        assert_eq!(html_to_markdown(nested), "***both***");
    }

    #[test]
    fn drops_scripts_styles_and_unsafe_links() {
        let html = r#"<style>p{color:red}</style><script>alert('<b>')</script><p>正文</p><a href="javascript:alert(1)">点我</a>"#;
        assert_eq!(html_to_markdown(html), "正文\n\n点我");
        let images = r#"<p><img src="https://example.com/a.png" alt="图"><img src="file:///c:/a.png" alt="no"></p>"#;
        assert_eq!(html_to_markdown(images), "![图](https://example.com/a.png)");
        let link = r#"<a href="https://example.com"><img src="https://example.com/a.png" alt="图"></a>"#;
        assert_eq!(html_to_markdown(link), "[![图](https://example.com/a.png)](https://example.com)");
    }

    #[test]
    fn cf_html_header_offsets_select_the_fragment() {
        let fragment = "<p>hi <b>there</b></p>";
        let prefix = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n<html><body><!--StartFragment-->";
        let start = prefix.len();
        let end = start + fragment.len();
        let mut html = prefix.replacen("StartFragment:0000000000", &format!("StartFragment:{start:010}"), 1);
        html = html.replacen("EndFragment:0000000000", &format!("EndFragment:{end:010}"), 1);
        html.push_str(fragment);
        html.push_str("<!--EndFragment--></body></html>");
        assert_eq!(cf_html_fragment(html.as_bytes()), "<p>hi <b>there</b></p>");
        assert_eq!(cf_html_fragment(b"<p>raw</p>"), "<p>raw</p>");
        assert_eq!(cf_html_fragment(b"not html"), "not html");
    }
}
