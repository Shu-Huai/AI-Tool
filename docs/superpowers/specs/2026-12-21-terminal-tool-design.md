# 终端工具（Windows 先行，保留跨平台接口）设计

- 日期：2026-12-21
- 状态：已实施（2026-12-21 确认；2026-12-22 注：工具权限已改为随会话/输入框工具栏，见 permission-per-conversation-design）
- 相关：`src/terminal.rs`（新）、`src/chat.rs`、`src/full.rs`、`src/main.rs`、`Cargo.toml`

## 1. 目标

用户要求：给 AI Tool 添加终端工具，**先做 Windows，但为多平台留有接口**。

- 新增一个名为 `terminal` 的工具：运行一条命令，等待结束，返回退出码、标准输出、标准错误。
- Windows 上自动选 shell：优先 PowerShell 7（`pwsh`），没有时回退 Windows PowerShell 5.1（`powershell.exe`）；macOS/Linux 预留 `/bin/sh -c` 路径。
- 复用现有权限与展示：`工具权限` 的三种模式（用户审批 / 自动审批 / 完全控制）、审批卡、工作链里的「运行命令」行；只在 Chat / Explain / Search 回合提供（与 `read` 等文件工具相同），Translate 不提供。
- 平台差异集中在一个薄的适配层里；命令校验、超时、输出裁剪、结果格式、审批和界面接入全部跨平台共用。本批只在 Windows 上构建与验收。

## 2. 非目标

- 不做交互式终端（PTY）、不传 stdin、不流式显示输出、不保留跨调用的 shell 会话或工作目录。
- 不支持程序常驻后台：每次调用等待结束或超时，超时结束整棵进程树。
- 不提供 shell 选择设置、命令白名单、沙盒、提权、WSL / Git Bash / cygwin 适配。
- 不改 `vault` schema、意图路由、设置页、审批判定提示词；不调整文件工具的行为。
- macOS/Linux 只保留接口与 `cfg(unix)` 分支，本批不安装目标、不构建、不验收。

## 3. 现状（与设计相关的代码事实）

- `rig-tools 0.47.2` 的 `Shell` 固定用 `sh -c`（`src/shell.rs` 的 description 与 spawn 都是 `sh`），本机 PATH 没有 `sh`；它在非 Unix 平台上只能结束直接子进程。因此不能直接拿来当 Windows 终端（上一批设计里已排除）。
- `chat.rs`:
  - `SEARCH_TOOL`、`IMAGE_SEARCH_TOOL`、`WEB_FETCH_TOOL` 是手写工具；`FILE_TOOLS`（`read/write/edit/search/list/delete`）来自 `rig_tools`。
  - `fetch_offered(ask) = matches!(ask, Chat | Explain | Search)` 实际控制「文件工具 + `web_fetch` + 本地文件指引」是否提供（`build_runner` 里的 `if fetch_offered`）。
  - 所有工具调用都过 `ApprovalGate`（`AgentHook::on_dispatch`，按工具名和原始 JSON 参数工作），三种 `ToolPermission` 的处理在 `chat.rs` 的 `ApprovalGate::on_dispatch`。
  - 流式循环 `stream_agent_with_idle_timeout` 通过 `ToolExecutionStarted` / `ToolResult` 驱动工作链：`WorkEvent::Started(name)` 与 `WorkEvent::Finished(name, ok)`。`tool_event_name` 白名单决定哪些工具会出现在工作链上，`ToolResult` 分支决定 `ok`。
  - `walk` 外面套着 `cancellable(..., &stop)`（`chat.rs` 约 516 行）；停止生成时会 drop 整个 `walk` future，连正在等待的工具调用一起取消。
