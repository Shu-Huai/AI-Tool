//! 完整窗口：左边历史会话，右边当前对话。
//!
//! 窗口与 WebView 的接线在这里；页面的 HTML 由纯函数拼出来，排序、相对时间、
//! 转义这些能在普通单测里钉住，不依赖真实窗口。
//!
//! 与两个小窗的差别：完整窗口是正常激活的普通窗口，关闭只隐藏；
//! 从历史点开一个会话只建立订阅，不重新发起生成；继续输入续在同一个会话上。

use super::{build_view, create_window, place_process_window, App, CLASS};
use crate::render::{self, Appearance};
use crate::selection;
use crate::vault::{self, Entry, Role, RunPhase, Session, SessionSummary};
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 完整窗口比小窗大：左右分栏，尺寸不跟小窗令牌走。
const SIZE: (i32, i32) = (960, 640);

/// 完整窗口本体：一个窗口 + 一层 WebView。没有原生 `EDIT` 兜底——
/// 这里的画面（历史列表 + 分栏）没有纯文本等价物，起不来就直接报错。
pub struct Full {
    window: Cell<HWND>,
    view: RefCell<Option<wry::WebView>>,
    /// 右侧当前打开的是哪个会话。
    current: RefCell<Option<String>>,
    /// 当前会话的完整内容：流式增量到达时整段重画，不必每个节拍读一次盘。
    session: RefCell<Option<Session>>,
}

impl Full {
    pub fn new() -> Self {
        Self {
            window: Cell::new(null_mut()),
            view: RefCell::new(None),
            current: RefCell::new(None),
            session: RefCell::new(None),
        }
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    fn run_script(&self, script: &str) {
        if let Some(view) = self.view.borrow().as_ref() {
            let _ = view.evaluate_script(script);
        }
    }
}

/// 打开完整窗口：已有就前置并刷新，没有就创建。创建失败返回 `false`。
pub fn open(app: &App) -> bool {
    let full = &app.full;
    unsafe {
        if full.window.get().is_null() && !create(app) {
            return false;
        }
        let window = full.window.get();
        ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
    }
    // 每次打开都重新读一遍：小窗那边跑完的会话，这里要能立刻看到。
    render_history(app);
    let current = app.full.current.borrow().clone();
    match current {
        Some(id) => render_session(app, id.as_str()),
        None => app
            .full
            .run_script(&transcript_script("<p class=\"placeholder\">从左边的历史里选一个会话。</p>")),
    }
    true
}

/// 把左侧历史列表按最近更新重画一遍。
pub fn render_history(app: &App) {
    let current = app.full.current.borrow().clone();
    let html = history_html(&sessions(app), current.as_deref(), vault::now_millis());
    app.full.run_script(&history_script(&html));
}

/// 打开一个历史会话：渲染全部消息；还在生成就只订阅，不重新发起。
pub fn render_session(app: &App, id: &str) {
    let loaded = app.vault.borrow().as_ref().and_then(|store| store.load(id).ok().flatten());
    let Some(session) = loaded else {
        app.full.run_script(&transcript_script(
            "<p class=\"placeholder\">这个会话已经不在磁盘上了，刷新一下列表再看。</p>",
        ));
        selection::diagnostic(&format!("完整窗口要打开的会话不存在（{id}）"));
        return;
    };
    if session.run.is_running() {
        // 这条流若还归本进程管，订阅上就能继续收；已停的旧流不会有增量。
        if let Ok(run) = session.run.run_id.parse::<u64>() {
            app.audience.borrow_mut().watch("full", run);
        }
    }
    *app.full.current.borrow_mut() = Some(session.id.clone());
    let html = transcript_html(&session, None, vault::now_millis());
    *app.full.session.borrow_mut() = Some(session);
    app.full.run_script(&transcript_script(&html));
    // 左侧高亮要跟着换，不然点开的和亮着的不是一个。
    render_history(app);
}

/// 流式增量到了：把当前会话连同这段还在长的正文一起重画。
pub fn deliver(app: &App, run: u64, text: &str) {
    let full = &app.full;
    let Some(session) = full.session.borrow().clone() else {
        return;
    };
    if session.run.run_id != run.to_string() {
        return;
    }
    let html = transcript_html(&session, Some(text), vault::now_millis());
    full.run_script(&transcript_script(&html));
}

/// 页面发来的消息：`{"kind":"open","id":"…"}` 或 `{"kind":"send","text":"…"}`。
pub fn handle(app: &App, message: &serde_json::Value) {
    match message["kind"].as_str() {
        Some("open") => {
            if let Some(id) = message["id"].as_str() {
                render_session(app, id);
            }
        }
        Some("send") => {
            if let Some(text) = message["text"].as_str() {
                let text = text.trim();
                if !text.is_empty() {
                    send(app, text);
                }
            }
        }
        other => selection::diagnostic(&format!(
            "完整窗口发来一条看不懂的消息，已忽略（{other:?}）"
        )),
    }
}

/// 在当前打开的会话上接着问：续同一个会话，不走入口槽位。
pub fn send(app: &App, text: &str) {
    let Some(id) = app.full.current.borrow().clone() else {
        notice(app, "先从左边的历史里点开一个会话，再接着问。");
        return;
    };
    let entry = app
        .full
        .session
        .borrow()
        .as_ref()
        .map(|session| session.entry)
        .unwrap_or(Entry::Quick);
    unsafe { app.ask_in(&id, entry, text) };
}

/// 在右侧正文末尾补一句提示（没配置、会话不存在之类），不留白屏。
pub fn notice(app: &App, text: &str) {
    let literal = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    app.full.run_script(&format!("window.appendNotice({literal});"));
}

/// 窗口尺寸变了或换屏了，把渲染层贴回客户区。
pub fn layout(app: &App) {
    let full = &app.full;
    unsafe {
        let window = full.window.get();
        if window.is_null() {
            return;
        }
        let slot = full.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        let mut client = RECT::default();
        GetClientRect(window, &mut client);
        let _ = view.set_bounds(wry::Rect {
            position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
            size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(
                client.right.max(1) as u32,
                client.bottom.max(1) as u32,
            )),
        });
    }
}

