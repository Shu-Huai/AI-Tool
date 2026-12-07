//! 与 OpenAI 兼容网关的流式对话。
//!
//! 请求体怎么拼、SSE 怎么解、扩展参数按什么顺序盖，全部交给 `rig`；
//! 本文件只负责「一次划词 → 一条提问」的组装，以及把模型层的增量事件
//! 翻成界面能直接画的东西。
//!
//! 之前这里是自己用 WinHTTP 拼 POST、自己解析 `data:` 行。那段代码能跑，
//! 但等于把 rig 已经做对的合并顺序和事件建模重写一遍，维护成本全落在
//! 自己身上，所以换掉了。

use crate::settings::Settings;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use futures::StreamExt;
use rig_core::completion::CompletionRequest;
use rig_core::providers::openai::{OpenAIConfig, Route};
use rig_core::streaming::{Item, StreamEvent};

/// 三个入口各自的提示词构造方式，决定「同一段选中文字怎么被问」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Translate,
    Search,
    Explain,
    /// 快捷聊天：用户直接输入问题，没有划词内容。
    Chat,
}

impl Ask {
    pub fn verb(self) -> &'static str {
        match self {
            Ask::Translate => "翻译",
            Ask::Search => "搜索",
            Ask::Explain => "解释",
            Ask::Chat => "对话",
        }
    }

    /// 带缓存的纯文本结果，方便在界面上先占位。
    pub fn placeholder(self) -> &'static str {
        match self {
            Ask::Translate => "正在翻译…",
            Ask::Search => "正在检索…",
            Ask::Explain => "正在解释…",
            Ask::Chat => "正在思考…",
        }
    }
}

/// 生成过程中推给界面的事件。全部带着 `id`，用来丢弃过期结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 正文增量。
    Delta(u64, String),
    /// 结束，附完整正文；第二个值非空时是需要额外告知用户的情况。
    Done(u64, String, Option<String>),
    /// 失败，附可以直接显示的原因。
    Failed(u64, String),
}

/// 一次生成的实测结果。
///
/// `reasoned` 单独计数，是为了能用测试钉住「推理确实被关掉了」——
/// 只看正文非空不够：推理吃掉配额时正文也会是空，但正文有内容时推理
/// 仍可能在偷偷跑。这个数字是唯一能证明扩展参数生效的观察点。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub answer: String,
    /// 收到的推理片段条数。配置里关掉推理后应当恒为 0。
    pub reasoned: usize,
    /// 是否因 `max_tokens` 被截断。
    pub truncated: bool,
}

/// 把入口 + 选中文字编成两条消息。
///
/// 翻译要求「只输出译文」，因为结果窗里塞解释会干扰对照阅读；
/// 解释和搜索则允许结构化输出，后面接 Markdown 渲染时会用上。
pub fn messages(ask: Ask, text: &str, language: &str) -> (String, String) {
    let system = match ask {
        Ask::Translate => format!(
            "你是翻译引擎。把用户提供的内容翻译成{language}，只输出译文本身，\
             不要解释、不要加引号、不要复述原文。保留原文的段落划分和专有名词。"
        ),
        Ask::Search => format!(
            "你是检索助手。用户会给你一段选中的文字，说明它可能涉及的概念、出处或背景，\
             用{language}回答。不确定的地方明确说不确定，不要编造来源。"
        ),
        Ask::Explain => format!(
            "你是讲解助手。用{language}解释用户选中的文字：先说它是什么意思，\
             再说它在上下文里的作用。面向有一定基础的读者，不要把他已知的东西再讲一遍。"
        ),
        Ask::Chat => format!(
            "你是对话助手。用户直接输入问题，你用{language}回答：先正面回答，必要的话再补依据；不确定的地方明确说不确定，不要编造。"
        ),
    };
    (system, text.trim().to_owned())
}

/// 把同一段对话里更早的轮次折进系统提示，让小窗能接着上次说。
///
/// 网关只稳定支持一条 user 消息，所以历史不进 `messages` 数组，
/// 而是作为前言挂在 system 里：既保留上下文，也不改变原有请求形状。
pub fn messages_with(
    ask: Ask,
    text: &str,
    language: &str,
    history: &[(bool, String)],
) -> (String, String) {
    let (system, user) = messages(ask, text, language);
    if history.is_empty() {
        return (system, user);
    }
    let mut said = String::new();
    for (from_user, line) in history {
        said.push_str(if *from_user { "用户：" } else { "助手：" });
        said.push_str(line.trim());
        said.push('\n');
    }
    let system = format!(
        "{system}\n\n下面是这段对话里更早的内容，回答时要接着它，不要重复：\n{said}"
    );
    (system, user)
}

