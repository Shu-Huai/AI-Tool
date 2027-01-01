//! 把 Markdown 转成页面里的 HTML。
//!
//! 只做渲染，不碰窗口：这一层能在普通单测里钉住，
//! 换成 WebView 之后文档结构不会跟着控件一起漂。


use std::cell::{Cell, RefCell};

use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};

/// Markdown 和受限 HTML 共用同一道渲染边界。
pub fn markdown(source: &str) -> String {
    cited_markdown(source, &[])
}

pub fn cited_markdown(source: &str, references: &[&crate::vault::Reference]) -> String {
    use pulldown_cmark::{html, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};

    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);

    let (protected, pieces) = crate::math::protect(source);
    let mut needs_filter = !references.is_empty();
    let mut events: Vec<Event<'_>> = Vec::new();
    let mut parser = Parser::new_ext(&protected, options);
    while let Some(event) = parser.next() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let language = info.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                if matches!(language.as_str(), "chart" | "mermaid" | "stats" | "steps" | "compare") {
                    let mut body = String::new();
                    for inner in parser.by_ref() {
                        match inner {
                            Event::Text(text) => body.push_str(&text),
                            Event::End(TagEnd::CodeBlock) => break,
                            _ => {}
                        }
                    }
                    needs_filter = true;
                    events.push(Event::Html(CowStr::from(rich_block(&language, &body))));
                } else {
                    events.push(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))));
                }
            }
            Event::SoftBreak => events.push(Event::HardBreak),
            Event::Html(_) | Event::InlineHtml(_) | Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                needs_filter = true;
                events.push(event);
            }
            other => events.push(other),
        }
    }

    let events = transform_callouts(events, 0);
    let mut output = String::new();
    html::push_html(&mut output, events.into_iter());
    let output = if needs_filter { safe_html(&output, references) } else { output };
    let output = crate::math::restore(&output, &pieces);
    wrap_tables(&output)
}

/// 给每张表套一层横向滚动容器。
///
/// 滚动与外框不能都压在 table 上：table 一旦 `display:block`，外框会撑满
/// 正文宽，里面的匿名表格却按内容收缩，表头底色和行分隔线只画到一半。
/// 所以 div 负责外框和滚动，table 保持表格布局并吃满容器宽度。
fn wrap_tables(html: &str) -> String {
    const SCROLL: &str = "<div class=\"table-scroll\">";
    let mut output = String::with_capacity(html.len() + 64);
    let mut rest = html;
    while !rest.is_empty() {
        let start = rest.find("<table");
        let end = rest.find("</table>");
        match (start, end) {
            (Some(start), Some(end)) if start < end => {
                output.push_str(&rest[..start]);
                let tag_end = rest[start..].find('>').map_or(rest.len(), |offset| start + offset + 1);
                output.push_str(SCROLL);
                output.push_str(&rest[start..tag_end]);
                rest = &rest[tag_end..];
            }
            (_, Some(end)) => {
                output.push_str(&rest[..end]);
                output.push_str("</table></div>");
                rest = &rest[end + "</table>".len()..];
            }
            _ => {
                output.push_str(rest);
                break;
            }
        }
    }
    output
}

/// 约定的围栏块：`chart` 的正文是 ECharts option JSON，`mermaid` 的正文是流程图源码，
/// `stats`/`steps`/`compare` 的正文是本地卡片 JSON。
/// 原文放进 `rich-fallback`；脚本没跑、库加载失败或内容坏了时，用户仍然能读到原文。
fn rich_block(language: &str, source: &str) -> String {
    let (fallback_language, status) = match language {
        "chart" => ("json", "图表渲染失败，已显示原文。"),
        "mermaid" => ("mermaid", "流程图渲染失败，已显示原文。"),
        "stats" => ("json", "数据卡片解析失败，已显示原文。"),
        "steps" => ("json", "步骤解析失败，已显示原文。"),
        _ => ("json", "对比卡片解析失败，已显示原文。"),
    };
    format!(
        "<figure class=\"rich-block\" data-rich=\"{language}\" data-rich-state=\"pending\">\
         <div class=\"rich-body\"></div>\
         <pre class=\"rich-fallback\"><code class=\"language-{fallback_language}\">{}</code></pre>\
         <figcaption class=\"rich-status\">{status}</figcaption></figure>",
        escape(source),
    )
}