/// 建窗口并挂上渲染层。渲染层起不来时给出可诊断的提示，不留白屏。
unsafe fn create(app: &App) -> bool {
    let window = match create_window(
        0,
        CLASS,
        "AI Tool",
        WS_OVERLAPPEDWINDOW,
        [CW_USEDEFAULT, CW_USEDEFAULT, 1, 1],
        null_mut(),
    ) {
        Ok(window) => window,
        Err(error) => {
            selection::diagnostic(&format!("完整窗口建不出来：{error}"));
            return false;
        }
    };
    // 窗口建出来才知道它在哪块屏；先按逻辑尺寸放大再居中。
    place_process_window(window, SIZE);
    let mut client = RECT::default();
    GetClientRect(window, &mut client);
    let history = history_html(&sessions(app), None, vault::now_millis());
    let transcript = "<p class=\"placeholder\">从左边的历史里选一个会话。</p>";
    let html = page(&history, transcript, app.appearance());
    match build_view(window, &html, client.right, client.bottom, "full") {
        Some(view) => {
            *app.full.view.borrow_mut() = Some(view);
            app.full.window.set(window);
            true
        }
        None => {
            selection::diagnostic("完整窗口的 WebView 起不来");
            let text = super::wide(
                "完整窗口的渲染层起不来：这台机器可能缺少 Microsoft Edge WebView2 运行时。\n\
                 装上 WebView2 Runtime 后再打开完整窗口。",
            );
            MessageBoxW(
                null_mut(),
                text.as_ptr(),
                super::wide("完整窗口无法显示").as_ptr(),
                MB_ICONERROR | MB_OK,
            );
            DestroyWindow(window);
            false
        }
    }
}

fn sessions(app: &App) -> Vec<SessionSummary> {
    app.vault
        .borrow()
        .as_ref()
        .and_then(|store| store.list().ok())
        .map(|listing| listing.sessions)
        .unwrap_or_default()
}

fn entry_label(entry: Entry) -> &'static str {
    match entry {
        Entry::Translate => "翻译",
        Entry::Search => "搜索",
        Entry::Explain => "解释",
        Entry::Quick => "快捷",
    }
}

