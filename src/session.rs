//! 划词动作与会话内核之间的协调层：决定这次动作是续用上次会话还是新建，
//! 并规定终态与关闭时各写什么。界面层只负责接线，判定都放这里以便单测。

use crate::vault::{self, Entry, Role, RunPhase, Session, ToolPermission, Vault};
use std::path::{Path, PathBuf};

/// 复用到的会话若仍停在生成中，说明上次进程被杀，先落成这个原因。
pub const INTERRUPTED: &str = "上次进程退出导致中断";

/// 数据目录跟着配置文件走：`<settings 所在目录>/vault`。
/// 里面由 `Vault` 自己再分 `sessions/` 与 `slots.json`，
/// 所以会话文件落在 `<settings 目录>/vault/sessions/<id>.json`，不会出现 `sessions/sessions/`。
/// `APPDATA` 缺失时 `Settings::path()` 只返回文件名，此时退化为当前目录下的 `vault/`。
pub fn root(settings_path: &Path) -> PathBuf {
    let base = match settings_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new(""),
    };
    base.join("vault")
}

/// 会话标题取选区第一行，最多 40 个字符。
pub fn title(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return "未命名".to_owned();
    }
    line.chars().take(40).collect()
}

/// 开始一次划词动作：在配置的恢复时间内关过同一入口就续上，否则新建。
///
/// 顺序是「先定本轮 `run_id`，再追加用户消息」：`vault.append` 用会话当前的
/// `run.run_id` 给消息盖章，先追加再开跑会让本轮的用户消息带上上一轮的 id。
/// 把开跑合进来而不是留给调用方，是为了让写错顺序的调用不可能出现。
#[cfg(test)]
pub fn begin(
    vault: &mut Vault,
    entry: Entry,
    text: &str,
    run_id: &str,
    at: u64,
    restore_millis: u64,
) -> vault::Result<Session> {
    begin_with_thinking(vault, entry, text, run_id, at, restore_millis, false)
}

/// 与 `begin` 相同，但新建会话时可以带上窗口的默认思考开关。
/// 续到旧会话时保持旧会话自己的设置，不用这次的窗口默认去改它。
#[cfg(test)]
pub fn begin_with_thinking(
    vault: &mut Vault,
    entry: Entry,
    text: &str,
    run_id: &str,
    at: u64,
    restore_millis: u64,
    default_thinking: bool,
) -> vault::Result<Session> {
    begin_with_state(
        vault,
        entry,
        text,
        run_id,
        at,
        restore_millis,
        default_thinking,
        ToolPermission::Auto,
    )
}

/// 与 `begin_with_thinking` 相同，但新建会话时还可以带上窗口的默认工具审批方式。
/// 续到旧会话时保持旧会话自己的审批方式，不用这次的窗口默认去改它。
#[allow(clippy::too_many_arguments)]
pub fn begin_with_state(
    vault: &mut Vault,
    entry: Entry,
    text: &str,
    run_id: &str,
    at: u64,
    restore_millis: u64,
    default_thinking: bool,
    default_permission: ToolPermission,
) -> vault::Result<Session> {
    let session = match vault.resume(entry, at, restore_millis)? {
        Some(session) => {
            if session.run.is_running() {
                vault.finish_run(&session.id, RunPhase::Failed, Some(INTERRUPTED), at)?;
            }
            session
        }
        None => vault.create_with_state(
            entry,
            &title(text),
            at,
            Some(default_thinking),
            Some(default_permission),
            None,
        )?,
    };
    vault.begin_run(&session.id, run_id, at)?;
    vault.append(&session.id, Role::User, text, at)
}

