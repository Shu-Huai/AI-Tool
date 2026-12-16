# 小窗「新对话」按钮 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use executing-plans (native,本会话逐任务实现) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给结果小窗和快捷聊天窗的标题栏加一个「新对话」按钮，点击后结束本窗与当前会话的关联、清掉恢复槽并显示空白，旧会话保留在历史中。

**Architecture:** 标题栏按钮复用现有小窗模板与点击委托（`data-action="new"` 会被自动 `post` 给后端）；`main.rs` 的 `panel_message` 新增分支，沿用 `hide` 的收尾顺序（释放订阅→必要时取消生成）但不写回槽位,而是调用 `Vault::clear_slot` 删除槽位，然后重建空白页面并聚焦输入框。会话文件本身不动。

**Tech Stack:** Rust 2021、Win32/wry/WebView2、serde_json、cargo。

**Spec:** [2026-12-16-panel-new-conversation-design.md](../specs/2026-12-16-panel-new-conversation-design.md)（与本计划一起阅读；口径冲突时以设计文档为准）

## Global Constraints

- 不清理、不覆盖工作树中已有的与本任务无关的未提交改动；本计划不执行任何 `git add` / `git commit` / `git checkout` / `git stash` / `git reset`，不建新分支；是否提交与发版由用户另行决定。
- 旧会话文件不删除、不改写已完成消息；不提前创建空会话；不改 180 秒续用规则、设置页和完整窗口的「新建会话」。
- 按钮文案固定为 `title="新对话"`、`aria-label="新对话"`、`data-action="new"`，图标复用 `design::icon("plus")`，位于置顶按钮之前。
- 改前先读当前文件对应区域；行号以读完后的实际内容为准。新代码只动 `src/vault.rs`、`src/design.rs`、`src/main.rs`，以及每个任务里的 `#[cfg(test)]` 测试。
- 本机工具链不在 PATH：`RUSTUP_HOME=C:/rust/up`、`CARGO_HOME=C:/rust/cargo`，cargo 在 `/c/rust/cargo/bin/cargo.exe`，工具链 bin 在 `/c/rust/up/toolchains/stable-x86_64-pc-windows-msvc/bin`。统一使用独立目标目录 `D:/AI Tool/target-build`（避免和已安装/正在运行的 exe 争用锁），`TEMP`/`TMP` 指向 `D:/AI Tool/target-build/tmp`（已存在）。
- 单条测试与全量测试的命令（MSYS bash）：
  ```bash
  export RUSTUP_HOME=C:/rust/up CARGO_HOME=C:/rust/cargo
  export PATH="/c/rust/up/toolchains/stable-x86_64-pc-windows-msvc/bin:$PATH"
  export CARGO_TARGET_DIR="D:/AI Tool/target-build" TEMP="D:/AI Tool/target-build/tmp" TMP="D:/AI Tool/target-build/tmp"
  /c/rust/cargo/bin/cargo.exe test --locked <filter> -- --nocapture
  ```
- 本任务不新增 JS 分支：`design::PANEL_SCRIPT` 对未知 `data-action` 已走 `post({kind:name})`。

## Review Focus

按最容易出问题的顺序；App 层（`main.rs`）没有无头测试台，标「手工」的条目由设计文档里的真机清单覆盖，不伪装成自动测试。

1. 本窗正在生成时点「新对话」（无其他窗口在看同一条流）：必须走 `stop_run()` 取消并收尾，旧会话不能停在「生成中」；若完整窗口也在看同一条流，则不得取消。——**手工**（Task 3 接线；顺序按 `hide` 对齐）。
2. 已经是空白/没有 `session_id` 时再点「新对话」：不得报错、不得新建空会话、界面保持空白；对应槽位（若存在）仍被清掉。——`clear_slot` 幂等由 Task 1 测试锁定，界面部分**手工**。
3. 空白窗关闭后 3 分钟内重开：必须是空白，不能把旧会话又续回来；且不能误删另一入口的槽位。——槽位独立性/清槽后 `resume` 由 Task 1 锁定，关闭窗路径**手工**。
4. 快捷聊天窗未配置模型时点「新对话」：显示现有配置提示（`请从托盘打开设置，填写模型配置。`），不能残留上一段对话。——**手工**。
5. 四种小窗（翻译/搜索/解释/快捷聊天）标题栏都出现按钮，且不影响置顶、关闭和「在完整窗口继续」。——Task 2 自动锁定存在与顺序，点击效果**手工**。

---

### Task 1: `Vault::clear_slot` 清除入口恢复槽

**Files:**
- Modify: `src/vault.rs:1444-1462` 附近（`close_slot` 之后、`slot` 之前）
- Test: `src/vault.rs` 的 `mod tests`，紧挨 `slots_survive_a_restart_and_only_hold_one_session_per_entry`（约 2095 行）之后

