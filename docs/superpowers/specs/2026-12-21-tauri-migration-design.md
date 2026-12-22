# Tauri 2 迁移设计（阶段 A：Windows 功能等价）

- 日期：2026-12-21
- 状态：**已实施（2026-12-21/22），但实现与原计划有多处偏差，见下**
- 范围决定（用户 2026-12-21）：分阶段迁移——**先用 Tauri 2 替换 Windows 版的窗口壳并保持行为等价，macOS/Linux 适配随后做**。

### 实施结果与偏差（2026-12-22）

窗口壳已切到 Tauri 2，页面经 `aitool://localhost/<view>` 自定义协议加载，`window.aitoolIpc.postMessage` → `page_message` command。与原计划的差异（以下文正文为准会过时，**以本节为准**）：

- **托盘菜单仍自绘**：托盘图标用 Tauri 内置 tray 接收点击，但菜单仍保留 `src/tray.rs` / `src/tray/menu.rs` 的 Win32 弹出菜单，没有用 `MenuBuilder` 原生菜单，也未删除自绘菜单文件（后来为跟随主题、无障碍与高对比度重新确认了自绘方案）。
- **未引入 opener 插件**：`Cargo.toml` 没有 `tauri-plugin-opener`，外链仍走 `ShellExecuteW`。
- **wry 未删除**：`Cargo.toml` 仍保留 `wry` / `raw-window-handle` 给 `#[ignore]` 的旧 WebView2 测试宿主（`webview_tests`），生产壳不再使用。
- **未建 `src/platform/`、`src/lib.rs`**：Windows 相关代码仍直接留在 `main.rs` / `shell.rs` 等模块。
- **`vault` schema 已是 6、`terminal` 已实现**：正文里的「仍 schema 5」「终端工具暂缓」已过时。
- 其余（五窗预建、全局快捷键/自启/单实例插件、关闭即隐藏、单二进制）按计划落地；`update.rs` 与 Win32 文件选择器保留。

## 1. 目标

- 用 Tauri 2 替换手写的 Win32 窗口壳 + wry 子 WebView：窗口、托盘、全局快捷键、单实例、自启、应用生命周期。
- Windows 功能等价（以 HEAD `8851dc8` 为准，包含其全部功能与数据格式）；现有 HTML/CSS/JS 页面与 UI 交互逻辑保持。
- 把 Windows 专属的划词采集、剪贴板、不抢焦点的浮条窗口等收进平台边界，为后续 macOS/Linux 留接口。
- 不在本阶段：macOS/Linux 的实现与验证、新功能（终端工具暂缓）、UI 重做、数据格式变化、安装器/签名/更新机制重做。

## 2. 现状（决定架构的代码事实）

- `main.rs`（约 3600 行）：`run()` 里 `CreateMutexW` 单实例、`RegisterClassW` + `window_proc`、一个隐藏的 control 窗（原生 STATIC/BUTTON + 状态文本）、`bar` 浮条窗、两个 `Panel`（result/quick，原生 EDIT 兜底 + wry WebView）、懒创建的 full/settings 窗、`SetWindowsHookExW` 鼠标/键盘低层钩子、`SetTimer` 30ms 两路、托盘 `tray.rs`、全局热键、`ShellExecuteW` 打开链接、自启注册表 `autostart.rs`、Win32 定位/DPI/置顶/DWM。
- `build_view_at`：每个视图建一个 wry WebView（`with_html` + 4 个 initialization script + `with_ipc_handler` + page load）。页面 JS 用 `ipc.postMessage(JSON)` 发消息（design.rs 的 `post()`、bar 页面脚本）；Rust 用 `evaluate_script` 调页面函数（`window.setAnswer` 等）；`ViewScripts` 排队首次加载前的脚本。
- 页面 HTML 是运行时在 Rust 侧拼的整页字符串（design.rs / full.rs / preferences.rs 等），无外部前端工程、无打包器。CSS/JS（ui.css、select.css、rich.js、vendor 库）都是本地资源。
- 核心状态与业务（vault schema 5、session、intent、chat/rig-agent、tools/approval、render、full/panel 的 HTML 生成、状态机方法）不依赖 Win32；`APP` 是 thread_local，UI 线程独占访问。
- Windows 专属：selection.rs（鼠标钩子、UIA、IA2、剪贴板）、clipboard.rs、native_edit.rs、ia2.rs、app_compat.rs（部分）、tray.rs、hotkey.rs、autostart.rs、picker.rs、ui.rs（GDI）、theme.rs（注册表）等；`windows`/`windows-sys` 直接依赖、未按平台门控。

