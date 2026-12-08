//! 本地会话与生成状态的持久化。
//!
//! 职责边界：只负责「会话是什么样」和「怎么安全落盘」，不发起模型请求，
//! 也不碰界面。上层（划词窗、快捷聊天、完整窗口）都通过同一套接口读写，
//! 保证三个入口看到的是同一份会话。
//!
//! 落盘约定：
//! - 每个会话一个 JSON 文件，路径 `sessions/<id>.json`，文件本身即唯一状态源；
//! - 写入走「临时文件 + 原子替换」，中途崩溃不会留下半个会话；
//! - 每条会话带 `revision`，每次保存自增，方便后续据此判断跨窗口重复提交。

#![allow(dead_code)]

use crate::attachments::{self, Upload};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 会话文件的结构版本。字段只增不改，读旧文件时用 `#[serde(default)]` 兜底。
pub const SCHEMA: u32 = 1;

/// 入口类型，同时决定小窗恢复槽位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Entry {
    Translate,
    Search,
    Explain,
    Quick,
}

impl Entry {
    pub const ALL: [Entry; 4] = [
        Entry::Translate,
        Entry::Search,
        Entry::Explain,
        Entry::Quick,
    ];

    /// 槽位名，同时也是会话文件里的稳定标识。
    pub fn slot(self) -> &'static str {
        match self {
            Entry::Translate => "translate",
            Entry::Search => "search",
            Entry::Explain => "explain",
            Entry::Quick => "quick",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    User,
    Assistant,
    Tool,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationDirection {
    pub source: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReplyKind {
    Translation(TranslationDirection),
    FollowUp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub text: String,
    pub at: u64,
    /// 同一次生成的消息共享 `run_id`，便于按请求重放和去重。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_kind: Option<ReplyKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttachmentState {
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    /// 应用数据目录内的相对路径，避免把用户的绝对路径写进会话。
    pub path: String,
    pub state: AttachmentState,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub media_type: String,
    #[serde(default)]
    pub size: u64,
}

/// 生成阶段。成功、取消、失败、进程中断必须互相可区分。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunPhase {
    Idle,
    Streaming,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub phase: RunPhase,
    #[serde(default)]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub partial: String,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            phase: RunPhase::Idle,
            run_id: String::new(),
            reason: None,
            partial: String::new(),
        }
    }
}

impl Run {
    /// 仍在生成中。重启后读到的 `Streaming` 说明上次进程被中断。
    pub fn is_running(&self) -> bool {
        self.phase == RunPhase::Streaming
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default = "default_schema")]
    pub schema: u32,
    pub id: String,
    pub entry: Entry,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub run: Run,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub references: Vec<Reference>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

fn default_schema() -> u32 {
    SCHEMA
}

impl Session {
    /// 供列表和调试使用的一句话摘要，不参与存储。
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            entry: self.entry,
            title: self.title.clone(),
            updated_at: self.updated_at,
            revision: self.revision,
            messages: self.messages.len(),
            phase: self.run.phase,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub entry: Entry,
    pub title: String,
    pub updated_at: u64,
    pub revision: u64,
    pub messages: usize,
    pub phase: RunPhase,
}

/// 列目录的结果。坏文件不静默丢弃，单独计数交给调用方决定怎么提示。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub sessions: Vec<SessionSummary>,
    pub skipped: usize,
}

