# 跨对话长期记忆 · 语义检索扩展设计

日期：2026-12-29
状态：设计待评审（尚未实施）
基线：《跨对话长期记忆设计》（`docs/superpowers/specs/2026-12-28-cross-chat-memory-design.md`，下称「基线」）

本文只扩展「检索」这一层：在基线已实现的本地 JSON 记忆库上，加**本机离线嵌入 + 本地向量索引 + 与关键词打分的融合排序**。记忆文件、工具、审批、设置页、WebDAV 同步的既有规则全部沿用；与基线冲突处集中在 §2 列出。

证据：仓外 spike `D:/ai-tool-mem-spike`（`REPORT.md` 与 `run_bge.log` 等日志）。spike 只用于选型与估量级，不是本项目的运行时依赖；其小样本数据不能当作阈值普适性的证明。

---

## 1. 已确认的决定

| 项 | 取值 | 依据 |
|---|---|---|
| 嵌入模型 | **bge-small-zh-v1.5，int8 ONNX，512 维**（`Xenova/bge-small-zh-v1.5` 的 `onnx/model_int8.onnx` + tokenizer/config 四个 JSON） | 用户 2026-12-29 确认「安装包内置模型」「先实测两者再选」后选定。spike 实测（28 条记忆 / 15 条查询，i7-8700K，CPU only，intra_threads=2）：hit@1 0.800、hit@3 0.867、MRR 0.856；e5-small 0.733 / 0.867 / 0.822；Model2Vec 0.667 / 0.867 / 0.787；现有字面基线 0.467 / 0.667 / 0.556。bge 加载 0.34 s、每条记忆嵌入 3.85 ms、查询嵌入 1.7 ms、进程峰值 98 MB、模型目录 24 MB；e5 129 MB / 峰值 696 MB；Model2Vec 507 MB / 峰值 1.5 GB。英文问句检索中文记忆（「Where are my notes stored?」→ 笔记库那条）bge 排第 1。 |
| 向量索引 | **LanceDB 0.42.1**，嵌入式本地目录，默认特性（`default = []`，不启用任何远端对象存储特性） | 用户确认「接受 LanceDB 的依赖重量」。spike 实测 28 行 512 维建表+插入 10–14 ms、查询约 2 ms、增量 add/delete 8–9 ms。 |
| 嵌入运行时 | **fastembed 8.1.2**（`default-features = false`，`features = ["ort-load-dynamic", "onig"]`）+ **ort =2.0.0-rc.15**（`default-features = false`，`features = ["load-dynamic"]`）+ **onnxruntime.dll 1.31.0** 动态加载 | spike 用 fastembed 默认特性（`download-binaries`）在本机 MSVC 链接失败（`LNK2005`/`LNK2001` 静态与动态 CRT 混用）；改 `ort-load-dynamic` + 运行时 DLL 后实测可用。`onig` 提供 tokenizer 的 regex 后端。 |
| 分发 | 模型与 DLL **随自研 NSIS 安装包安装到 `$INSTDIR\resources\memory-runtime\`**；不进 exe、不进 git；打包前由 `installer/Fetch-MemoryRuntime.ps1` 下载并按 SHA-256 校验到 gitignore 的 `resources/` 目录 | 用户选「安装包内置（离线可用、包大）」。仓库现有分发是自研 NSIS 单 exe（`bundle.active=false`），不适合塞进 Tauri resources；嵌入 exe 会让每次 `cargo build`/`cargo test` 都依赖大文件。 |
| 检索策略 | `memory_search` 与每轮自动召回均为 **字面排名（沿用基线打分）+ 语义排名（LanceDB 余弦）经 RRF 融合**；语义不可用时逐字节回退基线字面结果 | spike：字面与向量互补（Q04 字面把错误条目排第 1、bge 正确排第 1；Q07/Q08/Q09/Q02 字面完全漏掉而 bge 命中）。二选一都不如融合。 |
| 启用方式 | 始终启用，无新设置开关；失败自动回退字面，设置「记忆」页显示一行语义状态（§7） | 用户要求强制用本地小模型做语义检索；不新增开关以减少状态组合。 |

**非目标**（本版不做）：自动合并/去重/改写记忆正文；LLM 查询改写或重排（reranker）；ANN 索引（IVF/HNSW）；向量或索引经 WebDAV 同步；给记忆页加编辑表单；模型档位可选；非 Windows 分发。

---

## 2. 与基线的关系

| 基线条款 | 处理 |
|---|---|
| §1「条目就是 Vault 下的 JSON 文件，不引入 SQLite，不引入向量库或嵌入服务，不加新依赖」 | **被本文取代**：仍不引入 SQLite、不引入外部嵌入服务/API；新增 LanceDB 本地索引、fastembed/ort 及 onnxruntime.dll 随包分发。条目仍是 `<vault>/memory/<id>.json` 且仍是唯一事实源。 |
| §4.1–§4.3（分词、打分、每轮自动召回上限与格式） | **被 §5 增补**：`memory_search` 与自动召回的排序改为混合排序；分词、字面打分公式、同分规则保留为「字面通道」，上限（8 条 / 2400 字符 / 单条 600）、`recall_block` 格式、空查询规则不变。 |
| §4.4 `MEMORY_GUIDANCE`、§5.2 `memory_search` 工具描述 | **文案更新**（§6）：工具名、参数 schema、返回 JSON 形状、审批与工作链行为不变。 |
| §6.1 记忆页 | **增补**一行语义状态 `#memory-semantic`（§7）；页面其余结构/消息协议/确认对话框不变。 |
| §9 测试与验收 | **增补** §10；基线 §9 全部继续有效。 |
| §10 第一条限制「纯字面关键词检索，无语义/同义词」 | **被 §11 取代**；§10 其余限制（无 GC、索引丢失不能枚举远端孤儿、无 CAS、device.json 唯一前提、清空范围、同时改各留副本、明文上云、仅 Chat 持久会话召回）继续有效。 |

索引不是记忆事实源：任何时刻删除 `<vault>/memory-index/` 不会丢失记忆；索引中的文件不参与同步，也不改变任何 `<vault>/memory/*.json`、`clear.pending` 或远端文件的字节。

---

## 3. 组件与线程模型

新顶层模块 `src/memory_semantic.rs`（`src/main.rs` 加 `mod memory_semantic;`）。对外 API（§5 详述）：

```rust
pub fn search(store: &crate::memory::Store, query: &str, limit: usize) -> Result<Vec<crate::memory::Memory>, crate::memory::MemoryError>;
pub fn recall(store: &crate::memory::Store, query: &str) -> Result<Vec<crate::memory::Memory>, crate::memory::MemoryError>;
pub fn status_text() -> String;
```

内部由三部分组成：纯函数（融合排序与候选对账、嵌入输入、哈希、状态文案、资源定位、编排 `search_with`/`recall_with`）——全部可单测且不触模型；`run_job`（唯一的索引作业实现：LanceDB 建表/对账/自愈/查询，嵌入器经 `Embedder` 注入，默认测试可用 FakeEmbedder 免模型覆盖）；`worker`（专用线程 + 通道 + 惰性资源 + `STATUS`/`DISABLED_REASON` 全局状态）；`store` 接入（读 `Store::list()`、调 `worker::candidates`、用重读的列表校验哈希后融合）。

### 3.1 为什么是专用 OS 线程

- LanceDB 只有 async API，需要 tokio 运行时；`recall_for_turn` 在 `walk` 的 async 上下文里被同步调用，`memory_search` 工具在 rig 的 async 调用里执行。在这些上下文里 `block_on` 会 panic，在 UI 线程阻塞则卡界面。
- 所以：**一个按需启动的专用 OS 线程 `memory-semantic`** 独占 tokio 运行时（`Builder::new_multi_thread().worker_threads(1).enable_all().build()`，与 spike 的 `#[tokio::main]` 默认多线程语义一致）、LanceDB `Connection`/表句柄与 `fastembed::TextEmbedding`。调用方（chat worker 线程）通过 `std::sync::mpsc` 发送作业并阻塞等待回复；回复到达即返回。不创建嵌套运行时，不触碰 UI 线程。
- 作业：`Job { store: crate::memory::Store, query: String, reply: Sender<Result<Vec<Candidate>, String>> }`。`worker::candidates(store, query) -> Result<Vec<Candidate>, String>` 对调用方是普通阻塞函数；返回的 `Vec<Candidate>`（§4.5）已按相似度降序、id 升序且已过滤阈值与上限（阈值见 §5.3）。
- 全局句柄 `static WORKER: Mutex<Option<Sender<Job>>>`（毒化用 `into_inner` 恢复）。`candidates`：若有永久禁用原因直接 `Err`；取发送端（无则创建线程与通道）；`send` 失败（线程已空闲退出）→ 清句柄、重建一次；`reply.recv()` 失败（线程 panic/退出）→ `Err("语义索引线程意外退出")`。

### 3.2 空闲回收与生命周期

- worker 循环 `rx.recv_timeout(WORKER_IDLE)`，`WORKER_IDLE = 180 s`。超时即退出循环并 `drop` 嵌入会话；函数返回时 tokio 运行时、`Connection`、线程栈全部释放；无轮询、无定时器线程、无后台 CPU。期间对 `recv_timeout` 的等待不消耗 CPU。
- 下次有语义请求时重新创建线程（`WORKER` 发送失败或为 `None`）。线程创建廉价；模型加载约 0.34 s，仅在需要嵌入时发生（§4.5），`ort::Environment` 全进程复用（§3.3）。
- 进程退出（含托盘退出）时线程随进程结束；不注册额外清理钩子。

### 3.3 ONNX Runtime 环境（每进程只能建一次）