/// 一次生成的同步入口：建运行时、跑完、返回结果。
///
/// 界面侧是 Win32 消息循环，调用方已经在自己开的线程里，所以这里用
/// 单线程运行时阻塞跑完即可，不需要把异步泄漏到界面层。
pub fn once(
    settings: &Settings,
    ask: Ask,
    text: &str,
    history: &[(bool, String)],
    on_delta: &mut dyn FnMut(&str),
    stop: &AtomicBool,
) -> Result<Report, String> {
    if !settings.is_configured() {
        return Err(
            "还没有配置密钥：settings.json 里的 api_key 是空的。填好后重开窗口。".to_owned(),
        );
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("建不了异步运行时：{error}"))?;
    runtime.block_on(walk(settings, ask, text, history, on_delta, stop))
}

async fn walk(
    settings: &Settings,
    ask: Ask,
    text: &str,
    history: &[(bool, String)],
    on_delta: &mut dyn FnMut(&str),
    stop: &AtomicBool,
) -> Result<Report, String> {
    let endpoint = settings.endpoint.trim().trim_end_matches('/');
    let client = OpenAIConfig::new(settings.api_key.trim())
        .with_base_url(endpoint)
        // 这个网关只实现 Chat Completions。rig 默认走 Responses，
        // 不显式切过来的话扩展参数会被静默丢弃。
        .with_route(Route::Chat)
        .client();
    let model = client.chat(settings.model.trim());

    let (system, user) = messages_with(ask, text, &settings.language, history);
    let mut request = CompletionRequest::new(user).preamble(system);
    if let Some(params) = settings.extra_params() {
        request = request.additional_params(params);
    }
    if settings.max_tokens > 0 {
        request = request.max_tokens(u64::from(settings.max_tokens));
    }

    let mut stream = model
        .stream(request)
        .map_err(|error| format!("构造请求失败：{error}"))?;

    let mut report = Report::default();
    while let Some(item) = stream.next().await {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match item {
            Ok(Item::Event(StreamEvent::Text { text, .. })) => {
                report.answer.push_str(&text);
                on_delta(&text);
            }
            Ok(Item::Event(StreamEvent::Reasoning { .. })) => {
                report.reasoned += 1;
            }
            // 工具调用、图片、未知负载都跟「划词问答」无关，跳过。
            Ok(_) => {}
            Err(error) => return Err(explain(settings, &error.to_string())),
        }
    }

    // 流已经结束或被打断，partial 里带着折叠好的结束状态。
    let partial = stream.partial();
    report.truncated = partial.raw["choices"][0]["finish_reason"] == "length";

    if report.answer.is_empty() {
        return Err(if report.reasoned > 0 {
            "只收到了推理内容，没有正文。多半是 max_tokens 太小，推理把配额吃光了：\
             把 settings.json 的 max_tokens 调大，或把 provider_params 里的 \
             reasoning_effort 设成 \"off\"。"
                .to_owned()
        } else {
            "网关没有返回任何内容。".to_owned()
        });
    }
    Ok(report)
}

/// 把模型层的错误翻成能直接给人看的一句话。
fn explain(_settings: &Settings, error: &str) -> String {
    let lowered = error.to_lowercase();
    if lowered.contains("401") || lowered.contains("403") || lowered.contains("unauthorized") {
        return format!("密钥被拒绝（{error}）。检查 settings.json 里的 api_key。");
    }
    if lowered.contains("400") && lowered.contains("reasoning") {
        return format!(
            "网关不接受这个 reasoning_effort（{error}）。这个网关只认 \"off\"，\
             在 settings.json 的 provider_params 里改成 \"off\"。"
        );
    }
    format!("网关报错：{error}")
}

