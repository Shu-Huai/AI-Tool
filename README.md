# AI Tool

面向 Windows 的 Rust 桌面 AI 工具。目标是在其他应用中划词翻译、搜索或解释，也能用快捷键打开聊天，并在完整窗口里浏览或继续同一条会话。

## 使用

在装有 WebView2 Runtime 的 Windows x64 上运行 `AI-Tool-Setup-x64.exe`。默认安装到 `C:\Program Files\AI Tool`，首次安装可选择其他目录。升级沿用当前安装目录，设置和会话保存在用户目录。关闭窗口会隐藏应用，托盘菜单提供完整窗口、设置、快捷聊天和退出入口。

- 在「模型与搜索」中填写 OpenAI 兼容端点、模型标识和 API Key。模型卡片可以分别检测文本连通性和图片识别，联网搜索卡片单独检测 Tavily。
- 点击「快捷键与窗口」中的快捷键框，按下新组合键，注册成功后即生效。小窗默认在关闭后的 180 秒内恢复最近会话，可修改时长，或设为 0 关闭自动恢复。点「在完整窗口继续」可打开同一会话。
- 同一页的「开机自启」开关会在登录 Windows 后自动启动应用，只驻留托盘，不弹出窗口。开关状态随设置同步，系统启动项按当前程序路径登记。
- 完整窗口和每个小窗的输入框工具栏都有「思考」按钮，开关跟着会话保存并随 WebDAV 同步。新会话里，完整窗口的聊天默认开启思考，小窗以及所有翻译、搜索、解释回合默认关闭；完整窗口里的翻译、搜索、解释回合固定关闭思考，不受按钮影响。开启思考的回合会显示模型的推理内容，关闭时不显示。旧配置里的「快捷功能禁用思考」仅为兼容保留，不再生效。
- 输入框支持 PNG、JPEG、WebP、PDF 以及 UTF-8 TXT、Markdown、CSV、JSON，每次最多 4 个，每个最多 4 MiB，合计最多 8 MiB。每个文本附件最多 128 KiB。图片和 PDF 需要模型网关支持相应的消息类型。
- 回复里的 `chart` 围栏（ECharts option JSON）画成图表，`mermaid` 围栏画成流程图，`stats` / `steps` / `compare` 围栏（JSON）画成关键数字卡、步骤条和对比卡，`> [!NOTE]`、`> [!TIP]`、`> [!IMPORTANT]`、`> [!WARNING]`、`> [!DANGER]` 引用块显示为带图标的提示块；普通代码块语法高亮，标题、表格、引用、链接等排版也有增强。图表与卡片的渲染库随应用离线打包；写得不对或渲染失败时保留原文并提示，未知围栏仍按普通代码块显示。图片只接受 https 链接。模型会被提示在合适的时候使用这些富内容格式；Mermaid 和图表默认配色跟随界面主题。配置 Tavily 后，聊天、解释和搜索回合的模型还可以调用 `image_search` 搜索网络图片，把选中的 https 图片以 Markdown 插进回答（图片链接不进文字引用列表）；不提供 AI 生成图片功能。
- 在「WebDAV 同步」填写 HTTPS 目录或 `settings.json` 地址，可在连接卡片检测读写和删除权限。保存后支持手动或自动同步设置、会话和附件。远端设置文件包含明文 API Key，WebDAV 密码由当前 Windows 用户的 DPAPI 保护。 [会话存储与同步设计](docs/会话存储与同步设计.md)
- 打开会话后，从标题栏点「删除会话」并确认。应用清理本机文件，随后通过 WebDAV 删除远端目录并通知其他设备。
- 「设置 → 更新」支持手动检测。开启自动检测后，每次打开完整窗口和后台每隔 24 小时都会检测。发现新版会先询问，确认后下载安装包并校验，退出应用，按 Windows 授权提示完成安装并重新打开。应用内安装适用于通过安装包安装的版本。

## 交接文档

| 文档 | 内容 |
| --- | --- |
| [产品需求](docs/产品需求.md) | 三种入口、浮窗状态、翻译规则、搜索和解释、附件及验收口径 |
| [划词研究](docs/划词研究.md) | 真实应用兼容性、开源实现、性能实测和仍未证实的场景 |
| [技术设计](docs/技术设计.md) | 当前 Rust 代码结构、会话与模型流的目标架构 |
| [WebDAV 同步设计](docs/WebDAV同步设计.md) | 版本、离线改动、冲突合并和条件写入 |
| [开发交接](docs/开发交接.md) | 构建、复测、代码入口和后续开发顺序 |
| [界面原型（旧版）](docs/ui-prototype/README.md) | 改版前的可点击桌面原型、11 张界面图和实现参考 |
| [Aurora Glass 视觉规范](docs/superpowers/specs/2026-12-20-aurora-glass-design.md) | 现行界面的配色、玻璃层级、动效与组件规格 |
| [历史实验记录](原型验证.md) | 测试过程、证据以及已撤销的试验 |

## 从源码构建

使用 Rust MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK。

```powershell
cargo test --locked
cargo build --release --locked
.\target\release\selection-spike.exe
```

主要入口和验收方法见 [开发交接](docs/开发交接.md)。

### 安装包发布

在 Windows 上构建后，可运行 `.\installer\Build-Installer.ps1 -AppExecutable .\target\release\selection-spike.exe -Version 0.3.0`，版本号使用 `Cargo.toml` 中的当前版本，产物在 `target\distribution`。

向 GitHub 推送与 Cargo 版本一致的稳定标签（例如 `v0.3.0`）时，发布工作流会运行测试，构建并验证安装包，然后上传到 GitHub Releases。应用内检测使用公开发布的 `AI-Tool-Setup-x64.exe`。

应用内图标统一使用本地 SVG。按钮、折叠箭头、状态勾选和品牌标记禁止用字符或 Emoji 充当图标。WebView 按钮复用 `design::icon` 并提供可访问名称，托盘动作使用 [共享 SVG](assets/tray-icons.svg)。Windows 标题栏的系统按钮由操作系统绘制。
