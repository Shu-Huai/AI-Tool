//! 把 Markdown 转成页面里的 HTML。
//!
//! 只做渲染，不碰窗口：这一层能在普通单测里钉住，
//! 换成 WebView 之后文档结构不会跟着控件一起漂。

use crate::theme::{Palette, Rgb};
use crate::ui::metric;

/// 用哪套配色。取自 `theme::Palette` 的两个常量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

impl Appearance {
    pub fn palette(self) -> Palette {
        match self {
            Appearance::Dark => Palette::DARK,
            Appearance::Light => Palette::LIGHT,
        }
    }
}

fn hex(color: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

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

/// 把正文套进完整文档。
///
/// 颜色与圆角都从既有令牌取，避免页面里出现第二套数字。
pub fn page(body: &str, appearance: Appearance) -> String {
    document(&format!("<main id=\"content\">{body}</main>"), "", appearance)
}

/// 页面外壳：CSS 变量 + `<body>` 里原样放入 `inner`，再追加 `extra`。
///
/// 抽出来是因为快捷聊天要在正文下面再放一个输入框——外壳只有一份，
/// 免得两套配色慢慢漂开。
pub(crate) fn document(inner: &str, extra: &str, appearance: Appearance) -> String {
    let palette = appearance.palette();
    let css = format!(
        ":root{{--bg:{bg};--surface:{surface};--raised:{raised};--fg:{fg};\
         --muted:{muted};--border:{border};--primary:{primary};--primary-text:{primary_text};\
         --code-bg:{code};--selection:{selection};--radius:{radius}px;\
         --space-1:{s1}px;--space-2:{s2}px;--space-3:{s3}px;--space-4:{s4}px;\
         --font-body:{font}px;--font-title:{title}px;--line:{line}}}",
        bg = hex(palette.background),
        surface = hex(palette.surface),
        raised = hex(palette.surface_raised),
        fg = hex(palette.foreground),
        muted = hex(palette.foreground_muted),
        border = hex(palette.border),
        primary = hex(palette.primary),
        primary_text = hex(palette.primary_text),
        code = hex(palette.code_background),
        selection = hex(palette.selection),
        radius = metric::RADIUS,
        s1 = metric::SPACE_1,
        s2 = metric::SPACE_2,
        s3 = metric::SPACE_3,
        s4 = metric::SPACE_4,
        font = metric::FONT_BODY,
        title = metric::FONT_TITLE,
        line = metric::LINE_HEIGHT,
    );

    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta name=\"color-scheme\" content=\"{scheme}\">\
         <style>{css}\
         body{{margin:0;padding:var(--space-4);background:var(--bg);color:var(--fg);\
         font-family:'Segoe UI','Microsoft YaHei',sans-serif;font-size:var(--font-body);\
         line-height:var(--line);overflow-wrap:break-word}}\
         .placeholder{{color:var(--muted)}}\
         p{{margin:0 0 var(--space-3)}}\
         h1,h2,h3{{margin:var(--space-3) 0 var(--space-2);font-size:var(--font-title)}}\
         ul,ol{{margin:0 0 var(--space-3);padding-left:var(--space-5,24px)}}\
         code{{background:var(--code-bg);border-radius:4px;padding:2px 6px;\
         font-family:Consolas,'Cascadia Mono',monospace}}\
         pre{{background:var(--code-bg);border-radius:var(--radius);padding:var(--space-3);\
         overflow-x:auto}}\
         pre code{{background:none;padding:0}}\
         blockquote{{margin:0 0 var(--space-3);padding-left:var(--space-3);\
         border-left:3px solid var(--border);color:var(--muted)}}\
         a{{color:var(--primary-text)}}\
         table{{border-collapse:collapse;margin:0 0 var(--space-3)}}\
         th,td{{border:1px solid var(--border);padding:var(--space-1) var(--space-2)}}\
         ::selection{{background:var(--selection)}}\
         </style></head><body>{inner}{extra}</body></html>",
        scheme = match appearance {
            Appearance::Dark => "dark",
            Appearance::Light => "light",
        },
    )
}

/// 快捷聊天用的页面：上面是对话正文，下面是输入框。
///
/// 输入框交给 HTML 而不是原生 EDIT，是为了和完整窗口共用一套对话外观；
/// 发送走 `ipc.postMessage`，正文仍由 `update_script` 整段替换。
pub fn chat_page(appearance: Appearance) -> String {
    let extra = "<style>\
        #composer{position:fixed;left:0;right:0;bottom:0;display:flex;gap:var(--space-2);\
        padding:var(--space-3);background:var(--surface);border-top:1px solid var(--border)}\
        #draft{flex:1;resize:none;background:var(--bg);color:var(--fg);\
        border:1px solid var(--border);border-radius:var(--radius);padding:var(--space-2);\
        font-family:inherit;font-size:var(--font-body)}\
        #send{background:var(--primary);color:var(--primary-text);border:0;\
        border-radius:var(--radius);padding:0 var(--space-4);font-size:var(--font-body);cursor:pointer}\
        body{padding-bottom:96px}\
        </style><script>\
        (function(){\
          var draft=document.getElementById('draft');\
          var composer=document.getElementById('composer');\
          function submit(){\
            var text=draft.value.trim();\
            if(!text)return;\
            ipc.postMessage(JSON.stringify({kind:'send',text:text}));\
            draft.value='';\
            draft.focus();\
          }\
          composer.addEventListener('submit',function(e){e.preventDefault();submit();});\
          draft.addEventListener('keydown',function(e){\
            if(e.key==='Enter'&&(e.ctrlKey||e.metaKey)){e.preventDefault();submit();}\
          });\
          draft.focus();\
        })()</script>";
    // 输入框和发送按钮必须真的在页面里：脚本找的是 #draft / #composer，
    // 只有样式和脚本而没有这两个元素，页面就是一块点不动的白。
    let inner = concat!(
        "<main id=\"content\"><p class=\"placeholder\">问点什么，Ctrl+Enter 发送。</p></main>",
        "<form id=\"composer\"><textarea id=\"draft\" rows=\"2\" placeholder=\"Ctrl+Enter 发送\"></textarea>",
        "<button id=\"send\" type=\"submit\">发送</button></form>"
    );
    document(inner, extra, appearance)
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
    fn chat_page_has_a_draft_box_and_an_ipc_send_hook() {
        let page = chat_page(Appearance::Dark);
        // 容器名必须和 update_script 找的一致，否则流式正文全落空。
        assert!(page.contains("id=\"content\""), "缺少正文容器");
        assert!(page.contains("id=\"draft\""), "缺少输入框");
        assert!(page.contains("ipc.postMessage"), "发送没有回传通道");
        assert!(page.contains("ctrlKey"), "Ctrl+Enter 没接上");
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

    #[test]
    fn page_embeds_the_body_and_theme_colors() {
        let html = page("<p>hello</p>", Appearance::Dark);
        assert!(html.contains("<main id=\"content\"><p>hello</p></main>"), "{html}");
        assert!(html.contains("<p>hello</p>"), "{html}");
        assert!(html.contains("#0b0a12"), "深色背景色没进来：{html}");
        assert!(html.contains("color-scheme\" content=\"dark\""), "{html}");
    }
}