### 依赖与 Tauri 能力（已核对 crates.io / 源码）

- 最新稳定：Tauri **2.13.1**（MSRV 1.92）、tauri-build 2.8.1；经 tauri-runtime-wry 2.13.0 使用 **wry 0.58.2**，与当前直接依赖 wry 0.58 兼容（迁移后不再直接依赖 wry）。
- 稳定插件：global-shortcut 2.4.1、autostart 2.7.0、single-instance 2.5.5、opener 2.7.3、updater 2.14.1、clipboard-manager 2.5.0；`tray-icon` 是 Tauri core feature。注意 crates.io 默认 latest 是 3.0.0-alpha，**只用 2.x 稳定版**。
- Tauri 2.13.1 的 `WebviewWindowBuilder` 具备：`initialization_script`、`on_page_load`、`on_navigation`、`on_new_window`、`data_directory`、`decorations`、`always_on_top`、`skip_taskbar`、`focusable`、`visible`、`inner_size/position`、`theme`、`transparent`、`shadow`；`WebviewWindow` 有 `eval`、`navigate`、`reload`、`start_dragging`、`start_resize_dragging`、`set_position/size`、`show/hide`、`hwnd`（Windows）、`set_always_on_top/skip_taskbar/focusable`。`WebviewUrl::CustomProtocol(Url)` 可把动态 HTML 走自定义协议；`Manager::register_uri_scheme_protocol` 可注册处理器。
- **builder-check 已核实的约束**：① wry 在 Windows 上把自定义协议 `aitool://localhost/...` 实际改写为 `http://aitool.localhost/...`，`on_navigation` 收到的是后者（Tauri 已把注册的自定义协议来源视为 local）；② Tauri 2.13.1 文档明确指出：在同步 command 或事件处理器里调用 `WebviewWindowBuilder` 会在 Windows 死锁——所以 5 个窗口一律在 `.setup` 中预创建（隐藏），命令/事件只 show/hide；③ `tauri-plugin-single-instance` 必须最先注册，且 `--java-selection-worker` / `--apply-update` / `--update-result` 辅助模式必须在进入 Tauri 之前分发（`java_worker.rs` 用自身 exe 起 Java worker，否则会被单实例吞掉）；④ 托盘改用 Tauri 原生菜单，去掉 Win32 自绘菜单的标题/图标/快捷键徽标/MSAA（用户 2026-12-21 已确认接受此可见变化），4 个菜单项行为不变；⑤ 不在同步 command 或事件回调中创建窗口。
- 本机是 Windows；macOS/Linux 无法实测（阶段 B 才做）。

## 3. 决策（阶段 A）

### 3.1 依赖与工程

