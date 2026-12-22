# Tauri 2 迁移（阶段 A）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用 Tauri 2 替换 AI Tool 的 Win32 + wry 窗口壳，同时保持 Windows 版现有功能与数据格式等价。

**Architecture:** Tauri 2.13.1 + `tauri-build` + 4 个稳定插件（single-instance / global-shortcut / autostart / opener）。Tauri 管理窗口和 WebView；动态 HTML 由 Rust 生成的整页字符串经自定义协议 `aitool` 提供；页面消息仍走单一 JSON 入口（Tauri command `page_message` 复用现有 handler），Rust→页面仍用 `eval`；业务模块（vault/session/chat/intent/full 的 HTML 生成/render/design）不重写。

**Tech Stack:** Rust 1.100, Tauri 2.13.1, wry 0.58.2 (via Tauri), tokio/rig 已有; Windows Win32 only for platform layer.

**Spec:** `docs/superpowers/specs/2026-12-21-tauri-migration-design.md`

## Global Constraints

- 只用 Tauri 2.x 稳定版（2.13.1）与插件 2.x 稳定版（global-shortcut 2.4.1、autostart 2.7.0、single-instance 2.5.5、opener 2.7.3）。
- 保留 `mainBinaryName = "selection-spike"`、设置/会话数据路径 `%APPDATA%\AI Tool`、vault schema 5、HTML/CSS/JS 页面与所有现有功能行为。
- helper 模式 `--java-selection-worker` / `--apply-update` / `--update-result` 必须在进入 Tauri 之前分发；single-instance 插件第一个注册。
- 不在同步 command / 事件处理器里调用 `WebviewWindowBuilder`：五个窗口在 `.setup` 预创建（隐藏）。
- Windows 自定义协议真实 URL 是 `http://aitool.localhost/<view>`（`on_navigation` 收到这个）。
- 5 个窗口 label = view 名：`bar`、`result`、`quick`、`full`、`settings`；`page_message` 用 window label 区分来源。
- 只能读取/保留现有 Windows 专属逻辑到 `platform/windows` 或 `#[cfg(windows)]` 模块；阶段 A 不要求 macOS/Linux 编译。
- 提交只在本分支；不 push/merge。`git -c core.whitespace=cr-at-eol diff --check` 检查。
- 构建 env：`RUSTUP_HOME=C:\rust\up`、`CARGO_HOME=C:\rust\cargo`、`CARGO_TARGET_DIR=D:\AI Tool\target-build`、`TEMP/TMP=D:\AI Tool\target-build\tmp`、cargo=`C:\rust\cargo\bin\cargo.exe`。

## Review Focus

- 把窗口/页面迁移后，页面消息是否仍到达正确的 view（`page_message` 按 label 路由），且同步命令运行在主线程（`APP` thread_local 可用）。
- 隐藏预创建窗口在 `setup` 里能否既完成 `on_page_load` 又不会在 `scripts_ready` 前丢脚本（`ViewScripts` 队列必须继续工作）。
- 初始化脚本（highlight / ECharts DOM 根包装 / mermaid / rich.js）在 Tauri WebView 里是否与 wry 时代一样早于/晚于 DOM 的时机都正常。
- 窗口关闭/焦点/置顶/失焦隐藏/pin 语义在 Tauri 窗口事件下保持不变。
- helper 子进程（--java-selection-worker、--apply-update 等）不能被 single-instance 吞掉。
- `--autostart` 启动不弹 full 窗；第二次普通启动聚焦已有 full。

---

