//! 把 Markdown 转成页面里的 HTML。
//!
//! 只做渲染，不碰窗口：这一层能在普通单测里钉住，
//! 换成 WebView 之后文档结构不会跟着控件一起漂。


/// Markdown 转正文 HTML。
///
/// 原始 HTML 一律转义：产品需求允许的是「安全的 HTML」，
/// 而模型输出里的 `<script>` 没有任何理由需要被执行。
pub fn markdown(source: &str) -> String {
    use pulldown_cmark::{html, Event, Options, Parser};

    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);

    // pulldown-cmark 默认把 Markdown 里夹带的原始 HTML 原样吐到输出，
    // `<script>` 也在内。这里把它们整体转成可见文本，
    // 页面里就只剩我们自己生成的标签。
    let events = Parser::new_ext(source, options).map(|event| match event {
        Event::Html(text) => Event::Text(text.into_string().into()),
        Event::InlineHtml(text) => Event::Text(text.into_string().into()),
        other => other,
    });

    let mut output = String::new();
    html::push_html(&mut output, events);
    output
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

/// 把已有页面的正文换成这段 HTML，并滚到底。
///
/// 流式输出每 30 毫秒来一段，整页重载会闪，所以只换 `<main>` 的内容。
/// 正文用 `serde_json` 转义成 JS 字符串字面量——模型输出里带引号、
/// 换行、`</script>` 都是常态，手拼字符串一定会漏。
pub fn update_script(body: &str) -> String {
    let literal = serde_json::to_string(body).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        "(function(){{var m=document.getElementById('content');\
         if(m){{m.innerHTML={literal};}}\
         window.scrollTo(0,document.body.scrollHeight);}})()"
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
    fn focus_script_targets_the_draft_box() {
        let script = focus_script("draft");
        assert!(script.contains("getElementById(\"draft\")"), "{script}");
        assert!(script.contains(".focus()"), "{script}");
    }

    #[test]
    fn update_script_targets_the_content_element() {
        let script = update_script("<p>x</p>");
        assert!(script.contains("getElementById('content')"), "{script}");
        assert!(script.contains(r#""<p>x</p>""#), "{script}");
    }

    #[test]
    fn update_script_escapes_quotes_and_newlines() {
        // 正文里出现引号与换行是常态，拼错就是整页白屏。
        let script = update_script("他说 \"行\"\n第二行");
        assert!(script.contains(r#"\"行\""#), "{script}");
        assert!(script.contains(r#"\n"#), "{script}");
        assert!(!script.contains("他说 \"行\"\n第二行\n"), "正文不该原样落进脚本");
    }

    #[test]
    fn raw_html_is_shown_as_text_not_run() {
        let html = markdown("<script>alert(1)</script>");
        assert!(
            !html.contains("<script>"),
            "原始 HTML 被原样保留，会在页面里执行：{html}"
        );
        assert!(html.contains("&lt;script&gt;"), "应当转成可见文本：{html}");
    }

    #[test]
    fn placeholder_escapes_its_text() {
        let html = placeholder("<b>x</b>");
        assert_eq!(html, "<p class=\"placeholder\">&lt;b&gt;x&lt;/b&gt;</p>");
    }

}