- `tauri = "2.13"`（features：`tray-icon`、`image-png`、`image-ico`，其余默认）；`tauri-build = "2.8"`（build-dependency）。`build.rs` 改为 `tauri_build::build()`；图标/版本信息改由 Tauri 资源与 `tauri.conf.json` 负责（原 `embed-resource` 的版本信息需在 Tauri 配置中保留，核对后删旧逻辑）。
- 插件：`tauri-plugin-global-shortcut 2.4`、`tauri-plugin-autostart 2.7`、`tauri-plugin-single-instance 2.5`、`tauri-plugin-opener 2.7`。**single-instance 必须第一个注册**。**不用** clipboard-manager 迁移划词剪贴板（selection/copy 的时序与所有权语义保留在 Windows 平台层，阶段 B 再按平台实现）。不用 Tauri updater；现有 `update.rs` 暂留。文件选择器暂留 Win32 `picker.rs`。托盘用 Tauri 原生菜单（`TrayIconBuilder` + `MenuBuilder`），删除 Win32 自绘托盘菜单（`tray.rs`、`tray/menu.rs`）；用户已确认接受菜单样式简化。
- 新增 `tauri.conf.json`：`productName: "AI Tool"`；`identifier: "com.shuhuai.ai-tool"`；`mainBinaryName: "selection-spike"`（沿用 exe 名，避免更新/自启/安装路径断裂）；`app.withGlobalTauri: true`；`app.windows: []`（窗口全在 Rust setup 里预创建，隐藏）；`app.security.csp: null`（现有页面内联脚本，wry 时代无 CSP）；`build.frontendDist: "assets/tauri"`（只放一个占位 index.html，真正页面走自定义协议）；`bundle.active: false`（阶段 A 不做安装器；保持现有发布流程）；图标放 assets/app.ico 等。不需要 devUrl、不需要前端构建工具。
- 删除直接依赖 `wry`、`raw-window-handle`；`windows`/`windows-sys` 移到 `[target.'cfg(windows)'.dependencies]`，并逐步收拢到平台层（保留 Windows 划词/剪贴板用到的 features）。不新增 `src/lib.rs`（Tauri 桌面单二进制可以没有 lib target；若 Tauri 宏要求 lib，再按标准拆分，不影响设计）。

### 3.2 启动与生命周期

- `main()` 设 `windows_subsystem`，**先按现有逻辑分发辅助模式** `--java-selection-worker` / `--apply-update` / `--update-result`（在进入 GUI/Tauri 之前，见 `main.rs:427-443`），再处理 `--autostart`（`autostart::is_login_launch` 的纯参数判断继续用）。然后 `tauri::Builder::default()` + 插件（**single-instance 第一个注册**）+ 自定义协议 + `.setup(...)` + `.invoke_handler(generate_handler![page_message])` + `.run(generate_context!())`。
- 在 `.setup` 中完成原来 `run()` 的初始化：设置/会话/vault、`APP.set(App{..})`、注册协议页表、**预创建全部五个窗口（bar/result/quick/full/settings，`visible(false)`）**、建托盘（原生菜单）、注册全局快捷键（配置值 → 默认 `Ctrl+F1` → 回退 `Ctrl+Shift+F1`）、按 settings.launch_at_login 对齐自启（插件：`app_name("AI Tool")`、args `["--autostart"]`，与旧注册表值名一致即覆盖旧值）、非 login_launch 时显示 full。**移除 control 窗、原生 STATIC/BUTTON、EDIT 兜底**；状态/错误走 `selection::diagnostic`、托盘 tooltip 与窗口内提示。不再懒创建 full/settings：在同步 command 或事件处理器里调用 `WebviewWindowBuilder` 会在 Windows 死锁（Tauri 2.13.1 文档明确）；`open_full`/`open_preferences` 只更新内容并 show/focus。若将来要恢复懒创建，必须放到主线程 deferred 队列，不得在命令/事件回调中同步 build。
- 单实例：`tauri-plugin-single-instance` 回调：带 `--autostart` 的第二次启动忽略；其它第二次启动 → 显示并聚焦 full 窗。删除 CreateMutexW/FindWindow/PostMessage 旧逻辑。辅助模式已在进入 Tauri 前分发，不会被吞。
- 退出：托盘菜单/退出命令 `app.exit(0)`；`on_window_event` 拦截 full/settings 的 CloseRequested 改为 hide（保持「关闭不退出，托盘才退出」）；bar 关闭 = Escape。
- 30ms 节拍：原 control HWND 上的 `SetTimer(…,30ms)` 与窗口消息（selection 报告、流式 Step、intent/attachment/approval 回复）由 Tauri 主线程节拍驱动。建议一个 std 线程 `sleep(30ms)` + `app_handle.run_on_main_thread(|| APP.with(|app| app.pump()))`（或 Tauri async timer + run_on_main_thread）。`pump()` 复用现有 drain 逻辑（`receive_*` + `live.absorb()`/`deliver` 等）。删除 `window_proc` 对应分支。
- 低层鼠标/键盘钩子：仍在主线程安装（`SetWindowsHookExW`，Tauri/tao 的消息循环满足要求；阶段 A 代码放平台层），回调不再 `PostMessageW(control, …)`，而是把事件写入队列/直接触发同一个 pump；Escape 的拦截沿用现有 `app.escape(hwnd)` 判断，HWND 从 Tauri 窗口的 `hwnd()` 取。风险见 §5。
- 主线程安全：`App` 继续放 thread_local `APP`，要求 IPC 命令在主线程执行。Tauri 同步 `#[tauri::command]` 在 IPC 处理器里同步运行（主线程）；若实测不是，则 `page_message` 把消息经 channel 交给主线程 pump 分发（设计与其它部分不变，只换投递方式）。