/// 相对时间只给列表用：秒级新鲜度没有意义，分钟起步。
pub fn relative_time(now: u64, at: u64) -> String {
    if at == 0 {
        return String::new();
    }
    let delta = now.saturating_sub(at);
    if delta < 60_000 {
        "刚刚".to_owned()
    } else if delta < 3_600_000 {
        format!("{} 分钟前", delta / 60_000)
    } else if delta < 86_400_000 {
        format!("{} 小时前", delta / 3_600_000)
    } else {
        format!("{} 天前", delta / 86_400_000)
    }
}

/// 左侧历史列表：最近更新在前，空标题与富文本都要能安全显示。
pub fn history_html(sessions: &[SessionSummary], current: Option<&str>, now: u64) -> String {
    if sessions.is_empty() {
        return "<p class=\"placeholder\">还没有会话。在任何小窗里发一次生成就会出现在这里。</p>"
            .to_owned();
    }
    let mut ordered: Vec<&SessionSummary> = sessions.iter().collect();
    ordered.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    let mut out = String::new();
    for session in ordered {
        let title = if session.title.trim().is_empty() {
            "未命名"
        } else {
            session.title.trim()
        };
        let active = if current == Some(session.id.as_str()) {
            " class=\"active\""
        } else {
            ""
        };
        out.push_str(&format!(
            "<li data-id=\"{id}\"{active}><span class=\"title\">{title}</span>\
             <span class=\"meta\">{entry} · {time}</span></li>",
            id = render::escape(&session.id),
            title = render::escape(title),
            entry = entry_label(session.entry),
            time = relative_time(now, session.updated_at),
        ));
    }
    out
}

/// 右侧对话：标题 + 逐条消息；`streaming` 有值就是这一轮还在长。
pub fn transcript_html(session: &Session, streaming: Option<&str>, now: u64) -> String {
    let title = if session.title.trim().is_empty() {
        "未命名会话"
    } else {
        session.title.trim()
    };
    let mut out = format!(
        "<h1 class=\"session-title\">{}</h1>\
         <p class=\"placeholder\">{entry} · {time}</p>",
        render::escape(title),
        entry = entry_label(session.entry),
        time = relative_time(now, session.created_at),
    );
    for message in &session.messages {
        out.push_str(&match message.role {
            Role::User => format!(
                "<div class=\"turn user\"><div class=\"bubble\">{}</div></div>",
                render::markdown(&message.text)
            ),
            Role::Assistant => format!(
                "<div class=\"turn assistant\"><div class=\"bubble\">{}</div></div>",
                render::markdown(&message.text)
            ),
            Role::Tool | Role::Notice => format!(
                "<p class=\"placeholder\">{}</p>",
                render::escape(&message.text)
            ),
        });
    }
    if let Some(text) = streaming {
        if text.trim().is_empty() {
            out.push_str("<div class=\"turn assistant\"><div class=\"bubble placeholder\">正在思考…</div></div>");
        } else {
            out.push_str(&format!(
                "<div class=\"turn assistant\"><div class=\"bubble\">{}</div></div>",
                render::markdown(text)
            ));
        }
    }
    out.push_str(&match session.run.phase {
        RunPhase::Failed => format!(
            "<p class=\"placeholder\">这一轮失败：{}</p>",
            render::escape(session.run.reason.as_deref().unwrap_or("未记录原因"))
        ),
        RunPhase::Cancelled => "<p class=\"placeholder\">这一轮已取消。</p>".to_owned(),
        _ => String::new(),
    });
    out
}

