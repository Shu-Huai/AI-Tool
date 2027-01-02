//! 完整窗口：左边历史会话，右边当前对话。
//!
//! 窗口与 WebView 的接线在这里；页面的 HTML 由纯函数拼出来，
//! 排序、分组、转义这些能在普通单测里钉住，不依赖真实窗口。
//!
//! 与两个小窗的差别：完整窗口是正常激活的普通窗口，关闭只隐藏；
//! 从历史点开一个会话只建立订阅，不重新发起生成；继续输入续在同一个会话上。

use super::{App, ViewScripts};
use crate::shell;
use crate::design::{self, ChatPage};
use crate::selection;
use crate::settings;
use crate::vault::{self, Entry, Role, RunPhase, Session, SessionSummary, TurnMode};
use std::cell::{Cell, RefCell};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 完整窗口的初始逻辑尺寸：原型里窗口宽 1120，左栏 242。
pub(super) const SIZE: (i32, i32) = (1120, 760);

/// 完整窗口本体：一个窗口 + 一层 WebView。没有原生 `EDIT` 兜底——
/// 这里的画面（历史列表 + 分栏）没有纯文本等价物，起不来就直接报错。
pub struct Full {
    window: Cell<HWND>,
    view: RefCell<Option<tauri::WebviewWindow>>,
    /// 页面文档加载完成前排队的脚本。
    scripts: ViewScripts,
    /// 右侧当前打开的是哪个会话。
    current: RefCell<Option<String>>,
    /// 当前会话已经读进内存的内容：流式增量到达时整段重画，不必每个节拍读一次盘。
    pub(super) session: RefCell<Option<Session>>,
    /// 正文窗口还能往前读到哪里；`None` 表示已经到头。
    before: RefCell<Option<String>>,
}