`ort` 2.0.0-rc.15 的 `EnvironmentBuilder::build()` 在已有全局环境时返回错误「only one environment is allowed per process」；`ort::init_from(path)` 加载动态库后，`build()` 才得到可建会话的环境。因此：

```rust
static ORT_ENV: OnceLock<Result<ort::Environment, String>> = OnceLock::new();

fn ort_environment(runtime_dir: &Path) -> Result<ort::Environment, String> {
    ORT_ENV.get_or_init(|| {
        let dll = runtime_dir.join("onnxruntime.dll");
        let builder = ort::init_from(&dll).map_err(|e| format!("无法加载 onnxruntime.dll：{e}"))?;
        builder.with_telemetry(false).build().map_err(|e| format!("无法初始化 ONNX Runtime：{e}"))
    }).clone()
}
```

- **必须关闭遥测**：`ort` 2.0.0-rc.15 的 `EnvironmentBuilder` 默认 `telemetry: true`（`environment.rs:427`），`build()` 在 telemetry 为真时调用 `EnableTelemetryEvents`、为假时调用 `DisableTelemetryEvents`（`:586-590`）；`with_telemetry(false)` 存在（`:463-466`）。ONNX Runtime 官方构建可能据此发送遥测事件，与「运行时零网络、数据不出本机」（§9）冲突，因此 `.with_telemetry(false)` 是**唯一允许的环境构造方式**。`ort_environment` 是整个 `src/` 唯一出现 `ort::init_from` / `EnvironmentBuilder` 的位置；其它任何地方不得直接调用 `ort::init`、`ort::init_from` 或 `EnvironmentBuilder::new().build()`。fastembed 只能经 `TextEmbedding::try_new_from_user_defined(model, InitOptionsUserDefined::new().with_environment(env)…)` 构造，不得出现 `TextEmbedding::try_new(`、`TextEmbedding::new(` 这类走默认环境的调用。代码评审验收：`grep -nE "ort::init|EnvironmentBuilder|TextEmbedding::(new|try_new)\b" src/` 只应命中 `ort_environment` 与 `FastEmbedder` 的 `try_new_from_user_defined` 两处。
- `ort::Environment` 实现 `Clone + Send + Sync`（内部 `Arc`）；worker 每次重启都拿 clone，通过 `InitOptionsUserDefined::new().with_environment(env)` 传给 fastembed。**绝不调用不带环境的 fastembed 默认初始化**（`load-dynamic` 下它内部的 `ort::init()` 在动态库未预先加载时会 panic，且会以默认遥测设置另建环境）。首次初始化失败的结果也被 `OnceLock` 缓存，**进程内不再重试**（避免每轮重复失败初始化）。
- 运行时目录在进程内首次尝试语义检索时解析一次并缓存；`AI_TOOL_MEMORY_RUNTIME_DIR` 在进程启动后修改不生效。
- 嵌入器创建（仅当需要嵌入时）：

```rust
let model = UserDefinedEmbeddingModel::new(onnx_bytes, TokenizerFiles {
    tokenizer_file, config_file, special_tokens_map_file, tokenizer_config_file,
}).with_pooling(Pooling::Cls);
let mut embedder = TextEmbedding::try_new_from_user_defined(
    model,
    InitOptionsUserDefined::new()
        .with_environment(env)
        .with_intra_threads(2)
        .with_max_length(512),
)?;
```

  输入字节来自 `runtime_dir/bge-small-zh-v1.5-int8/` 下的 `model_int8.onnx`、`tokenizer.json`、`config.json`、`special_tokens_map.json`、`tokenizer_config.json`（`init_from` 先从 `runtime_dir/onnxruntime.dll` 加载；`onnxruntime_providers_shared.dll` 与 DLL 同目录随包分发，防某些构建在运行期尝试加载共享 provider）。`with_intra_threads(2)` 与 `with_max_length(512)` 与 spike 一致；不设置任何 GPU/DirectML 执行器，只用 CPU 默认执行器。

### 3.4 运行时资源目录

```rust
fn runtime_dir_from(exe_dir: &Path, env_override: Option<&OsStr>) -> PathBuf; // 纯函数，可单测
pub fn runtime_dir() -> Option<PathBuf>; // 读 env 与 current_exe()
```

解析顺序：环境变量 `AI_TOOL_MEMORY_RUNTIME_DIR` 非空 → 该目录；否则 `<exe 所在目录>/resources/memory-runtime`。目录内布局（文件名常量）：

```
<runtime_dir>/
  onnxruntime.dll
  onnxruntime_providers_shared.dll
  licenses/
    ONNX-Runtime-LICENSE.txt          # MIT 全文（Microsoft Corporation）
    ONNX-Runtime-ThirdPartyNotices.txt # ONNX Runtime 随附的第三方软件声明（原样解出）
    bge-small-zh-v1.5-LICENSE.txt     # MIT 全文（BAAI 版权行）
  NOTICE.txt                          # 组件、版本、来源 URL、许可证标识、校验和
  bge-small-zh-v1.5-int8/
    model_int8.onnx
    tokenizer.json
    config.json
    special_tokens_map.json
    tokenizer_config.json
```

- `missing_runtime_files(dir) -> Vec<&'static str>` 只检查**运行必需的 7 个文件**（两个 DLL + 模型目录 5 个文件）是否存在且为普通文件；任何缺失 → 不可用原因 `未找到本地语义模型资源（resources/memory-runtime）`（`AI_TOOL_MEMORY_RUNTIME_DIR` 可用时同文案）。许可证与 NOTICE 不是运行必需项，由打包链路强制检查（§8.2、§8.3），不参与运行时可用性判断。
- 环境变量是开发、测试与手工验收的唯一覆盖入口；释放安装默认走 exe 相邻目录。README 记录该覆盖变量。

---

## 4. 索引：模型、对账与查询

### 4.1 常量

```rust
pub const MODEL_ID: &str = "bge-small-zh-v1.5-int8";
pub const MODEL_DIM: usize = 512;
pub const INDEX_SCHEMA: u32 = 1;
pub const INDEX_DIR: &str = "memory-index";
pub const INDEX_META: &str = "meta.json";
pub const INDEX_TABLE: &str = "memories";
pub const SEMANTIC_CANDIDATES: usize = 20;      // 与 memory::SEARCH_MAX_LIMIT 相同
pub const SEMANTIC_MIN_SIMILARITY: f32 = 0.40;  // 相似度地板，§5.3
pub const RRF_K: f32 = 60.0;
pub const WORKER_IDLE: Duration = Duration::from_secs(180);
pub const STATUS_REASON_MAX_CHARS: usize = 160;
```

索引目录 `<vault>/memory-index/`：`<vault>` 是 vault 根目录（即 `session::root(&Settings::path())`，与 `memory/`、`sessions/`、`device.json` 同级）。注意现状：`Store` 只有私有字段 `dir = <vault>/memory` 与 `device`（`src/memory.rs:313-316`，`open` 在 `:387`），并不保存 vault 根，因此本模块给 `Store` 增加字段 `root: PathBuf`（由 `open(vault_root)` 写入 `vault_root.to_path_buf()`，`dir` 仍为 `root.join("memory")`）与 `pub(crate) fn vault_root(&self) -> &Path`，索引目录 = `store.vault_root().join("memory-index")`。`Store` 的 `#[derive(Clone)]`、既有字段与全部方法行为不变；`Store` 的字面量构造只存在于 `Store::open`（测试经 `store_with_device` → `open`）。

`meta.json`：`{"schema":1,"model":"bge-small-zh-v1.5-int8","dim":512}`。缺失、解析失败、`schema`/`model`/`dim` 任一不等于当前值 → 视为旧索引，删除整个 `<vault>/memory-index/` 后重建（仅此目录；由本模块管理）。

### 4.2 表结构（LanceDB 表 `memories`）

| 列 | 类型 | 含义 |
|---|---|---|
| `id` | `Utf8` | 记忆 id `m-[0-9a-f]{12}`；一行最多一条 |
| `revision` | `Int64` | 该记录的 `revision` |
| `updated_at` | `Int64` | `updated_at`（毫秒） |
| `device` | `Utf8` | 写入设备 8 位十六进制 |
| `content_hash` | `Utf8` | 下方定义 |
| `vector` | `FixedSizeList<Float32, 512>` | 归一化后的嵌入向量 |

- 表只放**有效记录**（`!deleted`）；墓碑与已删除记录都不入表，对账时移除其旧行。
- `embedding_input(m)`：`m.text`；若 `!m.tags.is_empty()` 再追加 `"\n标签：" + m.tags.join("、")`。不嵌入 id、kind、source、时间。标签是检索语义的一部分（基线字面打分也给标签 +3），把它作为弱线索并入嵌入文本；内部用 `"\n标签："` 与正文自然隔离即可，不宣称模型理解该前缀。
- `content_hash(m) = hex(sha256("memory-embed\0" + embedding_input(m)))`（`sha2` 已是现有依赖）。
- 归一化：`normalize(v)` 以 `f64` 累加平方和，范数为 0 或非有限时返回 `Err`；存储与查询向量都必须归一化。
- 相似度：LanceDB 默认 `_distance` 是平方 L2 距离（spike 交叉验证：Q01 m-01 日志 `d=0.8952`，`1 - 0.8952/2 = 0.5524` 与余弦打分 `0.552` 一致）。`similarity = 1 - _distance / 2`，clamp 到 `[-1, 1]`。不把 `_distance` 直接当相似度。

### 4.3 连接、重建与 URI

