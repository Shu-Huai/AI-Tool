# 跨对话长期记忆设计

日期：2026-12-28（2026-12-29 第 4 次修订，回应独立评审四轮意见）
状态：设计待评审（尚未实施）
语义检索扩展：2026-12-29 起，§1 的「不引入向量库」、§4 的检索排序与 §10 第一条限制由《跨对话长期记忆 · 语义检索扩展设计》（`docs/superpowers/specs/2026-12-29-memory-semantic-design.md`）取代与增补；其余条款继续有效。
范围：AI Tool 桌面端（Rust + WebView2）的对话链路、设置页、WebDAV 同步

## 1. 目标与已确认的路线

让 AI 在对话中把值得长期保留的信息记成「记忆条目」，存进当前 Vault 目录，跟着 WebDAV 同步到其它设备；以后的对话每轮自动带上相关条目，模型也可以主动检索、改写、删除。

已确认的路线（用户已选，不再比较其它方案）：

- 条目就是 Vault 下的 JSON 文件，不引入 SQLite，不引入向量库或嵌入服务，不加新依赖。
- 模型通过工具读写：`memory_search`、`memory_write`、`memory_delete`。
- 召回 = 每轮自动注入相关条目 + 工具可再查。
- 写入确认跟随会话的工具权限（沿用 `ToolPermission`，不新增开关）；确认时让用户看到完整正文。
- 同步跟随 WebDAV（与会话、附件同一套远端）。
- 管理入口 = 设置里的「记忆」页：列出类型、正文、标签、时间；可单条删除或清空。新增与修改只走模型工具，页面不提供编辑表单。

本设计补充的默认取舍（用户未逐条表态，评审时可推翻）：

| 项 | 默认取值 |
| --- | --- |
| 本地存储 | `<vault>/memory/<id>.json`，一文件一条（含墓碑） |
| 远端存储 | `vault/memory-index.json` 索引 + `vault/memory/<id>-<revision>-<device>.json` 每个版本一个不可变文件 |
| 条目类型 | `preference`（偏好）/ `fact`（事实）/ `decision`（决定）/ `note`（备注） |
| 单条正文上限 | 2000 字符；标签最多 8 个、每个最多 24 字符 |
| 每轮自动召回 | 最多 8 条、条目合计 2400 字符、单条截断到 600 字符；仅 `Ask::Chat` |
| 工具检索 | 默认 8 条、上限 20 条；空查询 = 按最近更新列出 |
| 检索算法 | 关键词 + 标签加权，纯 Rust 实现，无嵌入 |
| 启用范围 | 只有持久化会话（有本地会话 id 与已加载会话）启用；临时会话（无持久会话 id）本轮不召回、不注册记忆工具 |
| 同步冲突 | 修订号大者胜；任一方为墓碑即删除优先；修订号相同但版本标识不同 → 本地内容另存为「冲突副本」，原 id 跟随远端 |
| 墓碑 | 墓碑是一条 `deleted: true` 的规范化记录（`created_at == updated_at`，不保留原条目的创建时间），作为新版本文件上传并永久保留；删除优先于并发修改 |
| 清空全部 | 本机所有有效条目写成墓碑，并写本地「挂起清空」标记；同步成功时把远端索引里其它设备已同步而本机没有的记忆也写成墓碑；标记在同步成功后移除 |
| 自动召回失败 | 不注入记忆，回复末尾提示读取失败，对话照常 |

非目标：跨对话自动总结；对历史会话做索引；从网页或文件自动抽取记忆；记忆版本历史（修订号只用于同步）；服务端或云端记忆；敏感信息过滤以外的隐私机制；在设置页直接编辑记忆正文；远端历史版本文件的自动清理（GC）。

## 2. 现状与约束

### 2.1 对话链路

- `src/chat.rs:392` `messages(ask, text, settings)` 生成 preamble；`turn_input`（`src/chat.rs:436`）把 preamble、历史、附件组装成 `TurnInput`。
- `execute`（`src/chat.rs:502`）→ `walk`（`src/chat.rs:1253`）→ `build_runner`（`src/chat.rs:876`）→ `request_preamble`（`src/chat.rs:937`）按开关追加工具说明。工具按需 `.tool(...)` 注册；`ToolChoice::Auto` 只在 `tools_offered || images_offered || fetch_offered` 时设置（`src/chat.rs:925`）。
- `walk` 里 `any_tools = tools_offered || images_offered || fetch_offered`（`src/chat.rs:1290`）决定模型拒工具时是否降级重试；降级用 `build_runner(..., false, false, false, None)`（`src/chat.rs:1305`）重新生成纯文本 runner（复用现有 `input`，不含工具说明）。
- 现有工具（`TavilySearchTool`、`ImageSearchTool`、`rig_web::WebFetch`、`rig_tools` 文件工具、`TerminalTool`、Office 工具）都实现在 `src/chat.rs`，模式是 `impl rig_core::tool::Tool`（`Send + Sync`），错误以 `{"error":"中文"}` JSON 字符串返回。`once` 测试助手（`src/chat.rs:488`）调 `execute`。
- 工作链事件：`ToolExecutionStarted` 用 `tool_event_name`（`src/chat.rs:1233`）把原始工具名映射为工作链名并 `on_work(WorkEvent::Started(name))`；`ToolResult` 分支按工具名分别处理，调用 `on_work(WorkEvent::Finished(原始工具名, ok))`，事件类型 `Event::ToolFinished(id, String, bool)`（`src/chat.rs:367`）。`full::tool_label`（`src/full.rs:951`）映射中文标签，图标表 match 从 `src/full.rs:1045` 起（未知工具 → `terminal`）。
- 审批卡（`src/full.rs:884`）显示 `tool_label(&request.tool)`（中文标签）与 `request.detail`；`ApprovalGate`（`src/chat.rs:739`，字段 `sender/run/mode/decisions/judge`，`new` 在 `src/chat.rs:748`，由 `src/main.rs:1898` 构造；`src/chat.rs` 另有 13 处测试直接调用 `ApprovalGate::new`：`:3264、3310、3361、3407、3458、3502、3547、3590、3722、3772、3844、3895、3941`）在 `on_dispatch` 对所有工具生效。`approval_detail(name, args)`（`src/chat.rs:685`）按工具名生成中文摘要，未知工具退回 `clip_chars(args, 300)`；现有测试直接调用它 17 处（`src/chat.rs:3617-3660`、`:3808-3812`），内部调用在 `:770`。自动审批 `auto_approval_request`（`src/chat.rs:823`）对终端工具传完整参数，其余工具的参数经 `clip_chars(..., AUTO_APPROVAL_ARGS_CHARS = 2000)` 截断（`src/chat.rs:63`、`:840`）。
- `run`（`src/chat.rs:1681`）只做转发；`src/main.rs:1966` 在 `std::thread::spawn` 里调用 `chat::run(...)`。闭包外已有：`vault_root`（`src/main.rs:1963`）、持久会话 id `session: Option<String>`（`:1819` 前确定）、`loaded: Option<vault::Session>`（`:1828`，`vault::Session.title` 在 `src/vault.rs:279-293`）。`settings.session_id` 在没有持久会话时是临时 id（`src/main.rs:1819-1821` 的 `fresh_session_id`），不能当作记忆来源会话。
- 结果回传：`Live::absorb`（`src/live.rs:176`）消费 `Event::ToolFinished` 后只返回 `Step`（`Repaint/Done/Failed`，`src/live.rs:32`）；`App::pump`（`src/main.rs:2269`）据此分支。`App::tick`（`src/main.rs:1197`）里 `sync.poll` 返回 true 的分支刷新 WebDAV 状态与历史（`src/main.rs:1217-1222`）。

### 2.2 Vault 与同步

- `Vault::open(root)`（`src/vault.rs:646`）建立 `sessions/` 与 `device.json`（`{"id":"8位小写hex"}`，`read_device` 在 `src/vault.rs:2048`，现为私有）；`now_millis()` 在 `src/vault.rs:619`；原子写 `write_atomic`（`src/vault.rs:2117`）现为私有。
- Vault 根 = `session::root(&Settings::path())`（`src/session.rs:14`；`Settings::path()` 在 `src/settings.rs:396`）。会话同步的文件在 `vault/sessions/...`，远程删除标记在 `vault/tombstones/<id>.json`。
- 远端访问抽象：`vault_sync::RemoteFiles`（`get`/`put`/`delete`/`rename`，`rename` 默认不支持），`Dav` 实现在 `src/dav.rs`（`put` 自动建目录、`delete` 遇 404 视为成功）。`vault_sync` 的路径前缀是 `vault/…`（`src/vault_sync.rs:431`）。
- `vault_sync::sync`（`src/vault_sync.rs:273` 起）的既有做法：冲突分叉先把本地另存副本、把本地原标识 `drop_session`，再拉远端；末尾重新读远端最新索引并三方合并后才写回（`src/vault_sync.rs:362-365`）。本设计沿用其骨架；会话同步用重写文件 + 永久墓碑，记忆同步进一步改为不可变版本文件，原因见 7.1。
- 同步控制器 `src/sync.rs`：`Controller::request`（`src/sync.rs:71`）在后台线程执行 `device.sync(&settings,&choices)` 与 `sync_sessions(&device)`（`src/sync.rs:206`），回发 `Reply`（`src/sync.rs:17`，字段 `sent/device/result/sessions`）；`poll`（`src/sync.rs:94`）在 `reply.result` 为 `Err` 时直接跳过设备替换与状态拼装；`status_line(conflicts, sessions_failed)`（`src/sync.rs:169`）与 `describe_sessions`（`src/sync.rs:179`）拼状态文本；`local_changed()`（`src/sync.rs:65`）触发 700ms 防抖。WebDAV url 为空时 `sync_sessions` 返回 `Ok(None)`。