/// 完整窗口的整页：左栏历史、右栏对话与输入框。
pub fn page(history: &str, transcript: &str, appearance: Appearance) -> String {
    let palette = appearance.palette();
    let hex = |color: crate::theme::Rgb| {
        format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
    };
    let extra = format!(
        "<style>\
         body{{margin:0;padding:0;height:100vh;overflow:hidden}}\
         #shell{{display:grid;grid-template-columns:300px 1fr;height:100vh}}\
         #history{{background:var(--surface);border-right:1px solid var(--border);\
         overflow-y:auto;padding:var(--space-3)}}\
         #history h2{{font-size:var(--font-body);color:var(--muted);margin:0 0 var(--space-3);\
         font-weight:600}}\
         #sessions{{list-style:none;margin:0;padding:0}}\
         #sessions li{{padding:var(--space-2);border-radius:var(--radius);cursor:pointer;\
         display:flex;flex-direction:column;gap:4px}}\
         #sessions li:hover{{background:var(--raised)}}\
         #sessions li.active{{background:{active};color:{active_text}}}\
         #sessions .title{{font-size:var(--font-body);overflow:hidden;\
         text-overflow:ellipsis;white-space:nowrap}}\
         #sessions .meta{{font-size:12px;color:var(--muted)}}\
         #sessions li.active .meta{{color:{active_text};opacity:.8}}\
         #pane{{display:flex;flex-direction:column;min-width:0}}\
         #content{{flex:1;overflow-y:auto;padding:var(--space-4)}}\
         .session-title{{font-size:var(--font-title);margin:0 0 var(--space-1)}}\
         .turn{{margin:0 0 var(--space-3)}}\
         .turn .bubble{{padding:var(--space-2) var(--space-3);border-radius:var(--radius)}}\
         .turn.user .bubble{{background:var(--raised)}}\
         .turn.assistant .bubble{{background:var(--surface)}}\
         #composer{{display:flex;gap:var(--space-2);padding:var(--space-3);\
         background:var(--surface);border-top:1px solid var(--border)}}\
         #draft{{flex:1;resize:none;background:var(--bg);color:var(--fg);\
         border:1px solid var(--border);border-radius:var(--radius);padding:var(--space-2);\
         font-family:inherit;font-size:var(--font-body)}}\
         #send{{background:var(--primary);color:var(--primary-text);border:0;\
         border-radius:var(--radius);padding:0 var(--space-4);font-size:var(--font-body);cursor:pointer}}\
         </style>",
        active = hex(palette.primary),
        active_text = hex(palette.primary_text),
    );
    let extra = format!(
        "{extra}<script>\
        (function(){{\
          var sessions=document.getElementById('sessions');\
          var content=document.getElementById('content');\
          sessions.addEventListener('click',function(e){{\
            var item=e.target.closest('li[data-id]');\
            if(!item)return;\
            ipc.postMessage(JSON.stringify({{kind:'open',id:item.getAttribute('data-id')}}));\
          }});\
          var draft=document.getElementById('draft');\
          var composer=document.getElementById('composer');\
          function submit(){{\
            var text=draft.value.trim();\
            if(!text)return;\
            ipc.postMessage(JSON.stringify({{kind:'send',text:text}}));\
            draft.value='';\
            draft.focus();\
          }}\
          composer.addEventListener('submit',function(e){{e.preventDefault();submit();}});\
          draft.addEventListener('keydown',function(e){{\
            if(e.key==='Enter'&&(e.ctrlKey||e.metaKey)){{e.preventDefault();submit();}}\
          }});\
          window.setHistory=function(html){{sessions.innerHTML=html;}};\
          window.setTranscript=function(html){{content.innerHTML=html;content.scrollTop=content.scrollHeight;}};\
          window.appendNotice=function(text){{\
            var p=document.createElement('p');\
            p.className='placeholder';\
            p.textContent=text;\
            content.appendChild(p);\
            content.scrollTop=content.scrollHeight;\
          }};\
        }})()</script>"
    );
    let inner = format!(
        "<div id=\"shell\"><aside id=\"history\"><h2>历史</h2>\
         <ul id=\"sessions\">{history}</ul></aside>\
         <section id=\"pane\"><main id=\"content\">{transcript}</main>\
         <form id=\"composer\"><textarea id=\"draft\" rows=\"3\" \
         placeholder=\"Ctrl+Enter 发送\"></textarea>\
         <button id=\"send\" type=\"submit\">发送</button></form></section></div>"
    );
    render::document(&inner, &extra, appearance)
}

fn history_script(html: &str) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setHistory({literal});")
}

