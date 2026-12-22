# AI Tool · Aurora Glass 视觉系统设计

日期：2026-12-20
状态：历史提案（部分被后续实现取代，2026-12-22 注）

> **2026-12-22 注**：本文是最初的 Aurora Glass 视觉提案，不是现行规格。落地时配色改为蓝青系（品牌 `#2563EB` / `#6AA9FF`，原文为 `#5B3FE8` / `#8D78FF`）、阅读栏宽改为 840px（原文 640px）、浮窗启用了系统 Acrylic（原文写不做系统级透明窗口）。玻璃分层、组件与交互原则仍可参考，但**颜色、尺寸等令牌以 `assets/ui.css` 的 `:root` 与 `src/theme.rs` 为准**（原生 GDI 用 `Palette`）；现行说明见 [技术设计](../../技术设计.md) 的「界面与视觉系统」与根目录 [README](../../../README.md)。文中「待用户确认」、未勾选的验收清单与具体色值都是当时状态。

## 背景

当前界面有一套能用、可读的主题：深/浅两套色板、统一的灰紫基底、玻璃感页面壳层、自定义 `select` 与部分卡片样式。但视觉上离「现代、高科技、精致桌面产品」还有明显距离：

- 令牌只有 33 个，`ui.css` 里仍有零散硬编码色；阴影 / 圆角 / 动效时长没有成体系；
- 开关、复选、下拉、进度条、滚动条还留着半原生形态；
- 多数控件只有默认态和 160 ms ease 的 hover/active，没有统一的 hover → active → focus-visible → disabled 状态设计；
- 深/浅主题是分别写出来、分别修补的，浅色画布偏紫，卡片不够干净；浮窗 `search` / `translate` 用大段选择器覆写半径与配色，跟外窗的 8 px 圆角对不齐；
- 富内容（图表、Mermaid、代码块、来源卡）与普通消息的材质不一致。

用户 2026-12-20 的要求：重新定义整个 App 的视觉，一个全局样式给所有组件引用；高松玻璃感、阴影、高光、圆角、边框、背景、配色；所有交互都要有 hover / 点击 / 状态反馈；滚动条与全部组件自定义；动效非线性缓动；「逐步拆解，把所有细节做到最好」。

用户已选择视觉方向 **A · 极光玻璃（Aurora Glass）**：深夜蓝紫底 + 极光光场，紫色仍是品牌主色、青色只做数据辅助色；半透明玻璃、1 px 发光边、顶部高光、大圆角；动效「轻、润、稳」，像高级桌面产品而不是游戏 HUD。

## 目标与非目标

### 目标

1. 建立**一套**设计系统：令牌（颜色 / 玻璃 / 阴影 / 圆角 / 间距 / 字体 / 动效 / 模糊）→ 基础控件 → 页面壳层 → 对话与富内容，任何页面与控件只从令牌取样式，没有局部硬编码。
2. 重写 `assets/ui.css`，重定义明暗两套主题（`light-dark()` + `data-theme`），让极光光场在明暗下都自然、浅色卡片依然接近白。
3. 全量自定义控件：按钮、图标按钮、输入框、下拉框（含 base-select picker）、复选、开关、进度条、滚动条、通知、来源卡、对话气泡、翻译 / 检索 / 解释卡片、代码块、引用、对话框、选区浮条。
4. 所有可交互元素都有完整、可见的状态反馈：hover / active / focus-visible / disabled / aria-pressed / aria-current；指针追光与按钮高光。
5. 统一、克制的非线性动效；尊重 `prefers-reduced-motion`。
6. 界面细节与原生层一致：浮窗外圆角仍是 8 px，原生窗口颜色（`theme.rs` 的 GDI 色板）与新的界面令牌不打架。

### 非目标

- 不改 DOM 骨架、现有 class 名、消息 / 会话 / 意图 / 模型 / 工具 / 权限行为；不改窗口尺寸、位置、拖拽、缩放、失焦隐藏、热键、IPC 协议。
- 不改布局结构（sidebar / topbar / feed / composer / settings-grid 等）与断点 860 / 580 的结构含义。
- **不做**操作系统级透明窗口 / Mica / Acrylic；不改 DWM 阴影和窗口边框。玻璃只在 WebView 页面内：页面极光光场 + 半透明表面 + `backdrop-filter`。
- 不引入网络字体、CDN、CSS 框架、JS 动画库或构建步骤；不改变「单 exe、离线可用」。
- 不重写图标集合（沿用内联线性 SVG `ico()`），不换产品名 / 图标；原生 `title` 提示仍保留。
- 不重画 `docs/ui-prototype/` 里的旧画稿；只在 README 与原型 README 标注它是旧版。
- 不改变 Markdown 渲染白名单、富内容（ECharts / Mermaid / highlight.js）的脚本与数据契约。
- 不为了视觉效果新增测试依赖或引入 WebView 截图基线；验证用既有测试 + 临时预览 + 手工目检。

### 硬约束

- WebView2 / Chromium 内核；样式通过 `design::shell()` 用 `include_str!` 打包进页面。
- `design.rs` 现有测试与 `full.rs`、`session.rs` 等对类名 / 结构有断言；class 名与元素层级不能改。
- `src/theme.rs` 另有一份原生调色板（GDI 画刷 / 标题栏 / 系统控件）与对比度测试；CSS 换色后必须同步它，否则深色模式会出现「页面是新色、窗口边框 / 滚动条底色是旧色」的错位。
- 性能：消息区每次流式增量都会整段替换 `innerHTML`；**卡片上不能挂 `backdrop-filter`**，否则每个增量都会重算模糊。模糊只给常驻壳层与整窗 panel。
- 双主题都要亮 / 暗对比度达标；浅色画布不能被紫蓝色压暗，卡片要接近白。
- Windows 构建，单 exe，无额外运行时资源。

## 已考虑的方向与方案

### 视觉方向

| 方向 | 概述 | 结论 |
| --- | --- | --- |
| **A · 极光玻璃（Aurora Glass）** | 深夜蓝紫底 + 极光光场；紫色主品牌、青色只做数据辅助；半透明玻璃、1 px 发光边、顶部高光、大圆角；动效轻、润、稳 | **采用**（用户选择）。既有品牌紫色延续，又比当前更有科技感；玻璃可只局限在页面内，不动原生窗口 |
| B · 曜石 HUD | 近黑底 + 青色霓虹描边 + 强网格 / 扫描线，重科技感 | 放弃。容易像游戏 HUD，长时间聊天视觉疲劳；浅色主题难做同类气质 |
| C · 晨雾瓷白 | 极浅低对比、无光场、安静 | 放弃。干净但品牌记忆弱，缺少用户要的「现代高科技」与玻璃层次 |

### 实现路线