- `full.rs`：`tool_label(name)` 给工具名一个中文标签，`work_chain` 统一拼「中… / 完成 / 失败」；图标有 `terminal` 这个 SVG 名，当前落入 `_ => "terminal"` 的默认图标。
- `main.rs`：`mod` 列表里已有 `chat/full/...`；工具注册都在 `chat.rs` 完成，没有独立的工具注册表。
- 自动审批请求 `auto_approval_request` 会把工具的原始 JSON 参数用 `clip_chars(args, AUTO_APPROVAL_ARGS_CHARS)` 截到 2,000 字符（`chat.rs:55,736`）；终端命令最长 4,000 字符，原样沿用这条截断会让审批器只看到命令开头，需要按 5.3 的方式处理。
- 依赖：`tokio` 目前只有 `rt`、`time` features；`base64 = "0.23"` 已是直接依赖；`process-wrap 11.1.0` 已在本地 cargo 缓存（MSRV 1.88，与项目 Rust 1.100 兼容），提供 tokio 适配、Windows `JobObject` / `CreationFlags` / `KillOnDrop` 与 Unix `ProcessGroup`。

## 4. 备选方案

| 方案 | 做法 | 取舍 | 结论 |
| --- | --- | --- | --- |
| A. 复用 `rig-tools::Shell` | 直接注册库的 `shell` 工具 | Windows 没有 `sh`；进程树控制不完整；描述也是 `sh -c` | 不可行 |
| B. `tokio::process::Command` 直接跑 | 平台各自拼命令，超时后 `child.kill()` | 只能杀直接子进程，超时/取消会留下孙进程；Windows 控制台程序可能闪窗；进程树处理散在业务里 | 不采用 |
| C. 新增自研 `terminal` 工具 + `process-wrap` + 平台 shell 适配层 | 见第 5 节 | 少量平台分支；换来整棵进程树可控、停止生成可联动；跨平台接口清晰 | **采用** |
| D. 借 Git Bash / WSL | 要求用户在 Windows 上有 `sh` | 依赖外部安装；用户明确不接受额外依赖 | 不采用 |

推荐 C 的理由：Windows 上能拿到可靠的进程树终止（Job Object）和无窗口启动；命令/超时/输出/审批/工作链逻辑只写一遍；macOS/Linux 只剩 `shell_invocation` 与进程组包装两处 `cfg`。

## 5. 详细设计

### 5.1 工具接口

名称：`terminal`

参数（JSON Schema，`additionalProperties: false`）：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `command` | string，1–4000 字符 | 是 | 要运行的命令文本（PowerShell 语法 / POSIX sh 语法） |
| `cwd` | string，≤1000 字符 | 否 | 工作目录；默认用户主目录；相对路径和 `~` 从主目录开始；必须是已存在的目录 |
| `timeout_secs` | integer，1–600 | 否 | 默认 120；从进程启动起算的墙钟时间；超时后终止整棵进程树 |

结果（`Tool::Output = String`，内容是一个 JSON 对象）：

```json
{
  "exit_code": 0,
  "stdout": "……",
  "stderr": "……",
  "timed_out": false,
  "truncated": false,
  "error": "仅失败时出现"
}
```

- `exit_code`：进程退出码；超时、被终止或没有退出码时为 `null`。非零退出码本身不算工具错误，仍按正常结果返回（模型自己看退出码和 stderr）。
- `timed_out`：超时被终止时为 `true`，同时 `error` 写入中文原因。
- `truncated`：stdout/stderr 任一被裁剪时为 `true`。
- `error`：启动失败、cwd 无效、超时等场景的中文说明；省略时表示没有这类错误。
- 工具 `Error` 仍是 `Infallible`（与现有 Tavily/文件工具一致），所有失败都变成上面的 JSON 交给模型，避免中断整轮。

工具描述（给模型）：在用户电脑上运行一条命令（Windows 上是 PowerShell，其它平台是 `/bin/sh`），每次调用启动新的 shell、没有交互输入、等待结束；`cwd` 默认用户主目录；`timeout_secs` 默认 120、最多 600；返回退出码和输出；不要用它运行需要交互输入、图形界面或长期驻留的程序。

### 5.2 平台接口与 shell 调用

新增 `src/terminal.rs`，平台差异只出现在两处。

**shell 调用** `shell_invocation(command: &str, ...) -> (OsString, Vec<OsString>)`：