- `let uri = index_dir.to_string_lossy().replace('\\', "/"); lancedb::connect(&uri).execute().await`（spike 在 Windows 上用 `/` 分隔路径成功）。表名 `memories`。只打开本地目录，不调用任何远端/对象存储接口。
- **自愈**：索引打开、扫描、写入任一步返回 LanceDB 错误（含 meta 与表结构不符）→ 删除 `<vault>/memory-index/` 目录、重新 `connect` 并建表，在同一作业内重试一次；再失败 → `JobFailure::Job`（`Err`）。删除失败也归 `JobFailure::Job`。索引是派生数据，清空重建是安全操作。

### 4.4 对账（每次语义候选请求、查询之前，worker 内）

对账保证「表行 == 当前有效记录的 (id, revision, updated_at, device, content_hash)」。输入只来自 `store.all()`（全部 `.json` 含墓碑；读取失败归 `JobFailure::Job`，外层回退/上抛规则见 §4.7、§5.2、§9；`run_job` 的执行顺序见 §4.7）。

1. `records = store.all()`；`want = {可入表的有效记录}`，键为 `id`，值为 `(i64, i64, device, content_hash)`。`revision`、`updated_at` 在构造 `want` 时用 `i64::try_from` 转换；任一超过 `i64::MAX` 的记录**不进入 `want`**（既不入表，也不计入 `missing`，每轮被同样排除、不会反复重嵌；`run_job` 不写任何状态，静默跳过）。`content_hash` 在此时按 §4.2 计算。
2. 打开表（不存在则按 §4.2 建空表）；扫描现有行只取 `id, revision, updated_at, device, content_hash`（`tbl.query().select(Select::columns(&[...]))...`，不取 `vector`）。
3. **删**：现有行中，`id` 不在 `want` 或四元组与 `want[id]` 不全等 → 删除该行。`id` 必须通过 `memory::is_valid_id` 才拼入谓词（单条 `id = 'm-…'`；多条时可用同义 `id IN (...)`），其它行整表重建兜底，绝不把文件里的任意字符串拼进谓词。
4. **嵌**：`missing = want − 仍保留的现有行`。为空则跳过嵌入。否则按 `id` 升序取对应有效记录 → `embedding_input` → `embedder.embed(&inputs)`（一次批量，返回原始向量；接口见 §4.7）→ 校验每条维度等于 `MODEL_DIM=512`（不等即作业失败）→ 逐条 `normalize` → 构造 `RecordBatch`（`FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(rows.map(|v| Some(v.iter().map(|x| Some(*x)).collect::<Vec<_>>())), MODEL_DIM as i32)`；`revision`/`updated_at` 直接取 `want` 中已 `try_from` 成功的 `i64`，不再二次转换、不 panic）→ 写入 `content_hash` 列的是**生成该向量的那次嵌入输入**的哈希 → `tbl.add(batch).execute()`。
5. **空库捷径**：`want` 为空 → 删完旧行后直接返回 `Ok(vec![])`，**不加载模型、不初始化 ORT**（即使本次查询有词）。
6. **清陈旧先于嵌新**：若第 4 步嵌入失败，本次作业返回 `Err`；表可能处于「旧行已删、新行缺失」，下次对账会补齐（索引最终一致，不会用错向量：缺失行不会被查询命中）。
7. **候选身份**：查询命中的每行携带 `(id, content_hash, similarity)` 三元组（`Candidate`，§4.5）。`content_hash` 是「产出该行 `vector` 的嵌入输入」的哈希，因此候选可以与调用方随后读到的当前记录逐条对账：`content_hash(current_record) == candidate.content_hash` 才说明这条向量仍然对应当前正文与标签。

**并发窗口与最终返回的记录**（回应「worker 阻塞期间记录被改/删」）：对账基于 worker 自己的 `store.all()` 快照；worker 返回后，调用方**必须重新读取 `store.list()`**，最终返回给模型的 `Memory` 一律取自这次重读（见 §5.2）。`hybrid_rank` 只接受 `content_hash` 与当前记录一致的语义候选：id 已不在有效列表（被删/成墓碑）→ 丢弃；正文或标签已变（哈希不符，哪怕 revision 恰好未变）→ 丢弃。被丢弃的语义名次本轮缺席（该条仍可凭字面命中），不会把旧向量用于新正文，也不会返回已删条目；下一轮请求对账时为新内容补齐向量。**不采用「只按 id 过滤」**，也不在 `search` 内自动重跑整个 worker 作业（避免在并发修改频繁时放大延迟）。

### 4.5 查询与候选

`want` 非空时：取当前查询嵌入（未加载嵌入器则先按 §3.3 创建并加载模型）→ 归一化 → `tbl.query().limit(SEMANTIC_CANDIDATES).nearest_to(query_vec.as_slice())?.execute()` → 取 `RecordBatch` 的 `id` 列、`content_hash` 列与 `_distance` 列 → `similarity = 1 - d/2`（clamp）→ 丢弃 `id` 不在 `want`、`content_hash` 非 64 位小写 hex、非有限值、`similarity < SEMANTIC_MIN_SIMILARITY` 的行 → 相似度降序、`id` 升序 → 截断至 `SEMANTIC_CANDIDATES=20` → 返回 `Vec<Candidate>`：

```rust
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub id: String,
    pub content_hash: String, // 生成该行 vector 的嵌入输入的哈希
    pub similarity: f32,      // 1 - _distance / 2，clamp 到 [-1, 1]
}
```

查询嵌入使用 `query` 原文；长消息由 `with_max_length(512)` 截断。不拆分为多个子查询。**候选只携带 id、哈希、相似度，不携带正文**；正文只能由调用方重读的 `store.list()` 提供（§5.2）。

候选列表为空（`want` 为空或全部低于地板）都是正常结果 `Ok(vec![])`，不是错误；随后融合退回字面排名（§5）。

### 4.6 模型加载时机与失败分类

- 只在需要嵌入时加载模型：`run_job` 先对账；`want` 为空直接返回，不调用 `load_model`；`want` 非空才惰性构造 `FastEmbedder` 并留在 worker 的 `embedder` 槽内跨作业复用。因此「有记忆库但还没打开过搜索」的应用启动开销为 0。
- **初始化失败**（`JobFailure::Init`：运行时目录/文件缺失、`ort::init_from`/`with_telemetry(false).build()` 失败、fastembed/模型/tokenizer 加载失败）：worker 把原因写入 `DISABLED_REASON`（`static DISABLED_REASON: Mutex<Option<String>>`）并置状态不可用，本进程**永久禁用**语义通道；后续 `candidates` 直接 `Err(reason)`，不再尝试加载。原因：避免每个对话轮都重复 0.3 s 量级的失败初始化与错误日志。
- **作业失败**（`JobFailure::Job`：LanceDB 操作失败且自愈重试一次仍失败、嵌入调用返回错误、向量维度不符、查询失败、worker 内 `store.all()` 读取失败）：只让本次 `candidates` 返回 `Err`（调用方回退字面），状态置不可用并记录原因，但**不**写 `DISABLED_REASON`；下一次请求仍会重试（worker 继续持有/重建嵌入器），成功后状态恢复为已启用。

### 4.7 作业入口 `run_job` 与嵌入器注入（默认测试的接入点）

```rust
pub(crate) trait Embedder {
    /// 返回与 texts 等长的原始向量；维度校验与归一化由 run_job 负责。
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

pub(crate) enum JobFailure {
    Init(String), // 模型/运行时初始化失败：worker 永久禁用
    Job(String),  // 本次作业失败（LanceDB/推理/维度/Store 读取等）：下次重试
}

/// 一次「对账 + 补嵌 + 查询」。不接触 ORT/fastembed/线程/全局状态，
/// 可被默认单测用临时目录 + FakeEmbedder 直接调用。
pub(crate) fn run_job(
    rt: &tokio::runtime::Runtime,
    index_dir: &Path,
    store: &memory::Store,
    query: &str,
    embedder: &mut Option<Box<dyn Embedder>>,
    load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>,
) -> Result<Vec<Candidate>, JobFailure>;
```

- `run_job` 是整个「打开/建表/自愈、删陈旧行、补嵌、写表、查询」逻辑的**唯一实现**，全部在 `rt.block_on` 内完成（`rt` 由调用方持有：worker 持有长生命周期的多线程运行时；默认测试每次自建 `tokio::runtime::Builder::new_current_thread().enable_all().build()`）。它不读取环境变量、不读 `AI_TOOL_MEMORY_RUNTIME_DIR`、不碰 `STATUS` / `DISABLED_REASON` / worker 线程。
- 执行顺序：**先** `if memory::tokens(query).is_empty() { return Ok(vec![]); }`（位于 `store.all()`、建表与任何 `load_model` 调用之前；调用方 `search_with`/`recall_with` 已对空 token 提前返回，这里只是防御）→ `store.all()`（失败 → `JobFailure::Job`）→ want → 建/开表、扫描、删陈旧行 → `want` 为空返回 `Ok(vec![])`（**不调用 `load_model`、不调用 `embedder`**）→ 需要嵌入时 `if embedder.is_none() { *embedder = Some(load_model().map_err(JobFailure::Init)?); }` → 补嵌 missing（`embed` 出错、返回条数不符或维度不符 → `JobFailure::Job`）→ 嵌入查询 → kNN → 过滤/排序 → `Ok(candidates)`。
- **自愈**：`run_job` 内遇到任何 LanceDB 层错误（打开/元数据/建表/扫描/删除/写入/查询）→ 删除 `index_dir` 整个目录（由本模块独占的 `<vault>/memory-index/`）→ 重建并重跑本作业**一次**；`embedder` 槽保留（模型不重建）。第二次仍为 LanceDB 错误 → `JobFailure::Job`。`load_model` 失败 → `JobFailure::Init`，不重试、不删目录。删除目录失败归 `JobFailure::Job`。
- `load_model` 由 worker 传入真实实现：解析运行时目录并校验 7 个必需文件 → `ort_environment`（§3.3）→ `FastEmbedder`。`FastEmbedder` 实现 `Embedder`：调用 `TextEmbedding::embed(texts, None)` 取 f32 向量并映射错误。`embedder` 槽留在 worker 线程内跨作业复用（模型不重复加载）。测试传入 `FakeEmbedder` 闭包后，建表、对账、删陈旧、补嵌、自愈、查询全部在默认 `cargo test` 中走真实 LanceDB（§10.1）；只有真实 fastembed/ORT/模型加载与语义质量由 `#[ignore]` 探针覆盖（§10.2）。
- **worker 线程**（`worker::candidates(store: &Store, query: &str) -> Result<Vec<Candidate>, String>`）职责仅剩：全局状态与开关判定（`DISABLED_REASON` 非空 → `Err`）、维护/唤醒专用线程及空闲回收、发送 `Job { store: Store(Clone), query, reply }`、调用 `run_job`、按 `JobFailure` 更新 `STATUS` / `DISABLED_REASON`。

