//! 划词动作与会话内核之间的协调层：决定这次动作是续用上次会话还是新建，
//! 并规定终态与关闭时各写什么。界面层只负责接线，判定都放这里以便单测。

use crate::vault::{self, Entry, Role, RunPhase, Session, Vault};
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

/// 开始一次划词动作：3 分钟内关过同一入口就续上，否则新建。
///
/// 顺序是「先定本轮 `run_id`，再追加用户消息」：`vault.append` 用会话当前的
/// `run.run_id` 给消息盖章，先追加再开跑会让本轮的用户消息带上上一轮的 id。
/// 把开跑合进来而不是留给调用方，是为了让写错顺序的调用不可能出现。
pub fn begin(
    vault: &mut Vault,
    entry: Entry,
    text: &str,
    run_id: &str,
    at: u64,
) -> vault::Result<Session> {
    let session = match vault.resume(entry, at)? {
        Some(session) => {
            if session.run.is_running() {
                vault.finish_run(&session.id, RunPhase::Failed, Some(INTERRUPTED), at)?;
            }
            session
        }
        None => vault.create(entry, &title(text), at)?,
    };
    vault.begin_run(&session.id, run_id, at)?;
    vault.append(&session.id, Role::User, text, at)
}

/// 继续某一个指定会话（完整窗口用）：只认 id，不看恢复槽。
///
/// 与 `begin` 的唯一差别是「续哪个会话」：`begin` 按入口槽位在 180 秒内自动续，
/// 而这里续的是用户从历史里点开的那一个，不能被槽位或时间窗改写。
/// 顺序与 `begin` 相同：先定本轮 `run_id`，再追加用户消息。
/// 找不到这个会话时返回 `Ok(None)`，交给调用方提示。
/// 换目标语言后重译：把最后一条助手消息改写成本次回答。
///
/// 同一条会话里只保留一条译文，历史面板不会出现同一段原文的两种译文。
pub fn replace_last_answer(
    vault: &mut Vault,
    id: &str,
    run_id: &str,
    text: &str,
    at: u64,
) -> vault::Result<()> {
    let Some(mut session) = vault.load(id)? else {
        return Ok(());
    };
    match session
        .messages
        .iter_mut()
        .rev()
        .find(|message| message.role == Role::Assistant)
    {
        Some(last) => {
            last.text = text.to_owned();
            last.at = at;
            last.run_id = Some(run_id.to_owned());
        }
        None => {
            session.messages.push(vault::Message {
                role: Role::Assistant,
                text: text.to_owned(),
                at,
                run_id: Some(run_id.to_owned()),
            });
        }
    }
    vault.save(&mut session, at)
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

/// 生成成功：先追加答复，再标完成。
/// 顺序不能反，否则会出现「完成但没有答复」。
/// 两步各落一次盘，中间崩溃会留下「有答复但仍生成中」——下次复用按中断处理，不会丢内容。
pub fn complete(vault: &mut Vault, id: &str, answer: &str, at: u64) -> vault::Result<()> {
    vault.append(id, Role::Assistant, answer, at)?;
    vault.finish_run(id, RunPhase::Completed, None, at).map(|_| ())
}

/// 生成失败：原因记在 `run.reason`，不进消息列表——它不是模型的答复。
pub fn fail(vault: &mut Vault, id: &str, reason: &str, at: u64) -> vault::Result<()> {
    vault
        .finish_run(id, RunPhase::Failed, Some(reason), at)
        .map(|_| ())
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
    fn replace_last_answer_keeps_one_reply_per_question() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at).expect("开一轮");
        complete(&mut vault, &session.id, "如你所知", at + 10).expect("完成");
        // 换目标语言重译：同一个提问只留一条答复。
        replace_last_answer(&mut vault, &session.id, "2", "ご存知のとおり", at + 20)
            .expect("重译回写");
        let reloaded = vault.load(&session.id).expect("读回").expect("会话还在");
        let replies = reloaded
            .messages
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1, "只该留一条译文");
        assert_eq!(replies[0].text, "ご存知のとおり");
        assert_eq!(replies[0].run_id.as_deref(), Some("2"));
    }

    #[test]
    fn replace_last_answer_starts_a_reply_when_there_is_none() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let at = crate::vault::now_millis();
        let session = begin(&mut vault, Entry::Translate, "As you know", "1", at).expect("开一轮");
        // 上一轮失败没有答复，重译得起一条新的。
        replace_last_answer(&mut vault, &session.id, "2", "如你所知", at + 20).expect("补一条");
        let reloaded = vault.load(&session.id).expect("读回").expect("会话还在");
        assert_eq!(reloaded.messages.iter().filter(|m| m.role == Role::Assistant).count(), 1);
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
        let session = begin(&mut vault, Entry::Translate, "Hello there", "R", 1_000).expect("开始");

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
        let first = begin(&mut vault, Entry::Translate, "第一段", "R", 1_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", "R", 2_000 + 179_000).expect("第二次");

        assert_eq!(again.id, first.id);
        assert_eq!(again.messages.len(), 2);
        assert_eq!(again.messages[1].role, Role::User);
        assert_eq!(again.messages[1].text, "第二段");
    }

    #[test]
    fn a_reused_session_stamps_each_round_with_its_own_run_id() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", "10", 1_000).expect("第一次");
        vault.begin_run(&first.id, "10", 1_100).expect("开跑");
        complete(&mut vault, &first.id, "第一段译文", 2_000).expect("完成");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_500).expect("记槽");

        let again =
            begin(&mut vault, Entry::Translate, "第二段", "11", 2_500 + 1_000).expect("复用");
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
        let first = begin(&mut vault, Entry::Translate, "第一段", "R", 1_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", "R", 2_000 + 180_000).expect("第二次");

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
            let session = begin(&mut vault, entry, "文本", "R", at).expect("开始");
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
        let first = begin(&mut vault, Entry::Translate, "文本", "6", 1_000).expect("开始");
        // 先记槽，再开跑：模拟「关闭后又在同一会话上发起生成，然后进程被杀」。
        crate::session::close(&mut vault, Entry::Translate, &first.id, 1_100).expect("记槽");
        vault.begin_run(&first.id, "7", 1_200).expect("开跑");
        drop(vault);

        let mut vault = scratch.reopen();
        let again = begin(&mut vault, Entry::Translate, "新文本", "8", 1_200 + 1_000).expect("复用");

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
        let session = begin(&mut vault, Entry::Translate, "Hello", "1", 1_000).expect("开始");
        let created = session.revision;

        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        let read = vault.load(&session.id).expect("读").expect("存在");
        // 建会话、追加用户消息、追加答复、标完成：每一步都落一次盘。
        assert!(
            read.revision > created + 1,
            "完成一次问答要写好几步，revision 得跟着涨（{} -> {}）",
            created,
            read.revision
        );
    }

    #[test]
    fn complete_appends_the_answer_and_marks_completed() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "3", 1_000).expect("开始");
        vault.begin_run(&session.id, "3", 1_100).expect("开跑");

        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Completed);
        assert_eq!(read.messages.len(), 2);
        assert_eq!(read.messages[1].role, Role::Assistant);
        assert_eq!(read.messages[1].text, "你好");
    }

    #[test]
    fn fail_records_the_reason_without_an_assistant_message() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", "4", 1_000).expect("开始");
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
        let session = begin(&mut vault, Entry::Translate, "Hello", "5", 1_000).expect("开始");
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
        let session = begin(&mut vault, Entry::Translate, "Hello", "7", 1_000).expect("开始");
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
        let session = begin(&mut vault, Entry::Translate, "Hello", "6", 1_000).expect("开始");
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
        let session = begin(&mut vault, Entry::Translate, "Hello", "8", 1_000).expect("开始");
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
        let first = begin(&mut vault, Entry::Translate, "第一段", "1", 1_000).expect("开始");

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
        let first = begin(&mut vault, Entry::Quick, "问", "2", 1_000).expect("开始");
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
}
