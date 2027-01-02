//! 单设备的配置同步调度，网络运行在后台线程，设置由主线程应用。

use crate::dav::Dav;
use crate::settings::Settings;
use crate::vault::{now_millis, Vault};
use crate::vault_sync::Report;
use crate::webdav::{Choice, Config, Device, Outcome};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(60);
const DEBOUNCE: Duration = Duration::from_millis(700);

struct Reply {
    sent: Settings,
    device: Device,
    result: Result<Outcome, String>,
    /// 会话镜像的结果；`Ok(None)` 表示这台机器还没配 WebDAV。
    sessions: Result<Option<Report>, String>,
    /// 长期记忆镜像的结果；`Ok(None)` 表示这台机器还没配 WebDAV。
    memories: Result<Option<crate::memory_sync::Report>, String>,
}

pub struct Controller {
    device: RefCell<Device>,
    status: RefCell<String>,
    running: Cell<bool>,
    due: Cell<Option<Instant>>,
    sender: Sender<Reply>,
    receiver: Receiver<Reply>,
}

impl Controller {
    pub fn new() -> Self {
        let (device, status) = match Device::load() {
            Ok(device) => (device, "尚未同步。".to_owned()),
            Err(error) => (Device::default(), error),
        };
        let due = device.config.enabled.then(Instant::now);
        let (sender, receiver) = mpsc::channel();
        Self {
            device: RefCell::new(device),
            status: RefCell::new(status),
            running: Cell::new(false),
            due: Cell::new(due),
            sender, receiver,
        }
    }

    pub fn configure(&self, config: Config, password: Option<&str>) -> Result<(), String> {
        if self.running.get() {
            return Err("当前正在同步，完成后可以修改连接配置。".to_owned());
        }
        let enabled = config.enabled;
        let mut next = self.device.borrow().clone();
        next.configure(config, password)?;
        next.save()?;
        self.device.replace(next);
        self.set_status(if enabled { "连接已保存，等待自动同步。" } else { "连接已保存，自动同步未启用。" });
        self.due.set(enabled.then(Instant::now));
        Ok(())
    }

    pub fn local_changed(&self) {
        if self.device.borrow().config.enabled {
            self.due.set(Some(Instant::now() + DEBOUNCE));
        }
    }

    pub fn request(&self, settings: Settings, choices: BTreeMap<String, Choice>) -> Result<(), String> {
        if self.running.get() {
            return Err("当前同步尚未结束。".to_owned());
        }
        let mut device = self.device.borrow().clone();
        if device.config.url.is_empty() {
            return Err("请先保存 WebDAV 地址。".to_owned());
        }
        if choices.keys().any(|path| !device.conflicts().iter().any(|conflict| &conflict.path == path)) {
            return Err("冲突列表已变化，请重新选择。".to_owned());
        }
        self.running.set(true);
        self.due.set(None);
        self.set_status("正在连接 WebDAV…");
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = device.sync(&settings, &choices);
            let sessions = sync_sessions(&device);
            let memories = sync_memories(&device);
            let _ = sender.send(Reply { sent: settings, device, result, sessions, memories });
        });
        Ok(())
    }

    pub fn poll(
        &self,
        current: impl FnOnce() -> Option<Settings>,
        apply: impl FnOnce(Settings) -> Result<Option<String>, String>,
    ) -> bool {
        if let Ok(reply) = self.receiver.try_recv() {
            self.running.set(false);
            let mut next_delay = POLL;
            let outcome = reply.result.and_then(|outcome| {
                let current = current().ok_or("无法读取本机设置。")?;
                if reply.sent != current {
                    next_delay = DEBOUNCE;
                }
                let merged = reapply_local(&reply.sent, &current, &outcome.settings)?;
                let warning = if merged != current { apply(merged)? } else { None };
                reply.device.save()?;
                let count = reply.device.conflicts().len();
                self.device.replace(reply.device);
                let warnings: Vec<String> = [outcome.warning, warning].into_iter().flatten().collect();
                Ok(compose_notes(count, None, &warnings, &reply.sessions, &reply.memories))
            });
            match outcome {
                Ok(status) => self.set_status(&status),
                Err(error) => {
                    let line = compose_notes(0, Some(&error), &[], &reply.sessions, &reply.memories);
                    self.set_status(&line);
                }
            }
            let next = Instant::now() + next_delay;
            self.due.set(self.device.borrow().config.enabled.then(|| {
                self.due.get().map_or(next, |queued| queued.min(next))
            }));
            return true;
        }
        if !self.running.get() && self.due.get().is_some_and(|due| due <= Instant::now()) {
            let result = current().ok_or_else(|| "无法读取本机设置。".to_owned())
                .and_then(|settings| self.request(settings, BTreeMap::new()));
            if let Err(error) = result {
                self.set_status(&error);
                self.due.set(Some(Instant::now() + POLL));
            }
            return true;
        }
        false
    }

    fn set_status(&self, text: &str) {
        self.status.replace(text.to_owned());
    }

    pub fn view(&self, configure: bool) -> Value {
        let device = self.device.borrow();
        let conflicts: Vec<_> = device.conflicts().iter().map(|conflict| json!({
            "path":conflict.path,
            "label":field_label(&conflict.path),
            "local":display_value(&conflict.path, conflict.local.as_ref()),
            "remote":display_value(&conflict.path, conflict.remote.as_ref()),
        })).collect();
        json!({
            "configure":configure,
            "url":device.config.url,
            "username":device.config.username,
            "enabled":device.config.enabled,
            "hasPassword":device.has_password(),
            "running":self.running.get(),
            "status":*self.status.borrow(),
            "conflicts":conflicts,
        })
    }
}