---

## 5. 混合排序与对外行为

### 5.1 纯函数 `hybrid_rank`

```rust
pub fn hybrid_rank(
    memories: &[Memory],
    query: &str,
    semantic: Option<&[Candidate]>,
    limit: usize,
) -> Vec<Memory>;
```

- `limit = limit.clamp(1, SEARCH_MAX_LIMIT)`（20）。
- 只看 `memories` 中 `!deleted` 的条目；`memories` 必须是调用方**刚重读**的 `store.list()` 结果（不变量：返回值中的每个 `Memory` 都来自这份最新列表）。
- `semantic == None` 或 `memory::tokens(query).is_empty()` → 直接返回 `memory::search(memories, query, limit)`（与基线逐字节等价：包括空/纯符号查询按最近更新列出）。
- 字面名次 `L`：`memory::search(memories, query, SEARCH_MAX_LIMIT)` 的结果顺序，rank 1..=len（至多 20）。沿用基线的 tokenizer、打分（标签等于或包含词 +3；正文每次出现 +2、最多 3 次）、`score > 0` 过滤与同分规则。
- 语义名次 `S`：对 `semantic` 中的候选逐条**对账**——`id` 必须对应 `memories` 里一条未删除记录，且 `content_hash(该记录)`（§4.2，对 `embedding_input` 的哈希）等于 `candidate.content_hash`；否则丢弃（记录已删/成为墓碑，或正文/标签在 worker 返回后已变）。通过对账的候选按 `similarity` 降序（非有限值丢弃；同 id 只留最高分），rank 1..=20（超过 20 截断）。`hybrid_rank` 不重复应用 0.40 地板（信任候选已由 worker 过滤，便于单测直接喂任意候选）。
- **RRF**：对每个候选 `m`，`score(m) = Σ_{rank in 包含 m 的列表} 1.0 / (RRF_K + rank)`，`RRF_K = 60.0`。按 score 降序、`updated_at` 降序、`id` 升序排序，取前 `limit` 条克隆。
  - 两路都命中的条目分数恒高于只命中一路的条目（最低双命中 `1/61 + 1/81` > 单路最高 `1/61`）；只有语义命中的条目也能进入结果（这是对纯字面基线的实质增益：Q07/Q08/Q09/Q02）。字面命中只按名次参与，不把原始分数量纲混进 RRF。
  - 语义相似度只用于在语义列表内排名；跨列表融合不用原始相似度或原始字面分，避免量纲不可比。

### 5.2 对外函数与测试缝隙

```rust
pub fn search(store: &memory::Store, query: &str, limit: usize) -> Result<Vec<Memory>, MemoryError>;
pub fn recall(store: &memory::Store, query: &str) -> Result<Vec<Memory>, MemoryError>;

/// 测试缝隙：编排纯函数（不触碰 worker、全局状态或模型）。
fn search_with(
    list: Vec<Memory>,     // 进入时读到的有效列表（即 store.list()）
    query: &str,
    limit: usize,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>, // 生产中为 worker::candidates
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,   // 生产中为再次 store.list()
) -> Result<Vec<Memory>, MemoryError>;

fn recall_with(
    list: Vec<Memory>,
    query: &str,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>,
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,
) -> Result<Vec<Memory>, MemoryError>;
```

- `search`：`let list = store.list()?; search_with(list, query, limit.clamp(1, SEARCH_MAX_LIMIT), || worker::candidates(store, query), || store.list())`。
- `recall`：`if memory::tokens(query).is_empty() { return Ok(Vec::new()); }`（空查询不读库、不触碰 worker，与基线一致）→ `let list = store.list()?; recall_with(list, query, || worker::candidates(store, query), || store.list())`。
- `search_with`：`limit = limit.clamp(1, SEARCH_MAX_LIMIT)`；若 `tokens(query)` 为空 → `Ok(memory::search(&list, query, limit))`（不调用 `candidates`、`reread`）；若 `list.is_empty()` → `Ok(vec![])`（tokens 非空时字面也必为空；不调用两个闭包）；否则调用 `candidates()`：`Err(_)` → `Ok(memory::search(&list, query, limit))`（字面兜底，用进入时的列表；worker 已在返回 Err 前更新状态）；`Ok(cands)` → **`let fresh = reread()?`**（Store 读取错误原样上抛，与基线一致）→ `Ok(hybrid_rank(&fresh, query, Some(&cands), limit))`。
- `recall_with`：`tokens(query)` 为空 → `Ok(vec![])`（不调用任何闭包）；`list.is_empty()` → `Ok(vec![])`（不调用闭包）；`candidates()` Err → `Ok(hybrid_rank(&list, query, None, RECALL_LIMIT))`（字面兜底）；`Ok(cands)` → `let fresh = reread()?` → `Ok(hybrid_rank(&fresh, query, Some(&cands), RECALL_LIMIT))`。
- 由此保证：语义成功时返回的每条 `Memory` 都来自 `reread` 的 `fresh` 列表（字面兜底时来自进入时的 `list`，与基线同为一次读取）；`candidates` 中 `content_hash` 与 `fresh` 当前记录不符的条目被 `hybrid_rank` 丢弃；语义路径永远不会返回 worker 快照里的旧正文或已删条目，也不会用旧向量给新正文排序。
- 测试用 `search_with` / `recall_with` 注入闭包，**不触碰全局 worker 或真实模型**；`Store::search` / `Store::recall`（基线字面实现）**不改**，仍供其他调用者与既有测试使用。

### 5.3 相似度地板 `SEMANTIC_MIN_SIMILARITY = 0.40`

- 依据 spike 的 bge 逐查询日志：15 条查询中命中期望条目的余弦相似度为 **0.415–0.842**（最低 Q02 的正确条目 0.415 排第 2；Q07「电脑显卡是什么型号？」正确条目 0.499 排第 1，而其前面的无关候选可达 0.552–0.573；Q14 正确条目未进 top3，top1 相似度 0.566）。这组相似度**无法用高阈值区分相关与无关**（0.5 或 0.55 会把 Q07/Q02 的正确命中一起滤掉），因此阀门只设为「挡掉明显无关」的地板 0.40（低于所有已测命中），排序职责交给 RRF 与上限兜底。该值以 28 条/15 查询的小样本校准，不宣称最优；实现时不得在测试中把它当作硬性的召回质量断言（真实模型测试只断言明显相关的少数案例，见 §10.2）。

### 5.4 接入点（chat.rs）

- `MemorySearchTool::call`（`src/chat.rs:348` 起）：把 `self.store.search(&query, limit)` 换成 `crate::memory_semantic::search(&self.store, &query, limit)`；`Ok(items)` 的输出 JSON 形状不变（`count` + `memories[{id,kind,text,tags,updated_at}]`）；`Err(error)` 仍返回 `{"error": error.to_string()}`。`limit` 计算与钳制不变。
- `recall_for_turn`（`src/chat.rs:71` 起）：`scope.store.recall(text)` 换成 `crate::memory_semantic::recall(&scope.store, text)`；`Ok(found)` → `recall_block(&found)`；`Err(error)` → 提示 `长期记忆读取失败：{error}`（仅 Store 读取错误会到这里；语义失败已在内部回退为 `Ok(字面结果)`）。其余（仅 `Ask::Chat`、无 MemoryScope 时 `(None, None)`、不进历史、结束提示与检索提示的合并逻辑）不动。
- Store 读取错误的归属：`store.list()` 在进入 worker 之前的错误原样上抛；worker 返回后 `reread` 的 `store.list()` 错误同样上抛（`recall_for_turn` → 提示行「长期记忆读取失败：…」；`memory_search` → `{"error":…}`）；worker 内部的 `store.all()` 错误属于 `JobFailure::Job` → 回退字面。三类失败不混为一谈。

---

## 6. 对话文案更新

- `MEMORY_GUIDANCE`（`src/chat.rs:61`）：`memory_search（按关键词检索全部记忆）` → `memory_search（按关键词或语义检索全部记忆）`；其余字句不变（写入/删除/保密/冲突提示不变）。
- `MemorySearchTool::description`（`src/chat.rs:333`）：改为「检索已保存的长期记忆（用户让你记住的偏好、事实、决定等，可能来自其它对话）。按关键词与语义相关性匹配正文与标签（语义检索在本机离线运行）；query 省略或留空时按最近更新列出。每轮对话开头已自动注入与当前话题最相关的若干条；需要更多或想核对旧记忆时再调用。」`query` 参数描述改为「要检索的关键词或问题；省略或留空表示按最近更新列出。」
- 工具名、参数对象（`query`、`limit`、`additionalProperties:false`）、返回 JSON、`memory_write`/`memory_delete` 行为与审批展示、自动审批「记忆工具不截断」、`tool_event_name`、`full.rs` 标签/图标、降级重试时 `memory=None` 等都不变。引用 `MEMORY_GUIDANCE` 常量的既有测试（`chat.rs` 约 2165/4754/4761 处）无需改；若有测试硬编码旧描述文本，随本次文案同步更新。