impl Full {
    pub fn new(window: tauri::WebviewWindow) -> Self {
        Self {
            window: Cell::new(shell::window_handle(&window)),
            view: RefCell::new(Some(window)),
            scripts: ViewScripts::default(),
            current: RefCell::new(None),
            session: RefCell::new(None),
            before: RefCell::new(None),
        }
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    pub(super) fn release_view(&self) {
        drop(self.view.take());
        self.scripts.reset();
    }

    pub(super) fn run_script(&self, script: &str) {
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        if self.scripts.push(script.to_owned()) {
            let _ = view.eval(script);
        }
    }

    /// 页面文档就绪（首次导航完成）：把加载完成前攒下的脚本按顺序补上。
    pub(super) fn scripts_ready(&self) {
        let pending = self.scripts.loaded();
        let slot = self.view.borrow();
        let Some(view) = slot.as_ref() else {
            return;
        };
        for script in pending {
            let _ = view.eval(&script);
        }
    }
}

/// 打开完整窗口：已有就前置并刷新，没有就创建。创建失败返回 `false`。
pub fn open(app: &App) -> bool {
    open_at(app, None)
}

pub fn open_at(app: &App, session_id: Option<&str>) -> bool {
    let full = &app.full;
    if full.window.get().is_null() {
        return false;
    }
    let previous = full.current.borrow().clone();
    let current = session_id.map(str::to_owned).or_else(|| previous.clone());
    match current {
        Some(id) => draw_session(app, &id, previous.as_deref() != Some(id.as_str())),
        None => {
            show(app, "新建会话", &design::welcome());
            let on = app.pending_thinking("full").unwrap_or(true);
            app.full.run_script(&format!("window.setThinking({on});"));
            let permission = app.pending_permission("full").unwrap_or_default();
            app.apply_permission_script("full", permission);
            render_history(app);
        }
    }
    refresh_model(app);
    unsafe {
        let window = full.window.get();
        ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(window);
    }
    if app.updates.full_opened() {
        app.preferences.update_state(&app.updates.view());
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
    let page = sessions_page(app, 0, HISTORY_BATCH);
    let html = history_html(&page.sessions, current.as_deref(), vault::now_millis());
    app.full.run_script(&history_script(&html, page.has_more));
}

/// 同步轮询只刷新首屏已有行，不打断已经翻页加载的旧会话。
pub fn refresh_history(app: &App) {
    let current = app.full.current.borrow().clone();
    let page = sessions_page(app, 0, HISTORY_BATCH);
    let html = history_html(&page.sessions, current.as_deref(), vault::now_millis());
    app.full.run_script(&refresh_history_script(&html, page.has_more));
}

/// 打开一个历史会话：渲染全部消息；还在生成就只订阅，不重新发起。
pub fn render_session(app: &App, id: &str) {
    draw_session(app, id, true);
}

pub fn settle(app: &App, id: &str) {
    if app.full.current.borrow().as_deref() == Some(id) {
        draw_session(app, id, false);
    } else {
        render_history(app);
    }
}

fn draw_session(app: &App, id: &str, navigate: bool) {
    if navigate {
        app.invalidate_intents("full");
    }
    app.clear_pending_permission("full");
    // 生成中的会话必须整段读：流式重画按轮取下标，缺了前面的消息会错位。
    // 已经结束的会话只读会话头和最后几段，往前的留给上滚。
    let (loaded, before, incomplete) = {
        let store = app.vault.borrow();
        let meta = store.as_ref().and_then(|store| store.meta(id).ok().flatten());
        let incomplete = meta.as_ref().is_some_and(|meta| meta.phase != RunPhase::Streaming)
            && store
                .as_ref()
                .and_then(|store| store.manifest(id).ok().flatten())
                .is_some_and(|manifest| !manifest.complete);
        if incomplete {
            (None, None, true)
        } else {
            match store.as_ref() {
                Some(store) if meta.as_ref().is_some_and(|meta| meta.phase == RunPhase::Streaming) => {
                    (store.load(id).ok().flatten(), None, false)
                }
                Some(store) => match store.tail(id, TRANSCRIPT_TAIL) {
                    Ok(Some(transcript)) => {
                        let mut session = transcript.session;
                        session.messages = transcript.messages;
                        (Some(session), transcript.before, false)
                    }
                    _ => (None, None, false),
                },
                None => (None, None, false),
            }
        }
    };
    app.audience.borrow_mut().release("full");
    let Some(mut session) = loaded else {
        app.full.current.replace(None);
        app.full.session.replace(None);
        app.full.before.replace(None);
        set_running(app, false);
        app.apply_permission_script("full", vault::ToolPermission::Auto);
        if incomplete {
            show(
                app,
                "会话文件不完整",
                r#"<p class="notice">这台设备还没有下载完整的会话内容，已暂时隐藏。请在另一台设备上打开应用完成同步后再回来。</p>"#,
            );
        } else {
            show(app, "会话不见了", r#"<p class="notice">本地已找不到该会话。</p>"#);
        }
        render_history(app);
        return;
    };
    clear_stale_model(app, &mut session);
    let mut current_transcript = None;
    if session.run.is_running() {
        let binding = app.binding.borrow();
        if binding.as_ref().is_some_and(|binding| binding.id == id) {
            if let Some(live) = app.live.borrow().as_ref() {
                if session.run.run_id == live.id.to_string() {
                    app.audience.borrow_mut().watch("full", live.id);
                    current_transcript = Some(transcript_for_live(&session, &live_reply(live), live));
                }
            }
        }
        if current_transcript.is_none() {
            session.run.phase = RunPhase::Failed;
            session.run.reason = Some(crate::session::INTERRUPTED.to_owned());
        }
    }
    let title = session_title(&session);
    let thinking = session.thinking.unwrap_or(true);
    let permission = session.tool_permission.unwrap_or_default();
    let running = current_transcript.is_some();
    let html = current_transcript.unwrap_or_else(|| transcript_html(&session, None));
    app.full.current.replace(Some(session.id.clone()));
    app.full.session.replace(Some(session));
    app.full.before.replace(before);
    app.full.run_script("window.setPermissionBusy(false);");
    if navigate {
        show(app, &title, &html);
    } else {
        app.full.run_script(&transcript_script(&html));
    }
    let more = app.full.before.borrow().is_some();
    app.full.run_script(&format!("window.setOlder({more});"));
    app.full.run_script(&format!("window.setThinking({thinking});"));
    app.apply_permission_script("full", permission);
    set_running(app, running);
    render_history(app);
    refresh_model(app);
}

/// 会话 pin 指向已删除的模型时，清除它并回退默认模型；清除失败只记录，不阻塞页面渲染。
fn clear_stale_model(app: &App, session: &mut Session) {
    let Some(settings) = app.settings() else {
        return;
    };
    let Some(model) = session.model.clone() else {
        return;
    };
    if settings.contains_model(&model) {
        return;
    }
    let saved = app
        .vault
        .borrow_mut()
        .as_mut()
        .map(|store| store.set_model(&session.id, None, vault::now_millis()));
    match saved {
        Some(Ok(())) => session.model = None,
        Some(Err(error)) => {
            selection::diagnostic(&format!("清除失效的模型选择失败（{}）：{error}", session.id));
        }
        None => selection::diagnostic("清除失效的模型选择失败：本地会话不可用。"),
    }
}

/// 上滚到顶：往前再读一批正文，插在当前内容前面。
fn load_older(app: &App, message: &serde_json::Value) {
    let Some(id) = app.full.current.borrow().clone() else {
        return;
    };
    if message["id"].as_str() != Some(id.as_str()) {
        return;
    }
    let Some(before) = app.full.before.borrow().clone() else {
        app.full.run_script("window.setOlder(false);");
        return;
    };
    let transcript = app
        .vault
        .borrow()
        .as_ref()
        .and_then(|store| store.older(&id, &before, TRANSCRIPT_TAIL).ok().flatten());
    let Some(transcript) = transcript else {
        app.full.run_script("window.setOlder(false);");
        return;
    };
    let html = {
        let mut current = app.full.session.borrow_mut();
        let Some(session) = current.as_mut().filter(|session| session.id == id) else {
            return;
        };
        let html = messages_html(session, &transcript.messages);
        let mut merged = transcript.messages;
        let mut messages = std::mem::take(&mut session.messages);
        merged.append(&mut messages);
        session.messages = merged;
        html
    };
    app.full.before.replace(transcript.before);
    let literal = serde_json::to_string(&html).unwrap_or_else(|_| "\"\"".to_owned());
    let more = app.full.before.borrow().is_some();
    app.full.run_script(&format!("window.prependTranscript({literal},{more});"));
}

/// 完整窗口模型下拉当前应显示的 JSON 状态。
pub fn model_payload(app: &App) -> String {
    let settings = app.settings().unwrap_or_default();
    let selection = if current_id(app).is_some() {
        app.full
            .session
            .borrow()
            .as_ref()
            .and_then(|session| session.model.clone())
    } else {
        app.pending_model("full")
    };
    design::model_state_json(&settings, selection.as_ref())
}

pub fn refresh_model(app: &App) {
    let payload = model_payload(app);
    app.full.run_script(&format!("window.setModelState({payload});"));
}

pub fn run_view_script(app: &App, script: &str) {
    app.full.run_script(script);
}

pub fn set_running(app: &App, running: bool) {
    app.full.run_script(&format!("window.setRunning({running});"));
}

pub fn update_references(app: &App, run: u64, references: &[vault::Reference]) {
    let run_id = run.to_string();
    let mut current = app.full.session.borrow_mut();
    if let Some(session) = current.as_mut().filter(|session| session.run.run_id == run_id) {
        session.references.retain(|source| source.run_id != run_id);
        session.references.extend_from_slice(references);
    }
}

/// 清空右栏，回到「新建会话」。
pub fn new_session(app: &App) {
    app.invalidate_intents("full");
    app.clear_pending_thinking("full");
    app.clear_pending_permission("full");
    app.clear_pending_model("full");
    app.full.current.replace(None);
    app.full.session.replace(None);
    app.full.before.replace(None);
    app.audience.borrow_mut().release("full");
    set_running(app, false);
    app.full.run_script("window.setPermissionBusy(false);");
    show(app, "新建会话", &design::welcome());
    app.full.run_script("window.setThinking(true);");
    app.apply_permission_script("full", vault::ToolPermission::Auto);
    render_history(app);
    app.full.run_script("document.getElementById('draft').focus();");
    refresh_model(app);
}

pub fn current_id(app: &App) -> Option<String> {
    app.full.current.borrow().clone()
}

pub fn forget_deleted(app: &App, id: &str) {
    app.full.run_script(&format!("window.forgetDraft({});", serde_json::json!(id)));
    if app.full.current.borrow().as_deref() == Some(id) {
        new_session(app);
    }
}

/// 流式增量到了：把当前会话连同这段还在长的正文一起重画。
pub fn deliver(app: &App, run: u64, reply_html: &str) {
    let full = &app.full;
    let Some(session) = full.session.borrow().clone() else {
        return;
    };
    if session.run.run_id != run.to_string() {
        return;
    }
    let live = app.live.borrow();
    let html = live.as_ref().filter(|live| live.id == run).map_or_else(
        || transcript_html(&session, Some(reply_html)),
        |live| transcript_for_live(&session, reply_html, live),
    );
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
                    match app.message_uploads("full", message) {
                        Some(uploads) => unsafe { app.submit("full", text, uploads) },
                        None => unsafe { app.finish_send("full", false, text) },
                    }
                }
            }
        }
        Some("history-more") => {
            let offset = message["offset"].as_u64().unwrap_or(0) as usize;
            let epoch = message["epoch"].as_u64().unwrap_or(0);
            let limit = message["limit"]
                .as_u64()
                .map_or(HISTORY_BATCH, |value| value.clamp(1, 100) as usize);
            let current = app.full.current.borrow().clone();
            let page = sessions_page(app, offset, limit);
            let html = if page.sessions.is_empty() {
                String::new()
            } else {
                history_html(&page.sessions, current.as_deref(), vault::now_millis())
            };
            let literal = serde_json::to_string(&html).unwrap_or_else(|_| "\"\"".to_owned());
            app.full.run_script(&format!(
                "window.appendHistory({literal},{},{},{});",
                page.has_more, offset, epoch
            ));
        }
        Some("older") => load_older(app, message),
        Some("new") => new_session(app),
        Some("thinking") => {
            app.set_thinking("full", message["on"].as_bool().unwrap_or(false));
        }
        Some("model") => match (
            message["provider_id"].as_str(),
            message["model_id"].as_str(),
        ) {
            (Some(provider_id), Some(model_id)) => {
                app.set_full_model(settings::ModelRef {
                    provider_id: provider_id.to_owned(),
                    model_id: model_id.to_owned(),
                });
            }
            _ => refresh_model(app),
        },
        Some("tool-permission") => match message["value"]
            .as_str()
            .and_then(vault::ToolPermission::parse)
        {
            Some(permission) => {
                app.set_tool_permission("full", permission);
            }
            None => {
                app.revert_tool_permission("full");
            }
        },
        Some("approval") => {
            let token = message["token"].as_u64().unwrap_or(0);
            let allow = message["allow"].as_bool().unwrap_or(false);
            app.answer_approval(token, allow);
        }
        Some("delete-session") => {
            if let Some(id) = message["id"].as_str().filter(|id| current_id(app).as_deref() == Some(*id)) {
                match app.delete_conversation(id) {
                    Ok(()) => notice(app, "会话已删除。"),
                    Err(error) => notice(app, &error),
                }
            }
        }
        Some("pick-attachments") => app.pick_attachments("full", message),
        Some("paste-clipboard") => app.paste_clipboard("full", message),
        Some("stop") => unsafe { app.cancel_from("full"); },
        Some("settings") => open_settings(app),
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

/// 在右侧正文末尾补一句提示（没配置、会话不存在之类），不留白屏。
pub fn notice(app: &App, text: &str) {
    let literal = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    app.full.run_script(&format!("window.setNotice({literal});"));
}

/// Tauri 窗口由 WebView 自己铺满，不再需要按客户区贴边。
pub fn layout(_app: &App) {}

/// setup 里装好 App 之后，把完整窗口的初始页面挂上（页面表 → 导航 → 等 on_page_load 回放脚本）。
pub(super) fn mount(app: &App) {
    let history = history_html(
        &sessions_page(app, 0, HISTORY_BATCH).sessions,
        None,
        vault::now_millis(),
    );
    let model_state = model_payload(app);
    let hint = app.compose_hint();
    let html = page(&ChatPage {
        model_state: &model_state,
        history: &history,
        title: "新建会话",
        conversation: &design::welcome(),
        hint: &hint,
    });
    app.full.scripts.reset();
    shell::set_page("full", &html);
    if let Some(view) = app.full.view.borrow().as_ref() {
        shell::navigate(view, "full");
    }
}

/// 侧栏一次加载多少条会话。首屏和「再往下」都用这个数。
pub const HISTORY_BATCH: usize = 20;

/// 打开历史会话时一次读几轮正文；上滚再往前读这么多。
pub const TRANSCRIPT_TAIL: usize = 8;

fn sessions_page(app: &App, offset: usize, limit: usize) -> vault::SessionPage {
    app.vault
        .borrow()
        .as_ref()
        .and_then(|store| store.page(offset, limit).ok())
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
        let group = if local_day(session.updated_at) == today {
            "today"
        } else {
            "earlier"
        };
        let row = format!(
            "<button class=\"side-row\" type=\"button\" data-history=\"{id}\" data-group=\"{group}\" aria-current=\"{active}\" title=\"{title}\">{icon}<span>{title}</span></button>",
            id = crate::render::escape(&session.id),
            active = if current == Some(session.id.as_str()) { "true" } else { "false" },
            icon = design::icon(entry_icon(session.entry)),
            title = crate::render::escape(title),
            group = group,
        );
        if group == "today" {
            recent.push_str(&row);
        } else {
            earlier.push_str(&row);
        }
    }
    let mut out = String::new();
    if !recent.is_empty() {
        out.push_str(
            "<div class=\"history-section\" data-group=\"today\"><p class=\"history-group\">今天</p>",
        );
        out.push_str(&recent);
        out.push_str("</div>");
    }
    if !earlier.is_empty() {
        out.push_str(
            "<div class=\"history-section\" data-group=\"earlier\"><p class=\"history-group\">更早</p>",
        );
        out.push_str(&earlier);
        out.push_str("</div>");
    }
    out
}

