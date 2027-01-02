//! 本地会话与生成状态的持久化。
//!
//! 职责边界：只负责「会话是什么样」和「怎么安全落盘」，不发起模型请求，
//! 也不碰界面。上层（划词窗、快捷聊天、完整窗口）都通过同一套接口读写，
//! 保证三个入口看到的是同一份会话。
//!
//! 落盘约定（schema 2，见 `docs/会话存储与同步设计.md`）：
//! - 一个会话一个目录 `sessions/<id>/`，头部在 `meta.json`；
//! - 消息按段存放 `chunks/<device>-<首条时间戳>-<序号>.jsonl`，每行一条消息；
//! - 段一旦封段就不再改写，新消息只进新段（改写整段只发生在换目标语言重译）；
//! - 流式半成品写 `pending.json`，不进消息段，也不参与同步；
//! - 文件名带设备前缀，跨设备追加不会写同一个文件；
//! - 写入走「临时文件 + 原子替换」，中途崩溃不会留下半个文件；
//! - 旧版扁平文件 `sessions/<id>.json` 在打开数据目录时自动迁移。

use crate::attachments::{self, Upload};
use crate::settings::ModelRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 会话文件的结构版本。字段只增不改，读旧文件时用 `#[serde(default)]` 兜底。
pub const SCHEMA: u32 = 7;

/// 模型发起工具调用时如何决定放行。存在会话里，随对话一起保存与同步。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolPermission {
    /// 每次调用都停下来，等用户点允许或拒绝。
    Ask,
    /// 每次调用前让模型判断是否允许（默认）。
    Auto,
    /// 全部直接执行。
    Full,
}

impl ToolPermission {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Full => "full",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

impl Default for ToolPermission {
    fn default() -> Self { Self::Auto }
}

/// 单段最多容纳的消息条数（约 8 轮问答）。超过就封段开新文件。
const CHUNK_MESSAGES: usize = 16;

/// 单段字节上限。与条数上限先到先封，保证单次解析不卡界面。
const CHUNK_BYTES: u64 = 32 * 1024;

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

/// 一轮对话的任务类型。与入口分开保存：窗口只决定恢复槽，任务类型跟着每一轮。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnMode {
    #[default]
    Chat,
    Translate,
    Search,
    Explain,
}

impl TurnMode {
    /// 这一轮是不是划词带来的专门任务（翻译、检索摘要、解释）。
    pub fn is_special(self) -> bool {
        !matches!(self, TurnMode::Chat)
    }
}

/// 一轮对话的元数据。`run_id` 与消息上的 `run_id` 对齐。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub mode: TurnMode,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_run_id: Option<String>,
    /// 用户在输入框里实际打出的原话（自然语言路由的回合才有）；划词等显式入口没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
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

/// 工作链里一项工具调用的状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkState {
    #[default]
    Running,
    Done,
    Failed,
}

/// 工作链的一项：一段思考、一句过程说明，或一次工具调用。按发生顺序保存。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkItem {
    Thinking {
        #[serde(default)]
        text: String,
    },
    Tool {
        #[serde(default)]
        name: String,
        #[serde(default)]
        state: WorkState,
    },
    /// 模型在一轮中说的话（正文片段），和思考、工具行共用同一套顺序；
    /// `Message.text` 仍保存完整正文。
    Text {
        #[serde(default)]
        text: String,
    },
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    /// 这一轮的思考与工具调用顺序。旧数据没有，按推理文本回落展示。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<WorkItem>,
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<WorkItem>,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            phase: RunPhase::Idle,
            run_id: String::new(),
            reason: None,
            partial: String::new(),
            reasoning: String::new(),
            work: Vec::new(),
        }
    }
}

impl Run {
    /// 仍在生成中。重启后读到的 `Streaming` 说明上次进程被中断。
    pub fn is_running(&self) -> bool {
        self.phase == RunPhase::Streaming
    }
}

/// 一轮对话摘要完成后的记录，只用于界面展示。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionRecord {
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub before_tokens: u32,
    #[serde(default)]
    pub after_tokens: u32,
    #[serde(default)]
    pub covered_messages: usize,
    #[serde(default)]
    pub batch_user_turns: usize,
    #[serde(default)]
    pub summary_calls: usize,
}

/// 估算校准因子（千分比），按模型 id 记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCalibration {
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_factor_milli")]
    pub factor_milli: u32,
}

fn default_factor_milli() -> u32 { 1100 }

/// 会话级的上下文压缩状态：摘要、覆盖到的可见消息数、锚点、上次压缩记录与校准。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default)]
    pub covered_messages: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<CompactionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<TokenCalibration>,
}

impl Default for ContextState {
    fn default() -> Self {
        Self { summary: String::new(), covered_messages: 0, anchor: String::new(), last: None, calibration: None }
    }
}

impl ContextState {
    pub fn is_empty(&self) -> bool {
        self.summary.is_empty()
            && self.covered_messages == 0
            && self.anchor.is_empty()
            && self.last.is_none()
            && self.calibration.is_none()
    }
}

/// 内存中的完整会话。浏览历史时不要用它——那条路径按段读，见 `load`。
///
/// `written` 记录「已经落到消息段里的条数」，`save` 只追加它之后的新消息。
/// 就地改写（例如换目标语言重译）不走 `save`，走 `rewrite`。
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// 当前会话的思考开关。`None` 表示旧会话没记录过，按窗口默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    /// 当前会话的工具审批方式。`None` 表示旧会话没记录过，按自动审批。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_permission: Option<ToolPermission>,
    /// 这个会话固定使用的模型；`None` 表示跟随设置里的默认模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<Turn>,
    /// 上下文压缩状态；旧会话没有这个字段。
    #[serde(default, skip_serializing_if = "ContextState::is_empty")]
    pub context: ContextState,
    /// 已落盘的条数。不写进文件，读回时等于消息总数。
    #[serde(skip)]
    pub written: usize,
}

impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        self.schema == other.schema
            && self.id == other.id
            && self.entry == other.entry
            && self.title == other.title
            && self.revision == other.revision
            && self.created_at == other.created_at
            && self.updated_at == other.updated_at
            && self.run == other.run
            && self.messages == other.messages
            && self.references == other.references
            && self.attachments == other.attachments
            && self.thinking == other.thinking
            && self.tool_permission == other.tool_permission
            && self.model == other.model
            && self.turns == other.turns
            && self.context == other.context
    }
}

impl Eq for Session {}

fn default_schema() -> u32 {
    SCHEMA
}

/// `meta.json` 的内容：会话的一切，除了消息正文。
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Meta {
    #[serde(default = "default_schema")]
    schema: u32,
    id: String,
    entry: Entry,
    #[serde(default)]
    title: String,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    run: Run,
    /// 消息总条数，供列表显示与判断「还有没有更早的」。
    #[serde(default)]
    messages: usize,
    /// 消息段字节数合计，供同步与诊断。
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    chunks: Vec<String>,
    #[serde(default)]
    references: Vec<Reference>,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_permission: Option<ToolPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    turns: Vec<Turn>,
    #[serde(default, skip_serializing_if = "ContextState::is_empty")]
    context: ContextState,
}

impl Meta {
    fn of(session: &Session, bytes: u64, chunks: Vec<String>) -> Self {
        let mut run = session.run.clone();
        if run.is_running() {
            run.reasoning.clear();
            run.work.clear();
        }
        Self {
            schema: SCHEMA,
            id: session.id.clone(),
            entry: session.entry,
            title: session.title.clone(),
            revision: session.revision,
            created_at: session.created_at,
            updated_at: session.updated_at,
            run,
            messages: session.messages.len(),
            bytes,
            chunks,
            references: session.references.clone(),
            attachments: session.attachments.clone(),
            thinking: session.thinking,
            tool_permission: session.tool_permission,
            model: session.model.clone(),
            turns: session.turns.clone(),
            context: session.context.clone(),
        }
    }

    /// 拼回一个空壳会话：只有头部，消息留给调用方按段补。
    fn shell(&self) -> Session {
        Session {
            schema: self.schema,
            id: self.id.clone(),
            entry: self.entry,
            title: self.title.clone(),
            revision: self.revision,
            created_at: self.created_at,
            updated_at: self.updated_at,
            run: self.run.clone(),
            messages: Vec::new(),
            references: self.references.clone(),
            attachments: self.attachments.clone(),
            thinking: self.thinking,
            tool_permission: self.tool_permission,
            model: self.model.clone(),
            turns: self.turns.clone(),
            context: self.context.clone(),
            written: 0,
        }
    }

    fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            entry: self.entry,
            title: self.title.clone(),
            updated_at: self.updated_at,
            revision: self.revision,
            messages: self.messages,
            phase: self.run.phase,
        }
    }
}

/// 流式半成品。与消息段分开存，段才能保持只读。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Pending {
    #[serde(default)]
    run_id: String,
    #[serde(default)]
    partial: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    work: Vec<WorkItem>,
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

    pub fn turn(&self, run_id: &str) -> Option<&Turn> {
        self.turns.iter().find(|turn| turn.run_id == run_id)
    }

    /// 这一轮该用哪种卡片。读不到元数据的旧会话按旧数据推断：
    /// 译文回复是翻译；首轮问答沿用入口；其余都算聊天。
    pub fn mode_for(&self, run_id: &str) -> TurnMode {
        if let Some(turn) = self.turn(run_id) {
            return turn.mode;
        }
        if self.messages.iter().any(|message| {
            message.role == Role::Assistant
                && message.run_id.as_deref() == Some(run_id)
                && matches!(message.reply_kind, Some(ReplyKind::Translation(_)))
        }) {
            return TurnMode::Translate;
        }
        let entry_mode = match self.entry {
            Entry::Translate => Some(TurnMode::Translate),
            Entry::Search => Some(TurnMode::Search),
            Entry::Explain => Some(TurnMode::Explain),
            Entry::Quick => None,
        };
        if let (Some(mode), Some(first)) = (
            entry_mode,
            self.messages.iter().find(|message| message.role == Role::User),
        ) {
            if first.run_id.as_deref() == Some(run_id) {
                return mode;
            }
        }
        TurnMode::Chat
    }

    /// 历史回合的推理是否展示。没记录这一轮的旧数据沿用窗口的老规矩。
    pub fn reasoning_visible(&self, run_id: &str, legacy_default: bool) -> bool {
        self.turn(run_id).map_or(legacy_default, |turn| turn.thinking)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// 一页会话摘要。`has_more` 由总条数算出来，调用方不用再猜。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionPage {
    pub sessions: Vec<SessionSummary>,
    pub has_more: bool,
    pub skipped: usize,
}