/// 小窗恢复槽位：记录了这个入口上次用的会话和关闭时刻。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub session_id: String,
    pub closed_at: u64,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    /// 会话 id 只能由小写十六进制数字和连字符组成，防止拼出越界路径。
    InvalidId(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(error) => write!(formatter, "会话存储读写失败：{error}"),
            Error::Json(error) => write!(formatter, "会话文件格式损坏：{error}"),
            Error::InvalidId(id) => write!(formatter, "会话标识不合法：{id}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// 毫秒时间戳。测试一律显式传时间，不依赖系统时钟。
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

pub struct Vault {
    root: PathBuf,
}

impl Vault {
    /// 打开（必要时创建）数据目录。目录结构：
    /// `sessions/` 放会话文件，`slots.json` 放四个入口的恢复槽位。
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("sessions"))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    fn slots_path(&self) -> PathBuf {
        self.root.join("slots.json")
    }

    fn session_path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-')
        {
            return Err(Error::InvalidId(id.to_owned()));
        }
        Ok(self.sessions_dir().join(format!("{id}.json")))
    }

    /// 新建一个空会话并立刻落盘，返回可直接编辑的结构。
    pub fn create(&mut self, entry: Entry, title: &str, at: u64) -> Result<Session> {
        let id = self.free_id(at)?;
        let session = Session {
            schema: SCHEMA,
            id,
            entry,
            title: title.to_owned(),
            revision: 1,
            created_at: at,
            updated_at: at,
            run: Run::default(),
            messages: Vec::new(),
            references: Vec::new(),
            attachments: Vec::new(),
        };
        self.write_session(&session)?;
        Ok(session)
    }

    /// 同一个毫秒内连续新建时靠递增后缀保证不撞车。
    fn free_id(&self, at: u64) -> Result<String> {
        for attempt in 0..=u32::from(u8::MAX) {
            let id = format!("{at:012x}-{attempt:02x}");
            if !self.session_path(&id)?.exists() {
                return Ok(id);
            }
        }
        Err(Error::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "同一毫秒内的会话标识已用尽",
        )))
    }

    pub fn load(&self, id: &str) -> Result<Option<Session>> {
        let path = self.session_path(id)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// 保存会话。`revision` 自增、`updated_at` 刷新，`created_at` 保持不变。
    pub fn save(&mut self, session: &mut Session, at: u64) -> Result<()> {
        session.schema = SCHEMA;
        session.revision += 1;
        session.updated_at = at;
        self.write_session(session)
    }

    fn write_session(&self, session: &Session) -> Result<()> {
        let path = self.session_path(&session.id)?;
        let bytes = serde_json::to_vec_pretty(session)?;
        write_atomic(&path, &bytes).map_err(Error::Io)
    }

    /// 按最近更新倒序列出所有会话。读不懂的文件计入 `skipped`，不影响其余结果。
    pub fn list(&self) -> Result<Listing> {
        let mut listing = Listing::default();
        let entries = match fs::read_dir(self.sessions_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(listing),
            Err(error) => return Err(Error::Io(error)),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path).and_then(|bytes| {
                serde_json::from_slice::<Session>(&bytes).map_err(io::Error::other)
            }) {
                Ok(session) => listing.sessions.push(session.summary()),
                Err(_) => listing.skipped += 1,
            }
        }
        listing.sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then(left.id.cmp(&right.id))
        });
        Ok(listing)
    }

    /// 追加一条消息，返回落盘后的会话。
    pub fn append(&mut self, id: &str, role: Role, text: &str, at: u64) -> Result<Session> {
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.messages.push(Message {
            role,
            text: text.to_owned(),
            at,
            run_id: Some(session.run.run_id.clone()).filter(|value| !value.is_empty()),
            reply_kind: None,
        });
        self.save(&mut session, at)?;
        Ok(session)
    }

    /// 开始一次生成。重复调用只更新 `run`，不会新建会话。
    pub fn begin_run(&mut self, id: &str, run_id: &str, at: u64) -> Result<Session> {
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        if !session.run.partial.is_empty() {
            session.messages.push(Message {
                role: Role::Notice,
                text: format!("上一轮未完成的回复\n{}", session.run.partial),
                at,
                run_id: Some(session.run.run_id.clone()),
                reply_kind: None,
            });
        }
        session.run = Run {
            phase: RunPhase::Streaming,
            run_id: run_id.to_owned(),
            reason: None,
            partial: String::new(),
        };
        self.save(&mut session, at)?;
        Ok(session)
    }

    pub fn checkpoint(&mut self, id: &str, run_id: &str, partial: &str) -> Result<()> {
        let Some(mut session) = self.load(id)? else { return Ok(()); };
        if session.run.is_running() && session.run.run_id == run_id && session.run.partial != partial {
            session.run.partial = partial.to_owned();
            let updated_at = session.updated_at;
            self.save(&mut session, updated_at)?;
        }
        Ok(())
    }

    pub fn add_references(&mut self, id: &str, run_id: &str, references: &[Reference]) -> Result<()> {
        let Some(mut session) = self.load(id)? else { return Ok(()); };
        if session.run.is_running() && session.run.run_id == run_id {
            session.references.retain(|source| source.run_id != run_id);
            session.references.extend_from_slice(references);
            let updated_at = session.updated_at;
            self.save(&mut session, updated_at)?;
        }
        Ok(())
    }

    /// 将已校验的文件保存到当前用户消息。只有附件文件都写完，会话才引用它们。
    pub fn attach_to_run(
        &mut self,
        id: &str,
        run_id: &str,
        uploads: &[Upload],
        at: u64,
    ) -> Result<Session> {
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        if uploads.is_empty() {
            return Ok(session);
        }
        attachments::validate_batch(uploads).map_err(attachment_error)?;
        let has_message = session.messages.last().is_some_and(|message| {
            message.role == Role::User && message.run_id.as_deref() == Some(run_id)
        });
        if !session.run.is_running() || session.run.run_id != run_id || !has_message {
            return Err(attachment_error("只能给当前正在发送的用户消息添加附件。"));
        }
        if session.attachments.iter().any(|attachment| attachment.run_id == run_id) {
            return Err(attachment_error("这条消息已经登记了附件。"));
        }

        let relative = self.attachment_directory(id, run_id)?;
        let directory = self.root.join(&relative);
        fs::create_dir_all(&directory)?;
        let directory = self.resolve_attachment_directory(&directory)?;
        let mut created = Vec::with_capacity(uploads.len());
        let result = (|| -> Result<()> {
            for (index, upload) in uploads.iter().enumerate() {
                let filename = format!("{index}.bin");
                let path = directory.join(&filename);
                let mut file = fs::File::create_new(&path)?;
                created.push(path);
                file.write_all(upload.bytes())?;
                file.sync_all()?;
                session.attachments.push(Attachment {
                    name: upload.name().to_owned(),
                    path: format!("{relative}/{filename}"),
                    state: AttachmentState::Ready,
                    run_id: run_id.to_owned(),
                    media_type: upload.media_type().to_owned(),
                    size: upload.bytes().len() as u64,
                });
            }
            self.save(&mut session, at)
        })();
        if let Err(error) = result {
            for path in created {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
        Ok(session)
    }

    /// 从会话原始的用户轮次读取附件。旧会话中没有轮次标识的附件仍可反序列化。
    pub fn load_run_attachments(&self, session: &Session, run_id: &str) -> Result<Vec<Upload>> {
        let records: Vec<_> = session
            .attachments
            .iter()
            .filter(|attachment| attachment.run_id == run_id && !run_id.is_empty())
            .collect();
        if records.is_empty() {
            return Ok(Vec::new());
        }
        if records.len() > attachments::MAX_COUNT {
            return Err(attachment_error("会话中的附件数量超出上限。"));
        }
        let relative = self.attachment_directory(&session.id, run_id)?;
        let directory = self.root.join(&relative);
        let mut total = 0;
        let mut uploads = Vec::with_capacity(records.len());
        for (index, record) in records.into_iter().enumerate() {
            let filename = format!("{index}.bin");
            if record.path != format!("{relative}/{filename}") || record.state != AttachmentState::Ready {
                return Err(attachment_error("会话中的附件位置或状态不合法。"));
            }
            let directory = self.resolve_attachment_directory(&directory)?;
            let expected = directory.join(filename);
            let path = expected.canonicalize().map_err(|_| {
                attachment_error(format!("本地附件 {} 已丢失或无法访问。", record.name))
            })?;
            if path != expected {
                return Err(attachment_error("附件文件位于会话附件目录之外。"));
            }
            let bytes = attachments::read_limited(&path, &record.name).map_err(attachment_error)?;
            total += bytes.len();
            if total > attachments::MAX_TOTAL_BYTES || bytes.len() as u64 != record.size {
                return Err(attachment_error(format!("附件 {} 的本地大小不符合记录。", record.name)));
            }
            let upload = Upload::from_bytes(&record.name, bytes).map_err(attachment_error)?;
            if upload.media_type() != record.media_type {
                return Err(attachment_error(format!("附件 {} 的本地类型不符合记录。", record.name)));
            }
            uploads.push(upload);
        }
        Ok(uploads)
    }

    fn attachment_directory(&self, id: &str, run_id: &str) -> Result<String> {
        self.session_path(id)?;
        if run_id.is_empty()
            || run_id.len() > 80
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(attachment_error("附件的消息标识不合法。"));
        }
        Ok(format!("attachments/{id}/run-{run_id}"))
    }

    fn resolve_attachment_directory(&self, directory: &Path) -> Result<PathBuf> {
        let relative = directory
            .strip_prefix(&self.root)
            .map_err(|_| attachment_error("附件目录位于本地数据目录之外。"))?;
        let expected = self.root.canonicalize()?.join(relative);
        let directory = directory.canonicalize()?;
        if directory != expected {
            return Err(attachment_error("附件目录位于本地数据目录之外。"));
        }
        Ok(directory)
    }

    /// 结束当前生成。只接受终态，避免把已结束的会话又标回生成中。
    pub fn finish_run(
        &mut self,
        id: &str,
        phase: RunPhase,
        reason: Option<&str>,
        at: u64,
    ) -> Result<Session> {
        debug_assert!(!matches!(phase, RunPhase::Streaming | RunPhase::Idle));
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.run.phase = phase;
        session.run.reason = reason.map(str::to_owned);
        if phase == RunPhase::Completed {
            session.run.partial.clear();
        }
        self.save(&mut session, at)?;
        Ok(session)
    }

    /// 小窗关闭时登记槽位，供 3 分钟内恢复。
    pub fn close_slot(&mut self, entry: Entry, session_id: &str, at: u64) -> Result<()> {
        // 先校验会话存在，避免槽位指向已删除的会话。
        self.session_path(session_id)?;
        let mut slots = self.read_slots()?;
        slots.insert(
            entry.slot().to_owned(),
            Slot {
                session_id: session_id.to_owned(),
                closed_at: at,
            },
        );
        self.write_slots(&slots)
    }

    pub fn slot(&self, entry: Entry) -> Result<Option<Slot>> {
        Ok(self.read_slots()?.remove(entry.slot()))
    }

    /// 判断某入口是否应续用上次会话；超出时间窗就返回 `None` 让调用方新建。
    pub fn resume(&self, entry: Entry, at: u64, window_millis: u64) -> Result<Option<Session>> {
        if window_millis == 0 {
            return Ok(None);
        }
        let Some(slot) = self.slot(entry)? else {
            return Ok(None);
        };
        if at.saturating_sub(slot.closed_at) >= window_millis {
            return Ok(None);
        }
        self.load(&slot.session_id)
    }

    fn read_slots(&self) -> Result<BTreeMap<String, Slot>> {
        match fs::read(self.slots_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(Error::Io(error)),
        }
    }

    fn write_slots(&self, slots: &BTreeMap<String, Slot>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(slots)?;
        write_atomic(&self.slots_path(), &bytes).map_err(Error::Io)
    }
}