### 3.3 页面交付、IPC、脚本

新增 `src/shell.rs`（Tauri 窗口宿主）：

- `pages: OnceLock<Mutex<HashMap<&'static str, String>>>`；`register(builder)` 注册 `aitool` 自定义协议：`aitool://localhost/<view>` 返回该视图最新 HTML（`text/html; charset=utf-8`、`Cache-Control: no-store`）。**注意 Windows 上 wry 会把实际 URL 改写成 `http://aitool.localhost/<view>`，`on_navigation` 收到的也是 `http://aitool.localhost/...`**（Tauri 已把注册的自定义协议来源视作 local）。allowlist 与 capability 按这个真实来源处理（Windows 用 `http://aitool.localhost`，非 Windows 为 `aitool://localhost`）。
- `page_url(view)` → `WebviewUrl::CustomProtocol(Url::parse("aitool://localhost/{view}"))`（Windows 运行时真实导航地址为 `http://aitool.localhost/{view}`）。
- `create_window(app, view, title, html, size, opts)` 用 `WebviewWindowBuilder`（**只在 setup 里调用**）：先 `pages.insert(view, html)`；公共选项：`title`、`inner_size`、`visible(false)`、4 个 `initialization_script`（与现在相同，ECharts 的 DOM 根包装保留）、`on_navigation`（放行真实自定义协议来源与 about:blank，其它拒绝）、`on_new_window` deny、`data_directory`（沿用现在每个视图的 webview 数据目录）、`on_page_load(Finished => view_loaded(view))`。按视图：`full`/`settings` 保持当前有系统装饰；`bar`/`quick`/`result` 无边框（`decorations(false)`）、`skip_taskbar(true)`、`always_on_top(true)`；`bar` `focusable(false)`；`shadow` 由平台默认。
- `reload(view, html)`：更新 pages map → `window.navigate(page_url(view))`（保留 webview 实例；期望重新跑 initialization script 与 on_page_load）。`eval`/`scripts_ready` 逻辑不变。
- `drag`：页面 `{kind:'drag'}` → `window.start_dragging()`（取代 ReleaseCapture/WM_NCLBUTTONDOWN）；`resize` 消息改用 Tauri 的 `start_resize_dragging(direction)` 或沿用现有换算逻辑后 `set_size/set_position`（阶段 A 先移植现有位置/尺寸算法到 WebviewWindow API；必要处经 `platform::window_hwnd(view)` 使用 Win32）。
- **IPC**：页面 JS 的 `post(value)` 改为 `window.__TAURI__.core.invoke('page_message', { message: value })`（`withGlobalTauri`）；bar 页内联的 `ipc.postMessage` 同样替换。Rust：`#[tauri::command] fn page_message(window: tauri::WebviewWindow, message: serde_json::Value)`，取 `window.label()` 作为 view（label 与 view 同名），复用现有 IPC 分派：先处理 `result|quick|full` 的 `{kind:'link'}`（校验 `render::web_url` 后用 opener 打开），再 `match view`：`panel_message` / `full::handle` / `preferences::handle` / `bar_message`。**不逐条 kind 建命令**，保留现有单一 JSON 消息入口与处理函数，减少改动。capability：`core:default`；自定义命令对本应用 origin 的可用性需实测，若被 ACL 拦截则加对应 capability。CSP null。
- **Rust→页面**：`evaluate_script` → `WebviewWindow::eval`；`ViewScripts` 队列、`view_loaded`、`scripts_ready` 保留。页面内函数（`setAnswer`/`setTranscript`/`setRunning`/`setThinking`/`setPinned`/`setOlder`/`setConversation` 等）与 HTML 不变。
- 链接：JS 仍发 `{kind:'link', url}`；Rust 用 opener 或继续 Windows ShellExecuteW（平台层）。