fn transcript_script(html: &str) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setTranscript({literal});")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{Message, Run};

    fn summary(id: &str, title: &str, updated_at: u64) -> SessionSummary {
        SessionSummary {
            id: id.to_owned(),
            entry: Entry::Translate,
            title: title.to_owned(),
            updated_at,
            revision: 1,
            messages: 1,
            phase: RunPhase::Completed,
        }
    }

    #[test]
    fn history_puts_the_most_recently_updated_first() {
        let listing = [
            summary("0000000001-00", "旧", 1_000),
            summary("0000000002-00", "新", 9_000),
            summary("0000000003-00", "中", 5_000),
        ];

        let html = history_html(&listing, None, 9_000);

        let newest = html.find("新").expect("新会话");
        let middle = html.find("中").expect("中间会话");
        let oldest = html.find("旧").expect("旧会话");
        assert!(newest < middle && middle < oldest, "{html}");
    }

    #[test]
    fn history_escapes_titles_and_marks_the_open_session() {
        let listing = [summary("0000000001-00", "<img src=x onerror=1>", 1_000)];

        let html = history_html(&listing, Some("0000000001-00"), 60_000);

        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("&lt;img"), "{html}");
        assert!(html.contains("class=\"active\""), "{html}");
        assert!(html.contains("刚刚"), "{html}");
    }

    #[test]
    fn history_says_so_when_there_is_nothing_yet() {
        let html = history_html(&[], None, 1_000);
        assert!(html.contains("还没有会话"), "{html}");
    }

    #[test]
    fn relative_time_steps_from_minutes_to_days() {
        assert_eq!(relative_time(1_000 + 30_000, 1_000), "刚刚");
        assert_eq!(relative_time(1_000 + 5 * 60_000, 1_000), "5 分钟前");
        assert_eq!(relative_time(1_000 + 3 * 3_600_000, 1_000), "3 小时前");
        assert_eq!(relative_time(1_000 + 2 * 86_400_000, 1_000), "2 天前");
        assert_eq!(relative_time(9_999, 0), "");
    }

    #[test]
    fn transcript_renders_both_sides_and_the_running_round() {
        let session = Session {
            schema: vault::SCHEMA,
            id: "0000000001-00".to_owned(),
            entry: Entry::Quick,
            title: "问个问题".to_owned(),
            revision: 2,
            created_at: 1_000,
            updated_at: 2_000,
            run: Run {
                phase: RunPhase::Streaming,
                run_id: "7".to_owned(),
                reason: None,
            },
            messages: vec![
                Message {
                    role: Role::User,
                    text: "`代码` 怎么读".to_owned(),
                    at: 1_500,
                    run_id: Some("7".to_owned()),
                },
                Message {
                    role: Role::Assistant,
                    text: "**这样**读".to_owned(),
                    at: 1_600,
                    run_id: Some("7".to_owned()),
                },
            ],
            references: Vec::new(),
            attachments: Vec::new(),
        };

        let html = transcript_html(&session, Some("还在长"), 3_000);

        assert!(html.contains("<code>代码</code>"), "{html}");
        assert!(html.contains("<strong>这样</strong>"), "{html}");
        assert!(html.contains("turn user"), "{html}");
        assert!(html.contains("turn assistant"), "{html}");
        assert!(html.contains("还在长"), "流式正文要出现在最后");
    }

    #[test]
    fn transcript_shows_the_reason_a_round_failed() {
        let session = Session {
            schema: vault::SCHEMA,
            id: "0000000001-00".to_owned(),
            entry: Entry::Explain,
            title: "解释".to_owned(),
            revision: 3,
            created_at: 1_000,
            updated_at: 2_000,
            run: Run {
                phase: RunPhase::Failed,
                run_id: "8".to_owned(),
                reason: Some("端点连不上".to_owned()),
            },
            messages: vec![Message {
                role: Role::User,
                text: "讲一下".to_owned(),
                at: 1_500,
                run_id: Some("8".to_owned()),
            }],
            references: Vec::new(),
            attachments: Vec::new(),
        };

        let html = transcript_html(&session, None, 3_000);

        assert!(html.contains("这一轮失败：端点连不上"), "{html}");
    }

    #[test]
    fn page_has_the_three_places_the_scripts_touch() {
        let html = page("<li>a</li>", "<p>b</p>", Appearance::Dark);

        assert!(html.contains("id=\"sessions\""), "{html}");
        assert!(html.contains("id=\"content\""), "{html}");
        assert!(html.contains("id=\"composer\""), "{html}");
        assert!(html.contains("window.setHistory"), "{html}");
        assert!(html.contains("kind:'open'"), "{html}");
    }

    #[test]
    fn page_uses_the_requested_appearance() {
        let dark = page("", "", Appearance::Dark);
        let light = page("", "", Appearance::Light);
        assert_ne!(dark, light, "两套配色不能生成同一份页面");
    }
}
