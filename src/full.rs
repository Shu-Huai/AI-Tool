//! 完整窗口：左边历史会话，右边当前对话。
//!
//! 窗口与 WebView 的接线在这里；页面的 HTML 由纯函数拼出来，
//! 排序、分组、转义这些能在普通单测里钉住，不依赖真实窗口。
//!
//! 与两个小窗的差别：完整窗口是正常激活的普通窗口，关闭只隐藏；
//! 从历史点开一个会话只建立订阅，不重新发起生成；继续输入续在同一个会话上。

use super::{build_view, create_window, place_process_window, App, CLASS};
use crate::design::{self, ChatPage};
use crate::selection;
use crate::vault::{self, Entry, Role, RunPhase, Session, SessionSummary};
use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 完整窗口的初始逻辑尺寸：原型里窗口宽 1120，左栏 242。
const SIZE: (i32, i32) = (1120, 760);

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
        None => show(
            app,
            "新建会话",
            &design::welcome(),
        ),
    }
    true
}

/// 打开设置页（由左侧「设置」或托盘菜单触发）。
pub fn open_settings(app: &App) {
    // 从网页点击进来时还在 WebView2 的回调里，建窗口要挪回消息循环。
    unsafe { app.defer_settings() };
}

/// 把左侧历史列表按最近更新重画一遍。
pub fn render_history(app: &App) {
    let current = app.full.current.borrow().clone();
    let html = history_html(&sessions(app), current.as_deref(), vault::now_millis());
    app.full.run_script(&history_script(&html));
}