### 2.3 设置页

- `design::SettingsPage`（`src/design.rs:2302`）承载字段；`settings_page(page)`（`src/design.rs:2367`）生成导航、各页 `<div data-page="…">`、底部「保存设置」按钮。页面脚本 `activate(key)` 切页并在 `src/design.rs:2708` 写 `footer.hidden=key==='sync'||key==='update'`。
- 页面通过 `post(value)` → `aitoolIpc.postMessage(JSON.stringify(value))` 发消息；**`preferences::handle` 按 `message["kind"].as_str()` 分发**（`src/preferences.rs:305-306`），不是 `type`。`preferences::render`（`src/preferences.rs:253`）在状态变化时整页 `reload`。
- 页内确认一律用 `<dialog>`（如 `#provider-delete-dialog`，`src/design.rs:2533`），`close` 事件里读 `returnValue`；禁止原生 `confirm/alert/prompt`（`src/design.rs:4312` 一带有断言）。
- Rust 侧通过 `app.preferences.run_script(script)` 更新页面局部状态；窗口未创建时无效果。`escape_script_json`（`src/preferences.rs:510`）只替换 `& < >`，不转义 U+2028/U+2029。
- 设置页「保存」只写 `model|language|appearance|keys` 四页草稿（`src/preferences.rs:417`）；记忆的增删不经过保存按钮。

## 3. 数据模型

新增模块 `src/memory.rs`（数据、校验、存储、检索、提示文本、块级锁）与 `src/memory_sync.rs`（同步），不新增依赖（复用现有 `serde`/`serde_json`/`sha2`）。

### 3.1 记录文件 `<vault>/memory/<id>.json`

```json
{
  "schema": 1,
  "id": "m-3f9a1c0b7d2e",
  "kind": "preference",
  "text": "回答默认用中文，代码块不加行号",
  "tags": ["语言", "代码风格"],
  "source": { "session_id": "…", "title": "会话标题" },
  "created_at": 1798464000000,
  "updated_at": 1798464000000,
  "revision": 1,
  "device": "8位小写hex",
  "deleted": false
}
```

```rust
pub const SCHEMA: u32 = 1;
pub const MAX_TEXT_CHARS: usize = 2000;
pub const MAX_TAGS: usize = 8;
pub const MAX_TAG_CHARS: usize = 24;
pub const RECALL_LIMIT: usize = 8;
pub const RECALL_CHARS: usize = 2400;
pub const RECALL_ENTRY_CHARS: usize = 600;
pub const SEARCH_DEFAULT_LIMIT: usize = 8;
pub const SEARCH_MAX_LIMIT: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind { Preference, Fact, Decision, Note }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source { pub session_id: String, pub title: String }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub schema: u32,
    pub id: String,
    pub kind: Kind,
    pub text: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub source: Option<Source>,
    pub created_at: u64,
    pub updated_at: u64,
    pub revision: u64,
    pub device: String,
    #[serde(default)]
    pub deleted: bool,
}
```

- `id` = `m-` + 12 位小写十六进制；本地文件名 `<id>.json`。校验 `is_valid_id`：`m-` 后恰好 12 位 `[0-9a-f]`（同时是设置页删除消息的路径注入防线）。
- 时间一律用 `vault::now_millis()`（毫秒）。为兼容跨设备时钟偏差，本机改写时用**有效时间** `effective_at = max(now, 原 updated_at, 原 created_at)`：
  - `create`：`created_at = updated_at = at`（`at` 即 now）。
  - `update`：`created_at` 保留；`updated_at = effective_at`；`device = 本机`；`revision + 1`。
  - `delete` / `clear_all` 的墓碑：`created_at = updated_at = effective_at`（墓碑不保留原条目的创建时间，统一规范化）；`device = 本机`；`revision + 1`。
  - 对齐/重建的墓碑（`EnsureTombstone`）：直接采用远端索引条目的 `(revision, updated_at, device)`，`created_at = updated_at`，`kind = note`。挂起清空生成的本地墓碑（`put_local_tombstone`）：`revision = 远端 revision + 1`、`updated_at = max(at, 远端 updated_at)`、`device = 本机`、`created_at = updated_at`。
- 规范化保证：同一 `(id, revision, device)` 三元组对应的墓碑字节唯一（字段确定 ⇒ 序列化确定），无论它是本机删除产生、挂起清空产生、对齐远端产生还是按索引重建产生。因此（在每台安装的 `device.json` 唯一这一前提成立时）「同一路径只可能是同一内容的重复上传」对所有记录（有效与墓碑）都成立；有效记录的 `created_at` 在分叉副本/拉取场景由远端给定、之后不再改变，同样确定。
- 墓碑：`deleted: true`，`text` 为空、`tags` 为空、`source` 为 `None`，`kind = note`。

### 3.2 统一校验（`Memory::validate(&self) -> Result<(), MemoryError>`）

所有写入（本机或 `put_remote`）与所有读取（`list`/`all`/`get`）都走同一个 `validate`：

- `schema == 1`；`id` 合法；`device` 为 8 位小写十六进制；`revision >= 1`；`updated_at >= created_at`。
- 有效记录：`text` 非空、等于 `text.trim()`、字符数 ≤ 2000；`tags` ≤ 8 个、每个 1–24 字符、无首尾空白、无空串、无重复；`updated_at >= created_at`。
- 墓碑：`text`、`tags`、`source` 均为空/`None`，`kind == note`，**且 `created_at == updated_at`**（规范化墓碑；`updated_at >= created_at` 自然成立）。
- `source` 若存在：`session_id` 非空且 ≤ 128 字符；`title` ≤ 200 字符（可为空）。

不合规 → `MemoryError::Invalid` / `Corrupt`（带文件名）。**规范化**：`create` 与 `update` 的 `text` 都先去首尾空白（空则拒绝），`tags` 去首尾空白、去空、去重；校验只检查规范化后的结果，模型传入带首尾换行的正文不会失败。同步索引 `Entry` 校验用 `is_valid_id`、`is_valid_device`（`^[0-9a-f]{8}$`）、`revision >= 1`。

### 3.3 错误类型

```rust
pub enum MemoryError {
    Io(String),
    Corrupt { file: String, message: String },   // 文件读不出/解析失败/校验失败（含文件名）
    Invalid(String),                              // 调用方输入不合法
    NotFound(String),                             // 记忆不存在或已删除
}
```

`Display` 为中文，`Corrupt` 带文件名。

### 3.4 Store API

```rust
#[derive(Clone)]
pub struct Store { /* dir: PathBuf, device: String */ }   // Clone 只是复制两个字段；MemoryScope 与 ApprovalGate 均 derive(Clone)，main 需要 store.clone()

impl Store {
    pub fn open(vault_root: &Path) -> Result<Self, MemoryError>; // 只记路径与 device（读 vault_root/device.json），不建目录
    pub fn device(&self) -> &str;
    pub fn list(&self) -> Result<Vec<Memory>, MemoryError>;      // 有效条目，updated_at 降序、id 升序；目录不存在 → 空
    pub fn all(&self) -> Result<Vec<Memory>, MemoryError>;       // 含墓碑，按 id 升序；目录不存在 → 空
    pub fn get(&self, id: &str) -> Result<Option<Memory>, MemoryError>; // 含墓碑原始记录；id 非法 → Ok(None)
    pub fn create(&self, kind: Kind, text: &str, tags: &[String], source: Option<Source>, at: u64) -> Result<Memory, MemoryError>;
    pub fn update(&self, id: &str, kind: Option<Kind>, text: &str, tags: Option<&[String]>, at: u64) -> Result<Memory, MemoryError>;
    pub fn delete(&self, id: &str, at: u64) -> Result<Memory, MemoryError>;
    pub fn clear_all(&self, at: u64) -> Result<usize, MemoryError>;   // 墓碑化全部有效条目，并写挂起清空标记；返回条数
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Memory>, MemoryError>;
    pub fn recall(&self, query: &str) -> Result<Vec<Memory>, MemoryError>;

    // 同步入口内部使用（sync 已整体持锁）
    pub(crate) fn put_remote(&self, memory: Memory) -> Result<(), MemoryError>; // 完整校验后落盘（有效/墓碑都走这里）
    pub(crate) fn fork_local(&self, id: &str, at: u64) -> Result<Memory, MemoryError>;
    pub(crate) fn drop_record(&self, id: &str) -> Result<(), MemoryError>;      // 仅用于冲突分叉后放弃本地原 id
    pub(crate) fn put_local_tombstone(&self, id: &str, revision: u64, updated_at: u64, device: &str) -> Result<Memory, MemoryError>;
    pub(crate) fn clear_pending(&self) -> Result<bool, MemoryError>; // 是否存在挂起清空标记
    pub(crate) fn finish_clear(&self) -> Result<(), MemoryError>;    // 删除标记
}
```

行为：