/// 继续某一个指定会话（完整窗口用）：只认 id，不看恢复槽。
///
/// 与 `begin` 的唯一差别是「续哪个会话」：`begin` 按入口槽位和配置的恢复时长自动续，
/// 而这里续的是用户从历史里点开的那一个，不能被槽位或时间窗改写。
/// 顺序与 `begin` 相同：先定本轮 `run_id`，再追加用户消息。
/// 找不到这个会话时返回 `Ok(None)`，交给调用方提示。
/// 换目标语言后重译：只更新原文对应的答复，即使之后已经有追问。
pub fn replace_translation(
    vault: &mut Vault,
    id: &str,
    old_round: &str,
    text: &str,
    reasoning: &str,
    work: &[vault::WorkItem],
    direction: Option<vault::TranslationDirection>,
    thinking: bool,
    anchor: &str,
    note: Option<&str>,
    at: u64,
) -> vault::Result<()> {
    let Some(mut session) = vault.load(id)? else {
        return Err(vault::Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("会话不存在：{id}"),
        )));
    };
    let Some((question, next)) = translation_turn(&session, old_round) else {
        return Err(vault::Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("找不到要重译的回合：{old_round}"),
        )));
    };
    // 重译是同一张翻译卡片换了语言，卡片上方那条用户消息保持不变。
    let input = session.turn(old_round).and_then(|turn| turn.input.clone());
    // 重译是新一轮生成（新的 run_id 已由 begin_run 定好）；旧回合里的
    // 提问、答复和附注都归到新回合，这样历史里只留一张卡、一段连续标识。
    let run_id = session.run.run_id.clone();
    let answer = question + 1;
    // 旧答复完成时的附注紧跟其后，语言重译后内容已不成立，先清掉再按新结果补。
    let mut notice_end = next;
    while session.messages.get(notice_end).is_some_and(|message| {
        message.role == Role::Notice && message.run_id.as_deref() == Some(old_round)
    }) {
        notice_end += 1;
    }
    if notice_end > next {
        session.messages.drain(next..notice_end);
    }
    let message = vault::Message {
        role: Role::Assistant,
        text: text.to_owned(),
        at,
        run_id: Some(run_id.clone()),
        reply_kind: direction.map(vault::ReplyKind::Translation),
        reasoning: reasoning.to_owned(),
        work: work.to_vec(),
    };
    let notice = note.map(|text| vault::Message {
        role: Role::Notice,
        text: text.to_owned(),
        at,
        run_id: Some(run_id.clone()),
        reply_kind: None,
        reasoning: String::new(),
        work: Vec::new(),
    });
    for message in &mut session.messages {
        if message.run_id.as_deref() == Some(old_round) {
            message.run_id = Some(run_id.clone());
        }
    }
    if next > answer {
        session.messages[answer] = message;
    } else {
        session.messages.insert(answer, message);
    }
    if let Some(notice) = notice {
        session.messages.insert(answer + 1, notice);
    }
    session.turns.retain(|turn| turn.run_id != old_round && turn.run_id != run_id);
    session.turns.push(vault::Turn {
        run_id,
        mode: vault::TurnMode::Translate,
        thinking,
        anchor: Some(anchor.to_owned()).filter(|value| !value.is_empty()),
        replaces_run_id: Some(old_round.to_owned()),
        input,
    });
    // 就地改写（或插到中间）不是追加，必须整段重写，否则新内容不会落盘。
    vault.rewrite(&mut session, at)
}

/// 返回原文下标，以及该条译文之后第一条消息的下标。
pub fn translation_turn(session: &Session, run_id: &str) -> Option<(usize, usize)> {
    let question = session.messages.iter().rposition(|message| {
        message.role == Role::User && message.run_id.as_deref() == Some(run_id)
    })?;
    let answer = question + 1;
    let has_answer = session.messages.get(answer).is_some_and(|message| {
        message.role == Role::Assistant && message.run_id.as_deref() == Some(run_id)
    });
    Some((question, answer + usize::from(has_answer)))
}

pub fn continue_with(
    vault: &mut Vault,
    id: &str,
    run_id: &str,
    text: &str,
    at: u64,
) -> vault::Result<Option<Session>> {
    let Some(session) = vault.load(id)? else {
        return Ok(None);
    };
    if session.run.is_running() {
        vault.finish_run(&session.id, RunPhase::Failed, Some(INTERRUPTED), at)?;
    }
    vault.begin_run(id, run_id, at)?;
    vault.append(id, Role::User, text, at).map(Some)
}

/// 测试中不需要附加提示的生成完成入口。
#[cfg(test)]
pub fn complete(vault: &mut Vault, id: &str, answer: &str, at: u64) -> vault::Result<()> {
    complete_with_note(vault, id, answer, "", &[], None, None, at)
}

/// 助手消息、提示和完成状态一次落盘。
pub fn complete_with_note(
    vault: &mut Vault,
    id: &str,
    answer: &str,
    reasoning: &str,
    work: &[vault::WorkItem],
    note: Option<&str>,
    reply_kind: Option<vault::ReplyKind>,
    at: u64,
) -> vault::Result<()> {
    let Some(mut session) = vault.load(id)? else { return Ok(()); };
    session.messages.push(vault::Message {
        role: Role::Assistant, text: answer.to_owned(), at, run_id: Some(session.run.run_id.clone()),
        reply_kind,
        reasoning: reasoning.to_owned(),
        work: work.to_vec(),
    });
    if let Some(note) = note {
        session.messages.push(vault::Message {
            role: Role::Notice, text: note.to_owned(), at, run_id: Some(session.run.run_id.clone()),
            reply_kind: None,
            reasoning: String::new(),
            work: Vec::new(),
        });
    }
    session.run.phase = RunPhase::Completed;
    session.run.reason = None;
    session.run.partial.clear();
    session.run.reasoning.clear();
    session.run.work.clear();
    vault.save(&mut session, at)
}