const CALLOUT_TYPES: [(&str, &str); 5] = [
    ("note", "说明"),
    ("tip", "提示"),
    ("important", "重要"),
    ("warning", "注意"),
    ("danger", "警示"),
];

const MAX_CALLOUT_DEPTH: usize = 8;

/// 把 blockquote 里以 `[!NOTE]` 这类标记开头的段子换成 callout。
///
/// 只认 blockquote 的第一个段落的第一行；正文是首行之后还留在引用里的全部
/// 内容（包括同段换行后的文字与后面的块），继续走同一套事件渲染，所以引用角标、
/// 列表和围栏块在 callout 里一样能用。超过嵌套深度的引用按普通引用处理。
fn transform_callouts<'a>(events: Vec<pulldown_cmark::Event<'a>>, depth: usize) -> Vec<pulldown_cmark::Event<'a>> {
    use pulldown_cmark::{CowStr, Event, Tag, TagEnd};

    if depth >= MAX_CALLOUT_DEPTH {
        return events;
    }
    let mut output = Vec::with_capacity(events.len());
    let mut index = 0;
    while index < events.len() {
        if matches!(&events[index], Event::Start(Tag::BlockQuote(_))) {
            let mut nested = 0usize;
            let mut end = None;
            for (position, event) in events.iter().enumerate().skip(index + 1) {
                match event {
                    Event::Start(Tag::BlockQuote(_)) => nested += 1,
                    Event::End(TagEnd::BlockQuote(_)) if nested == 0 => {
                        end = Some(position);
                        break;
                    }
                    Event::End(TagEnd::BlockQuote(_)) => nested -= 1,
                    _ => {}
                }
            }
            if let Some(end) = end {
                let inner = events[index + 1..end].to_vec();
                if let Some(html) = callout_html(&inner, depth) {
                    output.push(Event::Html(CowStr::from(html)));
                } else {
                    output.push(events[index].clone());
                    output.extend(transform_callouts(inner, depth + 1));
                    output.push(events[end].clone());
                }
                index = end + 1;
                continue;
            }
        }
        output.push(events[index].clone());
        index += 1;
    }
    output
}

fn callout_html(inner: &[pulldown_cmark::Event<'_>], depth: usize) -> Option<String> {
    use pulldown_cmark::{html, Event, Tag, TagEnd};

    let first = inner.first()?;
    if !matches!(first, Event::Start(Tag::Paragraph)) {
        return None;
    }
    let paragraph_end = inner[1..].iter().position(|event| matches!(event, Event::End(TagEnd::Paragraph)))? + 1;
    let paragraph = &inner[1..paragraph_end];
    let line_break = paragraph.iter().position(|event| matches!(event, Event::SoftBreak | Event::HardBreak));
    let first_line = &paragraph[..line_break.unwrap_or(paragraph.len())];

    let mut plain = String::new();
    for event in first_line {
        match event {
            Event::Text(text) | Event::Code(text) => plain.push_str(text),
            _ => {}
        }
    }
    let marker = plain.trim_start();
    let rest = marker.strip_prefix("[!")?;
    let close = rest.find(']')?;
    let kind = rest[..close].to_ascii_lowercase();
    let (kind, default_title) = CALLOUT_TYPES.iter().find(|(name, _)| *name == kind)?;
    let title = compact_text(rest[close + 1..].trim(), 60);
    let title = if title.is_empty() { (*default_title).to_owned() } else { title };

    let mut body: Vec<Event<'_>> = Vec::new();
    if let Some(line_break) = line_break {
        let inline = &paragraph[line_break + 1..];
        if !inline.is_empty() {
            body.push(Event::Start(Tag::Paragraph));
            body.extend(inline.iter().cloned());
            body.push(Event::End(TagEnd::Paragraph));
        }
    }
    body.extend(inner[paragraph_end + 1..].iter().cloned());

    let mut body_html = String::new();
    html::push_html(&mut body_html, transform_callouts(body, depth + 1).into_iter());
    Some(format!(
        "<div class=\"callout callout-{kind}\" data-callout=\"{kind}\"><div class=\"callout-head\">{}</div><div class=\"callout-body\">{body_html}</div></div>",
        escape(&title),
    ))
}

/// 把一段文字压成单空格并截到至多 `max` 个字符——标题与卡片的字段都守这个规则。
fn compact_text(text: &str, max: usize) -> String {
    // 控制字符（C0/C1）按空白处理，和 rich.js 的字段清理保持一致。
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let compact = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.chars().take(max).collect()
}

pub fn web_url(url: &str) -> bool {
    !url.chars().any(char::is_control) && reqwest::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
    })
}