/// 设置那半边的结论。会话同步失败时不能说「同步完成」，否则一次同步里
/// 「同步完成」和「会话同步失败」会同时出现在状态栏里，读起来自相矛盾。
fn status_line(conflicts: usize, sessions_failed: bool) -> String {
    match (conflicts, sessions_failed) {
        (0, false) => "同步完成。".to_owned(),
        (0, true) => "设置已同步。".to_owned(),
        (count, false) => format!("已同步可合并的设置，仍有 {count} 项冲突。"),
        (count, true) => format!("设置已同步，仍有 {count} 项冲突。"),
    }
}

/// 把一次会话镜像的结果说成人话。
fn describe_sessions(result: &Result<Option<Report>, String>) -> Option<String> {
    match result {
        Ok(None) => None,
        Ok(Some(report)) => {
            if report.pushed == 0 && report.pulled == 0 && report.removed == 0 && report.conflicts.is_empty() {
                return Some("会话已是最新。".to_owned());
            }
            let mut parts = Vec::new();
            if report.pushed > 0 {
                parts.push(format!("上传 {}", report.pushed));
            }
            if report.pulled > 0 {
                parts.push(format!("下载 {}", report.pulled));
            }
            if report.removed > 0 {
                parts.push(format!("删除 {}", report.removed));
            }
            if !report.conflicts.is_empty() {
                parts.push(format!("分叉另存 {} 份", report.conflicts.len()));
            }
            Some(format!("会话{}。", parts.join("、")))
        }
        Err(error) => Some(format!("会话同步失败：{error}")),
    }
}

/// 会话镜像跟着设置同步一起跑：配了 WebDAV 就会话也走一遍。
fn sync_sessions(device: &Device) -> Result<Option<Report>, String> {
    let (url, username, password) = device.credentials()?;
    if url.trim().is_empty() {
        return Ok(None);
    }
    let root = crate::session::root(&Settings::path());
    let mut vault = Vault::open(&root).map_err(|error| error.to_string())?;
    let id = vault.device().to_owned();
    let mut dav = Dav::new(&url, &username, &password)?;
    crate::vault_sync::sync(&mut vault, &mut dav, &id, now_millis()).map(Some)
}