/// 生成失败：原因记在 `run.reason`，不进消息列表——它不是模型的答复。
pub fn fail(vault: &mut Vault, id: &str, reason: &str, at: u64) -> vault::Result<()> {
    vault
        .finish_run(id, RunPhase::Failed, Some(reason), at)
        .map(|_| ())
}

/// 保存本轮结束时的上下文压缩状态（摘要、覆盖范围、校准）。
pub fn save_context(
    vault: &mut Vault,
    id: &str,
    context: &vault::ContextState,
    at: u64,
) -> vault::Result<()> {
    let Some(mut session) = vault.load(id)? else { return Ok(()); };
    session.context = context.clone();
    vault.save(&mut session, at)
}

/// 用户取消：只结束仍在生成的那次运行，已完成或已失败的原样留着。
pub fn cancel(vault: &mut Vault, id: &str, at: u64) -> vault::Result<()> {
    let Some(session) = vault.load(id)? else {
        return Ok(());
    };
    if !session.run.is_running() {
        return Ok(());
    }
    vault.finish_run(id, RunPhase::Cancelled, None, at).map(|_| ())
}

/// 小窗关闭时登记槽位，供 3 分钟内恢复。
/// 还在生成就先取消，避免下次读到的会话停在「生成中」。
pub fn close(vault: &mut Vault, entry: Entry, id: &str, at: u64) -> vault::Result<()> {
    cancel(vault, id, at)?;
    vault.close_slot(entry, id, at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{Entry, Role, RunPhase, Vault};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ai-tool-session-{}-{}-{}",
                std::process::id(),
                crate::vault::now_millis(),
                unique
            ));
            // 先把目录建出来，后面的 reopen 只负责重新打开，夹具本身不持 Vault。
            let _ = Vault::open(&path).expect("创建临时数据目录");
            Self { path }
        }

        fn reopen(&self) -> Vault {
            Vault::open(&self.path).expect("重新打开数据目录")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn retranslation_updates_the_original_answer_and_preserves_follow_ups() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at, 180_000).expect("开一轮");
        complete(&mut vault, &session.id, "如你所知", at + 10).expect("完成");
        continue_with(&mut vault, &session.id, "2", "这句怎么用？", at + 12).unwrap();
        complete_with_note(&mut vault, &session.id, "用来引出已知事实", "", &[], None, Some(vault::ReplyKind::FollowUp), at + 14).unwrap();
        let before = vault.load(&session.id).unwrap().unwrap();
        let direction = vault::TranslationDirection { source: "auto".to_owned(), target: "日本語".to_owned() };
        let live = crate::PanelTranscript::translating(Some(&before), "1", "As you know", direction.clone())
            .with_answer("<p>正在重译</p>");
        assert!(!live.contains("如你所知"));
        assert!(live.find("As you know").unwrap() < live.find("正在重译").unwrap());
        assert!(live.find("正在重译").unwrap() < live.find("这句怎么用？").unwrap());
        assert!(live.find("这句怎么用？").unwrap() < live.find("用来引出已知事实").unwrap());
        // 换目标语言重译：同一个提问只留一条答复。
        vault.begin_run(&session.id, "3", at + 19).expect("重译开始");
        replace_translation(&mut vault, &session.id, "1", "ご存知のとおり", "", &[], Some(direction.clone()), false, "As you know", None, at + 20)
            .expect("重译回写");
        let reloaded = vault.load(&session.id).expect("读回").expect("会话还在");
        let replies = reloaded
            .messages
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 2, "原文和追问各有一条答复");
        assert_eq!(replies[0].text, "ご存知のとおり");
        assert_eq!(replies[0].run_id.as_deref(), Some("3"));
        assert_eq!(replies[0].reply_kind, Some(vault::ReplyKind::Translation(direction)));
        assert_eq!(replies[1].text, "用来引出已知事实");
        let html = crate::PanelTranscript::from_session(&reloaded).before;
        assert!(html.contains(&format!(r#"自动识别 <span class="sr-only">译为</span>{} 日语"#, crate::design::icon("arrow"))));
        assert_eq!(html.matches("class=\"translation-turn\"").count(), 1);
        assert_eq!(html.matches("class=\"user-row\"").count(), 1);
    }

    #[test]
    fn retranslation_adds_an_answer_when_the_original_round_has_none() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at, 180_000).expect("开一轮");
        // 上一轮失败没有答复，重译得起一条新的。
        vault.begin_run(&session.id, "2", at + 19).expect("重译开始");
        replace_translation(&mut vault, &session.id, "1", "如你所知", "", &[], None, false, "As you know", None, at + 20).expect("补一条");
        let reloaded = vault.load(&session.id).expect("读回").expect("会话还在");
        assert_eq!(reloaded.messages.iter().filter(|m| m.role == Role::Assistant).count(), 1);
    }

    #[test]
    fn retranslation_replaces_the_previous_turns_notice() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at, 180_000).expect("开一轮");
        let direction = vault::TranslationDirection { source: "auto".to_owned(), target: "日本語".to_owned() };
        complete_with_note(
            &mut vault,
            &session.id,
            "如你所知",
            "",
            &[],
            Some("旧提示"),
            Some(vault::ReplyKind::Translation(direction.clone())),
            at + 10,
        )
        .expect("完成");
        vault.begin_run(&session.id, "2", at + 20).expect("重译开始");
        replace_translation(
            &mut vault,
            &session.id,
            "1",
            "ご存知のとおり",
            "",
            &[],
            Some(direction),
            false,
            "As you know",
            Some("新提示"),
            at + 21,
        )
        .expect("重译回写");
        let reloaded = vault.load(&session.id).unwrap().unwrap();
        assert_eq!(reloaded.messages[1].text, "ご存知のとおり");
        assert_eq!(reloaded.messages[2].role, Role::Notice);
        assert_eq!(reloaded.messages[2].text, "新提示");
        assert_eq!(reloaded.messages[2].run_id.as_deref(), Some("2"));
        assert_eq!(reloaded.messages.iter().filter(|message| message.role == Role::Notice).count(), 1,
            "旧答复的完成提示不能留下，新提示只跟着新答复");
    }

    #[test]
    fn retranslation_reports_a_missing_original_turn() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at, 180_000).expect("开一轮");
        vault.begin_run(&session.id, "2", at + 20).expect("重译开始");
        let outcome = replace_translation(
            &mut vault,
            &session.id,
            "missing",
            "ご存知のとおり",
            "",
            &[],
            None,
            false,
            "As you know",
            None,
            at + 21,
        );
        assert!(outcome.is_err(), "找不到旧回合时不能静默吞掉新译文");
    }

    #[test]
    fn root_sits_beside_the_settings_file() {
        assert_eq!(
            root(Path::new("C:/Users/x/AppData/Roaming/AI Tool/settings.json")),
            PathBuf::from("C:/Users/x/AppData/Roaming/AI Tool/vault")
        );
        // APPDATA 缺失时 Settings::path() 只返回文件名，父目录为空。
        assert_eq!(root(Path::new("settings.json")), PathBuf::from("vault"));
    }

    #[test]
    fn title_takes_the_first_line_and_caps_at_forty_chars() {
        assert_eq!(title("  Hello world  \n第二行"), "Hello world");
        assert_eq!(title(&"字".repeat(60)).chars().count(), 40);
        assert_eq!(title("   "), "未命名");
    }

    #[test]
    fn begin_creates_a_session_and_records_the_selection() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello there", "R", 1_000, 180_000).expect("开始");

        assert_eq!(session.entry, Entry::Translate);
        assert_eq!(session.messages.len(), 1);
        assert_eq!(session.messages[0].role, Role::User);
        assert_eq!(session.messages[0].text, "Hello there");
        // begin 一并开跑：本轮已经是 Streaming，且用户消息带的就是本轮 run_id。
        assert_eq!(session.run.phase, RunPhase::Streaming);
        assert_eq!(session.run.run_id, "R");
        assert_eq!(session.messages[0].run_id.as_deref(), Some("R"));
        assert_eq!(vault.list().expect("列表").sessions.len(), 1);
    }

    #[test]
    fn begin_reuses_the_slot_at_179_seconds_and_appends() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", "R", 1_000, 180_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", "R", 2_000 + 179_000, 180_000).expect("第二次");

        assert_eq!(again.id, first.id);
        assert_eq!(again.messages.len(), 2);
        assert_eq!(again.messages[1].role, Role::User);
        assert_eq!(again.messages[1].text, "第二段");
    }

    #[test]
    fn panel_history_shows_prior_questions_and_answers_inline() {
        let scratch = Scratch::new();
        let mut store = scratch.reopen();
        for entry in [Entry::Translate, Entry::Explain, Entry::Search, Entry::Quick] {
            let first = begin(&mut store, entry, "第一条消息", "10", 1000, 180_000).unwrap();
            complete(&mut store, &first.id, "第一条回复", 1500).unwrap();
            close(&mut store, entry, &first.id, 2000).unwrap();
            let resumed = begin(&mut store, entry, "第二条消息", "11", 181_000, 180_000).unwrap();
            assert_eq!(first.id, resumed.id);
            let html = crate::PanelTranscript::from_session(&resumed)
                .with_answer(&crate::full::reply("第二条回复", &[], "11", None, None));
            let order = ["第一条消息", "第一条回复", "第二条消息", "第二条回复"]
                .map(|text| html.find(text).unwrap());
            assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{entry:?}: {html}");
            if entry == Entry::Translate {
                assert!(html.contains("class=\"translation-turn\""), "{html}");
                assert_eq!(html.matches("class=\"user-row\"").count(), 1);
            } else if entry == Entry::Explain {
                assert!(html.contains("class=\"explain-turn\""), "{html}");
                assert_eq!(html.matches("class=\"user-row\"").count(), 1);
            } else if entry == Entry::Search {
                assert!(html.contains("class=\"search-turn\""), "{html}");
                assert_eq!(html.matches("class=\"user-row\"").count(), 1);
            } else {
                assert_eq!(html.matches("class=\"user-row\"").count(), 2);
            }
            assert_eq!(html.matches("class=\"assistant-row\"").count(), 2);
            assert!(!html.contains("<details"), "{html}");
        }
    }

    #[test]
    fn a_reused_session_stamps_each_round_with_its_own_run_id() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", "10", 1_000, 180_000).expect("第一次");
        vault.begin_run(&first.id, "10", 1_100).expect("开跑");
        complete(&mut vault, &first.id, "第一段译文", 2_000).expect("完成");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_500).expect("记槽");

        let again =
            begin(&mut vault, Entry::Translate, "第二段", "11", 2_500 + 1_000, 180_000).expect("复用");
        vault.begin_run(&again.id, "11", 3_600).expect("开跑");

        assert_eq!(again.id, first.id);
        let read = vault.load(&again.id).expect("读").expect("存在");
        assert_eq!(read.messages.len(), 3);
        assert_eq!(
            read.messages[0].run_id.as_deref(),
            Some("10"),
            "上一轮的用户消息属于上一轮"
        );
        assert_eq!(
            read.messages[1].run_id.as_deref(),
            Some("10"),
            "上一轮的答复属于上一轮"
        );
        assert_eq!(
            read.messages[2].run_id.as_deref(),
            Some("11"),
            "本轮的用户消息必须带本轮的 run_id，不能沿用上一轮"
        );
    }

    #[test]
    fn begin_starts_a_new_session_at_180_seconds() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", "R", 1_000, 180_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", "R", 2_000 + 180_000, 180_000).expect("第二次");

        assert_ne!(again.id, first.id);
        assert_eq!(again.messages.len(), 1);
    }

    #[test]
    fn entries_do_not_share_slots() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let mut opened = Vec::new();
        for (index, entry) in [Entry::Translate, Entry::Search, Entry::Explain, Entry::Quick]
            .into_iter()
            .enumerate()
        {
            let at = 1_000 * (index as u64 + 1);
            let session = begin(&mut vault, entry, "文本", "R", at, 180_000).expect("开始");
            assert_eq!(session.entry, entry);
            crate::session::close(&mut vault, entry, &session.id, at + 500).expect("记槽");
            opened.push(session.id);
        }

        // 四个入口各自成槽，两两之间不能是同一个会话。
        for (left_index, left) in opened.iter().enumerate() {
            for right in &opened[left_index + 1..] {
                assert_ne!(left, right, "两个入口共用了同一个会话");
            }
        }
    }

    #[test]
    fn reusing_a_streaming_session_folds_the_stale_round_into_the_new_one() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "文本", "6", 1_000, 180_000).expect("开始");
        // 先记槽，再开跑：模拟「关闭后又在同一会话上发起生成，然后进程被杀」。
        crate::session::close(&mut vault, Entry::Translate, &first.id, 1_100).expect("记槽");
        vault.begin_run(&first.id, "7", 1_200).expect("开跑");
        drop(vault);

        let mut vault = scratch.reopen();
        let again = begin(&mut vault, Entry::Translate, "新文本", "8", 1_200 + 1_000, 180_000).expect("复用");

        // 上一轮留下的 Streaming 先按中断收尾，随即被本轮开跑替代：会话只剩本轮这一个是活的。
        assert_eq!(again.id, first.id);
        assert_eq!(again.run.phase, RunPhase::Streaming);
        assert_eq!(again.run.run_id, "8", "当前轮次必须是本轮");
        assert_eq!(again.run.reason, None, "中断原因不能带到新一轮");
        assert_eq!(again.messages.len(), 2, "上一轮的用户消息还在，本轮追加一条");
        assert_eq!(again.messages[0].run_id.as_deref(), Some("6"));
        assert_eq!(again.messages[1].run_id.as_deref(), Some("8"));
    }

    #[test]
    fn every_write_advances_the_revision() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "1", 1_000, 180_000).expect("开始");
        let created = session.revision;

        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        let read = vault.load(&session.id).expect("读").expect("存在");
        // 助手消息和最终状态一次落盘，避免进程中断后显示已完成但没有答复。
        assert_eq!(read.revision, created + 1);
    }

    #[test]
    fn a_partial_reply_and_sources_survive_restart_and_the_next_turn() {
        let scratch = Scratch::new();
        let mut store = scratch.reopen();
        let session = begin(&mut store, Entry::Search, "查询", "1", 1_000, 180_000).unwrap();
        store.checkpoint(&session.id, "1", "已收到的前半段", "先检查材料", &[]).unwrap();
        store.checkpoint(&session.id, "older", "过时数据", "过期思考", &[]).unwrap();
        store.add_references(&session.id, "1", &[vault::Reference {
            title: "来源".to_owned(), url: "https://example.com".to_owned(), run_id: "1".to_owned(),
        }]).unwrap();
        fail(&mut store, &session.id, "连接中断", 1_100).unwrap();
        let mut store = scratch.reopen();
        let saved = store.load(&session.id).unwrap().unwrap();
        assert_eq!(saved.run.partial, "已收到的前半段");
        assert_eq!(saved.run.reasoning, "先检查材料");
        assert_eq!(saved.references.len(), 1);
        let next = continue_with(&mut store, &session.id, "2", "继续", 1_200).unwrap().unwrap();
        assert!(next.run.partial.is_empty());
        assert_eq!(next.references, saved.references);
        assert!(next.messages.iter().any(|message| message.role == Role::Notice
            && message.text.contains("已收到的前半段") && message.reasoning == "先检查材料"));
    }

    #[test]
    fn complete_appends_the_answer_and_marks_completed() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "3", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "3", 1_100).expect("开跑");

        complete_with_note(&mut vault, &session.id, "你好", "先理解语境", &[], None, None, 2_000).expect("完成");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Completed);
        assert_eq!(read.messages.len(), 2);
        assert_eq!(read.messages[1].role, Role::Assistant);
        assert_eq!(read.messages[1].text, "你好");
        assert_eq!(read.messages[1].reasoning, "先理解语境");
    }

    #[test]
    fn the_work_chain_is_saved_with_the_answer_that_used_it() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Quick, "问题", "1", at, 180_000).expect("开始");
        let work = vec![
            vault::WorkItem::Thinking { text: "先想怎么查".to_owned() },
            vault::WorkItem::Tool { name: "tavily_search".to_owned(), state: vault::WorkState::Done },
            vault::WorkItem::Thinking { text: "再核对".to_owned() },
        ];
        complete_with_note(&mut vault, &session.id, "答案", "想", &work, None, None, at + 10).expect("完成");
        let read = vault.load(&session.id).unwrap().unwrap();
        assert!(read.run.work.is_empty(), "完成后头部不留半成品工作链");
        let answer = read.messages.iter().rev().find(|message| message.role == Role::Assistant).unwrap();
        assert_eq!(answer.work, work);
    }

    #[test]
    fn fail_records_the_reason_without_an_assistant_message() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "4", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "4", 1_100).expect("开跑");

        fail(&mut vault, &session.id, "401 密钥无效", 2_000).expect("失败");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Failed);
        assert_eq!(read.run.reason.as_deref(), Some("401 密钥无效"));
        assert_eq!(read.messages.len(), 1, "失败原因不是答复，不能进消息");
    }

    #[test]
    fn cancel_is_idempotent_and_only_touches_a_streaming_run() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "5", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "5", 1_100).expect("开跑");

        cancel(&mut vault, &session.id, 2_000).expect("取消");
        cancel(&mut vault, &session.id, 2_500).expect("再取消不报错");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Cancelled);
        assert_eq!(read.messages.len(), 1);
    }

    #[test]
    fn cancel_leaves_a_completed_run_completed() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "7", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "7", 1_100).expect("开跑");
        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        cancel(&mut vault, &session.id, 2_500).expect("取消不报错");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Completed, "已完成的不能被取消改写");
        assert_eq!(read.messages.len(), 2, "取消不该丢答复");
    }

    #[test]
    fn close_cancels_a_running_generation_then_writes_the_slot() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "6", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "6", 1_100).expect("开跑");

        close(&mut vault, Entry::Translate, &session.id, 5_000).expect("关闭");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Cancelled, "关闭即取消");
        let slot = vault.slot(Entry::Translate).expect("槽").expect("有槽");
        assert_eq!(slot.session_id, session.id);
        assert_eq!(slot.closed_at, 5_000);
    }

    #[test]
    fn close_leaves_a_finished_run_alone() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "8", 1_000, 180_000).expect("开始");
        vault.begin_run(&session.id, "8", 1_100).expect("开跑");
        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        close(&mut vault, Entry::Translate, &session.id, 5_000).expect("关闭");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Completed, "已完成不能被覆盖成取消");
    }

    #[test]
    fn continue_with_reopens_the_chosen_session_without_a_slot() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", "1", 1_000, 180_000).expect("开始");

        // 完整窗口从历史里点开旧会话：既没有槽位，也可能早过了 180 秒。
        let again = continue_with(&mut vault, &first.id, "2", "接着问", 1_000 + 999_000)
            .expect("续上")
            .expect("会话存在");

        assert_eq!(again.id, first.id, "必须复用点开的那个会话，不能被槽位改写");
        assert_eq!(again.run.run_id, "2", "新一轮要换成本轮的 run_id");
        assert_eq!(again.run.phase, RunPhase::Streaming);
        assert_eq!(again.messages.len(), 2);
        assert_eq!(again.messages[1].role, Role::User);
        assert_eq!(again.messages[1].text, "接着问");
        assert_eq!(
            again.messages[1].run_id.as_deref(),
            Some("2"),
            "用户消息要盖本轮的章"
        );
    }

    #[test]
    fn continue_with_an_unknown_id_says_there_is_nothing_to_continue() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();

        // 格式合法但磁盘上没有这个会话，才是「没有可续的会话」。
        let found = continue_with(&mut vault, "0000000003e8-00", "1", "你好", 1_000).expect("不报错");

        assert!(found.is_none());
    }

    #[test]
    fn continue_with_folds_a_stale_streaming_round_first() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Quick, "问", "2", 1_000, 180_000).expect("开始");
        drop(vault);

        // 重新打开模拟上次进程被杀：会话停在 Streaming，没有槽位。
        let mut vault = scratch.reopen();
        let again = continue_with(&mut vault, &first.id, "3", "再问", 9_000)
            .expect("续上")
            .expect("会话存在");

        // 旧轮先按中断收尾再开新轮，最终只剩本轮这一个活着的 run。
        assert_eq!(again.run.run_id, "3");
        assert_eq!(again.run.phase, RunPhase::Streaming);
        assert_eq!(again.messages.len(), 2);
    }

    #[test]
    fn begin_with_thinking_seeds_only_new_sessions_and_resume_keeps_the_saved_choice() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let first = begin_with_thinking(&mut vault, Entry::Quick, "问", "1", at, 180_000, false)
            .expect("开始");
        assert_eq!(first.thinking, Some(false), "新会话记住小窗默认");
        assert!(vault.load(&first.id).unwrap().unwrap().turns.is_empty(), "回合元数据由调用方按真实一轮写入");

        vault.set_thinking(&first.id, true, at + 1).unwrap();
        close(&mut vault, Entry::Quick, &first.id, at + 2).unwrap();
        let resumed = begin_with_thinking(&mut vault, Entry::Quick, "再问", "2", at + 3, 180_000, false)
            .expect("续上");
        assert_eq!(resumed.id, first.id);
        assert_eq!(resumed.thinking, Some(true), "续到旧会话时以会话自己的开关为准");

        let full = begin_with_thinking(&mut vault, Entry::Explain, "解释", "3", at + 4, 180_000, true)
            .expect("新会话");
        assert_eq!(full.thinking, Some(true), "新会话用窗口默认");
    }

    #[test]
    fn begin_with_state_seeds_new_sessions_and_resume_keeps_the_saved_permission() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let first = begin_with_state(
            &mut vault,
            Entry::Quick,
            "问",
            "1",
            at,
            180_000,
            false,
            crate::vault::ToolPermission::Ask,
        )
        .expect("开始");
        assert_eq!(first.tool_permission, Some(crate::vault::ToolPermission::Ask), "新会话记住窗口选择");
        close(&mut vault, Entry::Quick, &first.id, at + 2).unwrap();
        let resumed = begin_with_state(
            &mut vault,
            Entry::Quick,
            "再问",
            "2",
            at + 3,
            180_000,
            true,
            crate::vault::ToolPermission::Full,
        )
        .expect("续上");
        assert_eq!(resumed.id, first.id);
        assert_eq!(resumed.tool_permission, Some(crate::vault::ToolPermission::Ask), "续到旧会话时以会话自己的审批方式为准");
        let fresh = begin_with_state(
            &mut vault,
            Entry::Explain,
            "解释",
            "3",
            at + 4,
            180_000,
            false,
            crate::vault::ToolPermission::Full,
        )
        .expect("新会话");
        assert_eq!(fresh.tool_permission, Some(crate::vault::ToolPermission::Full), "新会话用窗口默认");
    }

    #[test]
    fn retranslation_rewrites_the_turn_under_the_new_run_and_follow_ups_stay_chat() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at, 180_000)
            .expect("开始");
        complete(&mut vault, &session.id, "如你所知", at + 10).expect("完成");
        let original_turn = vault::Turn {
            run_id: "1".into(),
            mode: vault::TurnMode::Translate,
            thinking: false,
            anchor: Some("As you know".into()),
            replaces_run_id: None,
            input: Some("翻译：As you know".into()),
        };
        vault.record_turn(&session.id, &original_turn, at + 11).unwrap();
        let direction = vault::TranslationDirection {
            source: "auto".to_owned(),
            target: "日本語".to_owned(),
        };

        vault.begin_run(&session.id, "2", at + 20).unwrap();
        replace_translation(
            &mut vault,
            &session.id,
            "1",
            "ご存知のとおり",
            "",
            &[],
            Some(direction.clone()),
            true,
            "As you know",
            None,
            at + 21,
        )
        .expect("重译回写");

        let reloaded = vault.load(&session.id).unwrap().unwrap();
        assert_eq!(reloaded.messages[0].run_id.as_deref(), Some("2"), "提问跟着新回合走");
        assert_eq!(reloaded.messages[1].run_id.as_deref(), Some("2"));
        assert_eq!(reloaded.messages[1].reply_kind, Some(vault::ReplyKind::Translation(direction)));
        assert_eq!(reloaded.mode_for("2"), vault::TurnMode::Translate);
        assert!(reloaded.reasoning_visible("2", false), "重译这一轮开了思考");
        let turn = reloaded.turn("2").expect("新回合有元数据");
        assert_eq!(turn.mode, vault::TurnMode::Translate);
        assert!(turn.thinking);
        assert_eq!(turn.anchor.as_deref(), Some("As you know"));
        assert_eq!(turn.replaces_run_id.as_deref(), Some("1"));
        assert_eq!(turn.input.as_deref(), Some("翻译：As you know"), "重译沿用原来的用户消息");
        assert_eq!(reloaded.turns.len(), 1, "旧回合的元数据不留下");

        vault.begin_run(&session.id, "3", at + 30).unwrap();
        vault.append(&session.id, Role::User, "这句怎么用？", at + 30).unwrap();
        complete_with_note(
            &mut vault,
            &session.id,
            "用来引出已知事实",
            "",
            &[],
            None,
            Some(vault::ReplyKind::FollowUp),
            at + 31,
        )
        .unwrap();
        let again = vault.load(&session.id).unwrap().unwrap();
        assert_eq!(again.mode_for("3"), vault::TurnMode::Chat, "翻译会话里的追问是聊天卡片");
        assert_eq!(again.messages.last().unwrap().reply_kind, Some(vault::ReplyKind::FollowUp));
        assert_eq!(again.messages.iter().filter(|m| m.role == Role::Assistant).count(), 2);
    }
}