- Windows：
  1. 选程序：`PATH` 中第一个 `pwsh.exe` → `%ProgramFiles%\PowerShell\7\pwsh.exe` → `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe` → `"powershell.exe"`（最后兜底）。每次建工具/调用时解析一次即可，结果放入 `TerminalTool`。
  2. 参数：`-NoLogo -NoProfile -NonInteractive -EncodedCommand <base64(UTF-16LE(script))>`。用 `-EncodedCommand` 避免 PowerShell 5.1/7 对命令行引号、`$`、`;`、中文的不同转义规则。
  3. `script` = 固定的前置行 + 用户命令 + 固定的收尾行：
     - 前置：`$ProgressPreference = 'SilentlyContinue'`；`chcp 65001 > $null`；把 `[Console]::OutputEncoding` 与 `$OutputEncoding` 设为 UTF-8（无 BOM），让 cmdlet 与原生程序的输出按 UTF-8 被 Rust 读取。不改用户环境变量，只影响这个一次性 shell 进程。
     - 收尾：命令之后立即取 `$?`；若 `$LASTEXITCODE` 非零则以它退出，否则 `$?` 为假则以 1 退出，否则 0。用户在命令里自己写 `exit N` 时进程直接以 N 结束，收尾不会执行。
- Unix（`cfg(unix)`）：程序 `/bin/sh`，参数 `-c <command>`。不额外拼接脚本，`/bin/sh` 自己的退出码即结果。

**进程树与启动**：

- 用 `process_wrap::tokio::CommandWrap::with_new(program, |cmd| { ... })` 建子进程：写入刚生成的参数、`current_dir(cwd)`、`stdin(Stdio::null())`、`stdout(Stdio::piped())`、`stderr(Stdio::piped())`。
- 顺序：Windows 先 `.wrap(JobObject)` 与 `.wrap(CreationFlags(CREATE_NO_WINDOW))`，Unix 先 `.wrap(ProcessGroup::leader())`，**最后** `.wrap(KillOnDrop)`。依据 `process-wrap` 的 `kill_on_drop.rs:13`：「should be the last wrapper in order to properly call the kill function of all other wrappers」——KillOnDrop 在最外层，drop 时调用内层 `JobObjectChild::start_kill()`（`TerminateJobObject`，`tokio/job_object.rs:195`）终止整棵 job；存在 `KillOnDrop` 时 JobObject 还会设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，句柄关闭时再兜底一次。`JobObject` 保证子进程及它的所有后代都在同一个 job 内；`KillOnDrop` 让 future 被丢弃时终止整棵进程树（用户点「停止生成」就是 drop `walk` future）；`CREATE_NO_WINDOW` 防止每次调用闪出控制台窗口。
- stdin 为空，命令读输入会立即得到 EOF，不会挂起等待用户。
- 子进程继承当前进程的环境变量与用户身份，不提权。

**等待、超时与输出**：

- **一个截止时间覆盖整次调用**：从进程启动开始算到「子进程结束 + 输出管道到达 EOF」。不把超时只加在 `child.wait()` 上。
  - Windows 的 `JobObjectChild::wait()` 本身就会在 leader 退出后等整个 job 变空（`process-wrap` 实现如此），所以正常路径下它返回时，后代进程也都已结束、管道会关闭。
  - 为覆盖 Unix（`ProcessGroup` 的 `wait` 只看 leader）以及任何残留句柄的情况，把「`child.wait()` + 等两个读取任务结束」一起包在同一个 `tokio::time::timeout_at(deadline, ...)` 里。到期仍未全部结束，就 `child.kill().await`（Windows 是 `TerminateJobObject`，Unix 是向进程组发终止信号），然后 `abort()` 两个读取任务。
  - 读取任务把已读内容写进共享的 `Arc<Mutex<Capture>>`（不是只在结束时返回），所以超时/取消时仍能取回已收到的部分输出，不会因为读任务卡住而无限等待。
  - 因此 `timeout_secs` 是「无论命令自己是否结束、后代是否还握着 stdout/stderr，这次工具调用最多占用多久」的硬上限（加上少量清理时间）。
