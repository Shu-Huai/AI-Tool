# 搜索流程状态展示 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在搜索相关流程中按真实阶段显示 `搜索中…`、`思考中…`、`回答中…`，并让搜索/快捷窗口不显示思考内容。

**Architecture:** 对话流程通过 `chat::Event::Stage` 发出阶段；`live::Live` 聚合阶段、推导 `Answering` 并提供 `status()`；`full::reply_with_reasoning` 把状态渲染成独立行，小窗使用不渲染思考内容的入口；`main::deliver` 按视图选择。

**Tech Stack:** Rust，现有 `chat` / `live` / `full` / `main` 模块与 `assets/ui.css`。

**Spec:** `docs/superpowers/specs/2026-12-17-search-live-status-design.md`

## Global Constraints

- 不改变模型请求参数、`quick_disable_thinking`、搜索查询、重排策略或来源。
- 不把查询改写/重排改成串行，不增加模型调用。
- 不写会话文件，不改变历史会话结构。
- 原有未提交的 `src/chat.rs`、`src/tavily.rs` 改动和未跟踪 `CON` 不清理、不覆盖、不提交。

## Review Focus

- 工具调用前已出现正文，随后又发起搜索：状态必须回到 `搜索中…`，不能卡在 `回答中…`。
- 小窗历史/重开仍带出思考内容：所有小窗入口都必须用隐藏思考内容的渲染路径。
- 完成、失败、取消后仍有状态行或复制按钮：终态传 `None`，状态行必须消失。

### Task 1: 对话阶段事件

**Files:**
- Modify: `src/chat.rs:104-140`, `src/chat.rs:240-360`, `src/chat.rs:809-846`, 现有测试

**Interfaces:**
- Produces: `pub enum Stage { Searching, Thinking, Answering }`；`Stage::label(self) -> &'static str`；`Event::Stage(u64, Stage)`。
- Produces: `execute(..., on_sources, on_stage, stop)`、`walk(..., on_sources, on_stage, stop, search)`；`run` 负责把回调转成事件。

- [ ] **Step 1: 写失败测试**
  - 在现有假模型测试中记录 `Stage` 回调：直接搜索路径断言 `Searching, Thinking`；带工具检索的路径断言 `Thinking, Searching, Thinking`；不配置搜索时不产生阶段。
- [ ] **Step 2: 跑测试确认失败**
  Run: `cargo test chat::tests -- --nocapture`；Expected: 因 `Stage`/回调不存在而失败。
- [ ] **Step 3: 实现**
  - `Stage::label` 返回 `搜索中…` / `思考中…` / `回答中…`。
  - 仅在 `settings.search_configured()` 且 `ask` 为 `Search | ChatSearch | Explain` 时发阶段。
  - 直接搜索前发 `Searching`；首轮模型请求前发 `Thinking`；工具检索开始前发 `Searching`；工具检索后最终模型请求前发 `Thinking`。
  - `Answering` 不由 `walk` 发，由 `Live` 在首个非空白正文字符到达时推导。
- [ ] **Step 4: 跑测试确认通过**
  Run: `cargo test chat::tests -- --nocapture`；Expected: 新测试与现有 chat 测试通过。

### Task 2: Live 阶段状态

**Files:**
- Modify: `src/live.rs:41-174`, `src/live.rs` 测试

**Interfaces:**
- Produces: `Live::status(&self) -> Option<&'static str>`；删除旧的 `progress()`。
- 状态语义：终态 `None`；有显式阶段时返回其标签；无显式阶段且已有正文返回 `Some("")`（运行中但无状态行）；否则返回现有占位（来源到达后为 `思考中…`）。

- [ ] **Step 1: 写失败测试**
  - `Event::Stage` 触发 `Step::Repaint` 并切换 `status()`；`Searching -> Thinking -> Answering`；空白增量不转 `Answering`；过期/结束后的阶段事件忽略；原有来源兜底测试改为断言 `思考中…`。
