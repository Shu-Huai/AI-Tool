//! 自然语言意图路由：显式入口之外，把「翻译成德文」「搜一下…」这类话
//! 归到对应的回合模式。
//!
//! 只在用户真的发消息时跑一次：先走便宜的规则快路，剩下的才交给一次
//! 短分类调用。分类失败、超时、置信度低一律回落到普通对话，不向用户报错。

use serde::Deserialize;
use serde_json::json;

use crate::chat::Ask;
use crate::settings;
use crate::vault::{Entry, ReplyKind, Role, Session, TurnMode};

/// 分类结果低于这个分数就不采纳。
pub const MIN_CONFIDENCE: f64 = 0.6;

/// 供分类调用使用的说明。字段名与 `parse_decision` 一一对应。
pub const INSTRUCTION: &str = "你是 AI Tool 的会话意图分类器。根据用户本轮消息和会话上下文，判断这一轮应该按哪种模式处理。\n\
只输出一个 JSON 对象，不要输出 Markdown、代码围栏或任何解释：\n\
{\"mode\":\"chat|translate|search|explain\",\"source\":\"message|selection|previous_anchor|last_reply|none\",\"target\":null,\"replace\":false,\"confidence\":0.9}\n\
各字段：\n\
- mode：translate = 用户明确要求翻译文本；search = 用户明确要求搜索或查资料（只有 search_available 为 true 时才能选）；explain = 有明确的待解释对象（选区、句中给出的文本或锚点），任务是解释它的含义、背景或作用，且没有别的任务；chat = 普通对话，包括一般知识问答、写作、改写、闲聊，以及没有明确材料对象的「解释某个概念」。拿不准时选 chat。\n\
- source：translate / search / explain 的材料来自哪里：message = 用户这句话里直接给出（冒号、引号后等）；selection = 会话的选区原文；previous_anchor = 上一轮锚点或最近一次翻译的源文本；last_reply = 上一条助手回复（只在 translate 时用：上一轮不是翻译、用户只说「翻译成英文」「翻译一下」这类话时，指的就是这条回复）；chat 用 none。\n\
- target：只在 translate 时有意义。用户本句明确指定了目标语言就填那个语言名（如「德文」「English」），没有指定填 null。\n\
- replace：只有当 translate 且最近一轮（last_turn_mode）就是 translate，用户在给已有译文换目标语言、或要求重译同一份原文时才为 true；否则 false。最近一轮不是 translate 时，用户明确要求翻译仍判 translate（例如上一轮是 chat，用户说「翻译成英文」「翻译一下」：source=last_reply、replace=false，用最近一条助手回复作新原文，不要判 chat）；是否替换由程序按最近一轮判断。\n\
- last_turn_mode：会话里最近一轮的模式，没有历史时为 null。判断用户是不是在接上一张卡片时要参考它。\n\
- confidence：0 到 1 的数字。低于 0.6 会被当作普通对话；不确定时给低分或直接选 chat。\n\
另外：search_available 为 false 时不要选 search；附件不改变材料来源的约定。";

/// 分类器判定的材料来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Message,
    Selection,
    PreviousAnchor,
    LastReply,
}

/// 一次分类的解码结果（已通过模式、来源与置信度校验）。
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub mode: TurnMode,
    pub source: Channel,
    pub target: Option<String>,
    pub replace: bool,
    pub confidence: f64,
}

/// 交给 `start` 的一轮计划：任务、材料文本、可选的目标语言覆盖、要替换的旧回合。
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub ask: Ask,
    pub text: String,
    pub target: Option<String>,
    pub replacing: Option<String>,
}

pub fn ask_for(mode: TurnMode) -> Ask {
    match mode {
        TurnMode::Chat => Ask::Chat,
        TurnMode::Translate => Ask::Translate,
        TurnMode::Search => Ask::Search,
        TurnMode::Explain => Ask::Explain,
    }
}

pub fn chat_plan(message: &str) -> Plan {
    Plan { ask: Ask::Chat, text: message.trim().to_owned(), target: None, replacing: None }
}

fn mode_name(mode: TurnMode) -> &'static str {
    match mode {
        TurnMode::Chat => "chat",
        TurnMode::Translate => "translate",
        TurnMode::Search => "search",
        TurnMode::Explain => "explain",
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// 会话锚点
// ---------------------------------------------------------------------------

/// 会话最初划词时的选区原文。快捷会话（以及完整窗口里新建的会话）没有选区。
pub fn selection_anchor(session: &Session) -> Option<String> {
    if session.entry == Entry::Quick {
        return None;
    }
    session.turns.iter()
        .find_map(|turn| turn.anchor.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned))
        .or_else(|| {
            session.messages.iter()
                .find(|message| message.role == Role::User)
                .map(|message| message.text.trim())
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        })
}

/// 最近一轮的锚点；没有则退回选区。
pub fn latest_anchor(session: &Session) -> Option<String> {
    session.turns.iter().rev()
        .find_map(|turn| turn.anchor.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned))
        .or_else(|| selection_anchor(session))
}

/// 最近一次翻译的源文本。
pub fn latest_translation_source(session: &Session) -> Option<String> {
    session.turns.iter().rev()
        .filter(|turn| turn.mode == TurnMode::Translate)
        .find_map(|turn| turn.anchor.as_deref().map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned))
        .or_else(|| legacy_translation(session).map(|(_, source)| source))
}

/// 与 `material` 同源的那次翻译的回合 id；没有就不替换。
pub fn latest_translation_for(session: &Session, material: &str) -> Option<String> {
    let wanted = material.trim();
    if wanted.is_empty() {
        return None;
    }
    if let Some(turn) = session.turns.iter().rev().find(|turn| {
        turn.mode == TurnMode::Translate && turn.anchor.as_deref().map(str::trim) == Some(wanted)
    }) {
        return Some(turn.run_id.clone());
    }
    legacy_translation(session).and_then(|(run_id, source)| (source == wanted).then_some(run_id))
}

/// 会话里按消息顺序排在最后的一轮是什么模式。
///
/// 不用 `session.turns.last()`：重译会把被改写的 Translate 回合挪到 `turns` 末尾，
/// 那个顺序只是元数据的存储顺序，不再等于对话顺序。
fn last_turn_mode(session: &Session) -> Option<TurnMode> {
    let run_id = session.messages.iter().rev()
        .filter_map(|message| message.run_id.as_deref())
        .map(str::trim)
        .find(|run_id| !run_id.is_empty())?;
    Some(session.mode_for(run_id))
}