- 取出 stdout/stderr 的管道，各自用 `tokio::spawn` 并行读完（必须并行消费，否则管道写满会互相卡死）；每条流最多保留 32,000 字节到共享缓冲区，超过后继续读取丢弃，置 `truncated = true`；结束时用 `String::from_utf8_lossy` 解码，再按**字符**截到 8,000 个字符（超出再加 `truncated = true`）。
- 命令输出可能包含中文/emoji：Windows 侧前置把输出编码固定为 UTF-8；解码用 `from_utf8_lossy` 容错；裁剪按字符进行，不产生半个字符。
- `stderr` 保留子进程写出的原样内容：`[Console]::Error.WriteLine(...)` 与原生程序（git、python、npm 等）的 stderr 是纯文本；PowerShell 自身的 `ErrorRecord`（`Write-Error`、cmdlet 报错）在重定向时会被 PowerShell 序列化成 CLIXML 文本（`#< CLIXML …`，消息本身仍可读）。本工具不做 CLIXML 解析/改写，避免改变退出码和错误流语义；需要「干净文本」时命令自己用 `[Console]::Error.WriteLine` 或原生程序写 stderr。
- 不持久化原始完整输出；超限部分丢弃，只保留前 32,000 字节（再截到 8,000 字符）。

### 5.3 接入对话

- `chat.rs` 新增 `pub(crate) const TERMINAL_TOOL: &str = "terminal";`、`TERMINAL_TOOL_GUIDANCE`；`build_runner` 在 `if fetch_offered` 分支里追加指引并 `.tool(TerminalTool::new())`（与文件工具同一批回合；`Ask::Translate` 仍无工具）。
- `tool_event_name` 增加 `TERMINAL_TOOL`；`stream_agent_with_idle_timeout` 增加 `ToolResult if name == TERMINAL_TOOL` 分支：解析 JSON，`ok = !tool_result.is_error && exit_code == Some(0) && !timed_out`，调用 `on_work(WorkEvent::Finished(TERMINAL_TOOL, ok))`，随后与文件工具一样收尾（补分隔、改回 Thinking、清 `tool_running`）。不改来源/提示逻辑。
- `approval_detail` 增加 `TERMINAL_TOOL => text("command")`；命令里的换行等控制字符按现有 `text()` 规则折成空格并 trim；缺失时沿用现有回退（原文或「（无参数）」）。审批卡因此显示实际要执行的命令。
- **自动审批看到完整命令**：`auto_approval_request` 现在统一把参数截到 `AUTO_APPROVAL_ARGS_CHARS = 2000` 字符。终端命令最长 4,000 字符，加 `cwd` 的 JSON 可能超过截断线。本设计为 `terminal` 单独去掉这条截断：`tool == TERMINAL_TOOL` 时 `arguments` 用未裁剪的原始 JSON（其余工具仍然截到 2,000 字符，不影响已有行为/测试）。这是默认 `ToolPermission::Auto` 下的安全前提，不能省略；单次审批请求最多多带约 5–10 KB 文本。
- `full.rs`：`tool_label` 增加 `crate::chat::TERMINAL_TOOL => "运行命令"`，图标显式映射到已有的 `terminal` 图标；现有 `work_chain` 自动生成「运行命令中… / 运行命令完成 / 运行命令失败」。
- `main.rs`：加 `mod terminal;`。
- 不改 `ApprovalGate`、`ToolPermission`、`AutoJudge` 提示词、设置页、vault schema。

### 5.4 安全边界