- **读取**：`list`/`all` 读 `memory/` 下全部 `*.json`（其它文件忽略，如 `clear.pending`、原子写临时文件）。任一记录读不出、解析失败或 `validate` 失败 → 整个操作返回 `Corrupt` 并指明文件名；不跳过、不把损坏当不存在。
- **读取不加锁**（记录文件都是原子改名写入，读到的总是完整旧版或新版）；**所有修改加进程级块级锁**（见 3.5）。
- `create`：生成 id → 规范化/校验输入 → 原子写入 `memory/<id>.json`（目录不存在先建）→ 成功置位「记忆已变更」标志。
- `update`：id 不存在或已是墓碑 → `NotFound`；`kind == None` 保留旧类型，`tags == None` 保留旧标签，`Some(&[])` 清空标签；`text` 必填（去首尾空白后）整体替换；保留 `created_at`、`source`；`updated_at = effective_at`、`revision + 1`、`device = 本机`。
- `delete`：不存在或已墓碑 → `NotFound`；写规范化墓碑（`revision + 1`、`created_at = updated_at = effective_at`、`device = 本机`、清空正文/标签/来源、`kind = note`）。
- `clear_all`：在锁内 `list()`，对每条有效记录写规范化墓碑（`created_at = updated_at = effective_at`），再原子写标记文件 `memory/clear.pending`（内容为时间戳）。任一条失败即返回错误（此前已写的墓碑保留，标记在全部成功后才写）；成功置位变更标志。**顺序**：先全部墓碑化，后写标记。
- `put_remote`：先整体 `validate`，再原子写；不置位变更标志。
- `fork_local`：读本地有效记录（不存在/墓碑 → `NotFound`）。副本 id 由原 id + 原条目 `(revision, updated_at, device)` 经 SHA-256 确定性导出：`"m-" + hex(sha256("memory-fork\0{id}\0{revision}\0{updated_at}\0{device}"))[..12]`。若该 id 文件已存在：校验合法、`deleted == false`、`revision == 1`，且 `kind/text/source/tags` 与本条原记录去掉/加上 `冲突副本` 标签后的期望值完全一致 → 直接返回（幂等）；否则 `Corrupt`（哈希碰撞或文件被改写，不当作副本复用）。不存在则写入副本：`revision = 1`、`created_at = updated_at = at`、`device = 本机`，保留 `kind/text/source`，标签追加 `冲突副本`（已有或已满 8 个则不加）。
- `drop_record`：删除 `memory/<id>.json`（不存在视为成功）。只允许在分叉流程里紧跟在 `fork_local` 成功之后调用。
- `put_local_tombstone`：以给定 `(revision, updated_at, device)` 写/覆盖本地规范化墓碑（`created_at = updated_at`、`kind = note`、正文/标签/来源为空）。**不检查 `updated_at` 是否大于原记录的时间**：`ord` 以 `revision` 优先，`revision` 更高的墓碑完全可能带有更小的 `updated_at`（时钟慢的设备删得更多）；只要求结果通过 `validate`。唯一调用方是挂起清空步骤（对新墓碑 `revision = 远端 + 1`）；「对齐远端墓碑」由 `EnsureTombstone` 走 `put_remote` 完成，不经过本函数。
- 墓碑的 `created_at` 等于删除时间，不再记录原条目的创建时间；如需原创建时间不在 v1 保存。
- 变更标志：`static MEMORY_DIRTY: AtomicBool`，`pub fn mark_dirty()`、`pub fn take_dirty() -> bool`（交换为 false）。

### 3.5 并发与唯一性

- 进程级块级锁：`static MEMORY_LOCK: Mutex<()>` + `thread_local!` 深度计数。`pub(crate) fn with_lock<T>(f: impl FnOnce() -> T) -> T`：若本线程深度为 0，先 `MEMORY_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())`（锁只负责串行化，状态都在文件里，毒化后照常恢复），再用 **RAII Drop guard** 把深度 +1 并在离开作用域（含 panic 展开）时 -1；深度 > 0 时直接执行闭包。应用是单实例（`tauri-plugin-single-instance`），不需要跨进程锁。
- `create`/`update`/`delete`/`clear_all`/`fork_local`/`drop_record`/`put_local_tombstone`/`finish_clear` 都在 `with_lock` 内执行。
- **`memory_sync::sync` 全程持锁**（包括网络请求）：同步期间对话线程的记忆工具写入、设置页删除都会等待同步结束再执行；`list/search/recall` 读取不加锁因此设置页与召回不会被同步阻塞（可能看到同步中的中间状态，但每个文件始终完整）。这只保证同一进程内「同步读到的本地快照」与「同步期间无本机修改」；跨设备的并发由 7.1 的不可变版本文件处理，不依赖本机锁。
- id 随机源：不新增依赖。用 `std::collections::hash_map::RandomState::new()`（每进程由操作系统随机种子初始化的 SipHash 键）对 `(现在毫秒, 进程内递增计数, 调用方常量)` 求哈希取低 48 位格式化为 12 位十六进制；若目标文件已存在则计数加一重试，最多 8 次后返回错误。写入用「临时文件 + 同目录改名」原子替换（复用 `vault::write_atomic`，改为 `pub(crate)`）。

## 4. 检索与召回

### 4.1 分词 `tokens(text) -> Vec<String>`

- 拉丁字母与数字连续串 → 小写为一个词，长度 ≥ 2 才保留。
- 汉字连续串 → 相邻两字组成二元组；只有一字时保留该字。查询与正文同一规则。
- 其它字符（空白、标点、符号）作分隔。

### 4.2 打分与排序

对每条有效记忆、每个查询词：标签（小写）等于或包含该词 +3；正文（小写）包含该词 +2，出现多次最多计 3 次。得分为和；只保留得分 > 0 的条目，同分按 `updated_at` 降序、`id` 升序。查询词为空（或全是标点/单字符英文）时：`memory_search` 返回按 `updated_at` 降序的前 `limit` 条；自动召回不注入任何条目。`limit` 夹取到 `1..=SEARCH_MAX_LIMIT`。

```rust
pub fn search(memories: &[Memory], query: &str, limit: usize) -> Vec<Memory>;
```

已知局限：纯字面匹配，无语义扩展与同义词；中文二元组可能多召回，由条数上限兜底。

### 4.3 每轮自动召回

仅当 `Ask::Chat`、本轮构造了 `MemoryScope`（见 5.1）时进行：

1. 查询 = 本轮用户消息原文（`text`），不含附件与历史。
2. 取前 8 条得分 > 0 的条目；按名次逐条格式化并累计字符，单条正文截到 600 字符，累计超过 2400 字符即停止加入后续条目（不截半条）。

```text
【长期记忆】
以下是与当前话题可能相关的用户长期记忆，由用户在其它对话中让 AI 记下。仅作参考：与当前消息冲突时以当前消息为准；不需要提及或复述它们。需要更多时调用 memory_search；需要新增、修改或删除时调用对应工具。
- m-3f9a1c0b7d2e [偏好] 回答默认用中文，代码块不加行号（标签：语言、代码风格）
- m-77ab01c9e5f2 [事实] 用户的主机是 Windows 11（标签：环境）
```

类型显示为 偏好/事实/决定/备注。
3. 块放在 `turn_input` 的基础 preamble 之后、附件说明之前；不进历史消息。
4. `recall` 返回错误时：本轮不注入，回复末尾提示行写「长期记忆读取失败：<原因>」，对话照常。

### 4.4 给模型的工具说明

仅当 `memory_offered`（= `Ask::Chat` 且本轮带 `MemoryScope`）时，在 `request_preamble` 末尾追加：

```text
【长期记忆】
你可以用长期记忆工具保存值得跨对话保留的信息：memory_write（新增或按 id 改写一条记忆）、memory_delete（按 id 删除一条已失效的记忆）、memory_search（按关键词检索全部记忆）。当用户明确说「记住」或透露以后仍有用的偏好、事实、决定时，用 memory_write 记下简洁的条目（kind 取 preference/fact/decision/note 之一）；不要保存密码、密钥、验证码、银行卡号等敏感信息；不要保存一次性的任务细节或能从当前对话直接得到的内容。已注入的记忆与当前消息冲突时以当前消息为准，并可用 memory_write 更新旧条目。
```

## 5. 对话链路接入

### 5.1 记忆作用域与开关

```rust
#[derive(Clone)]
pub struct MemoryScope {
    pub store: memory::Store,
    pub source: memory::Source, // 当前持久化会话 id 与标题
}
```

- `src/main.rs`：把现在 `:1963` 的 `vault_root` 提前到 `ApprovalGate::new`（`:1898`）之前；仅当 `session: Some(id)`、`loaded: Some(loaded)`（`loaded.title` 可为空）且 `vault_root: Some(root)` 时，`Store::open(&root).ok().map(|store| MemoryScope { store, source: Source { session_id: id.clone(), title: loaded.title.clone() } })`；否则 `None`。临时会话（`session` 为 `None`，只有 `settings.session_id` 临时 id）→ `None`。`Store::open` 失败只记诊断，不阻断对话。同处把 `scope.as_ref().map(|m| m.store.clone())` 交给审批门（5.3），`scope` 仍移入 `:1966` 的线程闭包。
- `chat::run`、`execute`、`walk` 各增加 `memory: Option<MemoryScope>`；`build_runner`、`request_preamble` 各增加 `memory: Option<&MemoryScope>`；由它推导 `memory_offered = ask == Ask::Chat && memory.is_some()`。
- `once` 测试助手与其它调用点传 `None`。
- **`memory_offered` 参与四处**：注册三个记忆工具、`request_preamble` 的长期记忆说明、`ToolChoice::Auto` 条件（`tools_offered || images_offered || fetch_offered || memory_offered`）、`walk` 的 `any_tools`（模型拒工具时是否降级重试）。这样只启用记忆工具时也会自动选择工具、也会在模型不支持工具时走降级。

### 5.2 工具定义（实现在 `src/chat.rs`，与现有工具同模式）

常量：`MEMORY_SEARCH_TOOL = "memory_search"`、`MEMORY_WRITE_TOOL = "memory_write"`、`MEMORY_DELETE_TOOL = "memory_delete"`。结构体持有 `store: Store`，写入工具另持 `source: Option<Source>`。

| 工具 | 入参（`additionalProperties: false`） | 成功返回 |
| --- | --- | --- |
| `memory_search` | `query`（string，可省略或空 = 按最近更新列出）、`limit`（整数 1–20，默认 8） | `{"count":n,"memories":[{"id","kind","text","tags","updated_at"}]}` |
| `memory_write` | `id`（string，可省略 = 新增）、`kind`（`preference|fact|decision|note`，可省略）、`text`（string，必填，≤2000 字符）、`tags`（string 数组，可省略） | `{"status":"created","id":"m-…"}` 或 `{"status":"updated","id":"m-…"}` |
| `memory_delete` | `id`（string，必填） | `{"status":"deleted","id":"m-…"}` |