### 3.4 系统集成替换清单

| 现状 | 阶段 A 替换 |
|---|---|
| CreateMutexW/FindWindow/PostMessage 单实例 | `tauri-plugin-single-instance` |
| RegisterHotKey/UnregisterHotKey 全局热键（hotkey.rs 自解析） | `tauri-plugin-global-shortcut`（`GlobalShortcutExt`）；解析统一走插件 Shortcut 或保留 hotkey::parse 后转换；`on_shortcut` 处理按下；设置页 capture-shortcut 的动态 unregister/register 行为保持 |
| Shell_NotifyIcon + Win32 自绘菜单（tray.rs/tray/menu.rs） | `TrayIconBuilder` + `MenuBuilder` 原生菜单（打开主窗口/快捷聊天/设置/退出；`on_menu_event`/`on_tray_icon_event`；tooltip 沿用 `AI Tool`；图标 `Image::from_bytes(include_bytes!("../assets/app.ico"))`，需 image-ico feature）。**用户已确认接受样式简化**：不再有自绘标题区/图标/快捷键徽标/高对比度兜底/MSAA；删除 tray.rs 与 tray/menu.rs |
| 注册表 Run 自启（autostart.rs） | `tauri-plugin-autostart`（app_name `AI Tool`、args `--autostart`，启动/设置/同步后按 settings 对齐；旧同值会被覆盖；非 Windows 平台插件自带实现） |
| ShellExecuteW 打开链接 | `tauri-plugin-opener`（Rust 侧） |
| Win32 文件选择框（picker.rs） | 阶段 A 保留（cfg(windows)）；阶段 B 换 dialog 插件 |
| 剪贴板（selection/copy 的复制抓取） | 阶段 A 保留 clipboard.rs（cfg(windows)）；阶段 B 各平台实现 |
| 鼠标/键盘钩子 + 划词（UIA/IA2） | 阶段 A 保留在 platform/windows（安装线程改为主线程，事件投递改 pump）；阶段 B 写 macOS/Linux 新实现 |
| Win32 定位/置顶/DPI/DWM/焦点检测/不抢焦点显示 | 阶段 A 移植到 Tauri Window API（set_position/size、always_on_top、focusable…），Windows 必要处走 `platform/windows` 的 hwnd 辅助（`WebviewWindow::hwnd()`）；接口为阶段 B 留位 |
| control 窗口/原生按钮/EDIT 兜底/SetTimer | 删除（见 3.2） |