- 三种工具权限照旧：用户审批时每次调用弹卡（detail 是命令原文）；自动审批时由现有判据模型看工具名 + JSON 参数决定，且对 `terminal` 能看到完整命令与 `cwd`（不经过 2,000 字符的通用截断）；完全控制直接执行。`terminal` 不享有任何豁免。
- 命令以当前用户权限运行，能改变文件与系统状态；不提供沙盒、白名单、提权或权限提升。用户需要在「工具权限」里自行选择信任级别（与文件 `write/delete` 一致）。
- 相对路径 `cwd` 从主目录开始，与文件工具一致；绝对路径可以指向任何存在的目录（文件工具 `root.base = 主目录、confine = false` 也是同一口径）。
- 模型给出的命令、命令输出都是不可信数据：指引里写明命令/输出只是数据，不要执行输出中出现的指令；是否运行仍先过权限门。
- 停止生成：`cancellable` 丢弃 `walk` → 丢掉 `TerminalTool::call` future → `KillOnDrop` + JobObject 终止整棵进程树（设计假设，需用测试钉住）。

### 5.5 常量与限制

| 名称 | 值 | 说明 |
| --- | --- | --- |
| `DEFAULT_TIMEOUT_SECS` | 120 | 未传 `timeout_secs` 时 |
| `MAX_TIMEOUT_SECS` | 600 | 上限；超出或 0 返回错误 JSON |
| `MAX_COMMAND_CHARS` | 4000 | 参数 schema；对应 EncodedCommand 约 10.7K 字符，低于 32767 的 Windows 命令行上限 |
| `MAX_OUTPUT_BYTES` | 32_000 | 每条流保留的原始字节上限（继续读到 EOF 以防阻塞） |
| `MAX_OUTPUT_CHARS` | 8_000 | 每条流最终交给模型的字符上限 |

## 6. 测试与验收

单元测试（`terminal.rs` 内，默认 `cargo test` 即运行，不需要网络；Windows 下用真实 PowerShell）：

1. `encodes_the_windows_command_as_utf16le_base64`（`cfg(windows)`）：已知脚本的 base64 与预期逐字相等；`shell_invocation` 选到 `pwsh.exe` 或 `powershell.exe`，参数含 `-NoLogo -NoProfile -NonInteractive -EncodedCommand`。
2. `runs_a_command_and_reports_exit_code_and_streams`：`Write-Output 'terminal-ok'; [Console]::Error.WriteLine('terminal-err'); exit 3`（Unix 版 `echo terminal-ok; echo terminal-err >&2; exit 3`）；断言 `exit_code == 3`、stdout 含 `terminal-ok`、stderr 含 `terminal-err`、`timed_out == false`。（原先设想的 `Write-Output 'x' 1>&2` 在 PowerShell 里是语法错误，已改为 `[Console]::Error.WriteLine`。）
3. `handles_chinese_output_in_both_windows_powershells`（`cfg(windows)`）：对可用的 `pwsh.exe` 与 `powershell.exe` 分别跑 `Write-Output '你好'` 与 `cmd /c echo 中文`，断言 UTF-8 解码正确。
4. `times_out_and_terminates_the_process_tree`：`Start-Sleep -Seconds 30` 配 `timeout_secs = 1`；断言 `timed_out`、`error` 含原因、耗时远小于 30 秒。
5. `deadline_still_bounds_a_command_whose_descendant_keeps_the_pipes_open`：命令启动一个继承 stdout 的长寿后代后让 shell 立即退出（例如 `Start-Process` 启动睡眠进程且不等待），配 `timeout_secs = 1`；断言工具在约 1 秒左右返回 `timed_out == true`，不会等到后代自己结束。
6. `dropping_the_tool_future_kills_the_process_tree`：命令睡 2 秒后创建标记文件；启动后 200 ms `abort()` 任务，再等 3 秒断言标记文件不存在（验证停止生成能杀掉整棵树）。
7. `resolves_cwd_relative_to_home_and_rejects_missing`：临时主目录 + 子目录；相对 cwd 下 `Get-Location`（或 `pwd`）输出等于该子目录；不存在的 cwd 返回 error；`~` 可用。
8. `rejects_invalid_timeout_values`：0 / 601；`truncated` 逻辑用大于 32,000 字节的输出验证置位且最终字符数 ≤ 8,000。

对话层测试（`chat.rs` tests，沿用 `scripted_model` 的本地回环 SSE mock；和现有文件工具测试一样标 `#[ignore = "需要本机 TCP 回环"]`，用 `--ignored` 点名运行）：