/// 上一轮（对话里最近的一轮）是否为翻译。
pub fn previous_turn_is_translate(session: Option<&Session>) -> bool {
    session.and_then(last_turn_mode) == Some(TurnMode::Translate)
}

/// 最近一条助手回复的正文（不含推理）。上一轮不是翻译但用户要求翻译时，
/// 这段正文就是新翻译卡片的原文。
fn last_reply_material(session: &Session) -> Option<String> {
    session.messages.iter().rev()
        .find(|message| message.role == Role::Assistant)
        .map(|message| message.text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// 批次 2 之前的翻译没有回合元数据：答案带 `Translation` 标记，问题在同一 run_id 下。
fn legacy_translation(session: &Session) -> Option<(String, String)> {
    let mut latest = None;
    for message in &session.messages {
        if message.role != Role::Assistant {
            continue;
        }
        if !matches!(message.reply_kind, Some(ReplyKind::Translation(_))) {
            continue;
        }
        let Some(run_id) = message.run_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) else {
            continue;
        };
        let Some(source) = session.messages.iter()
            .find(|item| {
                item.role == Role::User
                    && item.run_id.as_deref().map(str::trim) == Some(run_id)
            })
            .map(|item| item.text.trim())
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        latest = Some((run_id.to_owned(), source.to_owned()));
    }
    latest
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

const POLITE_PREFIXES: [&str; 10] = [
    "请帮我", "麻烦你", "麻烦", "请您", "请你", "请问", "请", "帮我", "能不能", "可以",
];

fn strip_politeness(raw: &str) -> &str {
    let mut text = raw.trim();
    loop {
        let before = text;
        for prefix in POLITE_PREFIXES {
            if let Some(rest) = text.strip_prefix(prefix) {
                text = rest.trim_start();
                break;
            }
        }
        if text == before {
            break;
        }
    }
    text
}

const OBJECT_PREFIXES: [&str; 16] = [
    "把这段文字", "把这段话", "把这句话", "把这段文本",
    "将这段文字", "将这段话", "将这句话", "将这段文本",
    "把这段", "把这句", "把原文", "把这个",
    "将这段", "将这句", "将原文", "将这个",
];

fn strip_object_prefix(raw: &str) -> &str {
    for prefix in OBJECT_PREFIXES {
        if let Some(rest) = raw.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    raw
}

const TAIL_PARTICLES: [&str; 25] = [
    "可以吗", "好吗", "谢谢", "版本", "版",
    "吗", "呢", "吧", "啊", "呀", "嘛", "么",
    "。", "，", ",", "！", "!", "？", "?", "…", ".", "：", ":", "～", "~",
];

/// 去掉句尾的语气词与标点，只用来判断「后面没有别的内容」。
fn trim_tail_particles(raw: &str) -> &str {
    let mut text = raw.trim();
    loop {
        let before = text;
        for tail in TAIL_PARTICLES {
            if let Some(rest) = text.strip_suffix(tail) {
                text = rest.trim_end();
            }
        }
        if text == before {
            break;
        }
    }
    text
}

const DEICTIC_HEADS: [&str; 35] = [
    "这段文字", "这段文本", "这段话", "这句话", "这篇文章", "这个内容", "这个东西",
    "这件事", "这个问题", "这段原文", "这句原文", "这篇原文", "上面那句话", "上面的内容",
    "上面的话", "上面这个", "上面那段", "刚才的", "刚才那个", "刚才这段", "刚才那段",
    "刚才那句", "刚才的", "那这个", "那一句", "那个", "这个", "这段", "这句", "这篇",
    "这条", "这些", "它", "这段", "上面",
];

/// 文本以指代词开头时，返回去掉指代词后剩下的部分。
fn deictic_remainder(text: &str) -> Option<&str> {
    DEICTIC_HEADS.iter()
        .filter_map(|head| text.strip_prefix(head))
        .min_by_key(|rest| rest.len())
}

/// 「这个」「这一段」「this」这类指代前面内容的说法（不含后面的补充内容）。
fn is_deictic(raw: &str) -> bool {
    let text = trim_tail_particles(raw);
    if text.is_empty() {
        return false;
    }
    if let Some(rest) = deictic_remainder(text) {
        if trim_tail_particles(rest).is_empty() {
            return true;
        }
    }
    matches!(
        text.to_ascii_lowercase().as_str(),
        "this" | "it" | "that" | "this text" | "this sentence" | "the above" | "above"
    )
}

fn unwrap_quotes(text: &str) -> Option<String> {
    let text = text.trim();
    for (open, close) in [("“", "”"), ("「", "」"), ("『", "』"), ("\"", "\""), ("'", "'"), ("‘", "’")] {
        if text.len() >= open.len() + close.len() && text.starts_with(open) && text.ends_with(close) {
            let inner = text[open.len()..text.len() - close.len()].trim();
            if !inner.is_empty() {
                return Some(inner.to_owned());
            }
        }
    }
    None
}

/// 去掉首尾空白，若整段包在成对引号里就去掉引号。
fn clean_material(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let text = unwrap_quotes(text).unwrap_or_else(|| text.to_owned());
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// 文本里第一段成对引号里的内容。
fn any_quoted(raw: &str) -> Option<String> {
    for (open, close) in [("“", "”"), ("「", "」"), ("『", "』"), ("\"", "\"")] {
        if let Some(start) = raw.find(open) {
            let rest = &raw[start + open.len()..];
            if let Some(end) = rest.find(close) {
                let inner = rest[..end].trim();
                if !inner.is_empty() {
                    return Some(inner.to_owned());
                }
            }
        }
    }
    None
}

/// 去掉成对引号里的内容（引号里的词不算命令），返回剩下的文字。
fn outside_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut closing: Option<char> = None;
    for ch in text.chars() {
        match closing {
            Some(close) => {
                if ch == close {
                    closing = None;
                }
            }
            None => match ch {
                '“' => closing = Some('”'),
                '「' => closing = Some('」'),
                '『' => closing = Some('』'),
                '"' => closing = Some('"'),
                _ => out.push(ch),
            },
        }
    }
    out
}

/// 把冒号前含指定关键词的那一处拆成（冒号前，冒号后）。引号里的冒号不算。
fn colon_after_words<'a>(raw: &'a str, words: &[&str]) -> Option<(&'a str, &'a str)> {
    let mut closing: Option<char> = None;
    for (index, ch) in raw.char_indices() {
        if let Some(close) = closing {
            if ch == close {
                closing = None;
            }
            continue;
        }
        match ch {
            '“' => { closing = Some('”'); continue; }
            '「' => { closing = Some('」'); continue; }
            '『' => { closing = Some('』'); continue; }
            '"' => { closing = Some('"'); continue; }
            _ => {}
        }
        if ch != '：' && ch != ':' {
            continue;
        }
        let before = &raw[..index];
        let lower = before.to_ascii_lowercase();
        if words.iter().any(|word| lower.contains(word)) {
            return Some((before, &raw[index + ch.len_utf8()..]));
        }
    }
    None
}

fn has_words(raw: &str, words: &[&str]) -> bool {
    let lower = raw.to_ascii_lowercase();
    words.iter().any(|word| lower.contains(word))
}

/// 去掉开头的冒号（中英文都认），并返回是否真的去掉了。
fn strip_leader_colon(text: &str) -> (&str, bool) {
    let text = text.trim_start();
    if let Some(rest) = text.strip_prefix('：').or_else(|| text.strip_prefix(':')) {
        (rest.trim_start(), true)
    } else {
        (text, false)
    }
}

// ---------------------------------------------------------------------------
// 规则快路
// ---------------------------------------------------------------------------

const TRANSLATE_WORDS: [&str; 4] = ["翻译", "翻成", "译成", "translate"];
const EXPLAIN_WORDS: [&str; 4] = ["解释", "讲解", "说明", "explain"];
const RETRANSLATE_WORDS: [&str; 7] = ["重新翻译", "重新译", "重译", "再翻译", "重翻", "重新翻", "retranslate"];

const TARGET_HINTS: [&str; 20] = [
    "重新翻译成", "重新翻译为", "重新译成", "再翻译成", "再翻译为", "重新翻成", "再翻成",
    "翻译成", "翻译为", "改译成", "换译成", "改翻成", "翻成", "译成",
    "translate this into ", "translate this to ", "translate it into ", "translate it to ",
    "translate into ", "translate to ",
];

/// 在句中找「翻译成 <语言>」，返回（目标语言，语言后面的剩余文字）。
fn parse_target(base: &str) -> Option<(&'static str, String)> {
    let lower = base.to_ascii_lowercase();
    for hint in TARGET_HINTS {
        if let Some(index) = lower.find(hint) {
            let after = &base[index + hint.len()..];
            if let Some((target, rest)) = settings::language_from_prefix(after) {
                return Some((target, rest.trim().to_owned()));
            }
        }
    }
    None
}

fn strip_translate_command(base: &str) -> Option<&str> {
    let lower = base.to_ascii_lowercase();
    for prefix in ["翻译一下", "翻译下", "翻译", "翻一下", "translate "] {
        if lower.starts_with(prefix) {
            return Some(base[prefix.len()..].trim_start());
        }
    }
    None
}

fn strip_explain_command(base: &str) -> Option<&str> {
    let lower = base.to_ascii_lowercase();
    for prefix in [
        "解释一下", "解释下", "讲解一下", "讲解下", "讲一下", "讲讲",
        "说明一下", "说明下", "解释", "讲解", "说明", "explain ",
    ] {
        if lower.starts_with(prefix) {
            return Some(base[prefix.len()..].trim_start());
        }
    }
    None
}

fn strip_search_command(raw: &str) -> Option<&str> {
    let base = strip_politeness(raw);
    let polite = base.len() != raw.trim().len();
    let lower = base.to_ascii_lowercase();
    let mut prefixes: Vec<&str> = vec![
        "搜索一下", "搜一搜", "搜一下", "搜索下", "搜下", "查一下", "查一查", "查下",
        "检索一下", "search for ",
    ];
    if polite {
        prefixes.extend(["搜索", "搜", "查", "检索", "search "]);
    }
    for prefix in &prefixes {
        if lower.starts_with(prefix) {
            return Some(base[prefix.len()..].trim_start());
        }
    }
    for prefix in ["搜索", "搜", "查", "检索", "search "] {
        if lower.starts_with(prefix) {
            let rest = base[prefix.len()..].trim_start();
            let (after, colon) = strip_leader_colon(rest);
            let trimmed = trim_tail_particles(after);
            if colon || trimmed.is_empty() || is_deictic(trimmed) || unwrap_quotes(after).is_some() {
                return Some(rest);
            }
        }
    }
    None
}

fn anchor_material(session: Option<&Session>) -> Option<String> {
    session.and_then(|session| {
        latest_translation_source(session)
            .or_else(|| selection_anchor(session))
            .or_else(|| latest_anchor(session))
    })
}

/// 只说了目标语言或「翻译一下」时取哪段原文：上一轮是翻译就取那张卡的源文本
///（替换型）；否则优先取最近一条助手回复，再退到会话锚点（新增一张翻译卡）。
fn context_material(session: Option<&Session>) -> Option<String> {
    if previous_turn_is_translate(session) {
        anchor_material(session)
    } else {
        session.and_then(last_reply_material).or_else(|| anchor_material(session))
    }
}

fn translate_plan(session: Option<&Session>, material: String, target: Option<String>, replace: bool) -> Plan {
    let material = material.trim().to_owned();
    // 只有上一轮就是翻译，这张卡才存在并可被改写；上一轮是别的回合时
    // 不能回头覆盖更早的译文。
    let replacing = if replace && previous_turn_is_translate(session) {
        session.and_then(|session| latest_translation_for(session, &material))
    } else {
        None
    };
    Plan { ask: Ask::Translate, text: material, target, replacing }
}

/// 便宜的规则快路：只认很明确的句式；拿不准的一律返回 None 交给分类器。
pub fn fast_path(text: &str, session: Option<&Session>, search_configured: bool) -> Option<Plan> {
    let raw = text.trim();
    if raw.is_empty() {
        return None;
    }

    // 1. 整句换语言/重译指令，沿用既有的识别规则。
    if let Some(language) = settings::requested_translation_language(raw) {
        // 上一轮是翻译就换那张卡；不是翻译就以最近助手回复为原文新建一张卡。
        let Some(material) = context_material(session) else {
            return Some(chat_plan(raw));
        };
        return Some(translate_plan(session, material, Some(language.to_owned()), true));
    }

    // 引号里是「材料」，不是命令；先把引号内容拿掉再认句式。
    let outside = outside_quotes(raw);
    let base = strip_object_prefix(strip_politeness(&outside));
    let lower = base.to_ascii_lowercase();
    let target_parsed = parse_target(base);
    let target = target_parsed.as_ref().map(|(name, _)| (*name).to_owned());
    let retranslate = RETRANSLATE_WORDS.iter().any(|word| lower.contains(word));

    // 2. 冒号后直接给出原文（冒号前可带「翻译成英文」之类）。
    if let Some((_, after)) = colon_after_words(raw, &TRANSLATE_WORDS) {
        if let Some(material) = clean_material(after) {
            let replace = target.is_some() || retranslate;
            return Some(translate_plan(session, material, target, replace));
        }
    }

    // 3. 引号里直接给出原文。
    if target.is_some() || has_words(&outside, &TRANSLATE_WORDS) {
        if let Some(quoted) = any_quoted(raw) {
            let replace = target.is_some() || retranslate;
            return Some(translate_plan(session, quoted, target, replace));
        }
    }

    // 4. 「翻译成 <语言>」：语言后面要么是原文，要么是「这个」/空（用锚点）。
    if let Some((target, rest)) = target_parsed {
        let (after, _) = strip_leader_colon(&rest);
        let trimmed = trim_tail_particles(after);
        let from_anchor = trimmed.is_empty() || is_deictic(trimmed);
        let material = if from_anchor {
            let Some(material) = context_material(session) else {
                return Some(chat_plan(raw));
            };
            material
        } else {
            clean_material(after)?
        };
        return Some(translate_plan(session, material, Some(target.to_owned()), true));
    }

    // 5. 裸翻译命令：只在后面没有实义内容、或冒号后给了原文时走快路。
    if let Some(rest) = strip_translate_command(base) {
        let (after, had_colon) = strip_leader_colon(rest);
        let trimmed = trim_tail_particles(after);
        let from_anchor = trimmed.is_empty() || is_deictic(trimmed);
        let material = if from_anchor {
            let Some(material) = context_material(session) else {
                return Some(chat_plan(raw));
            };
            material
        } else if had_colon {
            clean_material(after)?
        } else {
            return None;
        };
        return Some(translate_plan(session, material, None, retranslate));
    }

    // 6. 搜索：先修掉「搜索一下」「搜一下」这类明确词。
    if search_configured {
        if let Some(rest) = strip_search_command(raw) {
            let (after, _) = strip_leader_colon(rest);
            let trimmed = trim_tail_particles(after);
            let material = if trimmed.is_empty() || is_deictic(trimmed) {
                session.and_then(|session| latest_anchor(session).or_else(|| selection_anchor(session)))?
            } else {
                clean_material(after)?
            };
            return Some(Plan { ask: Ask::Search, text: material, target: None, replacing: None });
        }
    }

    // 7. 解释：冒号/引号给出对象，或裸命令后面是指代/为空。
    if let Some((_, after)) = colon_after_words(raw, &EXPLAIN_WORDS) {
        if let Some(material) = clean_material(after) {
            return Some(Plan { ask: Ask::Explain, text: material, target: None, replacing: None });
        }
    }
    if has_words(&outside, &EXPLAIN_WORDS) {
        if let Some(quoted) = any_quoted(raw) {
            return Some(Plan { ask: Ask::Explain, text: quoted, target: None, replacing: None });
        }
    }
    if let Some(rest) = strip_explain_command(base) {
        let (after, had_colon) = strip_leader_colon(rest);
        let trimmed = trim_tail_particles(after);
        let material = if trimmed.is_empty() || is_deictic(trimmed) {
            session.and_then(|session| latest_anchor(session).or_else(|| selection_anchor(session)))?
        } else if had_colon {
            clean_material(after)?
        } else {
            return None;
        };
        return Some(Plan { ask: Ask::Explain, text: material, target: None, replacing: None });
    }

    None
}

// ---------------------------------------------------------------------------
// 分类器输出的解码与落地
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawDecision {
    mode: Option<String>,
    source: Option<String>,
    target: Option<String>,
    replace: Option<bool>,
    confidence: Option<f64>,
}

fn mode_from(word: &str) -> Option<TurnMode> {
    match word.trim().to_ascii_lowercase().as_str() {
        "chat" | "dialogue" | "conversation" => Some(TurnMode::Chat),
        "translate" | "translation" => Some(TurnMode::Translate),
        "search" | "web_search" | "web-search" => Some(TurnMode::Search),
        "explain" | "explanation" => Some(TurnMode::Explain),
        _ => None,
    }
}

/// 解码分类器的 JSON。允许输出被代码围栏包着；不合规、低置信度都当没分类。
pub fn parse_decision(reply: &str) -> Option<Decision> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    if end <= start {
        return None;
    }
    let raw: RawDecision = serde_json::from_str(&reply[start..=end]).ok()?;
    let mode = mode_from(raw.mode.as_deref()?)?;
    let confidence = raw.confidence?;
    if !confidence.is_finite() || confidence < MIN_CONFIDENCE {
        return None;
    }
    if mode == TurnMode::Chat {
        return Some(Decision { mode, source: Channel::Message, target: None, replace: false, confidence });
    }
    let source = match raw.source.as_deref()?.trim().to_ascii_lowercase().as_str() {
        "message" => Channel::Message,
        "selection" => Channel::Selection,
        "previous_anchor" | "previous-anchor" | "anchor" => Channel::PreviousAnchor,
        "last_reply" | "last-reply" | "lastreply" | "previous_reply" | "previous-reply" | "assistant" => Channel::LastReply,
        _ => return None,
    };
    let target = if mode == TurnMode::Translate {
        raw.target.as_deref().map(str::trim).filter(|target| !target.is_empty()).map(|target| {
            settings::normalize_language(target).map(str::to_owned).unwrap_or_else(|| target.to_owned())
        })
    } else {
        None
    };
    let replace = mode == TurnMode::Translate && raw.replace.unwrap_or(false);
    Some(Decision { mode, source, target, replace, confidence })
}

/// 把分类器判定的闭集字段拼成给模型看的上下文。截断只为控制一次调用的长度。
pub fn classification_input(message: &str, session: Option<&Session>, search_configured: bool) -> String {
    let recent: Vec<serde_json::Value> = session.map(|session| {
        session.turns.iter().rev()
            .filter(|turn| turn.anchor.as_deref().map(str::trim).is_some_and(|anchor| !anchor.is_empty()))
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|turn| json!({
                "mode": mode_name(turn.mode),
                "anchor": truncate(turn.anchor.as_deref().unwrap_or("").trim(), 600),
            }))
            .collect()
    }).unwrap_or_default();
    json!({
        "message": truncate(message.trim(), 4000),
        "selection": session.and_then(selection_anchor).map(|anchor| truncate(&anchor, 1500)),
        "previous_anchor": session.and_then(latest_anchor).map(|anchor| truncate(&anchor, 1500)),
        "last_translation_source": session.and_then(latest_translation_source).map(|anchor| truncate(&anchor, 1500)),
        "last_reply": session.and_then(last_reply_material).map(|text| truncate(&text, 1500)),
        "last_turn_mode": session.and_then(last_turn_mode).map(mode_name),
        "recent_turns": recent,
        "search_available": search_configured,
    }).to_string()
}