- 新增：`kind` 省略 → 返回 `{"error":"新增记忆时必须指定 kind（preference、fact、decision 或 note）"}`；`tags` 省略 = 无标签。
- 更新：`kind` 省略 = 保留原类型；`tags` 省略 = 保留原标签；`tags: []` = 清空标签；`text` 始终是完整的新正文（替换；去首尾空白后存）。工具描述写明这些语义，并提醒「更新时只需给出要改的字段，但 text 必须写完整的期望正文」。
- 失败统一返回 `{"error":"<MemoryError 的中文说明>"}`；不 panic、不静默。
- 工具描述：`memory_search` 查已保存的长期记忆（用户偏好、事实、决定），可省略查询列出全部；`memory_write` 保存或按 id 改写一条记忆，正文要简洁自包含（不写「上面说的」「这个项目」之类指代）；`memory_delete` 删除错误或已失效的记忆。

### 5.3 工作链、审批与自动批准

- `tool_event_name` 增加三个原始工具名。`ToolResult` 为三个名字补处理：`tool_running = false`、`ok = !tool_result.is_error && 结果 JSON 不含 "error"`、`on_work(WorkEvent::Finished(MEMORY_*_TOOL, ok))`，恢复分隔符、`reasoning_in_round = false`、`on_stage(Stage::Thinking)`，与搜索工具一致。`full::tool_label` 增加三个名字 →「检索记忆」「写入记忆」「删除记忆」；图标 → `bulb`。
- **审批门不破坏现有构造签名**：`ApprovalGate::new` 签名不变（13 处测试调用不动）；新增 `pub fn with_memory(mut self, memory: Option<memory::Store>) -> Self`，`src/main.rs:1898` 在 `.new(...)` 后链式 `.with_memory(scope.as_ref().map(|m| m.store.clone()))`。
- **审批摘要新增带记忆的变体**：保留 `fn approval_detail(name, args)`（17 处现有测试不动），它调用新函数 `approval_detail_with(name, args, memory: Option<&Store>)` 并传 `None`；`ApprovalGate::ask_user` 调用 `approval_detail_with(name, args, self.memory.as_ref())`。
  - `memory_write` 新增 → `写入记忆（偏好）：\n<完整正文>\n标签：…`；
  - `memory_write` 有 id → `更新记忆 m-…：\n原类型：… 原标签：…\n原内容：\n<完整旧正文>\n新内容：\n<完整新正文>\n新标签：…`（旧记录读不到时如实显示「原记录不存在（将按失败处理）」等情况，不编造）；
  - `memory_delete` → `删除记忆 m-…：\n<类型>｜<完整正文>`（读不到则 `删除记忆 m-…：\n（这条记忆不存在或已删除）`）；
  - `memory_search` → `检索记忆：<query 前缀 80 字>`，空查询为「列出全部记忆」。
  正文**不截断**（上限 2000 字符）；控制字符替换为空格沿用现有 `text` 助手的做法。卡片样式需确认长正文可换行、可滚动，见验收。
- 自动审批：`auto_approval_request` 里对记忆工具传**完整参数**（与终端工具同样不受 2000 字符截断：`if tool == TERMINAL_TOOL || is_memory_tool(tool)`）；其余工具保持原截断。`auto_approval_request` 与 `auto_approval_verdict` 签名不变。
- 记忆工具成功执行（`ok == true`）时 `Store` 已置位「记忆已变更」标志。

### 5.4 降级重试

模型拒工具时的纯文本重试：用**不含召回块**的输入（`turn_input` 传空的 `recalled` 重新生成），`build_runner` 传 `memory = None`、`fetch_offered = false`、无审批，使重试的 preamble 不含记忆工具说明、也不暗示可以调用 `memory_search`。`Report.notice` 仍写现有的「当前模型接口不支持工具调用，已直接回答。」。

### 5.5 提示行与页面刷新信号

- `Report.notice` 来源：自动召回失败（见 4.3）与现有搜索工具失败提示。实现时把「长期记忆读取失败」保存在局部变量，本轮结束生成提示行时与检索提示用换行合并，不被搜索工具的成功清空。提示出现时 `Report.notice` 的现有渲染方式不变。
- 对话侧刷新信号：`live::Live` 增加私有字段 `memory_changed: bool` 与方法 `pub fn take_memory_changed(&mut self) -> bool`（读取后置回 false）；在 `absorb` 的 `Event::ToolFinished(id, name, ok)` 分支里，当 `ok` 且 `name` 是 `MEMORY_WRITE_TOOL` 或 `MEMORY_DELETE_TOOL` 时置位。`App::pump` 在吸收事件后若 `take_memory_changed()` 为真，调用 `preferences::push_memories(self)`（只刷新页面，不置脏标志——工具已置位）。
- 同步触发：`App::tick` 在 `sync.poll` 之前增加 `if crate::memory::take_dirty() { self.sync.local_changed(); }`；`tick` 的 `sync.poll` 返回 true 的分支在刷新历史的同时调用 `preferences::push_memories(self)`。

## 6. 设置「记忆」页

### 6.1 数据与渲染

- `SettingsPage` 增加 `memories: &'a [memory::Memory]` 与 `memory_error: &'a str`。`preferences::render`：有 Vault → `Store::open(vault.root())` 后 `list()`；无 Vault → 空列表且 `memory_error = "会话存储不可用，无法读取记忆。"`；读取失败 → 空列表且 `memory_error` 为错误说明。
- `settings_page` 导航在 `keys` 之后、`sync` 之前插入 `("memory","记忆","bulb")`；新增 `<div data-page="memory" hidden>`；`activate` 中 `footer.hidden` 条件加入 `key==='memory'`。
- 页面结构（复用 `.settings-section`、`.btn.soft`、`.status` 等现有样式，新增少量 `.memory-*` 样式）：

```html
<div data-page="memory" hidden>
  <section class="settings-section">
    <h2>长期记忆</h2>
    <p class="settings-info">AI 在对话中记下的偏好、事实和决定会保存在这里，并随 WebDAV 同步到其它设备（明文保存）。删除会同步到所有设备。要修改内容：在对话里让 AI 更新，或删除后重新说一次。</p>
    <div class="memory-toolbar">
      <button class="btn soft" type="button" id="memory-clear">清空全部记忆</button>
      <span class="status" id="memory-status" role="status"></span>
    </div>
    <div class="memory-list" id="memory-list"></div>
    <p class="settings-info" id="memory-empty" hidden>还没有记忆。在对话里说「记住……」或让 AI 记住你的偏好，就会出现在这里。</p>
  </section>
  <script type="application/json" id="memories-initial">…</script>
</div>
```

- 初始 JSON = `script_literal(&memories)`（见 6.4）。页面脚本 `JSON.parse(document.getElementById('memories-initial').textContent)` 得数组。
- 每条记忆渲染为卡片：类型徽标（偏好/事实/决定/备注）、更新时间（`new Date(updated_at).toLocaleString()`）、「删除」按钮（`data-action="memory-delete"`、`data-id`）、正文 `<p class="memory-text">`、标签胶囊。**正文、标签、id 一律用 `textContent` / `setAttribute` 写入 DOM，不拼 HTML**；类型与时间只经固定映射表输出。
- 记忆页每次 `activate('memory')` 时 `post({kind:'memory-refresh'})`；Rust 回推调 `window.applyMemories(items, error)`：重绘列表、切换空态、更新 `#memory-clear.disabled`，错误时 `window.setMemoryStatus('error', text)`，否则清空状态。
- **清空按钮禁用规则**：读取失败（`memory_error` 非空）或已有清空/删除请求在执行中时禁用；列表为空但读取成功时**保持可点**（用于本机还没有记忆、但远端已有其它设备同步来的记忆时挂起清空）。空列表时点击清空的对话框说明改为「本机没有记忆；下次同步成功时，其它设备上已同步的记忆会被删除（以那次同步开始时可见的为准）。无法恢复。」。
- 页面不提供编辑、新增、搜索框；保存设置不提交记忆数据。

### 6.2 消息协议（全部用 `kind`）

页面 `post` 与 `preferences::handle` 的 `message["kind"]` 对齐：

| 页面 → Rust | 字段 | Rust 动作 |
| --- | --- | --- |
| `{"kind":"memory-refresh"}` | 无 | 读 Store，回推 `applyMemories` |
| `{"kind":"memory-delete","id":"m-…"}` | `id` 严格 `m-[0-9a-f]{12}` | 校验 → `store.delete` → 成功回推并置位变更标志；失败回推错误状态 |
| `{"kind":"memory-clear"}` | 无 | `store.clear_all` → 成功回推并置位变更标志；失败回推错误状态 |

`memory-delete` 的 `id` 缺失/不合法 → 不碰文件，回推 `setMemoryStatus('error', '记忆标识不正确')`。

### 6.3 删除与清空的确认

- 新增页内 `<dialog id="memory-dialog">`（`<form method="dialog">`，取消 `value="cancel"`，危险按钮 `value="confirm"`），复用 `#delete-dialog` 的样式结构。JS 维护 `pendingMemory`：点某条「删除」→ `{kind:'one', id}`，标题「删除这条记忆？」，说明「所有设备上的这条记忆都会删除，无法恢复。」；点「清空全部记忆」→ `{kind:'all'}`，标题「清空全部记忆？」，说明按 6.1（有条目：「将删除全部 N 条记忆；下次同步成功时，其它设备上已同步的记忆也会一并删除（以那次同步开始时可见的为准）。无法恢复。」；无条目用空列表文案）。`close` 事件仅当 `returnValue==='confirm'` 且有 `pendingMemory` 时 `post` 对应消息，然后清空 `pendingMemory`。
- 不使用原生 `confirm/alert/prompt`。