/// 长期记忆跟着设置同步一起跑：配了 WebDAV 就把本地记忆与远端对一遍。
fn sync_memories(device: &Device) -> Result<Option<crate::memory_sync::Report>, String> {
    let (url, username, password) = device.credentials()?;
    if url.trim().is_empty() {
        return Ok(None);
    }
    let root = crate::session::root(&Settings::path());
    let store = crate::memory::Store::open(&root).map_err(|error| error.to_string())?;
    let mut dav = Dav::new(&url, &username, &password)?;
    crate::memory_sync::sync(&store, &mut dav, now_millis()).map(Some)
}

/// 把一次记忆同步的结果说成人话。
fn describe_memories(result: &Result<Option<crate::memory_sync::Report>, String>) -> Option<String> {
    match result {
        Ok(None) => None,
        Ok(Some(report)) => {
            if report.pushed == 0 && report.pulled == 0 && report.conflicts.is_empty() {
                return Some("记忆已是最新。".to_owned());
            }
            let mut parts = Vec::new();
            if report.pushed > 0 {
                parts.push(format!("上传 {}", report.pushed));
            }
            if report.pulled > 0 {
                parts.push(format!("下载 {}", report.pulled));
            }
            if !report.conflicts.is_empty() {
                parts.push(format!("分叉另存 {} 份", report.conflicts.len()));
            }
            Some(format!("记忆{}。", parts.join("、")))
        }
        Err(error) => Some(format!("记忆同步失败：{error}")),
    }
}

/// 把一次同步的全部结论拼成状态栏文案：状态在前，设置警告次之，会话与记忆在后。
/// 设置那一路失败时以失败原因代替状态行，但会话与记忆的结果仍然保留。
/// 会话或记忆任一路失败，状态行就不再声称「同步完成」。
fn compose_notes(
    conflicts: usize,
    settings_error: Option<&str>,
    warnings: &[String],
    sessions: &Result<Option<Report>, String>,
    memories: &Result<Option<crate::memory_sync::Report>, String>,
) -> String {
    let mut notes: Vec<String> = Vec::new();
    match settings_error {
        Some(error) => notes.push(error.to_owned()),
        None => notes.push(status_line(conflicts, sessions.is_err() || memories.is_err())),
    }
    notes.extend(warnings.iter().cloned());
    notes.extend(describe_sessions(sessions));
    notes.extend(describe_memories(memories));
    notes.join(" ")
}

/// 没有额外设置警告时的组合入口（仅供测试）。
#[cfg(test)]
fn compose_status(
    conflicts: usize,
    settings_error: Option<&str>,
    sessions: &Result<Option<Report>, String>,
    memories: &Result<Option<crate::memory_sync::Report>, String>,
) -> String {
    compose_notes(conflicts, settings_error, &[], sessions, memories)
}

fn field_label(path: &str) -> String {
    let segments: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
        .collect();
    if segments.first().map(String::as_str) == Some("providers") {
        return match segments.as_slice() {
            [_] => "模型供应商".to_owned(),
            [_, _provider] => "供应商".to_owned(),
            [_, _provider, field] => match field.as_str() {
                "name" => "供应商名称".to_owned(),
                "endpoint" => "供应商 API 端点".to_owned(),
                "api_key" => "供应商 API Key".to_owned(),
                "created_at" => "供应商创建时间".to_owned(),
                "models" => "供应商的模型".to_owned(),
                _ => path.to_owned(),
            },
            [_, _provider, models, model] if models == "models" => {
                format!("模型「{model}」")
            }
            [_, _provider, models, _model, field] if models == "models" && field == "added_at" => {
                "模型添加时间".to_owned()
            }
            _ => path.to_owned(),
        };
    }
    match path {
        "/endpoint" => "模型端点".to_owned(),
        "/api_key" => "模型 API Key".to_owned(),
        "/tavily_api_key" => "Tavily API Key".to_owned(),
        "/model" => "模型".to_owned(),
        "/default_model" => "默认模型".to_owned(),
        "/reasoning" => "推理强度".to_owned(),
        "/quick_hotkey" => "快捷聊天热键".to_owned(),
        "/restore_minutes" => "恢复最近会话时长（分钟）".to_owned(),
        // 旧配置里的秒数在读取时已折算成分钟，同步对比时仍认这个键。
        "/restore_seconds" => "恢复最近会话时长（分钟）".to_owned(),
        "/launch_at_login" => "开机自启".to_owned(),
        "/quick_disable_thinking" => "快捷功能禁用思考".to_owned(),
        "/language" => "译文语言".to_owned(),
        "/source_language" => "源语言".to_owned(),
        path => path.to_owned(),
    }
}