/// 把保存的消息按会话顺序渲染。
pub fn messages_html(session: &Session, messages: &[vault::Message]) -> String {
    messages_html_with(session, messages, true)
}

/// 把一段消息按每一轮保存的 `mode` 渲染成对应的卡片。
///
/// `legacy_show_reasoning` 是旧会话没有逐轮记录时的默认：完整窗口看得到推理，
/// 小窗看不到；有记录的回合以记录为准。
fn messages_html_with(session: &Session, messages: &[vault::Message], legacy_show_reasoning: bool) -> String {
    let mut out = String::new();
    for message in messages {
        let run = message.run_id.as_deref().unwrap_or_default();
        let mode = session.mode_for(run);
        if message.role == Role::User && mode.is_special() {
            // 卡片模式不再重复画「原文」气泡；但自然语言发起的回合要留下用户实际输入的那句话。
            if let Some(input) = session.turn(run).and_then(|turn| turn.input.as_deref()) {
                out.push_str(&user_with_attachments(run, input, session.attachments.iter().filter(|attachment| {
                    message.run_id.as_deref() == Some(attachment.run_id.as_str())
                })));
            }
            continue;
        }
        let show_reasoning = session.reasoning_visible(run, legacy_show_reasoning);
        out.push_str(&match message.role {
            Role::User => user_with_attachments(run, &message.text, session.attachments.iter().filter(|attachment| {
                message.run_id.as_deref() == Some(attachment.run_id.as_str())
            })),
            Role::Assistant => {
                let sources: Vec<_> = session.references.iter().filter(|source| {
                    message.run_id.as_deref() == Some(source.run_id.as_str())
                }).collect();
                let work = stored_work(&message.work, &message.reasoning);
                let inner = reply_with_work(&message.text, &work, &sources, run, None, None, show_reasoning);
                turn_card(mode, &anchor_for(session, run), message_direction(message), &inner, run)
            }
            Role::Tool | Role::Notice => {
                let reasoning = if show_reasoning {
                    reasoning_details(&message.reasoning, message.run_id.as_deref().unwrap_or_default(), false, false)
                } else {
                    String::new()
                };
                format!("{reasoning}<p class=\"notice\">{}</p>", crate::render::escape(&message.text))
            }
        });
    }
    out
}

pub fn session_messages_without_reasoning(session: &Session, messages: &[vault::Message]) -> String {
    messages_html_with(session, messages, false)
}

/// 这一轮卡片顶部展示的原文：优先用保存下来的快照，旧数据退回同 run 的用户消息。
fn anchor_for(session: &Session, run: &str) -> String {
    session.turn(run).and_then(|turn| turn.anchor.clone())
        .or_else(|| {
            session.messages.iter()
                .find(|message| message.role == Role::User && message.run_id.as_deref() == Some(run))
                .map(|message| message.text.clone())
        })
        .unwrap_or_default()
}

fn message_direction(message: &vault::Message) -> Option<&vault::TranslationDirection> {
    match &message.reply_kind {
        Some(vault::ReplyKind::Translation(direction)) => Some(direction),
        _ => None,
    }
}

fn direction_for<'a>(session: &'a Session, run: &str) -> Option<&'a vault::TranslationDirection> {
    session.messages.iter()
        .find(|message| message.role == Role::Assistant && message.run_id.as_deref() == Some(run))
        .and_then(message_direction)
}

/// 按回合类型套对应卡片：聊天直接是气泡，翻译、检索摘要、解释各有自己的标题。
pub fn turn_card(
    mode: TurnMode,
    anchor: &str,
    direction: Option<&vault::TranslationDirection>,
    reply_html: &str,
    run: &str,
) -> String {
    use crate::render::escape;
    let run_attr = run_attr(run);
    match mode {
        TurnMode::Chat => reply_html.to_owned(),
        TurnMode::Translate => translation_turn(anchor, direction, reply_html, run),
        TurnMode::Search => format!(
            "<article class=\"search-turn\" data-turn=\"{run}\"{run_attr}>\
             <p class=\"turn-label search-label\">{icon}<span>检索摘要</span></p>\
             <p class=\"turn-anchor\">{anchor}</p>{reply_html}</article>",
            run = escape(run), icon = design::icon("find"), anchor = escape(anchor),
        ),
        TurnMode::Explain => format!(
            "<article class=\"explain-turn\" data-turn=\"{run}\"{run_attr}>\
             <p class=\"turn-label explain-label\">{icon}<span>解释</span></p>\
             <p class=\"turn-anchor\">{anchor}</p>{reply_html}</article>",
            run = escape(run), icon = design::icon("book"), anchor = escape(anchor),
        ),
    }
}

pub fn translation_turn(original: &str, direction: Option<&vault::TranslationDirection>, reply: &str, round: &str) -> String {
    use crate::render::escape;
    let run_attr = run_attr(round);
    let label = direction.map_or_else(|| "原文".to_owned(), |direction| {
        format!("{} <span class=\"sr-only\">译为</span>{} {}", escape(design::language_label(&direction.source)),
            design::icon("arrow"), escape(design::language_label(&direction.target)))
    });
    let original_text = format!("<p class=\"translation-original\">{}</p>", escape(original));
    let original_html = if original.chars().nth(96).is_some() || original.lines().nth(3).is_some() {
        let preview: String = original.chars().take(120).collect();
        format!("<details class=\"translation-source\" data-source-run=\"translation-{}\">\
                 <summary><span class=\"translation-preview translation-original\" aria-hidden=\"true\">{}</span>\
                 <span class=\"translation-expand\">展开原文</span><span class=\"translation-collapse\">收起原文</span>\
                 </summary>{original_text}</details>", escape(round), escape(&preview))
    } else {
        original_text
    };
    format!("<article class=\"translation-turn\"{run_attr}><p class=\"translation-direction\">{label}</p>\
             {original_html}{reply}</article>")
}

/// 右侧对话的流式内容、来源和终态接在消息列表后面。
pub fn transcript_html(session: &Session, current_reply: Option<&str>) -> String {
    transcript_html_with(session, current_reply, true)
}

pub fn transcript_html_without_reasoning(session: &Session, current_reply: Option<&str>) -> String {
    transcript_html_with(session, current_reply, false)
}

/// 较早对话被压缩后显示在记录顶部的摘要卡片；原文仍留在消息列表里。
fn context_summary_html(session: &Session) -> String {
    let context = &session.context;
    let Some(last) = context.last.as_ref() else { return String::new(); };
    if context.summary.trim().is_empty() { return String::new(); }
    format!(
        "<section class=\"context-summary-card\" aria-label=\"较早对话摘要\">\
         <div class=\"context-summary-head\"><span class=\"context-summary-title\">较早的 {turns} 轮对话已压缩为摘要（约 {before} → {after} tokens）</span>\
         <button class=\"btn line-btn context-summary-toggle\" type=\"button\" data-action=\"context-summary-toggle\" aria-expanded=\"false\">查看摘要</button></div>\
         <div class=\"context-summary-body\" hidden><p class=\"context-summary-note\">原文仍保存在下方记录中，未删除。</p><pre class=\"context-summary-text\">{summary}</pre></div></section>",
        turns = last.batch_user_turns,
        before = last.before_tokens,
        after = last.after_tokens,
        summary = crate::render::escape(&context.summary),
    )
}

fn transcript_html_with(session: &Session, current_reply: Option<&str>, show_reasoning: bool) -> String {
    let mut out = context_summary_html(session);
    out.push_str(&messages_html_with(session, &session.messages, show_reasoning));
    if let Some(reply_html) = current_reply {
        out.push_str(reply_html);
        return out;
    }
    let note = match session.run.phase {
        RunPhase::Failed => Some(format!("这一轮失败：{}", session.run.reason.as_deref().unwrap_or("未记录原因"))),
        RunPhase::Cancelled => Some("这一轮已停止。".to_owned()),
        RunPhase::Completed => session.run.reason.clone(),
        _ => None,
    };
    if session.run.phase == RunPhase::Completed {
        if let Some(note) = note {
            out.push_str(&format!("<p class=\"reply-note\">{}</p>", crate::render::escape(&note)));
        }
    } else {
        let sources: Vec<_> = session.references.iter()
            .filter(|source| source.run_id == session.run.run_id).collect();
        if !session.run.partial.is_empty() || !session.run.reasoning.is_empty() || note.is_some() || !sources.is_empty() {
            let work = stored_work(&session.run.work, &session.run.reasoning);
            let inner = reply_with_work(
                &session.run.partial, &work, &sources, &session.run.run_id, None, note.as_deref(), show_reasoning,
            );
            out.push_str(&turn_card(
                session.mode_for(&session.run.run_id),
                &anchor_for(session, &session.run.run_id),
                direction_for(session, &session.run.run_id),
                &inner,
                &session.run.run_id,
            ));
        }
    }
    out
}