| 路线 | 说明 | 结论 |
| --- | --- | --- |
| 在旧样式上追加一层覆盖 | 只追加新皮肤、旧规则保留 | 放弃。硬编码色、重复选择器、半原生控件都会残留，等于两套系统三套值 |
| **重写令牌与组件、保留 DOM** | 重写 `ui.css`；`select.css` 跟随；同步 `theme.rs` 色板；只加极少量 JS 钩子 | **采用**。可以一次把令牌层、控件、壳层、富内容统一；不动行为与类名，回归面可控 |
| 改页面模板做组件化 | 改生成 HTML 的结构、抽出更多共享组件函数 | 放弃（本轮）。这是结构重构，会牵动大量测试与布局逻辑；与「先把视觉做到最好」是两件事，另行讨论 |

## 设计系统

### 主题、光场与材质

**Dark「Midnight Aurora」**：画布 `#090B17`，极光在右上角以紫 `rgba(117,86,255,.30)` 为主、左下角青 `rgba(34,211,238,.14)`、右下角玫 `rgba(236,72,153,.12)`、底部暖 `rgba(255,176,102,.08)` 作调；玻璃是偏深蓝的烟色，亮边要克制。

**Light「Daybreak Glass」**：画布 `#F3F5FC`（只带一点点冷色），极光用淡紫 `rgba(139,117,255,.30)` / 淡青 `rgba(76,196,229,.20)` / 淡玫 `rgba(244,143,196,.16)` / 暖桃 `rgba(255,203,148,.18)`；卡片近白（`#FFFFFF`），玻璃 `rgba(255,255,255,.62)` / `.82`。**不允许**用大面积紫蓝渐变覆盖 canvas 或卡片，紫色只出现在品牌控件、焦点和极光的上缘。

背景实现：

- `html { background: var(--canvas); }`；`body` 透明、`overflow:hidden`；`.app / .conversation / .settings-page / .panel-page` 表面透明（panel 自己带玻璃）。
- `body::before` 为 fixed 光场，四层 radial-gradient 叠在 `--canvas` 上；位置与两层主题的透明度都来自 `--aurora-*` 令牌，不写死 rgba。
- 可选细噪点：160 px 的 SVG `feTurbulence` data-URI 平铺在 `body::after`，`opacity ≤ .04`，`pointer-events:none`，不做混合模式的昂贵处理；若观感不需要可去掉。
- 极光以极慢的位移 / 呼吸（约 36 s、alternate）存在；只在 `prefers-reduced-motion: no-preference` 下播放。第一版以稳定为优先：如果真实 WebView 里模糊 + 动画掉帧，就保留静态光场（不加动画）——**性能优先**。

**玻璃层级**（避免无意义的 blur 堆叠）：

1. **Chrome glass**：`.sidebar`、`.topline`、`.settings-nav`、`.settings-footer`、`.panel-page .titlebar`、`.float-footer` —— `--glass` + `backdrop-filter: blur(20px) saturate(1.35)` + 细边 + 内高光。它们位于页面边缘，模糊一次即止。
2. **Panel / lifted glass**：`.panel-page` 整窗 `--glass-strong` + blur 28px + `--shadow-3`；`.composer` `--glass-strong` + blur 24px + `--shadow-2`（focus 时提亮边框 + 品牌光晕）；`.confirm-dialog` `--glass-strong` + blur 28px + `--shadow-4`。
3. **Static glass**：`.translation-turn`、`.search-turn`、`.explain-turn`、`.settings-section`、`.user-bubble`、`.reasoning`、`.references` —— 半透明 `--glass`（浅色近白、深色偏蓝）+ 1 px 玻璃边 + 内高光 + `--shadow-1/2`，**不加 `backdrop-filter`**。它们靠半透明贴住极光光场；消息区流式更新不重新算模糊。
4. 其余（普通助手文本、`selected` 等）不另加底板。

`@supports not ((backdrop-filter: blur(1px)) or (-webkit-backdrop-filter: blur(1px)))` 时，所有玻璃回退为 `--surface` 的近不透明底色（≥.96），保证可读性。

嵌套元素不叠加 `backdrop-filter`；只在上表元素上使用。

**高光与深度**：每层玻璃都用 `inset 0 1px 0 var(--glass-highlight)` 模拟顶部受光；外阴影用四档 `--shadow-*`；实心按钮带品牌阴影 `--shadow-brand`；hover 抬起 1 px、active 压回，阴影随之从 1 档升 2 档。

**指针追光**：`COMMON_SCRIPT` 里加一次指针事件委托（rAF 节流）：进入上述可悬停表面时记录 `--mx / --my`（相对百分比），离开时清除。CSS 用 `::after` 的 180–220 px radial-gradient（`--glow`）`opacity` 150 ms 淡入；`pointer-events: none`；不改变布局；不与文案层争层级（z-index 0 vs 内容 1）。`prefers-reduced-motion: reduce` 时保留静态 hover 变化、关闭过渡动画（光斑可静态显示或直接不显示）。

### 令牌

令牌全部定义在 `ui.css` 的 `:root` 里；颜色用 `light-dark()`，由 `:root[data-theme="light"|"dark"] { color-scheme: … }` 切换；`@media (prefers-color-scheme)` 不单独重复值（`main.rs` 已把系统主题写到 `data-theme`）。新令牌都带语义，不出现 `--purple-2` 这样的色名。

**保留旧名**（`select.css` 和旧原型仍引用）：`--surface`、`--canvas`、`--sidebar`、`--line`、`--ink`、`--muted`、`--faint`、`--primary`、`--primary-strong`、`--primary-soft`、`--primary-hover`、`--pink`、`--destructive-surface`、`--ok`、`--warning`、`--field`、`--raised`、`--accent-surface`、`--scroll-thumb`、`--warning-border`、`--warning-surface`、`--ambient-violet`、`--ambient-blue`、`--glass`、`--glass-edge`、`--elevation-low`、`--elevation-popup`。其中 `--primary` = `--brand`、`--primary-strong` = `--brand-strong`、`--ink` = `--ink`、`--muted` = `--ink-muted`、`--faint` = `--ink-faint` 等，只做别名，不产生第二个值。

**新增**：

- 品牌 / 数据：`--brand`、`--brand-2`、`--brand-hover`、`--brand-press`、`--brand-strong`、`--brand-soft`、`--on-brand`、`--data`、`--data-soft`、`--focus`、`--selection`。
- 语义：`--ok`、`--ok-soft`、`--warn`、`--warn-soft`、`--danger`、`--danger-soft`。
- 文本 / 线：`--ink`、`--ink-muted`、`--ink-faint`、`--line`、`--line-strong`。
- 表面 / 玻璃：`--surface`、`--surface-raised`、`--surface-sunken`、`--field-bg`、`--field-border`、`--field-border-hover`、`--glass`、`--glass-strong`、`--glass-border`、`--glass-highlight`、`--code-bg`。
- 极光 / 遮罩：`--aurora-violet`、`--aurora-cyan`、`--aurora-rose`、`--aurora-warm`、`--scrim`、`--scroll-thumb`、`--scroll-thumb-hover`。
- 材质：`--shadow-1` … `--shadow-4`、`--shadow-brand`、`--glow`、`--blur-1`（12 px）、`--blur-2`（20 px）、`--blur-3`（28 px）。
- 形状 / 节奏：`--radius-xs` 6、`--radius-sm` 8、`--radius-md` 10、`--radius-lg` 14、`--radius-xl` 18、`--radius-2xl` 22、`--radius-pill` 999；`--space-1` … `--space-8`（4/8/12/16/20/24/32/40）；`--dur-1` 90 ms、`--dur-2` 150 ms、`--dur-3` 220 ms、`--dur-4` 340 ms、`--dur-5` 480 ms；`--ease-out: cubic-bezier(.22,1,.36,1)`、`--ease-spring: cubic-bezier(.34,1.56,.64,1)`、`--ease-inout: cubic-bezier(.65,0,.35,1)`。

