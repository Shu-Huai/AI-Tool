//! 一次「真实生成」在界面侧的状态。
//!
//! 网络线程只管往通道里塞 `chat::Event`，界面线程在定时器里把事件吸干。
//! 这里只放纯逻辑（拼文本、判终态），不碰任何窗口句柄，方便单测。

use crate::chat::{Ask, Event};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

/// 把一次生成的输出拼成面板正文。
///
/// 生成中 `answer` 为空，显示 `placeholder`；结束时把增量拼好的全文放出来，
/// 有截断提示就在末尾空一行附上，避免用户以为自己被答复了却没看到剩下的。
pub fn compose(answer: &str, placeholder: &str, note: Option<&str>) -> String {
    let mut text = if answer.is_empty() {
        placeholder.to_owned()
    } else {
        answer.to_owned()
    };
    if let Some(note) = note.filter(|value| !value.is_empty()) {
        text.push_str("\r\n\r\n—— ");
        text.push_str(note);
    }
    text
}

/// 一条事件被吸收后界面该做什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// 正文有变化，按 `compose` 的结果重画。
    Repaint,
    /// 生成结束，附带最终正文。
    Done(String, Option<String>),
    /// 生成失败，附带可以直接显示的原因。
    Failed(String),
}

pub struct Live {
    pub id: u64,
    pub ask: Ask,
    receiver: Receiver<Event>,
    stop: Arc<AtomicBool>,
    answer: String,
    note: Option<String>,
    finished: bool,
}

impl Live {
    pub fn start(id: u64, ask: Ask, receiver: Receiver<Event>, stop: Arc<AtomicBool>) -> Self {
        Live {
            id,
            ask,
            receiver,
            stop,
            answer: String::new(),
            note: None,
            finished: false,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// 叫停网络线程。界面关掉面板时调，避免后台还在往已销毁的窗口写。
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn text(&self) -> String {
        compose(&self.answer, self.ask.placeholder(), self.note.as_deref())
    }

    /// 把通道里积压的事件全部吸收掉。返回本批里最需要处理的那一步。
    ///
    /// 定时器每 30 毫秒跑一次，一批里常常既有若干 `Delta` 又有终态，
    /// 终态优先——否则会先按半截内容重画一次再覆盖。
    pub fn absorb(&mut self) -> Option<Step> {
        let mut step = None;
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Delta(id, text) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    self.answer.push_str(&text);
                    if step.is_none() {
                        step = Some(Step::Repaint);
                    }
                }
                Event::Done(id, answer, note) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    // 终态里带着全文，以它为准，防止中间丢过某一批增量。
                    self.answer = answer;
                    self.note = note;
                    self.finished = true;
                    step = Some(Step::Done(self.answer.clone(), self.note.clone()));
                }
                Event::Failed(id, reason) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    self.finished = true;
                    step = Some(Step::Failed(reason));
                }
            }
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Sender};

    fn live(id: u64) -> (Live, Sender<Event>) {
        let (sender, receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        (Live::start(id, Ask::Translate, receiver, stop), sender)
    }

    #[test]
    fn deltas_accumulate_into_one_repaint_per_tick() {
        let (mut live, sender) = live(3);
        sender.send(Event::Delta(3, "敏捷的".to_owned())).unwrap();
        sender.send(Event::Delta(3, "棕色狐狸".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.text(), "敏捷的棕色狐狸");
        // 通道已经空了，再吸一次没有新东西。
        assert_eq!(live.absorb(), None);
    }

    #[test]
    fn terminal_event_wins_over_pending_deltas() {
        let (mut live, sender) = live(4);
        sender.send(Event::Delta(4, "半截".to_owned())).unwrap();
        sender
            .send(Event::Done(4, "完整答复".to_owned(), None))
            .unwrap();
        // 同一批里给了终态，就直接报终态，不先画半截再覆盖。
        assert_eq!(live.absorb(), Some(Step::Done("完整答复".to_owned(), None)));
        assert!(live.is_finished());
        assert_eq!(live.text(), "完整答复");
    }

    #[test]
    fn done_text_replaces_whatever_the_deltas_built() {
        let (mut live, sender) = live(5);
        sender
            .send(Event::Delta(5, "丢了一批的".to_owned()))
            .unwrap();
        sender
            .send(Event::Done(5, "网关给的全文".to_owned(), None))
            .unwrap();
        let _ = live.absorb();
        // 增量只是显示用，终态才作数。
        assert_eq!(live.text(), "网关给的全文");
    }

    #[test]
    fn events_from_another_run_are_ignored() {
        let (mut live, sender) = live(6);
        sender.send(Event::Delta(7, "别人的".to_owned())).unwrap();
        sender
            .send(Event::Failed(7, "别人的错误".to_owned()))
            .unwrap();
        assert_eq!(live.absorb(), None);
        assert!(!live.is_finished());
        assert_eq!(live.text(), Ask::Translate.placeholder());
    }

    #[test]
    fn a_finished_run_ignores_late_events() {
        let (mut live, sender) = live(8);
        sender
            .send(Event::Failed(8, "密钥被拒绝".to_owned()))
            .unwrap();
        assert_eq!(live.absorb(), Some(Step::Failed("密钥被拒绝".to_owned())));
        sender.send(Event::Delta(8, "迟到的".to_owned())).unwrap();
        assert_eq!(live.absorb(), None);
    }

    #[test]
    fn cancel_flips_the_flag_the_worker_watches() {
        let (live, _sender) = live(9);
        assert!(!live.stop.load(Ordering::Relaxed));
        live.cancel();
        assert!(live.stop.load(Ordering::Relaxed));
    }

    #[test]
    fn compose_keeps_placeholder_until_the_first_token() {
        assert_eq!(compose("", Ask::Explain.placeholder(), None), "正在解释…");
    }

    #[test]
    fn compose_appends_the_truncation_note_after_a_blank_line() {
        assert_eq!(
            compose("正文", "正在翻译…", Some("回复被 max_tokens 截断。")),
            "正文\r\n\r\n—— 回复被 max_tokens 截断。"
        );
    }

    #[test]
    fn compose_drops_an_empty_note_instead_of_leaving_a_dash() {
        assert_eq!(compose("正文", "正在翻译…", Some("")), "正文");
    }
}