/// 打开会话时读到的一段：`messages` 只是窗口，`before` 是继续往前读的游标。
/// 这里给出的 `session` 只用于渲染（`messages` 为空、`written` 归零），不要写回。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcript {
    pub session: Session,
    pub messages: Vec<Message>,
    pub before: Option<String>,
}

/// 一份会话由哪些文件组成：同步只按清单搬运文件，不解析消息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionManifest {
    pub id: String,
    pub revision: u64,
    pub updated_at: u64,
    pub chunks: Vec<String>,
    pub attachments: Vec<String>,
    /// `meta.json` 登记的消息段与字节总量是否都在本地。同步不能把空壳当成完整会话。
    pub complete: bool,
}

#[cfg(test)]
impl Transcript {
    pub fn has_more(&self) -> bool {
        self.before.is_some()
    }
}

/// `index.json` 的内容：把每个 `meta.json` 的列表字段汇总到一个小文件。
/// 它是派生缓存，不参与同步，坏了就重建。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct IndexDoc {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    entries: Vec<SessionSummary>,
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
    /// 本机设备前缀。跨设备追加靠它区分消息段。
    device: String,
    /// 本次打开后读过的文件数与字节数，供懒加载验收断言。
    reads: std::cell::Cell<(usize, u64)>,
}

// The UI and sync worker open separate handles on the same vault. Serialize disk
// writes so a download or an active response cannot recreate a deleted session.
static VAULT_WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_writes() -> std::sync::MutexGuard<'static, ()> {
    VAULT_WRITES.lock().unwrap_or_else(|error| error.into_inner())
}

impl Vault {
    /// 打开（必要时创建）数据目录。目录结构：
    /// `sessions/<id>/` 放会话目录，`slots.json` 放四个入口的恢复槽位，
    /// `tombstones/` 放删除墓碑，`device.json` 记本机设备前缀。
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let _write = lock_writes();
        let root = root.into();
        fs::create_dir_all(root.join("sessions"))?;
        let device = read_device(&root)?;
        let vault = Self {
            root,
            device,
            reads: std::cell::Cell::new((0, 0)),
        };
        // 迁移是尽力而为：失败留到下次打开再试，不影响已迁移的会话。
        vault.migrate_flat_sessions();
        Ok(vault)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 本机设备前缀，写进消息段文件名。
    pub fn device(&self) -> &str {
        &self.device
    }

    /// 自本次打开以来从磁盘读了多少文件、多少字节。
    /// 懒加载的验收靠它：打开一个长会话不该读完所有段。
    #[cfg(test)]
    pub fn read_stats(&self) -> (usize, u64) {
        self.reads.get()
    }

    fn note_read(&self, bytes: usize) {
        let (files, total) = self.reads.get();
        self.reads.set((files + 1, total + bytes as u64));
    }

    fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    fn slots_path(&self) -> PathBuf {
        self.root.join("slots.json")
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    fn tombstones_dir(&self) -> PathBuf {
        self.root.join("tombstones")
    }

    fn tombstone_path(&self, id: &str) -> Result<PathBuf> {
        self.session_dir(id)?;
        Ok(self.tombstones_dir().join(format!("{id}.json")))
    }

    pub fn is_deleted(&self, id: &str) -> bool {
        self.tombstone_path(id).is_ok_and(|path| path.is_file())
    }

    pub fn has_session_files(&self, id: &str) -> Result<bool> {
        let flat = self.flat_path(id)?;
        Ok(self.session_dir(id)?.exists() || flat.exists() || flat.with_extension("json.migrated").exists())
    }

    fn require_live(&self, id: &str) -> Result<()> {
        if self.tombstone_path(id)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "会话已删除").into());
        }
        Ok(())
    }

    fn session_dir(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-')
        {
            return Err(Error::InvalidId(id.to_owned()));
        }
        Ok(self.sessions_dir().join(id))
    }

    fn meta_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.session_dir(id)?.join("meta.json"))
    }

    fn chunks_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.session_dir(id)?.join("chunks"))
    }

    fn pending_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.session_dir(id)?.join("pending.json"))
    }

    /// 旧版扁平文件的位置，仅用于迁移与兜底读取。
    fn flat_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.sessions_dir().join(format!("{id}.json")))
    }

    /// 新建一个空会话并立刻落盘，返回可直接编辑的结构。测试用便捷入口。
    #[cfg(test)]
    pub fn create(&mut self, entry: Entry, title: &str, at: u64) -> Result<Session> {
        self.create_with_state(entry, title, at, None, None, None)
    }

    /// 新建会话并可带上默认思考开关与工具审批方式。
    pub fn create_with_state(
        &mut self,
        entry: Entry,
        title: &str,
        at: u64,
        thinking: Option<bool>,
        tool_permission: Option<ToolPermission>,
        model: Option<&ModelRef>,
    ) -> Result<Session> {
        let _write = lock_writes();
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
            thinking,
            tool_permission,
            model: model.cloned(),
            turns: Vec::new(),
            context: ContextState::default(),
            written: 0,
        };
        fs::create_dir_all(self.chunks_dir(&session.id)?)?;
        self.write_meta(&session)?;
        Ok(session)
    }

    /// 同一个毫秒内连续新建时靠递增后缀保证不撞车。
    fn free_id(&self, at: u64) -> Result<String> {
        for attempt in 0..=u32::from(u8::MAX) {
            let id = format!("{at:012x}-{attempt:02x}");
            if !self.session_dir(&id)?.exists() && !self.flat_path(&id)?.exists() && !self.is_deleted(&id) {
                return Ok(id);
            }
        }
        Err(Error::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "同一毫秒内的会话标识已用尽",
        )))
    }

    /// 读一个会话的头部。找不到返回 `None`。
    pub fn meta(&self, id: &str) -> Result<Option<SessionSummary>> {
        let path = self.meta_path(id)?;
        if self.is_deleted(id) {
            return Ok(None);
        }
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice::<Meta>(&bytes)?.summary())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// 读回完整会话。会读全部消息段，只用于「继续这一轮对话」，
    /// 浏览历史请走按段读取，不要把整段历史拉进内存。
    pub fn load(&self, id: &str) -> Result<Option<Session>> {
        let Some(meta) = self.read_meta(id)? else {
            return self.load_flat(id);
        };
        let mut session = meta.shell();
        for name in self.chunk_names(id)? {
            session.messages.extend(self.read_chunk(id, &name)?);
        }
        let pending = self.read_pending(id)?;
        if session.run.is_running() && pending.run_id == session.run.run_id {
            session.run.partial = pending.partial;
            session.run.reasoning = pending.reasoning;
            session.run.work = pending.work;
        }
        session.written = session.messages.len();
        Ok(Some(session))
    }

    /// 旧版扁平文件的兜底读取：迁移失败或用户直接放回旧文件时仍能打开。
    fn load_flat(&self, id: &str) -> Result<Option<Session>> {
        let path = self.flat_path(id)?;
        if self.is_deleted(id) {
            return Ok(None);
        }
        match fs::read(&path) {
            Ok(bytes) => {
                let mut session: Session = serde_json::from_slice(&bytes)?;
                session.written = session.messages.len();
                Ok(Some(session))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// 会话的同步清单；会话不存在时是 `None`。
    pub fn manifest(&self, id: &str) -> Result<Option<SessionManifest>> {
        let Some(meta) = self.read_meta(id)? else {
            return Ok(None);
        };
        let chunks = self.chunk_names(id)?;
        let complete = self.chunks_match_meta(id, &meta, &chunks);
        Ok(Some(SessionManifest {
            id: id.to_owned(),
            revision: meta.revision,
            updated_at: meta.updated_at,
            chunks,
            attachments: self.attachment_files(id)?,
            complete,
        }))
    }

    fn chunks_match_meta(&self, id: &str, meta: &Meta, chunks: &[String]) -> bool {
        if chunks != meta.chunks {
            return false;
        }
        let Ok(directory) = self.chunks_dir(id) else {
            return false;
        };
        let mut bytes = 0u64;
        for name in chunks {
            let Ok(info) = fs::metadata(directory.join(name)) else {
                return false;
            };
            let Some(total) = bytes.checked_add(info.len()) else {
                return false;
            };
            bytes = total;
        }
        bytes == meta.bytes
    }

    /// 本机所有会话的清单，按 id 升序。
    pub fn manifests(&self) -> Result<Vec<SessionManifest>> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(self.sessions_dir()) else {
            return Ok(out);
        };
        let mut ids: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if self.session_dir(&name).is_ok() {
                ids.push(name);
            }
        }
        ids.sort();
        for id in ids {
            if let Some(manifest) = self.manifest(&id)? {
                out.push(manifest);
            }
        }
        Ok(out)
    }

    /// 会话目录下所有附件文件的相对路径（`/` 分隔）。
    pub fn attachment_files(&self, id: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let directory = self.session_dir(id)?.join("attachments");
        let mut files = Vec::new();
        collect_files(&directory, &mut String::new(), &mut files)?;
        for name in files {
            out.push(format!("sessions/{id}/attachments/{name}"));
        }
        Ok(out)
    }

    /// 用远端清单修复本地现场：把不在清单里的消息段改名成 `.orphan` 留档。
    /// 这些文件会让会话头与磁盘内容不一致；改名后不再参与校验和读取。
    pub fn retire_unlisted_chunks(&self, id: &str, keep: &[String]) -> Result<usize> {
        let _write = lock_writes();
        let directory = self.chunks_dir(id)?;
        let mut retired = 0;
        for name in self.chunk_names(id)? {
            if keep.iter().any(|expected| expected == &name) {
                continue;
            }
            let source = directory.join(&name);
            let mut target = directory.join(format!("{name}.orphan"));
            if target.exists() {
                target = directory.join(format!("{name}.orphan-{}", now_millis()));
            }
            fs::rename(&source, &target)?;
            retired += 1;
        }
        Ok(retired)
    }

    /// 按相对路径读取数据目录里的一个文件；路径越界返回 `InvalidId`。
    pub fn read_relative(&self, relative: &str) -> Result<Option<Vec<u8>>> {
        let path = self.resolve_relative(relative)?;
        if self.deleted_session_path(relative) {
            return Ok(None);
        }
        match fs::read(&path) {
            Ok(bytes) => {
                self.note_read(bytes.len());
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// 按相对路径原子写入数据目录里的一个文件。
    pub fn write_relative(&self, relative: &str, bytes: &[u8]) -> Result<()> {
        let _write = lock_writes();
        let path = self.resolve_relative(relative)?;
        if self.deleted_session_path(relative) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&path, bytes).map_err(Error::Io)
    }

    fn deleted_session_path(&self, relative: &str) -> bool {
        relative.strip_prefix("sessions/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(id, _)| self.is_deleted(id))
    }

    fn resolve_relative(&self, relative: &str) -> Result<PathBuf> {
        if relative.is_empty() || relative.contains('\\') || relative.starts_with('/') {
            return Err(Error::InvalidId(relative.to_owned()));
        }
        let mut path = self.root.clone();
        for part in relative.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains(':') {
                return Err(Error::InvalidId(relative.to_owned()));
            }
            path.push(part);
        }
        Ok(path)
    }

    /// 只读会话尾部：会话头 + 最后若干条消息，不碰更早的段。
    pub fn tail(&self, id: &str, count: usize) -> Result<Option<Transcript>> {
        let Some(meta) = self.read_meta(id)? else {
            let Some(session) = self.load_flat(id)? else {
                return Ok(None);
            };
            let before = None;
            let messages = session.messages.clone();
            return Ok(Some(Transcript { session, messages, before }));
        };
        let names = self.chunk_names(id)?;
        let end = names.len();
        Ok(Some(self.window(meta.shell(), &names, end, count)?))
    }

    /// 从 `before` 指向的那一段往前再读一批；`before` 来自上一次返回。
    pub fn older(&self, id: &str, before: &str, count: usize) -> Result<Option<Transcript>> {
        let Some(meta) = self.read_meta(id)? else {
            return Ok(None);
        };
        let names = self.chunk_names(id)?;
        let Some(end) = names.iter().position(|name| name == before) else {
            return Ok(Some(Transcript { session: meta.shell(), messages: Vec::new(), before: None }));
        };
        Ok(Some(self.window(meta.shell(), &names, end, count)?))
    }

    /// 从第 `end` 段往前凑够 `count` 条（至少凑到一个提问开头），不读更早的段。
    fn window(&self, mut session: Session, names: &[String], end: usize, count: usize) -> Result<Transcript> {
        let want = count.max(1);
        let mut index = end.min(names.len());
        let mut messages: Vec<Message> = Vec::new();
        let mut before = None;
        while index > 0 {
            index -= 1;
            let mut merged = self.read_chunk(&session.id, &names[index])?;
            merged.append(&mut messages);
            messages = merged;
            before = if index > 0 { Some(names[index - 1].clone()) } else { None };
            // 从一轮的提问处开始渲染，译文配对才不会断在半截。
            if messages.len() >= want && messages.first().map(|message| message.role) == Some(Role::User) {
                break;
            }
            if messages.len() >= want.saturating_mul(8) {
                break;
            }
        }
        if session.run.is_running() {
            let pending = self.read_pending(&session.id)?;
            if pending.run_id == session.run.run_id {
                session.run.partial = pending.partial;
                session.run.reasoning = pending.reasoning;
                session.run.work = pending.work;
            }
        }
        session.written = 0;
        Ok(Transcript { session, messages, before })
    }

    fn read_meta(&self, id: &str) -> Result<Option<Meta>> {
        let path = self.meta_path(id)?;
        if self.is_deleted(id) {
            return Ok(None);
        }
        match fs::read(&path) {
            Ok(bytes) => {
                self.note_read(bytes.len());
                Ok(Some(serde_json::from_slice(&bytes)?))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    fn read_pending(&self, id: &str) -> Result<Pending> {
        match fs::read(self.pending_path(id)?) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Pending::default()),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// 本设备的消息段，按「首条时间戳、文件名」排序，跨设备交错也得到全局时间序。
    fn chunk_names(&self, id: &str) -> Result<Vec<String>> {
        let directory = self.chunks_dir(id)?;
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::Io(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            // `.jsonl.tmp` 不匹配这个后缀，写到一半的临时文件不会被读进来。
            if name.ends_with(".jsonl") {
                names.push(name);
            }
        }
        names.sort_by_key(|name| chunk_key(name));
        Ok(names)
    }

    fn read_chunk(&self, id: &str, name: &str) -> Result<Vec<Message>> {
        let bytes = fs::read(self.chunks_dir(id)?.join(name))?;
        self.note_read(bytes.len());
        let mut messages = Vec::new();
        for line in bytes.split(|byte| *byte == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            messages.push(serde_json::from_slice::<Message>(line)?);
        }
        Ok(messages)
    }

    /// 保存会话。只追加 `written` 之后的新消息，不再整份重写。
    /// `revision` 自增、`updated_at` 刷新，`created_at` 保持不变。
    pub fn save(&mut self, session: &mut Session, at: u64) -> Result<()> {
        let _write = lock_writes();
        self.require_live(&session.id)?;
        session.schema = SCHEMA;
        session.revision += 1;
        session.updated_at = at;
        if session.written <= session.messages.len() {
            if session.written < session.messages.len() {
                let fresh = session.messages[session.written..].to_vec();
                self.append_messages(&session.id, &fresh)?;
            }
            session.written = session.messages.len();
        } else {
            // 条数变少说明有删除，只能整段重写。
            self.rewrite_chunks(&session.id, &session.messages)?;
            session.written = session.messages.len();
        }
        self.write_meta(session)
    }

    /// 就地改写已有消息（换目标语言重译）。整段重写但只重写消息段，
    /// 不改动的历史仍然留在原处。
    pub fn rewrite(&mut self, session: &mut Session, at: u64) -> Result<()> {
        let _write = lock_writes();
        self.require_live(&session.id)?;
        session.schema = SCHEMA;
        session.revision += 1;
        session.updated_at = at;
        self.rewrite_chunks(&session.id, &session.messages)?;
        session.written = session.messages.len();
        self.write_meta(session)
    }

    /// 只写头部，不碰消息段。状态变化（生成阶段、引用、附件）走这里。
    pub fn save_meta(&mut self, session: &mut Session, at: u64) -> Result<()> {
        let _write = lock_writes();
        self.save_meta_locked(session, at)
    }

    fn save_meta_locked(&self, session: &mut Session, at: u64) -> Result<()> {
        self.require_live(&session.id)?;
        session.schema = SCHEMA;
        session.revision += 1;
        session.updated_at = at;
        self.write_meta(session)
    }

    fn write_meta(&self, session: &Session) -> Result<()> {
        let directory = self.session_dir(&session.id)?;
        fs::create_dir_all(directory.join("chunks"))?;
        let chunks = self.chunk_names(&session.id)?;
        let chunks_dir = self.chunks_dir(&session.id)?;
        let mut bytes = 0u64;
        for name in &chunks {
            bytes += fs::metadata(chunks_dir.join(name))?.len();
        }
        let meta = Meta::of(session, bytes, chunks);
        let bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&self.meta_path(&session.id)?, &bytes).map_err(Error::Io)?;
        if session.run.is_running() {
            self.write_pending(session)?;
        } else {
            let _ = fs::remove_file(self.pending_path(&session.id)?);
        }
        self.sync_index(session);
        Ok(())
    }

    fn write_pending(&self, session: &Session) -> Result<()> {
        let pending = Pending {
            run_id: session.run.run_id.clone(),
            partial: session.run.partial.clone(),
            reasoning: session.run.reasoning.clone(),
            work: session.run.work.clone(),
        };
        let bytes = serde_json::to_vec(&pending)?;
        write_atomic(&self.pending_path(&session.id)?, &bytes).map_err(Error::Io)
    }

    /// 追加消息到本设备当前段；段满了就开新段。
    ///
    /// 只在本段仍是「全局最后一段」时继续写：别的设备插进来之后再往旧段里
    /// 追加，自己的新消息就会排到对方前面去。此时另开新段，交错顺序交给
    /// 段名里的首条时间戳。单设备连续对话因此是一段到底，读尾部只碰一两个文件。
    fn append_messages(&self, id: &str, messages: &[Message]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(self.chunks_dir(id)?)?;
        let names = self.chunk_names(id)?;
        let current = names
            .iter()
            .rev()
            .find(|name| name.starts_with(&format!("{}-", self.device)))
            .cloned()
            .filter(|name| names.last() == Some(name));
        if let Some(name) = current {
            let path = self.chunks_dir(id)?.join(&name);
            let size = fs::metadata(&path)?.len();
            let count = count_lines(&path)?;
            if size < CHUNK_BYTES && count + messages.len() <= CHUNK_MESSAGES {
                return append_lines(&path, messages);
            }
        }
        let seq = names
            .iter()
            .filter(|name| name.starts_with(&format!("{}-", self.device)))
            .count()
            + 1;
        let first_at = messages.first().map_or(0, |message| message.at);
        let name = format!("{}-{first_at:012x}-{seq:04x}.jsonl", self.device);
        write_lines(&self.chunks_dir(id)?.join(name), messages)
    }

    /// 整段重写：先写新段，再删旧段，保证中途崩溃还能读到旧内容。
    fn rewrite_chunks(&self, id: &str, messages: &[Message]) -> Result<()> {
        let directory = self.chunks_dir(id)?;
        fs::create_dir_all(&directory)?;
        let mut written = Vec::new();
        let mut part: Vec<Message> = Vec::new();
        let mut bytes = 0usize;
        let mut seq = 0;
        for message in messages {
            let size = serde_json::to_vec(message).map(|bytes| bytes.len() + 1)?;
            if !part.is_empty() && (part.len() >= CHUNK_MESSAGES || bytes + size > CHUNK_BYTES as usize) {
                seq += 1;
                let name = chunk_name(&self.device, seq, part.first().map_or(0, |m| m.at));
                write_lines(&directory.join(&name), &part)?;
                written.push(name);
                part.clear();
                bytes = 0;
            }
            bytes += size;
            part.push(message.clone());
        }
        if !part.is_empty() {
            seq += 1;
            let name = chunk_name(&self.device, seq, part.first().map_or(0, |m| m.at));
            write_lines(&directory.join(&name), &part)?;
            written.push(name);
        }
        for name in self.chunk_names(id)? {
            if !written.contains(&name) {
                let _ = fs::remove_file(directory.join(name));
            }
        }
        Ok(())
    }

    /// 按最近更新倒序列出所有会话。坏文件计入 `skipped`，不影响其余结果。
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
            if path.is_dir() {
                if entry.file_name().to_str().is_some_and(|id| self.is_deleted(id)) {
                    continue;
                }
                // 扫描式列表要把读过的字节记进统计，否则「懒加载只读一个文件」
                // 的验收会被这条兜底路径悄悄绕过。
                let read = fs::read(path.join("meta.json")).inspect(|bytes| self.note_read(bytes.len()));
                match read.and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).map_err(io::Error::other)) {
                    Ok(meta) => {
                        // 只剩 meta 或消息段缺失的会话读出来必然是空白，不能混进历史列表。
                        let complete = self
                            .chunk_names(&meta.id)
                            .ok()
                            .is_some_and(|chunks| self.chunks_match_meta(&meta.id, &meta, &chunks));
                        if complete {
                            listing.sessions.push(meta.summary());
                        } else {
                            listing.skipped += 1;
                        }
                    }
                    Err(_) => listing.skipped += 1,
                }
                continue;
            }
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            if path.file_stem().and_then(|value| value.to_str()).is_some_and(|id| self.is_deleted(id)) {
                continue;
            }
            // 旧版扁平文件：还能读就照常列出，交给后续迁移。
            let read = fs::read(&path).inspect(|bytes| self.note_read(bytes.len()));
            match read.and_then(|bytes| serde_json::from_slice::<Session>(&bytes).map_err(io::Error::other)) {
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

    /// 记下一轮对话的元数据。同一 `run_id` 重记时覆盖旧的。
    pub fn record_turn(&mut self, id: &str, turn: &Turn, at: u64) -> Result<()> {
        let _write = lock_writes();
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.turns.retain(|existing| existing.run_id != turn.run_id);
        session.turns.push(turn.clone());
        self.save_meta_locked(&mut session, at)
    }

    /// 记住这个会话的思考开关。之后无论从哪个窗口打开、是否同步到另一台机器，都以它为准。
    pub fn set_thinking(&mut self, id: &str, thinking: bool, at: u64) -> Result<()> {
        let _write = lock_writes();
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.thinking = Some(thinking);
        self.save_meta_locked(&mut session, at)
    }

    /// 记住这个会话的工具审批方式。两轮之间可改，下一轮开始时由调用方取快照。
    pub fn set_tool_permission(&mut self, id: &str, permission: ToolPermission, at: u64) -> Result<()> {
        let _write = lock_writes();
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.tool_permission = Some(permission);
        self.save_meta_locked(&mut session, at)
    }

    /// 记住这个会话固定使用的模型；`None` 表示回到设置里的默认模型。
    pub fn set_model(&mut self, id: &str, model: Option<&ModelRef>, at: u64) -> Result<()> {
        let _write = lock_writes();
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.model = model.cloned();
        self.save_meta_locked(&mut session, at)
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
            reasoning: String::new(),
            work: Vec::new(),
        });
        self.save(&mut session, at)?;
        Ok(session)
    }

    /// 开始一次生成。重复调用只更新 `run`，不会新建会话。
    pub fn begin_run(&mut self, id: &str, run_id: &str, at: u64) -> Result<Session> {
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        if !session.run.partial.is_empty() || !session.run.reasoning.is_empty() || !session.run.work.is_empty() {
            session.messages.push(Message {
                role: Role::Notice,
                text: format!("上一轮未完成的回复\n{}", session.run.partial),
                at,
                run_id: Some(session.run.run_id.clone()),
                reply_kind: None,
                reasoning: std::mem::take(&mut session.run.reasoning),
                work: std::mem::take(&mut session.run.work),
            });
        }
        session.run = Run {
            phase: RunPhase::Streaming,
            run_id: run_id.to_owned(),
            reason: None,
            partial: String::new(),
            reasoning: String::new(),
            work: Vec::new(),
        };
        // 半成品换了新的 run_id，先把旧 pending 清掉再写。
        self.save(&mut session, at)?;
        Ok(session)
    }

    /// 流式过程中的半成品只落 `pending.json`，不写消息段，也不刷 revision。
    pub fn checkpoint(
        &mut self,
        id: &str,
        run_id: &str,
        partial: &str,
        reasoning: &str,
        work: &[WorkItem],
    ) -> Result<()> {
        let _write = lock_writes();
        let Some(meta) = self.read_meta(id)? else { return Ok(()); };
        if meta.run.phase != RunPhase::Streaming || meta.run.run_id != run_id {
            return Ok(());
        }
        let pending = Pending {
            run_id: run_id.to_owned(),
            partial: partial.to_owned(),
            reasoning: reasoning.to_owned(),
            work: work.to_vec(),
        };
        let bytes = serde_json::to_vec(&pending)?;
        fs::create_dir_all(self.session_dir(id)?)?;
        write_atomic(&self.pending_path(id)?, &bytes).map_err(Error::Io)
    }

    pub fn add_references(&mut self, id: &str, run_id: &str, references: &[Reference]) -> Result<()> {
        let Some(mut session) = self.load(id)? else { return Ok(()); };
        if session.run.is_running() && session.run.run_id == run_id {
            session.references.retain(|source| source.run_id != run_id);
            session.references.extend_from_slice(references);
            let updated_at = session.updated_at;
            self.save_meta(&mut session, updated_at)?;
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
        let _write = lock_writes();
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
            self.save_meta_locked(&mut session, at)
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

    /// 附件落在会话目录内，随会话一起同步。
    fn attachment_directory(&self, id: &str, run_id: &str) -> Result<String> {
        self.session_dir(id)?;
        if run_id.is_empty()
            || run_id.len() > 80
            || !run_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(attachment_error("附件的消息标识不合法。"));
        }
        Ok(format!("sessions/{id}/attachments/run-{run_id}"))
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
            session.run.reasoning.clear();
            session.run.work.clear();
        }
        self.save_meta(&mut session, at)?;
        Ok(session)
    }

    /// 改名。只动头部，不碰消息段。测试用。
    #[cfg(test)]
    pub fn rename(&mut self, id: &str, title: &str, at: u64) -> Result<()> {
        let mut session = self
            .load(id)?
            .ok_or_else(|| Error::Io(io::Error::new(io::ErrorKind::NotFound, id.to_owned())))?;
        session.title = title.to_owned();
        self.save_meta(&mut session, at)
    }

    /// 删除会话：先写墓碑（同步用），再删目录。已删除的会话不会再被推回来。
    pub fn delete(&mut self, id: &str, at: u64) -> Result<()> {
        let _write = lock_writes();
        let path = self.tombstone_path(id)?;
        if !path.is_file() {
            self.remove_migration_copies(id)?;
            fs::create_dir_all(self.tombstones_dir())?;
            let tombstone = serde_json::json!({ "id": id, "deleted_at": at, "device": self.device });
            write_atomic(&path, &serde_json::to_vec_pretty(&tombstone)?)?;
        }
        let files = self.remove_session_files(id);
        let slots = self.remove_slots(id);
        let index = self.remove_index_entry(id);
        files.and(slots).and(index)
    }

    fn remove_slots(&self, id: &str) -> Result<()> {
        let mut slots = self.read_slots()?;
        let count = slots.len();
        slots.retain(|_, slot| slot.session_id != id);
        if count != slots.len() {
            self.write_slots(&slots)?;
        }
        Ok(())
    }

    /// 复制一份会话到新的标识下（同步分叉时保留本地那份）。
    pub fn copy_session(&mut self, id: &str, at: u64) -> Result<Option<String>> {
        let _write = lock_writes();
        let Some(source) = self.read_meta(id)? else {
            return Ok(None);
        };
        let new_id = self.free_id(at)?;
        let destination = self.session_dir(&new_id)?;
        if let Err(error) = copy_tree_strict(&self.session_dir(id)?, &destination) {
            let _ = fs::remove_dir_all(&destination);
            return Err(Error::Io(error));
        }
        let mut copy = source;
        copy.id = new_id.clone();
        copy.revision = 1;
        copy.created_at = at;
        copy.updated_at = at;
        copy.title = format!("{}（冲突副本）", copy.title);
        let meta = match serde_json::to_vec_pretty(&copy) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = fs::remove_dir_all(&destination);
                return Err(error.into());
            }
        };
        if let Err(error) = write_atomic(&self.meta_path(&new_id)?, &meta) {
            let _ = fs::remove_dir_all(&destination);
            return Err(Error::Io(error));
        }
        Ok(Some(new_id))
    }

    /// 分叉同步用。原标识随远端走，保留恢复槽位以便拉回后继续会话。
    pub fn drop_session(&self, id: &str) -> Result<()> {
        let _write = lock_writes();
        self.remove_session_files(id)?;
        self.remove_index_entry(id)
    }

    fn remove_session_files(&self, id: &str) -> Result<()> {
        Self::remove_session_paths(self.session_dir(id)?, self.flat_path(id)?)
    }

    fn remove_session_paths(directory: PathBuf, flat: PathBuf) -> Result<()> {
        ignore_missing(fs::remove_dir_all(directory))?;
        for path in [&flat, &flat.with_extension("json.migrated")] {
            ignore_missing(fs::remove_file(path))?;
        }
        Ok(())
    }

    fn remove_migration_copies(&self, id: &str) -> Result<()> {
        let Some(name) = self.root.file_name().and_then(|name| name.to_str()) else { return Ok(()); };
        let parent = self.root.parent().filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")).canonicalize()?;
        let prefix = format!("{name}.backup-");
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) else { continue };
            if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) || !entry.file_type()?.is_dir() {
                continue;
            }
            let backup = entry.path().canonicalize()?;
            let sessions = match backup.join("sessions").canonicalize() {
                Ok(path) => path,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if backup.parent() != Some(parent.as_path())
                || backup.file_name() != Some(name.as_os_str())
                || sessions.parent() != Some(backup.as_path())
                || sessions.file_name() != Some(std::ffi::OsStr::new("sessions"))
            {
                continue;
            }
            Self::remove_session_paths(sessions.join(id), sessions.join(format!("{id}.json")))?;
            let index_path = backup.join("index.json");
            if let Ok(bytes) = fs::read(&index_path) {
                if let Ok(mut index) = serde_json::from_slice::<IndexDoc>(&bytes) {
                    let count = index.entries.len();
                    index.entries.retain(|entry| entry.id != id);
                    if index.entries.len() != count {
                        write_atomic(&index_path, &serde_json::to_vec(&index)?)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn remove_index_entry(&self, id: &str) -> Result<()> {
        if let Some(mut doc) = self.read_index() {
            let count = doc.entries.len();
            doc.entries.retain(|entry| entry.id != id);
            if count != doc.entries.len() {
                doc.updated_at = now_millis();
                self.write_index(&doc)?;
            }
        }
        Ok(())
    }

    /// 墓碑列表，供同步时告诉其它设备哪些会话已经消失。
    pub fn tombstones(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(self.tombstones_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::Io(error)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".json").filter(|id| self.is_deleted(id)) {
                ids.push(id.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// 墓碑与删除时间，供同步传播删除记录。
    pub fn tombstone_times(&self) -> Result<Vec<(String, u64)>> {
        let mut out = Vec::new();
        for id in self.tombstones()? {
            let path = self.tombstones_dir().join(format!("{id}.json"));
            let at = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .and_then(|value| value["deleted_at"].as_u64())
                .unwrap_or(0);
            out.push((id, at));
        }
        Ok(out)
    }

    /// 小窗关闭时登记槽位，供 3 分钟内恢复。
    pub fn close_slot(&mut self, entry: Entry, session_id: &str, at: u64) -> Result<()> {
        let _write = lock_writes();
        self.require_live(session_id)?;
        // 先校验会话存在，避免槽位指向已删除的会话。
        if self.meta(session_id)?.is_none() && !self.flat_path(session_id)?.exists() {
            return Err(Error::InvalidId(session_id.to_owned()));
        }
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
        Ok(self.read_slots()?.remove(entry.slot()).filter(|slot| !self.is_deleted(&slot.session_id)))
    }

    /// 手动新建对话时清除该入口的恢复槽位；会话本身不删除。重复清除为无操作。
    pub fn clear_slot(&mut self, entry: Entry) -> Result<()> {
        let _write = lock_writes();
        let mut slots = self.read_slots()?;
        if slots.remove(entry.slot()).is_some() {
            self.write_slots(&slots)?;
        }
        Ok(())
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

    /// 迁移前的整目录备份，落在数据目录旁边的 `vault.backup-<时间戳>`。
    /// 备份失败不阻止迁移（迁移本身是「写新文件再改名」，旧内容仍在原地），
    /// 但会在标准错误里留一行记录。
    fn backup_before_migration(&self) -> Option<PathBuf> {
        let mut name = self.root.clone().into_os_string();
        name.push(format!(".backup-{}", now_millis()));
        let target = PathBuf::from(name);
        match copy_tree(&self.root, &target) {
            Ok(()) => Some(target),
            Err(error) => {
                eprintln!("会话存储升级：备份失败，继续迁移（{error}）");
                None
            }
        }
    }

    fn read_index(&self) -> Option<IndexDoc> {
        let bytes = fs::read(self.index_path()).ok()?;
        self.note_read(bytes.len());
        let doc: IndexDoc = serde_json::from_slice(&bytes).ok()?;
        (doc.schema == SCHEMA).then_some(doc)
    }

    fn write_index(&self, doc: &IndexDoc) -> Result<()> {
        let bytes = serde_json::to_vec(&doc)?;
        write_atomic(&self.index_path(), &bytes).map_err(Error::Io)
    }

    /// 扫所有 meta 重建列表缓存，返回重建出来的摘要。
    pub fn rebuild_index(&self) -> Result<Vec<SessionSummary>> {
        let _write = lock_writes();
        let sessions = self.list()?.sessions;
        let doc = IndexDoc {
            schema: SCHEMA,
            updated_at: now_millis(),
            entries: sessions.clone(),
        };
        self.write_index(&doc)?;
        Ok(sessions)
    }

    /// 分页读取会话列表。只读 `index.json` 一个小文件；
    /// 索引缺失或 schema 不符时先重建一次。
    pub fn page(&self, offset: usize, limit: usize) -> Result<SessionPage> {
        let mut doc = match self.read_index() {
            Some(doc) => doc,
            None => {
                let _write = lock_writes();
                // 只扫一遍目录：list() 已经拿到全部摘要，顺手写回索引。
                let listing = self.list()?;
                let doc = IndexDoc {
                    schema: SCHEMA,
                    updated_at: now_millis(),
                    entries: listing.sessions,
                };
                self.write_index(&doc)?;
                return Ok(Self::slice(doc.entries, offset, limit, listing.skipped));
            }
        };
        let deleted: std::collections::BTreeSet<_> = self.tombstones()?.into_iter().collect();
        doc.entries.retain(|entry| !deleted.contains(&entry.id));
        Ok(Self::slice(doc.entries, offset, limit, 0))
    }

    fn slice(entries: Vec<SessionSummary>, offset: usize, limit: usize, skipped: usize) -> SessionPage {
        let total = entries.len();
        let sessions: Vec<SessionSummary> = entries.into_iter().skip(offset).take(limit).collect();
        SessionPage {
            has_more: offset + sessions.len() < total,
            sessions,
            skipped,
        }
    }

    /// 头部写完后同步更新列表缓存。索引不存在就现扫一遍。
    fn sync_index(&self, session: &Session) {
        let mut doc = match self.read_index() {
            Some(doc) => doc,
            None => match self.list() {
                Ok(listing) => IndexDoc {
                    schema: SCHEMA,
                    updated_at: now_millis(),
                    entries: listing.sessions,
                },
                Err(_) => return,
            },
        };
        let summary = session.summary();
        doc.entries.retain(|entry| entry.id != summary.id);
        doc.entries.push(summary);
        doc.entries.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then(left.id.cmp(&right.id))
        });
        doc.updated_at = now_millis();
        let _ = self.write_index(&doc);
    }

    /// 把旧版扁平会话文件迁成目录。幂等：目录已存在就跳过。
    /// 迁移会改写磁盘布局，所以先整目录备份一份，出问题能原样拿回。
    fn migrate_flat_sessions(&self) {
        let some_flat = fs::read_dir(self.sessions_dir())
            .map(|entries| {
                entries.flatten().any(|entry| {
                    let path = entry.path();
                    path.is_file()
                        && path.extension().and_then(|value| value.to_str()) == Some("json")
                })
            })
            .unwrap_or(false);
        if !some_flat {
            return;
        }
        if let Some(backup) = self.backup_before_migration() {
            eprintln!("会话存储升级：旧文件已备份到 {}", backup.display());
        }
        let Ok(entries) = fs::read_dir(self.sessions_dir()) else { return; };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue; };
            let Ok(mut session) = serde_json::from_slice::<Session>(&bytes) else { continue; };
            let Ok(directory) = self.session_dir(&session.id) else { continue; };
            if self.is_deleted(&session.id) {
                continue;
            }
            if directory.join("meta.json").exists() {
                let _ = fs::rename(&path, path.with_extension("json.migrated"));
                continue;
            }
            if fs::create_dir_all(self.chunks_dir(&session.id).unwrap_or(directory.clone())).is_err() {
                continue;
            }
            session.written = 0;
            session.schema = SCHEMA;
            session.revision = session.revision.max(1);
            if !session.messages.is_empty() {
                let messages = session.messages.clone();
                if self.append_messages(&session.id, &messages).is_err() {
                    continue;
                }
            }
            session.written = session.messages.len();
            if self.write_meta(&session).is_err() {
                continue;
            }
            let _ = fs::rename(&path, path.with_extension("json.migrated"));
        }
    }
}

/// 段文件名里的排序键：首条消息时间戳优先，其次文件名。
fn chunk_key(name: &str) -> (u64, String) {
    let at = name
        .split('-')
        .nth(1)
        .and_then(|value| u64::from_str_radix(value, 16).ok())
        .unwrap_or(0);
    (at, name.to_owned())
}

fn chunk_name(device: &str, seq: usize, first_at: u64) -> String {
    format!("{device}-{first_at:012x}-{seq:04x}.jsonl")
}

/// 递归收集目录下的文件，`prefix` 是相对路径前缀（`/` 分隔）。
fn collect_files(directory: &Path, prefix: &mut String, out: &mut Vec<String>) -> Result<()> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let inner = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if entry.path().is_dir() {
            let mut deeper = inner.clone();
            collect_files(&entry.path(), &mut deeper, out)?;
        } else {
            out.push(format!("{inner}"));
        }
    }
    Ok(())
}

fn count_lines(path: &Path) -> io::Result<usize> {
    let bytes = fs::read(path)?;
    Ok(bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .count())
}


fn lines_of(messages: &[Message]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for message in messages {
        let line = serde_json::to_vec(message).map_err(io::Error::other)?;
        bytes.extend_from_slice(&line);
        bytes.push(b'\n');
    }
    Ok(bytes)
}

/// 新段整文件写入：临时文件 + 原子替换，中途崩溃不会留下半段。
fn write_lines(path: &Path, messages: &[Message]) -> Result<()> {
    let bytes = lines_of(messages)?;
    write_atomic(path, &bytes).map_err(Error::Io)
}

/// 在段尾追加：只写新增字节，不重写历史。
fn append_lines(path: &Path, messages: &[Message]) -> Result<()> {
    let bytes = lines_of(messages)?;
    let mut file = fs::OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

pub(crate) fn read_device(root: &Path) -> io::Result<String> {
    let path = root.join("device.json");
    #[derive(Serialize, Deserialize)]
    struct Device {
        id: String,
    }
    if let Ok(bytes) = fs::read(&path) {
        if let Ok(device) = serde_json::from_slice::<Device>(&bytes) {
            if device.id.len() == 8 && device.id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Ok(device.id.to_ascii_lowercase());
            }
        }
    }
    let seed = now_millis()
        ^ ((std::process::id() as u64) << 32)
        ^ SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos() as u64)
            .unwrap_or(0);
    let id = format!("{:08x}", (seed as u32) ^ ((seed >> 32) as u32));
    let bytes = serde_json::to_vec_pretty(&Device { id: id.clone() }).map_err(io::Error::other)?;
    write_atomic(&path, &bytes)?;
    Ok(id)
}