#### 核心色值

| 令牌 | Light | Dark |
| --- | --- | --- |
| `--canvas` | `#F3F5FC` | `#090B17` |
| `--surface` | `#FFFFFF` | `#131528` |
| `--surface-raised` | `#FBFCFF` | `#1A1D35` |
| `--surface-sunken` | `#EDF0FA` | `#0D0F21` |
| `--ink` | `#191828` | `#F0F1FB` |
| `--ink-muted` | `#5B5B77` | `#A7ABC9` |
| `--ink-faint` | `#6B6A87` | `#8A8FAD` |
| `--line` | `#E4E6F3` | `#22253F` |
| `--line-strong` | `#D3D6EA` | `#34385A` |
| `--brand` | `#5B3FE8` | `#8D78FF` |
| `--brand-2` | `#6D55F4` | `#6E7BFF` |
| `--brand-hover` | `#4C30D9` | `#9F8CFF` |
| `--brand-press` | `#4227C4` | `#7B66F2` |
| `--brand-strong` | `#4527C9` | `#CBC2FF` |
| `--brand-soft` | `#ECE9FF` | `rgba(122,102,255,.18)` |
| `--on-brand` | `#FFFFFF` | `#0B0D1B` |
| `--data` | `#0B6E88` | `#6CD8F0` |
| `--data-soft` | `#E1F6FB` | `rgba(50,190,222,.14)` |
| `--ok` / `--ok-soft` | `#0F7A55` / `#E4F8EF` | `#68DFAE` / `rgba(60,200,150,.14)` |
| `--warn` / `--warn-soft` | `#8A5412` / `#FFF4E5` | `#F2BE7D` / `rgba(240,170,90,.14)` |
| `--danger` / `--danger-soft` | `#BD2B68` / `#FDEBF3` | `#FF92BD` / `rgba(255,120,170,.16)` |
| `--focus` | `#5B3FE8` | `#A998FF` |
| `--field-bg` | `#FFFFFF` | `rgba(255,255,255,.045)` |
| `--field-border` | `#CBD0E5` | `rgba(255,255,255,.13)` |
| `--field-border-hover` | `#AEB5D4` | `rgba(255,255,255,.24)` |
| `--code-bg` | `#F6F7FD` | `#0E1022` |
| `--glass` | `rgba(255,255,255,.62)` | `rgba(21,24,47,.58)` |
| `--glass-strong` | `rgba(255,255,255,.82)` | `rgba(26,29,56,.78)` |
| `--glass-border` | `rgba(77,68,138,.14)` | `rgba(255,255,255,.10)` |
| `--glass-highlight` | `rgba(255,255,255,.90)` | `rgba(255,255,255,.16)` |
| `--aurora-violet` / `-cyan` | `rgba(139,117,255,.30)` / `rgba(76,196,229,.20)` | `rgba(117,86,255,.30)` / `rgba(34,211,238,.14)` |
| `--aurora-rose` / `-warm` | `rgba(244,143,196,.16)` / `rgba(255,203,148,.18)` | `rgba(236,72,153,.12)` / `rgba(255,176,102,.08)` |
| `--scrim` | `rgba(24,20,52,.28)` | `rgba(3,4,12,.55)` |
| `--selection` | `rgba(91,63,232,.18)` | `rgba(141,120,255,.30)` |
| `--scroll-thumb` / hover | `rgba(71,64,116,.22)` / `.38` | `rgba(255,255,255,.18)` / `.32` |

**阴影**（用 `light-dark()` 写在同一令牌里）：

- `--shadow-1`: light `0 1px 2px rgba(31,24,72,.06), 2px 6px rgba(31,24,72,.04)`；dark `0 2px 4px rgba(0,0,0,.35), 0 6px 14px -6px rgba(0,0,0,.45)`。
- `--shadow-2`: light `0 2px 4px rgba(31,24,72,.05), 0 10px 24px -8px rgba(52,38,112,.16)`；dark 深一档的柔影。
- `--shadow-3`: light `0 6px 14px rgba(31,24,72,.06), 0 24px 56px -18px rgba(52,38,112,.24)`；dark 柔影。
- `--shadow-4`: light `0 10px 24px rgba(31,24,72,.08), 0 40px 88px -28px rgba(52,38,112,.32)`；dark 深柔影。
- `--shadow-brand`: 品牌色 45% 的柔和外晕 + 顶部 1 px 内高光。
- `--glow`: light `rgba(139,117,255,.16)`；dark `rgba(141,120,255,.22)`（指针追光用）。

**对比度**（已用 sRGB 相对亮度脚本计算；实现时复验）：

| 前景 / 背景 | Light | Dark |
| --- | --- | --- |
| `--ink` / `--surface` | 17.46 | 16.03 |
| `--ink-muted` / `--surface` | 6.55 | 7.99 |
| `--ink-faint` / `--surface` | 5.20 | 5.67 |
| `--brand` / `--surface` | 6.32 | 5.37 |
| `--on-brand` / `--brand` | 6.32 | 5.76 |
| `--on-brand` / `--brand-2` | 4.93 | 5.46 |
| `--brand-strong` / `--brand-soft` | 7.40 | 8.77 |
| `--data` / `--data-soft` | 5.22 | 8.55 |
| `--ok` / `--ok-soft` | 4.82 | 8.58 |
| `--warn` / `--warn-soft` | 5.76 | 8.25 |
| `--danger` / `--danger-soft` | 4.95 | 6.71 |
| `--ink-muted` / `--canvas` | 6.01 | 8.69 |

（Dark 的 soft 值按合成在 `#131528` 上计算；其它底上的情况在实现时用同样方法复验。）`--ink-muted` / `--ink-faint` 在玻璃底上的最低值也需 ≥ 4.5；不达标就把底色往 `--surface` 收或把文字往 `--ink` 收。

#### 圆角与几何