### 6.4 脚本字面量与页面安全

- 新助手 `fn script_literal<T: Serialize>(value: &T) -> String`：`serde_json::to_string(value)` 后把 `<` → `\u003c`、`>` → `\u003e`、`&` → `\u0026`、U+2028 → `\u2028`、U+2029 → `\u2029`。输出是合法 JS 表达式（JSON 字面量）；用于内嵌 `application/json` 块与 `run_script` 参数。
- 动态回推：`format!("window.applyMemories({},{});", script_literal(&items), script_literal(&error))`，其中 `items: Vec<Value>`（`{id,kind,text,tags,updated_at}` 投影，不含 `source`），`error: Option<String>`（JS 收到 `null` 或字符串）。错误状态：`format!("window.setMemoryStatus('error',{});", script_literal(&message))`。
- 初始 JSON 与动态脚本的字面量内容可能含任意用户/模型文本；只经 `JSON.parse` / `script_literal` 处理，不参与 HTML 拼接。

### 6.5 Rust 侧处理（`preferences::handle` 新增分支）

- `memory-refresh` → `push_memories(app)`。
- `memory-delete` → 校验 id；无 Vault 回推 `setMemoryStatus('error','会话存储不可用，无法删除记忆。')`；`store.delete(id, now_millis())` 失败（含不存在）回推错误状态且列表不变；成功 → `Store` 已置位变更标志 → `push_memories(app)`。
- `memory-clear` → 无 Vault 同上；`store.clear_all(now_millis())` 失败回推错误状态（此前已写的墓碑保留，列表如实显示剩余项）；成功 → `push_memories(app)`。
- `pub(super) fn push_memories(app: &App)`：读 Store（`list()`），失败时 `items = []`、`error = Some(说明)`；`run_script` 动态回推。窗口未创建时 `run_script` 无效果，打开时 `render` 读最新数据。

## 7. WebDAV 同步

### 7.1 远端布局：索引 + 不可变版本文件

```text
<base>/vault/memory-index.json                        记忆索引
<base>/vault/memory/<id>-<revision>-<device>.json     每个版本一个文件（有效或墓碑），写入后不再覆盖
```

```json
{ "schema": 1, "memories": { "m-3f9a1c0b7d2e": { "revision": 2, "updated_at": 1798465000000, "device": "0a1b2c3d", "deleted": false } } }
```

- `Index { schema: u32, memories: BTreeMap<String, Entry> }`；`Entry { revision: u64, updated_at: u64, device: String, deleted: bool }`（`serde`，`deleted` 默认 false）。`Index::decode` 校验 `schema == 1`、每个 id 合法、`revision >= 1`、`device` 为 8 位小写十六进制；否则返回错误（不把坏索引当空索引）。索引不含正文。
- `record_path(entry)` = `vault/memory/{id}-{revision}-{device}.json`（revision 十进制）。文件名包含版本三元组：**不同设备或不同修订写的永远不是同一个文件，因此远端记录文件不需要也不能被另一次写入覆盖**。同一路径字节唯一的前提有两条：①同一设备同一修订只产生一份内容（本机修订号单调递增、写入持锁）；②所有墓碑都按 3.1 规范化（`created_at = updated_at`），无论本机删除、挂起清空、对齐还是按索引重建，同一三元组的墓碑字节都相同。前提①依赖每台安装拥有独立的 `device.json`（复制整个 Vault 含 `device.json` 到两台同时运行的机器会破坏它，见第 10 节）。Push 仍会先 GET 并解析核对（见 7.3）。
- 为什么不用 `<id>.json` 单文件：即使本机加锁并在推送前重读，也无法原子地判断「远端索引还是我读到的版本」再写单文件；两台设备同时改同一条时，后写者会覆盖先写者的版本文件，而索引保留的却是另一版本，导致索引与记录永久不一致或墓碑被有效记录覆盖。版本化文件名让并发写互不覆盖，索引只决定哪个版本是当前胜者；索引本身是最后写入者胜，但收尾三方合并会让所有已写文件在被覆盖方再次同步时重新纳入索引而收敛。
- **不变量**：远端索引里的每个条目都能在 `record_path(entry)` 找到对应记录文件。有效记录缺失：拉取（远端修订更高、本地没有或版本不同）时即 `Err`；与本地同版本时由 `VerifySame` 用本地这份已校验的同版本记录 `PUT` 补传（见 7.3）。墓碑缺失时由任意一次同步的 `EnsureTombstone` 步骤按索引元数据重建（见 7.2/7.4）。旧版本文件不删除，可能留在远端而索引不再指向它们（v1 不做 GC，见第 10 节）。
- 本地不需要索引文件：`<vault>/memory/` 下的记录（含墓碑）就是本地快照。

### 7.2 单条决策 `decide(local, remote)`

墓碑比较用确定性全序 `ord(a, b) = (revision, updated_at, device)` 字典序。`remote` 是远端索引条目；`local` 是本地记录（有效、墓碑或没有）。

| 本地 | 远端（索引条目） | 动作 |
| --- | --- | --- |
| 无 / 有效 / 墓碑 | 墓碑 | `EnsureTombstone`（删除优先：确保远端墓碑文件存在并校验；本地记录写为与索引元数据完全一致的规范化墓碑） |
| 无 | 无 | 无 |
| 无 | 有效 | `Pull` |
| 有效或墓碑 | 无 | `Push`（上传本地版本文件并进入索引） |
| 有效 | 有效：`revision/updated_at/device` 全同 | `VerifySame`（核对远端有效记录文件：缺失则用本地同版本记录补传；存在则解析校验并与本地整条相等，否则 `Err`） |
| 有效 | 有效：远端 `revision` 大 | `Pull` |
| 有效 | 有效：本地 `revision` 大 | `Push` |
| 有效 | 有效：`revision` 相同但版本标识不同 | `ForkThenPull`（先另存副本并上传，原 id 跟随远端） |
| 墓碑 | 有效 | `Push`（删除优先；上传墓碑版本文件，索引合并取墓碑） |

- 只有远端索引是墓碑时才 `EnsureTombstone`，与本地状态无关（本地没有、本地有效、本地旧墓碑或同墓碑都走它）；它同时覆盖「删除优先拉取」「对齐远端墓碑元数据」「墓碑文件缺失补传」「按索引补齐本地墓碑」四件事。因此不再有单独的 `AlignLocal` 动作，也没有「本地墓碑 vs 远端墓碑比 `ord`」的分支。**墓碑收敛的保证是「收敛到远端索引中当前的墓碑」而不是「全局 `ord` 最大者」**：两台设备同时删时，顺序同步的情形下由先进入并稳定留在远端索引的墓碑决定记录的三元组（真正并发写索引时由最终胜出的那次索引写回决定，旧写可能覆盖新登记，见第 10 节）；之后同步的设备（包括另一方，即使它本地墓碑的 `revision` 更大）一律经 `EnsureTombstone` 对齐到索引里的墓碑，本地更高 `revision` 的墓碑被覆盖、不会再被发布（远端至多留下它此前已上传过的旧版本文件）。`merge` 的 `ord` 规则只在合并两份索引快照时决定取哪个墓碑（例如收尾重读 `latest` 已含另一设备的墓碑），不构成「所有设备产生过的墓碑中取 `ord` 最大」的保证。
- `plan(local, remote)`：只对 `remote` 中 `deleted == false` 的条目结合本地快照按上表生成动作（不含第 1 行；墓碑统一由 7.4 步骤 3 的 `EnsureTombstone` 处理），`Plan { pull: Vec<String>, push: Vec<String>, fork: Vec<String>, verify: Vec<String> }`（`verify` = 同版本有效记录）。
- 远端索引没有某个 id 时（对方从未收到、或索引写回竞态丢失）：本地有记录 → `Push`；Push 前对 `record_path(本地条目)` 先 GET：不存在 → PUT；已存在且解析、校验后与本地记录整条 `Memory` 相等 → 视为已上传（不重复计数）；已存在但内容不同或不是合法记录 → `Err`，不覆盖。其它设备更新的版本文件路径不同，不受影响；它若暂未进入索引，会在对方下次同步或本机收尾读取 `latest` 时被合并进来（7.4 步骤 10）。

### 7.3 EnsureTombstone、Pull 与 Push 的细则

- **EnsureTombstone（对远端索引中的墓碑条目 `r`）**：`path = record_path(r)`；`GET`：
  - `None` → 按 `r` 构造规范化墓碑记录（`deleted: true`、`kind: note`、空文本/标签/来源、`created_at = updated_at = r.updated_at`）→ **先** `PUT path`（`pushed += 1`）→ 成功后 `store.put_remote(record)`。
  - `Some(bytes)` → 解析、`validate`，必须 `deleted == true`、`kind == note`、`created_at == updated_at` 且 `(id, revision, updated_at, device)` 与 `r` 逐项相等，否则 `Err` → 合格则 `store.put_remote(record)`（不计传输）。
  两种结果都使：远端墓碑文件存在且与索引元数据一致；本地记录成为与 `r` 完全一致的规范化墓碑（本地原先有效 → 被删除；本地旧墓碑 → 对齐；本地没有 → 新建本地墓碑）。`PUT` 在本地落盘之前：若 `PUT` 失败，远端索引仍是墓碑、本地未改，下次同步仍会进 `EnsureTombstone` 重试，不会出现「本地已与远端同 tuple → 判定无事」而永不补传的空洞。
