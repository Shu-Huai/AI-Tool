//! 一次「真实生成」在界面侧的状态。
//!
//! 网络线程只管往通道里塞 `chat::Event`，界面线程在定时器里把事件吸干。
//! 这里只放纯逻辑（拼文本、判终态），不碰任何窗口句柄，方便单测。

use crate::chat::{ApprovalRequest, Ask, Event, Stage, MEMORY_DELETE_TOOL, MEMORY_WRITE_TOOL};
use crate::vault::{ContextState, Reference, TranslationDirection, TurnMode, WorkItem, WorkState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    /// 本轮的任务类型与思考开关，生成期间固定，不受之后按钮变化影响。
    pub mode: TurnMode,
    pub thinking: bool,
    /// 划过的那段原文/待搜索文本；聊天轮为空。
    pub anchor: String,
    /// 划词翻译的方向；只有在翻译任务时才有。
    pub direction: Option<TranslationDirection>,
    /// 重译时被替换的旧回合 id。界面据此在旧位置画新卡。
    pub replaces: Option<String>,
    receiver: Receiver<Event>,
    stop: Arc<AtomicBool>,
    answer: String,
    reasoning: String,
    work: Vec<WorkItem>,
    finished: bool,
    last_checkpoint: Option<Instant>,
    references: Vec<Reference>,
    references_changed: bool,
    stage: Option<Stage>,
    approval: Option<ApprovalRequest>,
    memory_changed: bool,
    context: Option<ContextState>,
}