| 用途 | 半径 |
| --- | --- |
| 微标签 / 小复选 | `--radius-xs` 6 |
| 按钮 / 输入 / 图标按钮 / 浮条窗口外缘 / 浮窗 | `--radius-sm` 8（**浮窗外圆角统一 8 px，与 DWM 对齐**） |
| 输入框、下拉、附件 chip | `--radius-md` 10（chip 用 pill） |
| 代码块、引用、提示条、小卡片 | `--radius-lg` 14 |
| 翻译 / 检索 / 解释卡、设置卡、用户气泡 | `--radius-xl` 18（气泡右下角 6） |
| 对话框 / 大弹层 | `--radius-2xl` 22 |
| 胶囊 / 开关 / 滚动条 | `--radius-pill` |

去掉 `.panel-page:is([data-kind="search"], [data-kind="translate"])` 对 12 px 的覆写，统一回归 8 px；`.panel-page` 的内层卡片才用 `--radius-xl`。

间距令牌 `--space-1..8` = 4/8/12/16/20/24/32/40 px。布局常量（不动结构，只调间隙）：`--sidebar-w` 248、`--settings-nav-w` 208、`--topline-h` 52、`--panel-title-h` 46、`--float-footer-h` 46、`--reading-w` 640。消息行间距 18 px，transcript 上下 26 / 14。

#### 字体

- 正文：`"Segoe UI Variable Text", "Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI", "Microsoft YaHei", system-ui, sans-serif`。代码：`"Cascadia Code", "Cascadia Mono", Consolas, monospace`。
- 尺寸 / 行高：base 14 px；回复正文 14 / 1.72；用户气泡 13.5 / 1.65；辅助文字 12 / 1.55；微标签 11.5；设置页 h1 22 / 650 / -0.02em；会话标题 15 / 620；分节 h2 14 / 650；welcome 标题 `clamp(24px, 3vw, 30px)` / 1.35 / 640 / -0.02em；代码 12.5 / 1.65。
- 字重只用 400 / 500 / 600 / 650；标题略紧（-0.01 ~ -0.02em），中文不使用负字距。正文与标题加 `text-wrap: pretty`；数字用 `font-variant-numeric: tabular-nums`（用量统计等）。
- 保留 `font-family` 的 CJK 回退链，避免中文变成衬线或方框。

### 动效与状态

- 时长：hover / focus 150 ms `--ease-out`；active 按下 90 ms 线性 → 松开 220–340 ms `--ease-spring`（仅小控件）；面板 / 对话框 340 ms；welcome 入场 480 ms；详情展开 200 ms；开关滑块 220 ms spring；进度条数值过渡 340 ms。
- 交互反馈（全部控件至少有 4 项中的 3 项：底色 / 边线 / 位移 / 阴影）：

  | 状态 | 统一规则 |
  | --- | --- |
  | hover | 底色向 `--surface-raised` / `--brand-hover` 移动；实心按钮亮 1 档并抬 1 px；ghost 显示 `--field-bg` 圆底；指针追光淡入；边框到 `--field-border-hover` |
  | active | `scale(.97)`（图标按钮 .94），阴影降 1 档，**无** translateY 上抬 |
  | focus-visible | `outline: 2px solid var(--focus); outline-offset: 2px;` 或同视觉的双层 ring（≥ 3:1）；不给鼠标 click 加焦点环 |
  | disabled | `opacity:.45` + `cursor:not-allowed`；无 hover / 抬升；保留可读文本 |
  | pressed / current | `aria-pressed=true` / `aria-current` 用 `--brand-soft` + `--brand-strong`，侧栏当前项 3 px 品牌指示条 |

- 入场：
  - `.welcome`：opacity 0 → 1，translateY(8px) → 0，scale(.992) → 1，480 ms `--ease-out`（只播一次）；
  - `dialog[open]`：opacity + scale(.96 → 1)，340 ms `--ease-spring`；`::backdrop` 遮罩淡入 150 ms；
  - 新回合：新出现的 run 的节点标 `.is-new`，播 340 ms 淡入上移（`opacity 0 → 1`，`translateY(6px) → 0`），只播一次（标记规则见下）；
  - `.reasoning[open]` 内容淡入 200 ms；summary 箭头旋转 200 ms `--ease-out`；
  - `.reply-progress` / `.stream`：渐变扫光或呼吸 1.2–1.8 s，尊重 reduced-motion；非无限闪烁。
- **新回合入场的标记约定（实现定稿）**：
  - `src/full.rs` 的渲染器只加静态属性 `data-run="{run_id}"`：`.user-row`、`.assistant-row`、`.translation-turn`，以及已有 `data-turn` 的 `.search-turn` / `.explain-turn`（`data-turn` 保留）。不改类名、层级、文本；需要的 HTML 断言（`contains` / 精确串）同步更新。`render.rs` 不改；面板复用这些渲染函数，所以浮窗也自动带上标记。
  - `COMMON_SCRIPT`（`design.rs`）维护一个页面级 `seenRuns` Set。**流式更新 `setTranscript`、`setAnswer`，以及同一会话内的 `setConversation`（`id === currentConversation`，即 `followUpdate` 的 `resetSources === false`）开启入场**：`followUpdate` 替换 `content.innerHTML` 后，收集所有 `[data-run]`，对不在 `seenRuns` 的 run，给当前 DOM 中**所有**带该 run id 的节点加 `.is-new`（一个 Chat 回合同时有 user-row 与 assistant-row，视为同一回合，只播一轮），随后把这些 run 加入 `seenRuns`。同一 run 的下一次流式替换不再加 `.is-new`，所以不会重播；同 run 后来才出现的节点也不补播。这样完整窗口在已打开的会话里发送新消息（`full::render_session` 走 `show()` → `setConversation`，JS 里 `currentConversation` 正是该会话）也会入场；只靠 `setTranscript` / `setAnswer` 不行，因为新回合的第一次绘制发生在 `setConversation` 里。
  - `setConversation` 的**首次打开 / 切换会话**（`resetSources === true`，`id !== currentConversation` 或首次加载）与 `prependTranscript`（加载更早历史）**不播入场**：替换 / 插入后把所有 `[data-run]` 仅记入 `seenRuns`，不加 `.is-new`。这样打开历史、滚动加载旧消息、新建会话的首次整页渲染不会满屏闪动；已有会话内出现的新 run 才会入场。`currentConversation` 的取值方式不改（现状：`setConversation` 末尾 `currentConversation=id`）。
  - 旧数据的 `run_id` 为 `None` / 空字符串：`full.rs` 渲染 `data-run` 时若 run id 为空**省略该属性**；`COMMON_SCRIPT` 同时跳过空字符串 run id，不把 `""` 记入也不为它加 `.is-new`。空 key 永远不是一个回合。
  - **初始化种子**：`COMMON_SCRIPT` 初始化 `seenRuns` 时立即扫描页面上已有的 `[data-run]` 并全部记入（不播动画）。浮窗的 `panel_page` 会把之前的对话直接预渲染在 `#content` 里，不经过任何 `followUpdate`；没有这一步，浮窗第一次 `setAnswer` 传来的整段对话（`before` + 新回答 + `after`）会把所有历史回合当成新的、一起闪动。基线以后只由 `followUpdate` / `prependTranscript` 继续追加；任何服务端预渲染的旧节点都视为已见。
  - `.is-new` 的 CSS：`[data-run].is-new { animation: turn-in 340ms var(--ease-out) both; }`；`animationend` 后可移除类（下一次 `innerHTML` 替换也会自然清掉）。`prefers-reduced-motion: reduce` 下动画关闭、节点直接显示。