fn transcript_for_live(session: &Session, reply_html: &str, live: &crate::live::Live) -> String {
    let run = live.id.to_string();
    let card = turn_card(live.mode, &live.anchor, live.direction.as_ref(), reply_html, &run);
    if let Some(old) = live.replaces.as_deref() {
        if let Some((question, next)) = crate::session::translation_turn(session, old) {
            let mut html = messages_html_with(session, &session.messages[..question], true);
            // 重译还是同一张翻译卡片，流式期间原来的用户消息也要留着。
            if let Some(input) = session.turn(old).and_then(|turn| turn.input.as_deref()) {
                html.push_str(&user_message_for(old, input));
            }
            html.push_str(&card);
            html.push_str(&messages_html_with(session, &session.messages[next..], true));
            return html;
        }
    }
    let mut html = context_summary_html(session);
    html.push_str(&messages_html_with(session, &session.messages, true));
    html.push_str(&card);
    html
}

pub fn user_message(text: &str) -> String {
    user_with_attachments("", text, std::iter::empty())
}

fn user_message_for(run: &str, text: &str) -> String {
    user_with_attachments(run, text, std::iter::empty())
}

/// 回合归属标记：空 run id（旧数据）不写属性，`COMMON_SCRIPT` 也不把它当回合。
fn run_attr(run: &str) -> String {
    if run.is_empty() {
        String::new()
    } else {
        format!(" data-run=\"{}\"", crate::render::escape(run))
    }
}

fn user_with_attachments<'a>(
    run: &str,
    text: &str,
    files: impl Iterator<Item = &'a vault::Attachment>,
) -> String {
    let files: String = files.map(|file| {
        let status = match file.state {
            vault::AttachmentState::Pending => " · 等待中",
            vault::AttachmentState::Ready => "",
            vault::AttachmentState::Failed => " · 读取失败",
        };
        format!(
            "<span class=\"attachment-chip\">{}<span>{}</span></span>",
            design::icon("clip"),
            crate::render::escape(&format!("{}{status}", file.name)),
        )
    }).collect();
    let files = if files.is_empty() { files } else { format!("<div class=\"attachment-list\">{files}</div>") };
    format!(
        "<div class=\"user-row\"{run_attr}><div class=\"user-bubble\">{text}{files}</div></div>",
        run_attr = run_attr(run),
        text = crate::render::escape(text)
    )
}

pub fn live_reply(live: &crate::live::Live) -> String {
    let sources: Vec<_> = live.references().iter().collect();
    let run = live.id.to_string();
    let mut html = reply_with_work(live.partial(), live.work(), &sources, &run, live.status(), None, live.thinking);
    if let Some(request) = live.approval() {
        html.push_str(&approval_card(request));
    }
    html
}

/// 「用户审批」模式的审批卡：显示本轮工具与参数摘要，等用户点允许或拒绝。
pub fn approval_card(request: &crate::chat::ApprovalRequest) -> String {
    use crate::render::escape;
    format!(
        "<div class=\"approval-card\" data-approval=\"{token}\" role=\"group\" aria-label=\"工具调用审批\">\
         <div class=\"approval-head\"><span class=\"approval-badge\">需要确认</span><span class=\"approval-tool\">{tool}</span></div>\
         <p class=\"approval-question\">允许这次工具调用吗？</p>\
         <p class=\"approval-detail\">{detail}</p>\
         <div class=\"approval-actions\">\
           <button class=\"btn line-btn\" type=\"button\" data-action=\"approval-deny\" data-token=\"{token}\">拒绝</button>\
           <button class=\"btn solid\" type=\"button\" data-action=\"approval-allow\" data-token=\"{token}\">允许</button>\
         </div></div>",
        token = request.token,
        tool = escape(tool_label(&request.tool)),
        detail = escape(&request.detail),
    )
}

pub fn reply(text: &str, sources: &[&vault::Reference], run: &str, status: Option<&str>, note: Option<&str>) -> String {
    reply_with_reasoning(text, "", sources, run, status, note)
}

fn reasoning_details(text: &str, run: &str, streaming: bool, has_status: bool) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let label = if streaming && !has_status { "思考中…" } else { "思考过程" };
    let open = if streaming { " open" } else { "" };
    format!(
        "<details class=\"reasoning\" data-source-run=\"reasoning-{}\"{open}>\
         <summary><span>{label}</span>{}</summary>\
         <div class=\"reasoning-text\" tabindex=\"0\">{}</div></details>",
        crate::render::escape(run), design::icon("chevron"), crate::render::escape(text)
    )
}

pub fn reply_with_reasoning(
    text: &str,
    reasoning: &str,
    sources: &[&vault::Reference],
    run: &str,
    status: Option<&str>,
    note: Option<&str>,
) -> String {
    let work = stored_work(&[], reasoning);
    reply_with_work(text, &work, sources, run, status, note, true)
}

pub fn reply_without_reasoning(
    text: &str,
    sources: &[&vault::Reference],
    run: &str,
    status: Option<&str>,
    note: Option<&str>,
) -> String {
    reply_with_work(text, &[], sources, run, status, note, false)
}

/// 旧数据没有工作链时，用推理文本回退出单条「思考过程」，保证历史仍能展示。
fn stored_work(work: &[vault::WorkItem], reasoning: &str) -> Vec<vault::WorkItem> {
    if work.is_empty() && !reasoning.is_empty() {
        vec![vault::WorkItem::Thinking { text: reasoning.to_owned() }]
    } else {
        work.to_vec()
    }
}

fn tool_label(name: &str) -> &'static str {
    match name {
        crate::chat::SEARCH_TOOL => "搜索",
        crate::chat::IMAGE_SEARCH_TOOL => "图片搜索",
        crate::chat::WEB_FETCH_TOOL => "读取网页",
        crate::chat::TERMINAL_TOOL => "运行命令",
        crate::chat::MEMORY_SEARCH_TOOL => "检索记忆",
        crate::chat::MEMORY_WRITE_TOOL => "写入记忆",
        crate::chat::MEMORY_DELETE_TOOL => "删除记忆",
        "docx" => "处理 Word 文档",
        "xlsx" => "处理 Excel 表格",
        "pptx" => "处理 PPT 演示文稿",
        "pdf" => "处理 PDF 文档",
        "read" => "读取文件",
        "write" => "写入文件",
        "edit" => "修改文件",
        "search" => "查找文件",
        "list" => "查看目录",
        "delete" => "删除文件",
        _ => "工具",
    }
}

/// 把工作链分成「流程」和「末尾正文」：最后一项可见工作（思考或工具）之后
/// 的正文才作为普通回答；之前的正文顺着流程展示，和卡片同一条纵向顺序。
fn split_work(work: &[vault::WorkItem], show_reasoning: bool) -> (&[vault::WorkItem], String) {
    use vault::WorkItem;
    let last = work.iter().rposition(|item| match item {
        WorkItem::Thinking { text } => show_reasoning && !text.trim().is_empty(),
        WorkItem::Tool { .. } => true,
        WorkItem::Text { .. } => false,
    });
    match last {
        Some(index) => {
            let tail = work[index + 1..].iter().filter_map(|item| match item {
                WorkItem::Text { text } => Some(text.as_str()),
                _ => None,
            }).collect();
            (&work[..=index], tail)
        }
        None => {
            let tail = work.iter().filter_map(|item| match item {
                WorkItem::Text { text } => Some(text.as_str()),
                _ => None,
            }).collect();
            (&[], tail)
        }
    }
}