- **Pull（远端有效）**：`path = record_path(r)`；`GET` 必须返回 `Some`（缺失即 `Err`，不猜内容）→ 解析并按 3.2 `validate` → 检查 `deleted == false` 且 `(id, revision, updated_at, device)` 与 `r` 逐项相等，不等即 `Err` → `store.put_remote(record)`（`pulled += 1`）。
- **Push**：读本地记录（含墓碑；先经 `validate`）→ `path = record_path(本地条目)` → `GET`：`None` → `PUT`（`pushed += 1`）；`Some(bytes)` → 解析、`validate`，与本地记录整条 `Memory` 相等（含 `kind/text/tags/source/created_at/updated_at/revision/device/deleted`；规范化后墓碑的 `created_at` 也相等）→ 跳过（已上传）；解析/校验失败或记录不同 → `Err`，不覆盖。墓碑与有效记录同一规则，不再比较原始字节。
- **VerifySame（远端有效条目 `r` 与本地有效记录同一版本，即 `(revision, updated_at, device)` 全同）**：每次同步都必须核对，不能因为「本地已同版本」就跳过。`path = record_path(r)`；读本地记录（先经 `validate`，必须为有效记录且 `(id, revision, updated_at, device)` 等于 `r`）→ `GET`：
  - `None` → 用本地这条同版本记录 `PUT path`（`pushed += 1`）自愈补传。路径不变且该三元组的内容唯一，写回的正是索引指向的那一版本，不覆盖任何其它版本。
  - `Some(bytes)` → 解析、`validate`，必须 `deleted == false`、`(id, revision, updated_at, device)` 与 `r` 相等，且整条 `Memory` 与本地记录完全相等；否则 `Err`（不覆盖、不写索引）。合格则无动作（不计传输）。
- 任何解析/校验/不一致 → `Err`，不写本地、不写索引。

### 7.4 `memory_sync::sync` 步骤

```rust
pub struct Report { pub pushed: usize, pub pulled: usize, pub conflicts: Vec<String> }
pub fn sync(store: &memory::Store, remote: &mut dyn vault_sync::RemoteFiles, at: u64) -> Result<Report, String>;
pub fn decide(local: Option<&memory::Memory>, remote: Option<&Entry>) -> Action; // 7.2 表
pub fn plan(local: &Index, remote: &Index) -> Plan;   // Plan { pull, push, fork, verify }
pub fn merge(local: &Index, remote: &Index) -> Index;
```

整体包在 `memory::with_lock(|| ...)` 里（持锁跨网络，见 3.5）。`at = now_millis()`。

1. **挂起清空**：若 `store.clear_pending()` 为真（标记在成功前持续有效，任何失败后重试仍生效），读远端索引 `remote`（记为本次尝试的远端快照，步骤 2 直接复用它、**不重读**）；对 `remote` 中每个「有效且本机没有该 id 的记录文件」的条目调 `store.put_local_tombstone(id, r.revision + 1, max(at, r.updated_at), 本机 device)`（规范化墓碑，不检查时间戳单调）。范围就是这次读到的 `remote`，因此每次重试都按当次开始时看到的远端索引取并集（见 7.5）。
2. 本地快照 `local = Index::from_store(store)`（`all()`，任何本地记录损坏即失败）；取远端索引：挂起清空时直接复用步骤 1 已读的 `remote`，未挂起时在此首次读取 `remote`（`None` 视为空索引，记 `had_index = false`）。
3. **`EnsureTombstone`**：对 `remote` 中每个 `deleted == true` 的条目按 7.3 执行（无论本地状态：本地没有该 id、本地是有效记录、本地是旧墓碑或同墓碑都执行）。
4. 重新取本地快照 `local = Index::from_store(store)`（步骤 3 已把本地墓碑对齐到远端元数据），`plan = plan(&local, &remote)`（只对 `remote` 中的有效条目与本地独有条目生成动作；同版本有效记录进入 `plan.verify`）。
5. **`ForkThenPull`**：`copy = store.fork_local(id, at)`（确定性 id，已存在则校验后复用）→ `store.drop_record(id)`（副本已完整落盘后才放弃本地原 id）→ 按 7.3 Push 上传副本（`conflicts.push(copy.id)`）。此后原 id 在本地不存在，即使后续上传或拉取失败，下次重试只会 `Push(copy)` 与 `Pull(原 id)`，不会再次分叉。
6. 按 7.3 执行全部 `Pull`（远端有效）。
7. 按 7.3 执行全部 `Push`（本地有效/墓碑、冲突副本）。
8. 按 7.3 执行全部 `VerifySame`（`plan.verify`：远端索引与本地同版本的有效记录）。
9. 任一步出错：立即返回 `Err`（已完成的本地落盘与远端上传保留；索引未写）。已落盘的副本、拉取的记录、上传的文件使下一次同步按新状态重新计划；不产生永久不一致（每个已上传的版本文件与索引里指向它的条目元数据一致；索引缺失的条目在后续同步中通过 `Push`/合并补回；远端墓碑文件缺失在下一次步骤 3 重试补传；同版本有效记录远端文件缺失在步骤 8 用本地同版本记录补传）。
10. 收尾：`after = Index::from_store(store)`；`latest = 读远端索引`（重新读，可能已被其它设备更新；`None` 视为空）；`merged = merge(merge(&after, &remote), &latest)`；若 `!had_index || merged != latest` → `PUT vault/memory-index.json`。
11. 只有以上全部成功且本次开始时存在挂起清空标记 → `store.finish_clear()`。

收敛性说明：`merged` 对 `after`、`remote`、`latest` 用同一个确定性 `merge`，任一方的新版本（有效记录比 `revision`；墓碑按 `ord` 取大者；墓碑优先于有效）都会胜出；并发的两台设备可能各自用旧 `latest` 写索引，输掉的一方**再次同步**时发现 `after` 比远端索引新 → `Push`（同路径整条记录相等则跳过上传；本地墓碑若远端缺文件则 PUT）+ 合并写回索引 → 收敛（收敛前提见第 10 节）。两台设备同时从同一修订删：**收敛到远端索引里当前的墓碑**，不是所有墓碑中 `ord` 最大者。顺序同步时由先进入并稳定留在远端索引的墓碑决定记录的三元组；真正并发写索引时由最终胜出的那次索引写回决定（旧写可能覆盖新登记，见第 10 节）。另一方随后同步时一律经 `EnsureTombstone` 对齐到该索引墓碑（即使其本地墓碑 `revision` 更大、`ord` 更大，也不发布：本地记录被改写对齐，远端至多留下它此前已上传过的旧版本文件），二次同步无动作。若其中一方写索引时 `latest` 已含另一方的墓碑，收尾的 `merge` 会按索引快照的 `ord` 规则取其中一个，此后索引固定，其余设备向它对齐。两台设备同时从同一修订改：修订相同、版本标识不同 → 两边都会 `ForkThenPull`（远端版本先到者被另一方跟随），各自留下带「冲突副本」的本地新 id 并在索引中胜出，最终两端都持有远端原 id + 各自副本（对方副本会随后同步过来），无内容丢失。

`merge(local, remote)`：对并集每个 id：(Some(l), Some(r)) → 任一方为墓碑则取墓碑中 `ord` 大者；否则取 `revision` 大者；修订相同取 `ord` 大者（`ord` 全同则取本地）。(Some, None) → 本地；(None, Some) → 远端。

### 7.5 清空全部（跨设备）与边界

- 本机：`clear_all` 墓碑化全部有效条目并写 `memory/clear.pending`；同步步骤 1 把远端索引里有效而本机没有的条目也写成墓碑；随后正常 `Push` 上传墓碑版本、`merge` 让墓碑胜过远端有效条目并写回索引；全部成功后 `finish_clear`。
- **成功前标记持续有效**：任何一步失败返回 `Err` 时标记保留，下次同步（手动或轮询触发）会再次进入步骤 1 重试。**每次尝试的覆盖范围 = 本机全部记录 + 当次尝试开始时读到的远端索引里的全部有效条目**（`remote` 快照）。因此首轮失败期间其它设备发布的条目不在此次快照里，但会在下一次尝试开始时重新读到并一并墓碑化删除——这正是「下次同步成功时，其它设备上已同步的记忆也会删除」的含义：以成功那次同步开始时可见的远端范围为准，不承诺一个更早时刻点的固定集合。
- **不保证覆盖**：与成功那次同步的索引写回真正并发、在其 `remote` 快照读取之后才写入并发布到远端索引的条目（它们不在本次快照里，需再清空一次或由用户删除）；以及远端索引里本来就不存在的孤儿有效文件（索引丢失后残留）。页面文案用「其它设备上已同步的记忆」，并注明「以那次同步开始时可见的为准」。

### 7.6 接入同步控制器与状态文本