- 只动画 `transform` / `opacity` 和少量颜色；不连续动画 `backdrop-filter` / `box-shadow` 的几何值；不让大量卡片常驻 `will-change`。
- `@media (prefers-reduced-motion: reduce)`：`*, *::before, *::after { animation-duration: .01ms !important; animation-iteration-count: 1 !important; transition-duration: .01ms !important; scroll-behavior: auto !important; }`（颜色状态变化可保留瞬时切换）；关闭极光漂移、指针追光与入场位移。
- 滚动：不打开全局 smooth scroll；消息流滚动跟随由既有 JS 控制（不新加 `scroll-behavior`，避免与跟随逻辑打架）。

### 组件规格

**按钮族**

- `.btn`：高 34 px、圆角 `--radius-md`、padding 8×12、字号 12.5 / 600、gap 6、`cursor:pointer`、`user-select:none`、`transition: transform --dur-1, box-shadow --dur-2, background --dur-2, border-color --dur-2`；`focus-visible` 按上表；`disabled` 走统一禁用。
- `.btn.solid`：`linear-gradient(135deg, var(--brand), var(--brand-2))`、`--on-brand`、1 px 内高光 `inset 0 1px 0 rgba(255,255,255,.22)`、`--shadow-brand`；hover 亮 + 抬 1 px，active 压回。
- `.btn.soft`：`--brand-soft` 底 + `--brand-strong` 字；hover 底加深（`color-mix(in srgb, var(--brand) 12%, var(--brand-soft))`）。
- `.btn.line-btn`：`--field-bg` + `--field-border`；hover 边框 `color-mix(in srgb, var(--brand) 45%, var(--field-border))` + 微光；用于 thinking 等开关。
- `.btn.destructive`：文字 `--danger`；hover `--danger-soft`；`border` 用 `color-mix(danger 35%, transparent)`。
- `.icon-btn`：32×32 平方圆角 10，ghost：透明底，hover `--field-bg` + 边 `--field-border`，active scale .94；`aria-pressed=true` → `--brand-soft` + `--brand-strong`；不是按钮的 `.icon-btn` 保持简单。
- `.send` 是 `.btn.solid` 的特化：34×34、圆角 12、padding 0；hover 光晕更强；disabled 降到 45% 且无阴影；`.stop-run` 用 destructive 变体。
- `.thinking-btn`：胶囊（radius pill），`aria-pressed=true` 时 `--brand-soft` + `--brand-strong` + 一点 `--shadow-brand`；hover 边框到品牌 45%；文本「思考」始终可见。

**输入与表单**

- `.field input[type=text], input[type=password], textarea#draft`（在 `.composer` 内无边框）：高 36、圆角 10、`--field-bg`、1 px `--field-border`、padding 8×11、14 px、`caret-color: var(--brand)`、`::selection` 用 `--selection`；hover 边框 `--field-border-hover`；focus: 边框品牌 55% + `box-shadow: 0 0 0 3px color-mix(in srgb, var(--brand) 14%, transparent)`；disabled: 降透明、`--surface-sunken` 底。
- `.field small`：12 px `--ink-muted`；`.field-control` 按钮不改变行对齐；label 是 grid 两列（≥ 900 px）保持原布局，只调 padding / gap 与分隔线。
- `.composer`：`--glass-strong` + blur 24 + `--radius-xl`（18）+ 1 px `--glass-border` + 内高光 + `--shadow-2`；padding 10 10 8；focus-within 边框 `color-mix(brand 45%, glass-border)` + 3 px 品牌 12% ring + 更亮；textarea 无边框无背景，14 / 1.55，min-height 34；`.attachment-list` gap 6，`.attachment-chip` pill `--field-bg` + border + 小 x hover danger-soft；`.compose-meta` 11.5 `--ink-faint`。

**下拉（`select.css`）**

- `.select-wrap`：与输入同高、圆角 10、`--field-bg`、`--field-border`、右侧 chevron 12 px；hover / focus-within 同输入；`select` 透明、继承字色；`appearance: baseline`（base-select）可用时保留 `select::picker(select)` 的自定义弹层：`--glass-strong` + blur 24 + `--radius-lg` + `--shadow-3` + 内高光；`option`/`optgroup` 间距、选中项 `--brand-soft` + `--brand-strong`；`::picker-icon` 淡出。`select.css` 只引用 tokens，不再有裸色。
- `forced-colors` 下保留 `appearance: auto` 与系统色，不强行隐藏原生控件。

**复选 / 开关 / 进度**

- `.check-wrap input`：18×18、圆角 6、1 px `--field-border`、`--field-bg`；checked：品牌渐变底 + 白色 / on-brand 勾；hover 边框品牌 45%；focus-visible ring；`.ico` 16 px 深色勾固定对齐。
- `.switch-wrap`：轨道 38×22、`--field-border` 底；checked：`linear-gradient(135deg, var(--brand), var(--brand-2))`；滑块 16×16 `--surface`（dark 用 `--ink`），`box-shadow: 0 1px 2px rgba(0,0,0,.25)`，`transform` 220 ms `--ease-spring`；焦点环在 input 或 wrapper 上用 `:has(:focus-visible)`；disabled 同统一禁用。
- `progress`：`appearance:none`、高 8、圆角 pill、`--surface-sunken` 槽、`::-webkit-progress-bar` 透明、`::-webkit-progress-value` 品牌→数据渐变、过渡 340 ms；Firefox 伪元素一并写（即便用不到）。
- `.status` / `.notice`：`--warn-soft` + `--warn`、圆角 12、padding 10×12、13/1.6；错误改 `--danger-soft` / `--danger`；`.notice` 的 1 px 边用 `color-mix(warn 35%, transparent)`；不额外画左竖条。

**滚动条**

- `html` 去掉 `scrollbar-width` / `scrollbar-color`（Chromium 会压制 `::-webkit-scrollbar`）；全局 `*::-webkit-scrollbar { width: 10px; height: 10px }`，track 透明；thumb：`background: var(--scroll-thumb); border-radius: 999px; border: 3px solid transparent; background-clip: padding-box`（实际 4 px 宽、留白呼吸）；hover 到 `--scroll-thumb-hover`；`::-webkit-scrollbar-corner { background: transparent }`；对话 `.feed` / `.float-body` / `.preferences-scroll` 统一使用，不再单独特例。
- `html` 的 `scrollbar-gutter` 不设；不改变现有滚动容器。

**对话**