/// 递归复制目录。冲突副本必须完整，任何一个文件复制失败都返回错误。
fn copy_tree_strict(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree_strict(&source, &target)?;
        } else {
            fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

/// 递归复制目录。备份用，遇到个别读不了的文件就跳过，不让整个备份失败。
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_tree(&source, &target)?;
        } else if fs::copy(&source, &target).is_err() {
            eprintln!("会话存储升级：{} 未能备份", source.display());
        }
    }
    Ok(())
}

fn attachment_error(message: impl Into<String>) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// 临时文件写完并同步后再原子替换目标，避免进程中途退出留下半个文件。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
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

    /// 递归收集目录里的临时文件，用来验证原子写不留残骸。
    fn temporary_files(directory: &Path) -> Vec<String> {
        let mut leftovers = Vec::new();
        let Ok(entries) = fs::read_dir(directory) else { return leftovers; };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                leftovers.extend(temporary_files(&path));
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name.ends_with(".tmp") {
                leftovers.push(name);
            }
        }
        leftovers
    }

    fn chunk_modified(vault: &Vault, id: &str, name: &str) -> std::time::SystemTime {
        fs::metadata(vault.chunks_dir(id).expect("段目录").join(name))
            .and_then(|metadata| metadata.modified())
            .expect("读段修改时间")
    }

    fn chunk_totals(vault: &Vault, id: &str) -> (usize, u64) {
        let directory = vault.chunks_dir(id).expect("段目录");
        let mut count = 0;
        let mut bytes = 0;
        for entry in fs::read_dir(directory).expect("读段目录").flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) == Some("jsonl") {
                count += 1;
                bytes += fs::metadata(&path).expect("读大小").len();
            }
        }
        (count, bytes)
    }

    #[test]
    fn creates_a_session_that_a_fresh_vault_can_read_back() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let created = vault
            .create(Entry::Translate, "翻译 · 选中的段落", 1_000)
            .expect("新建会话");

        assert!(vault.session_dir(&created.id).unwrap().join("meta.json").exists());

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
        assert!(stored.attachments[0].path.starts_with("sessions/"));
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
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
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
        let older = vault.create(Entry::Translate, "旧会话", 1_000).expect("新建");
        let newer = vault.create(Entry::Explain, "新会话", 2_000).expect("新建");
        fs::write(vault.sessions_dir().join("deadbeef-00.json"), "{ 坏掉的 json")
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

    /// 同一台设备连续对话应当一直写在同一个段里，否则读尾部会读一堆碎文件。
    #[test]
    fn one_device_keeps_its_conversation_in_a_single_segment() {
        let mut scratch = Scratch::new();
        let created = scratch.vault.create(Entry::Quick, "单段", 1_000).unwrap();
        let mut session = created.clone();
        for round in 0..8 {
            let at = 1_000 + round * 10;
            session.messages.push(Message { role: Role::User, text: format!("问{round}"), at, run_id: None, reply_kind: None, reasoning: String::new(), work: Vec::new() });
            session.messages.push(Message { role: Role::Assistant, text: format!("答{round}"), at: at + 1, run_id: None, reply_kind: None, reasoning: String::new(), work: Vec::new() });
            scratch.vault.save(&mut session, at + 2).unwrap();
        }
        assert_eq!(chunk_totals(&scratch.vault, &created.id).0, 1);
        assert_eq!(scratch.vault.load(&created.id).unwrap().unwrap().messages.len(), 16);
    }

    /// 打开历史会话只读会话头和最后一个段，不把全部消息读进内存。
    #[test]
    fn tail_reads_only_the_last_segment() {
        let mut scratch = Scratch::new();
        let created = scratch.vault.create(Entry::Quick, "尾部", 1_000).unwrap();
        let mut session = created.clone();
        for round in 0..20 {
            let at = 1_000 + round * 10;
            session.messages.push(Message { role: Role::User, text: format!("问{round}"), at, run_id: None, reply_kind: None, reasoning: String::new(), work: Vec::new() });
            session.messages.push(Message { role: Role::Assistant, text: format!("答{round}"), at: at + 1, run_id: None, reply_kind: None, reasoning: String::new(), work: Vec::new() });
            scratch.vault.save(&mut session, at + 2).unwrap();
        }
        let reopened = scratch.reopen();
        let transcript = reopened.tail(&created.id, 6).unwrap().unwrap();
        assert_eq!(transcript.messages.len(), 8, "只该读最后一个段");
        assert_eq!(transcript.messages[0].role, Role::User);
        assert!(transcript.has_more());
        assert!(reopened.read_stats().0 <= 3, "读文件数 {:?}", reopened.read_stats());

        let before = transcript.before.clone().expect("还有更早的段");
        let guards = reopened.read_stats().0;
        let older = reopened.older(&created.id, &before, 6).unwrap().unwrap();
        assert_eq!(older.messages.len(), 16);
        assert!(older.messages.last().unwrap().at < transcript.messages[0].at);
        assert!(reopened.read_stats().0 - guards <= 2, "{:?}", reopened.read_stats());
    }

    #[test]
    fn write_leaves_no_temporary_file_behind() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        let mut session = vault.create(Entry::Search, "搜索", 5).expect("新建");
        vault.save(&mut session, 6).expect("保存");
        vault.append(&session.id, Role::User, "问一句", 7).expect("追加");

        let leftovers = temporary_files(vault.root());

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
    fn clearing_a_slot_forgets_only_that_entry() {
        let scratch = Scratch::new();
        let mut vault = Vault::open(&scratch.path).expect("打开");
        vault.clear_slot(Entry::Quick).expect("清空库里的槽位");
        let quick = vault.create(Entry::Quick, "快捷", 1_000).expect("新建");
        let translated = vault.create(Entry::Translate, "翻译", 1_000).expect("新建");
        vault
            .close_slot(Entry::Quick, &quick.id, 10_000)
            .expect("登记快捷");
        vault
            .close_slot(Entry::Translate, &translated.id, 10_000)
            .expect("登记翻译");

        vault.clear_slot(Entry::Quick).expect("清除快捷槽位");
        assert!(vault.slot(Entry::Quick).expect("读取").is_none());
        assert!(vault
            .resume(Entry::Quick, 10_100, 180_000)
            .expect("恢复")
            .is_none());
        assert_eq!(
            vault
                .resume(Entry::Translate, 10_100, 180_000)
                .expect("恢复")
                .map(|session| session.id),
            Some(translated.id.clone())
        );
        vault.clear_slot(Entry::Quick).expect("重复清除");
        assert!(scratch
            .reopen()
            .load(&quick.id)
            .expect("读取")
            .is_some());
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

    // ---- 分段存储新增：写入只追加、跨设备排序、迁移、半成品、改写、删除 ----

    #[test]
    fn appending_writes_only_the_new_segment() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Quick, "长会话", 1_000).unwrap();
        for index in 0..40u64 {
            scratch
                .vault
                .append(&session.id, Role::User, &format!("第 {index} 轮"), 2_000 + index)
                .unwrap();
        }
        let (chunks_before, bytes_before) = chunk_totals(&scratch.vault, &session.id);
        assert!(chunks_before > 1, "40 条消息应当切成多段，实际 {chunks_before}");

        let first_chunk = scratch
            .vault
            .chunk_names(&session.id)
            .unwrap()
            .first()
            .cloned()
            .unwrap();
        let first_before = fs::read(scratch.vault.chunks_dir(&session.id).unwrap().join(&first_chunk)).unwrap();
        let mtime_before = chunk_modified(&scratch.vault, &session.id, &first_chunk);

        scratch
            .vault
            .append(&session.id, Role::User, "又一轮", 9_000)
            .unwrap();

        let (_, bytes_after) = chunk_totals(&scratch.vault, &session.id);
        let first_after = fs::read(scratch.vault.chunks_dir(&session.id).unwrap().join(&first_chunk)).unwrap();
        assert!(bytes_after - bytes_before < 2_048, "追加只应新增少量字节");
        assert_eq!(first_before, first_after, "已封段的历史段不可被改写");
        assert_eq!(
            mtime_before,
            chunk_modified(&scratch.vault, &session.id, &first_chunk),
            "追加不得重写历史段（整份重写会刷新修改时间）"
        );
    }

    #[test]
    fn segments_from_another_device_interleave_by_timestamp() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Quick, "跨设备", 1_000).unwrap();
        // 本机完成第一轮，段在本轮结束时封口。
        scratch.vault.begin_run(&session.id, "run-1", 2_000).unwrap();
        scratch.vault.append(&session.id, Role::User, "第一问", 2_000).unwrap();
        scratch.vault.append(&session.id, Role::Assistant, "第一答", 2_100).unwrap();
        scratch.vault.finish_run(&session.id, RunPhase::Completed, None, 2_100).unwrap();

        // 另一台设备在 3000 前后续了一轮，文件名与内容都由对方决定。
        let foreign = scratch
            .vault
            .chunks_dir(&session.id)
            .unwrap()
            .join("deadbeef-000000000bb8-0001.jsonl");
        fs::write(
            &foreign,
            "{\"role\":\"user\",\"text\":\"第二问\",\"at\":3000}\n\
             {\"role\":\"assistant\",\"text\":\"第二答\",\"at\":3100}\n",
        )
        .unwrap();

        // 本机接着问第三轮：上一轮已封口，必须开新段。
        scratch.vault.begin_run(&session.id, "run-3", 4_000).unwrap();
        scratch.vault.append(&session.id, Role::User, "第三问", 4_000).unwrap();

        let loaded = scratch.reopen().load(&session.id).unwrap().unwrap();
        let texts: Vec<&str> = loaded.messages.iter().map(|message| message.text.as_str()).collect();
        assert_eq!(texts, vec!["第一问", "第一答", "第二问", "第二答", "第三问"]);
        assert_eq!(scratch.vault.chunk_names(&session.id).unwrap().len(), 3);
    }

    #[test]
    fn legacy_flat_sessions_are_migrated_on_open() {
        let scratch = Scratch::new();
        let id = "aaaaaaaaaaaa-00";
        let legacy = Session {
            schema: 1,
            id: id.to_owned(),
            entry: Entry::Translate,
            title: "旧会话".to_owned(),
            revision: 4,
            created_at: 100,
            updated_at: 200,
            thinking: None,
            tool_permission: None,
            model: None,
            turns: Vec::new(),
            context: Default::default(),
            run: Run::default(),
            messages: vec![Message {
                role: Role::User,
                text: "旧消息".to_owned(),
                at: 150,
                run_id: None,
                reply_kind: None,
                reasoning: String::new(),
                work: Vec::new(),
            }],
            references: Vec::new(),
            attachments: Vec::new(),
            written: 0,
        };
        let flat = scratch.vault.sessions_dir().join(format!("{id}.json"));
        fs::write(&flat, serde_json::to_vec(&legacy).unwrap()).unwrap();

        let reopened = scratch.reopen();
        let loaded = reopened.load(id).unwrap().unwrap();

        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "旧消息");
        assert_eq!(loaded.schema, SCHEMA);
        assert!(reopened.session_dir(id).unwrap().join("meta.json").exists());
        assert!(!reopened.flat_path(id).unwrap().exists(), "迁移后旧文件应改名");
        assert!(reopened.flat_path(id).unwrap().with_extension("json.migrated").exists());

        // 幂等：再打开一次不会重复迁移或丢消息。
        let again = scratch.reopen().load(id).unwrap().unwrap();
        assert_eq!(again.messages.len(), 1);
    }

    #[test]
    fn checkpoint_stores_partial_text_without_rewriting_segments() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Quick, "流式", 1_000).unwrap();
        scratch.vault.begin_run(&session.id, "run-1", 1_100).unwrap();
        scratch.vault.append(&session.id, Role::User, "问题", 1_100).unwrap();
        let (_, bytes_before) = chunk_totals(&scratch.vault, &session.id);
        let names = scratch.vault.chunk_names(&session.id).unwrap();
        let before: Vec<_> = names.iter().map(|name| chunk_modified(&scratch.vault, &session.id, name)).collect();

        let work = vec![
            WorkItem::Thinking { text: "先想".to_owned() },
            WorkItem::Tool { name: "tavily_search".to_owned(), state: WorkState::Done },
        ];
        scratch.vault.checkpoint(&session.id, "run-1", "已经生成的半句话", "先整理资料", &work).unwrap();
        let after: Vec<_> = names.iter().map(|name| chunk_modified(&scratch.vault, &session.id, name)).collect();
        assert_eq!(before, after, "半成品不得改动任何消息段");

        let (_, bytes_after) = chunk_totals(&scratch.vault, &session.id);
        assert_eq!(bytes_before, bytes_after, "半成品不得写进消息段");
        assert!(scratch.vault.pending_path(&session.id).unwrap().exists());

        let loaded = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(loaded.run.partial, "已经生成的半句话");
        assert_eq!(loaded.run.reasoning, "先整理资料");
        assert_eq!(loaded.run.work, work);

        scratch.vault.finish_run(&session.id, RunPhase::Completed, None, 1_200).unwrap();
        assert!(!scratch.vault.pending_path(&session.id).unwrap().exists(), "终态应清掉半成品");
    }

    #[test]
    fn paging_reads_only_the_index_file() {
        let mut scratch = Scratch::new();
        for index in 0..25 {
            let mut session = scratch
                .vault
                .create(Entry::Quick, &format!("会话{index}"), 1_000 + index)
                .expect("建会话");
            scratch.vault.save(&mut session, 1_000 + index).expect("落盘");
        }
        // 重新打开，读统计归零，测量一次分页到底读了什么。
        let vault = scratch.reopen();
        assert_eq!(vault.read_stats(), (0, 0));

        let first = vault.page(0, 20).expect("第一页");
        assert_eq!(first.sessions.len(), 20);
        assert!(first.has_more, "25 条里还有第 21 条之后的");
        let (files, _) = vault.read_stats();
        assert!(files <= 1, "分页只该读 index.json，实际读了 {files} 个文件");

        let second = vault.page(20, 20).expect("第二页");
        assert_eq!(second.sessions.len(), 5);
        assert!(!second.has_more);
    }

    #[test]
    fn a_missing_index_is_rebuilt_from_meta_files() {
        let mut scratch = Scratch::new();
        for index in 0..3 {
            let mut session = scratch
                .vault
                .create(Entry::Explain, &format!("会话{index}"), 500 + index)
                .expect("建会话");
            scratch.vault.save(&mut session, 500 + index).expect("落盘");
        }
        fs::remove_file(scratch.path.join("index.json")).expect("删掉索引");

        let page = scratch.vault.page(0, 10).expect("重建后分页");

        assert_eq!(page.sessions.len(), 3, "索引缺失时应扫 meta 重建");
        assert!(scratch.path.join("index.json").exists(), "重建后应写回索引");
        let reloaded = scratch.vault.page(0, 10).expect("再读一次");
        assert_eq!(reloaded.sessions, page.sessions);
    }

    #[test]
    fn migrating_flat_sessions_first_copies_a_backup() {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.path.join("sessions")).unwrap();
        let legacy = Session {
            schema: 1,
            id: "0123456789ab-00".to_owned(),
            entry: Entry::Quick,
            title: "旧会话".to_owned(),
            revision: 3,
            created_at: 1_000,
            updated_at: 2_000,
            thinking: None,
            tool_permission: None,
            model: None,
            turns: Vec::new(),
            context: Default::default(),
            run: Run::default(),
            messages: vec![Message {
                role: Role::User,
                text: "旧消息".to_owned(),
                at: 1_000,
                run_id: None,
                reply_kind: None,
                reasoning: String::new(),
                work: Vec::new(),
            }],
            references: Vec::new(),
            attachments: Vec::new(),
            written: 0,
        };
        fs::write(
            scratch.path.join("sessions/0123456789ab-00.json"),
            serde_json::to_vec_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let mut vault = Vault::open(&scratch.path).expect("升级数据目录");

        let loaded = vault.load("0123456789ab-00").unwrap().expect("迁移后的会话");
        assert_eq!(loaded.messages.len(), 1);

        let parent = scratch.path.parent().expect("父目录");
        let backup = fs::read_dir(parent)
            .unwrap()
            .flatten()
            .find(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let own = scratch
                    .path
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_default();
                name.starts_with(&format!("{own}.backup-"))
            })
            .expect("迁移前应留下备份");
        let saved = backup.path().join("sessions/0123456789ab-00.json");
        assert!(saved.exists(), "备份里应保留旧的扁平会话文件");
        let unrelated = backup.path().join("sessions/another.json");
        fs::write(&unrelated, b"another session").unwrap();
        vault.delete("0123456789ab-00", 3_000).unwrap();
        assert!(!saved.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn rewrite_replaces_a_message_in_place() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Translate, "重译", 1_000).unwrap();
        for (index, text) in ["原文", "旧译文", "追问"].iter().enumerate() {
            scratch
                .vault
                .append(&session.id, if index == 0 { Role::User } else { Role::Assistant }, text, 1_100 + index as u64)
                .unwrap();
        }
        let mut loaded = scratch.vault.load(&session.id).unwrap().unwrap();
        loaded.messages[1].text = "新译文".to_owned();
        scratch.vault.rewrite(&mut loaded, 1_500).unwrap();

        let reloaded = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(reloaded.messages.len(), 3);
        assert_eq!(reloaded.messages[1].text, "新译文");
        assert_eq!(reloaded.messages[2].text, "追问");
        assert_eq!(reloaded.revision, 5);
    }

    #[test]
    fn deleting_writes_a_tombstone_and_hides_the_session() {
        let mut scratch = Scratch::new();
        let mut session = scratch.vault.create(Entry::Search, "待删", 1_000).unwrap();
        scratch.vault.append(&session.id, Role::User, "问", 1_100).unwrap();
        scratch.vault.close_slot(Entry::Search, &session.id, 1_200).unwrap();
        let directory = scratch.vault.session_dir(&session.id).unwrap();
        let attachments = directory.join("attachments/run-1");
        fs::create_dir_all(&attachments).unwrap();
        fs::write(attachments.join("0.bin"), b"attachment").unwrap();
        fs::write(directory.join("pending.json"), b"pending").unwrap();
        let migrated = scratch.vault.flat_path(&session.id).unwrap().with_extension("json.migrated");
        fs::write(&migrated, b"old conversation").unwrap();

        scratch.reopen().delete(&session.id, 2_000).unwrap();

        assert!(scratch.vault.load(&session.id).unwrap().is_none());
        assert!(!directory.exists());
        assert!(!migrated.exists());
        assert_eq!(scratch.vault.tombstones().unwrap(), vec![session.id.clone()]);
        assert!(scratch.vault.list().unwrap().sessions.is_empty());
        assert!(scratch.vault.page(0, 10).unwrap().sessions.is_empty());
        assert!(!scratch.vault.read_slots().unwrap().contains_key(Entry::Search.slot()));
        assert!(scratch.vault.resume(Entry::Search, 2_100, 180_000).unwrap().is_none());
        assert!(scratch.vault.save_meta(&mut session, 2_200).is_err());
        scratch.vault.write_relative(&format!("sessions/{}/meta.json", session.id), b"stale download").unwrap();
        assert!(!directory.exists());
        let new = scratch.vault.create(Entry::Search, "新会话", 1_000).unwrap();
        assert_ne!(new.id, session.id);
    }

    #[test]
    fn renaming_updates_meta_and_survives_reload() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Explain, "旧标题", 1_000).unwrap();
        scratch.vault.append(&session.id, Role::User, "问", 1_100).unwrap();

        scratch.vault.rename(&session.id, "新标题", 1_200).unwrap();

        let reloaded = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(reloaded.title, "新标题");
        assert_eq!(reloaded.messages.len(), 1);
    }

    #[test]
    fn turn_metadata_and_the_session_thinking_switch_survive_reload() {
        let mut scratch = Scratch::new();
        let session = scratch
            .vault
            .create_with_state(Entry::Quick, "会话", 1_000, Some(true), None, None)
            .unwrap();
        assert_eq!(session.schema, SCHEMA);
        assert_eq!(session.thinking, Some(true));
        assert!(session.turns.is_empty());

        let first = Turn {
            run_id: "1".into(),
            mode: TurnMode::Chat,
            thinking: true,
            anchor: None,
            replaces_run_id: None,
            input: None,
        };
        let second = Turn {
            run_id: "2".into(),
            mode: TurnMode::Search,
            thinking: false,
            anchor: Some("找资料".into()),
            replaces_run_id: None,
            input: Some("搜一下找资料".into()),
        };
        scratch.vault.record_turn(&session.id, &first, 1_010).unwrap();
        scratch.vault.record_turn(&session.id, &second, 1_020).unwrap();
        scratch.vault.set_thinking(&session.id, false, 1_030).unwrap();

        let reopened = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(reopened.thinking, Some(false), "开关跟着会话走");
        assert_eq!(reopened.turn("1"), Some(&first));
        assert_eq!(reopened.turn("2"), Some(&second));
        assert_eq!(reopened.mode_for("2"), TurnMode::Search);
        assert!(!reopened.reasoning_visible("2", true));
        assert_eq!(reopened.mode_for("99"), TurnMode::Chat, "认不出的回合按聊天");

        // 同一回合重记只保留一份，避免同步/重放后出现重复元数据。
        scratch.vault.record_turn(&session.id, &first, 1_040).unwrap();
        let reopened = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(reopened.turns.len(), 2);
    }

    #[test]
    fn legacy_sessions_without_turn_metadata_still_infer_their_cards() {
        let mut scratch = Scratch::new();
        let created = scratch.vault.create(Entry::Search, "旧检索", 1_000).unwrap();
        scratch.vault.begin_run(&created.id, "1", 1_100).unwrap();
        scratch.vault.append(&created.id, Role::User, "查一下", 1_100).unwrap();
        scratch.vault.append(&created.id, Role::Assistant, "查到了", 1_200).unwrap();
        scratch.vault.finish_run(&created.id, RunPhase::Completed, None, 1_200).unwrap();
        scratch.vault.begin_run(&created.id, "2", 1_300).unwrap();
        scratch.vault.append(&created.id, Role::User, "再问", 1_300).unwrap();
        scratch.vault.finish_run(&created.id, RunPhase::Failed, Some("x"), 1_400).unwrap();

        let loaded = scratch.vault.load(&created.id).unwrap().unwrap();
        assert_eq!(loaded.thinking, None, "旧会话不凭空写开关");
        assert!(loaded.turns.is_empty());
        assert_eq!(loaded.mode_for("1"), TurnMode::Search, "首轮沿用入口");
        assert_eq!(loaded.mode_for("2"), TurnMode::Chat);
        assert!(loaded.reasoning_visible("1", true), "没有记录时听窗口默认");
        assert!(!loaded.reasoning_visible("1", false));

        // 译文回复即使没有回合记录，旧数据也认得是翻译卡片。
        let quick = scratch.vault.create(Entry::Quick, "旧翻译", 2_000).unwrap();
        scratch.vault.begin_run(&quick.id, "7", 2_100).unwrap();
        scratch.vault.append(&quick.id, Role::User, "As you know", 2_100).unwrap();
        scratch.vault.append(&quick.id, Role::Assistant, "如你所知", 2_200).unwrap();
        scratch.vault.finish_run(&quick.id, RunPhase::Completed, None, 2_200).unwrap();
        let mut loaded = scratch.vault.load(&quick.id).unwrap().unwrap();
        loaded.messages[1].reply_kind = Some(ReplyKind::Translation(TranslationDirection {
            source: "auto".into(),
            target: "中文".into(),
        }));
        scratch.vault.rewrite(&mut loaded, 2_300).unwrap();
        let again = scratch.reopen().load(&quick.id).unwrap().unwrap();
        assert_eq!(again.mode_for("7"), TurnMode::Translate);
    }

    #[test]
    fn tool_permission_defaults_round_trip_and_persist_across_reload() {
        assert_eq!(ToolPermission::default(), ToolPermission::Auto);
        for (name, expected) in [
            ("ask", ToolPermission::Ask),
            ("auto", ToolPermission::Auto),
            ("full", ToolPermission::Full),
        ] {
            assert_eq!(expected.slug(), name);
            assert_eq!(ToolPermission::parse(name), Some(expected));
            let parsed: ToolPermission = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert_eq!(parsed, expected);
        }
        assert_eq!(ToolPermission::parse("always"), None);

        let mut scratch = Scratch::new();
        let created = scratch
            .vault
            .create_with_state(Entry::Quick, "审批", 1_000, Some(true), Some(ToolPermission::Ask), None)
            .unwrap();
        assert_eq!(created.tool_permission, Some(ToolPermission::Ask));
        let loaded = scratch.reopen().load(&created.id).unwrap().unwrap();
        assert_eq!(loaded.tool_permission, Some(ToolPermission::Ask));
        let tail = scratch.reopen().tail(&created.id, 10).unwrap().unwrap();
        assert_eq!(tail.session.tool_permission, Some(ToolPermission::Ask));

        scratch.vault.set_tool_permission(&created.id, ToolPermission::Full, 2_000).unwrap();
        let changed = scratch.reopen().load(&created.id).unwrap().unwrap();
        assert_eq!(changed.tool_permission, Some(ToolPermission::Full));
        assert_eq!(changed.updated_at, 2_000);
        let tail = scratch.reopen().tail(&created.id, 10).unwrap().unwrap();
        assert_eq!(tail.session.tool_permission, Some(ToolPermission::Full));
    }

    #[test]
    fn session_created_without_permission_leaves_the_field_absent() {
        let mut scratch = Scratch::new();
        let created = scratch.vault.create(Entry::Quick, "旧格式", 1_000).unwrap();
        assert_eq!(created.tool_permission, None);
        let meta = fs::read_to_string(scratch.vault.meta_path(&created.id).unwrap()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&meta).unwrap();
        assert!(value.get("tool_permission").is_none(), "未记录时不写空字段");
        let loaded = scratch.reopen().load(&created.id).unwrap().unwrap();
        assert_eq!(loaded.tool_permission, None);
    }

    #[test]
    fn session_model_round_trips_through_index_and_meta() {
        let model = crate::settings::ModelRef {
            provider_id: "p-1".into(),
            model_id: "deepseek/v4".into(),
        };
        let mut scratch = Scratch::new();
        let session = scratch
            .vault
            .create_with_state(Entry::Quick, "会话", 1_000, Some(true), None, Some(&model))
            .unwrap();
        assert_eq!(session.model.as_ref(), Some(&model));
        let meta_path = scratch.vault.meta_path(&session.id).unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert_eq!(value["model"], serde_json::json!(["p-1", "deepseek/v4"]));
        let reopened = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(reopened.model.as_ref(), Some(&model));
        let tail = scratch.reopen().tail(&session.id, 10).unwrap().unwrap();
        assert_eq!(tail.session.model.as_ref(), Some(&model));
    }

    #[test]
    fn old_session_without_model_loads_as_none() {
        let mut scratch = Scratch::new();
        let session = scratch.vault.create(Entry::Quick, "旧会话", 1_000).unwrap();
        let mut value = serde_json::to_value(&session).unwrap();
        value.as_object_mut().unwrap().remove("model");
        let old: Session = serde_json::from_value(value).unwrap();
        assert_eq!(old.model, None);
    }

    #[test]
    fn set_model_persists_clears_and_bumps_revision() {
        let mut scratch = Scratch::new();
        let session = scratch
            .vault
            .create_with_state(Entry::Quick, "会话", 1_000, None, None, None)
            .unwrap();
        assert_eq!(session.revision, 1);
        assert_eq!(session.model, None);
        let meta_path = scratch.vault.meta_path(&session.id).unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert!(value.get("model").is_none(), "None 时不写空字段");

        let model = crate::settings::ModelRef {
            provider_id: "p-1".into(),
            model_id: "deepseek/v4".into(),
        };
        scratch.vault.set_model(&session.id, Some(&model), 2_000).unwrap();
        let loaded = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(loaded.model.as_ref(), Some(&model));
        assert_eq!(loaded.revision, 2);
        assert_eq!(loaded.updated_at, 2_000);
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert_eq!(value["model"], serde_json::json!(["p-1", "deepseek/v4"]));

        scratch.vault.set_model(&session.id, None, 3_000).unwrap();
        let cleared = scratch.reopen().load(&session.id).unwrap().unwrap();
        assert_eq!(cleared.model, None);
        assert_eq!(cleared.revision, 3);
        assert_eq!(cleared.updated_at, 3_000);
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert!(value.get("model").is_none(), "清除后不写空字段");
    }

    #[test]
    fn create_with_state_stores_model_for_new_full_session() {
        let model = crate::settings::ModelRef {
            provider_id: "p-2".into(),
            model_id: "m-1".into(),
        };
        let mut scratch = Scratch::new();
        let created = scratch
            .vault
            .create_with_state(Entry::Quick, "完整窗口", 1_000, None, None, Some(&model))
            .unwrap();
        assert_eq!(created.model.as_ref(), Some(&model));
        assert_eq!(created.schema, SCHEMA);
    }
}
