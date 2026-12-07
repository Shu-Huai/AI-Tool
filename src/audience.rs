//! 谁在看哪一条流。
//!
//! 原来 `App.live` 是单例，泵到增量就直接写结果面板的 EDIT。
//! 完整窗口要显示同一条流，就得让每个视图声明自己关心哪个 run，
//! 由这里统一回答「这次增量该推给谁」。
//!
//! 这一层不碰窗口句柄，能用普通单测钉住。

/// 视图标识。用固定字符串而不是枚举，是为了以后加视图不用改这里。
pub type ViewId = &'static str;

#[derive(Default)]
pub struct Audience {
    entries: Vec<(ViewId, Option<u64>)>,
}

impl Audience {
    pub fn new() -> Self {
        Self::default()
    }

    /// 让某个视图盯住一条流。同一个视图重复订阅会覆盖旧的。
    pub fn watch(&mut self, view: ViewId, run: u64) {
        match self.entries.iter_mut().find(|(id, _)| *id == view) {
            Some(entry) => entry.1 = Some(run),
            None => self.entries.push((view, Some(run))),
        }
    }

    /// 视图不再关心任何流（窗口关掉、换成别的会话）。
    pub fn release(&mut self, view: ViewId) {
        if let Some(entry) = self.entries.iter_mut().find(|(id, _)| *id == view) {
            entry.1 = None;
        }
    }

    /// 这条流结束了：所有盯过它的视图都撤掉订阅。
    ///
    /// 生成结束后迟到的增量不该把视图重新点亮，也不该让下一次
    /// `run` 复用同一个序号时误接到上一轮的尾巴上。
    pub fn release_all(&mut self, run: u64) {
        for entry in self.entries.iter_mut() {
            if entry.1 == Some(run) {
                entry.1 = None;
            }
        }
    }

    /// 有哪些视图正在看这条流。按注册顺序返回，不重复。
    pub fn listening(&self, run: u64) -> Vec<ViewId> {
        self.entries
            .iter()
            .filter(|(_, watched)| *watched == Some(run))
            .map(|(id, _)| *id)
            .collect()
    }

    /// 这条流是否还有人在看。没有就不必费劲渲染了。
    pub fn anyone(&self, run: u64) -> bool {
        self.entries.iter().any(|(_, watched)| *watched == Some(run))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_run_being_watched_is_delivered() {
        let mut audience = Audience::new();
        audience.watch("result", 7);
        assert_eq!(audience.listening(7), vec!["result"]);
        assert!(audience.listening(8).is_empty());
    }

    #[test]
    fn watching_another_run_replaces_the_old_one() {
        let mut audience = Audience::new();
        audience.watch("result", 7);
        audience.watch("result", 9);
        assert!(audience.listening(7).is_empty(), "旧 run 不该还有人看");
        assert_eq!(audience.listening(9), vec!["result"]);
    }

    #[test]
    fn released_view_stops_receiving() {
        let mut audience = Audience::new();
        audience.watch("full", 3);
        audience.release("full");
        assert!(audience.listening(3).is_empty());
    }

    #[test]
    fn late_delta_of_a_finished_run_reaches_nobody() {
        let mut audience = Audience::new();
        audience.watch("result", 2);
        audience.release("result");
        // 结束之后再来的增量不应该把视图重新点亮。
        assert!(!audience.anyone(2));
        assert!(audience.listening(2).is_empty());
    }

    #[test]
    fn two_views_can_share_one_run() {
        let mut audience = Audience::new();
        audience.watch("result", 5);
        audience.watch("full", 5);
        assert_eq!(audience.listening(5), vec!["result", "full"]);
        assert!(audience.anyone(5));
    }

    #[test]
    fn releasing_one_view_leaves_the_other() {
        let mut audience = Audience::new();
        audience.watch("result", 5);
        audience.watch("full", 5);
        audience.release("full");
        assert_eq!(audience.listening(5), vec!["result"]);
        assert!(audience.anyone(5), "还有人看就不该算没人");
    }

    #[test]
    fn watching_twice_does_not_duplicate_delivery() {
        let mut audience = Audience::new();
        audience.watch("result", 1);
        audience.watch("result", 1);
        assert_eq!(audience.listening(1), vec!["result"]);
    }

    #[test]
    fn release_all_clears_every_view_of_that_run() {
        let mut audience = Audience::new();
        audience.watch("result", 4);
        audience.watch("full", 4);
        audience.watch("other", 5);
        audience.release_all(4);
        assert!(audience.listening(4).is_empty(), "同一条流的订阅应全部清掉");
        // 别的流不受影响，否则一个面板结束会顺手掐掉另一条。
        assert_eq!(audience.listening(5), vec!["other"]);
    }
}