impl Live {
    pub fn start(id: u64, ask: Ask, receiver: Receiver<Event>, stop: Arc<AtomicBool>) -> Self {
        Live {
            id,
            mode: TurnMode::from(ask),
            ask,
            thinking: false,
            anchor: String::new(),
            direction: None,
            replaces: None,
            receiver,
            stop,
            answer: String::new(),
            reasoning: String::new(),
            work: Vec::new(),
            finished: false,
            last_checkpoint: None,
            references: Vec::new(),
            references_changed: false,
            stage: None,
            approval: None,
            memory_changed: false,
            context: None,
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// 叫停网络线程。界面关掉面板时调，避免后台还在往已销毁的窗口写。
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn status(&self) -> Option<&'static str> {
        if self.finished {
            return None;
        }
        match self.stage {
            Some(Stage::Searching) => {
                if matches!(self.work.last(), Some(WorkItem::Tool { state: WorkState::Running, .. })) {
                    // 工具行自己会显示「搜索中…」，这里不要再叠一条进度；
                    // 但仍要用空文案表示「还在生成」，别提前放出复制按钮。
                    Some("")
                } else {
                    Some(Stage::Searching.label())
                }
            }
            Some(Stage::Thinking) => {
                if matches!(self.work.last(), Some(WorkItem::Thinking { .. })) {
                    Some("")
                } else {
                    Some(Stage::Thinking.label())
                }
            }
            Some(Stage::Compacting) => Some(Stage::Compacting.label()),
            Some(Stage::Answering) => Some(Stage::Answering.label()),
            None => {
                if !self.answer.is_empty() || !self.work.is_empty() {
                    Some("")
                } else if self.references.is_empty() {
                    Some(self.ask.placeholder())
                } else {
                    Some("思考中…")
                }
            }
        }
    }

    pub fn partial(&self) -> &str {
        &self.answer
    }

    pub fn reasoning(&self) -> &str {
        &self.reasoning
    }

    pub fn work(&self) -> &[WorkItem] {
        &self.work
    }

    pub fn changed_references(&mut self) -> Option<&[Reference]> {
        std::mem::take(&mut self.references_changed).then_some(self.references.as_slice())
    }

    /// 本轮是否成功写入或删除了长期记忆；读取一次后复位。
    pub fn take_memory_changed(&mut self) -> bool {
        std::mem::take(&mut self.memory_changed)
    }

    /// 取走本轮结束时的上下文压缩状态；只有模型线程发来过 `ContextUpdated` 才有。
    pub fn take_context(&mut self) -> Option<ContextState> {
        self.context.take()
    }

    pub fn references(&self) -> &[Reference] {
        &self.references
    }

    /// 等着用户点「允许 / 拒绝」的那一次工具调用；下一个事件（或结束）一到就收起。
    pub fn approval(&self) -> Option<&ApprovalRequest> {
        self.approval.as_ref()
    }

    /// 停止/取消时收起审批卡：随后重画的终态里不应还有一张可以点的旧卡。
    pub fn dismiss_approval(&mut self) {
        self.approval = None;
    }

    pub fn checkpoint_due(&mut self) -> bool {
        if (self.answer.is_empty() && self.reasoning.is_empty() && self.work.is_empty()) ||
            self.last_checkpoint.is_some_and(|at| at.elapsed() < Duration::from_millis(700)) {
            return false;
        }
        self.last_checkpoint = Some(Instant::now());
        true
    }

    /// 把通道里积压的事件全部吸收掉。返回本批里最需要处理的那一步。
    ///
    /// 定时器每 30 毫秒跑一次，一批里常常既有若干 `Delta` 又有终态，
    /// 终态优先——否则会先按半截内容重画一次再覆盖。
    pub fn absorb(&mut self) -> Option<Step> {
        let mut step = None;
        loop {
            let event = match self.receiver.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Disconnected) if !self.finished => {
                    self.finished = true;
                    self.settle_work(WorkState::Failed);
                    return Some(Step::Failed("模型连接中断。".to_owned()));
                }
                Err(_) => break,
            };
            if !matches!(&event, Event::Approval(id, _) if *id == self.id) {
                let mine = match &event {
                    Event::Sources(id, _) | Event::Stage(id, _) | Event::ToolStarted(id, _)
                    | Event::ToolFinished(id, _, _) | Event::ReasoningDelta(id, _)
                    | Event::Delta(id, _) | Event::Done(id, _, _) | Event::Failed(id, _)
                    | Event::Approval(id, _) | Event::ContextUpdated(id, _) => *id == self.id,
                };
                if mine {
                    self.approval = None;
                }
            }
            match event {
                Event::Sources(id, references) if id == self.id && !self.finished => {
                    self.references = references;
                    self.references_changed = true;
                    step = Some(Step::Repaint);
                }
                Event::Sources(_, _) => {},
                Event::Stage(id, stage) if id == self.id && !self.finished => {
                    self.stage = Some(stage);
                    step = Some(Step::Repaint);
                }
                Event::Stage(_, _) => {},
                Event::ToolStarted(id, name) if id == self.id && !self.finished => {
                    self.work.push(WorkItem::Tool { name, state: WorkState::Running });
                    if step.is_none() {
                        step = Some(Step::Repaint);
                    }
                }
                Event::ToolStarted(_, _) => {},
                Event::ToolFinished(id, name, ok) if id == self.id && !self.finished => {
                    for item in self.work.iter_mut().rev() {
                        if let WorkItem::Tool { name: tool, state } = item {
                            if tool == &name && *state == WorkState::Running {
                                *state = if ok { WorkState::Done } else { WorkState::Failed };
                                break;
                            }
                        }
                    }
                    if ok && (name == MEMORY_WRITE_TOOL || name == MEMORY_DELETE_TOOL) {
                        self.memory_changed = true;
                    }
                    if step.is_none() {
                        step = Some(Step::Repaint);
                    }
                }
                Event::ToolFinished(_, _, _) => {},
                Event::Approval(id, request) if id == self.id && !self.finished => {
                    self.approval = Some(request);
                    step = Some(Step::Repaint);
                }
                Event::Approval(_, _) => {},
                Event::ReasoningDelta(id, text) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    self.reasoning.push_str(&text);
                    if let Some(WorkItem::Thinking { text: last }) = self.work.last_mut() {
                        last.push_str(&text);
                    } else {
                        self.work.push(WorkItem::Thinking { text: text.clone() });
                    }
                    if step.is_none() {
                        step = Some(Step::Repaint);
                    }
                }
                Event::Delta(id, text) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    self.answer.push_str(&text);
                    if let Some(WorkItem::Text { text: last }) = self.work.last_mut() {
                        last.push_str(&text);
                    } else if text.chars().any(|character| !character.is_whitespace()) {
                        self.work.push(WorkItem::Text { text: text.clone() });
                    }
                    if self.stage.is_some() && text.chars().any(|character| !character.is_whitespace()) {
                        self.stage = Some(Stage::Answering);
                    }
                    if step.is_none() {
                        step = Some(Step::Repaint);
                    }
                }
                Event::ContextUpdated(id, state) if id == self.id => {
                    self.context = Some(state);
                }
                Event::ContextUpdated(_, _) => {},
                Event::Done(id, answer, note) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    // 终态里带着全文，以它为准，防止中间丢过某一批增量。
                    self.answer = answer;
                    self.finished = true;
                    self.settle_work(WorkState::Done);
                    step = Some(Step::Done(self.answer.clone(), note));
                }
                Event::Failed(id, reason) => {
                    if id != self.id || self.finished {
                        continue;
                    }
                    self.finished = true;
                    self.settle_work(WorkState::Failed);
                    step = Some(Step::Failed(reason));
                }
            }
        }
        step
    }

    /// 终态到来时把还处于执行中的工具行收一下，避免留下永久的「…中」。
    fn settle_work(&mut self, state: WorkState) {
        for item in &mut self.work {
            if let WorkItem::Tool { state: tool, .. } = item {
                if *tool == WorkState::Running {
                    *tool = state;
                }
            }
        }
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
        assert_eq!(live.partial(), "敏捷的棕色狐狸");
        // 通道已经空了，再吸一次没有新东西。
        assert_eq!(live.absorb(), None);
    }

    #[test]
    fn reasoning_repaints_before_the_answer_and_survives_completion() {
        let (mut live, sender) = live(8);
        sender.send(Event::ReasoningDelta(7, "过期".to_owned())).unwrap();
        sender.send(Event::ReasoningDelta(8, "先检查材料".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.reasoning(), "先检查材料");
        assert!(live.partial().is_empty() && live.checkpoint_due());
        sender.send(Event::Done(8, "结论".to_owned(), None)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Done("结论".to_owned(), None)));
        assert_eq!(live.reasoning(), "先检查材料");
    }

    #[test]
    fn disconnected_worker_keeps_chunks_received_before_the_error() {
        let (mut live, sender) = live(3);
        sender.send(Event::Delta(3, "半截正文".to_owned())).unwrap();
        drop(sender);
        assert!(matches!(live.absorb(), Some(Step::Failed(_))));
        assert_eq!(live.partial(), "半截正文");
        assert!(live.is_finished());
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
        assert_eq!(live.partial(), "完整答复");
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
        assert_eq!(live.partial(), "网关给的全文");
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
        assert!(live.partial().is_empty());
        assert_eq!(live.status(), Some("正在翻译…"));
    }

    #[test]
    fn search_moves_to_writing_as_soon_as_sources_arrive() {
        let (sender, receiver) = channel();
        let mut live = Live::start(6, Ask::Search, receiver, Arc::new(AtomicBool::new(false)));
        assert_eq!(live.status(), Some("搜索中…"));
        sender.send(Event::Sources(6, vec![Reference {
            title: "文档".to_owned(),
            url: "https://example.invalid".to_owned(),
            run_id: "6".to_owned(),
        }])).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(live.partial().is_empty());
        assert_eq!(live.status(), Some("思考中…"));
    }

    #[test]
    fn stage_events_repaint_and_first_answer_text_means_answering() {
        let (sender, receiver) = channel();
        let mut live = Live::start(6, Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(Event::Stage(6, Stage::Searching)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.status(), Some("搜索中…"));
        sender.send(Event::Stage(6, Stage::Thinking)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.status(), Some("思考中…"));
        sender.send(Event::Delta(6, " ".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.status(), Some("思考中…"));
        sender.send(Event::Delta(6, "答".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.status(), Some("回答中…"));
    }

    #[test]
    fn late_or_foreign_stage_events_are_ignored() {
        let (mut live, sender) = live(6);
        sender.send(Event::Stage(7, Stage::Searching)).unwrap();
        assert_eq!(live.absorb(), None);
        assert_eq!(live.status(), Some("正在翻译…"));
        sender.send(Event::Failed(6, "结束".to_owned())).unwrap();
        assert!(matches!(live.absorb(), Some(Step::Failed(_))));
        sender.send(Event::Stage(6, Stage::Searching)).unwrap();
        assert_eq!(live.absorb(), None);
        assert_eq!(live.status(), None);
    }

    #[test]
    fn non_search_body_hides_the_old_placeholder_but_stays_running() {
        let (mut live, sender) = live(3);
        sender.send(Event::Delta(3, "正文".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.status(), Some(""));
    }

    #[test]
    fn successful_memory_writes_flag_the_page_for_one_refresh() {
        let (mut live, sender) = live(11);
        sender.send(Event::ToolStarted(11, "memory_write".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        sender.send(Event::ToolFinished(11, "memory_write".to_owned(), true)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(live.take_memory_changed());
        assert!(!live.take_memory_changed(), "读取一次后应复位");
        sender.send(Event::ToolFinished(11, "memory_delete".to_owned(), false)).unwrap();
        sender.send(Event::ToolFinished(11, "tavily_search".to_owned(), true)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(!live.take_memory_changed(), "失败或其它工具不应触发刷新");
    }

    #[test]
    fn successful_memory_deletes_flag_the_page_for_one_refresh() {
        let (mut live, sender) = live(12);
        sender.send(Event::ToolStarted(12, "memory_delete".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        sender.send(Event::ToolFinished(12, "memory_delete".to_owned(), true)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(live.take_memory_changed(), "删除成功后应标记记忆页需要刷新");
        assert!(!live.take_memory_changed(), "读取一次后应复位");
        sender.send(Event::ToolFinished(12, "memory_delete".to_owned(), false)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(!live.take_memory_changed(), "删除失败不应触发刷新");
        sender.send(Event::ToolFinished(13, "memory_delete".to_owned(), true)).unwrap();
        assert_eq!(live.absorb(), None);
        assert!(!live.take_memory_changed(), "其它运行的事件不应触发刷新");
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
    fn work_events_build_an_ordered_chain_with_tool_states() {
        let (sender, receiver) = channel();
        let mut live = Live::start(6, Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(Event::Stage(6, Stage::Searching)).unwrap();
        sender.send(Event::ToolStarted(6, "tavily_search".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.work(), &[WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Running }]);
        assert_eq!(live.status(), Some(""), "工具行自己显示搜索中，不再重复一条状态，但复制按钮还不能出现");
        sender.send(Event::ToolFinished(6, "tavily_search".to_owned(), true)).unwrap();
        sender.send(Event::Stage(6, Stage::Thinking)).unwrap();
        sender.send(Event::ReasoningDelta(6, "先想".to_owned())).unwrap();
        sender.send(Event::ReasoningDelta(6, "再想".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.work(), &[
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Done },
            WorkItem::Thinking { text: "先想再想".to_owned() },
        ]);
        assert_eq!(live.status(), Some(""));
        sender.send(Event::Delta(6, "答".to_owned())).unwrap();
        sender.send(Event::Done(6, "答".to_owned(), None)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Done("答".to_owned(), None)));
        assert!(live.is_finished());
    }

    #[test]
    fn text_deltas_keep_the_chronology_between_work_rows() {
        let (sender, receiver) = channel();
        let mut live = Live::start(7, Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(Event::Stage(7, Stage::Thinking)).unwrap();
        sender.send(Event::ReasoningDelta(7, "先想".to_owned())).unwrap();
        sender.send(Event::Delta(7, "我先检索一下。".to_owned())).unwrap();
        sender.send(Event::Stage(7, Stage::Searching)).unwrap();
        sender.send(Event::ToolStarted(7, "tavily_search".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.work(), &[
            WorkItem::Thinking { text: "先想".to_owned() },
            WorkItem::Text { text: "我先检索一下。".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Running },
        ]);
        assert_eq!(live.status(), Some(""), "还在跑工具时不能提前放出复制按钮");
        sender.send(Event::ToolFinished(7, "tavily_search".to_owned(), true)).unwrap();
        sender.send(Event::Stage(7, Stage::Thinking)).unwrap();
        sender.send(Event::ReasoningDelta(7, "再想".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.work().last(), Some(&WorkItem::Thinking { text: "再想".to_owned() }));
        sender.send(Event::Delta(7, "最终回答".to_owned())).unwrap();
        sender.send(Event::Done(7, "最终回答".to_owned(), None)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Done("最终回答".to_owned(), None)));
        assert_eq!(live.work().last(), Some(&WorkItem::Text { text: "最终回答".to_owned() }));
    }

    #[test]
    fn a_failed_run_marks_unfinished_tools_as_failed() {
        let (mut live, sender) = live(6);
        sender.send(Event::ToolStarted(6, "image_search".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        sender.send(Event::Failed(6, "网关断开".to_owned())).unwrap();
        assert_eq!(live.absorb(), Some(Step::Failed("网关断开".to_owned())));
        assert_eq!(live.work(), &[WorkItem::Tool { name: "image_search".to_owned(), state: WorkState::Failed }]);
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

    #[test]
    fn approval_waits_for_an_answer_then_clears_on_the_next_event() {
        let (sender, receiver) = channel();
        let mut live = Live::start(6, Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(Event::Stage(6, Stage::Searching)).unwrap();
        sender.send(Event::ToolStarted(6, "tavily_search".to_owned())).unwrap();
        sender.send(Event::Approval(6, ApprovalRequest {
            token: 42,
            tool: "tavily_search".to_owned(),
            detail: "Rust 发布".to_owned(),
        })).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert_eq!(live.approval().map(|request| request.token), Some(42));
        assert_eq!(live.status(), Some(""), "工具还没跑完，不能提前放出复制按钮");
        sender.send(Event::ToolFinished(6, "tavily_search".to_owned(), false)).unwrap();
        assert_eq!(live.absorb(), Some(Step::Repaint));
        assert!(live.approval().is_none(), "下一次工具事件一到，旧审批卡就要收起");
        sender.send(Event::Approval(7, ApprovalRequest {
            token: 43,
            tool: "tavily_search".to_owned(),
            detail: "别人的".to_owned(),
        })).unwrap();
        assert_eq!(live.absorb(), None);
        assert!(live.approval().is_none(), "别人的审批请求不应挂到这条流上");
    }

    #[test]
    fn done_clears_a_still_visible_approval_card() {
        let (sender, receiver) = channel();
        let mut live = Live::start(6, Ask::Chat, receiver, Arc::new(AtomicBool::new(false)));
        sender.send(Event::Approval(6, ApprovalRequest {
            token: 7,
            tool: "web_fetch".to_owned(),
            detail: "https://example.com".to_owned(),
        })).unwrap();
        assert!(matches!(live.absorb(), Some(Step::Repaint)));
        sender.send(Event::Done(6, "完成".to_owned(), None)).unwrap();
        assert!(matches!(live.absorb(), Some(Step::Done(_, _))));
        assert!(live.approval().is_none());
    }
}
