//! 划词动作与会话内核之间的协调层：决定这次动作是续用上次会话还是新建，
//! 并规定终态与关闭时各写什么。界面层只负责接线，判定都放这里以便单测。

use crate::vault::{self, Entry, Role, RunPhase, Session, Vault};
use std::path::{Path, PathBuf};

/// 复用到的会话若仍停在生成中，说明上次进程被杀，先落成这个原因。
pub const INTERRUPTED: &str = "上次进程退出导致中断";

/// 会话目录跟着配置文件走：`<settings 所在目录>/sessions`。
/// `APPDATA` 缺失时 `Settings::path()` 只返回文件名，此时退化为当前目录下的 `sessions/`。
pub fn root(settings_path: &Path) -> PathBuf {
    let base = match settings_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new(""),
    };
    base.join("sessions")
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
/// 无论哪条路，都把这次选区作为用户消息追加进去。
pub fn begin(vault: &mut Vault, entry: Entry, text: &str, at: u64) -> vault::Result<Session> {
    match vault.resume(entry, at)? {
        Some(session) => {
            if session.run.is_running() {
                vault.finish_run(&session.id, RunPhase::Failed, Some(INTERRUPTED), at)?;
            }
            vault.append(&session.id, Role::User, text, at)
        }
        None => {
            let created = vault.create(entry, &title(text), at)?;
            vault.append(&created.id, Role::User, text, at)
        }
    }
}

/// 登记一次生成的开始，让「生成中」在进程被杀后仍可判读。
pub fn begin_run(vault: &mut Vault, id: &str, run_id: &str, at: u64) -> vault::Result<()> {
    vault.begin_run(id, run_id, at).map(|_| ())
}

/// 生成成功：先把答复作为唯一的新消息落进去，再标完成。
/// 步骤不能反，否则「完成但没有答复」和「有答复但仍生成中」都会出现。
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
            // 只建目录：Vault 由 reopen 一个个开，避免夹具自己长期持着句柄。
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
    fn root_sits_beside_the_settings_file() {
        assert_eq!(
            root(Path::new("C:/Users/x/AppData/Roaming/AI Tool/settings.json")),
            PathBuf::from("C:/Users/x/AppData/Roaming/AI Tool/sessions")
        );
        // APPDATA 缺失时 Settings::path() 只返回文件名，父目录为空。
        assert_eq!(root(Path::new("settings.json")), PathBuf::from("sessions"));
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
        let session = begin(&mut vault, Entry::Translate, "Hello there", 1_000).expect("开始");

        assert_eq!(session.entry, Entry::Translate);
        assert_eq!(session.messages.len(), 1);
        assert_eq!(session.messages[0].role, Role::User);
        assert_eq!(session.messages[0].text, "Hello there");
        assert_eq!(session.run.phase, RunPhase::Idle);
        assert_eq!(vault.list().expect("列表").sessions.len(), 1);
    }

    #[test]
    fn begin_reuses_the_slot_at_179_seconds_and_appends() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", 1_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", 2_000 + 179_000).expect("第二次");

        assert_eq!(again.id, first.id);
        assert_eq!(again.messages.len(), 2);
        assert_eq!(again.messages[1].role, Role::User);
        assert_eq!(again.messages[1].text, "第二段");
    }

    #[test]
    fn begin_starts_a_new_session_at_180_seconds() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "第一段", 1_000).expect("第一次");
        crate::session::close(&mut vault, Entry::Translate, &first.id, 2_000).expect("记槽");

        let again = begin(&mut vault, Entry::Translate, "第二段", 2_000 + 180_000).expect("第二次");

        assert_ne!(again.id, first.id);
        assert_eq!(again.messages.len(), 1);
    }

    #[test]
    fn entries_do_not_share_slots() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let translated = begin(&mut vault, Entry::Translate, "文本", 1_000).expect("翻译");
        crate::session::close(&mut vault, Entry::Translate, &translated.id, 2_000).expect("记槽");

        let searched = begin(&mut vault, Entry::Search, "文本", 2_000 + 1_000).expect("搜索");

        assert_ne!(searched.id, translated.id);
        assert_eq!(searched.entry, Entry::Search);
    }

    #[test]
    fn a_streaming_session_is_marked_interrupted_before_reuse() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let first = begin(&mut vault, Entry::Translate, "文本", 1_000).expect("开始");
        // 先记槽，再开跑：模拟「关闭后又在同一会话上发起生成，然后进程被杀」。
        crate::session::close(&mut vault, Entry::Translate, &first.id, 1_100).expect("记槽");
        begin_run(&mut vault, &first.id, "7", 1_200).expect("开跑");
        drop(vault);

        let mut vault = scratch.reopen();
        let again = begin(&mut vault, Entry::Translate, "新文本", 1_200 + 1_000).expect("复用");

        assert_eq!(again.id, first.id);
        assert_eq!(again.run.phase, RunPhase::Failed);
        assert_eq!(again.run.reason.as_deref(), Some(INTERRUPTED));
    }

    #[test]
    fn complete_appends_the_answer_and_marks_completed() {
        let scratch = Scratch::new();
        let mut vault = scratch.reopen();
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "3", 1_100).expect("开跑");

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
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "4", 1_100).expect("开跑");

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
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "5", 1_100).expect("开跑");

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
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "7", 1_100).expect("开跑");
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
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "6", 1_100).expect("开跑");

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
        let session = begin(&mut vault, Entry::Translate, "Hello", 1_000).expect("开始");
        begin_run(&mut vault, &session.id, "8", 1_100).expect("开跑");
        complete(&mut vault, &session.id, "你好", 2_000).expect("完成");

        close(&mut vault, Entry::Translate, &session.id, 5_000).expect("关闭");

        let read = vault.load(&session.id).expect("读").expect("存在");
        assert_eq!(read.run.phase, RunPhase::Completed, "已完成不能被覆盖成取消");
    }
}