### Task 1: Tauri 脚手架 + spike 验证

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`, `build.rs`
- Create: `tauri.conf.json`, `assets/tauri/index.html`, `capabilities/default.json`, `src/tauri_spike.rs`
- Modify: `src/main.rs` (在 `main()` 最前面加 `--tauri-spike` 分支)

**Interfaces:**
- Produces: `tauri::Builder` + `generate_context!()` 能编译；`tauri_spike::run() -> tauri::Result<()>`；确认 `WebviewWindowBuilder`、自定义协议、`withGlobalTauri`、init scripts、`eval`、sync command 均可用。

- [ ] **Step 1: 加依赖与配置**：`tauri = { version = "2.13", features = ["tray-icon", "image-png", "image-ico"] }`, `tauri-build = "2.8"`；保留旧依赖直至窗口迁移完成；`build.rs` 先只调 `tauri_build::build()`（旧的 embed-resource 留到窗口迁移确认是否保留/删除；若 build.rs 两者冲突则以 tauri 为准并记录）。
- [ ] **Step 2: tauri.conf.json**：`productName: "AI Tool"`, `identifier: "com.shuhuai.ai-tool"`, `mainBinaryName: "selection-spike"`, `app.windows: []`, `app.withGlobalTauri: true`, `app.security.csp: null`, `build.frontendDist: "assets/tauri"`, `bundle.active: false`; 加占位 `assets/tauri/index.html`；capabilities `default.json` 至少 `core:default`。
- [ ] **Step 3: spike**：`src/tauri_spike.rs`：`tauri::Builder::default().register_uri_scheme_protocol("aitool", ...)` 返回一个含 `design::chat_page` 测试用的 HTML（可用 `full::reply` 做含图表段落）；setup 里 build 一个 `WebviewWindowBuilder` label `spike`，URL `WebviewUrl::CustomProtocol(aitool://localhost/spike)`；注册 `#[tauri::command] fn spike_echo` 验证同步命令返回 `thread::current().name()` 并能访问 thread_local `APP`（或至少输出 evidence）。HTML 里放按钮调用 `window.__TAURI__.core.invoke('page_message', {message:{kind:'spike'}})` 与 `window.setTranscript`/echarts 检查；把结果写入 `D:\AI Tool\target-build\tmp\tauri-spike-result.txt`（临时文件）。`main()` 加 `--tauri-spike` 分支调用。
- [ ] **Step 4: 跑**：`cargo build --locked`；`target-build\debug\selection-spike.exe --tauri-spike`；检查 Tauri 是否启动、页面加载、IPC 回调、init scripts（echarts 容器 ready）、eval 生效；记录结果到 ledger。遇到 API 错误（connect/capability、protocol URL、csp）记录并修正。

### Task 2: 窗口宿主：shell.rs + 五个窗口

**Files:**
- Create: `src/shell.rs`, `src/platform/mod.rs`, `src/platform/windows.rs`
- Modify: `src/main.rs`, `src/full.rs`, `src/preferences.rs`, `src/design.rs` (post()), `src/render.rs` (unchanged), `assets/ui.css`? no
- Delete Win32 window-building (`build_view`, `build_view_at`, `window_proc`, control/EDIT/`panel.body`) and GDI painter as applicable.

**Interfaces:**
- `shell::register(builder)`, `shell::create(app, view, html, size, kind) -> tauri::WebviewWindow` (setup only), `shell::reload(win, html)`, `shell::eval(win, script)`, `shell::page_url(view)`.
- `#[tauri::command] fn page_message(window: tauri::WebviewWindow, message: serde_json::Value) -> Result<(), String>`: route by `window.label()`; keep link handling & view handlers.
- `panel_message`, `full::handle`, `preferences::handle`, `bar_message` unchanged signatures where possible.

- [ ] **Step 1: shell.rs** 协议 handler + `pages: OnceLock<Mutex<HashMap<&'static str, String>>>` + `page_url` (Windows 真实 origin 处理) + `create_window` (init scripts with ECharts wrapper, navigation allowlist real URL/about:blank, new window deny, data_directory per view, on_page_load→view_loaded, visible false; options per view: full/settings decorations, bar/quick/result decorations(false)+skip_taskbar+always_on_top; bar focusable(false); inner sizes logical where known). `reload` updates pages map then `navigate(page_url)`.
- [ ] **Step 2: `Panel`**: `window: tauri::WebviewWindow`（预创建），删除 `body`/wry view；`attach/reload` → `shell::reload`; `show_answer` uses `run_script`; `open` uses shell position + show/focus; `run_script` uses `shell::eval`; `scripts_ready` same but with WebviewWindow.
- [ ] **Step 3: `Full`/`Preferences`**: store pre-created `WebviewWindow`; remove builder in open paths; use `shell::reload` for new pages & `restore_session` etc.; page actions (hide/close/open settings) via Tauri windows; window events for close→hide.
- [ ] **Step 4: App init in `.setup`**: move startup: settings/vault→APP.set(App), create five windows hidden (bar/result/quick/full/settings) via shell; tray; hotkeys; no control window/painter; `30ms` pump thread `run_on_main_thread`; open full if !login_launch; handle update error result via dialog? (keep MessageBoxW or `tauri::app` message dialog; platform).
- [ ] **Step 5: hooks**: keep Windows mouse/keyboard low-level hooks (compiled in platform/windows); replace PostMessage-to-control with a queue/pump; escape logic via `hwnd()` of Tauri windows. Port `position`, `place/tray`, DPI scaling helpers to Tauri window positions (Tauri `set_position`/`set_size`, platform helper for non-activate show).
- [ ] **Step 6: remove old shell** from main.rs: wry imports, build_view*, view_loaded old, window_proc, WM_* handling, create_window/child code paths (except platform); remove `wry` direct dep. Keep helper-mode dispatch before Tauri in `main()`. `grep wry` should only appear in comments/tests-free.
- [ ] **Step 7: tests**: `cargo check --all-targets`; repair compile errors; `cargo test --locked` non-ignored. Replace/disable old WebView2 tests appropriately (Task 4).

### Task 3: 系统集成（插件）

**Files:** `src/tray.rs` (replace with Tauri tray or new `src/tray.rs` using tauri API), `src/hotkey.rs`, `src/autostart.rs`, `src/main.rs` (setup).
**Interfaces:** `register_tray(app)`, `register_shortcut`, etc. — keep app logic calls (`open_quick`, `open_preferences`, `quit`).

- [ ] **Step 1: single-instance** first plugin; callback shows/focuses full; ignore `--autostart`.
- [ ] **Step 2: autostart** plugin init with app_name `AI Tool`, args `["--autostart"]`; at setup toggle per settings; on settings change (`preferences::handle`/save/sync) replace `autostart::reconcile` with plugin enable/disable; remove old registry impl.
- [ ] **Step 3: global-shortcut** plugin; register configured→default→fallback; `on_shortcut` opens quick; settings capture-shortcut temporarily unregister/re-register; labels use plugin Shortcut display.
- [ ] **Step 4: tray** Tauri native menu with 4 items (open/quick/settings/quit), tooltip `AI Tool`, icon from assets/app.ico, menu & click handlers; remove old tray.rs/menu.
- [ ] **Step 5: opener** for link messages; remove ShellExecuteW link path (or keep cfg(windows)).
- [ ] **Step 6: window events** close requested hide (full/settings), Escape etc. as design.

### Task 4: 测试与收尾

- [ ] Replace the 5 ignored WebView2 tests (rich/content) with Tauri-equivalent harness or document + manual verification; keep headless preview coverage; record in report.
- [ ] Run `cargo test --locked`, `cargo check --all-targets`, `cargo build --release --locked`, diff check; fix warnings introduced.
- [ ] Manual parity checklist (design §4): launch normal & `--autostart`, single-instance, tray 4 items, hotkey, five windows, selection, settings, rich content, approvals, work chain; write results (with unverified items listed).
- [ ] Update `README.md`, `docs/技术设计.md`, `docs/产品需求.md` for Tauri; update spec/plan statuses; commit final.
- [ ] Final report: commit, test counts, what's verified, what remains (macOS/Linux phase B).