/// 打开一个历史会话：渲染全部消息；还在生成就只订阅，不重新发起。
pub fn render_session(app: &App, id: &str) {
    let loaded = app
        .vault
        .borrow()
        .as_ref()
        .and_then(|store| store.load(id).ok().flatten());
    let Some(session) = loaded else {
        show(
            app,
            "会话不见了",
            r#"<p class="notice">这个会话已经不在磁盘上了，刷新一下列表再看。</p>"#,
        );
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
    let title = session_title(&session);
    let html = transcript_html(&session, None);
    *app.full.session.borrow_mut() = Some(session);
    show(app, &title, &html);
    // 左侧高亮要跟着换，不然点开的和亮着的不是一个。
    render_history(app);
}

/// 清空右栏，回到「新建会话」。
pub fn new_session(app: &App) {
    app.full.current.replace(None);
    app.full.session.replace(None);
    show(app, "新建会话", &design::welcome());
    render_history(app);
    app.full.run_script("document.getElementById('draft').focus();");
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
    let html = transcript_html(&session, Some(text));
    full.run_script(&transcript_script(&html));
}

/// 页面发来的消息：打开会话、发消息、新建、设置等。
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
        Some("new") => new_session(app),
        Some("settings") => open_settings(app),
        Some("attach") => notice(app, "附件功能还没接入：现在只能把问题打在输入框里。"),
        Some("search-toggle") => {
            let on = message["on"].as_bool().unwrap_or(false);
            if on {
                notice(app, "搜索开关已记下，但这一轮还没有接入联网检索。");
            }
        }
        Some("diagnostic") => {
            if let Some(text) = message["text"].as_str() {
                selection::diagnostic(&format!("完整窗口：{text}"));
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
        // 新建会话里直接问：按快捷聊天入口建一条，和从托盘开小窗等价。
        unsafe { app.ask(crate::chat::Ask::Chat, Entry::Quick, "full", text) };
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
    // 标题栏也按界面的浅色处理，否则深色标题挂在浅色页面上很跳。
    app.painter.apply_title_bar(window);
    let mut client = RECT::default();
    GetClientRect(window, &mut client);
    let history = history_html(&sessions(app), None, vault::now_millis());
    let model = app.model_name();
    let hint = app.compose_hint();
    let html = page(&ChatPage {
        model: &model,
        history: &history,
        title: "新建会话",
        conversation: &design::welcome(),
        hint: &hint,
    });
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

fn entry_icon(entry: Entry) -> &'static str {
    match entry {
        Entry::Translate => "language",
        Entry::Search => "find",
        Entry::Explain => "book",
        Entry::Quick => "chat",
    }
}

/// 本地日历日（1970 起的天数），用来把历史分成「今天」和「更早」。
///
/// 直接按毫秒除以一天是 UTC 的日界，在东八区会把凌晨的会话算到前一天。
fn local_day(millis: u64) -> i64 {
    // Unix 毫秒 → FILETIME（1601 起的 100 纳秒）。
    let ticks = millis.saturating_add(11_644_473_600_000).saturating_mul(10_000);
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut system = SYSTEMTIME::default();
    let mut date = SYSTEMTIME::default();
    unsafe {
        // SystemTimeToTzSpecificLocalTime 传空时区就按本机当前时区算。
        if FileTimeToSystemTime(&utc, &mut system) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &system, &mut date) == 0
        {
            // 转不出来就退回 UTC 日界，分组的精度不如上面，但不至于整栏空掉。
            return (millis / 86_400_000) as i64;
        }
    }
    let (year, month, day) = (
        i64::from(date.wYear),
        i64::from(date.wMonth),
        i64::from(date.wDay),
    );
    // 公历日 → 1970 起的连续天数（Howard Hinnant 的 days_from_civil）。
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn session_title(session: &Session) -> String {
    if session.title.trim().is_empty() {
        "未命名会话".to_owned()
    } else {
        session.title.trim().to_owned()
    }
}

/// 左侧历史列表：最近更新在前，分成「今天 / 更早」两组。
pub fn history_html(sessions: &[SessionSummary], current: Option<&str>, now: u64) -> String {
    if sessions.is_empty() {
        return "<p class=\"side-empty\">还没有会话。发一次翻译、搜索、解释或聊天，就会出现在这里。</p>"
            .to_owned();
    }
    let mut ordered: Vec<&SessionSummary> = sessions.iter().collect();
    ordered.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    let today = local_day(now);
    let mut recent = String::new();
    let mut earlier = String::new();
    for session in ordered {
        let title = if session.title.trim().is_empty() {
            "未命名"
        } else {
            session.title.trim()
        };
        let row = format!(
            "<button class=\"side-row\" type=\"button\" data-history=\"{id}\" aria-current=\"{active}\">{icon}<span>{title}</span></button>",
            id = crate::render::escape(&session.id),
            active = if current == Some(session.id.as_str()) { "true" } else { "false" },
            icon = design::icon(entry_icon(session.entry)),
            title = crate::render::escape(title),
        );
        if local_day(session.updated_at) == today {
            recent.push_str(&row);
        } else {
            earlier.push_str(&row);
        }
    }
    let mut out = String::new();
    if !recent.is_empty() {
        out.push_str("<p class=\"history-group\">今天</p>");
        out.push_str(&recent);
    }
    if !earlier.is_empty() {
        out.push_str("<p class=\"history-group\">更早</p>");
        out.push_str(&earlier);
    }
    out
}

/// 右侧对话：逐条消息；`streaming` 有值就是这一轮还在长。
pub fn transcript_html(session: &Session, streaming: Option<&str>) -> String {
    let mut out = String::new();
    for message in &session.messages {
        out.push_str(&match message.role {
            Role::User => format!(
                "<div class=\"user-row\"><div class=\"user-bubble\">{}</div></div>",
                crate::render::escape(&message.text)
            ),
            Role::Assistant => assistant(&crate::render::markdown(&message.text)),
            Role::Tool | Role::Notice => format!(
                "<p class=\"notice\">{}</p>",
                crate::render::escape(&message.text)
            ),
        });
    }
    if let Some(text) = streaming {
        if text.trim().is_empty() {
            out.push_str(
                "<div class=\"assistant-row\">\
                 <span class=\"mark\"></span>\
                 <div class=\"response\"><p class=\"sub\">正在思考…<span class=\"stream\"></span></p></div></div>",
            );
        } else {
            out.push_str(&assistant(&format!(
                "{}<span class=\"stream\"></span>",
                crate::render::markdown(text)
            )));
        }
    }
    out.push_str(&match session.run.phase {
        RunPhase::Failed => format!(
            "<p class=\"notice\">这一轮失败：{}</p>",
            crate::render::escape(session.run.reason.as_deref().unwrap_or("未记录原因"))
        ),
        RunPhase::Cancelled => "<p class=\"notice\">这一轮已取消。</p>".to_owned(),
        _ => String::new(),
    });
    out
}

/// 一条助手消息：标记 + 正文 + 复制按钮。
fn assistant(html: &str) -> String {
    format!(
        "<div class=\"assistant-row\"><span class=\"mark\"></span>\
         <div class=\"response\">{html}\
         <div class=\"response-toolbar\">\
         <button class=\"icon-btn\" type=\"button\" title=\"复制回复\" aria-label=\"复制回复\" data-action=\"copy\">{copy}</button>\
         </div></div></div>",
        copy = design::icon("copy")
    )
}

/// 完整窗口的整页。
pub fn page(view: &ChatPage<'_>) -> String {
    design::chat_page(view)
}

fn history_script(html: &str) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setHistory({literal});")
}

fn transcript_script(html: &str) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setTranscript({literal});")
}