fn attachment_error(message: impl Into<String>) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

/// 临时文件写完并同步后再原子替换目标，避免进程中途退出留下半个文件。
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.to_path_buf();
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("session")
        .to_owned();
    temporary.set_file_name(format!("{name}.tmp"));
    let mut file = fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct Scratch {
        path: PathBuf,
        vault: Vault,
    }

    impl Scratch {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ai-tool-vault-{}-{}-{}",
                std::process::id(),
                now_millis(),
                unique
            ));
            let vault = Vault::open(&path).expect("创建临时数据目录");
            Self { path, vault }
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
    fn creates_a_session_file_that_a_fresh_vault_can_read_back() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let created = vault
            .create(Entry::Translate, "翻译 · 选中的段落", 1_000)
            .expect("新建会话");

        let reopened = scratch.reopen();
        let loaded = reopened.load(&created.id).expect("读取").expect("存在");

        assert_eq!(loaded, created);
        assert_eq!(loaded.entry, Entry::Translate);
        assert_eq!(loaded.title, "翻译 · 选中的段落");
        assert_eq!(loaded.revision, 1);
        assert_eq!(loaded.created_at, 1_000);
        assert_eq!(loaded.run.phase, RunPhase::Idle);
        assert!(loaded.messages.is_empty());
    }

    #[test]
    fn attachments_survive_reload_and_belong_only_to_their_original_turn() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Quick, "附件", 1_000).unwrap();
        scratch.vault.begin_run(&session.id, "run-1", 1_100).unwrap();
        scratch.vault.append(&session.id, Role::User, "看看文件", 1_100).unwrap();
        let uploads = crate::attachments::parse_uploads(&serde_json::json!([
            {"name": "notes.txt", "data": "aGVsbG8="}
        ])).unwrap();
        scratch.vault.attach_to_run(&session.id, "run-1", &uploads, 1_100).unwrap();
        scratch.vault.finish_run(&session.id, RunPhase::Cancelled, None, 1_200).unwrap();
        scratch.vault.begin_run(&session.id, "run-2", 1_300).unwrap();
        let reopened = scratch.reopen();
        let stored = reopened.load(&session.id).unwrap().unwrap();
        assert_eq!(stored.attachments[0].run_id, "run-1");
        assert_eq!(stored.attachments[0].media_type, "text/plain");
        assert_eq!(stored.attachments[0].size, 5);
        assert_eq!(reopened.load_run_attachments(&stored, "run-1").unwrap()[0].bytes(), b"hello");
        assert!(reopened.load_run_attachments(&stored, "run-2").unwrap().is_empty());
        fs::remove_file(reopened.root().join(&stored.attachments[0].path)).unwrap();
        let error = reopened.load_run_attachments(&stored, "run-1").unwrap_err();
        assert!(error.to_string().contains("已丢失"));
    }

    #[test]
    fn rejects_attachment_paths_outside_the_run_directory() {
        let mut scratch = Scratch::new();
        let mut session = scratch.vault.create(Entry::Quick, "文件", 1_000).unwrap();
        session.attachments.push(Attachment {
            name: "test.txt".to_owned(),
            path: "../outside".to_owned(),
            state: AttachmentState::Ready,
            run_id: "run-1".to_owned(),
            media_type: "text/plain".to_owned(),
            size: 5,
        });
        assert!(scratch.vault.load_run_attachments(&session, "run-1").is_err());
    }

    #[test]
    fn saving_advances_the_revision_and_keeps_the_creation_time() {
        let _scratch = Scratch::new();
        let mut vault = Vault::open(&_scratch.path).expect("打开");
        let mut session = vault.create(Entry::Search, "搜索", 100).expect("新建");

        vault.save(&mut session, 200).expect("保存一次");
        vault.save(&mut session, 300).expect("保存两次");

        assert_eq!(session.revision, 3);
        assert_eq!(session.created_at, 100);
        assert_eq!(session.updated_at, 300);
    }

    #[test]
    fn appended_messages_land_on_disk_in_order() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let session = vault.create(Entry::Quick, "快捷聊天", 10).expect("新建");

        vault
            .append(&session.id, Role::User, "解释一下这个报错", 20)
            .expect("追加提问");
        vault
            .append(&session.id, Role::Assistant, "这是原因……", 30)
            .expect("追加回复");

        let loaded = scratch
            .reopen()
            .load(&session.id)
            .expect("读取")
            .expect("存在");
        let roles: Vec<Role> = loaded.messages.iter().map(|message| message.role).collect();
        let texts: Vec<&str> = loaded
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(roles, vec![Role::User, Role::Assistant]);
        assert_eq!(texts, vec!["解释一下这个报错", "这是原因……"]);
        assert_eq!(loaded.messages[1].at, 30);
    }

    #[test]
    fn listing_orders_by_recent_update_and_counts_broken_files() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let older = vault
            .create(Entry::Translate, "旧会话", 1_000)
            .expect("新建");
        let newer = vault.create(Entry::Explain, "新会话", 2_000).expect("新建");
        fs::write(
            vault.sessions_dir().join("deadbeef-00.json"),
            "{ 坏掉的 json",
        )
        .expect("写入坏文件");

        let listing = vault.list().expect("列目录");

        assert_eq!(listing.skipped, 1);
        let ids: Vec<&str> = listing
            .sessions
            .iter()
            .map(|summary| summary.id.as_str())
            .collect();
        assert_eq!(ids, vec![newer.id.as_str(), older.id.as_str()]);
    }

    #[test]
    fn write_leaves_no_temporary_file_behind() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let mut session = vault.create(Entry::Search, "搜索", 5).expect("新建");
        vault.save(&mut session, 6).expect("保存");

        let leftovers: Vec<String> = fs::read_dir(vault.sessions_dir())
            .expect("读目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();

        assert!(leftovers.is_empty(), "不应残留临时文件：{leftovers:?}");
    }

    #[test]
    fn run_state_is_persisted_and_marks_interrupted_generations() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let session = vault.create(Entry::Quick, "快捷聊天", 1).expect("新建");

        vault.begin_run(&session.id, "run-1", 2).expect("开始生成");
        let streaming = scratch
            .reopen()
            .load(&session.id)
            .expect("读取")
            .expect("存在");
        assert_eq!(streaming.run.phase, RunPhase::Streaming);
        assert_eq!(streaming.run.run_id, "run-1");
        assert!(streaming.run.is_running());

        vault
            .finish_run(&session.id, RunPhase::Failed, Some("网络中断"), 3)
            .expect("标记失败");
        let failed = scratch
            .reopen()
            .load(&session.id)
            .expect("读取")
            .expect("存在");
        assert_eq!(failed.run.phase, RunPhase::Failed);
        assert_eq!(failed.run.reason.as_deref(), Some("网络中断"));
        assert!(!failed.run.is_running());
        assert_eq!(failed.created_at, 1);
    }

    #[test]
    fn restoring_a_closed_quick_chat_respects_the_three_minute_window() {
        let _scratch = Scratch::new();
        let mut vault = Vault::open(&_scratch.path).expect("打开");
        let session = vault.create(Entry::Quick, "快捷聊天", 1_000).expect("新建");
        vault
            .close_slot(Entry::Quick, &session.id, 10_000)
            .expect("关闭登记");

        let just_inside = vault.resume(Entry::Quick, 10_000 + 179_000, 180_000).expect("恢复");
        let exactly_at_the_edge = vault.resume(Entry::Quick, 10_000 + 180_000, 180_000).expect("恢复");
        assert!(vault.resume(Entry::Quick, 10_000, 0).unwrap().is_none());
        assert!(vault.resume(Entry::Quick, 11_000, 1_000).unwrap().is_none());
        assert!(vault.resume(Entry::Quick, 10_999, 1_000).unwrap().is_some());
        let other_entry = vault.resume(Entry::Translate, 10_100, 180_000).expect("恢复");

        assert_eq!(just_inside.map(|session| session.id), Some(session.id));
        assert!(exactly_at_the_edge.is_none(), "满 180 秒应视为过期");
        assert!(other_entry.is_none(), "每个入口的槽位互相独立");
    }

    #[test]
    fn slots_survive_a_restart_and_only_hold_one_session_per_entry() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let first = vault.create(Entry::Translate, "第一段", 1).expect("新建");
        let second = vault.create(Entry::Translate, "第二段", 2).expect("新建");

        vault
            .close_slot(Entry::Translate, &first.id, 10)
            .expect("第一次登记");
        vault
            .close_slot(Entry::Translate, &second.id, 20)
            .expect("第二次登记");

        let slot = scratch
            .reopen()
            .slot(Entry::Translate)
            .expect("读取")
            .expect("有槽位");
        assert_eq!(slot.session_id, second.id);
        assert_eq!(slot.closed_at, 20);
    }

    #[test]
    fn rejects_ids_that_could_escape_the_sessions_directory() {
        let _scratch = Scratch::new();
        let vault = Vault::open(&_scratch.path).expect("打开");

        for id in ["../secrets", "a/b", "", r"c:\windows"] {
            let error = vault.load(id).expect_err("必须拒绝非十六进制标识");
            assert!(matches!(error, Error::InvalidId(_)), "{id} 未被拒绝");
        }
    }

    #[test]
    fn sessions_created_in_the_same_millisecond_get_distinct_ids() {
        let _scratch = Scratch::new();
        let mut vault = Vault::open(&_scratch.path).expect("打开");
        let first = vault.create(Entry::Search, "一", 7_000).expect("新建");
        let second = vault.create(Entry::Search, "二", 7_000).expect("新建");

        assert_ne!(first.id, second.id);
        assert!(vault.load(&first.id).expect("读取").is_some());
        assert!(vault.load(&second.id).expect("读取").is_some());
    }
}