---

## 7. 设置页语义状态

- `memory_semantic::status_text()` 返回单行中文，供设置页直接显示：
  - 尚未尝试（初始）：`语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。`
  - 已启用（至少一次成功作业）：`语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。`
  - 不可用：`语义检索不可用：<原因>。当前仅使用关键词检索。`
- 状态机 `enum Status { Pending, Ready, Unavailable(String) }`，全局 `static STATUS: Mutex<Status>`（毒化 `into_inner`）。worker 每次成功作业后置 `Ready`；初始化失败与作业失败置 `Unavailable(reason)`；`DISABLED_REASON` 非空时 `status_text` 永远输出不可用。空闲退出不改变状态。`format_status(&Status) -> String` 是纯函数便于单测；原因经 `clean_reason`（控制字符含 `\r\n\t` → 空格、trim、按字符截断到 `STATUS_REASON_MAX_CHARS = 160`）后输出，不含 HTML 标签语义（渲染时仍转义）。
- 状态迁移本身抽成纯函数 `apply_outcome(status: &mut Status, disabled: &mut Option<String>, outcome: Result<(), JobFailure>) -> bool`（返回是否允许后续调度）：`Ok` → `status = Ready`（不清除已存在的 `disabled`）；`JobFailure::Job(reason)` → `status = Unavailable(clean_reason(reason))`，`disabled` 保持不变（仍为 `None`，下次请求继续尝试）；`JobFailure::Init(reason)` → `status = Unavailable(clean_reason(reason))` 且 `disabled = Some(clean_reason(reason))`（本进程永久禁用）。worker 调用它更新全局状态；`candidates` 入口 `disabled` 非空时直接 `Err(disabled)`、不创建线程不发送作业。`apply_outcome` 在默认单测中覆盖（§10.1），故 Init/Job/重试分派不依赖模型即可验证。
- `design::SettingsPage<'a>`（`src/design.rs:2302`）新增字段 `pub memory_semantic: &'a str`；`memory_section`（`src/design.rs:3341`）在主说明段之后插入 `<p class="settings-info" id="memory-semantic">{escape(page.memory_semantic)}</p>`；复用已有 `.settings-info`，不新增 CSS/JS。不新增动态推送：状态文本是打开设置页时的快照（`preferences::render` 每次重画时读取），若停留期间状态变化，重新进入设置页即可见。
- `preferences::render`（`src/preferences.rs:253`）：`let memory_semantic = crate::memory_semantic::status_text();` 并传入 `SettingsPage { …, memory_semantic: &memory_semantic }`。记忆列表/删除/清空消息协议与页面脚本完全不变。
- 需同步补字段的 `SettingsPage` 字面量（实现时以 `grep -n "SettingsPage {" src/*.rs` 复核）：`src/design.rs:3448`（`settings_page_fixture`）、`:3930`、`:3995`、`:4378`、`:4523`、`:4548`（用了 `..fixture()` 的不用改）；`src/main.rs:3325`、`:3727`、`:4045`、`:4208`；生产代码 `src/preferences.rs:269`。

---

## 8. 资源分发、打包与安装

### 8.1 依赖清单（`Cargo.toml`）

```toml
lancedb = "0.42.1"
fastembed = { version = "8.1.2", default-features = false, features = ["ort-load-dynamic", "onig"] }
ort = { version = "=2.0.0-rc.15", default-features = false, features = ["load-dynamic"] }
tokio = { version = "1", features = ["rt", "time", "process", "io-util", "rt-multi-thread"] }
```

（在现有 tokio 依赖上追加 `rt-multi-thread`；已有 `futures 0.3`、`serde_json`、`sha2 0.11`。`ort` 版本必须与 fastembed 内部 `=2.0.0-rc.15` 一致；fastembed 的 ort 以 `default-features=false` 启 `ndarray/std/api-24`，我们只加 `load-dynamic`，不会启用 `download-binaries`。`Cargo.lock` 由 cargo 解析后更新，随后全部命令用 `--locked`；实现时检查 Cargo.lock diff，除新增包外不应无故升级已有依赖，若被迫升级（如共享传递依赖）在交付说明列出。不修改 `[profile.*]`，不新增 `build.rs` 逻辑。）

预计代价（spike 实测，需在本项目复测并记录）：release 构建新增约 30 分钟、`target/` 增加数 GB；可执行文件因静态链接 LanceDB/DataFusion/Arrow/ONNX 绑定显著增大（spike 286 MB vs 当前 54 MB 量级，最终以本项目实测为准，不改优化等级来硬压）；安装包解压后增加约 44 MB（见 §8.2）。

### 8.2 下载脚本 `installer/Fetch-MemoryRuntime.ps1`

- 参数：`[string]$Destination`（默认 `<repo>\resources\memory-runtime`）。`$ErrorActionPreference='Stop'`。`curl.exe` 下载（`--fail --location --silent --show-error --retry 3 --retry-delay 2 --max-time 300`）到临时文件，校验 SHA-256 与大小，成功后 `Move-Item -Force` 到目标；目标已存在且哈希匹配则跳过（幂等）。任何失败抛出并以非零码退出，不留下部分文件作为最终产物。
- 主源失败（curl 非零）时回退备用源（同一文件、同一校验和）；两者都失败则报错退出。脚本顶部固定「URL／备用 URL／相对路径／字节数／SHA-256」表：

| 目标相对路径 | 主源（备用源） | 字节数 | SHA-256 |
|---|---|---|---|
| `bge-small-zh-v1.5-int8/model_int8.onnx` | `https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx`（`https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx`） | 23,903,394 | `b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5` |
| `bge-small-zh-v1.5-int8/tokenizer.json` | 同仓库 `resolve/main/tokenizer.json` | 439,125 | `48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26` |
| `bge-small-zh-v1.5-int8/config.json` | 同仓库 `resolve/main/config.json` | 716 | `d4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f` |
| `bge-small-zh-v1.5-int8/special_tokens_map.json` | 同仓库 `resolve/main/special_tokens_map.json` | 125 | `b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3` |
| `bge-small-zh-v1.5-int8/tokenizer_config.json` | 同仓库 `resolve/main/tokenizer_config.json` | 367 | `e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a` |
| `onnxruntime.dll` | wheel `onnxruntime-1.31.0-cp312-cp312-win_amd64.whl`（主 `https://files.pythonhosted.org/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/…whl`，备用 `https://pypi.tuna.tsinghua.edu.cn/packages/be/ed/…/…whl`）内 `onnxruntime/capi/onnxruntime.dll` | 19,288,928 | `aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c` |
| `onnxruntime_providers_shared.dll` | 同一 wheel 内 `onnxruntime/capi/onnxruntime_providers_shared.dll` | 21,856 | `029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32` |
| `licenses/ONNX-Runtime-LICENSE.txt` | 同一 wheel 内 `onnxruntime/LICENSE`（1,094 字节，MIT，Copyright (c) Microsoft Corporation） | 1,094 | `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674` |
| `licenses/ONNX-Runtime-ThirdPartyNotices.txt` | 同一 wheel 内 `onnxruntime/ThirdPartyNotices.txt`（ONNX Runtime 随附的第三方软件声明，含 Intel MKL 等；已实测字节数与哈希） | 344,457 | `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622` |
| `licenses/bge-small-zh-v1.5-LICENSE.txt` | 仓库内随 git 跟踪的 `installer/licenses/bge-small-zh-v1.5-LICENSE.txt`（Fetch 只复制，不下载） | 实现时写入 | 脚本校验：文件存在、非空、含 MIT 正文特征句「Permission is hereby granted, free of charge」与「BAAI」 |

  以上 SHA-256／字节数来自本机 spike 已下载文件（`D:/ai-tool-mem-spike/models/bge-small-zh-v1.5/`、`D:/ai-tool-mem-spike/ort/`）；wheel 本身的 SHA-256 为 `09d56445c1753e66e0912de69d3f0184016ad9a191dcd6925bf5dd570d2bfbe5`（14,888,841 字节），脚本下载 wheel 到临时位置后先校验它，再用 .NET `System.IO.Compression.ZipFile` 提取上述两个 DLL 与两个许可/声明文件（`onnxruntime/LICENSE`、`onnxruntime/ThirdPartyNotices.txt`）并逐一校验，临时目录在 `finally` 清理；不安装 wheel、不执行其中的任何代码。