**Interfaces:**
- Produces: `pub fn clear_slot(&mut self, entry: Entry) -> Result<()>`（`impl Vault`）。删除 `entry.slot()` 的恢复槽；槽位原本不存在时也返回 `Ok(())`；不校验、不删除会话文件。

- [ ] **Step 1: 写失败测试**

在 `src/vault.rs` 的 `mod tests` 中加入：

```rust
#[test]
fn clearing_a_slot_forgets_only_that_entry() {
    let scratch = Scratch::new();
    let mut vault = Vault::open(&scratch.path).expect("打开");
    vault.clear_slot(Entry::Search).expect("空库清槽不应报错");

    let quick = vault.create(Entry::Quick, "快捷聊天", 1_000).expect("新建");
    let translate = vault.create(Entry::Translate, "翻译", 1_001).expect("新建");
    vault.close_slot(Entry::Quick, &quick.id, 10_000).expect("登记快捷聊天");
    vault.close_slot(Entry::Translate, &translate.id, 10_000).expect("登记翻译");

    vault.clear_slot(Entry::Quick).expect("清快捷聊天槽");
    assert!(vault.resume(Entry::Quick, 10_100, 180_000).expect("恢复").is_none());
    assert!(vault.slot(Entry::Quick).expect("读槽").is_none());
    assert_eq!(
        vault.resume(Entry::Translate, 10_100, 180_000).expect("恢复").map(|s| s.id),
        Some(translate.id.clone()),
        "清一个入口不能动另一个入口的槽",
    );

    vault.clear_slot(Entry::Quick).expect("重复清槽应幂等");
    assert!(scratch.reopen().load(&quick.id).expect("读取").is_some(), "清槽不能删除会话文件");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --locked clearing_a_slot_forgets_only_that_entry -- --nocapture`（环境变量见 Global Constraints）
Expected: 编译失败，报 `no method named clear_slot found for struct Vault`。

- [ ] **Step 3: 实现 `clear_slot`**

在 `close_slot` 后加：

```rust
/// 清掉某个入口的恢复槽；新对话后不能再续上旧会话。幂等，不删除会话文件。
pub fn clear_slot(&mut self, entry: Entry) -> Result<()> {
    let _write = lock_writes();
    let mut slots = self.read_slots()?;
    if slots.remove(entry.slot()).is_some() {
        self.write_slots(&slots)?;
    }
    Ok(())
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --locked clearing_a_slot_forgets_only_that_entry -- --nocapture`
Expected: 1 passed; 0 failed。

- [ ] **Step 5: 跑相邻回归**

Run: `cargo test --locked vault::tests:: -- --nocapture`
Expected: `vault::tests` 全部通过（含 `restoring_a_closed_quick_chat_respects_the_three_minute_window` 与 `slots_survive_a_restart_and_only_hold_one_session_per_entry`）。不提交 git。

---

### Task 2: 标题栏「新对话」按钮

**Files:**
- Modify: `src/design.rs:640-681`（`panel_page` 的 `inner` 格式串与参数）
- Test: `src/design.rs` 的 `mod tests`（1275 行起）

**Interfaces:**
- Consumes: `design::icon("plus")`（`src/design.rs:20` 的图标定义）。
- Produces: 每个 `panel_page` 的 `.controls` 里、`data-action="pin"` 之前有一个按钮：`<button class="icon-btn" type="button" title="新对话" aria-label="新对话" data-action="new">{new}</button>`；`new` 是 `icon("plus")`。点击时现有 `PANEL_SCRIPT` 发出 `{kind:'new'}`。

- [ ] **Step 1: 写失败测试**

在 `src/design.rs` 的 `mod tests` 中加入：

```rust
#[test]
fn every_panel_has_a_new_conversation_button() {
    for kind in [
        PanelKind::Translate,
        PanelKind::Search,
        PanelKind::Explain,
        PanelKind::Quick,
    ] {
        let page = panel_page(&PanelPage {
            kind,
            target: "English",
            pinned: false,
            conversation: "",
        });
        let new = page.find(r#"data-action="new""#).unwrap_or_else(|| panic!("{kind:?} 缺少新对话按钮：{page}"));
        let pin = page.find(r#"data-action="pin""#).expect("置顶按钮");
        let close = page.find(r#"data-action="close">"#).expect("关闭按钮");
        assert!(new < pin && pin < close, "{kind:?} 的新对话按钮应排在置顶之前：{page}");
        assert!(page.contains(r#"title="新对话""#), "{kind:?} 缺少 title 提示");
        assert!(page.contains(r#"aria-label="新对话""#), "{kind:?} 缺少 aria-label");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --locked every_panel_has_a_new_conversation_button -- --nocapture`
Expected: `panicked at ...: 缺少新对话按钮` 的失败（不是编译错误）。