- `.user-row`：右对齐，max-width 86%；`.user-bubble` 用 `--radius-xl`，右下角 `--radius-xs`；背景 light: `linear-gradient(135deg, var(--brand-soft), color-mix(in srgb, var(--brand-soft) 55%, var(--surface)))`，dark: `linear-gradient(135deg, color-mix(in srgb, var(--brand) 22%, var(--surface)), color-mix(in srgb, var(--brand) 10%, var(--surface)))`；1 px `color-mix(brand 20%, glass-border)` + 内高光 + `--shadow-1`；padding 11×14；13.5 / 1.65；`white-space: pre-wrap` 保留。hover 边框到品牌 30%（不移动气泡，避免阅读跳动）。
- `.assistant-row`：grid `26px 1fr`、列 gap 10、段间距 12；`.mark` 26 px 圆角 9、品牌渐变、白字、轻微 `--shadow-brand`；`.response` 14 / 1.72、`overflow-wrap:anywhere`。
- `.reasoning`：内嵌静态玻璃卡、`--radius-md`，summary 12 / 500 `--ink-muted`，hover 到 `--ink`；箭头（`summary .ico`）`transition: transform --dur-3 --ease-out`，open 时 rotate(90deg)（图标原朝向按现状）；内容 12 / 1.65 `--ink-muted`，details 内容 200 ms 淡入。
- `.response-toolbar`：gap 4，`copy-reply` 为 ghost 小按钮（30×28、圆角 8、hover `--field-bg`），来源按钮 pill（`--brand-soft`/`--brand-strong`，hover 加深）+ copy 在右侧（保持现有布局，不重叠）。
- `.references`：`summary` 沿用 pill（`--brand-soft`、`--brand-strong`、10–11.5 px）；列表加静态玻璃卡 `--radius-md`、padding 8；条目：编号小圆点（`--data-soft` + `--data`）、标题 12.5 / 500 `--ink`、host 11.5 `--ink-faint`、外链 icon 14；hover 背景 `--accent-surface`；行间用 8 px gap 而非横线；长 host 省略。
- `.translation-turn`、`.search-turn`、`.explain-turn`：共用静态玻璃卡（`--radius-xl`、`--glass`、1 px `--glass-border`、内高光、`--shadow-1/2`、padding 14×16、卡间距 14）；`.turn-label` 11.5 / 600 letter-spacing .02em `--ink-faint`，search 用 `--data` 图标、explain 用 `--brand-strong`；`.turn-anchor` 12.5 `--ink-muted`、2–3 行 clamp、`white-space: pre-wrap`；卡片内 `.assistant-row` 上方 1 px 渐变分隔（`color-mix(var(--line) 70%, transparent)`），不要重复边框套边框；`.translation-direction` 胶囊 `--data-soft` / `--data`、11.5 / 600；`.translation-original` 不另加底，只用字体与间距；details 的 summary 用 ghost 小按钮；收起状态维持现有行为。
- `.reply-note`、`figure`（图片）：图片圆角 12 + `--shadow-2` + 1 px `--line`；`.inline-code` / `code` 用 `--accent-surface`、圆角 6、padding 1×5、12.5 等宽；`pre` 用 `--code-bg`、1 px `--line`、`--radius-lg`、padding 12×14、12.5/1.65、横向滚动条自定义；`hljs` 关键字 / 字符串 / 注释色要在新 `--code-bg` 上 ≥ 4.5（实现时用现有配色微调）；表格：`border-collapse: separate; border-spacing: 0`、`th` 11.5 大写?（中文不用强制 uppercase）、`--ink-muted`、行间 1 px `--line`、外框 `--radius-md` + 横向滚动；blockquote：`--brand-soft` 底 + 3 px 品牌边 + `--radius-md`；`hr` 用 `--line`；链接 `--brand-strong` + hover 下划线 + 焦点环。
- `.welcome`：居中、四周留白 ≥ 48 px、标题 `--ink`、副文 `--ink-muted`、版本 / 热键提示 12.5；不用大渐变字（可加 1 个小 mark 光晕）；入场动画 480 ms 一次。
- 空状态（无历史会话、筛选无结果等）：`.side-empty` 用 `--ink-faint` 12 / 1.6，居中，padding 20；不新增插图。

**设置页**

- `.settings-section`：静态玻璃卡，`--radius-xl`（18）、`--shadow-2`、margin-bottom 16、padding 0；h2 padding 16 18 12、14 / 650、不加底边线；`.field` padding 12 18，字段间分隔线用 `background: linear-gradient(90deg, transparent, var(--line), transparent)` 的 1 px 伪元素，最后一行不画；
- `.settings-nav`：chrome glass + blur 20、右侧 1 px `--line`、宽度 208；`.side-row` 同上（高 38、圆角 12、hover `--field-bg`、current `--brand-soft` + `--brand-strong` + 左侧 3 px 指示条）；`.settings-nav .back` 用 ghost 样式。
- `.preferences-scroll` padding 32 32 20；`.preferences-content` max-width 720（原 800 收紧为更聚焦）；`.settings-info` 12 / 1.65 `--ink-muted`、背景 `--surface-sunken` 50% 混合？保持为无底色文字块更干净：padding 10 18 14、左侧 2 px `--brand-soft`（或纯文本）；选「无框文字 + 顶部细线」以免重复卡片。
- `.settings-footer`：chrome glass、blur 20、高 54、上部 1 px 渐变 hairline；`.status` 12.5，成功 `--ok`、错误 `--danger`；保存按钮 solid。
- `.sync-actions` / `.update-actions`：gap 8、wrap；次要按钮 line-btn；`.update-progress` 8 px 自定义进度；`.sync-conflict` / `.conflict-choices`：`--warn-soft` / `--danger-soft` 底、`--radius-md`、padding 10×12，按钮同族。
- 表单里的 `.probe-row` / `check-wrap` / `switch-wrap` 用统一规则；`.field-control` 的小按钮（显示密钥等）是 ghost / line-btn。

**浮窗与浮条**

- `.panel-page`：`--glass-strong`、blur 28、1 px `--glass-border`、内高光、`--shadow-3`、外圆角 8（与窗口一致，不另加 `outline` / 装饰框）；`background-clip: padding-box`。
- `.titlebar`：高 46、padding 0 10 0 14、透明（panel 本身已是玻璃）；`.windowname` 13 / 600；`.window-kind-mark` 22 px 圆角 7、`--brand-soft` + `--brand-strong` 图标；`.controls` gap 2；按钮 `.icon-btn` 30×30；close hover `--danger-soft` + `--danger`（不是粉红大底）。
- `.languages`（仅 Translate）：padding 0 18 8、gap 8；`label` 11.5 `--ink-faint`；`.select-wrap` 高 32、圆角 10；整个区域不加底 / 不加线。
- `.float-body` padding 18 18 12；`#content` max-width 620 保持；transcript 的卡片间距 12。
- 面板内 `.composer`：圆角 16、margin 0 auto 10、width `min(calc(100% - 32px), 620px)`；padding 9 9 7；textarea 13.5 / 1.5；small 34 px 发送键。
- `.float-footer`：高 46、padding 0 14；`.pin-state` 11.5 `--ink-faint`；继续按钮 `.btn.soft` 30 px 高、12 号字；整体在 panel 玻璃之上不再叠加层（不另加背景）。
- `.panel-notice`：12 / 1.55、`--warn` 或 `--danger`（错误）、无大底板，padding 0 18 8。
- `.selection-bar`：`--glass-strong`、blur 20、圆角 8（窗口外缘；内部按钮圆角 8、高 30、padding 5×9、12 / 600）；gap 2；`mark` 22 px；hover 按钮 `--brand-soft` + `--brand-strong`，`.icon-btn.hide` hover `--danger-soft` + `--danger`；disabled 45%；无拖动条；focus-visible ring 2 px。
- `.search-turn` / `.explain-turn` 在窄面板里不横向溢出：`.turn-anchor` `overflow-wrap:anywhere`，`pre` 与 table 保留滚动。