- **许可证是必产物，不是待办**：MIT 许可证要求随分发副本附带版权与许可声明，ONNX Runtime 二进制的第三方声明也须随附，因此 Fetch 脚本把三份许可/声明全文与 `NOTICE.txt` 作为安装包 payload 的必需文件：
  - `licenses/ONNX-Runtime-LICENSE.txt`：从已校验的 wheel 中**原样解出** `onnxruntime/LICENSE`（MIT 全文，Copyright (c) Microsoft Corporation）并按上表校验 1,094 字节与 SHA-256；wheel 内缺失该条目或哈希不符 → 脚本抛错退出（阻断打包）。
  - `licenses/bge-small-zh-v1.5-LICENSE.txt`：从仓库内 `installer/licenses/bge-small-zh-v1.5-LICENSE.txt` 复制。该文件随 git 跟踪、在实现阶段创建：MIT 标准全文 + 版权行（BAAI / Beijing Academy of Artificial Intelligence）+ 来源说明（`https://huggingface.co/BAAI/bge-small-zh-v1.5` 模型卡 `license: mit`，经 `Xenova/bge-small-zh-v1.5` 转换的 ONNX int8 权重）。源文件缺失、为空或缺少 MIT 正文特征句 → 脚本抛错退出（阻断打包）。
  - `licenses/ONNX-Runtime-ThirdPartyNotices.txt`：从已校验的 wheel 中**原样解出** `onnxruntime/ThirdPartyNotices.txt`（含 Intel MKL 等第三方组件声明），校验 344,457 字节与上表 SHA-256；缺失或不符 → 抛错退出（阻断打包）。
  - `NOTICE.txt`（写在 `<Destination>/NOTICE.txt`，纯文本、固定内容）：组件名、版本、来源 URL、许可证标识（ONNX Runtime 1.31.0 — MIT；bge-small-zh-v1.5 — MIT/BAAI）、上述二进制 SHA-256，并指向 `licenses/` 下的三份全文。脚本写完后方可退出成功。
  - 打包校验：`Build-Installer.ps1` 要求 payload 目录具备「7 个运行必需文件 + 3 份许可/声明 + NOTICE.txt」共 11 个必需文件且非空，缺任一即抛错（见 §8.3）；`File /r` 会把 `licenses/` 与 `NOTICE.txt` 一并装入 `$INSTDIR\resources\memory-runtime\`。
- `.gitignore` 追加 `/resources/`（该目录只由脚本生成；任何模型/DLL 二进制不进 git）。
- README「安装包发布」补充：打包前运行 `.\installer\Fetch-MemoryRuntime.ps1`（网络需可达 hf-mirror/PyPI 或备用源）；开发时可用 `AI_TOOL_MEMORY_RUNTIME_DIR` 指向任意含 §3.4 布局的目录。

### 8.3 `Build-Installer.ps1` 与 `AI-Tool.nsi`

- `Build-Installer.ps1`：新增 `[string]$MemoryRuntimeDirectory`，默认 `<repo>\resources\memory-runtime`；解析为绝对路径并检查 payload 的 **11 个必需文件**存在且非空：§3.4 的 7 个运行必需文件（两个 DLL + 模型目录 5 个文件）、`licenses/ONNX-Runtime-LICENSE.txt`（大小 1,094 字节且 SHA-256 为 `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674`）、`licenses/ONNX-Runtime-ThirdPartyNotices.txt`（大小 344,457 字节且 SHA-256 为 `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622`）、`licenses/bge-small-zh-v1.5-LICENSE.txt`（非空且含「Permission is hereby granted, free of charge」与「BAAI」）、`NOTICE.txt`（非空且含 `onnxruntime 1.31.0` 与 `bge-small-zh-v1.5`）。缺任一或校验不符即抛错（阻断打包），提示先运行 Fetch 脚本；调用 makensis 时追加 `/DMEMORY_RUNTIME_DIR=$memoryRuntime`。其余 NSIS 下载/校验与产物 sha256 逻辑不变。
- `AI-Tool.nsi`：
  - 顶部：`!ifndef MEMORY_RUNTIME_DIR` → `!error "MEMORY_RUNTIME_DIR is required"` `!endif`。
  - 安装段（现有顺序：暂存 exe → 卸载器/快捷方式/注册表 → `MoveFileExW` 提交 exe）：在暂存 exe 之后、写卸载元数据之前加入 payload 复制——`ClearErrors`、保存当前覆盖方式（或局部改回）、`SetOverwrite on`、`SetOutPath "$INSTDIR\resources\memory-runtime"`、`File /r "${MEMORY_RUNTIME_DIR}\*.*"`、`IfErrors stage_failed`，随后恢复原覆盖设置；`SetOutPath` 后继续用绝对路径写卸载器与提交 exe，不受当前目录影响。payload 是版本固定的内容（模型目录按 `MODEL_ID` 命名、DLL 版本固定），升级覆盖同字节文件无害。`Fail 4` 文案补充「请从托盘退出正在运行的 AI Tool 并确认安装目录可写后重试」，覆盖运行中 DLL 被占用导致 payload 写入失败的情况。
  - `RollBackInstall`：若 `$RegisteredDir == ""`（全新安装）→ `RMDir /r "$INSTDIR\resources\memory-runtime"`、`RMDir "$INSTDIR\resources"`，再保留原 `RMDir "$INSTDIR"`（不递归删用户选择目录里的其它文件）；升级失败回滚保留 payload（与旧版本内容相同），仍只删暂存 exe/新卸载器/新快捷方式并还原版本号。
  - 卸载段：在删除 exe/快捷方式/注册表之后加 `RMDir /r "$INSTDIR\resources\memory-runtime"`、`RMDir "$INSTDIR\resources"`、再原 `RMDir "$INSTDIR"`；不触碰 `Keep this.txt` 等其它文件。若 exe 删除失败（应用运行中）仍先 `Fail 5` 中止，不删 payload。
- `Test-Installer.ps1`（仅在 GitHub 托管 runner、管理员下运行）：新增参数 `[string]$MemoryRuntimeDirectory`（默认 `<repo>\resources\memory-runtime`）。新增断言：全新安装后 `$installDir\resources\memory-runtime\` 下 7 个运行必需文件与被测运行时目录逐字节哈希相同；安装目录存在 `licenses\ONNX-Runtime-LICENSE.txt`（SHA-256 等于 `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674`）、`licenses\ONNX-Runtime-ThirdPartyNotices.txt`（SHA-256 等于 `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622`）、`licenses\bge-small-zh-v1.5-LICENSE.txt`（非空、含 `BAAI`）与 `NOTICE.txt`（非空、含两个组件名与版本）；模拟旧 exe 后升级成功仍有 payload 与许可证；卸载后 `$installDir\resources\memory-runtime`（含 `licenses` 与 `NOTICE.txt`）不存在；`Keep this.txt` 保留断言不变。另加「锁定 `onnxruntime.dll`（`[IO.File]::Open(...,'Open','Read','Read')`）时 `/S /UPDATE` 必须非 0、旧 exe 哈希不变、payload 文件未被破坏」用例（覆盖运行中应用占用 DLL 的失败路径）。这些仅在发布工作流的 Windows runner 上执行；本地不跑管理员安装。
- `.github/workflows/release.yml`：在「Test and build Windows x64」之后、「Package and smoke test installer」之前加一步 `pwsh: .\installer\Fetch-MemoryRuntime.ps1`；随后 Build-Installer / Test-Installer 沿用默认 payload 路径（可显式传 `-MemoryRuntimeDirectory .\resources\memory-runtime`）。`cargo test --locked` 步骤不依赖模型文件：默认执行 §10.1 免模型单测（含 FakeEmbedder 驱动的真实 LanceDB 对账测试）；§10.2 的真实模型测试标记 `#[ignore]`，默认不运行，也不计入通过数。

---

## 9. 安全、隐私与失败处理

- **离线**：嵌入、索引读写、查询都只在本机进程内完成；运行时（应用）不发起任何网络请求。ONNX Runtime 环境必须通过 §3.3 的 `ort_environment` 创建并显式 `.with_telemetry(false)`（`ort` 默认 `telemetry: true`，`build()` 会调用 `EnableTelemetryEvents`；关闭后调用 `DisableTelemetryEvents`，见 `ort-2.0.0-rc.15/src/environment.rs:427,463-466,586-590`），这是「无网络」承诺成立的前提之一。网络只出现在开发/发布时的 `Fetch-MemoryRuntime.ps1`（下载模型/运行时），以及既有设置同步等无关功能。不调用任何外部嵌入 API。
- **数据范围**：`<vault>/memory-index/` 含记忆正文的派生向量与 `content_hash`、元数据；与 `<vault>/memory/*.json` 同为本地（未加密）数据，不进入 WebDAV（`memory_sync` 只认 `memory/` 下的记录文件与 `vault/memory-index.json`、`vault/memory/*.json` 远端路径；`vault_sync` 只处理会话文件；索引目录与它们无交集），不改变基线「明文上云」仅限记忆与远端索引的边界。
- **派生性**：删索引、换模型版本（改 `MODEL_ID`/`meta`）都会安全重建；索引永远不是事实源，不参与 `merge`/`decide`/`EnsureTombstone` 等同步决策；`memory_semantic` 不写任何记忆文件、不持 `memory::with_lock`，因此不会被持续的 WebDAV 同步（持锁跨网络）阻塞，也不会阻塞同步。
- **资源完整性**：下载/打包阶段按 §8.2 固定 SHA-256 强校验；解压后 wheel 内 DLL 与两份许可/声明文件再校验；三份许可/声明全文与 `NOTICE.txt` 是 payload 必需文件，由 Fetch 脚本、`Build-Installer.ps1`、`Test-Installer.ps1` 三处强制检查，缺失或哈希不符即阻断打包/发布（§8.2、§8.3）。应用运行时不重新校验（安装目录受 Program Files ACL 保护），只检查运行必需的 7 个文件存在。不执行下载包中的任何代码（wheel 只当 zip 读取）。
- **失败语义**：Store 读取失败分两类——公开入口的 `store.list()`（进入 worker 之前，以及 worker 返回后 `reread` 的 `store.list()`）失败 → 按基线显式错误（`memory_search` 返回 `{"error":…}`；自动召回提示行「长期记忆读取失败：…」）；worker 内部的 `store.all()` 失败 → `JobFailure::Job` → 回退字面。语义通道失败（目录/模型/DLL/索引/worker）→ 永不阻断或报错给对话；退回基线字面检索，并在设置页状态行如实显示原因。最坏情况（DLL 缺失、索引损坏）与未启用语义时的行为一致。
- **资源泄漏/鲁棒性**：嵌入会话、tokio 运行时、LanceDB `Connection` 都由 worker 线程独占并在线程结束时释放；`OnceLock` 缓存的环境与禁用原因常驻属预期；`STATUS`/`WORKER`/`DISABLED_REASON` 互不加锁嵌套，避免死锁；worker panic 使通道断开，调用方得到 `Err`（随后回退字面；下一次请求重建 worker）。