/// 从用户这句话里取出材料（分类器已判定 mode，且 source=message）。
fn extract_material(message: &str, mode: TurnMode) -> Option<String> {
    let words: &[&str] = match mode {
        TurnMode::Translate => &TRANSLATE_WORDS,
        TurnMode::Search => &["搜索", "搜一下", "检索", "查一下", "查一查", "search"],
        TurnMode::Explain => &EXPLAIN_WORDS,
        TurnMode::Chat => return None,
    };
    if let Some((_, after)) = colon_after_words(message, words) {
        if let Some(material) = clean_material(after) {
            return Some(material);
        }
    }
    match mode {
        TurnMode::Translate => {
            // 整句只指定了目标语言、没有给出原文（如「翻译成英文」）：由上下文取原文，
            // 不能把「成英文」当成材料。
            if settings::requested_translation_language(message).is_some() {
                return None;
            }
            if let Some((_, rest)) = parse_target(message.trim()) {
                let (after, _) = strip_leader_colon(&rest);
                let trimmed = trim_tail_particles(after);
                if !trimmed.is_empty() && !is_deictic(trimmed) {
                    return clean_material(after);
                }
            }
            if has_words(message, &TRANSLATE_WORDS) {
                if let Some(quoted) = any_quoted(message) {
                    return Some(quoted);
                }
            }
            let base = strip_object_prefix(strip_politeness(message));
            if let Some(rest) = strip_translate_command(base) {
                let (after, _) = strip_leader_colon(rest);
                let trimmed = trim_tail_particles(after);
                if !trimmed.is_empty() && !is_deictic(trimmed) {
                    return clean_material(after);
                }
            }
            None
        }
        TurnMode::Search => {
            let base = strip_politeness(message);
            let lower = base.to_ascii_lowercase();
            for prefix in [
                "搜索一下", "搜一搜", "搜一下", "搜索下", "搜下", "查一下", "查一查", "查下",
                "检索一下", "search for ", "搜索", "搜", "检索", "查", "search ",
            ] {
                if lower.starts_with(prefix) {
                    let rest = &base[prefix.len()..];
                    let (after, _) = strip_leader_colon(rest);
                    let trimmed = trim_tail_particles(after);
                    if !trimmed.is_empty() && !is_deictic(trimmed) {
                        return clean_material(after);
                    }
                    return None;
                }
            }
            None
        }
        TurnMode::Explain => {
            if has_words(message, &EXPLAIN_WORDS) {
                if let Some(quoted) = any_quoted(message) {
                    return Some(quoted);
                }
            }
            let base = strip_object_prefix(strip_politeness(message));
            if let Some(rest) = strip_explain_command(base) {
                let (after, _) = strip_leader_colon(rest);
                let trimmed = trim_tail_particles(after);
                if !trimmed.is_empty() && !is_deictic(trimmed) {
                    return clean_material(after);
                }
            }
            None
        }
        TurnMode::Chat => None,
    }
}

