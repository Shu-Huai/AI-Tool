# 审批随对话走 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 工具审批方式改为随会话保存、在聊天输入框工具栏以紧凑下拉选择，两轮之间可改并在下一轮生效，一轮开始后不可改。

**Architecture:** `ToolPermission` 从设置迁到 `vault`；`Session` 与落盘镜像 `Meta` 各加 `tool_permission: Option<ToolPermission>`（SCHEMA 6，旧会话 None=Auto）。`App` 在发起一轮时取快照交给 `ApprovalGate`；`set_tool_permission` 按会话落盘，运行中拒绝；无会话时记窗口待用值。界面复用 `composer` 与 `select-wrap`。

**Tech Stack:** Rust（Tauri 2 壳、wry、WebView2 页面字符串）、`serde`；测试 `cargo test --locked`。

**Spec:** `docs/superpowers/specs/2026-12-21-permission-per-conversation-design.md`

## Global Constraints

- 仓库 CRLF；验证用 `git -c core.whitespace=cr-at-eol diff --check`。
- 构建环境：`RUSTUP_HOME=C:\rust\up`、`CARGO_HOME=C:\rust\cargo`、`CARGO_TARGET_DIR=D:\AI Tool\target-build`、`TEMP=TMP=D:\AI Tool\target-build\tmp`、cargo=`C:\rust\cargo\bin\cargo.exe`。
- 不提交 `docs/superpowers/**` 与 `.superpowers/**`。
- 工作树：`D:\AI Tool\.agents\worktrees\rig-agent-core`，分支 `rig-agent-core`；不 push/merge。
- 现有默认 324 tests（319 pass + 被删的 5 个已不在）——以最近一次全量结果为准：319 passed / 33 ignored；新增测试将增加计数。

## Review Focus

- 旧 `meta.json`（无字段）与新 `Session` 序列化互读，`load` 与 `tail` 都读回 `tool_permission`。
- 会话快照读取失败（`session` 存在但 `load` 失败）不得静默降级为 Auto —— 本轮中止并提示。
- 生成中的会话从任何视图都改不了审批方式；空闲会话不受影响。
- 切走新对话/打开已有会话后，旧待用值不能泄露到之后的会话。
- 设置页与 `settings.json` 不能再有/写全局 `tool_permission`；旧 JSON 多键可读。

---

### Task 1: 会话保存审批方式（数据层）

**Files:**
- Modify `src/vault.rs`（枚举、Session/Meta 字段、SCHEMA、Vault 方法、测试）、`src/session.rs`（`begin_with_state`）、`src/settings.rs`（仅改 `ToolPermission` 引用路径/保留字段）、`src/chat.rs`（导入路径）、`src/full.rs`、`src/main.rs`（测试字面量）
- Test：`vault.rs` 的 `mod tests`

**Interfaces:**
- Produces: `vault::ToolPermission { Ask, Auto, Full }`，`Default=Auto`，`slug(self)->&'static str`，`parse(&str)->Option<Self>`；`Session.tool_permission: Option<ToolPermission>`；`Vault::set_tool_permission(&mut self,id:&str,permission:ToolPermission,at:u64)->Result<()>`；`Vault::create_with_state(entry,title,at,thinking:Option<bool>,tool_permission:Option<ToolPermission>)->Result<Session>`；`session::begin_with_state(vault,entry,text,run_id,at,restore_millis,default_thinking:bool,default_permission:ToolPermission)->Result<Session>`。
- Consumes: 现有 `set_thinking`/`create_with_thinking`/`begin_with_thinking` 模式。