---

## 10. 测试与验收

### 10.1 `memory_semantic` 免模型单测（进入 `cargo test --locked`）

**纯函数与编排（无 IO、无 LanceDB、无模型）：**

- 融合 `hybrid_rank`：仅字面命中；仅语义命中（字面 0 分）也能返回；双路都命中恒排在单路之前；语义名次按 similarity 降序且同 id 取最高、非有限值丢弃；**候选对账**——候选 id 不在 `memories`、记录为墓碑、`content_hash` 与当前记录不符（正文或标签已变）时该语义候选被丢弃（对应 id 仍可凭字面命中）；哈希一致但 revision 不同仍接受；同分用 `updated_at` 降序、`id` 升序；`limit` 夹取 1..20（0→1、100→20）；`semantic=None` 或 `tokens` 为空时与 `memory::search` 逐条 id 完全一致；不修改输入 `Memory`。测试用 `candidate_for(&memory, similarity)` 生成哈希匹配的候选。
- 编排 `search_with` / `recall_with`（注入闭包，记录闭包是否被调用）：
  - `search_with`：`tokens` 为空 → 等于字面 `memory::search`，`candidates` 与 `reread` 都未被调用；`list` 为空（tokens 非空）→ `Ok(vec![])`，两闭包未调用；`candidates` 返回 `Err` → 结果等于 `memory::search(&list, query, limit)` 且 `reread` 未被调用；`candidates` 返回 `Ok` → 以 `reread` 的 `fresh` 列表为唯一结果来源（断言返回的 `Memory` 文本等于 `fresh` 的文本而不是 `list` 的旧文本；断言 `reread` 被调用一次）；`fresh` 中已被删除/成为墓碑的候选 id 不出现；`fresh` 中文本已变的候选其语义名次被丢弃（仅靠字面命中时其名次按字面）；`reread` 返回 `Err` → 原样 `Err`。
  - `recall_with`：空 token → `Ok(vec![])` 且两闭包未调用；`list` 空 → 空；`Err` → 等于字面 `memory::search` 前 `RECALL_LIMIT` 条；`Ok` → 在 `fresh` 上融合；`reread` 错误上抛；`fresh` 缺失候选等边界。
- 文本加工：`embedding_input` 无标签=正文；有标签=`正文\n标签：a、b`；标签顺序影响 `content_hash`；`content_hash` 对正文/标签变化敏感、对不同 id 同内容相同、64 位小写 hex；`normalize` 返回单位向量、零向量与非有限输入报错；`similarity_from_distance`（`d=0`→1、`d=2`→0、`0.8952`→约 0.5524、越界 clamp）。
- 状态：`format_status(Pending/Ready/Unavailable)` 三态文案；`clean_reason`（控制字符→空格、trim、按字符截 160、单行）；不可用文案含原因与「仅使用关键词检索」。
- 资源定位：`runtime_dir_from(exe_dir, Some("D:/x"))` → `D:/x`（空字符串按未设置）；无 env → `exe_dir/resources/memory-runtime`；`missing_runtime_files` 对 7 个运行必需文件逐项缺失/组合缺失都报告对应项，全部存在返回空（临时目录造 7 个占位文件；缺许可证/NOTICE 不算缺失，§3.4）。

**索引作业（默认测试、真实 LanceDB、临时目录 + `FakeEmbedder`，不经 worker、不需要模型）：**

- 测试设施：`FakeEmbedder` 持有一个测试提供的映射 `FnMut(&str) -> Result<Vec<f32>, String>`（按输入文本给出确定性向量，如「查询→[1,0,…]」「相关→[0.8,0.6,…]」「无关→[0,1,…]」）并记录每次 `embed` 收到的输入；`load_model` 闭包用计数器，被调用时返回 `Box::new(FakeEmbedder)`（或按需返回 `Err`）。每个测试在 `std::env::temp_dir()` 下建唯一目录（进程 id + 原子计数），用 `memory::Store::open` 建库（`device.json` 写 `{"id":"aaaa0001"}` 固定设备号）；`rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()`；`Drop` 清理临时目录。不读写真实 vault，不依赖网络/模型。
- 空库不加载模型：vault 无记录 → `run_job` 返回 `Ok(vec![])`，`load_model` 与 `embedder` 调用次数均为 0；索引目录先有旧行（先写入一条记录并跑一次产生行，再 `clear_all`）→ 再 `run_job` 后表行数为 0、`load_model` 调用计数在本次 `run_job` 前后差为 0（未再次调用；首次建行时累计为 1）。
- 增/改/删/清空对账：3 条记录（其中带标签）→ `run_job` 后表行数 3，各行的 `(revision, updated_at, device, content_hash)` 与当前记录一致；候选的 `content_hash` 等于当前记录、`similarity = 1 - d/2`、低于 0.40 的被过滤、按相似度降序且同分按 id 升序、至多 20 条；`update` 一条（改正文/标签/revision）→ 再 `run_job` 后行数不变、该 id 行的 `content_hash/revision/vector` 等于新输入由 FakeEmbedder 生成并归一化的向量、旧向量不存在；`delete` 一条（墓碑）→ 再 `run_job` 后行数减一且该 id 不在表中；`clear_all` → 行数 0；随后新增/更新仍能正确入表与命中（删除后再 add）。
- 元数据与表自愈：分别构造 (a) `meta.json` 缺失；(b) `meta.json` 非法 JSON、`schema` 不等于 1、`model` 改名、`dim` 不等于 512 各一例；(c) 表不存在/表目录被删；(d) `meta.json` 合法但表结构错误（用错误 schema 建同名表：缺 `content_hash` 列或 `vector` 维度不符）——`run_job` 均删目录重建一次后成功，最终行数与有效记录一致、候选正确（可观测为 FakeEmbedder 被重新调用补齐全部 want）；(e) 无法修复：`index_dir` 被同名普通文件占据或不可删 → 返回 `JobFailure::Job`（不是 panic，不是 `Init`）。
- 部分嵌入失败后的重试与最终一致：记录 3 条，`FakeEmbedder` 在含某条输入时第一次返回 `Err` → `run_job` 返回 `JobFailure::Job`（不是 `Init`）；此时表已删除陈旧行、缺行尚未写入（不存在用错向量的行）；修复 FakeEmbedder 后再次 `run_job`（同一 `rt`、同一 `embedder` 槽）→ 全部行补齐、行数等于 want、候选正确，且模型未被重复加载（`load_model` 计数仍为 1）；`embed` 返回条数不符或维度不等于 512 → `JobFailure::Job`；`load_model` 返回 `Err("缺少…")` → `JobFailure::Init` 且不重试、不删目录。
- 状态隔离：`run_job` 不读写 `STATUS` / `DISABLED_REASON` / `WORKER` / `ORT_ENV` 全局；默认测试不调用 `worker::candidates`；`format_status` 纯函数覆盖三态。
- 状态迁移 `apply_outcome`（纯函数，不依赖模型）：初始 `Pending` + `disable=None`；`Job(含换行的长原因)` → `Unavailable`（原因已 `clean_reason`）且 `disabled` 仍为 `None`、返回值允许下次调度；随后 `Ok(())` → `Ready`；再 `Init(reason)` → `Unavailable` 且 `disabled == Some(reason)`、返回值不再允许调度；此后 `Ok`/`Job` 均不恢复调度、不清 `disabled`；`DISABLED_REASON` 非空时 `status_text` 恒为不可用文案（用注入的 `Status`/`disabled` 局部值验证，不写全局）。

### 10.2 真实模型 opt-in 探针（`#[ignore]`，本机执行并记录）

```rust
#[test]
#[ignore = "需要真实运行时目录（AI_TOOL_MEMORY_RUNTIME_DIR），用 --ignored 显式运行"]
fn real_model_semantic_probe() { /* 环境变量缺失或 7 个运行必需文件不全时 panic!("需要 AI_TOOL_MEMORY_RUNTIME_DIR")；不静默 return */ }
```

- 默认 `cargo test --locked` **不执行**该测试，libtest 将其计为 ignored，**不计入通过数**，不会制造「提前 return 仍 ok」的假绿；发布 CI 的 `cargo test --locked` 同样只报告 ignored 数。本机执行：`export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH="/c/rust/cargo/bin:$PATH" AI_TOOL_MEMORY_RUNTIME_DIR=D:/ai-tool-mem-spike/runtime` 后 `cargo test --locked real_model_semantic_probe -- --ignored --nocapture`（运行时目录按 §3.4 布局用 spike 的 `D:/ai-tool-mem-spike/ort/onnxruntime*.dll` + `models/bge-small-zh-v1.5` 组装；交付说明记录输出、耗时与退出码；若环境无法组装/执行必须如实写「未执行」）。
- 探针内容：临时 vault 建 8 条中文记忆（含「主力编辑器是 VS Code，代码块不加行号」「回答默认用中文」等）；`memory_semantic::search(&store, "平时拿什么写代码", 8)` 包含 VS Code 那条且排在前列；`search(&store, "暗色模式", 8)` 仅靠语义命中「界面用深色主题」；连续两次调用结果相同；`<vault>/memory-index/meta.json` 存在且 `memories` 表行数等于有效记忆数；`update` 一条后检索命中更新后的正文且行数不变；`delete` 后该条不再返回且行数减一；`clear_all` 后检索返回空且不报错；`status_text()` 为已启用文案。
- 另一项本机验证（不属于单测）：不设 `AI_TOOL_MEMORY_RUNTIME_DIR` 且 exe 相邻无 `resources/memory-runtime` 时确认状态为不可用、`memory_search` 仍返回字面命中、对话正常；记录在交付说明。