fn display_value(path: &str, value: Option<&Value>) -> String {
    let Some(value) = value else { return "已删除".to_owned(); };
    let secret = matches!(path, "/api_key" | "/tavily_api_key")
        || path.ends_with("/api_key")
        || (path.starts_with("/provider_params") && value.is_string())
        || path.is_empty() || value.is_object() || value.is_array();
    if secret {
        if value.as_str() == Some("") { "未填写".to_owned() } else { "已设置（内容隐藏）".to_owned() }
    } else {
        value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string())
    }
}

/// 同步期间本机发生的编辑优先保留，其余字段可正常合并。
fn reapply_local(base: &Settings, current: &Settings, merged: &Settings) -> Result<Settings, String> {
    fn rebase(base: Option<&Value>, current: Option<&Value>, merged: Option<&Value>) -> Option<Value> {
        if base == current {
            return merged.cloned();
        }
        if let (Some(Value::Object(base)), Some(Value::Object(current)), Some(Value::Object(merged))) =
            (base, current, merged)
        {
            let keys: BTreeSet<_> = base.keys().chain(current.keys()).chain(merged.keys()).collect();
            let fields = keys.into_iter().filter_map(|key| {
                rebase(base.get(key), current.get(key), merged.get(key)).map(|value| (key.clone(), value))
            }).collect();
            return Some(Value::Object(fields));
        }
        current.cloned()
    }

    let encode = |settings: &Settings| serde_json::to_value(settings).map_err(|_| "无法合并本机设置。".to_owned());
    let values = [encode(base)?, encode(current)?, encode(merged)?];
    let settings = rebase(Some(&values[0]), Some(&values[1]), Some(&values[2])).ok_or("设置合并结果为空。")?;
    let mut result: Settings =
        serde_json::from_value(settings).map_err(|_| "无法读回合并后的设置。".to_owned())?;
    result.normalize();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_during_sync_survives_while_unrelated_remote_values_are_applied() {
        let original = Settings::default();
        let mut current = original.clone();
        current.providers[0].name = "本机改名".to_owned();
        current.providers[0].api_key = "local-key".to_owned();
        current.refresh_legacy_mirror();
        current.provider_params.insert("custom".to_owned(), 2.into());
        let mut remote = original.clone();
        remote.language = "English".to_owned();
        remote.provider_params.insert("other".to_owned(), 3.into());
        let result = reapply_local(&original, &current, &remote).unwrap();
        assert_eq!(result.providers[0].name, "本机改名");
        assert_eq!(result.api_key, "local-key");
        assert_eq!(result.model, result.resolve_model(None).unwrap().model);
        assert_eq!(result.language, "English");
        assert_eq!(result.provider_params["custom"], 2);
        assert_eq!(result.provider_params["other"], 3);
    }

    #[test]
    fn reapply_local_keeps_provider_edit_and_refreshes_mirrors() {
        let base = Settings::default();
        let mut current = base.clone();
        current.providers[0].name = "本机改名".to_owned();
        current.providers[0].endpoint = "https://local.example/v1".to_owned();
        current.providers[0].api_key = "local-key".to_owned();
        current.providers[0].models.push(crate::settings::ProviderModel {
            id: "m-local".to_owned(),
            added_at: 10,
            ..Default::default()
        });
        current.default_model = Some(crate::settings::ModelRef {
            provider_id: "default".to_owned(),
            model_id: "m-local".to_owned(),
        });
        // 同步期间镜像字段可能是旧的；reapply_local 返回前按有效默认模型重算。
        current.endpoint = "https://stale.invalid".to_owned();
        current.api_key = "stale-key".to_owned();
        current.model = "stale".to_owned();
        let mut merged = base.clone();
        merged.language = "English".to_owned();
        let result = reapply_local(&base, &current, &merged).unwrap();
        assert_eq!(result.providers[0].name, "本机改名");
        assert!(result.providers[0].models.iter().any(|model| model.id == "m-local"));
        assert_eq!(result.default_model, Some(crate::settings::ModelRef {
            provider_id: "default".to_owned(),
            model_id: "m-local".to_owned(),
        }));
        let resolved = result.resolve_model(None).unwrap();
        assert_eq!(result.endpoint, "https://local.example/v1");
        assert_eq!(result.api_key, "local-key");
        assert_eq!(result.model, "m-local");
        assert_eq!(result.endpoint, resolved.endpoint);
        assert_eq!(result.api_key, resolved.api_key);
        assert_eq!(result.language, "English");
    }

    #[test]
    fn a_failed_session_mirror_never_reads_as_plain_success() {
        assert_eq!(status_line(0, false), "同步完成。");
        assert_eq!(status_line(0, true), "设置已同步。");
        assert_eq!(status_line(2, false), "已同步可合并的设置，仍有 2 项冲突。");
        assert_eq!(status_line(2, true), "设置已同步，仍有 2 项冲突。");
        let line = format!("{} {}", status_line(0, true), describe_sessions(&Err("连不上 WebDAV 服务器。".to_owned())).unwrap());
        assert_eq!(line, "设置已同步。 会话同步失败：连不上 WebDAV 服务器。");
        assert!(!line.contains("同步完成"));
    }

    #[test]
    fn session_counts_read_as_one_sentence() {
        let report = Report { pushed: 2, pulled: 1, removed: 0, conflicts: vec!["c".to_owned()] };
        assert_eq!(
            describe_sessions(&Ok(Some(report))).unwrap(),
            "会话上传 2、下载 1、分叉另存 1 份。"
        );
        assert_eq!(
            describe_sessions(&Ok(Some(Report::default()))).unwrap(),
            "会话已是最新。"
        );
        assert!(describe_sessions(&Ok(None)).is_none());
        assert!(describe_sessions(&Err("连不上".to_owned())).unwrap().contains("会话同步失败"));
    }

    #[test]
    fn memory_counts_read_as_one_sentence() {
        let report = crate::memory_sync::Report { pushed: 2, pulled: 1, conflicts: vec!["m-1".to_owned()] };
        assert_eq!(describe_memories(&Ok(Some(report))).unwrap(), "记忆上传 2、下载 1、分叉另存 1 份。");
        assert_eq!(describe_memories(&Ok(Some(crate::memory_sync::Report::default()))).unwrap(), "记忆已是最新。");
        assert!(describe_memories(&Ok(None)).is_none());
        assert_eq!(describe_memories(&Err("连不上".to_owned())).unwrap(), "记忆同步失败：连不上");
    }

    #[test]
    fn a_failed_memory_mirror_never_reads_as_plain_success() {
        let sessions_none: Result<Option<Report>, String> = Ok(None);
        let sessions_fail: Result<Option<Report>, String> = Err("会话断了".to_owned());
        let memory_none: Result<Option<crate::memory_sync::Report>, String> = Ok(None);
        let memory_ok_latest: Result<Option<crate::memory_sync::Report>, String> =
            Ok(Some(crate::memory_sync::Report::default()));
        let memory_fail: Result<Option<crate::memory_sync::Report>, String> = Err("记忆断了".to_owned());
        assert_eq!(compose_status(0, None, &sessions_none, &memory_none), "同步完成。");
        assert_eq!(compose_status(0, None, &sessions_none, &memory_ok_latest), "同步完成。 记忆已是最新。");
        assert_eq!(compose_status(0, None, &sessions_fail, &memory_none), "设置已同步。 会话同步失败：会话断了");
        assert_eq!(compose_status(0, None, &sessions_none, &memory_fail), "设置已同步。 记忆同步失败：记忆断了");
        assert_eq!(
            compose_status(0, None, &sessions_fail, &memory_fail),
            "设置已同步。 会话同步失败：会话断了 记忆同步失败：记忆断了"
        );
        assert_eq!(compose_status(0, Some("连不上"), &sessions_none, &memory_none), "连不上");
        let mixed = compose_status(0, Some("连不上"), &sessions_fail, &memory_fail);
        assert!(mixed.starts_with("连不上"));
        assert!(mixed.contains("会话同步失败：会话断了") && mixed.contains("记忆同步失败：记忆断了"));
        assert_eq!(compose_status(2, None, &sessions_none, &memory_fail), "设置已同步，仍有 2 项冲突。 记忆同步失败：记忆断了");
        let healthy: Result<Option<Report>, String> =
            Ok(Some(Report { pushed: 1, pulled: 0, removed: 0, conflicts: vec![] }));
        assert_eq!(compose_status(0, None, &healthy, &memory_ok_latest), "同步完成。 会话上传 1。 记忆已是最新。");
        let warnings = vec!["本机设置在同步期间被修改，已保留本机版本。".to_owned()];
        assert_eq!(
            compose_notes(0, None, &warnings, &sessions_none, &memory_none),
            "同步完成。 本机设置在同步期间被修改，已保留本机版本。"
        );
    }

    #[test]
    fn a_device_without_webdav_has_nothing_to_mirror_for_memories() {
        let device = Device::default();
        assert!(sync_memories(&device).unwrap().is_none());
    }

    #[test]
    fn a_device_without_webdav_has_nothing_to_mirror() {
        let device = Device::default();
        assert!(sync_sessions(&device).unwrap().is_none());
    }

    #[test]
    fn conflict_values_for_credentials_are_never_rendered() {
        for path in ["/api_key", "/tavily_api_key", "/provider_params/token", ""] {
            assert!(!display_value(path, Some(&json!("synthetic-secret"))).contains("synthetic-secret"));
        }
        assert_eq!(display_value("/quick_hotkey", Some(&json!("Ctrl+F2"))), "Ctrl+F2");
    }

    #[test]
    fn provider_api_key_paths_are_masked_in_conflict_display() {
        assert_eq!(
            display_value("/providers/p-1/api_key", Some(&json!("sk-secret"))),
            "已设置（内容隐藏）"
        );
        assert_eq!(display_value("/providers/p-1/api_key", Some(&json!(""))), "未填写");
        assert_eq!(display_value("/providers/p-1/api_key", None), "已删除");
        assert_eq!(
            display_value("/providers/p-1/models/m", Some(&json!("m"))),
            "m"
        );
        assert_eq!(
            display_value("/providers/p-1/models/m/added_at", Some(&json!(1_700))),
            "1700"
        );
        assert_eq!(
            display_value("/providers/p-1/endpoint", Some(&json!("https://real.example/v1"))),
            "https://real.example/v1"
        );
    }

    #[test]
    fn field_label_decodes_pointer_and_names_provider_paths() {
        assert_eq!(field_label("/providers/p~1a/models/m~0x"), "模型「m~x」");
        assert_eq!(field_label("/providers/p-1/api_key"), "供应商 API Key");
        assert_eq!(field_label("/default_model"), "默认模型");
        assert_eq!(field_label("/providers"), "模型供应商");
        assert_eq!(field_label("/providers/p-1"), "供应商");
        assert_eq!(field_label("/providers/p-1/name"), "供应商名称");
        assert_eq!(field_label("/providers/p-1/endpoint"), "供应商 API 端点");
        assert_eq!(field_label("/providers/p-1/created_at"), "供应商创建时间");
        assert_eq!(field_label("/providers/p-1/models"), "供应商的模型");
        assert_eq!(field_label("/providers/p-1/models/m-1/added_at"), "模型添加时间");
        assert_eq!(field_label("/providers/p-1/unknown"), "/providers/p-1/unknown");
        assert_eq!(field_label("/endpoint"), "模型端点");
        assert_eq!(field_label("/model"), "模型");
    }
}