/// 工作链：按发生顺序把思考过程、过程说明和工具调用一行一行画出来。
fn work_chain(
    work: &[vault::WorkItem],
    sources: &[&vault::Reference],
    run: &str,
    streaming: bool,
    has_status: bool,
    show_reasoning: bool,
) -> String {
    use crate::render::{cited_markdown, escape, markdown};
    use vault::{WorkItem, WorkState};
    let visible: Vec<(usize, &WorkItem)> = work.iter().enumerate().filter_map(|(index, item)| match item {
        WorkItem::Thinking { text } if show_reasoning && !text.trim().is_empty() => Some((index, item)),
        WorkItem::Tool { .. } => Some((index, item)),
        WorkItem::Text { text } if !text.trim().is_empty() => Some((index, item)),
        _ => None,
    }).collect();
    if visible.is_empty() {
        return String::new();
    }
    let count = visible.iter().filter(|(_, item)| !matches!(item, WorkItem::Text { .. })).count();
    let mut rows = String::new();
    for (position, (index, item)) in visible.iter().enumerate() {
        let last = position + 1 == visible.len();
        match item {
            WorkItem::Thinking { text } => {
                let active = streaming && !has_status && last;
                let label = if active { "思考中…" } else { "思考过程" };
                let open = if active { " open" } else { "" };
                rows.push_str(&format!(
                    "<details class=\"work-item work-thinking\" data-source-run=\"work-{run}-{index}\"{open}>\
                     <summary><span class=\"work-dot\" aria-hidden=\"true\"></span><span class=\"work-icon\">{}</span><span>{label}</span>{}</summary>\
                     <div class=\"reasoning-text\" tabindex=\"0\">{}</div></details>",
                    design::icon("bulb"), design::icon("chevron"), escape(text.trim()), run = escape(run),
                ));
            }
            WorkItem::Tool { name, state } => {
                let base = tool_label(name);
                let (label, status_class, mark) = match state {
                    WorkState::Running => (
                        format!("{base}中…"),
                        "running",
                        "<span class=\"work-spinner\" aria-hidden=\"true\"></span>".to_owned(),
                    ),
                    WorkState::Done => (format!("{base}完成"), "done", design::icon("check")),
                    WorkState::Failed => (format!("{base}失败"), "failed", design::icon("close")),
                };
                let icon = match name.as_str() {
                    name if name == crate::chat::IMAGE_SEARCH_TOOL => "eye",
                    name if name == crate::chat::SEARCH_TOOL => "find",
                    name if name == crate::chat::WEB_FETCH_TOOL => "globe",
                    name if name == crate::chat::TERMINAL_TOOL => "terminal",
                    name if name == crate::chat::MEMORY_SEARCH_TOOL
                        || name == crate::chat::MEMORY_WRITE_TOOL
                        || name == crate::chat::MEMORY_DELETE_TOOL => "bulb",
                    "docx" => "book",
                    "xlsx" => "folder",
                    "pptx" => "clip",
                    "pdf" => "download",
                    "read" => "book",
                    "write" => "download",
                    "edit" => "clip",
                    "search" => "find",
                    "list" => "folder",
                    "delete" => "trash",
                    _ => "terminal",
                };
                rows.push_str(&format!(
                    "<div class=\"work-item work-tool tool-{status_class}\" data-work-key=\"work-{run}-{index}\" data-tool=\"{}\">\
                     <span class=\"work-icon\">{}</span><span class=\"work-label\">{label}</span><span class=\"work-state\">{mark}</span></div>",
                    escape(name), design::icon(icon), run = escape(run), index = *index,
                ));
            }
            WorkItem::Text { text } => {
                let text = text.trim();
                let body = if sources.is_empty() { markdown(text) } else { cited_markdown(text, sources) };
                rows.push_str(&format!(
                    "<div class=\"work-text\" data-work-key=\"work-{run}-{index}\">{body}</div>",
                    run = escape(run), index = *index,
                ));
            }
        }
    }
    format!(
        "<details class=\"work-chain\" data-work-run=\"{run}\" open>\
         <summary class=\"work-chain-head\"><span>工作流</span><span class=\"work-chain-count\">{count} 项</span>{chevron}</summary>\
         <div class=\"work-chain-body\">{rows}</div></details>",
        run = escape(run),
        chevron = design::icon("chevron"),
    )
}

pub fn reply_with_work(
    text: &str,
    work: &[vault::WorkItem],
    sources: &[&vault::Reference],
    run: &str,
    status: Option<&str>,
    note: Option<&str>,
    show_reasoning: bool,
) -> String {
    use crate::render::{cited_markdown, escape, markdown, references};
    let running = status.is_some();
    let status_row = status.filter(|value| !value.is_empty());
    let has_body = !text.trim().is_empty();
    let streaming = running && !has_body;
    let work_has_text = work.iter().any(|item| matches!(item, vault::WorkItem::Text { .. }));
    let (flow, tail) = split_work(work, show_reasoning);
    let chain = work_chain(flow, sources, run, streaming, status_row.is_some(), show_reasoning);
    let progress = status_row.map_or_else(String::new, |value| {
        format!("<p class=\"reply-progress\" role=\"status\">{}<span class=\"stream\" aria-hidden=\"true\"></span></p>", escape(value))
    });
    let answer_text = if work_has_text { tail.trim() } else { text.trim() };
    let answer = if !answer_text.is_empty() && !sources.is_empty() {
        cited_markdown(answer_text, sources)
    } else if !answer_text.is_empty() {
        markdown(answer_text)
    } else {
        String::new()
    };
    let note = note.map_or_else(String::new, |note| format!("<p class=\"reply-note\">{}</p>", escape(note)));
    let reference_html = references(sources, run);
    let sourced = !reference_html.is_empty();
    // 来源汇总和复制按钮等这一轮真正结束再出现；流式中的引用仍按引用角标展示。
    let sources = if running { String::new() } else { reference_html };
    let copy = if has_body && !running {
        // 所有回复（含翻译、解释卡片）用同一个带文字的复制按钮，不再按有无来源分两套。
        format!("<button class=\"btn subtle copy-reply\" type=\"button\" title=\"复制回复\" \
                 aria-label=\"复制回复\" data-action=\"copy\">{}<span class=\"copy-reply-label\" aria-live=\"polite\">复制</span></button>",
            design::icon("copy"))
    } else {
        String::new()
    };
    let toolbar = if sourced || !copy.is_empty() {
        format!("<div class=\"response-toolbar{}\">{sources}{copy}</div>",
            if sourced { " response-toolbar-sources" } else { "" })
    } else {
        String::new()
    };
    let style = if sourced { " sourced-reply" } else { "" };
    let lookup = if sourced {
        format!("<div class=\"lookup-label\">{}<span>联网检索</span></div>", design::icon("globe"))
    } else {
        String::new()
    };
    format!(
        "<div class=\"assistant-row\"{run_attr}>{}\
         <div class=\"response{style}\">{lookup}{chain}{progress}<div class=\"answer-text\">{answer}</div>{note}{toolbar}</div></div>",
        design::mark(),
        run_attr = run_attr(run)
    )
}

/// 完整窗口的整页。
pub fn page(view: &ChatPage<'_>) -> String {
    design::chat_page(view)
}

fn history_script(html: &str, has_more: bool) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setHistory({literal},{has_more});")
}

fn refresh_history_script(html: &str, has_more: bool) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.refreshHistory({literal},{has_more});")
}

fn transcript_script(html: &str) -> String {
    let literal = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    format!("window.setTranscript({literal});")
}