- `platform` 模块：`src/platform/mod.rs`（跨平台接口）+ `src/platform/windows.rs`（现有 Windows 实现迁入，`#[cfg(windows)]`）。最小接口面：`selection::spawn(worker_requests, worker_reports, …)`、`foreground_is(view)`/`escape_target`、`show_without_activating(window)`、`position_window(window, point, size, topmost, no_activate)`、`window_hwnd(window)`（Windows only）、剪贴板（阶段 A 内部用）。阶段 A 只实现 Windows 版；其它 OS 明确 TODO。不让 Win32 类型暴露到跨平台代码（App/Panel/full/preferences 改为持有 `tauri::WebviewWindow`）。
- `theme.rs`：阶段 A 可继续读注册表；UI 的 `data-theme` 仍由 Rust 在 HTML 注入（现 `build_view_at` 的 `html.replacen("<html ", ...)` 移入 `shell::create_window`）。
- `update.rs`、`webdav.rs`、`sync.rs` 等维持现状（阶段 B 再处理平台路径差异）。

### 3.5 App / Window 数据结构改造

- `Panel`：`window: HWND` → `window: tauri::WebviewWindow`（或 label + `app.get_webview_window`）；删 `body`、`view`（wry）；保留 `scripts`/`transcript`/`kind`/… 字段；`attach`（挂 WebView）与 `reload` 改成 `shell::reload`；`show` 仍用 `render::update_script` + `run_script`；`open` 用 `shell::position` + `window.show()`/`set_focus()`。
- `full.rs::Full`：`window: Cell<Option<HWND>>` → 存 setup 预创建的 `WebviewWindow`；`open_at`/`draw_session` 只更新内容（`shell::reload`）并 show/focus，不再新建窗口；`on_page_load` 调 `full.scripts_ready`。
- `preferences.rs::Preferences` 同理（窗口 setup 预创建隐藏）。
- `App`：删 `control/status/bar(HWND)/bar_view` 等 Win32 句柄字段（`bar` 改由 shell 管或 `WebviewWindow`）；删 `painter`（GDI 画刷只服务 Win32 窗口背景并未用他就删）、control 窗；保留所有业务字段。
- `ViewScripts` 改存/取 `tauri::WebviewWindow`（或经 `app.get_webview_window(label)`）。`tray::Command`、`hotkey`、`selection` 的纯逻辑测试保留；删 `window_proc` 与只服务它的函数；main.rs 除了平台层外不再 import Win32 UI。

### 3.6 实施步骤（每步可编译可测；建议串行提交）

1. **脚手架/验证（spike）**：加 Tauri 依赖/配置/build.rs/图标/capability；把 main 换成最小 Tauri app：注册协议，在 setup 建测试窗加载 `design::chat_page`，验证：(a) 自定义协议页面加载（Windows 真实 URL 为 `http://aitool.localhost/<view>`）；(b) `__TAURI__.core.invoke('page_message')` 到同步命令并能在主线程访问 `APP`、`withGlobalTauri` 可用；(c) 4 个 initialization scripts 生效（echarts/rich.js/highlight/mermaid 首屏）；(d) `eval` 调 `window.setTranscript` 工作。此步后旧壳保留；spike 通过后进入 2。为防冲突可做成 `examples/` 或 feature。
2. **窗口宿主替换**：`shell.rs` + `Panel`/`Full`/`Preferences`/`App` 字段改造；在 setup 预创建 bar/result/quick/full/settings 五个 Tauri 窗口（隐藏）；把 `build_view_at` 的 IPC/init scripts/on_page_load 移入 `shell`；删除 wry 直接使用与 Win32 窗口创建/WndProc；消息泵→30ms main tick；删 control 窗与 EDIT 兜底；鼠标/键盘钩子移入 platform/windows（先保持同逻辑、改投递）；保留辅助模式前置分发。此时应能跑完整主流程。
3. **系统集成替换**：热键插件、Tauri 原生托盘菜单、自启插件、单实例插件（第一个注册）、opener；删 tray/hotkey/autostart 旧 Win32 实现（保留纯解析逻辑）；处理 `--autostart` 与设置对齐；链接打开。
4. **测试/文档**：替换 5 个 ignored WebView2 测试（Tauri 版本或等价 E2E/手动项，明确记录）；`cargo test --locked`、`cargo check --all-targets`；更新 README/技术设计/产品需求（架构描述）、plan/ledger；手动功能对照清单。
5. **收尾**：release 构建、停旧、从产物启动、验证（同现有流程）。`--autostart` 检查。