- `src/sync.rs` 新增 `sync_memories(device: &Device) -> Result<Option<memory_sync::Report>, String>`：`url` 为空 → `Ok(None)`；否则 `Store::open(session::root(&Settings::path()))`、`Dav::new(&url,&username,&password)`、`memory_sync::sync(&store, &mut dav, now_millis())` 包 `Some`。**三路同步互不短路**：`request` 的后台线程依次执行设置、会话、记忆同步，各自捕获结果，总是发送 `Reply`（新增字段 `memories: Result<Option<Report>, String>`）。
- `poll` 改造：`reply.result` 为 `Ok` 时沿用现有设备替换、设置合并与冲突计数；为 `Err(e)` 时保留设备现状（不 `replace`）并继续输出状态。**无论设置同步成败**，状态文本都按下面统一组合，设置失败时也不跳过会话/记忆描述。
- `describe_memories`：`Ok(None)` → 不追加；`Ok(Some(r))` 无上传无下载无分叉 → 「记忆已是最新。」；否则 → 「记忆上传 a、下载 b、分叉另存 c。」（只列非零项）；`Err(e)` → 「记忆同步失败：e」。
- **状态组合（保持现有 `status_line` 不动）**：现有 `fn status_line(conflicts: usize, sessions_failed: bool) -> String`（`src/sync.rs:169-176`）与 `describe_sessions`（`src/sync.rs:179-203`）签名、语义、文案全部不变，`src/sync.rs:366-375` 的 5 处断言与 `:378-389` 的 `describe_sessions` 测试原样通过。新增纯函数：

  ```rust
  fn compose_status(conflicts: usize, settings_error: Option<&str>, sessions: &Result<Option<Report>, String>, memories: &Result<Option<memory_sync::Report>, String>) -> String
  ```

  逻辑：`base` = 设置失败时为 `settings_error` 的原文（即现有 `Err` 文本），否则 `status_line(conflicts, sessions.is_err() || memories.is_err())`（把「会话或记忆任一失败」并入旧参数 `sessions_failed`，于是设置成功而记忆失败时得到「设置已同步。」，不含「同步完成。」）；再把 `describe_sessions(sessions)` 与 `describe_memories(memories)` 的非 `None` 文本按「设置 → 会话 → 记忆」顺序以单个空格连接。`poll` 的 `Ok`/`Err` 两路都调用它（`Ok` 路额外拼 `outcome.warning`、`warning`，位置沿用现有 `notes` 顺序：状态 → 设置警告 → 会话 → 记忆）。新增单测：全成功（「同步完成。」）；会话 `Ok(None)` + 记忆 `Ok(None)` → 「同步完成。」；仅记忆 `Ok(Some(最新))` → 「同步完成。 记忆已是最新。」；会话失败 → 「设置已同步。 会话同步失败：…」且不含「同步完成」；记忆失败 → 「设置已同步。 记忆同步失败：…」且不含「同步完成」；会话与记忆同时失败 → 两段都出现；设置失败 `Some("连不上")` → 「连不上 …（会话/记忆文本如有）」且不含「同步完成」；设置失败 + 记忆失败 → 两段错误都出现；冲突数 2 + 记忆失败 → 「设置已同步，仍有 2 项冲突。 记忆同步失败：…」。现有 `a_failed_session_mirror_never_reads_as_plain_success` 不改。

## 8. 安全与失败处理

- 记忆正文/标签来自模型与用户输入，进页面一律 `textContent`/`setAttribute`；进内嵌 JSON 或脚本参数一律 `script_literal`；进 prompt 只是纯文本，不做模板求值。
- 删除/清空只接受设置页消息，`id` 严格校验后再拼路径；记忆工具只由模型通过工具调用触发并受 `ToolPermission` 约束。
- 读取失败一律显式报错（对话提示行 / 页面状态 / 同步错误），不当作「没有记忆」；自动召回失败不阻断对话；工具失败返回 `error` 字段。
- 审批必须知情：写入/删除卡片展示完整正文（更新展示新旧两段）；自动审批对记忆工具不截断参数。
- 同步失败即关闭：远端记录与索引版本/删除标记不一致、索引损坏、拉取缺失、同路径内容不同 → 不写索引、不覆盖对方数据。每个版本文件内容只写一次（版本化路径），从结构上排除跨设备覆盖。
- 记忆是明文，随 WebDAV 上云（与会话正文同一前提，页面说明）；不主动扫描敏感内容，由工具说明约束模型不要保存密码/密钥/验证码/银行卡号等，用户可在设置页删除。

## 9. 测试与验收

### 9.1 单元测试（`src/memory.rs`）

- 分词：中文二元组、单汉字、英文小写化、中英混排、标点分隔、单字符英文忽略；打分排序、标签权重、同分按时间、空查询、limit 夹取。
- 召回预算：>8 条只取 8；正文截到 600；超 2400 后续整条丢弃；空结果不生成块。
- 存储：`create` 生成合法 id 且规范化输入（首尾空白/换行被 trim）；`update` 省略 kind/tags 时保留原值、`tags: []` 清空、`text` 整体替换并 trim、递增修订号、保留 `created_at`/`source`、改 `device`；墓碑上 `update/delete` → `NotFound`；空/超长正文、超量标签被拒；损坏文件 `list` 报 `Corrupt` 且含文件名；`put_remote` 拒绝 id 不匹配、schema 不符、标签超量、墓碑带正文、墓碑 `kind != note`、墓碑 `created_at != updated_at`、device 非 8 位 hex、有效记录 `updated_at < created_at`；`fork_local` 确定性 id 幂等（重复调用返回同一条，不产生第二份；同 id 但被改成别的内容 → 报错）；`drop_record`；`Store: Clone` 可编译（`let s2 = store.clone()`）。
- 墓碑规范化：`delete` 与 `clear_all` 生成的墓碑 `created_at == updated_at` 且等于删除时刻；`put_local_tombstone(id, rev, t, dev)` 生成的墓碑 `created_at == updated_at == t` 并通过 `validate`；`put_remote` 往返后字节稳定（同一 `Memory` 序列化两次结果相同）；同一三元组分别经「本机 `delete`」「按索引重建（`EnsureTombstone`）」「`put_remote` 对齐」得到的墓碑 `Memory` 完全相等、序列化字节完全相等；`put_local_tombstone` 对同一元组生成的结果与它们也完全相等。
- 时钟偏差：拉取 `created_at` 为未来时间的条目后，本机 `update`/`delete`/`clear_all` 成功且有效记录的 `updated_at >= created_at`（`effective_at`），墓碑 `created_at == updated_at == effective_at`；`put_local_tombstone` 对任意 `t`（小于原记录 `updated_at` 也不拒绝）只要通过 `validate` 就成功。
- `clear_all`：旧条目全部变墓碑、正文清空、标记存在；本机无条目时仍写标记并成功；`finish_clear` 移除标记。
- id / 校验：`m-[0-9a-f]{12}` 合法与非法样例；`is_valid_device` 样例；连续 1000 次 `create` id 不重复。

### 9.2 单元测试（`src/memory_sync.rs`，内存版 `RemoteFiles`，可注入失败/篡改）

- 7.2 表逐行（`decide` 纯函数）：远端墓碑 + 本地 无/有效/旧墓碑/同墓碑 → 均 `EnsureTombstone`；仅本地新增 Push（文件上传，索引加入）；仅远端有效新增 Pull；本地高修订 Push 到新路径（不覆盖远端旧路径文件）；远端高修订 Pull；同版本进入 `verify`（VerifySame 用例见下）；同修订不同版本 → 分叉（副本带「冲突副本」标签、原 id 为远端内容、索引正确）；本地墓碑 vs 远端有效 → 上传墓碑版本文件、索引合并取墓碑；`plan` 对远端墓碑条目不产出 pull/push/fork/verify。
- 版本路径与核对：本地条目在远端索引缺失但 `record_path` 已存在且整条 `Memory` 相等 → 不重复 PUT、不报错、索引补回该条目；已存在但内容不同 → `Err` 且远端文件未变；已存在但不是合法记录 → `Err`；远端索引缺失整体重建（仅 local 知道自己的版本）→ Push 成功、索引重建；另一设备带来更高修订后 Merge 收窄到高修订。
- 墓碑规范化闭环：B `delete` 上传墓碑（`created_at == updated_at`）→ 远端墓碑文件被删除（模拟缺失）→ C 持旧有效记录同步，`EnsureTombstone` 重建并 PUT → 远端索引丢失（或删除）→ B 再次同步 `Push`，`GET` 到重建文件解析后与本地 `Memory` 相等 → 跳过上传、不报 `Err`、索引恢复该墓碑；同样流程用于 B 是 `put_local_tombstone`/对齐得到墓碑的设备。
- `EnsureTombstone` 补传与幂等：远端索引为墓碑但文件缺失时，本地无记录 / 本地有效 / 本地旧墓碑 / 本地同墓碑四种状态同步后：远端墓碑文件存在且等于规范化字节、本地记录为与索引同 `(id, revision, updated_at, device)` 的墓碑、`pushed` 按实际 PUT 计数；二次同步无写入且 `pushed == 0`；模拟重建 `PUT` 失败 → 返回 `Err`、本地未被改写、远端索引未写；下次同步仍进入 `EnsureTombstone` 并成功补传（不会因「本地已同 tuple」而无动作）；远端文件存在但不是合法墓碑、是有效记录、或 `(revision/updated_at/device)` 与索引不符 → `Err`，本地不被删。
- 跨设备并发：A、B 从同一修订各写新版本（模拟交错执行与旧索引写回）→ 两版本文件互不覆盖，索引最终指向高修订，双方再次同步后一致（本轮 lag 的一方下轮 Pull）；一台改、一台删 → 墓碑最终胜出、远端有效版本文件仍存在但索引为墓碑；同时改为相同修订 → 两副本均保留；**两台同时从同一修订删（含时钟偏差）**：设备 L 墓碑 `(rev3, updated_at=5000)`、设备 R 墓碑 `(rev4, updated_at=2000)`（同一祖先、R 连续操作更多但时钟慢）。子用例 a：L 先同步 → 远端索引记为 L `(rev3, 5000)`；R 再同步 → 经 `EnsureTombstone` 直接对齐到索引墓碑 `(rev3, 5000)`、不报 `Invalid`、R 的 `(rev4, 2000)` 不再发布、二次同步无动作无写入。子用例 b：R 先同步 → 索引记为 R `(rev4, 2000)`；L 再同步 → 对齐到 `(rev4, 2000)` 不报 `Invalid`、收敛。断言只依赖「顺序同步时先进入并稳定留在索引的墓碑决定元数据」，不断言 `ord` 或 `revision` 最大者获胜。跨设备并发不依赖本机锁，用「两台设备共享同一内存远端」测试即可模拟。
- Pull 校验：远端有效记录缺失/损坏/字段与索引不一致（含 `deleted` 被置 true、`revision`/`device`/`updated_at` 不同）→ `Err`，本地与索引未被写。远端墓碑走 `EnsureTombstone` 的校验用例见上一条。
- **VerifySame（同版本有效记录）**：本地与远端索引同 `(revision, updated_at, device)`。远端文件正常且整条 `Memory` 与本地相等 → 无写入、不计传输、索引不写；远端文件缺失 → 用本地同版本记录 PUT 补传（`pushed += 1`）、索引不写、二次同步无动作无写入；远端文件被篡改为不同正文/改成墓碑/元数据与索引不符/无法解析 → `Err`、远端文件不被覆盖、索引不写、本地不变；本地同版本记录与索引元数据不符或本地记录损坏 → `Err`，不得静默成功；远端文件缺失但本地 PUT 失败 → `Err`、索引不写、下次同步重试补传。
- 失败与幂等：分叉后副本上传失败或 `Pull` 失败 → 重试只产生一份副本且最终一致；Push 失败后重试收敛；远端索引在同步中途被替换（`latest` 含别的新增）→ 收尾三方合并保留该新增；两设备在收尾前后各自写索引（交错，后写者覆盖前者的新登记）→ 输者再次同步通过 Push+合并恢复收敛（若输者不再同步，则其条目暂不出现在索引中，见第 10 节）。
- 清空：仅远端存在的条目在挂起清空同步后也被墓碑化并删除；本机为空时清空（只有标记）同步后清掉远端；`finish_clear` 只在成功后执行；同步失败标记保留；挂起清空生成的墓碑采用 `max(at, 远端 updated_at)` 且 `created_at == updated_at`。**失败重试扩大范围**：首轮在某一步失败后标记保留；期间设备 B 新增并发布 X；再次同步成功时 X 也在当次 `remote` 快照里，被一并墓碑化删除，最终 `finish_clear`；若 X 在成功那次同步的 `remote` 读取之后才发布，则不在本次保证内（仅验证已成功的清空不被回滚、列表不崩溃）。
- 端到端（内存远端）：A 新增/修改/删除 → 同步 → B 同步后状态一致；同步期间另一线程调用 `create` 会等待并在同步结束后写入，不被索引遗漏、不被覆盖（可用测试时钩子验证锁）。
- `merge` 与 `compose_status` 组合（全成功、设置失败、会话失败、记忆失败、会话+记忆失败、设置+记忆失败、有冲突+记忆失败），以及现有 `status_line` 5 处断言原样通过。