### 10.3 页面与对话文案

- `design.rs` 新测试：`settings_page_renders_memory_semantic_status_escaped` — 传 `memory_semantic: "语义检索不可用：<坏> & \"引\""`，页面 `id="memory-semantic"` 元素包含转义后的 `&lt;坏&gt; &amp; &quot;引&quot;`，不出现未转义的 `<坏>`；页面仍包含记忆导航、`data-page="memory"`、记忆对话框等既有断言（更新 fixture 字段后全部通过）。
- 既有 `settings_page_*` 与 `main.rs` 测试仅补 `memory_semantic: ""`，断言不变。
- `chat.rs`：更新/新增对 `MemorySearchTool::description` 含「语义」、`MEMORY_GUIDANCE` 含「按关键词或语义检索全部记忆」的断言；`recall_for_turn`、记忆工具 JSON 形状、审批/自动审批/工作链测试全部保持通过。

### 10.4 打包与安装验收（发布链 / 本机）

- 本机：按 `export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH="/c/rust/cargo/bin:$PATH"` 运行 `cargo test --locked` 全绿（含 FakeEmbedder 驱动的 LanceDB 对账/自愈测试；`real_model_semantic_probe` 应显示为 ignored、不计入通过数）、`cargo build --release --locked` 成功；记录编译耗时与 `selection-spike.exe` 大小变化（对比改动前 54,354,432 字节，spike 参考 286 MB）；运行 `Fetch-MemoryRuntime.ps1` 到 `resources/memory-runtime`（本机可用已有 spike 文件核对哈希；新下载路径在能联网的环境实测）并核对 7 个运行必需文件 + 3 份许可/声明 + `NOTICE.txt` 共 11 个必需产物的 SHA-256／内容校验；随后设 `AI_TOOL_MEMORY_RUNTIME_DIR` 用 `--ignored` 显式运行 `real_model_semantic_probe` 并记录输出与耗时；运行 `Build-Installer.ps1 -AppExecutable .\target\release\selection-spike.exe -Version 0.6.0` 生成 `target\distribution\AI-Tool-Setup-x64.exe`（未发布，仅本地验证；安装/卸载 smoke 属 GitHub 托管 runner 的管理员场景，本机不做，如实标注为未在本机执行）。
- GitHub release workflow（下次发版时）：Fetch 步骤成功、Build/Test 通过；`Test-Installer.ps1` 新增 payload 断言与锁定 DLL 用例通过。（本次不推送、不打 tag、不发布。）
- 人工界面验收（README 记录步骤）：把 `resources/memory-runtime` 放到 exe 相邻或设 `AI_TOOL_MEMORY_RUNTIME_DIR`，启动应用→进入设置「记忆」页看到初始状态行→在持久会话里说「记住：我主力编辑器是 VS Code」并确认→新开会话问「平时拿什么写代码」，回复体现该偏好，记忆页显示「语义检索：已启用」→删除该条后新会话不再命中→移走运行时目录重启，新会话仍能按关键词命中并显示「语义检索不可用…当前仅使用关键词检索」。该项需用户本人操作或用户同意的桌面验收；实施阶段（本轮）只承诺代码/单测/构建与 opt-in 集成测试。

---

## 11. 已知限制与待办

1. **模型能力边界**：bge-small-zh-v1.5 int8 在人工小样本 hit@1 0.80；仍会漏召回（spike Q01/Q14）或把近似主题排在前面。相似度地板 0.40 只挡明显无关；对「完全无关的小库查询」仍可能注入语义上最近的一两条（RRF 兜底，召回预算限制规模）。不保证「完美召回」。
2. **延迟与内存**：首次语义请求在 chat worker 线程付模型加载约 0.34 s（空闲 180 s 后下一次再付）；首次回填约 3.85 ms/条 + 表写；进程常驻（worker 存活期间）额外内存约 100 MB 量级（spike 峰值 98 MB）；空闲回收后释放。
3. **状态行是快照**：设置页停留期间不主动刷新语义状态文本；重新进入页面可见最新。未提供「重建索引」按钮（删除 `<vault>/memory-index/` 或模型版本变化会自动重建）。
4. **索引不跨设备同步**：每台设备在本机独立对账构建；WebDAV 同步下来的新记忆在该设备首次语义检索时回填（成本同上）；同一 vault 的多进程并发打开不支持（沿用 single-instance 约束）。
5. **规模与回收**：无 ANN 索引，LanceDB 暴力扫描；数百到数千条按实测量级可用，数万条需另行评估 IVF/量化；LanceDB 版本 manifest 不做 compaction/清理，索引体积随时间缓慢增长，可随时删除重建。不做记忆自动合并/去重/改写（「整理」类能力属后续独立设计）。
6. **包体与构建**：安装包净增约 44 MB（压缩后增量待实测）；exe 显著增大（spike 286 MB，本项目待实测）；干净 release 构建增加约 30 分钟；`Cargo.lock` 新增约 600+ 行级依赖闭包与既有依赖的共享传递依赖升级风险，实现时核对 lock diff。
7. **环境限制**：Windows x64 only（DLL 与 wheel 路径）；模型/DLL 源依赖 hf-mirror / huggingface / PyPI（或镜像），CI 需在发布时能访问网络或预置缓存（当前 release workflow 未配置 payload 缓存；若后续要求完全离线 CI，可加 `-CacheDirectory`/缓存步骤，本版不做）。许可证：ONNX Runtime 的 MIT 全文与 `ThirdPartyNotices.txt` 随 Fetch 从 wheel 原样解出并校验哈希（后者 344,457 字节，含 Intel MKL 等第三方声明），bge 的 MIT 全文随仓库跟踪并由 Fetch 复制，三者连同 `NOTICE.txt` 都是 payload 必需产物（§8.2、§8.3），不是待办。
8. **测试诚实性**：默认 `cargo test --locked` 覆盖纯函数、编排注入（含陈旧候选丢弃/降级）、以及 FakeEmbedder + 真实 LanceDB 的建表、对账、增删改清、元数据/表结构损坏自愈、部分嵌入失败重试与查询（全程不加载真实模型/ORT）；真实 ONNX Runtime/模型加载与语义质量由 `#[ignore]` 的 `real_model_semantic_probe` 在设置 `AI_TOOL_MEMORY_RUNTIME_DIR` 后显式运行（本机执行一次并记录）；CI 中它计为 ignored、不计入通过；安装包与界面验收属发布链/人工项。

---

## 12. 文件清单（供实施计划拆分）

| 动作 | 路径 | 要点 |
|---|---|---|
| Create | `src/memory_semantic.rs` | 常量、`embedding_input`、`content_hash`、`normalize`、`similarity_from_distance`、`Candidate`、`hybrid_rank`、`search_with`/`recall_with`、`search`/`recall`、`status`/`format_status`/`clean_reason`、`runtime_dir_from`/`missing_runtime_files`、`Embedder`/`JobFailure`/`run_job`（LanceDB 建表/对账/自愈/查询，免模型可测）、`worker`（线程、通道、状态、fastembed、`ort_environment` 唯一入口且 `with_telemetry(false)`）、FakeEmbedder 测试与 `#[ignore]` 真实模型探针 |
| Modify | `src/memory.rs` | `Store` 增字段 `root: PathBuf`（`open` 写入 vault 根）与 `pub(crate) fn vault_root(&self) -> &Path`；其余不动 |
| Modify | `src/main.rs` | `mod memory_semantic;`；4 处测试 `SettingsPage` 字面量补字段 |
| Modify | `src/chat.rs` | `MEMORY_GUIDANCE` 文案、`MemorySearchTool::description`/`query` 描述、`call` 改调 `memory_semantic::search`、`recall_for_turn` 改调 `memory_semantic::recall`、相关断言 |
| Modify | `src/design.rs` | `SettingsPage` 加字段；`memory_section` 加 `#memory-semantic`；fixture 与字面量、测试 |
| Modify | `src/preferences.rs` | `render` 传 `memory_semantic`；测试受编译期保护 |
| Modify | `Cargo.toml` / `Cargo.lock` | §8.1 依赖；锁文件更新后 `--locked` |
| Create | `installer/Fetch-MemoryRuntime.ps1` | §8.2 下载/校验/解包/幂等；解出 ONNX Runtime 许可与 `ThirdPartyNotices.txt`、复制 bge 许可、写 `NOTICE.txt`（均必需，缺失即阻断） |
| Create | `installer/licenses/bge-small-zh-v1.5-LICENSE.txt` | bge 模型 MIT 全文 + BAAI 版权行与来源说明；随 git 跟踪，由 Fetch 复制进 payload |
| Modify | `installer/Build-Installer.ps1`、`installer/AI-Tool.nsi`、`installer/Test-Installer.ps1` | §8.3 |
| Modify | `.github/workflows/release.yml`、`.gitignore`、`README.md` | Fetch 步骤、`/resources/`、构建说明与 `AI_TOOL_MEMORY_RUNTIME_DIR` |
| 不改 | `src/memory_sync.rs`、`src/sync.rs`、`src/live.rs`、`src/full.rs`、`assets/ui.css`、`src/vault.rs`（除如 `write_atomic` 无需）、`tauri.conf.json` | 语义层不触碰同步协议、工作链、样式与 Tauri 打包配置 |