/// 同时换标题和正文，并把滚动条放到底。
fn show(app: &App, title: &str, html: &str) {
    let title = serde_json::to_string(title).unwrap_or_else(|_| "\"\"".to_owned());
    let html = serde_json::to_string(html).unwrap_or_else(|_| "\"\"".to_owned());
    let id = serde_json::to_string(&*app.full.current.borrow()).unwrap_or_else(|_| "null".to_owned());
    app.full
        .run_script(&format!("window.setConversation({title},{html},{id});"));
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
    fn history_rows_carry_the_group_they_belong_to() {
        let now = 1_000_000_000_000;
        let listing = [summary("0000000001-00", "今天的事", now - 1_000)];

        let html = history_html(&listing, None, now);

        assert!(
            html.contains("data-history=\"0000000001-00\" data-group=\"today\""),
            "行自己的分组必须落在按钮上，追加时才知道放回哪一组：{html}"
        );
        assert!(html.contains("data-group=\"earlier\"") == false, "{html}");
    }

    #[test]
    fn older_sessions_are_marked_as_the_earlier_group() {
        let now = 1_000_000_000_000;
        let listing = [summary("0000000001-00", "很久以前", now - 30 * 24 * 3600 * 1000)];

        let html = history_html(&listing, None, now);

        assert!(
            html.contains("data-history=\"0000000001-00\" data-group=\"earlier\""),
            "{html}"
        );
        assert!(html.contains("data-group=\"today\"") == false, "{html}");
    }

    #[test]
    fn history_script_tells_the_page_whether_more_exist() {
        assert!(history_script("", true).contains("window.setHistory(\"\",true)"));
        assert!(history_script("", false).contains("window.setHistory(\"\",false)"));
    }

    #[test]
    fn refresh_history_script_keeps_loaded_pages() {
        assert!(refresh_history_script("", true).contains("window.refreshHistory(\"\",true)"));
        assert!(refresh_history_script("row", false).contains("window.refreshHistory(\"row\",false)"));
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
            thinking: None,
            tool_permission: None,
            model: None,
            turns: Vec::new(),
            context: Default::default(),
            run: Run {
                phase,
                run_id: "7".to_owned(),
                reason: None,
                partial: String::new(),
                reasoning: String::new(),
                work: Vec::new(),
            },
            messages: vec![
                Message {
                    role: Role::User,
                    text: "`代码` 怎么读".to_owned(),
                    at: 1_500,
                    run_id: Some("7".to_owned()),
                    reply_kind: None,
                    reasoning: String::new(),
                    work: Vec::new(),
                },
                Message {
                    role: Role::Assistant,
                    text: "**这样**读".to_owned(),
                    at: 1_600,
                    run_id: Some("7".to_owned()),
                    reply_kind: None,
                    reasoning: String::new(),
                    work: Vec::new(),
                },
            ],
            references: Vec::new(),
            attachments: Vec::new(),
            written: 0,
        }
    }

    #[test]
    fn context_summary_card_shows_scope_and_keeps_original_messages() {
        let mut session = sample_session(Entry::Quick, RunPhase::Completed);
        assert!(transcript_html(&session, None).find("context-summary-card").is_none());
        session.context = crate::vault::ContextState {
            summary: "目标：<压缩> 摘要".to_owned(),
            covered_messages: 2,
            anchor: "a".to_owned(),
            last: Some(crate::vault::CompactionRecord {
                at: 1,
                before_tokens: 30_000,
                after_tokens: 4_048,
                covered_messages: 2,
                batch_user_turns: 3,
                summary_calls: 1,
            }),
            calibration: None,
        };
        let html = transcript_html(&session, None);
        assert!(html.contains("较早的 3 轮对话已压缩为摘要（约 30000 → 4048 tokens）"), "{html}");
        assert!(html.contains("data-action=\"context-summary-toggle\""), "要有查看摘要按钮");
        assert!(html.contains("原文仍保存在下方记录中，未删除"));
        assert!(html.contains("目标：&lt;压缩&gt; 摘要"), "摘要需转义：{html}");
        assert!(html.contains("`代码` 怎么读"), "原文消息仍要渲染在摘要卡片下方");
        let (sender, receiver) = std::sync::mpsc::channel();
        drop(sender);
        let live = crate::live::Live::start(1, crate::chat::Ask::Chat, receiver, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let running = transcript_for_live(&session, "流式中", &live);
        assert!(running.contains("context-summary-card"), "流式重绘时摘要卡片保留");
    }

    #[test]
    fn transcript_renders_both_sides_and_the_running_round() {
        let session = sample_session(Entry::Quick, RunPhase::Streaming);

        let current = reply("还在长", &[], "8", Some("正在思考…"), None);
        let html = transcript_html(&session, Some(&current));

        // 用户原话按纯文本转义，助手正文才走 Markdown。
        assert!(html.contains("`代码` 怎么读"), "{html}");
        assert!(html.contains("<strong>这样</strong>"), "{html}");
        assert!(html.contains("user-bubble"), "{html}");
        assert!(html.contains("assistant-row"), "{html}");
        assert!(html.contains("还在长"), "流式正文要出现在最后");
        assert!(html.contains("data-action=\"copy\""), "助手消息要能复制");
        assert_eq!(html.matches("class=\"user-row\" data-run=\"7\"").count(), 1, "{html}");
        assert_eq!(html.matches("class=\"assistant-row\" data-run=\"7\"").count(), 1, "{html}");
    }

    #[test]
    fn legacy_messages_without_a_run_id_omit_the_entrance_attribute() {
        let mut session = sample_session(Entry::Quick, RunPhase::Completed);
        for message in &mut session.messages {
            message.run_id = None;
        }

        let html = transcript_html(&session, None);

        assert!(html.contains("class=\"user-row\""), "{html}");
        assert!(html.contains("class=\"assistant-row\""), "{html}");
        assert!(!html.contains("data-run="), "{html}");
    }

    #[test]
    fn full_transcript_shows_a_translation_turn_as_a_card() {
        let mut session = sample_session(Entry::Translate, RunPhase::Completed);
        session.messages[1].reply_kind = Some(vault::ReplyKind::Translation(vault::TranslationDirection {
            source: "中文".into(),
            target: "English".into(),
        }));
        let html = transcript_html(&session, None);
        assert!(html.contains("class=\"translation-turn\""));
        assert!(!html.contains("class=\"user-bubble\""));
        assert!(html.contains("`代码` 怎么读"), "卡片顶部是原文：{html}");
        assert!(html.contains(design::mark()));
        assert!(messages_html(&session, &session.messages).contains("class=\"translation-turn\""));
    }

    #[test]
    fn natural_language_turn_keeps_the_typed_input_above_its_card() {
        let mut session = sample_session(Entry::Quick, RunPhase::Completed);
        session.messages[0].text = "你是谁".to_owned();
        session.messages[1].reply_kind = Some(vault::ReplyKind::Translation(vault::TranslationDirection {
            source: "中文".into(),
            target: "English".into(),
        }));
        session.turns.push(vault::Turn {
            run_id: "7".into(),
            mode: vault::TurnMode::Translate,
            thinking: false,
            anchor: Some("你是谁".into()),
            replaces_run_id: None,
            input: Some("翻译：你是谁".into()),
        });

        let html = transcript_html(&session, None);
        let bubble = html.find("翻译：你是谁").expect("要显示用户实际输入的指令");
        let card = html.find("class=\"translation-turn\"").expect("翻译卡片");
        assert!(bubble < card, "指令气泡要在卡片上方：{html}");
        assert!(html.contains("class=\"user-bubble\""), "{html}");
        assert!(html.contains("<p class=\"translation-original\">你是谁</p>"), "{html}");

        // 小窗复用同一渲染器，同样保留自然语言指令。
        let small = session_messages_without_reasoning(&session, &session.messages);
        assert!(small.contains("翻译：你是谁"), "{small}");
    }

    #[test]
    fn each_turn_mode_picks_its_card_and_thinking_controls_visibility() {
        let direction = vault::TranslationDirection {
            source: "auto".into(),
            target: "中文".into(),
        };
        let mut search = sample_session(Entry::Search, RunPhase::Completed);
        search.messages[1].reasoning = "先检索再作答".into();
        // 元数据说这一轮是检索时，卡片以元数据为准，不被旧的 reply_kind 带偏。
        search.messages[1].reply_kind = Some(vault::ReplyKind::Translation(direction.clone()));
        search.turns.push(vault::Turn {
            run_id: "7".into(),
            mode: vault::TurnMode::Search,
            thinking: false,
            anchor: Some("查一下".into()),
            replaces_run_id: None,
            input: None,
        });
        let html = transcript_html(&search, None);
        assert!(html.contains("class=\"search-turn\""), "{html}");
        assert!(!html.contains("class=\"translation-turn\""));
        assert!(!html.contains("class=\"user-bubble\""), "检索卡片自带原文，不再重复气泡");
        assert!(html.contains("查一下"));
        assert!(!html.contains("先检索再作答"), "记录为关思考时不展示推理");

        let mut explain = sample_session(Entry::Explain, RunPhase::Completed);
        explain.messages[1].reasoning = "先想清楚再解释".into();
        explain.thinking = Some(false);
        explain.turns.push(vault::Turn {
            run_id: "7".into(),
            mode: vault::TurnMode::Explain,
            thinking: true,
            anchor: Some("解释一下".into()),
            replaces_run_id: None,
            input: None,
        });
        let html = transcript_html(&explain, None);
        assert!(html.contains("class=\"explain-turn\""), "{html}");
        assert!(html.contains("解释一下"));
        assert!(html.contains("先想清楚再解释"), "这一轮开了思考，重开历史也看得到推理");
        let small = session_messages_without_reasoning(&explain, &explain.messages);
        assert!(small.contains("class=\"explain-turn\""));
        assert!(small.contains("先想清楚再解释"), "小窗里这一轮开了思考，同样展示推理");

        // 同一个解释入口的会话里，后续聊天回合是普通气泡，不套解释卡片。
        let mut chat = sample_session(Entry::Explain, RunPhase::Completed);
        chat.messages[1].reasoning = "私下想一想".into();
        chat.turns.push(vault::Turn {
            run_id: "7".into(),
            mode: vault::TurnMode::Chat,
            thinking: false,
            anchor: None,
            replaces_run_id: None,
            input: None,
        });
        let html = transcript_html(&chat, None);
        assert!(html.contains("class=\"user-bubble\""), "{html}");
        assert!(!html.contains("class=\"explain-turn\""));
        assert!(!html.contains("私下想一想"));
    }

    #[test]
    fn live_retranslation_uses_the_original_turn_when_opened_in_full_window() {
        let mut session = sample_session(Entry::Translate, RunPhase::Streaming);
        let (_, receiver) = std::sync::mpsc::channel();
        let mut live = crate::live::Live::start(8, crate::chat::Ask::Translate, receiver, Default::default());
        live.mode = TurnMode::Translate;
        live.anchor = "一段原文".into();
        live.direction = Some(vault::TranslationDirection { source: "中文".into(), target: "Deutsch".into() });
        live.replaces = Some("7".into());
        let html = transcript_for_live(&session, &reply("Neue Übersetzung", &[], "8", Some("正在翻译…"), None), &live);
        assert_eq!(html.matches("class=\"user-bubble\"").count(), 0);
        assert_eq!(html.matches("class=\"translation-turn\"").count(), 1);
        assert!(html.contains("Neue Übersetzung"));
        assert!(!html.contains("<strong>这样</strong>"), "{html}");

        // 划词发起时记下的「翻译：原文」在重译流式期间同样保留。
        session.turns.push(vault::Turn {
            run_id: "7".into(),
            mode: vault::TurnMode::Translate,
            thinking: false,
            anchor: Some("一段原文".into()),
            replaces_run_id: None,
            input: Some("翻译：一段原文".into()),
        });
        let html = transcript_for_live(&session, &reply("Neue Übersetzung", &[], "8", Some("正在翻译…"), None), &live);
        assert_eq!(html.matches("class=\"user-bubble\"").count(), 1, "{html}");
        assert!(html.contains("翻译：一段原文"), "{html}");
        assert!(html.find("翻译：一段原文").unwrap() < html.find("Neue Übersetzung").unwrap());
    }

    #[test]
    fn failed_search_renders_the_saved_partial_reply_and_its_sources() {
        let mut session = sample_session(Entry::Search, RunPhase::Failed);
        session.messages.truncate(1);
        session.run.partial = "已收到一部分".to_owned();
        session.run.reason = Some("连接中断".to_owned());
        session.references.push(vault::Reference {
            title: "示例来源".to_owned(),
            url: "https://example.com".to_owned(),
            run_id: session.run.run_id.clone(),
        });
        let html = transcript_html(&session, None);
        assert!(html.contains("已收到一部分") && html.contains("连接中断"));
        assert!(html.contains(r#"href="https://example.com""#) && html.contains("示例来源"));
        assert!(html.contains(r#"<details class="references""#));
        assert!(html.contains("1 个来源") && html.contains("example.com"));
        assert!(html.contains("联网检索"));
        assert!(html.contains(r#"</div><p class="reply-note">这一轮失败：连接中断</p>"#));
    }

    #[test]
    fn progress_with_sources_has_no_copy_button_before_an_answer() {
        let source = vault::Reference {
            title: "示例来源".to_owned(), url: "https://example.com".to_owned(), run_id: "8".to_owned(),
        };
        let html = reply("", &[&source], "8", Some("思考中…"), None);
        assert!(html.contains(r#"role="status">思考中…"#));
        assert!(!html.contains("1 个来源"), "生成中不放出汇总的来源条：{html}");
        assert!(!html.contains("data-action=\"copy\""));
        let done = reply("答案", &[&source], "8", None, None);
        assert!(done.contains("1 个来源") && done.contains("data-action=\"copy\""), "{done}");
    }

    #[test]
    fn every_reply_uses_the_same_labelled_copy_button() {
        let source = vault::Reference {
            title: "示例来源".to_owned(), url: "https://example.com".to_owned(), run_id: "8".to_owned(),
        };
        // 有来源（搜索）与无来源（翻译、解释）的回复都渲染同一个带“复制”文字的按钮。
        for html in [reply("答案", &[], "8", None, None), reply("答案 [1]", &[&source], "8", None, None)] {
            let button = html
                .split("<button")
                .find(|part| part.contains("data-action=\"copy\""))
                .expect("结束后应有复制按钮");
            assert!(button.contains("class=\"btn subtle copy-reply\""), "{button}");
            assert!(button.contains("<span class=\"copy-reply-label\" aria-live=\"polite\">复制</span>"), "{button}");
            assert!(button.contains("<svg"), "按钮要保留复制图标：{button}");
        }
    }

    #[test]
    fn status_row_is_separate_from_the_answer_and_keeps_reasoning_collapsed() {
        let html = reply_with_reasoning("最终回答", "先核对来源", &[], "8", Some("回答中…"), None);
        assert!(html.contains(r#"role="status">回答中…"#));
        assert!(html.contains("<span>思考过程</span>"), "状态行存在时标题不再重复“思考中”");
        assert!(html.contains("最终回答") && !html.contains("data-action=\"copy\""));
    }

    #[test]
    fn thinking_status_is_not_duplicated_inside_the_reasoning_summary() {
        let html = reply_with_reasoning("", "先想", &[], "8", Some("思考中…"), None);
        assert!(html.contains(r#"role="status">思考中…"#));
        assert!(html.contains("<span>思考过程</span>"));
        assert!(!html.contains("<span>思考中…</span>"));
    }

    #[test]
    fn hidden_reasoning_keeps_the_answer_but_drops_saved_reasoning() {
        let mut session = sample_session(Entry::Search, RunPhase::Completed);
        session.messages[1].reasoning = "内部推理".to_owned();
        let full = messages_html(&session, &session.messages);
        let hidden = session_messages_without_reasoning(&session, &session.messages);
        assert!(full.contains("内部推理"));
        assert!(!hidden.contains("内部推理"));
        assert!(hidden.contains("<strong>这样</strong>"));
    }

    #[test]
    fn hidden_transcript_drops_the_running_reasoning() {
        let mut session = sample_session(Entry::Quick, RunPhase::Streaming);
        session.run.reasoning = "边想".to_owned();
        let reply = reply_without_reasoning("答案", &[], "7", Some("回答中…"), None);
        let html = transcript_html_without_reasoning(&session, Some(&reply));
        assert!(!html.contains("边想"));
        assert!(html.contains("答案") && html.contains(r#"role="status">回答中…"#));
    }

    #[test]
    fn long_translation_original_uses_a_collapsed_disclosure() {
        let original = "一段很长的原文。".repeat(30);
        let html = translation_turn(&original, None, "<p>译文</p>", "1");
        assert!(html.contains("<details class=\"translation-source\""));
        assert!(html.contains("data-source-run=\"translation-1\""));
        assert!(html.contains("展开原文"));
        assert!(html.contains(&original));
        assert!(!html.contains(" open"));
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
            model_state: "{}",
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
    fn work_chain_renders_thinking_and_tool_rows_in_order() {
        use vault::{WorkItem, WorkState};
        let work = vec![
            WorkItem::Thinking { text: "先想一下怎么查".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Done },
            WorkItem::Thinking { text: "再核对资料".to_owned() },
            WorkItem::Tool { name: "image_search".to_owned(), state: WorkState::Running },
        ];
        let html = reply_with_work("最终回答", &work, &[], "8", Some(""), None, true);
        assert!(html.contains(r#"<details class="work-chain" data-work-run="8" open>"#), "{html}");
        assert!(html.contains(r#"<summary class="work-chain-head"><span>工作流</span><span class="work-chain-count">4 项</span>"#), "{html}");
        assert!(!html.contains(">工作链<"), "标题改叫工作流");
        assert!(html.contains("搜索完成"));
        assert!(html.contains("图片搜索中…") && html.contains("work-spinner"));
        let first = html.find("先想一下怎么查").unwrap();
        let second = html.find("搜索完成").unwrap();
        let third = html.find("再核对资料").unwrap();
        let fourth = html.find("图片搜索中…").unwrap();
        assert!(first < second && second < third && third < fourth, "{html}");
        assert_eq!(html.matches("class=\"work-item work-thinking\"").count(), 2);
        assert_eq!(html.matches("work-tool tool-done").count(), 1);
        assert_eq!(html.matches("work-tool tool-running").count(), 1);
        assert!(!html.contains("class=\"reasoning\""), "旧的推理折叠块不再出现");
        assert!(html.contains(r#"data-source-run="work-8-0""#));
        assert!(html.contains(r#"data-source-run="work-8-2""#));
    }

    #[test]
    fn work_chain_rows_expose_stable_keys_for_streaming_updates() {
        use vault::{WorkItem, WorkState};
        let work = vec![
            WorkItem::Thinking { text: "先想一下".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Running },
            WorkItem::Text { text: "中间说明".to_owned() },
            WorkItem::Tool { name: "read".to_owned(), state: WorkState::Done },
        ];
        let html = work_chain(&work, &[], "9", true, false, true);
        assert!(html.contains(r#"data-source-run="work-9-0""#), "{html}");
        assert!(html.contains(r#"data-work-key="work-9-1""#), "{html}");
        assert!(html.contains(r#"data-work-key="work-9-2""#), "{html}");
        assert!(html.contains(r#"data-work-key="work-9-3""#), "{html}");
    }

    #[test]
    fn thinking_work_rows_show_an_icon_before_the_label() {
        use vault::WorkItem;
        let finished = work_chain(
            &[WorkItem::Thinking { text: "先想一想".to_owned() }],
            &[], "9", false, false, true,
        );
        assert!(finished.contains(&format!(
            r#"<span class="work-icon">{}</span><span>思考过程</span>"#,
            crate::design::icon("bulb")
        )), "{finished}");

        let active = work_chain(
            &[WorkItem::Thinking { text: "先想一想".to_owned() }],
            &[], "9", true, false, true,
        );
        assert!(active.contains(&format!(
            r#"<span class="work-icon">{}</span><span>思考中…</span>"#,
            crate::design::icon("bulb")
        )), "{active}");
    }

    #[test]
    fn hidden_reasoning_keeps_the_tool_rows_of_the_work_chain() {
        use vault::{WorkItem, WorkState};
        let work = vec![
            WorkItem::Thinking { text: "内部推理".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Done },
        ];
        let html = reply_with_work("答案", &work, &[], "8", None, None, false);
        assert!(!html.contains("内部推理"), "关闭思考时不展示思考正文");
        assert!(html.contains("搜索完成") && html.contains("class=\"work-chain\""));
        assert!(!html.contains("work-thinking"));
    }

    #[test]
    fn the_last_running_thinking_row_is_open_and_says_it_is_still_thinking() {
        let work = vec![vault::WorkItem::Thinking { text: "先想一想".to_owned() }];
        let html = reply_with_work("", &work, &[], "8", Some(""), None, true);
        assert!(html.contains(r#"class="work-item work-thinking" data-source-run="work-8-0" open"#), "{html}");
        assert!(html.contains("<span>思考中…</span>"));
        assert!(!html.contains("reply-progress"), "思考状态由工作链的那一行承担");
    }

    #[test]
    fn narration_between_work_rows_stays_in_order_and_the_final_text_stays_below() {
        use vault::{WorkItem, WorkState};
        let work = vec![
            WorkItem::Thinking { text: "先想".to_owned() },
            WorkItem::Text { text: "我先检索一下。".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Done },
            WorkItem::Thinking { text: "再想".to_owned() },
            WorkItem::Text { text: "最终回答。".to_owned() },
        ];
        let html = reply_with_work("我先检索一下。最终回答。", &work, &[], "8", None, None, true);
        assert!(html.contains("3 项"), "{html}");
        let think = html.find("先想").unwrap();
        let narration = html.find("我先检索一下").unwrap();
        let search = html.find("搜索完成").unwrap();
        let again = html.find("再想").unwrap();
        let final_answer = html.find("最终回答").unwrap();
        assert!(think < narration && narration < search && search < again && again < final_answer, "{html}");
        assert_eq!(html.matches("我先检索一下").count(), 1, "过程说明只出现在流程里：{html}");
        let after_chain = &html[html.find("work-chain-body").unwrap()..];
        let tail = &after_chain[after_chain.find("<div class=\"answer-text\">").unwrap()..];
        assert!(tail.contains("最终回答") && !tail.contains("我先检索一下"), "{html}");
    }

    #[test]
    fn progress_row_follows_the_work_chain_and_never_precedes_it() {
        let work = vec![vault::WorkItem::Tool { name: "tavily_search".to_owned(), state: vault::WorkState::Done }];
        let html = reply_with_work("回答", &work, &[], "8", Some("回答中…"), None, true);
        let chain = html.find("class=\"work-chain\"").unwrap();
        let progress = html.find("role=\"status\">回答中…").unwrap();
        let answer = html.find("class=\"answer-text\"").unwrap();
        assert!(chain < progress && progress < answer, "{html}");
    }

    #[test]
    fn empty_status_while_a_tool_is_running_still_hides_the_copy_button() {
        let work = vec![
            vault::WorkItem::Tool { name: "tavily_search".to_owned(), state: vault::WorkState::Running },
            vault::WorkItem::Text { text: "答案".to_owned() },
        ];
        let html = reply_with_work("答案", &work, &[], "8", Some(""), None, true);
        assert!(html.contains("搜索中…") && html.contains("答案"), "{html}");
        assert!(!html.contains("data-action=\"copy\""), "还在生成时不能提前放出复制按钮：{html}");
        assert!(!html.contains("reply-progress"), "空的进度文案不渲染进度行");
    }

    #[test]
    fn legacy_reasoning_without_a_work_chain_still_renders_as_thinking() {
        let mut session = sample_session(Entry::Search, RunPhase::Completed);
        session.messages[1].reasoning = "旧的推理".to_owned();
        let html = messages_html(&session, &session.messages);
        assert!(html.contains("旧的推理") && html.contains("class=\"work-item work-thinking\""));
        let hidden = session_messages_without_reasoning(&session, &session.messages);
        assert!(!hidden.contains("旧的推理"));
    }

    #[test]
    fn local_day_is_stable_for_the_same_moment() {
        let moment = 1_767_398_400_000u64;
        assert_eq!(local_day(moment), local_day(moment));
    }

    #[test]
    fn approval_card_shows_the_tool_and_escapes_the_detail() {
        let request = crate::chat::ApprovalRequest {
            token: 42,
            tool: crate::chat::SEARCH_TOOL.to_owned(),
            detail: "Rust <发布> & 更多".to_owned(),
        };
        let html = approval_card(&request);
        assert!(html.contains("data-approval=\"42\""));
        assert!(html.contains("搜索") && html.contains("允许这次工具调用吗？"));
        assert!(html.contains("Rust &lt;发布&gt; &amp; 更多"), "{html}");
        assert!(html.contains("data-action=\"approval-deny\" data-token=\"42\""));
        assert!(html.contains("data-action=\"approval-allow\" data-token=\"42\""));
        assert!(!html.contains("btn primary"), "用现有的 solid 主按钮样式：{html}");
        assert_eq!(tool_label(crate::chat::WEB_FETCH_TOOL), "读取网页");
        assert_eq!(tool_label("read"), "读取文件");
        assert_eq!(tool_label("write"), "写入文件");
        assert_eq!(tool_label("edit"), "修改文件");
        assert_eq!(tool_label("search"), "查找文件");
        assert_eq!(tool_label("list"), "查看目录");
        assert_eq!(tool_label("delete"), "删除文件");
        assert_eq!(tool_label(crate::chat::TERMINAL_TOOL), "运行命令");
    }

    #[test]
    fn terminal_work_row_uses_command_label_and_icon() {
        let work = vec![vault::WorkItem::Tool {
            name: crate::chat::TERMINAL_TOOL.to_owned(),
            state: vault::WorkState::Running,
        }];
        let html = work_chain(&work, &[], "9", true, false, true);
        assert!(html.contains("运行命令中…"), "{html}");
        assert!(html.contains("data-tool=\"terminal\""), "{html}");
        assert!(html.contains(&crate::design::icon("terminal")), "{html}");
        let work = vec![vault::WorkItem::Tool {
            name: crate::chat::TERMINAL_TOOL.to_owned(),
            state: vault::WorkState::Failed,
        }];
        let html = work_chain(&work, &[], "9", true, false, true);
        assert!(html.contains("运行命令失败"), "{html}");
    }

    #[test]
    fn office_work_rows_use_document_labels_and_icons() {
        let cases = [
            ("docx", "处理 Word 文档", "book"),
            ("xlsx", "处理 Excel 表格", "folder"),
            ("pptx", "处理 PPT 演示文稿", "clip"),
            ("pdf", "处理 PDF 文档", "download"),
        ];
        for (name, label, icon) in cases {
            assert_eq!(tool_label(name), label);
            let work = vec![vault::WorkItem::Tool { name: name.to_owned(), state: vault::WorkState::Running }];
            let html = work_chain(&work, &[], "9", true, false, true);
            assert!(html.contains(&format!("{label}中…")), "{html}");
            assert!(html.contains(&format!("data-tool=\"{name}\"")), "{html}");
            assert!(html.contains(&crate::design::icon(icon)), "{html}");
            let work = vec![vault::WorkItem::Tool { name: name.to_owned(), state: vault::WorkState::Failed }];
            let html = work_chain(&work, &[], "9", true, false, true);
            assert!(html.contains(&format!("{label}失败")), "{html}");
        }
    }

    #[test]
    fn live_reply_carries_the_approval_card_only_while_it_is_waiting() {
        use crate::live::Live;
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc::channel;
        use std::sync::Arc;
        let (sender, receiver) = channel();
        let mut live = Live::start(21, crate::chat::Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(crate::chat::Event::Approval(21, crate::chat::ApprovalRequest {
            token: 7,
            tool: "web_fetch".to_owned(),
            detail: "https://example.com/doc".to_owned(),
        })).unwrap();
        assert!(live.absorb().is_some());
        let html = live_reply(&live);
        assert!(html.contains("class=\"approval-card\""), "{html}");
        assert!(html.contains("https://example.com/doc") && html.contains("读取网页"), "{html}");
        sender.send(crate::chat::Event::Done(21, "完成".to_owned(), None)).unwrap();
        assert!(live.absorb().is_some());
        let done = live_reply(&live);
        assert!(!done.contains("approval-card"), "{done}");
    }

    #[test]
    fn memory_work_rows_use_labels_and_bulb_icon() {
        for (name, label) in [
            (crate::chat::MEMORY_SEARCH_TOOL, "检索记忆"),
            (crate::chat::MEMORY_WRITE_TOOL, "写入记忆"),
            (crate::chat::MEMORY_DELETE_TOOL, "删除记忆"),
        ] {
            assert_eq!(tool_label(name), label);
            let running = vec![vault::WorkItem::Tool { name: name.to_owned(), state: vault::WorkState::Running }];
            let html = work_chain(&running, &[], "9", true, false, true);
            assert!(html.contains(&format!("{label}中…")), "{html}");
            assert!(html.contains(&format!("data-tool=\"{name}\"")), "{html}");
            assert!(html.contains(&crate::design::icon("bulb")), "{html}");
            let done = vec![vault::WorkItem::Tool { name: name.to_owned(), state: vault::WorkState::Done }];
            assert!(work_chain(&done, &[], "9", true, false, true).contains(&format!("{label}完成")));
            let failed = vec![vault::WorkItem::Tool { name: name.to_owned(), state: vault::WorkState::Failed }];
            assert!(work_chain(&failed, &[], "9", true, false, true).contains(&format!("{label}失败")));
        }
    }

}