每步提交；最终走一轮只读评审。

## 4. 验收

- `cargo test --locked` 全部非 ignored 通过（当前基线 **324 passed / 0 failed / 33 ignored**；迁移后数量可因替换 WebView2 测试变化，但不能丢失覆盖；明确列出替换）。
- `cargo build --release --locked` 成功，exe 名称/路径与现在一致；从 `D:\AI Tool\target-build\release\selection-spike.exe` 启动。
- Windows 功能对照（手动/自动化）：
  - 启动（普通 & `--autostart`）；辅助模式 `--java-selection-worker` / `--apply-update` / `--update-result` 不进入 Tauri；单实例第二次启动聚焦 full；Tauri 原生托盘菜单 4 项（菜单样式简化已接受）；全局热键（默认/设置值/冲突回退）；退出。
  - 五窗：full（聊天/历史/新会话/删除/设置/附件/继续/审批卡/工作链/富内容/思考开关/语言切换）；quick（热键、发送、停止、pin、resize、拖拽、在完整窗口继续）；result（划词触发 Translate/Search/Explain、首屏状态、换语言/重译、追问、pin、失焦收起）；bar 浮条（划词出现、三项动作、无焦点抢占、DPI 缩放、多屏）；settings（加载/保存、WebDAV、热键捕获、自启、探测、更新 UI）。
  - 图表/mermaid/stats/steps/compare/callout 在流式与完成后按原行为渲染；审批卡 allow/deny/auto；工作链行；thinking 默认矩阵。
  - 自启注册表值与旧一致或被正确替代；无双重启动。
  - 不抢焦点/定位/置顶/失焦隐藏与迁移前一致（至少同等可用）。
- 代码卫生：`windows`/`windows-sys` 只在 `#[cfg(windows)]`；`wry` 直接依赖移除；无 `window_proc`/`control` 等旧壳残留；`git -c core.whitespace=cr-at-eol diff --check` 干净。
- 阶段 A 不要求 macOS/Linux 编译/运行；平台接口已隔离，列入阶段 B。

## 5. 风险与待验证