**富内容**

- `.rich-block`：静态玻璃卡（`--glass`、1 px `--glass-border`、内高光、`--radius-lg` 或 `--radius-xl` 14–18、`--shadow-1`、padding 12–14）；`.rich-body` 的内部高度契约不变（图表 320 px、Mermaid 自适应）；`.rich-status` 11.5 `--ink-faint`；`.rich-fallback` 用 `pre` 风格（`--code-bg`、`--radius-md`、滚动）；ECharts 容器背景透明，使用新主题色（在 `rich.js` 读 CSS 变量或保持现有主题读取方式）；Mermaid 节点使用浅 / 深两套主题变量，亮色节点接近白；不要对富内容卡再加 blur。
- 引用 `cite` / `.citation`：小胶囊或 11 px 上标编号，颜色 `--brand-strong` + `--brand-soft`，hover 加深；与正文基线对齐。

**对话框**

- `.confirm-dialog`：`--glass-strong` + blur 28、`--radius-2xl`（22）、`--shadow-4`、1 px `--glass-border` + 内高光、padding 22–24；`h2` 17 / 650；`p` 13 / 1.65 `--ink-muted`；`.confirm-actions` gap 8、右对齐；取消 `.btn.line-btn`、确认 `.btn.destructive` 或 solid；`::backdrop` 用 `--scrim` + blur 4–6；`dialog[open]` 340 ms spring 入场，backdrop 150 ms。
- 更新对话框中的 `.update-progress`、`.update-version` 同上。

**其余细节**

- 文本选择的 `::selection` 用 `--selection`；`caret-color: var(--brand)`；链接颜色 `--brand-strong`、hover 下划线偏移 2 px；焦点全局规则；`cursor`：可点元素 pointer，不可用 not-allowed。
- `img`：`max-width:100%`、圆角 12、`--shadow-1`，不加拖拽边框。
- 所有 `transition` 明确写属性，不写 `all`；全局 `*, *::before, *::after { box-sizing: border-box }` 保持。
- `.notice`、`.reply-note` 等不要强行 uppercase、不要宽字距；中文标点保持原样。
- 不改变标题栏的 `-webkit-app-region` 命中区域；不改变滚动容器的 `id` 与滚动跟随逻辑；不在 `html/body` 上加 scroll 容器。

## 改动面

| 文件 | 改动 |
| --- | --- |
| `assets/ui.css` | **全量重写**（令牌、重置、基础元素、组件、壳层、对话、设置、小窗、浮条、富内容、动效、reduced-motion、forced-colors、fallback）。保留所有被 markup / JS 使用的 class 名 |
| `assets/select.css` | 同步新令牌与下拉状态；`::picker(select)` 玻璃化；去掉裸色；保留 `forced-colors` 与旧版 `.select-wrap` 结构 |
| `src/theme.rs` | 仅同步 `LIGHT` / `DARK` 调色板（定稿见下）并删除一个前提已过时的测试；不改解析与 GDI 转换逻辑 |
| `src/design.rs` | 仅在 `COMMON_SCRIPT` 加两个小钩子：指针追光（pointer 委托 + rAF）与新回合入场（`seenRuns` 在脚本初始化时先收录页面已有的 `[data-run]`；`setTranscript` / `setAnswer` 与同会话 `setConversation` 开启，首次打开 / 切换会话和 `prependTranscript` 只记录；空 run id 忽略）。不改页面结构 / 类名 / 既有脚本行为 |
| `src/full.rs` | 仅给回合级元素加 `data-run="{run_id}"` 静态属性（`.user-row`、`.assistant-row`、`.translation-turn`、`.search-turn`、`.explain-turn`；run id 为空 / `None` 时省略该属性），并更新受影响的 HTML 断言；不改渲染逻辑、类名、层级、文案 |
| `docs/技术设计.md` | 新增「界面与视觉系统」小节：令牌单源、玻璃层级、状态与动效、验证方式；其它章节不动（或只同步明显过时的 UI 描述） |
| `README.md`、`docs/ui-prototype/README.md` | 原型链接标注「旧版原型」并指向本设计（不重画旧画稿） |

**不改**：`src/render.rs`、`src/main.rs`、`src/chat.rs`、`src/vault.rs`、`src/intent.rs`、`src/live.rs` 等（除非实现中发现必须的 1–2 行视觉相关改动，需在实现报告中列出理由）；`src/full.rs` 只允许上述 `data-run` 属性级改动。不新增 Rust / JS 依赖；`rich.js` 的行为与内嵌预算规则不变。临时预览 HTML / 截图不入库。

### 原生调色板（`theme.rs`）定稿

原生层（GDI 画刷 / 标题栏 / 系统控件）不做透明：半透明令牌按「合成在 `--canvas` / `--surface` 上」的等效不透明色落到 `LIGHT` / `DARK`。原生令牌名保持不变（不改 `Token` 枚举、不改 `ui.rs`），只换值；`Accent` 家族从旧粉红改挂 `--data` 数据色（粉红不再作为语义角色，只留在极光与 danger 里）。

| `Palette` 字段 | Light | Dark |
| --- | --- | --- |
| `background` | `#F3F5FC` | `#090B17` |
| `surface` | `#FFFFFF` | `#131528` |
| `surface_raised` | `#FBFCFF` | `#1A1D35` |
| `foreground` | `#191828` | `#F0F1FB` |
| `foreground_muted` | `#5B5B77` | `#A7ABC9` |
| `border` | `#E4E6F3` | `#22253F` |
| `border_strong` | `#7F7E9B` | `#767BA3` |
| `primary` | `#5B3FE8` | `#8D78FF` |
| `primary_text` | `#4527C9` | `#CBC2FF` |
| `on_primary` | `#FFFFFF` | `#0B0D1B` |
| `accent` | `#0B6E88` | `#6CD8F0` |
| `accent_text` | `#0B6E88` | `#6CD8F0` |
| `on_accent` | `#FFFFFF` | `#0B0D1B` |
| `selection` | `#E1DCFB`（`--selection` 合成在白底上） | `#383369`（合成在 `surface` 上） |
| `focus_ring` | `#5B3FE8` | `#A998FF` |
| `destructive` | `#BD2B68` | `#FF92BD` |
| `on_destructive` | `#FFFFFF` | `#0B0D1B` |
| `code_background` | `#F6F7FD` | `#0E1022` |