/// 把分类器的结果落成计划；任何材料缺失都回落到普通对话。
pub fn resolve(decision: &Decision, message: &str, session: Option<&Session>, search_configured: bool) -> Plan {
    if decision.mode == TurnMode::Chat {
        return chat_plan(message);
    }
    if decision.mode == TurnMode::Search && !search_configured {
        return chat_plan(message);
    }
    let previous_is_translate = previous_turn_is_translate(session);
    let material = match decision.source {
        Channel::Message => extract_material(message, decision.mode),
        Channel::Selection => session.and_then(|session| selection_anchor(session).or_else(|| latest_anchor(session))),
        Channel::PreviousAnchor => {
            if decision.mode == TurnMode::Translate && !previous_is_translate {
                // 上一轮不是翻译就没有「上一张卡」可指，优先上一条助手回复。
                session.and_then(|session| {
                    last_reply_material(session)
                        .or_else(|| latest_anchor(session).or_else(|| selection_anchor(session)))
                })
            } else {
                session.and_then(|session| latest_anchor(session).or_else(|| selection_anchor(session)))
            }
        }
        Channel::LastReply if decision.mode == TurnMode::Translate => session.and_then(last_reply_material),
        Channel::LastReply => None,
    };
    // 翻译意图只要没有更具体的原文，就按上下文取（上一轮是翻译取源文本，否则取上一条回复）。
    let material = material
        .map(|material| material.trim().to_owned())
        .filter(|material| !material.is_empty())
        .or_else(|| {
            (decision.mode == TurnMode::Translate)
                .then(|| context_material(session))
                .flatten()
        });
    let Some(material) = material else { return chat_plan(message) };
    let mut plan = Plan { ask: ask_for(decision.mode), text: material, target: None, replacing: None };
    if decision.mode == TurnMode::Translate {
        plan.target = decision.target.clone();
        if decision.replace && previous_is_translate {
            plan.replacing = session.and_then(|session| latest_translation_for(session, &plan.text));
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn session(entry: &str, turns: Value, messages: Value) -> Session {
        serde_json::from_value(json!({
            "id": "s1",
            "entry": entry,
            "turns": turns,
            "messages": messages,
        })).expect("测试会话应能反序列化")
    }

    fn translate_session() -> Session {
        session(
            "translate",
            json!([
                {"run_id": "1", "mode": "translate", "thinking": false, "anchor": "abc"}
            ]),
            json!([
                {"role": "user", "text": "abc", "at": 1, "run_id": "1"},
                {
                    "role": "assistant", "text": "abc 的译文", "at": 2, "run_id": "1",
                    "reply_kind": {"translation": {"source": "English", "target": "简体中文"}}
                }
            ]),
        )
    }

    fn translate_then_chat_session() -> Session {
        session(
            "quick",
            json!([
                {"run_id": "1", "mode": "translate", "thinking": false, "anchor": "你是妈妈", "input": "翻译：你是妈妈"},
                {"run_id": "2", "mode": "chat", "thinking": true}
            ]),
            json!([
                {"role": "user", "text": "你是妈妈", "at": 1, "run_id": "1"},
                {
                    "role": "assistant", "text": "You are Mom.", "at": 2, "run_id": "1",
                    "reply_kind": {"translation": {"source": "中文", "target": "English"}}
                },
                {"role": "user", "text": "那我呢", "at": 3, "run_id": "2"},
                {"role": "assistant", "text": "А я?", "at": 4, "run_id": "2"}
            ]),
        )
    }

    fn chat_session() -> Session {
        session(
            "quick",
            json!([
                {"run_id": "1", "mode": "chat", "thinking": true, "input": "你是谁"}
            ]),
            json!([
                {"role": "user", "text": "你是谁", "at": 1, "run_id": "1"},
                {"role": "assistant", "text": "我是 DeepSeek，一个 AI 助手。", "at": 2, "run_id": "1"}
            ]),
        )
    }

    fn empty_session(entry: &str) -> Session {
        session(entry, json!([]), json!([]))
    }

    fn decision(mode: TurnMode, source: Channel, target: Option<&str>, replace: bool) -> Decision {
        Decision {
            mode,
            source,
            target: target.map(str::to_owned),
            replace,
            confidence: 0.9,
        }
    }

    #[test]
    fn switching_language_replaces_the_latest_translation_of_the_same_source() {
        let translate = translate_session();
        let plan = fast_path("翻译成德文", Some(&translate), true).expect("换语言应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "abc");
        assert_eq!(plan.target.as_deref(), Some("Deutsch"));
        assert_eq!(plan.replacing.as_deref(), Some("1"));

        let plan = fast_path("重新翻译成英文", Some(&translate), true).expect("重译应走快路");
        assert_eq!(plan.target.as_deref(), Some("English"));
        assert_eq!(plan.replacing.as_deref(), Some("1"));

        // 句中给了新的原文就不是替换；只有同源才替换。
        let plan = fast_path("翻译成中文：A brand new sentence", Some(&translate), true)
            .expect("指定目标语言并给原文应走快路");
        assert_eq!(plan.text, "A brand new sentence");
        assert_eq!(plan.target.as_deref(), Some("简体中文"));
        assert_eq!(plan.replacing, None);
    }

    #[test]
    fn translation_intent_after_a_chat_turn_makes_a_new_card_from_the_last_reply() {
        let chat = translate_then_chat_session();
        // 上一轮是 Chat，但用户明确要求翻译：以上一条助手回复为新原文出翻译卡，不改写旧卡。
        let plan = fast_path("翻译成俄文", Some(&chat), true).expect("换语言指令仍走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "А я?");
        assert_eq!(plan.target.as_deref(), Some("русский"));
        assert_eq!(plan.replacing, None);

        // 分类器给出翻译意图、来源指向上文时落成同一张新卡；上一轮不是翻译时
        // previous_anchor 退到最近一条助手回复。
        let plan = resolve(
            &decision(TurnMode::Translate, Channel::PreviousAnchor, Some("русский"), true),
            "翻译成俄文", Some(&chat), true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "А я?");
        assert_eq!(plan.target.as_deref(), Some("русский"));
        assert_eq!(plan.replacing, None);

        let plan = resolve(
            &decision(TurnMode::Translate, Channel::LastReply, None, false),
            "翻译一下", Some(&chat), true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "А я?");
        assert_eq!(plan.replacing, None);

        // 句子里给了新的原文就是一次新的翻译，沿用老译文卡；上一轮不是翻译时也不改写旧卡。
        let plan = fast_path("翻译成德文：abc", Some(&chat), true).expect("新原文应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "abc");
        assert_eq!(plan.target.as_deref(), Some("Deutsch"));
        assert_eq!(plan.replacing, None);
        let plan = fast_path("翻译成德文：一句新的话", Some(&chat), true).expect("新原文应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "一句新的话");
        assert_eq!(plan.replacing, None);

        // 没有任何可翻译的上文时仍回落普通对话，不空发翻译。
        let empty = empty_session("quick");
        let plan = fast_path("翻译成英文", Some(&empty), true).expect("无材料时应回落对话");
        assert_eq!(plan.ask, Ask::Chat);
        assert_eq!(plan.text, "翻译成英文");
        assert_eq!(plan.replacing, None);
    }

    #[test]
    fn a_language_request_after_an_ordinary_answer_translates_that_answer() {
        let chat = chat_session();
        let plan = fast_path("翻译成英文", Some(&chat), true).expect("换语言指令应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "我是 DeepSeek，一个 AI 助手。");
        assert_eq!(plan.target.as_deref(), Some("English"));
        assert_eq!(plan.replacing, None);

        // 「翻译一下」这种不指定语言的裸命令同样取上一条助手回复。
        let plan = fast_path("翻译一下", Some(&chat), true).expect("裸翻译命令应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "我是 DeepSeek，一个 AI 助手。");
        assert_eq!(plan.replacing, None);

        // 句中指代上文的翻译指令也取上一条助手回复，并接受句中的目标语言。
        let plan = fast_path("把上一段翻译成英文", Some(&chat), true).expect("指代上文的翻译应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "我是 DeepSeek，一个 AI 助手。");
        assert_eq!(plan.target.as_deref(), Some("English"));
        assert_eq!(plan.replacing, None);

        // 分类器没给出可用来源时，翻译意图同样用上一条助手回复当新原文。
        let plan = resolve(
            &decision(TurnMode::Translate, Channel::Message, Some("English"), false),
            "翻译成英文", Some(&chat), true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "我是 DeepSeek，一个 AI 助手。");
    }

    #[test]
    fn a_fresh_translation_after_chat_can_be_switched() {
        let translated = session(
            "quick",
            json!([
                {"run_id": "1", "mode": "chat", "thinking": true},
                {"run_id": "2", "mode": "translate", "thinking": false, "anchor": "新原文", "input": "翻译：新原文"}
            ]),
            json!([
                {"role": "user", "text": "你好", "at": 1, "run_id": "1"},
                {"role": "assistant", "text": "你好！", "at": 2, "run_id": "1"},
                {"role": "user", "text": "新原文", "at": 3, "run_id": "2"},
                {
                    "role": "assistant", "text": "new source", "at": 4, "run_id": "2",
                    "reply_kind": {"translation": {"source": "中文", "target": "English"}}
                }
            ]),
        );
        let plan = fast_path("翻译成俄文", Some(&translated), true).expect("换语言应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "新原文");
        assert_eq!(plan.target.as_deref(), Some("русский"));
        assert_eq!(plan.replacing.as_deref(), Some("2"));
    }

    #[test]
    fn the_last_turn_follows_message_order_after_a_card_was_replaced() {
        // replace_translation 把改写后的 Translate 回合推到 turns 末尾，
        // 但对话里真正最后一轮仍是中间的 Chat，不能被 turns 的存储顺序骗了。
        let reordered = session(
            "quick",
            json!([
                {"run_id": "2", "mode": "chat", "thinking": true},
                {
                    "run_id": "3", "mode": "translate", "thinking": false, "anchor": "你是妈妈",
                    "input": "翻译：你是妈妈", "replaces_run_id": "1"
                }
            ]),
            json!([
                {"role": "user", "text": "你是妈妈", "at": 1, "run_id": "3"},
                {
                    "role": "assistant", "text": "Ты — мама.", "at": 2, "run_id": "3",
                    "reply_kind": {"translation": {"source": "中文", "target": "русский"}}
                },
                {"role": "user", "text": "那我呢", "at": 3, "run_id": "2"},
                {"role": "assistant", "text": "А я?", "at": 4, "run_id": "2"}
            ]),
        );
        let plan = fast_path("翻译成德文", Some(&reordered), true).expect("换语言指令走快路");
        assert_eq!(plan.ask, Ask::Translate, "上一轮（按消息顺序）是聊天：不改更早的翻译卡，以上一条回复为新原文");
        assert_eq!(plan.text, "А я?");
        assert_eq!(plan.replacing, None);
    }

    #[test]
    fn search_and_explain_use_the_latest_anchor() {
        let translate = translate_session();
        let plan = fast_path("搜索这个东西", Some(&translate), true).expect("搜索指代应走快路");
        assert_eq!(plan.ask, Ask::Search);
        assert_eq!(plan.text, "abc");
        assert_eq!(plan.replacing, None);

        let plan = fast_path("解释一下这个", Some(&translate), true).expect("解释指代应走快路");
        assert_eq!(plan.ask, Ask::Explain);
        assert_eq!(plan.text, "abc");

        // 没有锚点就不猜；未配置搜索也不把话派给 Search。
        let empty = empty_session("quick");
        assert_eq!(fast_path("搜索这个东西", Some(&empty), true), None);
        assert_eq!(fast_path("解释一下这个", Some(&empty), true), None);
        assert_eq!(fast_path("搜索一下 Rust", Some(&translate), false), None);
        let fallback = resolve(&decision(TurnMode::Search, Channel::PreviousAnchor, None, false), "搜索一下 Rust", Some(&translate), false);
        assert_eq!(fallback.ask, Ask::Chat);
        assert_eq!(fallback.text, "搜索一下 Rust");
    }

    #[test]
    fn explicit_examples_and_inline_material() {
        let plan = fast_path("帮我翻译这个：How are you?", None, true).expect("冒号后的原文应直接翻译");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "How are you?");
        assert_eq!(plan.target, None);
        assert_eq!(plan.replacing, None);

        let plan = fast_path("帮我搜一下 Rust 所有权", None, true).expect("搜一下应走快路");
        assert_eq!(plan.ask, Ask::Search);
        assert_eq!(plan.text, "Rust 所有权");

        let plan = fast_path("帮我查一下 Rust 的生命周期", None, true).expect("查一下应走快路");
        assert_eq!(plan.ask, Ask::Search);
        assert_eq!(plan.text, "Rust 的生命周期");

        assert_eq!(fast_path("你是谁", None, true), None);

        let plan = fast_path("翻译一下：“Hello”", None, true).expect("冒号加引号应直接翻译");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "Hello");

        let plan = fast_path("请把“Hello”翻译成英文", None, true).expect("引号原文加目标语言应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "Hello");
        assert_eq!(plan.target.as_deref(), Some("English"));
    }

    #[test]
    fn ambiguous_commands_are_left_to_the_classifier() {
        let translate = translate_session();
        // 指代后面还有内容：不猜是指代锚点，交给分类器。
        assert_eq!(fast_path("解释一下这个函数怎么用", Some(&translate), true), None);
        assert_eq!(fast_path("把界面改成中文", Some(&translate), true), None);
        assert_eq!(fast_path("搜索算法有哪些", Some(&translate), true), None);
        // 引号里的词是材料，不是命令。
        assert_eq!(fast_path("“翻译成英文”是什么意思", Some(&translate), true), None);
        // 有锚点时「翻译一下这个」才成立。
        let plan = fast_path("翻译一下这个", Some(&translate), true).expect("指代锚点的翻译指令应走快路");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "abc");
        assert_eq!(plan.target, None);
        assert_eq!(plan.replacing, None);

        let plan = fast_path("请解释一下“translate”这个词", None, true).expect("引号里的词是待解释的材料");
        assert_eq!(plan.ask, Ask::Explain);
        assert_eq!(plan.text, "translate");

        let plan = fast_path("把“foo：bar”翻译成英文", None, true).expect("引号里的冒号不拆");
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "foo：bar");
        assert_eq!(plan.target.as_deref(), Some("English"));
    }

    #[test]
    fn classification_json_is_decoded_with_bounds() {
        let reply = "```json\n{\"mode\":\"translate\",\"source\":\"previous_anchor\",\"target\":\"德语\",\"replace\":true,\"confidence\":0.92}\n```";
        let decoded = parse_decision(reply).expect("围栏包着的 JSON 应能解码");
        assert_eq!(decoded.mode, TurnMode::Translate);
        assert_eq!(decoded.source, Channel::PreviousAnchor);
        assert_eq!(decoded.target.as_deref(), Some("Deutsch"));
        assert!(decoded.replace);

        let reply = "{\"mode\":\"translate\",\"source\":\"last_reply\",\"target\":\"English\",\"replace\":false,\"confidence\":0.9}";
        let decoded = parse_decision(reply).expect("last_reply 来源应能解码");
        assert_eq!(decoded.mode, TurnMode::Translate);
        assert_eq!(decoded.source, Channel::LastReply);
        assert_eq!(decoded.target.as_deref(), Some("English"));
        assert!(!decoded.replace);

        assert_eq!(parse_decision("{\"mode\":\"translate\",\"source\":\"message\",\"confidence\":0.59}"), None);
        assert_eq!(parse_decision("{\"mode\":\"translate\",\"confidence\":0.9}"), None);
        assert_eq!(parse_decision("{\"mode\":\"dance\",\"source\":\"message\",\"confidence\":0.9}"), None);

        let chat = parse_decision("{\"mode\":\"chat\",\"confidence\":0.8}").expect("chat 不要求 source");
        assert_eq!(chat.mode, TurnMode::Chat);
        assert_eq!(chat.replace, false);
        assert_eq!(chat.target, None);

        let search = parse_decision("{\"mode\":\"search\",\"source\":\"selection\",\"target\":\"德文\",\"replace\":true,\"confidence\":0.9}")
            .expect("search 只保留模式与来源");
        assert_eq!(search.mode, TurnMode::Search);
        assert_eq!(search.source, Channel::Selection);
        assert_eq!(search.target, None);
        assert!(!search.replace);
    }

    #[test]
    fn decisions_land_on_an_anchor_or_fall_back_to_chat() {
        let translate = translate_session();
        let plan = resolve(
            &decision(TurnMode::Translate, Channel::PreviousAnchor, Some("Deutsch"), true),
            "翻译成德文", Some(&translate), true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "abc");
        assert_eq!(plan.target.as_deref(), Some("Deutsch"));
        assert_eq!(plan.replacing.as_deref(), Some("1"));

        let plan = resolve(
            &decision(TurnMode::Translate, Channel::PreviousAnchor, None, false),
            "翻译成德文", Some(&translate), true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.replacing, None);

        let plan = resolve(
            &decision(TurnMode::Translate, Channel::Message, None, false),
            "帮我翻译这个：How are you?", None, true,
        );
        assert_eq!(plan.ask, Ask::Translate);
        assert_eq!(plan.text, "How are you?");

        let plan = resolve(
            &decision(TurnMode::Explain, Channel::Message, None, false),
            "解释一下 量子纠缠", Some(&empty_session("quick")), false,
        );
        assert_eq!(plan.ask, Ask::Explain);
        assert_eq!(plan.text, "量子纠缠");

        // 材料缺失时回落普通对话，不空发一轮。
        let plan = resolve(
            &decision(TurnMode::Search, Channel::PreviousAnchor, None, false),
            "搜索这个东西", Some(&empty_session("quick")), true,
        );
        assert_eq!(plan.ask, Ask::Chat);
        assert_eq!(plan.text, "搜索这个东西");
    }

    #[test]
    fn legacy_translations_without_turn_metadata_are_still_recognised() {
        let legacy = session(
            "translate",
            json!([]),
            json!([
                {"role": "user", "text": "旧原文", "at": 1, "run_id": "7"},
                {
                    "role": "assistant", "text": "旧译文", "at": 2, "run_id": "7",
                    "reply_kind": {"translation": {"source": "English", "target": "简体中文"}}
                }
            ]),
        );
        assert_eq!(selection_anchor(&legacy).as_deref(), Some("旧原文"));
        assert_eq!(latest_translation_source(&legacy).as_deref(), Some("旧原文"));
        assert_eq!(latest_translation_for(&legacy, "旧原文").as_deref(), Some("7"));
        let plan = fast_path("翻译成德文", Some(&legacy), true).expect("旧会话也能换语言");
        assert_eq!(plan.replacing.as_deref(), Some("7"));
        assert_eq!(plan.text, "旧原文");
    }

    #[test]
    fn classification_input_carries_the_anchor_fields() {
        let translate = translate_session();
        let input: Value = serde_json::from_str(&classification_input("翻译成德文", Some(&translate), true))
            .expect("分类输入应是 JSON");
        assert_eq!(input["message"], "翻译成德文");
        assert_eq!(input["selection"], "abc");
        assert_eq!(input["previous_anchor"], "abc");
        assert_eq!(input["last_translation_source"], "abc");
        assert_eq!(input["last_reply"], "abc 的译文");
        assert_eq!(input["last_turn_mode"], "translate");
        assert_eq!(input["search_available"], true);
        assert_eq!(input["recent_turns"].as_array().map(Vec::len), Some(1));
        assert_eq!(input["recent_turns"][0]["mode"], "translate");
        assert_eq!(input["recent_turns"][0]["anchor"], "abc");

        let empty = empty_session("quick");
        let input: Value = serde_json::from_str(&classification_input("你好", Some(&empty), false))
            .expect("分类输入应是 JSON");
        assert_eq!(input["selection"], Value::Null);
        assert_eq!(input["previous_anchor"], Value::Null);
        assert_eq!(input["last_reply"], Value::Null);
        assert_eq!(input["last_turn_mode"], Value::Null);
        assert_eq!(input["search_available"], false);

        let chat = translate_then_chat_session();
        let input: Value = serde_json::from_str(&classification_input("翻译成俄文", Some(&chat), true))
            .expect("分类输入应是 JSON");
        assert_eq!(input["last_turn_mode"], "chat");
        assert_eq!(input["last_translation_source"], "你是妈妈");
        assert_eq!(input["last_reply"], "А я?");
    }

    #[test]
    #[ignore = "需要真实配置和网络"]
    fn live_intent_classifier_matches_the_fixed_sample_set() {
        let mut settings = settings::Settings::load_or_create().expect("settings");
        // 样本里要能看到 Search 这个选项；分类调用本身不联网搜索。
        settings.tavily_api_key = "intent-sample-search-enabled".to_owned();
        let translate = translate_session();
        let square = empty_session("quick");
        let chat = translate_then_chat_session();
        let cases: Vec<(&str, &Session, TurnMode, Option<&str>, bool)> = vec![
            ("翻译成德文", &translate, TurnMode::Translate, Some("Deutsch"), true),
            ("搜索这个东西", &translate, TurnMode::Search, None, false),
            ("你是谁", &square, TurnMode::Chat, None, false),
            ("帮我翻译这个：How are you?", &square, TurnMode::Translate, None, false),
            ("翻译成英文", &chat, TurnMode::Translate, Some("English"), false),
        ];
        for (message, session, expected_mode, expected_target, expected_replace) in cases {
            let prompt = classification_input(message, Some(session), true);
            let reply = crate::chat::classify_intent(&settings, &prompt)
                .unwrap_or_else(|error| panic!("分类调用失败（{message}）：{error}"));
            let decoded = parse_decision(&reply)
                .unwrap_or_else(|| panic!("分类输出无法解码（{message}）：{reply}"));
            let plan = resolve(&decoded, message, Some(session), true);
            assert_eq!(plan.ask, ask_for(expected_mode), "样本「{message}」判成了 {decoded:?}");
            assert_eq!(plan.target.as_deref(), expected_target, "样本「{message}」的目标语言");
            if expected_mode == TurnMode::Translate {
                assert_eq!(plan.replacing.is_some(), expected_replace, "样本「{message}」是否替换");
            }
            assert!(!plan.text.trim().is_empty(), "样本「{message}」的材料不应为空");
        }
    }
}