1. **同步命令线程**：Tauri sync command 是否确定在主线程执行（`APP` 为 thread_local）→ spike 验证；若否，`page_message` 改 channel→主线程 pump 分发。
2. **低层钩子 + Tauri/tao 事件循环**：`SetWindowsHookExW(WH_MOUSE_LL/WH_KEYBOARD_LL)` 在主线程安装、由 tao 消息循环驱动是否稳定？原 `GetMessage` 循环里的 Escape 预拦截要改到 hook 回调中判断/`app.escape`；需实测鼠标钩子时延、事件循环阻塞。若不行，保留专用钩子线程 + 跨线程投递。
3. **无焦点浮条**：`focusable(false)` + `show()` + 定位后是否像 WS_EX_NOACTIVATE + SWP_SHOWWINDOW 一样不抢焦点、仍能收到鼠标点击（quick 需要输入焦点；result 是否需要焦点？现状 `Panel::open` 会 `SetForegroundWindow` 故 result/quick 抢焦点，bar 不抢）。若 `show()` 抢焦点，用 Windows hwnd 的 `ShowWindow(SW_SHOWNOACTIVATE)` 等平台辅助。
4. **自定义协议 + IPC 权限**：Windows 上实际页面 origin 是 `http://aitool.localhost`（wry 改写；`on_navigation` 也是这个 URL）；Tauri 已把注册的自定义协议来源当 local，origin/capability 应可用，但仍需 spike 验证 `__TAURI__.core.invoke`（`withGlobalTauri`）与 CSP null 下 inline script。若不行：退路 `WebviewUrl::App` + 静态壳 + `document.write`/前端注入（复杂度增加），或把该 origin 加入 capability/core permission。
5. **动态页面 reload**：`navigate` 重载自定义协议页是否触发 initialization scripts 重跑、`on_page_load` 重放（脚本队列会重放）→ 验证；若不行，改 `eval` 更新 document（初始脚本已在全局，改造成本高）。
6. **Tauri 构建/资源**：`frontendDist` 必须存在；`bundle.active:false` 下 `cargo build --release` 是否即可（无需 `cargo tauri` CLI？`tauri-build`+`generate_context!` 应足够）；图标/版本信息/应用 manifest 与 Tauri 构建资源和原 embed-resource 的取舍；`identifier` 合法；实际构建验证。
7. **数据目录/身份**：settings/vault 的 `%APPDATA%\AI Tool` 与 WebView2 数据目录保持；Tauri identifier 仅用于 Tauri 自身 state（若用）；exe 名保持 `selection-spike`。旧自启注册表值名与新插件值名一致（app_name "AI Tool"）需实际验证，避免双启动。
8. **窗口关闭/焦点事件**：Tauri `WindowEvent::CloseRequested` / `Focused` 与现有 WM_CLOSE/失焦隐藏、pin 语义、Escape、托盘退出是否有差异（尤其 result/quick 隐藏 vs 关闭）→ 逐项实测。
9. **性能/内存**：每窗口一个 Tauri WebView（5 个）与原每窗一个 wry WebView 同量级；Tauri 使用 wry 0.58.2，初始化脚本时机仍可能早于 `<html>`（原 ECharts DOM 根包装必须保留）。
10. **测试**：原 WebView2 ignored 测试用 wry `build_as_child`/原生窗口；迁 Tauri 后不能直接跑，需替换为 Tauri 测试 harness（可能要 event loop）或降级为手动/E2E，必须明确不静默删除。
11. **平台接口**：阶段 A 若把 selection.rs 等全部 `#[cfg(windows)]`，非 Windows `cargo check` 会因 main.rs 引用未实现平台 API 失败；符合「阶段 A 只承诺 Windows」，但阶段 B 接口需在设计中清楚（trait 或同名 per-OS 模块）。
12. **窗口创建死锁**（builder-check 发现）：已选「setup 预创建 5 个窗口（隐藏）」规避；full/settings 不再懒创建。后续若要懒创建必须经主线程 deferred 队列，不在 command/事件处理器里同步 `WebviewWindowBuilder::build()`。

## 8. builder-check 修订记录（2026-12-21）

- 自定义协议在 Windows 的真实 URL 是 `http://aitool.localhost/<view>`（wry 改写）；allowlist、capability 与验收都用真实来源。
- 同步 command / 事件处理器内建窗会在 Windows 死锁 → 5 个窗口一律 setup 预创建隐藏；`open_full`/`open_preferences` 只 show/focus。
- 托盘菜单改 Tauri 原生菜单（4 项行为不变；失去自绘标题/图标/徽标/MSAA），用户 2026-12-21 确认接受。
- 辅助模式（`--java-selection-worker`、`--apply-update`、`--update-result`）在进入 Tauri 之前分发；single-instance 插件第一个注册。

## 6. 明确不做（本阶段）

macOS/Linux 平台实现与验证；终端工具；安装器/签名/自动更新更换；功能行为变更；UI/样式重做；数据格式变化（仍 schema 5）。

## 7. 阶段 B（后续，不在本阶段实施）

按平台实现 `platform`：划词采集（macOS Accessibility / Linux AT-SPI / X11 选择等）、不抢焦点窗口、剪贴板、文件选择器、主题、自启（插件已跨平台，验证即可）；对 macOS/Linux 做编译与功能验证、打包（.app/.dmg、deb/AppImage 等）；评估 `tauri-plugin-clipboard-manager`、`dialog` 等。届时另写设计。