/// 同时换标题和正文，并把滚动条放到底。
fn show(app: &App, title: &str, html: &str) {
    let title = serde_json::to_string(title).unwrap_or_else(|_| "\"\"".to_owned());
    let html = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    app.full
        .run_script(&format!("window.setConversation({title},{html});"));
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
        assert!(html.contains("aria-current=\"true\""), "{html}");
        assert!(html.contains("今天"), "{html}");
    }

    #[test]
    fn history_groups_older_sessions_under_a_second_heading() {
        // 2026-01-01 与 2026-01-03（UTC），中间隔了两天，必然分属两组。
        let listing = [
            summary("a", "很早", 1_767_225_600_000),
            summary("b", "刚刚", 1_767_398_400_000),
        ];
        let html = history_html(&listing, None, 1_767_398_400_000);
        let today = html.find("今天").expect("今天分组");
        let earlier = html.find("更早").expect("更早分组");
        assert!(today < earlier, "{html}");
    }

    #[test]
    fn history_says_so_when_there_is_nothing_yet() {
        let html = history_html(&[], None, 1_000);
        assert!(html.contains("还没有会话"), "{html}");
    }

    fn sample_session(entry: Entry, phase: RunPhase) -> Session {
        Session {
            schema: vault::SCHEMA,
            id: "0000000001-00".to_owned(),
            entry,
            title: "问个问题".to_owned(),
            revision: 2,
            created_at: 1_000,
            updated_at: 2_000,
            run: Run {
                phase,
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
        }
    }

    #[test]
    fn transcript_renders_both_sides_and_the_running_round() {
        let session = sample_session(Entry::Quick, RunPhase::Streaming);

        let html = transcript_html(&session, Some("还在长"));

        // 用户原话按纯文本转义，助手正文才走 Markdown。
        assert!(html.contains("`代码` 怎么读"), "{html}");
        assert!(html.contains("<strong>这样</strong>"), "{html}");
        assert!(html.contains("user-bubble"), "{html}");
        assert!(html.contains("assistant-row"), "{html}");
        assert!(html.contains("class=\"stream\""), "流式正文要有光标");
        assert!(html.contains("还在长"), "流式正文要出现在最后");
        assert!(html.contains("data-action=\"copy\""), "助手消息要能复制");
    }

    #[test]
    fn transcript_shows_the_reason_a_round_failed() {
        let mut session = sample_session(Entry::Explain, RunPhase::Failed);
        session.run.reason = Some("端点连不上".to_owned());
        let html = transcript_html(&session, None);
        assert!(html.contains("这一轮失败：端点连不上"), "{html}");
    }

    #[test]
    fn page_has_the_hooks_the_scripts_touch() {
        let html = page(&ChatPage {
            model: "m",
            history: "<p>今天</p>",
            title: "t",
            conversation: "<p>b</p>",
            hint: "",
        });

        assert!(html.contains("id=\"history\""), "{html}");
        assert!(html.contains("id=\"content\""), "{html}");
        assert!(html.contains("id=\"composer\""), "{html}");
        assert!(html.contains("window.setHistory"), "{html}");
        assert!(html.contains("kind:'open'"), "{html}");
    }

    #[test]
    fn local_day_is_stable_for_the_same_moment() {
        let moment = 1_767_398_400_000u64;
        assert_eq!(local_day(moment), local_day(moment));
    }
}
