# AI Tool

面向 Windows 的 Rust 桌面 AI 工具。目标是在其他应用中划词翻译、搜索或解释，也能用快捷键打开聊天，并在完整窗口里浏览或继续同一条会话。

## 使用

在装有 WebView2 Runtime 的 Windows x64 上直接启动便携版 AI Tool。已运行旧版时，先从系统托盘退出旧版。关闭窗口会隐藏应用，托盘菜单提供完整窗口、设置、快捷聊天和退出入口。

- 在「模型与搜索」中填写 OpenAI 兼容端点、模型标识和 API Key。模型卡片可以分别检测文本连通性和图片识别，联网搜索卡片单独检测 Tavily。
- 点击「快捷键与窗口」中的快捷键框，按下新组合键，注册成功后即生效。小窗默认在关闭后的 180 秒内恢复最近会话，可修改时长，或设为 0 关闭自动恢复。点「在完整窗口继续」可打开同一会话。
- 「快捷功能禁用思考」开启时，快捷聊天、翻译、搜索和解释请求携带关闭思考字段。完整窗口发送的请求使用模型供应商的默认推理设置。
- 输入框支持 PNG、JPEG、WebP、PDF 以及 UTF-8 TXT、Markdown、CSV、JSON，每次最多 4 个，每个最多 4 MiB，合计最多 8 MiB。每个文本附件最多 128 KiB。图片和 PDF 需要模型网关支持相应的消息类型。
- 在「WebDAV 同步」填写 HTTPS 目录或 `settings.json` 地址，保存连接后可手动同步或开启自动同步。设置和 API Key 随配置同步，远端设置文件包含明文 API Key。会话和附件保存在本机，WebDAV 密码由当前 Windows 用户的 DPAPI 保护。 [WebDAV 同步设计](docs/WebDAV同步设计.md)

## 交接文档

| 文档 | 内容 |
| --- | --- |
| [产品需求](docs/产品需求.md) | 三种入口、浮窗状态、翻译规则、搜索和解释、附件及验收口径 |
| [划词研究](docs/划词研究.md) | 真实应用兼容性、开源实现、性能实测和仍未证实的场景 |
| [技术设计](docs/技术设计.md) | 当前 Rust 代码结构、会话与模型流的目标架构 |
| [WebDAV 同步设计](docs/WebDAV同步设计.md) | 版本、离线改动、冲突合并和条件写入 |
| [开发交接](docs/开发交接.md) | 构建、复测、代码入口和后续开发顺序 |
| [界面原型](docs/ui-prototype/README.md) | 可点击的桌面原型、11 张界面图和实现参考 |
| [历史实验记录](原型验证.md) | 测试过程、证据以及已撤销的试验 |

## 从源码构建

使用 Rust MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK。

```powershell
cargo test --locked
cargo build --release --locked
.\target\release\selection-spike.exe
```

主要入口和验收方法见 [开发交接](docs/开发交接.md)。

应用内图标统一使用本地 SVG。按钮、折叠箭头、状态勾选和品牌标记禁止用字符或 Emoji 充当图标。WebView 按钮复用 `design::icon` 并提供可访问名称，托盘动作使用 [共享 SVG](assets/tray-icons.svg)。Windows 标题栏的系统按钮由操作系统绘制。