- [x] 写失败测试（vault）：`tool_permission_defaults_round_trip_and_persist_across_reload`（slug/parse 往返、`create_with_state` 初始值、`load` 读回、`set_tool_permission` 写入并重载）；`legacy_session_without_tool_permission_reads_none`（旧 JSON 无字段）；`begin_with_state_keeps_existing_sessions_permission`（恢复槽旧会话 Ask，用默认 Full 发起仍 Ask；新会话用默认）。先跑，确认 RED（编译失败/缺方法）。
- [x] 实现：把枚举+Default+测试从 `settings.rs` 搬到 `vault.rs`，加 `slug/parse`；`Session`/`Meta` 加字段并在 `PartialEq`/`of`/`shell` 复制；`SCHEMA` 5→6；`create_with_state` + `create_with_thinking` 委托；`begin_with_state` + `begin_with_thinking` 委托；`set_tool_permission` 对照 `set_thinking`；更新 `chat.rs`/`settings.rs`/`design.rs` 的导入与字面量（`full.rs sample_session`、`main.rs history_session`、vault tests 两处 `Session {}`）。
- [x] 跑 `cargo test --locked vault::` 与相关，确认 GREEN；`cargo check --locked --all-targets` 无新增错误。提交 `feat(session): store tool permission per session`。

---

### Task 2: 设置移除 + 输入框工具栏下拉（界面）

**Files:**
- Modify `src/design.rs`（`SettingsPage`、设置页、`composer`、`permission_options`、`chat_page_with_thinking`/`panel_page_with_thinking`、`COMMON_SCRIPT`/`CHAT_SCRIPT`/`PANEL_SCRIPT` 及测试）、`assets/ui.css`、`src/settings.rs`、`src/preferences.rs`、`src/main.rs`（`panel_html`/测试构造调用，暂时传 Auto）、`src/full.rs`（调用点暂时传 Auto）

- [x] 失败测试：`composer_offers_permission_select`（`chat_page_with_thinking(&page, true, ToolPermission::Ask)` 的 HTML 同时含 `id="tool-permission"`、三个 `value` 与文案、Ask 的 `selected`、`aria-label="工具审批方式"`；Auto/Full 各验证一次选中）；`settings_page_has_no_tool_permission_field`（不含 `data-field="tool_permission"` 且不含「工具权限」）；`settings_ignores_a_legacy_tool_permission_key`（旧 JSON 带 `"tool_permission":"full"` 仍能读，序列化后不含该键）。先跑确认 RED。
- [x] 实现：`SettingsPage`/设置页去掉「工具权限」行与字段；`Settings.tool_permission` 字段、默认、旧断言删除；`preferences.rs` 去掉读值与分支；`permission_options` 留给 composer；`composer(label,hint,thinking,permission)` 在思考按钮后插入 `<span class="select-wrap"><select id="tool-permission" aria-label="工具审批方式" title="工具审批方式：下一轮生效；生成中不可修改">…</select>{chevron}</span>`；`chat_page_with_thinking`、`panel_page_with_thinking` 加 `permission: ToolPermission` 参数（更新全部调用点：`main.rs` `panel_html` 暂传 Auto、`full.rs` 相关调用/测试照旧语义；测试构造补 `Auto`）；`COMMON_SCRIPT` 的 `bindComposer` 增加 `permission` 元素、change 监听 `post({kind:'tool-permission', value: permission.value})`、`update()` 中 `permission.disabled = running;`、`window.setPermission(value)`；`ui.css` 追加 `.compose-actions .select-wrap > select` 紧凑样式与 `.ico` 尺寸。
- [x] 测试通过：`cargo test --locked design::`、`settings::`、`main::` 相关；全量编译；提交 `feat(ui): move tool permission into the composer`.

---

### Task 3: 生效时机与后台守卫（流程）

**Files:**
- Modify `src/main.rs`（`App` 字段、pending helpers、`apply_permission_script`、`permission_*` 纯函数、`set_tool_permission`、`record_session`/`start`、`panel_html`、`panel_message`、`new_conversation`、`open_result`、`open_quick` 清除）、`src/full.rs`（`open_at`/`draw_session`/`new_session`/消息分支）