/// 正文里的图片只接受 https：加载的是外部资源，链接相反可以放宽到 http。
pub fn image_url(url: &str) -> bool {
    web_url(url) && reqwest::Url::parse(url).is_ok_and(|parsed| parsed.scheme() == "https")
}

#[derive(Default)]
struct HtmlFilter<'a> {
    output: RefCell<String>,
    open: RefCell<Vec<(String, bool)>>,
    ignored: Cell<Option<&'static str>>,
    references: &'a [&'a crate::vault::Reference],
}

impl TokenSink for HtmlFilter<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        if let Some(ignored) = self.ignored.get() {
            if let Token::TagToken(tag) = token {
                let name: &str = tag.name.as_ref();
                if tag.kind == TagKind::EndTag && name == ignored {
                    self.ignored.set(None);
                }
            }
            return TokenSinkResult::Continue;
        }

        let mut output = self.output.borrow_mut();
        match token {
            Token::CharacterTokens(text) => {
                let open = self.open.borrow();
                let plain = self.references.is_empty()
                    || open.iter().any(|(tag, plain)| *plain || matches!(tag.as_str(), "a" | "code" | "pre"));
                if plain {
                    output.push_str(&escape(&text));
                } else {
                    append_citations(&mut output, &text, self.references);
                }
            }
            Token::TagToken(tag) => {
                let name = tag.name.as_ref();
                let blocked = match name {
                    "script" => Some("script"),
                    "style" => Some("style"),
                    "iframe" => Some("iframe"),
                    "object" => Some("object"),
                    "svg" => Some("svg"),
                    "math" => Some("math"),
                    "template" => Some("template"),
                    _ => None,
                };
                if let Some(blocked) = blocked {
                    if tag.kind == TagKind::StartTag && !tag.self_closing {
                        self.ignored.set(Some(blocked));
                    }
                    return TokenSinkResult::Continue;
                }
                let void = matches!(name, "br" | "hr" | "img");
                let allowed = void || matches!(name,
                    "a" | "b" | "blockquote" | "code" | "dd" | "del" | "details" | "div" | "dl" | "dt"
                    | "em" | "figcaption" | "figure" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    | "i" | "kbd" | "li" | "mark" | "ol" | "p" | "pre" | "s" | "small"
                    | "span" | "strong" | "sub" | "summary" | "sup" | "table" | "tbody"
                    | "td" | "tfoot" | "th" | "thead" | "tr" | "u" | "ul"
                );
                if !allowed { return TokenSinkResult::Continue; }
                let mut open = self.open.borrow_mut();
                if tag.kind == TagKind::EndTag {
                    if let Some(index) = open.iter().rposition(|(element, _)| element == name) {
                        for (element, _) in open.drain(index..).rev() {
                            output.push_str(&format!("</{element}>"));
                        }
                    }
                    return TokenSinkResult::Continue;
                }
                if !void && open.len() >= 128 { return TokenSinkResult::Continue; }
                let attr = |key: &str| {
                    tag.attrs.iter().find(|attr| {
                        let name: &str = attr.name.local.as_ref();
                        name == key
                    }).map(|attr| attr.value.as_ref())
                };
                if name == "img" && !attr("src").is_some_and(image_url) {
                    if let Some(alt) = attr("alt") { output.push_str(&escape(alt)); }
                    return TokenSinkResult::Continue;
                }
                output.push_str(&format!("<{name}"));
                for attribute in &tag.attrs {
                    let key = attribute.name.local.as_ref();
                    let value = attribute.value.as_ref();
                    let keep = match (name, key) {
                        ("a", "href") => web_url(value),
                        ("img", "src") => image_url(value),
                        ("img", "alt") | (_, "title") | ("details", "open") => true,
                        ("ol", "start") => value.parse::<u32>().is_ok(),
                        ("td" | "th", "colspan" | "rowspan") => value.parse::<u8>().is_ok(),
                        ("td" | "th", "style") => matches!(value, "text-align: left" | "text-align: right" | "text-align: center"),
                        ("code", "class") => value.starts_with("language-") && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)),
                        // 围栏块生成器会发出的固定标记；状态只允许 pending，
                        // 模型原文里的 HTML 不能借这些类名冒充已经渲染好的富内容。
                        ("figure", "class") => value == "rich-block",
                        ("figure", "data-rich") => matches!(value, "chart" | "mermaid" | "stats" | "steps" | "compare"),
                        ("figure", "data-rich-state") => value == "pending",
                        ("div", "class") => matches!(value,
                            "rich-body" | "callout-head" | "callout-body"
                            | "callout callout-note" | "callout callout-tip" | "callout callout-important"
                            | "callout callout-warning" | "callout callout-danger"),
                        ("div", "data-callout") => matches!(value, "note" | "tip" | "important" | "warning" | "danger"),
                        ("pre", "class") => value == "rich-fallback",
                        ("figcaption", "class") => value == "rich-status",
                        _ => false,
                    };
                    if keep {
                        output.push_str(&format!(" {key}=\"{}\"", escape(value)));
                    }
                }
                if name == "img" { output.push_str(" loading=\"lazy\" referrerpolicy=\"no-referrer\""); }
                output.push('>');
                if !void {
                    if tag.self_closing { output.push_str(&format!("</{name}>")); }
                    else {
                        // callout 的标题来自模型原文，是纯文本；引用角标只处理正文。
                        let plain = name == "div" && attr("class") == Some("callout-head");
                        open.push((name.to_owned(), plain));
                    }
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn safe_html(html: &str, references: &[&crate::vault::Reference]) -> String {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(HtmlFilter { references, ..HtmlFilter::default() }, TokenizerOpts::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut result = tokenizer.sink.output.into_inner();
    for (element, _) in tokenizer.sink.open.into_inner().iter().rev() {
        result.push_str(&format!("</{element}>"));
    }
    result
}

fn append_citations(output: &mut String, mut text: &str, references: &[&crate::vault::Reference]) {
    use std::fmt::Write;
    while let Some((before, rest)) = text.split_once('[') {
        output.push_str(&escape(before));
        let digits = rest.bytes().take(4).take_while(u8::is_ascii_digit).count();
        if digits != 0 && rest.as_bytes().get(digits) == Some(&b']') {
            let number = &rest[..digits];
            let source = number.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                .and_then(|index| references.get(index))
                .filter(|source| web_url(&source.url));
            if let Some(source) = source {
                let _ = write!(output, "<a class=\"citation\" href=\"{}\" title=\"{}\" aria-label=\"打开来源 {number}：{}\">[{number}]</a>",
                    escape(&source.url), escape(source_title(source)), escape(source_title(source)));
                text = &rest[digits + 1..];
                continue;
            }
        }
        output.push('[');
        text = rest;
    }
    output.push_str(&escape(text));
}

fn source_title(source: &crate::vault::Reference) -> &str {
    let title = source.title.trim();
    if title.is_empty() { &source.url } else { title }
}

pub fn references(sources: &[&crate::vault::Reference], run: &str) -> String {
    use std::fmt::Write;
    let mut items = String::new();
    let mut count = 0;
    for (index, source) in sources.iter().enumerate().filter(|(_, source)| web_url(&source.url)) {
        let url = reqwest::Url::parse(&source.url).expect("allowed URL");
        let host = url.host_str().unwrap_or_default();
        let number = index + 1;
        count += 1;
        let title = escape(source_title(source));
        let _ = write!(items,
            "<li><a href=\"{}\" title=\"{title}\"><span class=\"source-number\">{number}</span>\
             <span class=\"source-label\"><span>{title}</span><small>{}</small></span>\
             <span class=\"source-external\">{}</span></a></li>",
            escape(&source.url), escape(host), crate::design::icon("open"));
    }
    if count == 0 { return String::new(); }
    format!("<details class=\"references\" data-source-run=\"{}\">\
             <summary>{}<span>{count} 个来源</span><span class=\"disclosure\">{}</span></summary><ol>{items}</ol></details>",
        escape(run), crate::design::icon("book"), crate::design::icon("chevron"))
}

/// 正文为空（或只有空白）时显示的占位段落。
pub fn placeholder(text: &str) -> String {
    format!("<p class=\"placeholder\">{}</p>", escape(text))
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// 更新小窗对话，新增消息或重译时可以定位到相应回复。
///
/// 流式输出每 30 毫秒来一段，整页重载会闪，所以只换 `<main>` 的内容。
/// 正文用 `serde_json` 转义成 JS 字符串字面量——模型输出里带引号、
/// 换行、`</script>` 都是常态，手拼字符串一定会漏。
pub fn update_script(body: &str, reveal: &str) -> String {
    let literal = serde_json::to_string(body).unwrap_or_else(|_| "\"\"".to_owned());
    let reveal = serde_json::Value::String(reveal.to_owned());
    format!(
        "(function(){{if(window.setAnswer){{window.setAnswer({literal},{reveal});}}}})()"
    )
}

/// 让页面里的某个控件拿到焦点。
///
/// 快捷聊天的输入框在 HTML 里，原生 `SetFocus` 够不着，只能让页面自己聚焦。
pub fn focus_script(id: &str) -> String {
    let literal = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_owned());
    format!("(function(){{var e=document.getElementById({literal});if(e){{e.focus();}}}})()")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_code_becomes_a_code_element() {
        assert_eq!(markdown("`x`").trim(), "<p><code>x</code></p>");
    }

    #[test]
    fn list_becomes_ul_and_li() {
        let html = markdown("- one\n- two\n");
        assert!(html.contains("<ul>"), "{html}");
        assert_eq!(html.matches("<li>").count(), 2, "{html}");
    }

    #[test]
    fn bold_becomes_strong() {
        assert_eq!(markdown("**hi**").trim(), "<p><strong>hi</strong></p>");
    }

    #[test]
    fn tables_get_their_own_scroll_box() {
        let html = markdown("| 项目 | 内容 |\n| --- | --- |\n| 部门 | PMT 云平台开发部 |\n");
        assert!(html.contains("<div class=\"table-scroll\"><table>"), "{html}");
        assert!(html.contains("</table></div>"), "{html}");
        // 带链接时走 safe_html 过滤，外层的类名不能被过滤掉。
        let filtered = markdown("| 列 |\n| --- |\n| [官网](https://example.com) |\n");
        assert!(filtered.contains("<div class=\"table-scroll\"><table>"), "{filtered}");
        assert!(filtered.contains("</table></div>"), "{filtered}");
        assert!(!filtered.contains("<table class"), "{filtered}");
    }

    #[test]
    fn focus_script_targets_the_draft_box() {
        let script = focus_script("draft");
        assert!(script.contains("getElementById(\"draft\")"), "{script}");
        assert!(script.contains(".focus()"), "{script}");
    }

    #[test]
    fn update_script_targets_the_panel_renderer() {
        let script = update_script("<p>x</p>", "latest");
        assert!(script.contains("window.setAnswer("), "{script}");
        assert!(script.contains(r#""<p>x</p>""#), "{script}");
    }

    #[test]
    fn update_script_escapes_quotes_and_newlines() {
        // 正文里出现引号与换行是常态，拼错就是整页白屏。
        let script = update_script("他说 \"行\"\n第二行", "");
        assert!(script.contains(r#"\"行\""#), "{script}");
        assert!(script.contains(r#"\n"#), "{script}");
        assert!(!script.contains("他说 \"行\"\n第二行\n"), "正文不该原样落进脚本");
    }

    #[test]
    fn raw_html_keeps_semantic_elements_but_drops_active_content() {
        let html = markdown("<div id='composer' style='position:fixed' onclick='doSomething()'><strong>保留</strong><script>unsafe</script><a href='java&#x73;cript:unsafe'>正文</a><img src='https://example.com/a.png' onerror='unsafe'></div>");
        assert!(html.contains("<strong>保留</strong>") && html.contains(">正文</a>"));
        assert!(html.contains("src=\"https://example.com/a.png\""));
        for forbidden in ["<script", "unsafe", "onclick", "style=", "onerror", "id=", "javascript:"] {
            assert!(!html.contains(forbidden), "{html}");
        }
    }

    #[test]
    fn placeholder_escapes_its_text() {
        let html = placeholder("<b>x</b>");
        assert_eq!(html, "<p class=\"placeholder\">&lt;b&gt;x&lt;/b&gt;</p>");
    }

    #[test]
    fn markdown_links_and_images_only_keep_web_urls() {
        let html = markdown("[来源](https://example.com) ![图](file:///private.png)");
        assert!(html.contains("href=\"https://example.com\""));
        assert!(!html.contains("file:"));
    }

    #[test]
    fn links_only_known_citations_without_renumbering_or_touching_code() {
        let source = |url: &str| crate::vault::Reference {
            title: "来源 <标题>".to_owned(),
            url: url.to_owned(),
            run_id: "run".to_owned(),
        };
        let first = source("https://example.com");
        let invalid = source("file:///private.html");
        let third = source("https://example.org");
        let sources = [&first, &invalid, &third];
        let html = cited_markdown("结论 [1][3]。未知 [2][4]。代码 \x60[1]\x60 与 [现有链接](https://example.net)。", &sources);
        assert_eq!(html.matches("class=\"citation\"").count(), 2, "{html}");
        assert!(html.contains(">[1]</a>") && html.contains(">[3]</a>"));
        assert!(html.contains("[2][4]") && html.contains("<code>[1]</code>"));
        assert!(!html.contains("file:"));
        let list = references(&sources, "run");
        assert!(list.contains("2 个来源") && list.contains(">3</span>") && list.contains("&lt;标题&gt;"));
    }

    #[test]
    fn math_survives_sanitizing_and_keeps_citations_out_of_tex() {
        let source = crate::vault::Reference {
            title: "来源".to_owned(),
            url: "https://example.com".to_owned(),
            run_id: "run".to_owned(),
        };
        let html = cited_markdown("结论 $a_[1]$ 与 [1] 及 $<b>$", &[&source]);
        assert!(html.contains("data-tex=\"a_[1]\""), "{html}");
        assert!(html.contains(">$a_[1]$</span>"), "{html}");
        assert_eq!(html.matches("class=\"citation\"").count(), 1, "{html}");
        assert!(html.contains("data-tex=\"&lt;b&gt;\""), "{html}");
        assert!(!html.contains("<b>"), "{html}");
    }

    #[test]
    fn markdown_keeps_line_breaks_in_translated_text() {
        assert!(markdown("第一行\n第二行").contains("第一行<br />\n第二行"));
    }

    #[test]
    fn chart_and_mermaid_fences_become_rich_blocks_with_escaped_fallback() {
        let source = "```chart\n{\"title\":\"<script>alert(1)</script>\",\"series\":[]}\n```\n\n```mermaid\nflowchart LR\nA --> B\n```\n";
        let html = markdown(source);
        assert_eq!(html.matches("<figure class=\"rich-block\"").count(), 2, "{html}");
        assert!(html.contains("data-rich=\"chart\""), "{html}");
        assert!(html.contains("data-rich=\"mermaid\""), "{html}");
        assert!(html.contains("data-rich-state=\"pending\""), "{html}");
        assert!(html.contains("class=\"rich-fallback\""), "{html}");
        assert!(html.contains("class=\"rich-body\""), "{html}");
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{html}");
        assert!(html.contains("A --&gt; B"), "{html}");
    }

    #[test]
    fn rich_blocks_survive_the_html_filter_with_references() {
        let source = crate::vault::Reference {
            title: "来源".to_owned(),
            url: "https://example.com".to_owned(),
            run_id: "run".to_owned(),
        };
        let html = cited_markdown(
            "```chart\n{\"series\":[{\"type\":\"bar\",\"data\":[1]}]}\n```\n\n<script>alert(1)</script>",
            &[&source],
        );
        assert!(html.contains("data-rich=\"chart\""), "{html}");
        assert!(html.contains("class=\"rich-block\""), "{html}");
        assert!(html.contains("class=\"rich-body\""), "{html}");
        assert!(html.contains("class=\"rich-fallback\""), "{html}");
        assert!(html.contains("class=\"rich-status\""), "{html}");
        assert!(html.contains("data-rich-state=\"pending\""), "{html}");
        assert!(!html.contains("<script"), "{html}");
    }

    #[test]
    fn unknown_fences_fall_back_to_plain_code() {
        let html = markdown("```sql\nSELECT 1;\n```\n");
        assert!(html.contains("<pre><code class=\"language-sql\">SELECT 1;"), "{html}");
        assert!(!html.contains("data-rich"), "{html}");
    }

    #[test]
    fn fence_language_is_matched_by_its_first_word_case_insensitively() {
        let html = markdown("```Chart title=one\n{}\n```\n");
        assert!(html.contains("data-rich=\"chart\""), "{html}");
        assert!(html.contains("data-rich-state=\"pending\""), "{html}");
    }

    #[test]
    fn images_must_use_https() {
        let html = markdown("![ok](https://example.com/a.png) ![bad](http://example.com/b.png)");
        assert!(html.contains("src=\"https://example.com/a.png\""), "{html}");
        assert!(!html.contains("http://example.com/b.png"), "{html}");
        let raw = markdown("<img src=\"http://example.com/c.png\" alt=\"raw\">");
        assert!(!raw.contains("http://example.com/c.png"), "{raw}");
        assert!(raw.contains("raw"), "{raw}");
    }

    #[test]
    fn callout_note_becomes_a_styled_card() {
        let html = markdown("> [!TIP] 先保住任务\n> **正文** 与 [1]\n");
        assert!(html.contains("<div class=\"callout callout-tip\" data-callout=\"tip\">"), "{html}");
        assert!(html.contains("<div class=\"callout-head\">先保住任务</div>"), "{html}");
        assert!(html.contains("<div class=\"callout-body\"><p><strong>正文</strong> 与 [1]</p>"), "{html}");
        assert!(!html.contains("[!TIP]"), "{html}");

        let styled = markdown("> [!NOTE] 读 **Rust**\n> 正文\n");
        assert!(styled.contains("<div class=\"callout-head\">读 Rust</div>"), "{styled}");
        let default = markdown("> [!NOTE]\n> 正文\n");
        assert!(default.contains("<div class=\"callout-head\">说明</div>"), "{default}");
    }

    #[test]
    fn callout_titles_are_plain_text_and_never_become_citations() {
        let source = crate::vault::Reference {
            title: "来源".to_owned(),
            url: "https://example.com".to_owned(),
            run_id: "run".to_owned(),
        };
        let html = cited_markdown("> [!NOTE] 参考 [1]\n> 正文 [1]", &[&source]);
        assert!(html.contains("<div class=\"callout-head\">参考 [1]</div>"), "{html}");
        assert!(html.contains("正文 <a class=\"citation\""), "{html}");
        assert_eq!(html.matches("class=\"citation\"").count(), 1, "{html}");
    }

    #[test]
    fn callout_fields_treat_control_characters_as_whitespace() {
        let html = markdown("> [!TIP] 第一\u{1}第二\u{7}\n> 正文\n");
        assert!(html.contains("<div class=\"callout-head\">第一 第二</div>"), "{html}");
        assert!(!html.contains('\u{1}') && !html.contains('\u{7}'), "{html}");
    }

    #[test]
    fn callout_falls_back_for_unknown_kind_and_plain_quotes() {
        for source in ["> [!UNKNOWN]\n> 正文\n", "> 正文\n"] {
            let html = markdown(source);
            assert!(!html.contains("class=\"callout "), "{html}");
            assert!(html.contains("正文"), "{html}");
        }
        assert!(markdown("> [!UNKNOWN]\n> 正文\n").contains("[!UNKNOWN]"));
        let code = markdown("```\n> [!NOTE]\n```\n");
        assert!(!code.contains("class=\"callout "), "{code}");
    }

    #[test]
    fn callout_keeps_body_in_the_same_paragraph_and_nested_blocks() {
        let html = markdown("> [!WARNING]\n> 正文第一行\n> 第二行\n");
        assert!(html.contains("callout-warning"), "{html}");
        assert!(html.contains("正文第一行<br />\n第二行"), "{html}");
        assert!(!html.contains("[!WARNING]"), "{html}");

        let list = markdown("> [!TIP]\n> - a\n> - b\n");
        assert!(list.contains("<div class=\"callout-body\"><ul>"), "{list}");
        assert_eq!(list.matches("<li>").count(), 2, "{list}");

        let nested = markdown("> [!TIP]\n> 外层\n>\n> > [!NOTE]\n> > 内层\n");
        assert_eq!(nested.matches("class=\"callout ").count(), 2, "{nested}");
        assert!(nested.contains("callout-tip") && nested.contains("callout-note"), "{nested}");

        let rich = markdown("> [!TIP]\n> 看这张图：\n>\n> ```stats\n> {\"items\":[]}\n> ```\n");
        assert!(rich.contains("data-rich=\"stats\""), "{rich}");
        assert!(rich.contains("class=\"callout-body\""), "{rich}");
    }

    #[test]
    fn rich_cards_are_figure_blocks_and_escape_their_fallback() {
        let html = markdown(
            "```stats\n{\"items\":[{\"label\":\"<script>x</script>\",\"value\":1}]}\n```\n\n\
             ```Steps\n{\"steps\":[{\"title\":\"a\"}]}\n```\n\n\
             ```compare\n{\"left\":{\"title\":\"L\",\"points\":[\"a\"]},\"right\":{\"title\":\"R\",\"points\":[\"b\"]}}\n```\n",
        );
        assert_eq!(html.matches("<figure class=\"rich-block\"").count(), 3, "{html}");
        for kind in ["stats", "steps", "compare"] {
            assert!(html.contains(&format!("data-rich=\"{kind}\"")), "{html}");
        }
        assert!(html.contains("data-rich-state=\"pending\""), "{html}");
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"), "{html}");
        assert!(!html.contains("<script>"), "{html}");
        assert!(html.contains("数据卡片解析失败，已显示原文。"), "{html}");
        assert!(html.contains("步骤解析失败，已显示原文。"), "{html}");
        assert!(html.contains("对比卡片解析失败，已显示原文。"), "{html}");
    }

    #[test]
    fn callout_markup_and_rich_cards_survive_the_filter() {
        let source = crate::vault::Reference {
            title: "来源".to_owned(),
            url: "https://example.com".to_owned(),
            run_id: "run".to_owned(),
        };
        let html = cited_markdown(
            "> [!TIP] 参考 [1]\n> 正文 [1]\n\n```stats\n{\"items\":[{\"label\":\"延迟\",\"value\":\"12 ms\"}]}\n```\n\n\
             <script>alert(1)</script><div data-rich=\"stats\" data-rich-state=\"ready\" onclick=\"x\">伪造</div>",
            &[&source],
        );
        assert!(html.contains("class=\"callout callout-tip\""), "{html}");
        assert!(html.contains("data-callout=\"tip\""), "{html}");
        assert!(html.contains("class=\"callout-head\""), "{html}");
        assert!(html.contains("class=\"callout-body\""), "{html}");
        assert!(html.contains("data-rich=\"stats\""), "{html}");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("onclick"), "{html}");
        assert!(!html.contains("data-rich-state=\"ready\""), "{html}");
        assert!(html.contains("伪造"), "{html}");
    }

}