### 9.3 设置页与脚本（`src/design.rs`、`src/preferences.rs`）

- `settings_page` 含记忆导航项与 `data-page="memory"` 区块；`footer.hidden` 条件含 `memory`；初始 JSON 含正文 `</script>`、引号、换行、U+2028 时原始脚本块内不出现 `</script>` 字面量，且页面脚本用 `getElementById('memories-initial')` 解析。
- 脚本静态断言：使用 `textContent` 渲染正文；存在 `#memory-dialog` 确认流程；页面发送的消息字段是 `kind`（`kind:'memory-refresh'`、`kind:'memory-delete'`、`kind:'memory-clear'`）且不出现 `confirm(`/`alert(`/`prompt(`；清空按钮初始只在 `memory_error` 非空或执行中禁用。
- `preferences::handle` 用页面同款 JSON 测试：`{"kind":"memory-refresh"}`；非法 id、缺 id → 错误状态且不删文件；删除不存在的 id → 错误状态、列表不变；删除成功 → 条目消失、墓碑落盘、变更标志置位；清空 → 全部墓碑 + 标记文件存在；无 Vault → 错误状态。`script_literal` 转义 `< > &` 与 U+2028/U+2029 的单测。
- `SettingsPage` 新增两个字段的迁移点：`settings_page_fixture`（`src/design.rs:3316`）、`preferences` 的构造点，以及两处完整结构体字面量 `src/design.rs:3797`、`src/design.rs:3861`（不是 `..fixture()`），四处都补 `memories: &[]`、`memory_error: ""`（或对应测试数据）；现有设置页测试全部保持通过。
- 真实 WebView 页面探针（人工验收项 3）：在真实窗口中渲染含特殊字符条目、触发刷新/删除/清空，确认列表正确、无脚本错误、确认走 `<dialog>`。

### 9.4 对话链路

- 纯函数测试：带记忆的 Chat 追加工具说明；非 Chat 或 `memory = None` 不追加且 `turn_input` 输出与现在逐字节相同；有召回条目时块位于基础 preamble 之后、附件说明之前；无条目时不加块。
- `approval_detail`（经 `approval_detail_with`）：写入显示完整正文（含 2000 字与尾部敏感词样例不截断）；更新显示旧/新完整正文；删除显示类型与正文；`auto_approval_request` 对 `memory_write` 的 2000 字正文不截断（断言尾部可见），普通工具仍截断。
- `auto_approval_verdict`：`memory_write`/`memory_delete` 在 Auto 模式走模型判定（沿用现有 gate 测试模式）；现有 13 处 `ApprovalGate::new` 测试与 17 处 `approval_detail` 测试不改仍通过。
- `tool_event_name`、`full::tool_label` 覆盖三个名字；`Live::absorb` 在收到 `ToolFinished(id, MEMORY_WRITE_TOOL, true)` 后 `take_memory_changed()` 为真且只消费一次，失败或其它工具不置位。
- 仅记忆工具可用时（搜索/图片/网页开关全关、Chat + memory）`build_runner` 设 `ToolChoice::Auto`；`any_tools` 为真；降级重试的 `TurnInput.preamble` 不含召回块与工具说明。
- 现有 `once` 测试助手及其它调用点编译通过。

### 9.5 构建与人工验收

- `cargo test --locked` 全绿；`cargo build --release --locked` 成功。环境：`CARGO_HOME=C:/rust/cargo`、`RUSTUP_HOME=C:/rust/up`、PATH 前置 `/c/rust/cargo/bin`。
- 人工验收（真实 WebView2 与真实对话）：
  1. 对话里说「记住：回答默认用中文」→ 询问模式弹审批卡片，能看到完整正文 → 允许 → 新会话问普通问题，回答遵守该偏好且工作链显示「写入记忆/检索记忆」。
  2. 设置 → 记忆：看到类型、正文、标签、时间；单条删除与「清空全部记忆」都走页内确认；删除后条目消失，重启后仍在；清空后列表为空。
  3. 记忆正文含 `<b>`、`</script>`、换行、emoji 时按原文显示、页面其余部分不受影响；长正文（≥1000 字）的审批卡片可完整读到并操作按钮。
  4. 配置 WebDAV（两台设备或同远端两套数据目录）：A 写入 → 同步，状态栏出现记忆上传；B 同步后出现同一条；B 删除 → A 同步后消失；两端同时改同一条 → 出现带「冲突副本」标签的副本且原条目为远端版本；再次同步两端都显示「记忆已是最新。」。
  5. A 清空 → 同步；B 同步后清空（含仅远端有而 A 本机未见的条目）。
  6. 模型 `auto` 审批模式下 `memory_write` 由自动审批判定（长正文尾部内容在判定参数中）；「完全访问」直接执行；「询问」拒绝则不写入。
  7. 临时会话（无持久会话 id，如快速面板）中不出现记忆工具、不注入记忆块。

## 10. 已知限制

- 纯字面关键词检索，无语义/同义词；中文二元组可能多召回，由上限兜底。个人规模（数百条内）每轮全量扫描可接受。
- 远端历史版本文件不清理：每次修改/删除都在远端留下一个版本文件，索引只指向当前胜者；v1 不做 GC，长期使用后 `vault/memory/` 会累积小文件。
- 远端索引整体丢失后，其它设备的历史版本文件无法枚举（`RemoteFiles` 无 list 能力）；各设备只能按自己本地已知的版本 `Push` 并重建索引，只存在于远端且所有设备本地都已删除的版本不可恢复；旧版本文件不会覆盖新版本文件。
- 同步收尾用最后写入者胜写索引，没有 CAS；并发写索引时可能丢失某个新条目在索引中的登记，或让一次刚写入的墓碑/更新登记被旧写覆盖。该条目文件仍在：**只要写它的设备此后再次同步**，就会以「Push（同路径整条记录相等则跳过上传；远端缺文件则 PUT）+ 合并写回索引」把它补回；若该设备从此不再同步，它的删除/更新不会扩散到其它设备（其它设备也看不到该墓碑），直到它再次同步。删除的扩散同样以「发布墓碑索引的设备或看到墓碑索引的设备至少有一方后续再同步」为前提。
- 每台安装的 `device.json` 唯一是「同一路径必同字节」的前提。把整个 Vault（含 `device.json`）复制到两台同时运行的机器会破坏它：两台设备用同一 `device` 写同一路径时，顺序到达会被 Push/EnsureTombstone 的解析核对发现内容不同而 `Err`（不覆盖，该流程会持续报错直到其中一方改用独立设备标识）；真正同时的 `GET None → PUT` 仍可能后写覆盖先写，随后核对报错。v1 不自动更换设备标识（不改用户数据），仅在错误信息中提示可能复制了设备标识。
- 清空标记在成功前持续有效；每次同步尝试都以该次尝试开始时读到的远端索引为范围，因此首轮失败期间其它设备发布的条目会在重试成功时一并删除。只不保证与成功那次同步的索引写回真正并发、在本次 `remote` 快照读取之后才发布的条目，以及索引之外的孤儿有效文件。
- 跨设备同时从同一修订修改同一条目，双方各产生一个「冲突副本」，不自动合并正文；跨设备同时删除最终收敛到远端索引中当前的墓碑元数据（顺序同步时由先进入并稳定留在索引的墓碑决定；并发写索引时由最终胜出的写回决定；不保证是全局 `(revision, updated_at, device)` 最大者），不自动合并正文。
- 记忆明文上云；不做敏感信息自动过滤；不保留可见的历史版本界面。
- 每轮自动召回只针对 `Ask::Chat` 的持久化会话；翻译、搜索、解释与临时会话不召回、不提供记忆工具。