/// 跑一次生成并把增量推给界面；`id` 用来让界面丢弃过期结果。
pub fn run(
    settings: &Settings,
    ask: Ask,
    text: &str,
    history: &[(bool, String)],
    id: u64,
    sender: &Sender<Event>,
    stop: &AtomicBool,
) -> Result<(String, Option<String>), String> {
    let mut send = |delta: &str| {
        let _ = sender.send(Event::Delta(id, delta.to_owned()));
    };
    match once(settings, ask, text, history, &mut send, stop) {
        Ok(report) => {
            let note = report
                .truncated
                .then(|| "回复被 max_tokens 截断，可以在 settings.json 里调大。".to_owned());
            Ok((report.answer, note))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_asks_for_the_translation_only() {
        let (system, user) = messages(Ask::Translate, "  The quick brown fox  ", "简体中文");
        assert!(system.contains("简体中文"), "目标语言要进提示词：{system}");
        assert!(
            system.contains("只输出译文"),
            "翻译必须要求只输出译文：{system}"
        );
        assert_eq!(user, "The quick brown fox", "用户消息应去掉首尾空白");
    }

    #[test]
    fn explain_and_search_share_the_language_but_not_the_instruction() {
        let (explain, _) = messages(Ask::Explain, "x", "English");
        let (search, _) = messages(Ask::Search, "x", "English");
        assert!(explain.contains("English") && search.contains("English"));
        assert_ne!(explain, search, "三个入口的提示词必须不同");
        assert!(
            search.contains("不要编造来源"),
            "搜索入口要禁止编造来源：{search}"
        );
    }

    #[test]
    fn chat_keeps_the_typed_question_as_is() {
        let (system, user) = messages(Ask::Chat, "  什么是借用检查？  ", "简体中文");
        assert!(system.contains("简体中文"), "回答语言要进提示词：{system}");
        assert!(
            !system.contains("选中"),
            "快捷聊天没有选中内容，提示词不能按划词写：{system}"
        );
        assert_eq!(user, "什么是借用检查？", "用户消息应去掉首尾空白");
    }

    #[test]
    fn verbs_and_placeholders_cover_every_entry() {
        for ask in [Ask::Translate, Ask::Search, Ask::Explain, Ask::Chat] {
            assert!(!ask.verb().is_empty());
            assert!(ask.placeholder().ends_with('…'));
        }
    }

    #[test]
    fn earlier_turns_ride_along_in_the_system_prompt() {
        let (system, user) = messages_with(
            Ask::Chat,
            "那第二个呢？",
            "简体中文",
            &[
                (true, "第一个是什么".to_owned()),
                (false, "是 Alpha。".to_owned()),
            ],
        );
        assert!(system.contains("用户：第一个是什么"), "{system}");
        assert!(system.contains("助手：是 Alpha。"), "{system}");
        assert!(system.contains("简体中文"), "{system}");
        assert_eq!(user, "那第二个呢？");
        // 没有历史时请求形状不变，避免打扰翻译这类单轮入口。
        assert_eq!(messages_with(Ask::Chat, "x", "简体中文", &[]), messages(Ask::Chat, "x", "简体中文"));
    }

    #[test]
    fn a_missing_key_fails_before_touching_the_network() {
        let settings = Settings {
            api_key: "  ".to_owned(),
            ..Settings::default()
        };
        let stop = AtomicBool::new(false);
        let error = once(&settings, Ask::Translate, "x", &[], &mut |_| {}, &stop)
            .expect_err("没有密钥就不该发请求");
        assert!(error.contains("api_key"), "错误要指出缺的是什么：{error}");
    }

    #[test]
    fn key_rejections_are_explained_as_key_problems() {
        let settings = Settings::default();
        let text = explain(&settings, "http status 401 Unauthorized");
        assert!(text.contains("密钥被拒绝"), "{text}");
        assert!(!text.contains("网关报错"), "不该退化成通用错误：{text}");
    }

    #[test]
    fn a_reasoning_effort_rejection_points_at_the_right_field() {
        let settings = Settings::default();
        let text = explain(
            &settings,
            "400 Bad Request: unsupported value for reasoning_effort",
        );
        assert!(text.contains("provider_params"), "{text}");
        assert!(text.contains("\"off\""), "{text}");
    }

    /// 红线：配置里写 `"reasoning_effort": "off"` 后，真实请求必须
    /// 一条推理片段都不返回，且正文非空。
    ///
    /// 这条用例是「扩展参数真的并进请求体了」的唯一证据。rig 自己的
    /// 关推理会发 `"none"`，本网关 400 拒；扩展参数没生效时推理会
    /// 照常返回，`reasoned` 就不是 0。默认不跑，需要网络与真实密钥：
    /// `cargo test live_translate -- --ignored`
    #[test]
    #[ignore = "需要真实密钥与网络"]
    fn live_translate_returns_text_without_any_reasoning() {
        let settings = Settings::load_or_create().expect("应能读到配置");
        assert!(
            settings.is_configured(),
            "先在 {} 里填 api_key",
            Settings::path().display()
        );
        let mut chunks = 0usize;
        let stop = AtomicBool::new(false);
        let report = once(
            &settings,
            Ask::Translate,
            "The quick brown fox jumps over the lazy dog.",
            &[],
            &mut |_| chunks += 1,
            &stop,
        )
        .expect("真实请求应当成功");
        eprintln!(
            "TEXT={:?} 推理片段={} 增量批次={} 截断={}",
            report.answer, report.reasoned, chunks, report.truncated
        );
        assert_eq!(
            report.reasoned, 0,
            "provider_params 里的 reasoning_effort 没生效，推理仍在返回"
        );
        assert!(!report.answer.trim().is_empty(), "正文不能为空");
        assert!(
            chunks > 1,
            "应当分多批到达，实际只收到 {chunks} 批，可能不是流式"
        );
    }
}