- [ ] **Step 3: 改模板**

在 `panel_page` 的 `<div class="controls">` 中、置顶按钮的上一行加：

```html
      <button class="icon-btn" type="button" title="新对话" aria-label="新对话" data-action="new">{new}</button>
```

在 `format!` 参数列表中、`pin = icon("pin"),` 上面加 `new = icon("plus"),`。不要添加新样式类。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --locked every_panel_has_a_new_conversation_button -- --nocapture`
Expected: 1 passed。

- [ ] **Step 5: 跑 design 回归**

Run: `cargo test --locked design::tests:: -- --nocapture`
Expected: `design::tests` 全部通过（旧的关闭/置顶/空白输入框断言不回归）。不提交 git。

---

### Task 3: 后端接上 `new`：结束本窗会话、清槽、空白重画

**Files:**
- Modify: `src/main.rs` 的 `App::panel_message`（约 1609-1671）与新增方法（放在 `hide` 或 `panel_message` 附近）
- Modify: `src/main.rs` 的 `App` 其他位置仅在必要时（本任务不改 `hide`、`stop_run`、`open_quick`、`open_result`）

**Interfaces:**
- Consumes: `Vault::clear_slot(&mut self, Entry) -> Result<()>`（Task 1）；标题栏按钮发出的 `{kind:"new"}`（Task 2）。
- Produces: `unsafe fn new_conversation(&self, view: &'static str)`（`impl App`）；`panel_message` 的 `Some("new") => self.new_conversation(view),` 分支。

- [ ] **Step 1: 在 `panel_message` 加分支**

在 `Some("continue")` 之前（或之后）加：

```rust
Some("new") => self.new_conversation(view),
```

- [ ] **Step 2: 实现 `new_conversation`**

在 `hide` 附近新增 `unsafe fn new_conversation(&self, view: &'static str)`，按以下顺序做（这是与 `hide` 对齐的关键）：

1. `let panel = self.view_panel(view);`，`let kind = panel.kind.get();`，`let id = panel.session_id.take();`。
2. `let started_here = match (&id, self.binding.borrow().as_ref()) { (Some(id), Some(binding)) => binding.id == *id && binding.view == view, _ => false };`（仅用 `id` 存在时判断；与 `hide:1841-1842` 一致）。
3. `self.audience.borrow_mut().release(view);`
4. `let has_viewer = self.live.borrow().as_ref().is_some_and(|live| self.audience.borrow().anyone(live.id));`；`if started_here && !has_viewer { self.stop_run(); }`。其他窗口还在看同一会话时不调用 `stop_run`，也不调用 `session::cancel`。
5. 无论 `id` 是否存在，都清槽：`let entry = kind.entry();` 若 `self.vault.borrow_mut().as_mut()` 为 `Some(store)`，调用 `store.clear_slot(entry)`；出错时 `selection::diagnostic(&format!("清除会话恢复槽失败（{entry:?}）：{error}"))`，继续往下，不清空失败就卡住界面。
6. 清本窗状态：`panel.translation_round.replace(None); panel.set_content(kind, "");`（`set_content` 会清 `source` 与 `transcript`）。
7. 生成空白页内容：若 `kind == design::PanelKind::Quick && !self.settings().is_some_and(|settings| settings.is_configured())`，用 `render::placeholder("请从托盘打开设置，填写模型配置。")`；其余为 `String::new()`。
8. `let html = self.panel_html(panel, kind, &answer);`，`panel.reload(&html);`，`panel.run_script(&render::focus_script("draft"));`（`run_script` 在无 WebView 时安全空转）。不要改 `panel.pinned`。
9. 不调用 `full::render_history`、`close_slot`、`session::close` 或 `session::cancel`；不删除会话文件。

- [ ] **Step 3: 编译并跑全量测试**

Run: `cargo test --locked`
Expected: 全部通过；如果只有与本任务无关的既有失败，记录测试名与错误并按「先单跑区分本次改动/flaky/环境」处理，不修改无关测试。

- [ ] **Step 4: 构建（不替换已安装程序）**

Run: `cargo build --locked --release`（同一组环境变量；`CARGO_TARGET_DIR` 已是 `target-build`，产物在 `target-build/release/selection-spike.exe`）
Expected: `Finished` 且退出码 0。不运行 `cargo install`，不结束正在运行的程序，不覆盖安装目录里的 exe。

- [ ] **Step 5: 真机验收（交给用户；不自动化桌面）**

按设计文档「测试与验收」：在用户自己启动的实例上逐项确认按钮可见、点击后空白、旧会话保留、空白窗关闭后 3 分钟内重开仍空白、生成中点按钮会收尾且不打断完整窗口、之后追问/划词新建会话。GUI 交互在本机不自动复现；未验证项如实写入交付说明。不提交 git。