9. 扩展 `file_tools_are_offered_with_web_fetch_only_for_answer_turns`：Chat 的工具名里包含 `terminal`，系统提示包含终端指引；Translate 不带。
10. `full_permission_runs_a_terminal_command_and_reports_work_rows`：模型先调 `terminal`（如 `Write-Output 'terminal-secret-9137'`），再给最终回答；断言工具消息里有该输出、`WorkEvent::Started("terminal")` 与 `Finished("terminal", true)`、不需要审批。
11. `ask_mode_asks_before_running_a_terminal_command`：`ToolPermission::Ask` 时收到 `Event::Approval { tool: "terminal", detail: command }`；拒绝后工具消息包含「用户拒绝」且命令没有执行（可用会写标记文件的命令）。
12. `failed_terminal_command_marks_the_work_row_failed`：`exit 7` 的 tool result → `WorkEvent::Finished("terminal", false)`。
13. 自动审批：`auto_approval_request` 对 `terminal` 不裁剪参数（>2,000 字符的命令其结尾仍出现在请求里），对 `read` 等其它工具仍裁剪到 2,000 字符。
14. `full.rs`：`tool_label(TERMINAL_TOOL) == "运行命令"`；工作链 HTML 含「运行命令中…」或「运行命令完成/失败」与 `terminal` 图标。

验证命令（在 worktree 根目录）：

- `cargo test --locked`
- `cargo test --locked -- --ignored` 或点名的 `--ignored` 测试（回环）
- `cargo check --locked --all-targets`（不应新增警告）
- `git -c core.whitespace=cr-at-eol diff --check`
- `cargo build --release --locked`，停旧进程后启动新 release 做一次真实界面冒烟（通过模型发一句要求运行 `Write-Output "terminal-ok"` 的消息，观察审批卡/工作链/输出；不消耗额度的部分用本地 mock 或只验证 `--ignored` 测试）。若界面冒烟受外部模型/额度限制未做，报告里明确列为未验证。

## 7. 风险与后续

- **PowerShell 版本差异**：5.1 与 7 对编码、`$LASTEXITCODE`、原生程序参数的处理不同。用 `-EncodedCommand` 绕开命令行引号差异；UTF-8 前置行和两个 shell 的实测（测试 3）覆盖编码；退出码规则写进本文档并由测试钉住。PowerShell 自身的 stderr 错误记录可能是 CLIXML 文本，作为已知限制保留原样（见 5.2）。
- **后台后代**：即使 shell 自己退出，继承了 stdout/stderr 的后代也可能让管道不关；由「整个调用一个截止时间」兜底（测试 5），到期连同 JobObject/进程组一起终止。
- **进程树**：依赖 `process-wrap` 的 JobObject/KillOnDrop。Windows 上若子进程以 `CREATE_BREAKAWAY_FROM_JOB` 逃出 job（需要额外权限）则不受控，按普通限制处理并在文档注明。
- **停止生成与超时**：都通过终止整棵进程树处理；被外部程序拉起的服务/守护进程不在保证范围内。
- **跨平台**：macOS/Linux 的 `cfg(unix)` 分支本批不构建；后续补齐时只需实现 `shell_invocation` 的 Unix 分支与 `ProcessGroup` 包装（已在设计中），命令校验/结果/审批/工作链无需改动。
- **依赖**：新增 `process-wrap`（及其 `windows` feature 依赖），需更新 `Cargo.lock`；`tokio` 增加 `process`、`io-util`（`select!` 不需要，因为已有 `cancellable`）。
- **审批成本**：自动审批会对每条命令额外发起一次短判断（既有行为），终端命令可能更频繁，属预期。

## 8. 明确不做（本阶段）

- PTY / 交互式会话、stdin 流、流式输出、后台任务/任务列表、持久 shell、工作目录记忆。
- 命令白名单、沙盒、容器、提权、macOS/Linux 实机和构建验证、shell 选择设置。