- `border_strong` 需要 ≥ 3:1：选定的 `#7F7E9B` 对 white 3.92 / canvas 3.60，`#767BA3` 对 surface 4.40 / canvas 4.79；不要把它换成装饰性的 `--line` / `--field-border`。
- `text_pairs()` / `line_pairs()` 的组合与 `light_theme_meets_contrast_requirements`、`dark_theme_meets_contrast_requirements`、`primary_and_on_primary_are_symmetric`、`every_token_is_covered_by_a_contrast_pair` 全部保留并通过（已核：Accent+OnAccent = 5.83 / 11.69，AccentText on surface = 5.83 / 10.91，Destructive 5.66 / 8.66，OnDestructive 5.66 / 9.28，PrimaryText on background 8.08 / 11.85，FocusRing 6.32 / 5.80 与 7.40 / 8.04）。
- **删除**旧测试 `filled_accent_is_too_light_for_body_text_which_is_why_a_text_variant_exists`：它锁定的是旧粉红填充色的前提（< 4.5），与新的数据色 accent 矛盾；不要再为让它通过而保留旧粉色。同步更新 `theme.rs` 顶部与 `Palette` 上方关于 accent / accent_text 的注释（`accent_text` 现在与 `accent` 同值）。`Token` 名（`Accent` 等）和所有调用点不动。
- 其它既有测试的期望若与新值有关（如对色值的断言）一并更新；其它不相关的主题逻辑不动。

## 实现顺序（获批后写入计划）

1. 令牌层与 `theme.rs` 同步：`:root` 定义、明暗值、别名、阴影 / 模糊 / 圆角 / 间距 / 动效变量；基础 reset、背景光场、字体、滚动条、selection。
2. 基础控件：按钮、图标按钮、输入、下拉（含 `select.css`）、复选、开关、进度、通知、对话框。
3. 壳层：完整窗口（sidebar / topline / feed / composer / welcome）、设置页、浮窗（quick / result / translate / search）、浮条。
4. 对话与富内容：气泡、reasoning、turn 卡片、工具栏、references、代码 / 表格 / 引用、rich-block、图片。
5. 动效钩子：`COMMON_SCRIPT` 的指针追光、新回合标记、reduced-motion；`design.rs` 可选 `data-*`。
6. 文档：技术设计 UI 小节、README 原型标注；清理临时预览文件。
7. 验证与构建：见下节；通过后本地 commit，重建 release 并重启应用供目检。

## 验证与验收

- **回归**：`cargo test --locked` 基线 292 passed / 0 failed / 18 ignored（视觉改动不应改变此数字；若新增测试另说明）；`cargo check --locked --all-targets` 无新增警告；`git -c core.whitespace=cr-at-eol diff --check` 干净（仓库保持 CRLF）。
- **静态检查**：`ui.css` 的 `:root` 之外不应出现 `#` 十六进制硬编码色或裸 `rgb/rgba`（允许 `transparent`、`currentColor`、`inherit` 与 `color-mix()` 中的 var；`theme.rs` 的调色板除外）；不残留旧的 `search/translate` 12 px 覆写；`theme.rs` 的对比测试通过；新增颜色对的对比度脚本结果 ≥ 4.5（正文文字）且焦点环 ≥ 3:1。
- **真实渲染**：用 WebView2 / 临时预览页（不提交）截取并目检：完整窗口 light / dark（1440×900，含历史、对话、欢迎、设置）、设置页（两主题）、浮窗 quick / translate / search（468×600 与 320×320）、浮条。检查项：极光光场与玻璃层、1 px 高光、圆角（浮窗 8 px 与窗口对齐）、字级与行高、留白、hover / active / focus-visible / pressed / disabled 状态、滚动条滑块、开关 / 复选 / 进度 / 下拉 picker、对话框、代码 / 表格 / 引用 / references、移动端断点 580 / 860 不溢出。以截图（key light / key dark）与己方核对结果写入实现报告；不要声称自动化覆盖了截图未展示的状态。
- **交互**：指针追光在 hover 时淡入且不阻挡点击；键盘 Tab 可到所有控件并显示焦点环；reduced-motion 下无位移 / 无闪烁；禁用的发送按钮不响应；无控制台脚本错误（用临时 WebView 预览 / 现有测试夹具检查）。
- **文档**：技术设计新增的 UI 小节与实现一致；README 与旧原型说明已标注旧版。
- **构建**：`cargo build --release --locked` 成功 → 停止正在运行的 `selection-spike.exe` → 从新 release 启动 → 报告进程与路径供用户目检。

## 风险与对策

| 风险 | 对策 |
| --- | --- |
| 玻璃过于花哨，影响长文阅读 | 消息正文不加底板；玻璃只用于卡片 / 壳层；文字对比度照验收表；浅色卡片近白 |
| `backdrop-filter` 在流式更新时掉帧 | 卡片不挂 blur（静态玻璃）；只在常驻壳层 / 整窗 panel / composer / dialog 上使用；极光漂移可关闭回退静态 |
| WebView2 较旧版本不支持 `light-dark()` / `color-mix()` / `::picker(select)` | 目标环境为现有 WebView2（支持）；若实测不支持，用同样的令牌值分别写两套选择器（不使用构建工具），并在报告中记录；base-select 不被支持时保留普通 select 样式（仍有统一边框与焦点环） |
| 改动 `theme.rs` 造成原生控件与页面颜色冲突 | 同步 LIGHT/DARK 与对比测试；只改颜色字面量，不改解析逻辑；用真实窗口目检深色标题栏 / 背景 |
| CSS 重写破坏测试或行为 | 保留所有 class 名与 DOM 结构；先跑全量测试；对 `design.rs` 测试中依赖的文案 / 脚本字符串逐项确认 |
| 动效过多或过慢 | 统一时长令牌；只动 transform/opacity / 有限颜色；遵守 reduced-motion；不做常驻 will-change |
| 旧原型 `docs/ui-prototype` 与新样式不一致 | 明确标注为旧版并指向新设计；不重画原型（非目标） |

## 未做与待确认

- 本设计只覆盖视觉 / 交互反馈，不包含新功能、工具与权限（批次 5）。
- 原生窗口透明 / Mica、窗口外阴影、重画旧 HTML 原型不在本轮；如需要另开设计。
- 令牌具体色值会在实现中按对比度脚本与真实渲染微调（只能在上述方向内小幅收敛，不改变视觉方向）；任何偏离本设计的大改动先回来确认。
- 等待用户确认本设计 → builder check → writing-plans 写实施计划 → 开始实现。