**Interfaces:**
- Consumes Task 1/2 的枚举、字段、页面参数。
- Produces: `App.set_tool_permission(view, permission)`；纯函数 `permission_locked`、`permission_views`、`permission_action`；脚本 `window.setPermission`。

- [x] 失败测试（main.rs `#[cfg(test)]`）：`permission_guard_and_targets_are_decided_by_id`（`permission_locked` 命中/不命中/live=false；`permission_views` 列出显示同一会话的视图；`permission_action` Pending/Reject/Save 三态）。先 RED。
- [x] 实现：`App` 加 `permission_pending: RefCell<HashMap<&'static str, ToolPermission>>`；`pending_permission`/`clear_pending_permission`；纯函数；`permission_action` 由 `id` 与 `permission_locked` 得到；`set_tool_permission` 按设计 §4：Reject 提示+回推旧值不写盘；Save 调 `vault.set_tool_permission` 并更新 `full.session`、向 `permission_views` 列出的视图发 `window.setPermission("<slug>")`；Pending 写 map。
- [x] `start`：`default_permission = pending_permission(view).unwrap_or(Auto)`；`record_session(..., default_permission)`（签名加参）；`session.is_some() && loaded.is_none()` → `mark_failed` + `finish_error(view, action, "无法读取会话，本轮未发送。")` → `return false`；快照 = `loaded.and_then(|s| s.tool_permission).unwrap_or(Auto)`（loaded None 仅面板无持久化会话时用 default_permission）；`ApprovalGate::new` 用快照；调 `apply_permission_script(view, snapshot)`。
- [x] `record_session` 新会话路径用 `create_with_state(..., Some(default_thinking), Some(default_permission))` 与 `begin_with_state(...)`；清除 pending 处补 `clear_pending_permission`（start、new_conversation、new_session、open_result、draw_session、open_quick 恢复时）；`panel_html` 读会话/待用值；`full::open_at(None)` 用待用值设下拉；`new_session` 清待用并设 Auto；`draw_session` 清待用、`setPermission(effective)`，缺失分支重置 Auto+`set_running(false)`。
- [x] `full.rs`/`panel_message` 加 `tool-permission` 分支：有效值调 `set_tool_permission`，无效则回推当前值。
- [x] 测试全绿（`cargo test --locked`，含新纯函数）；提交 `feat(chat): enforce per-conversation tool permission at run start`。

---

### Task 4: 文档、全量验证、release 与交付

- [x] 更新 `README.md`（第 11/18/19 行工具审批说明）、`docs/产品需求.md`（L72、L76）、`docs/技术设计.md`（L20、L79）、设计稿状态为「已确认（2026-12-21 用户：开始）」。
- [x] `cargo test --locked` 全量（记录 passed/ignored）；`cargo check --locked --all-targets`（只允许 4 个既有 warnings）；`git -c core.whitespace=cr-at-eol diff --check` exit 0；`git status` 核对。
- [x] 停当前 app（PID 23136），`cargo build --release --locked`，从 `D:\AI Tool\target-build\release\selection-spike.exe`（WorkingDirectory `D:\AI Tool`）重启并确认进程存活。
- [x] 提交 docs commit；向用户报告 commit、测试证据、手工验收结果与未验证项（真实界面点击由用户目检；生成中守卫未自动化）。

---

## Self-Review

- Spec coverage：数据保存/Meta（Task 1）、设置移除与下拉（Task 2）、待用值/快照/守卫/跨视图（Task 3）、文档与构建（Task 4）都有任务；读取失败 fail-closed 与 `draw_session`/`open_quick` 清理在 Task 3 明确。
- Type consistency：`ToolPermission` 路径统一 `vault::ToolPermission`；`create_with_state` 参数顺序与 `begin_with_state` 一致；`setPermission` 只改值，禁用由 `setRunning/update` 控制。
- Uncovered risk：`App` 无测试夹具 → 守卫以纯函数 + 手工冒烟覆盖，已在 Task 3 说明。