- [ ] **Step 2: 跑测试确认失败**
  Run: `cargo test live::tests -- --nocapture`；Expected: 因 `Stage`/`status` 缺失而失败。
- [ ] **Step 3: 实现**
  - `Live` 保存 `stage: Option<Stage>`；`Event::Stage` 更新并触发重画。
  - `Event::Delta` 首个含非空白字符的增量且已有显式阶段时设为 `Answering`。
  - `status()` 按上方语义实现；显式阶段优先于来源兜底。
- [ ] **Step 4: 跑测试确认通过**
  Run: `cargo test live::tests -- --nocapture`；Expected: 通过。

### Task 3: 状态行与隐藏思考内容

**Files:**
- Modify: `src/full.rs:581-807`, `assets/ui.css:150-160`, `src/full.rs` 测试

**Interfaces:**
- `reply_with_reasoning(text, reasoning, sources, run, status, note)`：`status == Some("")` 表示运行中但无状态行；非空状态渲染独立 `.reply-progress`。
- Produces: `reply_without_reasoning(text, sources, run, status, note)`；`live_reply_without_reasoning(live)`；`messages_html_without_reasoning`、`session_messages_without_reasoning`、`transcript_html_without_reasoning`。

- [ ] **Step 1: 写失败测试**
  - 无思考内容时显示非空状态；有思考内容时状态行和思考面板并存，面板标题为 `思考过程` 而非 `思考中…`。
  - 已有正文且状态为 `Some("")` 时显示正文、无状态行、无复制按钮。
  - 隐藏入口不包含 `.reasoning` 或思考正文，但保留答案和来源。
- [ ] **Step 2: 跑测试确认失败**
  Run: `cargo test full::tests -- --nocapture`；Expected: 因新参数/入口/布局失败。
- [ ] **Step 3: 实现**
  - 状态行独立于 `answer-text`，始终按非空 `status` 渲染；`running = status.is_some()` 控制无复制按钮。
  - `reasoning_details` 在存在状态行时用 `思考过程` 作标题。
  - 内部 `*_with(show_reasoning)` 实现历史/翻译/终态渲染，公开的隐藏入口传 `false`。
- [ ] **Step 4: 跑测试确认通过**
  Run: `cargo test full::tests -- --nocapture`；Expected: 通过。

### Task 4: 主流程接线

**Files:**
- Modify: `src/main.rs:1190-1210`, `src/main.rs:1370-1490`, `src/main.rs:1548-1594`, `src/main.rs:2730-2780`, 测试

**Interfaces:**
- `deliver(..., status: Option<&str>, ...)`；`full` 视图用带思考内容入口，`result`/`quick` 用隐藏入口。
- 小窗历史、重开运行中会话、`PanelTranscript` 全部走隐藏入口。

- [ ] **Step 1: 写失败测试**
  - 纯函数按视图选择 HTML：`full` 包含 `reasoning`，`result`/`quick` 不包含；状态文本两者相同。
- [ ] **Step 2: 跑测试确认失败**
  Run: `cargo test main::tests -- --nocapture`；Expected: 因接线函数缺失失败。
- [ ] **Step 3: 实现**
  - `pump` 重画传 `live.status()`；`Done`/`Failed`/取消传 `None`。
  - `deliver` 分别生成完整/小窗 HTML；`open_quick` 运行中回复和历史都隐藏思考内容；`PanelTranscript::from_parts` 用隐藏会话渲染。
- [ ] **Step 4: 跑测试确认通过**
  Run: `cargo test main::tests -- --nocapture`；Expected: 通过。

### Task 5: 全量验证

- [ ] **Step 1:** 运行 `cargo test --locked`，Expected: 全部通过（忽略的 live/WebView2 测试除外）。
- [ ] **Step 2:** 检查 `git diff --check`，确认没有空白错误；确认未改动搜索请求参数与 `CON`。
