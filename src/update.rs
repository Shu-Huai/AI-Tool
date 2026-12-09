mod github;
mod handoff;

use self::github::Release;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

pub use handoff::{cleanup_after_restart, run_helper, HELPER_COMMAND};
pub const RESULT_COMMAND: &str = "--update-result";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 24 * 60 * 60;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    automatic: bool,
    last_check: Option<u64>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { automatic: true, last_check: None }
    }
}

impl Preferences {
    fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        crate::settings::write_atomic(path, &serde_json::to_vec(self)?)
    }

    fn due(&self, now: u64) -> bool {
        self.automatic && self.last_check.is_none_or(|last| now < last || now - last >= DAY)
    }
}

enum Event {
    Checked(Result<Option<Release>, String>),
    Downloaded(Result<handoff::Prepared, String>),
}

struct State {
    preferences: Preferences,
    phase: &'static str,
    message: String,
    available: Option<Release>,
    prompt: bool,
    manual_check: bool,
    skip_open_check: bool,
    event: Option<Receiver<Event>>,
}

pub struct Controller {
    path: PathBuf,
    state: RefCell<State>,
}

#[derive(Default)]
pub struct Change {
    pub changed: bool,
    pub prompt: bool,
    pub exit: bool,
}

impl Controller {
    pub fn new(startup_result: Option<&str>) -> Self {
        let path = crate::settings::Settings::path().with_file_name("updates.json");
        let preferences = fs::read(&path).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let (phase, message) = match startup_result {
            Some("ok") => ("current", format!("已更新到 {VERSION}。")),
            Some(error) => ("error", error.to_owned()),
            None => ("idle", "可手动检查 GitHub Releases 上的新版本。".to_owned()),
        };
        Self {
            path,
            state: RefCell::new(State {
                preferences, phase, message, available: None, prompt: false,
                manual_check: false,
                skip_open_check: startup_result.is_some_and(|result| result != "ok"),
                event: None,
            }),
        }
    }

    pub fn view(&self) -> Value {
        let state = self.state.borrow();
        json!({
            "version": VERSION,
            "automatic": state.preferences.automatic,
            "phase": state.phase,
            "message": state.message,
            "latest": state.available.as_ref().map(|release| &release.version),
            "prompt": state.prompt,
        })
    }

    pub fn automatic(&self, enabled: bool) {
        let mut state = self.state.borrow_mut();
        let old = state.preferences.automatic;
        state.preferences.automatic = enabled;
        if let Err(error) = state.preferences.save(&self.path) {
            state.preferences.automatic = old;
            state.message = format!("无法保存自动更新设置：{error}");
            if state.event.is_none() {
                state.phase = "error";
            }
        } else if !enabled {
            state.prompt = false;
        }
    }

    pub fn dismiss(&self) {
        self.state.borrow_mut().prompt = false;
    }

    pub fn full_opened(&self) -> bool {
        let skip = std::mem::take(&mut self.state.borrow_mut().skip_open_check);
        !skip && self.check(false)
    }

    pub fn check(&self, manual: bool) -> bool {
        let mut state = self.state.borrow_mut();
        if state.phase == "checking" {
            state.manual_check |= manual;
            return false;
        }
        if state.event.is_some() || state.phase == "installing" || (!manual && !state.preferences.automatic) {
            return false;
        }
        state.phase = "checking";
        state.message = "正在检查 GitHub Releases…".to_owned();
        state.manual_check = manual;
        state.preferences.last_check = Some(now());
        if let Err(error) = state.preferences.save(&self.path) {
            crate::selection::diagnostic(&format!("无法保存更新检查时间：{error}"));
        }
        state.event = Some(background(|| Event::Checked(github::check(VERSION))));
        true
    }

    pub fn install(&self) {
        let mut state = self.state.borrow_mut();
        if state.event.is_some() || state.phase != "available" {
            return;
        }
        if let Some(release) = state.available.clone() {
            state.prompt = false;
            state.phase = "downloading";
            state.message = format!("正在下载并校验 {} 安装包…", release.version);
            state.event = Some(background(move || Event::Downloaded(handoff::prepare(&release))));
        }
    }

    pub fn poll(&self) -> Change {
        let due = self.state.borrow().preferences.due(now());
        if due && self.check(false) {
            return Change { changed: true, ..Change::default() };
        }
        let mut state = self.state.borrow_mut();
        let result = match state.event.as_ref().map(Receiver::try_recv) {
            Some(Ok(event)) => event,
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                state.event = None;
                state.phase = "error";
                state.message = "更新任务意外结束，请重新检测。".to_owned();
                return Change { changed: true, ..Change::default() };
            }
            _ => return Change::default(),
        };
        state.event = None;
        let mut change = Change { changed: true, ..Change::default() };
        match result {
            Event::Checked(Ok(Some(release))) => {
                state.phase = "available";
                state.message = format!("发现新版本 {}。", release.version);
                state.available = Some(release);
                state.prompt = state.manual_check || state.preferences.automatic;
                change.prompt = state.prompt;
            }
            Event::Checked(Ok(None)) => {
                state.phase = "current";
                state.message = "当前没有可用的更新。".to_owned();
                state.available = None;
                state.prompt = false;
            }
            Event::Checked(Err(error)) => {
                state.phase = "error";
                state.message = error;
                state.available = None;
                state.prompt = false;
            }
            Event::Downloaded(result) => match result.and_then(handoff::launch) {
                Ok(()) => {
                    state.phase = "installing";
                    state.message = "正在退出 AI Tool 并启动 Windows 安装程序…".to_owned();
                    change.exit = true;
                }
                Err(error) => {
                    state.phase = "error";
                    state.message = error;
                }
            },
        }
        change
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn background(task: impl FnOnce() -> Event + Send + 'static) -> Receiver<Event> {
    let (sender, receiver) = mpsc::channel();
    let _ = std::thread::Builder::new().name("app-update".to_owned()).spawn(move || {
        let _ = sender.send(task());
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_check_respects_switch_and_persisted_last_attempt() {
        let saved = Preferences { automatic: true, last_check: Some(100) };
        let loaded: Preferences = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(!loaded.due(100 + DAY - 1));
        assert!(loaded.due(100 + DAY));
        assert!(loaded.due(99));
        assert!(!Preferences { automatic: false, ..loaded }.due(100 + DAY));
    }
}
