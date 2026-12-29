# 长期记忆语义检索 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给 AI Tool 的长期记忆检索加上本机离线的语义召回：`memory_search` 工具与对话自动注入改为「关键词（BM25 风格字面打分）+ 语义（bge-small-zh-v1.5 int8，ONNX Runtime 1.31.0 动态加载，LanceDB 向量索引）」混合排序（RRF），模型与运行库作为安装包载荷分发，任何失败都退回纯关键词检索，绝不阻断对话。

**Architecture:** 新模块 `src/memory_semantic.rs` 分四层：(1) 纯函数/编排层（文本加工、哈希、归一化、RRF、`search_with`/`recall_with` 回退与重读）；(2) 索引作业层 `run_job`（对账 `<vault>/memory-index`，LanceDB 表 `memories`，可注入 `Embedder` 与 `load_model`，LanceDB 层错误自愈一次）；(3) 后台层：专用 OS 线程 `memory-semantic` 独占 tokio 运行时与 fastembed 模型，空闲 180 秒退出，`OnceLock` 的 ORT 环境全局只初始化一次；(4) 全局状态与对外入口 `search`/`recall`/`status_text`。`chat.rs` 的两个接入点与设置页状态文案只读这几个入口。

**Tech Stack:** Rust 2021 单 crate 二进制（`selection-spike`，Rust + wry/WebView2 原生壳）；LanceDB 0.42.1（arrow 经 `lancedb::arrow` 再导出）；fastembed 8.1.2（`default-features=false, features=["ort-load-dynamic","onig"]`）；ort `=2.0.0-rc.15`（`load-dynamic`）；tokio `rt-multi-thread`；NSIS 安装包（`installer/`）。

**Spec:** `docs/superpowers/specs/2026-12-29-memory-semantic-design.md`（480 行，本轮已通过复审，唯一需求源）。计划与设计冲突时以设计为准并回报；下文重复的关键签名与文案是从设计抄录的执行口径。

**基线：** 工作树已有未提交改动（`assets/ui.css`、`src/{chat,design,full,live,main,preferences,sync,vault}.rs`、未跟踪的 `src/memory.rs`、`src/memory_sync.rs`、新文档与 `.superpowers/`、`target-build/`）。所有改动叠加在这棵树上。**不 git commit / push / tag / 发布**，除非用户明确要求。

**已验证的参考实现：** 仓外 `D:/ai-tool-mem-spike/src/main.rs`（574 行）有本机跑通的 fastembed + LanceDB 0.42.1 调用；本计划 Task 3/4 的 API 写法取自它和 `C:/rust/cargo/registry/src/*/` 中 `fastembed-8.1.2`、`ort-2.0.0-rc.15`、`lancedb-0.42.1` 源码。只读参考，不复制其业务代码。

---

## Global Constraints

- **环境**：所有 cargo 命令前置 `export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH`，工作目录 `cd "/d/AI Tool"`。日常用 `cargo test --locked`；只有 Task 1 首次解析依赖不加 `--locked`。
- **测试策略**：默认测试不使用真实模型、不依赖 `AI_TOOL_MEMORY_RUNTIME_DIR`、不联网、不写仓库外真实状态；跑默认测试前 `unset AI_TOOL_MEMORY_RUNTIME_DIR`（真实模型探针单独一条命令带该变量运行，见 Task 9；带变量跑全量会让 `chat.rs` 既有召回断言收到语义结果而受环境影响）。临时目录放 `std::env::temp_dir()` 下唯一目录（含 tag、进程号、原子计数），结束时 `remove_dir_all` 清理。真实模型探针加 `#[ignore = "需要真实运行时目录（AI_TOOL_MEMORY_RUNTIME_DIR），用 --ignored 显式运行"]`，环境变量缺失时 `panic!("需要 AI_TOOL_MEMORY_RUNTIME_DIR")`，不静默 return。Task 9 之前不运行 `--ignored`。
- **不提前 return 的假绿**：断言必须打到行为；「闭包不被调用」用闭包内 `panic!` 或计数器断言，不用提前 `return`。
- **文案是硬约束**：§6/§7 的中文文案逐字照抄（含全角标点）。用户可见文案只在计划给出处出现，不要在别处新增。
- **模块可见性**：`main.rs` 只声明 `mod memory_semantic;`（私有模块）；模块内 `pub` 即 crate 可见，不对外导出。
- **范围**：只改任务 Files 列出的文件；不新增计划外依赖；不动 `memory.rs` 的检索打分、存储格式、审批流、同步逻辑。
- **行尾**：`src/design.rs`、`src/main.rs` 是 CRLF，其余目标文件是 LF。编辑 CRLF 文件时用局部 `edit`/`apply_patch`，改完 `python - <<'PY'` 检查或 `git diff --numstat <file>` 确认只增删了改动行；若被整体重写成 LF，用 `python -c` 把该文件读为文本后以 `newline=''` 写回 `\r\n` 版本再重做该 hunk。不要对这两个文件做整文件 `write`。
- **不引入 SQL 注入面**：只有通过 `memory::is_valid_id` 的 id 才拼进 LanceDB 删除谓词。
- **子代理**：不提交；回报新增/修改文件、运行过的命令与结果摘要（自报数字未独立复跑须说明）；发现设计/计划冲突立即回报，不擅自改契约。

## Review Focus

1. **无模型等价性**：`hybrid_rank` 在 `semantic=None` 或 `memory::tokens(query).is_empty()` 时与 `memory::search(memories, query, limit)` 逐字节相等（含 limit 夹取、按 `updated_at` 降序 + `id` 升序、只排未删除）。→ Task 2 测试。
2. **0.40 地板只在 kNN 候选过滤处**，`hybrid_rank` 不再过滤语义候选（低于 0.40 的候选仍参与 RRF）。→ Task 2 测试。
3. **候选对账**：id 不在未删除记忆里、`content_hash` 与被对账记录不等、`similarity` 非有限 → 丢弃；同 id 只取最高分且只占一个语义名次；语义名次相似度降序、同分 id 升序，只取前 20；字面名次只取前 20；RRF 分数相同按 `updated_at` 降序、再 `id` 升序。→ Task 2 测试。
4. **重读语义**：语义候选成功才调用 `reread()`（`store.list()` 的新结果）并在新列表上排序；候选失败直接对预读列表做纯字面排序，不 reread。`reread` 失败向上返回 `MemoryError`。→ Task 2 在 `search_with`/`recall_with` 上的测试。
5. **短路**：`tokens(query)` 为空 → 不调候选闭包、不 reread；`recall`/`recall_with` 空 query 直接 `Ok(vec![])`；`search_with` 在候选失败且 query token 为空时仍返回 `memory::search` 结果；`list` 为空 → `Ok(vec![])` 且不调闭包。→ Task 2 测试 + Task 4 `run_job` 测试。
6. **自愈边界**：只有 LanceDB 层/索引结构错误（meta 缺失/非法/不符、表缺失、表结构不符、非法行 id、delete/add/query/open 失败）触发「删整个 `index_dir` → 重建重跑一次」，embedder 槽保留；第二次仍失败 → `JobFailure::Job`。`load_model` 失败 → `Init`，不重试、不删目录。embed 失败/条数不符/维度不符 → `Job` 且不写索引。删目录失败 → `Job`。→ Task 3 测试。
7. **错误分类不串**：`run_job` 内 `store.all()` 失败 → `Job`；`worker::candidates` 内同样的读取失败也必须按 `Job` 更新状态（永远不写 `DISABLED_REASON`）。→ Task 3 + Task 4 `apply_outcome` 测试。
8. **状态机**：`apply_outcome` 只做四件子句；`Ok` 记 `Ready` 不清 `disabled`；`Job` 记 `Unavailable` 且不动 `disabled`；`Init` 记 `Unavailable` 并 `*disabled = Some(reason)`。`candidates` 在 `DISABLED_REASON` 有值时不再 spawn/send，直接把原因返回（不重复计失败）。→ Task 4 测试。
9. **线程与句柄**：`WORKER` 只在 `candidates` 取用；空闲 180 秒退出并清句柄（下次重建）；`send` 失败（线程已退出）→ 清句柄重建一次；`recv` 失败 → `Err("语义索引线程意外退出")` 并清句柄；线程 panic 不得波及调用线程。→ Task 4 代码审查 + 纯函数测试（真实线程路径在 Task 9 探针观察）。
10. **只读查询不写库**：语义检索只对 `index_dir` 建表/删改索引行，不触碰 `<vault>/memory/*.json`。→ Task 3 测试可断言检索前后记忆目录文件集合与字节不变。
11. **载荷闸门**：运行时检查 7 个文件；Build 闸门检查 11 个文件（7 + 3 份许可/声明 + `NOTICE.txt`）并校验许可/NOTICE 哈希与关键词。→ Task 7/8 脚本断言。
12. **锁文件**：Task 1 更新 `Cargo.lock` 后所有命令带 `--locked`，CI 也是 `--locked`。→ Task 1/9。
13. **隐私/遥测**：grep `ort::init|EnvironmentBuilder|TextEmbedding::(new|try_new)\b` 在 `src/` 只命中 `ort_environment` 的 `ort::init_from` 与 `FastEmbedder` 的 `try_new_from_user_defined`；ORT 初始化必须 `.with_telemetry(false)`；无 `TextEmbedding::try_new(` 下载路径。→ Task 4 验收命令。
14. **HTML 转义**：设置页语义状态文案经 `escape()` 输出到 `<p class="settings-info" id="memory-semantic">`，含 `<`、`"`、`&` 的原因不破页。→ Task 6 测试。

## 任务总览

| # | 任务 | 主要文件 | 依赖 |
|---|------|----------|------|
| 1 | 依赖与 `Store::vault_root()` | `Cargo.toml`、`Cargo.lock`、`src/memory.rs` | — |
| 2 | `memory_semantic` 纯函数与编排层 | `src/memory_semantic.rs`（新）、`src/main.rs` | 1 |
| 3 | `run_job` + LanceDB 索引对账/自愈 + 测试 | `src/memory_semantic.rs` | 2 |
| 4 | 后台线程、ORT/fastembed、`search`/`recall`/`status_text`、真实探针 | `src/memory_semantic.rs` | 3 |
| 5 | 接入 `chat.rs`（工具描述、引导语、自动召回） | `src/chat.rs` | 4 |
| 6 | 设置页状态行 + 测试字面量 | `src/design.rs`、`src/preferences.rs`、`src/main.rs` | 4 |
| 7 | 运行时获取脚本与许可证/NOTICE | `installer/Fetch-MemoryRuntime.ps1`、`installer/licenses/` | — |
| 8 | 打包、安装测试、CI、忽略与文档 | `installer/Build-Installer.ps1`、`installer/AI-Tool.nsi`、`installer/Test-Installer.ps1`、`.github/workflows/release.yml`、`.gitignore`、`README.md` | 7 |
| 9 | 全量回归、真实模型探针、发布构建、打包验收 | 无新代码（修复缺陷除外） | 1–8 |

---

## Task 1: 依赖与 `Store::vault_root()`

**Files:**
- Modify: `Cargo.toml`（`[dependencies]` 末尾）
- Modify: `Cargo.lock`（由 cargo 生成，不手改）
- Modify: `src/memory.rs`（`Store` 结构与 `open`，约 :312-316、:386-390；新增 `vault_root()` 与一个测试）

**Interfaces:**
- Consumes: 无。
- Produces: `memory::Store::vault_root(&self) -> &std::path::Path`，返回 `<vault>`（不是 `<vault>/memory`）；`Store` 字段变为 `{ dir: PathBuf, vault_root: PathBuf, device: String }`。

- [ ] **1.1 加依赖**：在 `Cargo.toml` 的 `[dependencies]` 段落末尾追加（缩进与现有行一致）：

```toml
lancedb = "0.42.1"
fastembed = { version = "8.1.2", default-features = false, features = ["ort-load-dynamic", "onig"] }
ort = { version = "=2.0.0-rc.15", default-features = false, features = ["load-dynamic"] }
```

  并把现有 `tokio = { version = "1", features = [...] }` 的 features 追加 `"rt-multi-thread"`（保留原有全部 feature）。

- [ ] **1.2 生成锁文件并确认版本**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo metadata --format-version 1 > /dev/null
grep -A1 -E '^name = "(lancedb|fastembed|ort)"$' Cargo.lock
```

  期望三个包分别解析为 `0.42.1`、`8.1.2`、`2.0.0-rc.15`。若解析失败（版本冲突），停下回报错误原文，不私自换版本。

- [ ] **1.3 改 `Store`**：`src/memory.rs` 中：

```rust
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    vault_root: PathBuf,
    device: String,
}

impl Store {
    pub fn open(vault_root: &Path) -> Result<Self, MemoryError> {
        let device = crate::vault::read_device(vault_root).map_err(io_error)?;
        Ok(Self { dir: vault_root.join("memory"), vault_root: vault_root.to_owned(), device })
    }

    /// 返回 `<vault>` 根目录（长期记忆 `<vault>/memory` 与语义索引 `<vault>/memory-index` 的共同父目录）。
    pub fn vault_root(&self) -> &std::path::Path {
        &self.vault_root
    }
```

  同步更新 `Store` 上方文档注释（现在是「各字段含义 + 索引目录也由它派生」）。全仓只有 `open` 构造 `Store`（测试 helper `store_with_device` 也走 `open`），无需改别处。

- [ ] **1.4 加测试**：在 `src/memory.rs` 的 `mod tests` 里加：

```rust
#[test]
fn store_exposes_vault_root() {
    let root = unique_temp_dir("store-vault-root"); // 复用该文件既有临时目录 helper 命名；若无则自建并 Drop 清理
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("device.json"), r#"{"id":"aaaa0001"}"#).unwrap();
    let store = Store::open(&root).unwrap();
    assert_eq!(store.vault_root(), root.as_path());
    assert_eq!(store.vault_root().join("memory"), store.dir);
    let _ = std::fs::remove_dir_all(&root);
}
```

  （若该文件测试里 `store.dir` 不可见，则省略第二条断言，只断言 `vault_root`。helper 名以文件现状为准，不要重命名既有 helper。）

- [ ] **1.5 验证**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked --no-run
cargo test --locked memory::tests
```

  期望：编译通过（依赖首次编译较慢，数分钟）；`memory::tests` 全部通过且含 `store_exposes_vault_root`。之后再确认 `git diff --stat Cargo.lock` 只有锁文件变化。

---

## Task 2: `memory_semantic` 纯函数与编排层（无 LanceDB、无线程、无模型）

**Files:**
- Create: `src/memory_semantic.rs`
- Modify: `src/main.rs`（`mod memory_sync;` 之后加一行 `mod memory_semantic;`，保持 CRLF）

**Interfaces:**
- Consumes: `crate::memory::{Memory, MemoryError, Kind, SCHEMA, tokens, search, RECALL_LIMIT, SEARCH_MAX_LIMIT, is_valid_id, Store}`。
- Produces（本任务新增，Task 3/4 继续用同一文件顶层）：

```rust
pub const MODEL_ID: &str = "bge-small-zh-v1.5-int8";
pub const MODEL_DIM: usize = 512;
pub const INDEX_SCHEMA: u32 = 1;
pub const INDEX_DIR: &str = "memory-index";
pub const INDEX_META: &str = "meta.json";
pub const INDEX_TABLE: &str = "memories";
pub const SEMANTIC_CANDIDATES: usize = 20;
pub const SEMANTIC_MIN_SIMILARITY: f32 = 0.40;
pub const RRF_K: f32 = 60.0;
pub const WORKER_IDLE: Duration = Duration::from_secs(180);
pub const STATUS_REASON_MAX_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub content_hash: String,
    pub similarity: f32,
}

/// 嵌入输入：正文，若有标签追加 "\n标签：" + tags.join("、")（顺序按存储顺序，不去重）。
pub(crate) fn embedding_input(memory: &Memory) -> String;

/// hex(sha256("memory-embed\0" + embedding_input(memory)))，小写 64 位。
pub(crate) fn content_hash(memory: &Memory) -> String;

/// 长度必须等于 MODEL_DIM；非有限值/零向量 → Err(String)。用 f64 累加。
pub(crate) fn normalize(vector: &[f32]) -> Result<Vec<f32>, String>;

/// 1 - distance / 2，clamp 到 [-1.0, 1.0]；非有限 distance → 0.0。
pub(crate) fn similarity_from_distance(distance: f32) -> f32;

pub(crate) fn hybrid_rank(
    memories: &[Memory],
    query: &str,
    semantic: Option<&[Candidate]>,
    limit: usize,
) -> Vec<Memory>;

fn search_with(
    list: Vec<Memory>,
    query: &str,
    limit: usize,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>,
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,
) -> Result<Vec<Memory>, MemoryError>;

fn recall_with(
    list: Vec<Memory>,
    query: &str,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>,
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,
) -> Result<Vec<Memory>, MemoryError>;
```

  本任务不写 `search`/`recall`/`status_text`/worker（Task 4）；`memory_semantic.rs` 暂不引用 LanceDB 与 fastembed（避免 Task 2 编译依赖重）。

- [ ] **2.1 先写失败测试**：在 `src/memory_semantic.rs` 末尾建 `#[cfg(test)] mod tests`，包含 helper 与下列测试（全部先写、先跑，见 RED）。helper：

```rust
use super::*;
use std::cell::Cell;

fn memory(id: &str, text: &str, tags: &[&str], updated_at: u64) -> Memory {
    Memory {
        schema: memory::SCHEMA,
        id: id.to_owned(),
        kind: memory::Kind::Note,
        text: text.to_owned(),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        source: None,
        created_at: 1,
        updated_at,
        revision: 1,
        device: "aaaa0001".to_owned(),
        deleted: false,
    }
}

fn candidate_for(memory: &Memory, similarity: f32) -> Candidate {
    Candidate { id: memory.id.clone(), content_hash: content_hash(memory), similarity }
}
```

  ID 用合法格式 `m-00000000000a` 这类 12 位十六进制。

  测试清单（名字即断言要点）：

  | 测试名 | 断言 |
  |--------|------|
  | `embedding_input_appends_tags_after_text` | 无标签 → 等于 `text`；标签 `["Rust","偏好"]` → `"正文\n标签：Rust、偏好"`；有标签但空串也要出现分隔符（按实现 `if !tags.is_empty()` 才追加；用空 `tags: []` 覆盖不追加分支）。 |
  | `content_hash_is_lowercase_sha256_of_embedding_input` | 64 字符、全 `[0-9a-f]`、稳定；标签不同的两条 hash 不同；正文相同但 tags 顺序不同 → hash 不同；与手算 `"memory-embed\0"+input` 的 sha256 一致（用现有 `sha2` + 手写 hex）。 |
  | `normalize_scales_to_unit_length_and_rejects_bad_vectors` | `[3.0,4.0, 0.0*510]` → 前两维 0.6/0.8（1e-6）；`[1e38, 1e38, 0*510]` 得 ≈0.7071 而非 NaN；全零 → `Err`；含 `f32::NAN` / `INFINITY` → `Err`；长度 511 → `Err`。 |
  | `similarity_from_distance_maps_and_clamps` | 0.0→1.0；2.0→0.0；3.0→-0.5；100.0→-1.0；`f32::NAN`→0.0；结果恒在 [-1,1] 且有限。 |
  | `hybrid_rank_without_semantic_matches_literal_search_exactly` | 对 `queries = ["Rust", "记忆 检索", "，。", ""]` 与 `limits = [0, 1, 5, 20, 100]` 逐一 `assert_eq!(hybrid_rank(&list, q, None, l), memory::search(&list, q, l))`；`semantic = Some(&[])` 时（非空 query）也必须包含全部字面命中且顺序不变（score 全相等 → 退化为 updated_at 降序、id 升序），用下条 tie-break 测试验证顺序。 |
  | `hybrid_rank_applies_rrf_to_literal_and_semantic_ranks` | 构造：A 只在字面排第 1 且不在语义候选；B 在字面排第 2 且语义排第 1；C 只在语义排第 2。手算 `scores`：A=1/61，B=1/62+1/61，C=1/62 → 顺序 B、A、C。逐条 `assert_eq!(ids, ...)`。 |
  | `hybrid_rank_accepts_semantic_candidates_below_the_floor` | 单个 memory 既非字面命中，候选 similarity=0.05（<0.40）→ 仍返回该条（引擎不再过滤）。 |
  | `hybrid_rank_drops_unbacked_and_stale_candidates` | 候选中 (a) id 不在 memories、(b) id 对应 `deleted=true`、(c) `content_hash` 与现记录不符、(d) similarity 为 NaN、(e) infinity：全部被丢弃；若某条同时是字面命中，仍按字面名次出现一次。 |
  | `hybrid_rank_dedupes_semantic_ids_and_keeps_highest` | 同一 id 给两次候选 similarity 0.5 与 0.9：只占一个语义名次（另一个记忆按第 2 个语义名次算分）；可用 C 只在语义：同 id 给 0.2、0.9，C 给 0.8 → 顺序为「同 id（0.9）」、「C（0.8）」；若重复计数则分数不同；直接手算 RRF 断言顺序。 |
  | `hybrid_rank_breaks_rrf_ties_by_updated_at_then_id` | 两条记忆 X、Y 字面名次互换且语义名次互换使分数相等 → updated_at 大者在前；updated_at 相同 → id 字典序小者在前。 |
  | `hybrid_rank_clamps_limit_and_never_repeats_entries` | `limit=0` 返回 1 条（limit clamp 1..20）；`limit=100` 最多 20 条；返回 id 集合无重复；返回的都是未删除记录。 |
  | `search_with_uses_fresh_list_when_semantic_succeeds` | 预读列表里 A 正文旧；`reread` 返回的新列表 A 正文已更新并新增 B；候选针对新列表生成 → 结果正文为新，`reread` 计数 1，候选闭包计数 1，`fresh` 的 B 若在语义候选里也出现。 |
  | `search_with_falls_back_to_prefetched_list_without_rereading` | 候选闭包返回 `Err("炸了")`；`reread` 闭包内 `panic!("不应 reread")`；结果 `== memory::search(&list, "Rust", 5)`。 |
  | `search_with_empty_tokens_skips_both_closures` | query `"，，。"`（tokens 空），list 非空；两个闭包都 `panic!`；结果 `== memory::search(&list, query, 3)`。 |
  | `search_with_empty_list_returns_empty_without_candidates` | list 空、query `"Rust"`；候选闭包 `panic!`、reread `panic!`；结果空。 |
  | `search_with_propagates_reread_error` | 候选 Ok；reread `Err(MemoryError::Io("盘坏了".into()))`（变体按 `memory::MemoryError` 实际定义）；返回同错（用 `matches!`）。 |
  | `search_with_clamps_limit_before_literal` | `limit=0` 返回 1 条；`limit=999` 最多 20 条（候选 Err 走字面路径）。 |
  | `recall_with_falls_back_to_pure_literal_ranking` | 候选 Err、reread panic；结果 `== hybrid_rank(&list, "Rust", None, memory::RECALL_LIMIT)`。 |
  | `recall_with_uses_fresh_list_on_success` | 候选 Ok、reread 返回新列表；结果 `== hybrid_rank(&fresh, ..., Some(&cands), memory::RECALL_LIMIT)` 且 reread 计数 1。 |
  | `recall_with_short_circuits` | 空 token query → `Ok(vec![])` 且两闭包 panic；空 list → `Ok(vec![])` 且两闭包 panic。 |
  | `recall_with_propagates_reread_error` | 同 search 版本。 |

- [ ] **2.2 运行测试确认 RED**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic
```

  此时模块只有常量/结构体声明与 `unimplemented!()` 桩（或 `todo!()`），编译通过但测试失败（非「找不到测试」）。若模块还不存在测试入口，先建 `mod memory_semantic;` 与桩再跑。

- [ ] **2.3 实现纯函数**：

```rust
pub(crate) fn embedding_input(memory: &Memory) -> String {
    let mut out = memory.text.clone();
    if !memory.tags.is_empty() {
        out.push_str("\n标签：");
        out.push_str(&memory.tags.join("、"));
    }
    out
}

pub(crate) fn content_hash(memory: &Memory) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"memory-embed\0");
    hasher.update(embedding_input(memory).as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}
```

  `normalize`：`vector.len() != MODEL_DIM` → `Err(format!("嵌入维度不符：期望 {MODEL_DIM}，实际 {}", vector.len()))`；遍历检查 `!x.is_finite()` → Err；`sum: f64 = vector.iter().map(|x| (*x as f64) * (*x as f64)).sum()`；`if !(sum > 0.0) || !sum.is_finite()` → Err；`let norm = sum.sqrt(); Ok(vector.iter().map(|x| (*x as f64 / norm) as f32).collect())`。

  `similarity_from_distance`：`let value = 1.0 - distance / 2.0; if value.is_finite() { value.clamp(-1.0, 1.0) } else { 0.0 }`。

  `hybrid_rank` 算法（逐条按 Review Focus 1–3）：

```rust
pub(crate) fn hybrid_rank(memories: &[Memory], query: &str, semantic: Option<&[Candidate]>, limit: usize) -> Vec<Memory> {
    use std::collections::HashMap;
    let limit = limit.clamp(1, memory::SEARCH_MAX_LIMIT);
    let terms = memory::tokens(query);
    let Some(candidates) = semantic.filter(|_| !terms.is_empty()) else {
        return memory::search(memories, query, limit);
    };
    let live: HashMap<&str, &Memory> = memories.iter().filter(|m| !m.deleted).map(|m| (m.id.as_str(), m)).collect();
    // 语义候选对账：只认现存未删除、hash 与内容一致的记录；同 id 取最高分；丢弃非有限值。
    let mut best: HashMap<&str, f32> = HashMap::new();
    for candidate in candidates {
        if !candidate.similarity.is_finite() { continue; }
        let Some(memory) = live.get(candidate.id.as_str()) else { continue; };
        if content_hash(memory) != candidate.content_hash { continue; }
        let entry = best.entry(candidate.id.as_str()).or_insert(f32::NEG_INFINITY);
        if candidate.similarity > *entry { *entry = candidate.similarity; }
    }
    let mut semantic_order: Vec<(&str, f32)> = best.into_iter().collect();
    semantic_order.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut scores: HashMap<&str, f32> = HashMap::new();
    for (index, memory) in memory::search(memories, query, memory::SEARCH_MAX_LIMIT).iter().enumerate() {
        *scores.entry(memory.id.as_str()).or_insert(0.0) += 1.0 / (RRF_K + index as f32 + 1.0);
    }
    for (index, (id, _)) in semantic_order.iter().take(SEMANTIC_CANDIDATES).enumerate() {
        *scores.entry(id).or_insert(0.0) += 1.0 / (RRF_K + index as f32 + 1.0);
    }
    let mut ranked: Vec<&Memory> = memories.iter().filter(|m| !m.deleted && scores.contains_key(m.id.as_str())).collect();
    ranked.sort_by(|a, b| {
        scores[b.id.as_str()].total_cmp(&scores[a.id.as_str()])
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    ranked.into_iter().take(limit).cloned().collect()
}
```

  注意：`memory::search(memories, query, SEARCH_MAX_LIMIT)` 自己会过滤 tokens 为空与 deleted；这里已提前排除 tokens 空。字面名次最多 20 条（`SEARCH_MAX_LIMIT` 即 20），语义名次 `take(20)`，与设计一致。

  `search_with` / `recall_with`：

```rust
fn search_with(list: Vec<Memory>, query: &str, limit: usize, candidates: impl FnOnce() -> Result<Vec<Candidate>, String>, reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>) -> Result<Vec<Memory>, MemoryError> {
    let limit = limit.clamp(1, memory::SEARCH_MAX_LIMIT);
    if memory::tokens(query).is_empty() {
        return Ok(memory::search(&list, query, limit));
    }
    if list.is_empty() {
        return Ok(Vec::new());
    }
    match candidates() {
        Ok(found) => {
            let fresh = reread()?;
            Ok(hybrid_rank(&fresh, query, Some(&found), limit))
        }
        Err(_) => Ok(memory::search(&list, query, limit)),
    }
}

fn recall_with(list: Vec<Memory>, query: &str, candidates: impl FnOnce() -> Result<Vec<Candidate>, String>, reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>) -> Result<Vec<Memory>, MemoryError> {
    if memory::tokens(query).is_empty() {
        return Ok(Vec::new());
    }
    if list.is_empty() {
        return Ok(Vec::new());
    }
    match candidates() {
        Ok(found) => {
            let fresh = reread()?;
            Ok(hybrid_rank(&fresh, query, Some(&found), memory::RECALL_LIMIT))
        }
        Err(_) => Ok(hybrid_rank(&list, query, None, memory::RECALL_LIMIT)),
    }
}
```

- [ ] **2.4 运行测试确认 GREEN** 并查看有无 warning：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic
```

  期望全部通过、0 failed。此时会出现 `search_with` 等「当前未被非测试代码调用」的 dead_code 警告（Task 4 会消除）；若 crate 设置了 `deny(warnings)`（当前没有），不要用 `#[allow]` 掩盖，直接进入 Task 4。

---

## Task 3: `run_job` + LanceDB 索引对账与自愈

**Files:**
- Modify: `src/memory_semantic.rs`（文件顶部加 `use`，新增 `Embedder`、`JobFailure`、`Row`、`table_schema`、`run_job`、`attempt` 与测试 helper/测试；Task 2 的纯函数不动）

**Interfaces:**
- Consumes: `memory::{Memory, Store, is_valid_id, embedding_input, content_hash, normalize, similarity_from_distance, Candidate, MODEL_DIM, INDEX_*, SEMANTIC_*, SEMANTIC_MIN_SIMILARITY}`；`lancedb::arrow::{arrow_array, arrow_schema}`、`lancedb::query::{ExecutableQuery, QueryBase, Select}`、`lancedb::connection::Connection`、`lancedb::Table`、`futures::TryStreamExt`。
- Produces（供 Task 4 与测试）：

```rust
pub(crate) trait Embedder {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
}

#[derive(Debug)]
pub(crate) enum JobFailure {
    /// 运行时/模型加载失败：调用方应永久禁用语义检索。
    Init(String),
    /// 本次作业失败：可稍后重试。
    Job(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub revision: i64,
    pub updated_at: i64,
    pub device: String,
    pub content_hash: String,
}

pub(crate) fn run_job(
    rt: &tokio::runtime::Runtime,
    index_dir: &Path,
    store: &memory::Store,
    query: &str,
    embedder: &mut Option<Box<dyn Embedder>>,
    load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>,
) -> Result<Vec<Candidate>, JobFailure>;
```

  内部（`fn`/`pub(crate) fn`，测试可复用）：

```rust
type RowMap = std::collections::BTreeMap<String, Row>;

fn row_of(memory: &Memory) -> Option<Row>;            // revision/updated_at 经 i64::try_from；溢出 → None
fn table_schema() -> SchemaRef;                        // id Utf8、revision Int64、updated_at Int64、device Utf8、content_hash Utf8、vector FixedSizeList(Float32, 512)，均 nullable=false
fn schema_matches(schema: &Schema) -> bool;            // 按列名+类型逐个核对上表（忽略 nullability 与 metadata）
fn meta_json() -> String;                              // {"schema":1,"model":"bge-small-zh-v1.5-int8","dim":512}
fn build_batch(ids: &[String], want: &RowMap, vectors: &[Vec<f32>]) -> Result<RecordBatch, String>;
enum Failure { Init(String), Job(String), Index(String) }

async fn attempt(
    index_dir: &Path,
    records: &[Memory],
    want: &RowMap,
    query: &str,
    embedder: &mut Option<Box<dyn Embedder>>,
    load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>,
) -> Result<Vec<Candidate>, Failure>;
```

  **权威 API 写法（本机源码核对过，照用，不要凭记忆改签名）：**

```rust
use futures::TryStreamExt;
use lancedb::arrow::arrow_array::types::Float32Type;
use lancedb::arrow::arrow_array::{FixedSizeListArray, Float32Array, Int64Array, RecordBatch, StringArray};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema, SchemaRef};
use lancedb::connection::Connection;
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use lancedb::Table;
use std::sync::Arc;
```

  - 连接：`let uri = index_dir.to_string_lossy().replace('\\', "/"); let db: Connection = lancedb::connect(&uri).execute().await.map_err(lance)?;`（spike 同款；Windows 反斜杠必须换成正斜杠）。
  - 建表：`db.create_empty_table(INDEX_TABLE, table_schema()).execute().await` → `Table`（`execute()` 返回 `Result<Table>`）。
  - 列存在性：`db.table_names().execute().await` → `Vec<String>`。
  - 开表：`db.open_table(INDEX_TABLE).execute().await`；表结构：`table.schema().await` → `SchemaRef`。
  - 全表扫描（只取 5 列）：`table.query().select(Select::Columns(vec!["id".into(), "revision".into(), "updated_at".into(), "device".into(), "content_hash".into()])).execute().await.map_err(lance)?.try_collect::<Vec<RecordBatch>>().await.map_err(lance)?`。每个 batch 用 `column_by_name("id")` + `as_any().downcast_ref::<StringArray>()`（`revision`/`updated_at` 用 `Int64Array`）读值。
  - 加行：`table.add(batch).execute().await.map_err(lance)?`（`batch: RecordBatch`；spike 是 `tbl.add(record_batch(...)).execute().await`）。
  - 删行：`table.delete(format!("id = '{id}'")).await.map_err(lance)?`（无 `execute()`，返回 `DeleteResult`；`id` 已通过 `memory::is_valid_id` 才可拼入）。
  - 向量查询：`table.query().limit(SEMANTIC_CANDIDATES).nearest_to(query_vector.as_slice()).map_err(lance)?.execute().await.map_err(lance)?.try_collect::<Vec<RecordBatch>>().await.map_err(lance)?`；列 `id`（StringArray）、`content_hash`（StringArray）、`_distance`（Float32Array）。
  - 行数（测试/探针用）：`table.count_rows(None).await` → `usize`。
  - RecordBatch 构造（spike 同款）：`FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(vectors.iter().map(|v| Some(v.iter().map(|x| Some(*x)).collect::<Vec<_>>())).map(Some).collect::<Vec<_>>().into_iter(), MODEL_DIM as i32)`；`RecordBatch::try_new(schema, vec![Arc::new(StringArray::from(...)), Arc::new(Int64Array::from(...)), ..., Arc::new(list_array)])`，列顺序必须与 `table_schema()` 一致：`id, revision, updated_at, device, content_hash, vector`。
  - `lance = |error: lancedb::Error| Failure::Index(error.to_string())`（测试 helper 可另写 `fn lance_string(e) -> String`）。

- [ ] **3.1 先写失败测试**：在 `src/memory_semantic.rs` 的 `mod tests` 追加 helper 与下表测试，先让它们编译通过并失败（`todo!()` 桩）。

  helper（全部放 `mod tests`）：

```rust
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ai-tool-mem-{tag}-{}-{}", std::process::id(), NEXT_DIR.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn vault(tag: &str) -> PathBuf {
    let root = temp_root(tag);
    std::fs::write(root.join("device.json"), r#"{"id":"aaaa0001"}"#).unwrap();
    root
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

/// 记录每次 embed 调用的输入；vectors(text) 给出该文本的向量（可返回 Err / 任意长度）。
struct FakeEmbedder {
    vectors: Box<dyn FnMut(&str) -> Result<Vec<f32>, String>>,
    log: Rc<RefCell<Vec<Vec<String>>>>,
}

impl Embedder for FakeEmbedder {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.log.borrow_mut().push(texts.to_vec());
        texts.iter().map(|text| (self.vectors)(text)).collect()
    }
}

fn log() -> Rc<RefCell<Vec<Vec<String>>>> { Rc::new(RefCell::new(Vec::new())) }

fn unit(index: usize) -> Vec<f32> { // 第 index 维为 1，其余 0
    let mut v = vec![0.0f32; MODEL_DIM];
    v[index] = 1.0;
    v
}

/// 建好 vault + Store；返回 (root, store)。
fn store_with(tag: &str) -> (PathBuf, memory::Store) {
    let root = vault(tag);
    let store = memory::Store::open(&root).unwrap();
    (root, store)
}

/// 读出索引现存行（只读，给断言用）。
fn index_rows(rt: &tokio::runtime::Runtime, index_dir: &Path) -> BTreeMap<String, (i64, i64, String, String)> {
    rt.block_on(async {
        let db = lancedb::connect(&index_dir.to_string_lossy().replace('\\', "/")).execute().await.unwrap();
        let table = db.open_table(INDEX_TABLE).execute().await.unwrap();
        let batches: Vec<RecordBatch> = table.query().select(Select::Columns(vec!["id".into(), "revision".into(), "updated_at".into(), "device".into(), "content_hash".into()])).execute().await.unwrap().try_collect().await.unwrap();
        let mut out = BTreeMap::new();
        for batch in batches {
            let ids = batch.column_by_name("id").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
            let revisions = batch.column_by_name("revision").unwrap().as_any().downcast_ref::<Int64Array>().unwrap();
            let updated = batch.column_by_name("updated_at").unwrap().as_any().downcast_ref::<Int64Array>().unwrap();
            let devices = batch.column_by_name("device").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
            let hashes = batch.column_by_name("content_hash").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
            for i in 0..batch.num_rows() {
                out.insert(ids.value(i).to_owned(), (revisions.value(i), updated.value(i), devices.value(i).to_owned(), hashes.value(i).to_owned()));
            }
        }
        out
    })
}

fn index_count(rt: &tokio::runtime::Runtime, index_dir: &Path) -> usize {
    rt.block_on(async {
        let db = lancedb::connect(&index_dir.to_string_lossy().replace('\\', "/")).execute().await.unwrap();
        let table = db.open_table(INDEX_TABLE).execute().await.unwrap();
        table.count_rows(None).await.unwrap()
    })
}
```

  测试数据的真实 `Store` 签名（`src/memory.rs`，已核对；**id 由 `create` 生成，不能自选**，用返回值的 `id`）：

```rust
pub fn create(&self, kind: Kind, text: &str, tags: &[String], source: Option<Source>, at: u64) -> Result<Memory, MemoryError>;
pub fn update(&self, id: &str, kind: Option<Kind>, text: &str, tags: Option<&[String]>, at: u64) -> Result<Memory, MemoryError>;
pub fn delete(&self, id: &str, at: u64) -> Result<Memory, MemoryError>;
pub fn clear_all(&self, at: u64) -> Result<usize, MemoryError>;
```

  例：`let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();`；`store.update(&b.id, None, "新正文", None, 2_000).unwrap();`；`store.delete(&c.id, 3_000).unwrap();`。时间戳 `at` 用互不相同的常量（例如 1_000、2_000…）确保 `updated_at` 变化；`row_of` 的期望值从最新 `store.list()` 的记录计算，不手写 id/hash。不要依赖 `create` 生成 id 的排序规律，embed 日志断言一律从记录构造期望：`let mut expected: Vec<(String, String)> = memories.iter().map(|m| (m.id.clone(), embedding_input(m))).collect(); expected.sort();` 再与日志比对。

  测试清单（名称以 `run_job_` 开头的放本任务，全部用 `FakeEmbedder` + 真实 LanceDB 临时目录）：

  | 测试名 | 场景与断言 |
  |--------|-----------|
  | `run_job_with_empty_tokens_touches_nothing` | query = `"，。"`；`load_model` 闭包 `panic!("不应加载模型")`；`run_job` 返回 `Ok(vec![])`；`<root>/memory-index` 不存在；embedder 槽仍为 None。 |
  | `run_job_on_empty_store_does_not_load_model` | 空 vault、query `"帮我找"`；`load_model` 计数 0；返回 `Ok(vec![])`；索引行数 0。 |
  | `run_job_embeds_missing_rows_and_returns_filtered_nearest` | 建 3 条：A 正文含「前端用深色主题」、B「后端用 Rust」、C「编辑器是 VS Code」。FakeEmbedder：含「深色主题」→ `unit(0)`，含「Rust」→ `unit(1)`，其余 → `unit(2)`；query `"暗色模式"` → 归一化后的 `[0.99, 0.14, 0·…]`（≈单位向量）。`run_job` → `Ok`，候选恰好 1 条：id=A、`similarity ≈ 0.99`（容差 1e-3，按 `1 - 2*(1-0.99)/2` 实算，即 `1 - distance/2`；建议直接令 query 向量为 `[1,0,0,…]` 得 similarity=1.0，再另用 `[0.99,0.14,…]` 算容差更稳）；`content_hash` 等于 `content_hash(A)`；索引行数 3；每行 `(revision, updated_at, device, content_hash)` 与 `row_of(memory)` 相等；embed 日志第一次调用恰好是 3 条按 id 升序的 `embedding_input`，最后一次是 `[query]`。 |
  | `run_job_then_update_reembeds_only_changed_memory` | 建 2 条 → 跑一次 → `store.update(id, ...)` 改其中一条正文 → 再跑。断言：第二次运行的 embed 调用（除查询外的增量调用）只包含该条的 `embedding_input(新)`；索引行数仍 2；该行 hash/updated_at/revision 等于更新后记录；查询结果命中新正文对应向量。 |
  | `run_job_then_delete_removes_row_without_embedding` | 建 2 条 → 跑 → `store.delete(id_1)` → 再跑：`index_rows` 只剩 id_2；本次 embed 日志只有查询那一次（`[query]`），没有增量嵌入。 |
  | `run_job_after_clear_all_returns_empty_and_keeps_loader_untouched` | 建 2 条 → 跑（load_model 计数 1）→ `store.clear_all()` → 再跑：返回 `Ok(vec![])`；索引行数 0；load_model 计数仍为 1；embedder 槽仍 Some。 |
  | `run_job_self_heals_invalid_or_mismatched_meta` | 循环 5 种前缀状态：(a) `index_dir` 是空目录（无 meta）；(b) meta 为 `"{oops"`；(c) `{"schema":2,"model":"bge-small-zh-v1.5-int8","dim":512}`；(d) `{"schema":1,"model":"other","dim":512}`；(e) `{"schema":1,"model":"bge-small-zh-v1.5-int8","dim":256}`。每种：新建 2 条 vault、写坏 meta、`run_job` → `Ok` 且索引行数 2、读 `index_dir.join(INDEX_META)` 并用 `serde_json::from_str::<serde_json::Value>` 解析后等于 `serde_json::json!({"schema":1,"model":"bge-small-zh-v1.5-int8","dim":512})`（不要断言整串相等，字段顺序不保证）；embed 日志包含 2 条输入（重建）。每次用全新临时目录，断言后清理。 |
  | `run_job_self_heals_missing_table_or_wrong_schema` | (a) 写合法 meta 但不建表 → `run_job` `Ok`、行数 2、test helper 重新 `open_table` 能读到 2 行；(b) 写合法 meta 后用 lancedb 建一个 `memories` 表但 schema 是错的（只有 `id: Utf8` 一列）→ `run_job` `Ok`、行数 2、行内容与 `row_of` 一致。 |
  | `run_job_index_dir_occupied_by_file_is_job_failure` | 在 `<root>/memory-index` 位置写一个普通文件；`run_job` 返回 `Err(JobFailure::Job(_))`（`matches!` 且消息非空）；load_model 计数 0；索引目录仍是那个文件（未被破坏性删除成目录）。 |
  | `run_job_embed_failures_are_job_failures_and_write_nothing` | 三小例：(a) 嵌入闭包第 1 条返回 `Err("模型炸了")`；(b) 只返回 1 个向量（2 条 missing）；(c) 返回长度 511 的向量。每种：`run_job` → `Err(JobFailure::Job(_))`；索引行数 0（未写入）；随后把 embedder 换成正常实现重跑成功、行数 2。 |
  | `run_job_load_model_failure_is_init_and_not_retried` | 2 条 missing，`load_model` 返回 `Err("缺模型")`：`run_job` → `Err(JobFailure::Init(msg))` 且 `msg == "缺模型"`；load_model 计数恰好 1；embedder 槽仍 None；`index_dir` 仍存在（不删目录）；索引行数 0。 |
  | `run_job_keeps_embedder_slot_across_partial_failure` | FakeEmbedder 首次 `embed` 调用返回 `Err`（用 `Rc<Cell<bool>>` 首调失败），之后正常。第一次 `run_job` → `Err(Job(_))`；第二次 `run_job` 传同一个 embedder 槽与同一个 load_model：`Ok`；load_model 计数仍 1；索引行数 2；第三次 `run_job`（无变更）不再出现 missing 输入，日志最后一次为 `[query]`。 |
  | `run_job_replaces_row_with_same_id_but_different_hash` | 先正常跑 2 条 → 用 test helper 向 `memories` 表追加一条非法行：id 同 id_1，revision/updated_at/device 与 `row_of` 相同但 content_hash 为 `"0".repeat(64)`，向量为 `unit(5)` → 再跑 `run_job`：索引行数仍 2；id_1 的 hash 恢复为 `content_hash(id_1)`；embed 增量日志包含 `embedding_input(id_1)`（被删后重嵌）；查询结果中不出现向量 5 的残留（若语义候选会命中 unit(5) 的旧行则说明未删干净）。 |
  | `run_job_is_read_only_on_memory_files` | 建 2 条 → 记录 `<root>/memory` 下所有文件路径与字节（BTreeMap<PathBuf, Vec<u8>>）→ 跑 `run_job` 两次（含查询）→ 断言该目录文件集合与字节完全不变。 |
  | `run_job_does_not_hardcode_cwd_and_supports_relative_paths` | 可选加固：把 `index_dir` 传成含空格与中文的绝对临时目录（如 `.../记忆 索引/memory-index`），`run_job` 成功且行数正确。 |

  「条数不符」用例不能靠 `FakeEmbedder`（它按输入逐条映射，条数恒等）：在该测试里单独写一个 `struct ShortEmbedder(usize);` 实现 `Embedder`，`embed` 忽略输入、返回 `vec![unit(0); self.0]`（`ShortEmbedder(1)` 对 2 条 missing 即条数不符）；维度不符用例让 `FakeEmbedder` 对目标文本返回 `vec![0.0f32; MODEL_DIM - 1]`。

  说明：「追加非法行」helper 用与实现相同的 `build_batch` + `table_schema()`（测试在 `mod tests` 内可直接 `use super::*` 调用私有项），先 `db.open_table`，再 `table.add(batch).execute().await.unwrap()`。若向已存在同 id 的行追加后 LanceDB 允许重复 id（预期允许），此测试才成立；若 LanceDB 报主键冲突，改用其 `merge_insert` 或改为「手动建表时直接写入错误行」的方式，保持断言不变，并在回报中说明实际做法。

  每个测试结尾清理：`let _ = std::fs::remove_dir_all(&root);`（vault 根）。helper 中的 `index_dir` 一律 `root.join(INDEX_DIR)`。

- [ ] **3.2 确认 RED**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=/c/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic::tests::run_job
```

  期望：编译通过、测试以 `todo!()`/断言失败（不是 0 tests，不是编译错误）。

- [ ] **3.3 实现 `run_job`（同步入口 + 自愈）**：

```rust
pub(crate) fn run_job(
    rt: &tokio::runtime::Runtime,
    index_dir: &Path,
    store: &memory::Store,
    query: &str,
    embedder: &mut Option<Box<dyn Embedder>>,
    load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>,
) -> Result<Vec<Candidate>, JobFailure> {
    // 0. 空查询：不读库、不建表、不加载模型。
    if memory::tokens(query).is_empty() {
        return Ok(Vec::new());
    }
    // 1. 重读全部记录（含墓碑），构造 want。
    let records = store.all().map_err(|error| JobFailure::Job(format!("读取全部记忆失败：{error}")))?;
    let mut want: RowMap = BTreeMap::new();
    for memory in records.iter().filter(|memory| !memory.deleted) {
        if let Some(row) = row_of(memory) {
            want.insert(memory.id.clone(), row);
        }
    }
    // 2. 尝试；遇到 Failure::Index 才自愈（删整个 index_dir 后重建重跑一次），embedder 槽保留。
    let mut once = |embedder: &mut Option<Box<dyn Embedder>>| {
        rt.block_on(attempt(index_dir, &records, &want, query, embedder, load_model))
    };
    match once(embedder) {
        Ok(candidates) => Ok(candidates),
        Err(Failure::Index(_first)) => {
            match std::fs::remove_dir_all(index_dir) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(JobFailure::Job(format!("无法重建语义索引：{error}"))),
            }
            match once(embedder) {
                Ok(candidates) => Ok(candidates),
                Err(Failure::Index(second)) => Err(JobFailure::Job(second)),
                Err(Failure::Job(message)) => Err(JobFailure::Job(message)),
                Err(Failure::Init(message)) => Err(JobFailure::Init(message)),
            }
        }
        Err(Failure::Job(message)) => Err(JobFailure::Job(message)),
        Err(Failure::Init(message)) => Err(JobFailure::Init(message)),
    }
}
```

  注意闭包 `once` 捕获 `load_model: &mut dyn FnMut`：`&mut dyn FnMut` 本身不可复制，闭包里 `load_model(...)` 直接调用即可（`FnMut` 闭包持有 `&mut &mut dyn FnMut` 是允许的）；若借用检查器不接受，写成本地 `fn try_once(...)` 自由函数传参，语义不变。

  `row_of`：

```rust
fn row_of(memory: &Memory) -> Option<Row> {
    Some(Row {
        revision: i64::try_from(memory.revision).ok()?,
        updated_at: i64::try_from(memory.updated_at).ok()?,
        device: memory.device.clone(),
        content_hash: content_hash(memory),
    })
}
```

- [ ] **3.4 实现 `attempt`（async）**，顺序严格按设计 §4.1/§4.4/§4.5/§4.7：

```rust
async fn attempt(index_dir: &Path, records: &[Memory], want: &RowMap, query: &str,
                 embedder: &mut Option<Box<dyn Embedder>>,
                 load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>) -> Result<Vec<Candidate>, Failure> {
    // A. 目录与 meta：缺 → 建；存在但非法/字段不符 → Failure::Index（由 run_job 删目录重建）。
    let meta_path = index_dir.join(INDEX_META);
    match std::fs::read_to_string(&meta_path) {
        Ok(text) => {
            #[derive(serde::Deserialize)]
            struct Meta { schema: u32, model: String, dim: usize }
            let meta: Option<Meta> = serde_json::from_str(&text).ok();
            match meta {
                Some(meta) if meta.schema == INDEX_SCHEMA && meta.model == MODEL_ID && meta.dim == MODEL_DIM => {}
                _ => return Err(Failure::Index(format!("语义索引 meta 不符：{meta_path:?}"))),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // 区分「目录存在但 meta 不存在」与「目录不存在」：两者都走「新建」路径，但若目录路径本身不是目录，后续 create_dir_all 会失败 → Job。
        }
        Err(error) => return Err(Failure::Index(format!("无法读取语义索引 meta：{error}"))),
    }
    let meta_missing = !meta_path.is_file();
    if meta_missing {
        std::fs::create_dir_all(index_dir).map_err(|error| Failure::Job(format!("无法创建语义索引目录：{error}")))?;
        std::fs::write(&meta_path, meta_json()).map_err(|error| Failure::Job(format!("无法写入语义索引 meta：{error}")))?;
    }
    // B. 连接、开/建表、校验结构。
    let uri = index_dir.to_string_lossy().replace('\\', "/");
    let db: Connection = lancedb::connect(&uri).execute().await.map_err(lance)?;
    let names = db.table_names().execute().await.map_err(lance)?;
    let table: Table = if names.iter().any(|name| name == INDEX_TABLE) {
        let table = db.open_table(INDEX_TABLE).execute().await.map_err(lance)?;
        let schema = table.schema().await.map_err(lance)?;
        if !schema_matches(&schema) {
            return Err(Failure::Index("语义索引表结构不符".to_owned()));
        }
        table
    } else {
        db.create_empty_table(INDEX_TABLE, table_schema()).execute().await.map_err(lance)?
    };
    // C. 扫描现有行（只读）。非法 id → Index（整表重建）。
    let batches: Vec<RecordBatch> = table.query()
        .select(Select::Columns(vec!["id".into(), "revision".into(), "updated_at".into(), "device".into(), "content_hash".into()]))
        .execute().await.map_err(lance)?.try_collect().await.map_err(lance)?;
    let mut existing: HashMap<String, Row> = HashMap::new();
    for batch in &batches {
        // 读列；先取 id 校验 memory::is_valid_id，不合法 → return Err(Failure::Index("语义索引行 id 非法".to_owned()))
        // existing.insert(id, Row { revision, updated_at, device, content_hash })（同 id 重复行：后写覆盖先写，后续按「四元组不全等」删整 id）
    }
    // D. 删陈旧行（id 不在 want，或四元组不全等）。stale 排序后逐个 delete 谓词。
    // E. 计算 missing：want 中 existing.get(id) != Some(row) 的 id，按 BTreeMap 顺序（id 升序）。
    // F. want 为空 → return Ok(Vec::new())（不加载模型、不嵌查询）。
    // G. 需要嵌入（want 非空）→ if embedder.is_none() { *embedder = Some(load_model().map_err(Failure::Init)?); }
    //    let model: &mut Box<dyn Embedder> = embedder.as_mut().expect("已加载");
    // H. missing 非空 → inputs = missing.iter().map(|id| embedding_input(records.iter().find(|m| &m.id == id).expect("want 来自 records"))).collect();
    //    vectors = model.embed(&inputs).map_err(|e| Failure::Job(format!("本地嵌入失败：{e}")))?;
    //    vectors.len() == inputs.len() 否则 Failure::Job(format!("嵌入结果条数不符：期望 {}，实际 {}", inputs.len(), vectors.len()));
    //    每条 normalize(&vectors[i]).map_err(Failure::Job)?；build_batch(&missing, want, &normalized).map_err(Failure::Job)?；
    //    table.add(batch).execute().await.map_err(lance)?;
    // I. 查询嵌入：model.embed(&[query.to_owned()]) → 恰好 1 条（否则 Failure::Job("查询嵌入结果条数不符")）→ normalize(...).map_err(Failure::Job)?。
    // J. kNN → 过滤 → 排序 → 截断：见下。
}
```

  J 的过滤与排序（与设计 §4.5 一字不差）：

```rust
let batches: Vec<RecordBatch> = table.query().limit(SEMANTIC_CANDIDATES).nearest_to(query_vector.as_slice())
    .map_err(lance)?.execute().await.map_err(lance)?.try_collect().await.map_err(lance)?;
let mut found: Vec<Candidate> = Vec::new();
for batch in &batches {
    // ids: StringArray("id")；hashes: StringArray("content_hash")；distances: Float32Array("_distance")。
    for index in 0..batch.num_rows() {
        let id = ids.value(index);
        let Some(row) = want.get(id) else { continue };
        let hash = hashes.value(index);
        if hash.len() != 64 || !hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) { continue; }
        if hash != row.content_hash { continue; }
        let distance = distances.value(index);           // 缺失/NaN 走 is_finite 判断
        if !distance.is_finite() { continue; }
        let similarity = similarity_from_distance(distance);
        if !similarity.is_finite() || similarity < SEMANTIC_MIN_SIMILARITY { continue; }
        found.push(Candidate { id: id.to_owned(), content_hash: hash.to_owned(), similarity });
    }
}
found.sort_by(|a, b| b.similarity.total_cmp(&a.similarity).then_with(|| a.id.cmp(&b.id)));
found.truncate(SEMANTIC_CANDIDATES);
Ok(found)
```

  `schema_matches`：`schema.fields()` 长度 6；按 `id/revision/updated_at/device/content_hash/vector` 顺序核对 `name` 与 `data_type`：`DataType::Utf8`、`DataType::Int64`、`DataType::Int64`、`DataType::Utf8`、`DataType::Utf8`、`DataType::FixedSizeList(item, 512)` 且 `item` 字段名 `item`、类型 `Float32`。只比名字/类型，不比 nullability 与 metadata。

  `meta_json()`：`serde_json::json!({"schema": INDEX_SCHEMA, "model": MODEL_ID, "dim": MODEL_DIM}).to_string()`（字段顺序：schema、model、dim；serde_json 默认 `Map` 保序开启与否可能按字典序输出——**测试不要断言整串相等**，改为解析后逐字段断言，或 `assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap(), serde_json::json!({...}))`；本计划正文的「等于 meta_json()」按 `Value` 相等实现）。

  `build_batch(ids, want, vectors)`：`assert`/`Result`：`ids.len() == vectors.len()`；对每个 id 从 `want` 取行；`revision`、`updated_at` 为 `i64`；`vectors` 每条长度必须 `MODEL_DIM`（否则 `Err("向量维度不符")`）。列：
  `Arc::new(StringArray::from(ids.iter().map(String::as_str).collect::<Vec<_>>()))`、`Arc::new(Int64Array::from(revisions))`、`Arc::new(Int64Array::from(updated))`、`Arc::new(StringArray::from(devices))`、`Arc::new(StringArray::from(hashes))`、向量列同「权威 API 写法」；`RecordBatch::try_new(table_schema(), columns).map_err(|error| error.to_string())`。

- [ ] **3.5 GREEN 并跑全模块**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic
```

  期望：Task 2 的测试 + Task 3 的 `run_job_*` 全部通过，0 failed。若某测试暴露实现错误，改实现不改断言；若断言本身写错（如手算 RRF 错），在回报里说明并在测试注释写明算式。

- [ ] **3.6 提交前检查**（非 git 提交）：`git diff --numstat src/memory_semantic.rs`（新文件不在 diff，`git status --short` 可见）；确认 `src/memory.rs`、`Cargo.toml` 之外的基线文件没被本任务改动。

---

## Task 4: 后台线程、ORT/fastembed、`search`/`recall`/`status_text`、真实模型探针

**Files:**
- Modify: `src/memory_semantic.rs`（新增 `Status`、`runtime_dir_from`、`runtime_dir`、`missing_runtime_files`、`ort_environment`、`clean_reason`、`format_status`、`apply_outcome`、`FastEmbedder`、`load_real_model`、`Job`/`worker_loop`/`spawn_worker`/`candidates`、`search`、`recall`、`status_text`、探针测试）

**Interfaces:**
- Consumes: Task 2/3 全部；`fastembed::{InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles, UserDefinedEmbeddingModel}`；`ort`；`std::sync::{Mutex, OnceLock, mpsc::{self, Receiver, RecvTimeoutError, Sender}}`；`std::ffi::OsStr`。
- Produces（Task 5/6 唯一调用面）：

```rust
pub(crate) fn runtime_dir_from(exe_dir: &Path, env_override: Option<&OsStr>) -> PathBuf;
pub fn runtime_dir() -> Option<PathBuf>;                 // 进程内首次调用解析一次并缓存
pub(crate) fn missing_runtime_files(dir: &Path) -> Vec<&'static str>;
pub(crate) fn ort_environment(runtime_dir: &Path) -> Result<ort::Environment, String>;
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Status { Pending, Ready, Unavailable(String) }
pub(crate) fn clean_reason(reason: &str) -> String;
pub(crate) fn format_status(status: &Status) -> String;
/// 迁移状态机并返回「是否允许继续调度」。纯函数，不碰全局。
pub(crate) fn apply_outcome(status: &mut Status, disabled: &mut Option<String>, outcome: Result<(), JobFailure>) -> bool;
pub fn search(store: &memory::Store, query: &str, limit: usize) -> Result<Vec<Memory>, MemoryError>;
pub fn recall(store: &memory::Store, query: &str) -> Result<Vec<Memory>, MemoryError>;
pub fn status_text() -> String;
```

  模块内常量/全局（照抄；错误文案用「前缀 + `{error}`」即可，只有 §6/§7 的展示文案与 `clean_reason` 规则是逐字契约）：

```rust
pub(crate) const RUNTIME_MISSING_REASON: &str = "未找到本地语义模型资源（resources/memory-runtime）";
const RUNTIME_FILES: [&str; 7] = [
    "onnxruntime.dll",
    "onnxruntime_providers_shared.dll",
    "bge-small-zh-v1.5-int8/model_int8.onnx",
    "bge-small-zh-v1.5-int8/tokenizer.json",
    "bge-small-zh-v1.5-int8/config.json",
    "bge-small-zh-v1.5-int8/special_tokens_map.json",
    "bge-small-zh-v1.5-int8/tokenizer_config.json",
];

static STATUS: std::sync::Mutex<Status> = std::sync::Mutex::new(Status::Pending);
static DISABLED_REASON: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static WORKER: std::sync::Mutex<Option<Sender<Job>>> = std::sync::Mutex::new(None);

struct Job { store: memory::Store, query: String, reply: Sender<Result<Vec<Candidate>, String>> }
```

  锁中毒一律 `unwrap_or_else(|error| error.into_inner())`，worker 线程 panic 不得让主线程二次 panic。

- [ ] **4.1 先写失败测试**（`mod tests` 追加；均不触真实模型、不依赖环境变量）：

  | 测试名 | 断言 |
  |--------|------|
  | `format_status_exact_copy_for_each_state` | 逐字 `assert_eq!`：Pending → `语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。`；Ready → `语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。`；`Unavailable("缺少模型".to_owned())` → `语义检索不可用：缺少模型。当前仅使用关键词检索。` |
  | `clean_reason_collapses_whitespace_and_truncates` | `"a\nb\tc"` → `"a b c"`；`"\r\n  "` → `"未知原因"`；`""` → `"未知原因"`；`"x".repeat(200)` → `chars().count() == 160`、末尾 `…`、前 159 个是 `x`；`"坏\n原因"` → `"坏 原因"`（换行折成空格）。 |
  | `format_status_applies_clean_reason_to_unavailable` | `Unavailable("<b>\n炸了</b>".into())` → `语义检索不可用：<b> 炸了</b>。当前仅使用关键词检索。`（不在这里转义，转义归 design.rs 的 `escape`）。 |
  | `apply_outcome_transitions` | 初值 `(Pending, None)`：`Ok(())` → `(Ready, None)`、返回 `true`；`Err(Job("a"))` → `(Unavailable("a"), None)`、返回 `true`；`Err(Init("b"))` → `(Unavailable("b"), Some("b"))`、返回 `false`；再 `Ok(())` → `(Ready, Some("b"))`（不清 disabled）、返回 `false`；再 `Err(Job("c"))` → `(Unavailable("c"), Some("b"))`、返回 `false`；再 `Err(Init("d"))` → `(Unavailable("d"), Some("d"))`、返回 `false`。 |
  | `runtime_dir_from_prefers_non_empty_env_override` | `runtime_dir_from(Path::new("C:/app"), Some(OsStr::new("D:/rt")))` → `PathBuf::from("D:/rt")`；`Some(OsStr::new(""))` 与 `None` → `C:/app/resources/memory-runtime`。 |
  | `missing_runtime_files_lists_exactly_seven_runtime_files` | 空目录 → 返回 7 项且顺序等于 `RUNTIME_FILES`；逐个创建同名文件（内容任意）后 → 空（此时没有 NOTICE/许可证文件也不影响）；删除 `onnxruntime.dll` → 只剩它；把 `bge-small-zh-v1.5-int8/config.json` 建成目录 → 报告该路径（`is_file` 为假）。临时目录清理。 |
  | `search_on_empty_store_returns_empty_without_runtime` | 空 vault 的 `Store`，`search(&store, "Rust", 5)` → `Ok(vec![])`（`search_with` 在空列表短路，不会碰 worker，所以不需要运行时目录）。 |
  | `recall_with_empty_tokens_returns_empty_without_runtime` | 有 1 条记忆的 vault（不建索引），`recall(&store, "，。")` → `Ok(vec![])`，且索引目录不存在（未触发 worker）。 |
  | `real_model_semantic_probe` | 带 `#[ignore = "需要真实运行时目录（AI_TOOL_MEMORY_RUNTIME_DIR），用 --ignored 显式运行"]`，见 4.5。本任务只写、**不跑**。 |

  **全局状态与并行测试**：默认 `cargo test` 把 bin 的全部单测跑在同一进程里。Task 5 之后 `chat.rs` 的既有测试会真实调用 `memory_search`/`recall_for_turn`，在本机缺运行时目录时把 `DISABLED_REASON` 置为「未找到本地语义模型资源（resources/memory-runtime）」并把 `STATUS` 记为 `Unavailable`——这是预期行为，不是测试污染。因此**默认测试不得断言 `status_text()` 的初始值/全局 Pending 状态**，只测纯函数 `format_status`/`apply_outcome`；`status_text()` 的 `Ready` 文案只在探针里断言。反过来，任何默认测试都不得依赖真实运行时存在。

- [ ] **4.2 确认 RED**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic::tests::format_status
cargo test --locked memory_semantic::tests::clean_reason
cargo test --locked memory_semantic::tests::apply_outcome
cargo test --locked memory_semantic::tests::runtime_dir
cargo test --locked memory_semantic::tests::missing_runtime
```

  期望：存在测试且以桩失败（不是 0 tests）。

- [ ] **4.3 实现纯函数与状态**：

```rust
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Status {
    Pending,
    Ready,
    Unavailable(String),
}

pub(crate) fn clean_reason(reason: &str) -> String {
    let collapsed: String = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "未知原因".to_owned();
    }
    if collapsed.chars().count() > STATUS_REASON_MAX_CHARS {
        let mut out: String = collapsed.chars().take(STATUS_REASON_MAX_CHARS - 1).collect();
        out.push('…');
        return out;
    }
    collapsed
}

pub(crate) fn format_status(status: &Status) -> String {
    match status {
        Status::Pending => "语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。".to_owned(),
        Status::Ready => "语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。".to_owned(),
        Status::Unavailable(reason) => format!("语义检索不可用：{}。当前仅使用关键词检索。", clean_reason(reason)),
    }
}

pub(crate) fn apply_outcome(status: &mut Status, disabled: &mut Option<String>, outcome: Result<(), JobFailure>) -> bool {
    match outcome {
        Ok(()) => *status = Status::Ready,
        Err(JobFailure::Job(reason)) => *status = Status::Unavailable(reason),
        Err(JobFailure::Init(reason)) => {
            *status = Status::Unavailable(reason.clone());
            *disabled = Some(reason);
        }
    }
    disabled.is_none()
}

pub(crate) fn runtime_dir_from(exe_dir: &Path, env_override: Option<&OsStr>) -> PathBuf {
    match env_override {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => exe_dir.join("resources").join("memory-runtime"),
    }
}

/// 进程内只解析一次：设置页刷新与每次检索都调用它。
pub fn runtime_dir() -> Option<PathBuf> {
    static CACHED: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHED.get_or_init(|| {
        let env = std::env::var_os("AI_TOOL_MEMORY_RUNTIME_DIR");
        match std::env::current_exe() {
            Ok(exe) => exe.parent().map(|dir| runtime_dir_from(dir, env.as_deref())),
            Err(_) => env.filter(|value| !value.is_empty()).map(PathBuf::from),
        }
    }).clone()
}

pub(crate) fn missing_runtime_files(dir: &Path) -> Vec<&'static str> {
    RUNTIME_FILES.into_iter().filter(|relative| !dir.join(relative).is_file()).collect()
}
```

- [ ] **4.4 实现 ORT 环境、快速嵌入器、加载函数**（API 已在 `fastembed-8.1.2`、`ort-2.0.0-rc.15` 源码与 spike 中核对；照用）：

```rust
pub(crate) fn ort_environment(runtime_dir: &Path) -> Result<ort::Environment, String> {
    static ORT_ENV: OnceLock<Result<ort::Environment, String>> = OnceLock::new();
    ORT_ENV.get_or_init(|| {
        let dll = runtime_dir.join("onnxruntime.dll");
        if !dll.is_file() {
            return Err("未找到本地语义运行库 onnxruntime.dll".to_owned());
        }
        let builder = ort::init_from(&dll).map_err(|error| format!("无法加载本地语义运行库：{error}"))?;
        builder.with_telemetry(false).build().map_err(|error| format!("无法初始化本地语义运行库：{error}"))
    }).clone()
}

struct FastEmbedder {
    model: fastembed::TextEmbedding,
}

impl Embedder for FastEmbedder {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.model
            .embed(texts.iter().map(String::as_str), None)
            .map_err(|error| format!("本地嵌入失败：{error}"))
    }
}

fn load_real_model() -> Result<Box<dyn Embedder>, String> {
    let Some(directory) = runtime_dir() else { return Err(RUNTIME_MISSING_REASON.to_owned()); };
    if !missing_runtime_files(&directory).is_empty() {
        return Err(RUNTIME_MISSING_REASON.to_owned());
    }
    let environment = ort_environment(&directory)?;
    let model_dir = directory.join(MODEL_ID);
    let read = |name: &str| {
        std::fs::read(model_dir.join(name)).map_err(|error| format!("读取本地语义模型文件失败（{name}）：{error}"))
    };
    let tokenizer_files = fastembed::TokenizerFiles {
        tokenizer_file: read("tokenizer.json")?,
        config_file: read("config.json")?,
        special_tokens_map_file: read("special_tokens_map.json")?,
        tokenizer_config_file: read("tokenizer_config.json")?,
    };
    let model = fastembed::UserDefinedEmbeddingModel::new(read("model_int8.onnx")?, tokenizer_files)
        .with_pooling(fastembed::Pooling::Cls);
    let options = fastembed::InitOptionsUserDefined::new()
        .with_environment(environment)
        .with_intra_threads(2)
        .with_max_length(512);
    let embedder = fastembed::TextEmbedding::try_new_from_user_defined(model, options)
        .map_err(|error| format!("无法加载本地语义模型：{error}"))?;
    Ok(Box::new(FastEmbedder { model: embedder }))
}
```

  核对要点（已确认，别再改动）：`TokenizerFiles` 四个字段名是 `tokenizer_file` / `config_file` / `special_tokens_map_file` / `tokenizer_config_file`，值都是**文件内容 `Vec<u8>`**（spike 的 `read()` 即 `std::fs::read`）；`ort::Environment` 是 `Clone`（内部 `Arc`），`ort::init_from(path) -> Result<EnvironmentBuilder, LoadDynamicError>`，`EnvironmentBuilder::with_telemetry(bool) -> Self`、`build() -> Result<Environment>`；`InitializeOptionsUserDefined::with_environment(Environment) -> Self`、`with_intra_threads(usize)`、`with_max_length(usize)`；`TextEmbedding::embed(impl IntoIterator<Item = impl AsRef<str>>, Option<usize>)`。`TextEmbedding::try_new(` 不得出现在 `src/`。

- [ ] **4.5 实现 worker、入口与状态文案**：

```rust
fn mark_outcome(outcome: Result<(), JobFailure>) {
    let mut status = STATUS.lock().unwrap_or_else(|error| error.into_inner());
    let mut disabled = DISABLED_REASON.lock().unwrap_or_else(|error| error.into_inner());
    apply_outcome(&mut status, &mut disabled, outcome);
}

fn spawn_worker() -> Result<Sender<Job>, String> {
    let (sender, receiver) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("memory-semantic".to_owned())
        .spawn(move || worker_loop(receiver))
        .map_err(|error| format!("无法启动语义索引线程：{error}"))?;
    Ok(sender)
}

fn worker_loop(receiver: Receiver<Job>) {
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            // rx 随即被丢弃，挂起/后续 send 失败；状态按 Init 永久禁用。
            mark_outcome(Err(JobFailure::Init(format!("无法创建语义索引运行时：{error}"))));
            return;
        }
    };
    let mut embedder: Option<Box<dyn Embedder>> = None;
    loop {
        match receiver.recv_timeout(WORKER_IDLE) {
            Ok(job) => {
                let index_dir = job.store.vault_root().join(INDEX_DIR);
                let outcome = run_job(&runtime, &index_dir, &job.store, &job.query, &mut embedder, &mut load_real_model);
                let reply = match &outcome {
                    Ok(candidates) => Ok(candidates.clone()),
                    Err(JobFailure::Init(reason)) | Err(JobFailure::Job(reason)) => Err(reason.clone()),
                };
                mark_outcome(outcome.map(|_| ()));
                let _ = job.reply.send(reply);
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn candidates(store: &memory::Store, query: &str) -> Result<Vec<Candidate>, String> {
    {
        let disabled = DISABLED_REASON.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(reason) = disabled.as_ref() {
            return Err(reason.clone());
        }
    }
    for attempt in 0..2u8 {
        let sender = {
            let mut worker = WORKER.lock().unwrap_or_else(|error| error.into_inner());
            if worker.is_none() {
                match spawn_worker() {
                    Ok(sender) => *worker = Some(sender),
                    Err(reason) => {
                        drop(worker);
                        mark_outcome(Err(JobFailure::Job(reason.clone())));
                        return Err(reason);
                    }
                }
            }
            worker.clone().expect("上面已确保有句柄")
        };
        let (reply, response) = mpsc::channel::<Result<Vec<Candidate>, String>>();
        let job = Job { store: store.clone(), query: query.to_owned(), reply };
        if sender.send(job).is_ok() {
            return match response.recv() {
                Ok(result) => result,
                Err(_) => {
                    let mut worker = WORKER.lock().unwrap_or_else(|error| error.into_inner());
                    *worker = None;
                    Err("语义索引线程意外退出".to_owned())
                }
            };
        }
        // 发送失败：线程已空闲退出或已崩溃，清句柄后重建一次。
        {
            let mut worker = WORKER.lock().unwrap_or_else(|error| error.into_inner());
            *worker = None;
        }
        let disabled = DISABLED_REASON.lock().unwrap_or_else(|error| error.into_inner()).clone();
        if let Some(reason) = disabled {
            return Err(reason);
        }
        if attempt == 1 {
            return Err("无法启动语义索引线程".to_owned());
        }
    }
    unreachable!("循环内每轮都会返回")
}

pub fn search(store: &memory::Store, query: &str, limit: usize) -> Result<Vec<Memory>, MemoryError> {
    let list = store.list()?;
    search_with(list, query, limit, || candidates(store, query), || store.list())
}

pub fn recall(store: &memory::Store, query: &str) -> Result<Vec<Memory>, MemoryError> {
    if memory::tokens(query).is_empty() {
        return Ok(Vec::new());
    }
    let list = store.list()?;
    recall_with(list, query, || candidates(store, query), || store.list())
}

pub fn status_text() -> String {
    let disabled = DISABLED_REASON.lock().unwrap_or_else(|error| error.into_inner()).clone();
    if let Some(reason) = disabled {
        return format_status(&Status::Unavailable(reason));
    }
    let status = STATUS.lock().unwrap_or_else(|error| error.into_inner()).clone();
    format_status(&status)
}
```

  锁序纪律：`mark_outcome` 先 `STATUS` 后 `DISABLED_REASON`；`candidates` 内 `drop(worker)` 之后再调 `mark_outcome`；`status_text` 先取并释放 `DISABLED_REASON` 再取 `STATUS`。任何时刻不得在持有 `WORKER` 的情况下调用 `mark_outcome`。

  探针测试（放 `mod tests` 末尾，带 `#[ignore]`）：

```rust
#[test]
#[ignore = "需要真实运行时目录（AI_TOOL_MEMORY_RUNTIME_DIR），用 --ignored 显式运行"]
fn real_model_semantic_probe() {
    let runtime = std::env::var_os("AI_TOOL_MEMORY_RUNTIME_DIR").map(PathBuf::from).expect("需要 AI_TOOL_MEMORY_RUNTIME_DIR");
    assert!(missing_runtime_files(&runtime).is_empty(), "运行时目录缺少文件：{:?}", missing_runtime_files(&runtime));
    let (root, store) = store_with("probe");
    let entries: [(&str, &[&str]); 8] = [
        ("主力编辑器是 VS Code，代码块不加行号", &["编辑器"]),
        ("回答默认用中文", &["偏好"]),
        ("界面用深色主题", &["界面"]),
        ("提交信息用 conventional commits", &["工作"]),
        ("周末不安排发布，发版放在工作日上午", &["工作"]),
        ("本机 Rust 工具链装在 C:\\rust", &["环境"]),
        ("咖啡只喝美式，不加糖", &["生活"]),
        ("周报每周五下午发给组长", &["工作"]),
    ];
    let mut created: Vec<memory::Memory> = Vec::new();
    for (index, (text, tags)) in entries.iter().enumerate() {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        created.push(store.create(memory::Kind::Note, text, &tags, None, 1_000 + index as u64).unwrap());
    }
    let editor = created[0].id.clone();
    let dark = created[2].id.clone();
    let report = created[7].id.clone();

    // 1) 语义命中：query 的 bigram（日常/常靠/靠什/什么/么软/软件/件敲/敲键/键盘）与 8 条正文都没有交集，必须只靠语义命中。
    let listed = store.list().unwrap();
    let semantic_only_query = "日常靠什么软件敲键盘";
    assert!(!listed.is_empty());
    assert!(memory::search(&listed, semantic_only_query, 8).is_empty(), "该查询必须只靠语义命中");
    let coding = search(&store, semantic_only_query, 8).unwrap();
    assert!(coding.iter().take(3).any(|entry| entry.id == editor), "语义检索应把编辑器偏好排在前列：{:?}", ids(&coding));
    assert_eq!(ids(&coding), ids(&search(&store, semantic_only_query, 8).unwrap()), "连续两次调用结果应相同");

    // 2) 仅语义命中「暗色模式」→「界面用深色主题」。
    assert!(memory::search(&listed, "暗色模式", 8).is_empty(), "字面检索不应命中深色主题");
    let dark_mode = search(&store, "暗色模式", 8).unwrap();
    assert!(dark_mode.iter().any(|entry| entry.id == dark), "「暗色模式」应语义命中深色主题：{:?}", ids(&dark_mode));

    // 3) 索引落盘与状态。
    let index_dir = root.join(INDEX_DIR);
    assert!(index_dir.join(INDEX_META).is_file(), "meta.json 应存在");
    let probe_rt = rt();
    assert_eq!(index_count(&probe_rt, &index_dir), 8, "索引行数应等于有效记忆数");
    assert_eq!(status_text(), format_status(&Status::Ready));

    // 4) 更新：命中新正文，行数不变。
    let updated = store.update(&dark, None, "界面统一用暗色主题和低对比配色", None, 9_000).unwrap();
    assert_ne!(content_hash(&created[2]), content_hash(&updated));
    let dark_mode = search(&store, "暗色模式", 8).unwrap();
    assert!(dark_mode.iter().any(|entry| entry.id == dark && entry.text == "界面统一用暗色主题和低对比配色"), "更新后应命中新正文");
    assert_eq!(index_count(&probe_rt, &index_dir), 8, "更新不应改变行数");

    // 5) 删除：不再返回，行数减一。
    store.delete(&report, 9_100).unwrap();
    let weekly = search(&store, "周报什么时候发", 8).unwrap();
    assert!(weekly.iter().all(|entry| entry.id != report), "删除后不应返回：{:?}", ids(&weekly));
    assert_eq!(index_count(&probe_rt, &index_dir), 7);

    // 6) 清空后同一查询返回空、不报错（search 对空列表短路，不触发索引作业）。
    store.clear_all(9_200).unwrap();
    assert!(search(&store, "平时拿什么写代码", 8).unwrap().is_empty(), "清空后不应有结果");
    // 直接跑一次作业，核对「want 为空时删除全部陈旧行且不加载模型」。
    let mut probe_embedder: Option<Box<dyn Embedder>> = None;
    let mut probe_loader_calls = 0usize;
    let outcome = run_job(&probe_rt, &index_dir, &store, "周报什么时候发", &mut probe_embedder, &mut || {
        probe_loader_calls += 1;
        load_real_model()
    });
    assert!(matches!(outcome, Ok(ref found) if found.is_empty()), "清空后作业应返回空候选");
    assert_eq!(probe_loader_calls, 0, "空索引不应加载模型");
    assert_eq!(index_count(&probe_rt, &index_dir), 0, "清空后作业应删除全部索引行");

    let _ = std::fs::remove_dir_all(&root);
}
```

  探针里用到的测试 helper `fn ids(list: &[Memory]) -> Vec<&str> { list.iter().map(|entry| entry.id.as_str()).collect() }` 加进 `mod tests`。`store_with("probe")` 与 `rt()` 来自 Task 3；`INDEX_DIR`、`INDEX_META`、`Status`、`format_status`、`status_text`、`search`、`run_job`、`load_real_model`、`index_count` 均在作用域内（`use super::*`）。第 1 条断言「`memory::search(&listed, semantic_only_query, 8).is_empty()`」依赖 `memory::search` 的字面 token 匹配（bigram）。若语义排序断言失败（编辑器偏好未进前 3），允许把 `semantic_only_query` 换成仍满足「字面空 + 语义命中编辑器偏好」的措辞（候选：`"写程序时用什么软件"`），但必须同时保持 `memory::search` 为空的断言，并在回报中记录最终使用的查询与语义排名；**不允许删除「仅靠语义命中」的断言**。

- [ ] **4.6 GREEN 与隐私 grep**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
cargo test --locked memory_semantic
grep -nE "ort::init|EnvironmentBuilder|TextEmbedding::(new|try_new)" src/memory_semantic.rs
```

  期望：全部默认测试通过（探针为 ignored，计入 ignored 1，不算失败）；grep 恰好 2 行：`let builder = ort::init_from(&dll)...` 与 `fastembed::TextEmbedding::try_new_from_user_defined(model, options)`（模式不带 `\b`，否则下划线会让 `try_new_from_…` 不匹配）；并人工确认 `with_telemetry(false)` 与 `try_new(` 不存在于 `src/`。若出现 `dead_code` 警告指向 `status_text`/`search`/`recall`，属正常（Task 5/6 接入后消除）。

---

## Task 5: 接入 `chat.rs`（工具描述、引导语、自动召回、工具检索）

**Files:**
- Modify: `src/chat.rs`（LF；:61 `MEMORY_GUIDANCE`、:71-80 `recall_for_turn`、:333-346 `MemorySearchTool::description/parameters`、:347 之后 `call` 内的检索调用；:4414 之后的测试模块新增 1 个测试）

**Interfaces:**
- Consumes: `crate::memory_semantic::{recall, search}`（`pub fn recall(&Store, &str) -> Result<Vec<Memory>, MemoryError>`、`pub fn search(&Store, &str, usize) -> Result<Vec<Memory>, MemoryError>`）。
- Produces: 工具名 `memory_search`、参数名 `query`/`limit`、返回 JSON 结构（`count`、`memories[].id/kind/text/tags/...`）、写入/删除/审批逻辑全部不变；`MEMORY_GUIDANCE` 仅 1 处措辞变化。

- [ ] **5.1 先写失败测试**：在 `src/chat.rs` 的测试模块（`memory_scratch` helper 附近）加：

```rust
#[test]
fn memory_tool_description_and_guidance_mention_semantic_search() {
    assert!(MEMORY_GUIDANCE.contains("memory_search（按关键词或语义检索全部记忆）"), "引导语应提到语义检索：{MEMORY_GUIDANCE}");
    let root = memory_scratch("semantic-copy");
    let store = crate::memory::Store::open(&root).unwrap();
    let tool = MemorySearchTool::new(store);
    let description = <MemorySearchTool as rig_core::tool::Tool>::description(&tool);
    assert!(description.contains("按关键词与语义相关性匹配正文与标签（语义检索在本机离线运行）"), "工具描述：{description}");
    assert!(description.contains("query 省略或留空时按最近更新列出"));
    let parameters = <MemorySearchTool as rig_core::tool::Tool>::parameters(&tool);
    assert_eq!(parameters["properties"]["query"]["description"], "要检索的关键词或问题；省略或留空表示按最近更新列出。");
    assert!(MEMORY_GUIDANCE.contains("memory_write（新增或按 id 改写一条记忆）"), "其余措辞不变");
    let _ = std::fs::remove_dir_all(&root);
}
```

  （`<MemorySearchTool as rig_core::tool::Tool>::description(&tool)` 的写法与该文件既有测试 `.parameters()` 的 trait 导入状态一致；若该测试模块已 `use rig_core::tool::Tool`，直接 `tool.description()` 亦可。）

- [ ] **5.2 RED**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
unset AI_TOOL_MEMORY_RUNTIME_DIR
cargo test --locked chat::tests::memory_tool_description_and_guidance_mention_semantic_search
```

  期望：测试存在、断言失败（旧文案）。

- [ ] **5.3 改 5 处代码**（只动这 5 处，其余字符不变）：

  1. `MEMORY_GUIDANCE`（:61）中把子串 `memory_search（按关键词检索全部记忆）` 替换为 `memory_search（按关键词或语义检索全部记忆）`。其余文字（含 `memory_write（新增或按 id 改写一条记忆）`、`memory_delete（按 id 删除一条已失效的记忆）`）不碰。
  2. `recall_for_turn`（:71）中：

```rust
    match crate::memory_semantic::recall(&scope.store, text) {
        Ok(found) => (crate::memory::recall_block(&found), None),
        Err(error) => (None, Some(format!("长期记忆读取失败：{error}"))),
    }
```

     失败分支与错误前缀「长期记忆读取失败：」不变；`recall` 已内部保证空 query 返回空、模型不可用退回字面，因此这里不会因为语义层失败而报错。
  3. `MemorySearchTool::description`（:334）整句替换为（逐字）：

```rust
    fn description(&self) -> String {
        "检索已保存的长期记忆（用户让你记住的偏好、事实、决定等，可能来自其它对话）。按关键词与语义相关性匹配正文与标签（语义检索在本机离线运行）；query 省略或留空时按最近更新列出。每轮对话开头已自动注入与当前话题最相关的若干条；需要更多或想核对旧记忆时再调用。".to_owned()
    }
```

  4. `parameters()` 的 `query` 描述（:341）替换为（逐字）：

```rust
                "query": {"type": "string", "description": "要检索的关键词或问题；省略或留空表示按最近更新列出。"},
```

     其余（`type`、`limit` 的 minimum/maximum/description、`additionalProperties: false`、无 `required`）不变。
  5. `call` 内检索调用改为：

```rust
        let items = match crate::memory_semantic::search(&self.store, &query, limit) {
            Ok(items) => items,
            Err(error) => return Ok(json!({"error": error.to_string()}).to_string()),
        };
```

     `limit` 的夹取（`unwrap_or(SEARCH_DEFAULT_LIMIT).clamp(1, SEARCH_MAX_LIMIT)`）与空 query 语义（空 query → `search_with` 走 `tokens` 空分支 → `memory::search` 按最近更新列出）保持不变；`Database` 错误返回的 JSON 形状不变。

- [ ] **5.4 GREEN 并回归既有记忆测试**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
unset AI_TOOL_MEMORY_RUNTIME_DIR
cargo test --locked chat::tests::memory
cargo test --locked chat::tests::recall
```

  期望：`chat::tests::memory*` 全部通过（含既有的 `memory_search_tool_lists_recent_and_searches`、`memory_tool_names_schema_fields_and_event_names_are_stable`、`memory_write_tool_*`、`memory_delete_tool_*`、`memory_guidance_*` 等）与 `chat::tests::recall*` 全部通过。既有断言一条都不改；若它们失败，按 Review Focus 5/4 修 `memory_semantic`，不得放宽 chat 测试。注意：第一个触发语义路径的 chat 测试会在本机使进程级 `STATUS`/`DISABLED_REASON` 变为 Unavailable（缺少运行时目录）——这是预期，不要为「修」它而改测试或清理全局。

---

## Task 6: 设置页「语义检索状态」行与测试字面量

**Files:**
- Modify: `src/design.rs`（CRLF；`SettingsPage` 结构 :2302-2322、`settings_page_fixture` :3447-3465、`memory_section` :3341-3354、其余 `SettingsPage {` 字面量 :3930、:3995、:4378、:4523，以及测试新增）
- Modify: `src/preferences.rs`（LF；`render` 内 :258-284）
- Modify: `src/main.rs`（CRLF；4 处测试字面量 :3340、:3742、:4060、:4223）

**Interfaces:**
- Consumes: `crate::memory_semantic::status_text() -> String`。
- Produces: `design::SettingsPage<'a>` 新增公开字段 `pub memory_semantic: &'a str`（放在 `memory_error` 之后）；渲染后的设置页 HTML 在 `data-page="memory"` 区域主说明段后出现 `<p class="settings-info" id="memory-semantic">…</p>`，内容经 `escape()`。

- [ ] **6.1 先写失败测试**（`src/design.rs` 的测试模块，靠近既有 `memory_error` 转义测试 :4525 附近；CRLF 文件用局部编辑）：

```rust
#[test]
fn settings_page_renders_memory_semantic_status() {
    let page = settings_page(&SettingsPage {
        memory_semantic: "语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。",
        ..settings_page_fixture()
    });
    assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。</p>"#), "设置页应显示语义检索状态行");
    assert!(page.contains(r#"data-page="memory""#));
}

#[test]
fn settings_page_escapes_memory_semantic_status() {
    let page = settings_page(&SettingsPage {
        memory_semantic: "语义检索不可用：<b>\"引\" & 'x'。当前仅使用关键词检索。",
        ..settings_page_fixture()
    });
    assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索不可用：&lt;b&gt;&quot;引&quot; &amp; &#39;x&#39;。当前仅使用关键词检索。</p>"#), "状态文案必须转义：{page}");
    assert!(!page.contains(r#"id="memory-semantic">语义检索不可用：<b>"#), "不得原样注入 <b>");
}

#[test]
fn settings_page_shows_pending_semantic_status_in_default_fixture() {
    let page = settings_page(&SettingsPage {
        memory_semantic: &crate::memory_semantic::format_status(&crate::memory_semantic::Status::Pending),
        ..settings_page_fixture()
    });
    assert!(page.contains(r#"<p class="settings-info" id="memory-semantic">语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。</p>"#));
}
```

  `..settings_page_fixture()` 的写法与文件既有测试一致（fixture 在 :3447）。`format_status`/`Status` 是 `pub(crate)`，可在 design 测试里引用。

- [ ] **6.2 RED**：`cargo test --locked design::tests::settings_page_renders_memory_semantic_status design::tests::settings_page_escapes_memory_semantic_status design::tests::settings_page_shows_pending_semantic_status_in_default_fixture`（一次只接受一个过滤器，逐条运行）。期望：先因缺字段编译失败（正常 RED）；补字段后再因缺 `<p id="memory-semantic">` 断言失败。

- [ ] **6.3 改 `design.rs`**：

  1. `SettingsPage` 中 `pub memory_error: &'a str,` 之后加：

```rust
    /// 语义检索状态行文案（`memory_semantic::status_text()` 的输出，渲染时转义）。
    pub memory_semantic: &'a str,
```

  2. `memory_section` 的 `format!` 模板中，在 `<p class="settings-info">AI 在对话中记下的偏好…` 这一行之后、`<div class="memory-toolbar">` 之前插入一行（缩进 2 空格，与该段一致）：

```
  <p class="settings-info" id="memory-semantic">{semantic}</p>
```

     并把 format! 的参数表（`initial = script_literal(page.memories),` 之后）加上：

```rust
        semantic = escape(page.memory_semantic),
```

     `escape` 已是本文件在用的 `crate::render::escape`（`<`→`&lt;`、`>`→`&gt;`、`"`→`&quot;`、`&`→`&amp;`、`'`→`&#39;`）。模板和参数之间用命名参数，字符串其余部分（`<section…>`、`memory-toolbar`、`memory-list`、`memory-empty`、`memories-initial` 脚本）一字不改。
  3. 所有 `SettingsPage {` 字面量补 `memory_semantic` 字段（值为 `""`，测试需要具体文案的除外）：至少 `settings_page_fixture`（:3463 `memories: &[], memory_error: "",` 之后加 `memory_semantic: "",`）与 :3930、:3995、:4378、:4523 四处测试字面量（:4548 的 `..settings_page_fixture()` 形式无需加字段）。用 `grep -n "SettingsPage {" src/design.rs` 与 `grep -n "memory_error:" src/design.rs` 对账，确保一处不漏（编译器会逐个报缺字段）。
  4. fixture 自身 `memory_semantic: ""` 即可——默认 fixture 不被任何既有断言断言整页相等（若有整页相等断言，更新它并在回报中说明）。

- [ ] **6.4 改 `preferences.rs`**：`render` 内 :269 `let html = design::settings_page(&SettingsPage {` 之前加一行：

```rust
    let memory_semantic = crate::memory_semantic::status_text();
```

  并在结构体字面量 `memories: &memories, memory_error: &memory_error,`（:284）之后加：

```rust
        memory_semantic: &memory_semantic,
```

  若 `render` 在调用 `settings_page` 前持有 `app.vault.borrow()` 等 `RefCell` 借用，`status_text()` 只读全局互斥量、不触碰 `app`，可安全放在其前或后；不要移动既有字段的计算顺序。

- [ ] **6.5 改 `main.rs` 的 4 处测试字面量**：:3325 起、:3727 起、:4045 起、:4208 起的 `SettingsPage {` 各在 `memories: &[], memory_error: "",`（:3340、:3742、:4060、:4223）后加 `memory_semantic: "",`。用 `grep -n "SettingsPage {" src/main.rs` 对账。

- [ ] **6.6 GREEN 与回归**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
unset AI_TOOL_MEMORY_RUNTIME_DIR
cargo test --locked design::tests::settings_page
cargo test --locked design::tests::memory
```

  期望：三个新测试与既有 `settings_page*`/`memory*` 测试全部通过。检查 CRLF 未被破坏：

```bash
git diff --numstat src/design.rs src/main.rs src/preferences.rs
python - <<'PY'
from pathlib import Path
for name in ["src/design.rs", "src/main.rs", "src/preferences.rs"]:
    data = Path(name).read_bytes()
    print(name, "CRLF", data.count(b"\r\n"), "LF-only", data.count(b"\n") - data.count(b"\r\n"))
PY
```

  `design.rs`、`main.rs` 应为「CRLF 行数 == 总行数、LF-only == 0」；`preferences.rs` 应为 LF-only == 总行数。若发现整文件换行翻转，按 Global Constraints 恢复后重做。

---

## Task 7: 运行时获取脚本与许可证 / NOTICE

**Files:**
- Create: `installer/Fetch-MemoryRuntime.ps1`（新，CRLF、纯 ASCII 注释与输出）
- Create: `installer/licenses/bge-small-zh-v1.5-LICENSE.txt`（新，LF）
- Modify: `.gitignore`（追加 `/resources/`）
- Generated（不提交、不入库）：`resources/memory-runtime/**`（7 运行文件 + 3 许可/声明 + `NOTICE.txt`）

**Interfaces:**
- Consumes: 网络（模型与 wheel 下载）、`curl.exe`、`System.IO.Compression.FileSystem`。
- Produces: `pwsh -NoProfile -File installer/Fetch-MemoryRuntime.ps1 [-Destination <dir>]`，成功后 `$Destination`（默认 `<repo>/resources/memory-runtime`）恰好包含下表 11 个必需文件（许可在 `licenses/`），再次运行不做任何下载（幂等）；失败时非零退出且不留下冒充成品的文件（`.part-*` 只在临时名上）。Task 8 的 Build/Test 闸门读取同一目录。

**固定清单（逐字节核对；全部为小写 hex）：**

| 目标相对路径 | 字节数 | SHA-256 | 来源 |
|---|---:|---|---|
| `onnxruntime.dll` | 19288928 | `aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c` | wheel 内 `onnxruntime/capi/onnxruntime.dll` |
| `onnxruntime_providers_shared.dll` | 21856 | `029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32` | wheel 内 `onnxruntime/capi/onnxruntime_providers_shared.dll` |
| `bge-small-zh-v1.5-int8/model_int8.onnx` | 23903394 | `b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5` | `https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx`（备用 `https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx`） |
| `bge-small-zh-v1.5-int8/tokenizer.json` | 439125 | `48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26` | 同上仓库 `resolve/main/tokenizer.json` |
| `bge-small-zh-v1.5-int8/config.json` | 716 | `d4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f` | 同上仓库 `resolve/main/config.json` |
| `bge-small-zh-v1.5-int8/special_tokens_map.json` | 125 | `b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3` | 同上仓库 `resolve/main/special_tokens_map.json` |
| `bge-small-zh-v1.5-int8/tokenizer_config.json` | 367 | `e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a` | 同上仓库 `resolve/main/tokenizer_config.json` |
| `licenses/ONNX-Runtime-LICENSE.txt` | 1094 | `c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674` | wheel 内 `onnxruntime/LICENSE` |
| `licenses/ONNX-Runtime-ThirdPartyNotices.txt` | 344457 | `c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622` | wheel 内 `onnxruntime/ThirdPartyNotices.txt` |
| `licenses/bge-small-zh-v1.5-LICENSE.txt` | 1141 | `2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1` | 仓库 `installer/licenses/bge-small-zh-v1.5-LICENSE.txt` |
| `NOTICE.txt` | （不固定） | （由内容校验） | 脚本写出，含 `onnxruntime`、`1.31.0`、`bge-small-zh-v1.5`、`licenses/ONNX-Runtime-ThirdPartyNotices.txt`、`licenses/ONNX-Runtime-LICENSE.txt`、`licenses/bge-small-zh-v1.5-LICENSE.txt` 与 7 个运行文件哈希 |

**wheel：** `onnxruntime-1.31.0-cp312-cp312-win_amd64.whl`，14,888,841 字节，SHA-256 `09d56445c1753e66e0912de69d3f0184016ad9a191dcd6925bf5dd570d2bfbe5`。
主源 `https://files.pythonhosted.org/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl`；备用源 `https://pypi.tuna.tsinghua.edu.cn/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl`（本机 spike 用备用源成功）。wheel 条目路径已核对：`onnxruntime/capi/onnxruntime.dll`、`onnxruntime/capi/onnxruntime_providers_shared.dll`、`onnxruntime/LICENSE`、`onnxruntime/ThirdPartyNotices.txt`。

- [ ] **7.1 建 `installer/licenses/bge-small-zh-v1.5-LICENSE.txt`**（LF，UTF-8 无 BOM；内容如下，含 MIT 全文 + BAAI 版权行 + 来源说明）：

```
MIT License

Copyright (c) 2023 BAAI

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

Source: https://huggingface.co/BAAI/bge-small-zh-v1.5 (upstream license: MIT).
```

  校验关键词：包含 `Permission is hereby granted, free of charge` 与 `BAAI`。**该文件必须按上面的 MIT 文本以 UTF-8 无 BOM、LF、文件末尾单个 `\n` 保存**：字节数 1141、SHA-256 `2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1`（本计划已按上述文本预先算好）。写完复核：`python -c "import hashlib;d=open(r'installer/licenses/bge-small-zh-v1.5-LICENSE.txt','rb').read();print(len(d),hashlib.sha256(d).hexdigest())"` 必须输出 `1141 2912a3ad…562ff1`；不等（例如编辑器写成 CRLF 或带 BOM）就恢复为上述字节，不要改 pin、不要改脚本常量。

- [ ] **7.2 写 `installer/Fetch-MemoryRuntime.ps1`**。结构（路径/字段名照用；注释英文即可）：

```powershell
[CmdletBinding()]
param([string]$Destination)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (!$Destination) { $Destination = Join-Path $repo 'resources\memory-runtime' }
$Destination = [IO.Path]::GetFullPath($Destination)
$wheel = @{ Size = 14888841; Sha256 = '09d56445c1753e66e0912de69d3f0184016ad9a191dcd6925bf5dd570d2bfbe5'
    Urls = @('https://files.pythonhosted.org/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl',
             'https://pypi.tuna.tsinghua.edu.cn/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl') }
$direct = @(
    @{ Path = 'bge-small-zh-v1.5-int8/model_int8.onnx'; Size = 23903394; Sha256 = 'b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx') }
    # tokenizer.json / config.json / special_tokens_map.json / tokenizer_config.json：同仓库 resolve/main/<name>，hf-mirror 优先、huggingface.co 备用
)
$wheelFiles = @(
    @{ Entry = 'onnxruntime/capi/onnxruntime.dll'; Path = 'onnxruntime.dll'; Size = 19288928; Sha256 = 'aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c' }
    @{ Entry = 'onnxruntime/capi/onnxruntime_providers_shared.dll'; Path = 'onnxruntime_providers_shared.dll'; Size = 21856; Sha256 = '029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32' }
    @{ Entry = 'onnxruntime/LICENSE'; Path = 'licenses/ONNX-Runtime-LICENSE.txt'; Size = 1094; Sha256 = 'c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674' }
    @{ Entry = 'onnxruntime/ThirdPartyNotices.txt'; Path = 'licenses/ONNX-Runtime-ThirdPartyNotices.txt'; Size = 344457; Sha256 = 'c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622' }
)
$localLicense = @{ Source = (Join-Path $PSScriptRoot 'licenses\bge-small-zh-v1.5-LICENSE.txt'); Path = 'licenses/bge-small-zh-v1.5-LICENSE.txt'; Size = 1141; Sha256 = '2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1' }
```

  行为要求：

  1. `function Test-Pinned([string]$Path, $Spec)`：`Test-Path -LiteralPath $Path -PathType Leaf`、`(Get-Item -LiteralPath $Path).Length -eq $Spec.Size`、`(Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() -eq $Spec.Sha256` 三者全真。
  2. `function Invoke-Download($Spec, [string]$Path, $Label)`：已 `Test-Pinned` → `Write-Host "$Label already present"` 返回；否则 `New-Item -ItemType Directory -Force` 建父目录；临时文件 `"$Path.part-" + [guid]::NewGuid().ToString('N')`；逐个 `$url` 调 `& curl.exe --fail --location --silent --show-error --retry 3 --retry-delay 2 --max-time 600 --output $part $url`；退出码 0 且 `Test-Pinned($part)` 才 `Move-Item -LiteralPath $part -Destination $Path -Force` 并返回；否则删 `$part` 试下一个源；全部失败 `throw "Could not fetch $Label from any source."`；`finally` 里删除仍存在的 `$part`。任何已在目标路径但校验不过的旧文件在成功下载后被 `Move-Item -Force` 覆盖；失败时不覆盖旧文件（旧文件本来就不对）。
  3. 逐个处理 `$direct`。
  4. wheel：若 `$wheelFiles` 中每一项在目标目录都已 `Test-Pinned`，跳过整个 wheel 下载与解包；否则 `$tempDir = Join-Path ([IO.Path]::GetTempPath()) ('ai-tool-ort-' + [guid]::NewGuid().ToString('N'))` 建目录，`Invoke-Download $wheel (Join-Path $tempDir 'ort.whl') 'onnxruntime wheel'`，`Add-Type -AssemblyName System.IO.Compression.FileSystem`，`$zip = [IO.Compression.ZipFile]::OpenRead($wheelPath)` 在 `try/finally { $zip.Dispose() }` 内对每个 `$spec`：`$entry = $zip.GetEntry($spec.Entry)`，缺失则 `throw`；`$out = "$Path.part-..."`；`[IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $out, $true)`；`Test-Pinned($out)` 不通过则 `throw "Extracted $($spec.Entry) failed verification."`；通过则 `Move-Item -Force $out $Path`。最后 `finally` 里删除 `$tempDir`（校验其位于 `[IO.Path]::GetTempPath()` 下且名字以 `ai-tool-ort-` 开头再 `Remove-Item -Recurse -Force`）。
  5. 本地许可：`Test-Pinned $localLicense.Source $localLicense` 必须为真（源文件缺失/被改 → 立即 `throw`，不要静默用别的文本）；目标不是 pinned 时 `New-Item -Force` 父目录 + `Copy-Item -LiteralPath $src -Destination $dst -Force` + 目标 `Test-Pinned` 断言。
  6. `NOTICE.txt`：用 `[IO.File]::WriteAllText($p, $notice, [Text.UTF8Encoding]::new($false))` 写 UTF-8 无 BOM；内容含中文与上述英文关键词。文本使用 here-string `@' ... '@`（单引号 here-string，内容里不要出现单独一行的 `'@`）。必须包含：标题行、`ONNX Runtime 1.31.0`、来源 `https://github.com/microsoft/onnxruntime` 与 `https://pypi.org/project/onnxruntime/1.31.0/`、`licenses/ONNX-Runtime-LICENSE.txt`、`licenses/ONNX-Runtime-ThirdPartyNotices.txt`、`bge-small-zh-v1.5`、`https://huggingface.co/BAAI/bge-small-zh-v1.5` 与 `https://huggingface.co/Xenova/bge-small-zh-v1.5`、`licenses/bge-small-zh-v1.5-LICENSE.txt`、以及 7 个运行文件的 SHA-256（`model_int8.onnx`、4 个 tokenizer/config JSON、2 个 DLL）。内容里不要写 `$`，以免误解；允许直接重写（每次运行覆盖）。
  7. 末尾 `try { ...; Write-Host "Memory runtime ready: $Destination" } catch { Write-Host "Fetch-MemoryRuntime failed: $($_.Exception.Message)"; exit 1 } finally { ... }`。脚本内注释与输出用英文 ASCII（PowerShell 5.1 无 BOM 时中文会乱码/解析失败），`NOTICE.txt` 的中文仅出现在 here-string 数据里（脚本文件本身保存为 UTF-8 **with BOM** 或把中文换成 `\u` 转义写入——推荐：脚本存 UTF-8 with BOM，这是 Windows PowerShell 5.1 能正确读取中文 here-string 的唯一可靠方式；`pwsh` 7 两种都行）。
  8. 不写入 `target/` 或仓库其它位置；`-Destination` 只允许写用户传入目录。

- [ ] **7.3 验证脚本（需要网络，约 55 MB 下载）**：

```bash
cd "/d/AI Tool"
pwsh -NoProfile -File installer/Fetch-MemoryRuntime.ps1
pwsh -NoProfile -File installer/Fetch-MemoryRuntime.ps1
```

  期望：第一次以 `Memory runtime ready: D:\AI Tool\resources\memory-runtime` 结束、退出码 0；第二次每条都打印 `already present`（`curl` 不再被调用；可用 `-Verbose`/耗时判断），退出码 0。然后：

```bash
pwsh -NoProfile -Command '
$dir = "D:\AI Tool\resources\memory-runtime"
$want = 11
$files = Get-ChildItem -LiteralPath $dir -Recurse -File
if ($files.Count -ne $want) { throw "expected $want files, found $($files.Count)" }
$files | Sort-Object FullName | ForEach-Object { "{0}  {1}  {2}" -f $_.Length, (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $_.FullName.Substring($dir.Length + 1) }
'
```

  期望恰好 11 个文件；与「固定清单」逐一相等（bge 许可：1141 字节、`2912a3ad…562ff1`）；`NOTICE.txt` 含前述关键词。（若 wheel 内 DLL 还依赖 `onnxruntime_providers_*` 之外的文件，探针 Task 9 会暴露；本计划按清单 7 个运行文件执行，不放宽。）若网络在 Task 7 内不可用：记录错误原文，仍完成脚本静态检查（`[System.Management.Automation.Language.Parser]::ParseFile` 无错误），把下载留到 Task 9 再试并如实标注阻塞；不要把 Task 7 标成已完成。

- [ ] **7.4 忽略产物**：在 `.gitignore` 末尾追加一行 `/resources/`（若已有等价规则则不重复），确认 `git status --short` 不出现 `resources/`。

---

## Task 8: 打包校验、安装器脚本、冒烟测试与 CI

**Files:**
- Modify: `installer/Build-Installer.ps1`
- Modify: `installer/AI-Tool.nsi`
- Modify: `installer/Test-Installer.ps1`
- Modify: `.github/workflows/release.yml`
- Modify: `README.md`（打包与运行时目录说明）

**Interfaces:**
- Consumes: Task 7 的 `resources/memory-runtime`（11 文件）与 `resources/memory-runtime/NOTICE.txt`；bge 许可的字节数 1141 与 SHA-256 `2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1`（Task 7 落盘）。
- Produces: `Build-Installer.ps1 -AppExecutable … -Version … [-MemoryRuntimeDirectory <dir>]` 只接受通过闸门的运行时目录，并把 `/DMEMORY_RUNTIME_DIR=<abs>` 传给 makensis；NSIS 安装包安装后含 `<install>\resources\memory-runtime\**`，卸载与全新安装失败回滚会移除它，升级失败不动既有 exe。

- [ ] **8.1 改 `installer/Build-Installer.ps1`**：
  1. `param(...)` 在 `$NsisArchive` 之后加 `[string]$MemoryRuntimeDirectory`（保持现有 `[CmdletBinding()]` 与空格缩进风格）。
  2. 在 `$assetName = 'AI-Tool-Setup-x64.exe'` 之前或 `$output` 解析之后加：

```powershell
if (!$MemoryRuntimeDirectory) { $MemoryRuntimeDirectory = Join-Path $repo 'resources\memory-runtime' }
if (!(Test-Path -LiteralPath $MemoryRuntimeDirectory -PathType Container)) {
    throw "Semantic memory runtime directory is missing: $MemoryRuntimeDirectory. Run installer\Fetch-MemoryRuntime.ps1 first."
}
$memoryRuntime = (Resolve-Path -LiteralPath $MemoryRuntimeDirectory).ProviderPath.TrimEnd('\')
```

  3. 闸门（放在 NSIS 编译之前；用 `$memoryRuntime` 作根）——11 个必需相对路径列表 `$requiredPayload`：7 个运行文件（同 Task 7 固定清单前 7 行相对路径）、`licenses/ONNX-Runtime-LICENSE.txt`、`licenses/ONNX-Runtime-ThirdPartyNotices.txt`、`licenses/bge-small-zh-v1.5-LICENSE.txt`、`NOTICE.txt`。对每个：`Test-Path -LiteralPath (Join-Path $memoryRuntime $relative) -PathType Leaf` 且 `Length -gt 0`，否则 `throw "Memory runtime payload is incomplete: $relative"`。再断言哈希（小写比较）：

```powershell
$licensePins = @{
    'licenses\ONNX-Runtime-LICENSE.txt' = 'c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674'
    'licenses\ONNX-Runtime-ThirdPartyNotices.txt' = 'c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622'
    'licenses\bge-small-zh-v1.5-LICENSE.txt' = '2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1'
}
```

  以及 `onnxruntime.dll` / `onnxruntime_providers_shared.dll` / `model_int8.onnx` 三个运行文件也校验上表 hash（tokenizer/config 只查非空即可，或一并固定也可）。`NOTICE.txt` 读取全文（`Get-Content -Raw -LiteralPath … -Encoding UTF8`）并断言包含 `onnxruntime`、`1.31.0`、`bge-small-zh-v1.5`、`licenses/ONNX-Runtime-ThirdPartyNotices.txt`，否则 `throw 'NOTICE.txt is missing required attribution text.'`。
  4. makensis 调用追加一个参数：` "/DMEMORY_RUNTIME_DIR=$memoryRuntime"`（注意该参数与已有参数同在一行续行；`$memoryRuntime` 可能含空格，整体已用双引号包住）。

- [ ] **8.2 改 `installer/AI-Tool.nsi`**：
  1. 文件头 `!include` 之后、`!define APP` 之前加：

```nsis
!ifndef MEMORY_RUNTIME_DIR
  !error "MEMORY_RUNTIME_DIR must point to the prepared resources\memory-runtime directory."
!endif
```

  2. 安装 `Section "安装"` 中，`File /oname=$Stage "${APP_BINARY}"` 与紧随的 `IfErrors stage_failed` 之后、`; Prepare uninstall metadata first …` 注释之前插入：

```nsis
    ; Semantic memory runtime payload (model, ONNX Runtime and license files).
    ClearErrors
    SetOverwrite on
    SetOutPath "$INSTDIR\resources\memory-runtime"
    File /r "${MEMORY_RUNTIME_DIR}\*.*"
    IfErrors stage_failed
    SetOverwrite try
    SetOutPath "$INSTDIR"
```

     （`SetOverwrite try` 与文件顶部 `SetOverwrite try` 一致，恢复以不影响后续逻辑；`SetOutPath "$INSTDIR"` 恢复原工作目录。失败跳 `stage_failed` → `RollBackInstall` → `Fail 4`。）
  3. `Function RollBackInstall`：在 `${If} $RegisteredDir == ""` 分支内、`SetOutPath "$TEMP"` 之前插入：

```nsis
        RMDir /r "$INSTDIR\resources\memory-runtime"
        RMDir "$INSTDIR\resources"
```

     （只清本安装器创建的目录；非全新安装不删除既有 payload——与设计一致：升级失败只保证 exe 与注册信息回滚。）
  4. `Fail 4` 文案改为（含新增指引且保留原意）：

```nsis
    !insertmacro Fail 4 "无法写入 AI Tool 程序文件，请检查安装目录和剩余磁盘空间。请从托盘退出正在运行的 AI Tool，并确认安装目录可写后重试。"
```

  5. `Section "Uninstall"`：`RMDir "$INSTDIR"`（卸载段最后一行 `RMDir` 之前）插入：

```nsis
    RMDir /r "$INSTDIR\resources\memory-runtime"
    RMDir "$INSTDIR\resources"
```

     位置在 `SetOutPath "$TEMP"` 之前（先清 payload 再回 TEMP）。
  6. 编译必须零警告（Build 脚本带 `/WX`）；`File /r` 与 `RMDir /r` 变量路径不再额外加引号。

- [ ] **8.3 改 `installer/Test-Installer.ps1`**（仅 GitHub 托管 runner 管理员可运行；本机不跑）：
  1. 顶部常量加 bge 许可的 hash `2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1` 与字节数 1141，及两个已知许可 hash（`c250d627…`、`c53a7650…`）；`$payload = Join-Path $installDir 'resources\memory-runtime'`。
  2. `Invoke-Setup '/S /UPDATE'` 的首次「缺失安装」断言之后、fresh install 之后的断言块里，加 `Assert-Payload`：fresh 安装后 `$payload` 下恰好 11 个文件；`onnxruntime.dll`、`onnxruntime_providers_shared.dll`、`bge-small-zh-v1.5-int8\model_int8.onnx`、`licenses\ONNX-Runtime-LICENSE.txt`、`licenses\ONNX-Runtime-ThirdPartyNotices.txt`、`licenses\bge-small-zh-v1.5-LICENSE.txt` 的 SHA-256 等于常量；`NOTICE.txt` 含 `onnxruntime` 与 `bge-small-zh-v1.5`。用本地 `function Assert-InstalledPayload([string]$Root)` 实现，升级成功后再调用一次（证明 `/UPDATE` 也替换了 payload）。
  3. 在既有「锁定 exe → `/S /UPDATE` 失败」用例之后、既有「`/S /UPDATE /D=$decoy` 成功」用例之前，加锁定 payload 用例：

```powershell
    $lockedPayload = [IO.File]::Open((Join-Path $payload 'onnxruntime.dll'), 'Open', 'Read', 'Read')
    try {
        $code = Invoke-Setup '/S /UPDATE'
        if ($code -eq 0) { throw 'Update unexpectedly accepted a locked memory runtime file.' }
        if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $oldHash) {
            throw 'Failed update altered the installed executable when the payload was locked.'
        }
    }
    finally { $lockedPayload.Dispose() }
```

     注意此时 `$oldHash` 需仍然是被篡改后的旧 exe 哈希（前面锁定 exe 的用例结束时 exe 未被改动，仍是 `$oldHash`；后续成功升级再比对 `$distHash`）。若该用例导致安装器弹出 `Fail 4` 信息框，`/S` 静默模式使其自动关闭——与非零退出码一致。
  4. 卸载断言加：`!(Test-Path -LiteralPath $payload)` 与 `!(Test-Path -LiteralPath (Join-Path $installDir 'resources'))`；既有用户数据/无关文件保留断言不变。
  5. 若 `Test-Installer.ps1` 还检查了 `Fail 4` 文案或 `AI-Tool.exe` 之外的其它行为，一并按现状适配，但不得删除既有断言。

- [ ] **8.4 改 `.github/workflows/release.yml`**：在名为 `Test and build Windows x64` 的 step 之后、`Package and smoke test installer` 之前插入：

```yaml
      - name: Fetch memory runtime
        shell: pwsh
        run: .\installer\Fetch-MemoryRuntime.ps1
```

  缩进与该 job 既有 step 的 `- name:`/`shell:`/`run:` 完全对齐（先读文件确认键名大小写）。不改 `on:`、权限、缓存、上传资产列表（安装包与其 `.sha256` 仍是两个上传资产）。

- [ ] **8.5 更新 `README.md`**：在现有「构建/安装包」相关小节末尾追加一小段（中文，与 README 风格一致）：

  - 打包前先获取本机语义检索运行时：`pwsh -File installer\Fetch-MemoryRuntime.ps1`（下载并校验 bge-small-zh-v1.5 int8 模型与 ONNX Runtime 1.31.0，输出到 `resources\memory-runtime`，该目录不入库）。
  - 安装包由 `installer\Build-Installer.ps1 -AppExecutable target\release\selection-spike.exe -Version <版本>` 生成；脚本会校验运行时 11 个文件（含许可与 NOTICE）后交给 NSIS 打包到 `AI-Tool-Setup-x64.exe`。
  - 开发/调试时用环境变量 `AI_TOOL_MEMORY_RUNTIME_DIR` 指向已准备好的运行时目录可覆盖默认查找位置（默认 `<exe 所在目录>\resources\memory-runtime`）；该变量在进程内首次语义检索时解析一次。
  - 语义检索完全离线运行；模型缺失或初始化失败时设置页显示「语义检索不可用：…当前仅使用关键词检索。」，检索退回关键词。

  不改 README 其它既有内容；版本号不升。

- [ ] **8.6 静态校验打包脚本（不需要真实安装）**：

```bash
cd "/d/AI Tool"
pwsh -NoProfile -Command '
foreach ($f in "installer\Fetch-MemoryRuntime.ps1", "installer\Build-Installer.ps1", "installer\Test-Installer.ps1") {
  $errors = $null
  [void][System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Get-Location) $f), [ref]$null, [ref]$errors)
  if ($errors.Count -gt 0) { throw "$f parse errors: $($errors | Out-String)" }
  Write-Host "$f syntax OK"
}
'
```

  然后（需 Task 7 的 `resources/memory-runtime` 已就绪且 Task 9 的 release exe 存在；若还没构建 release exe，可先用 `target\debug\selection-spike.exe` 试编一次安装器验证 NSIS 语法，Task 9 再用 release 产物正式打包）：

```bash
cd "/d/AI Tool"
pwsh -NoProfile -File installer/Build-Installer.ps1 -AppExecutable target\debug\selection-spike.exe -Version <Cargo.toml 的 version>
```

  期望：makensis `/WX` 无警告、退出码 0，输出 `target\distribution\AI-Tool-Setup-x64.exe` 与 `.sha256`。若 NSIS 报 `File: ... failed` 或变量未定义，修 `.nsi`/参数后重试（不要去掉 `/WX`）。`Test-Installer.ps1` 本机无法运行（要求 GitHub 托管 runner + 管理员），此行如实记录为「未在本机执行，由 release.yml 的 Windows runner 覆盖」。

---

## Task 9: 全量回归、真实模型探针、发布构建与打包验收

**Files:** 无新代码（除非发现缺陷，按所属任务修并重跑对应测试）。

**Interfaces:**
- Consumes: 全部前置任务；`resources/memory-runtime`（Task 7）。
- Produces: 交付证据：全量默认测试通过数/失败数/忽略数；真实模型探针结果；`target/release/selection-spike.exe`、`target/distribution/AI-Tool-Setup-x64.exe` 与其 `.sha256` 的大小与哈希；未在本机执行的项（GitHub runner 冒烟、本地安装/卸载）的清单。

- [ ] **9.1 工作树对账**：

```bash
cd "/d/AI Tool"
git status --short
git diff --stat
```

  期望新增/修改文件与各任务 Files 一致：`Cargo.toml`、`Cargo.lock`、`src/memory.rs`、`src/memory_semantic.rs`（新）、`src/main.rs`、`src/chat.rs`、`src/design.rs`、`src/preferences.rs`、`installer/Fetch-MemoryRuntime.ps1`（新）、`installer/licenses/bge-small-zh-v1.5-LICENSE.txt`（新）、`installer/Build-Installer.ps1`、`installer/AI-Tool.nsi`、`installer/Test-Installer.ps1`、`.github/workflows/release.yml`、`.gitignore`、`README.md`、`docs/superpowers/plans/2026-12-29-memory-semantic.md`（新）；不得出现 `resources/`、`target/` 下的入库文件或意外改动。**不提交**。

- [ ] **9.2 全量默认测试（无模型环境）**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
unset AI_TOOL_MEMORY_RUNTIME_DIR
cargo test --locked 2>&1 | tail -n 40
```

  期望：0 failed；`real_model_semantic_probe` 计为 ignored（连同仓库既有 ignored 测试一起被跳过）；记录 `test result:` 行的 passed / failed / ignored 数字。把 `test result:` 与失败测试名（若有）贴进回报。若失败，先判断是否回归（对照 `git stash` 不可用——工作树是基线改动，不要 stash；改为阅读失败断言与实现），修对应任务并重跑该过滤与全量。

- [ ] **9.3 真实模型探针**（需要完整运行时目录；用刚获取的仓库内目录）：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
export AI_TOOL_MEMORY_RUNTIME_DIR="D:/AI Tool/resources/memory-runtime"
cargo test --locked real_model_semantic_probe -- --ignored --nocapture
unset AI_TOOL_MEMORY_RUNTIME_DIR
```

  期望：1 passed（`real_model_semantic_probe`），无 panic；证明：语义召回命中 VS Code 偏好、字面无命中而语义命中「深色主题」、重复查询一致、meta/行数=8、更新命中新正文且行数不变、删除后行数 7 且不返回、清空后返回空、`status_text()` 为 Ready 文案。若失败，按断言定位（缺运行库 / 模型文件哈希 / LanceDB 路径 / 文案）并修复后重跑；不得为过测改弱断言（可修正计划 4.5 允许的查询措辞）。

- [ ] **9.4 发布构建**：

```bash
export CARGO_HOME=C:/rust/cargo RUSTUP_HOME=C:/rust/up PATH=/c/rust/cargo/bin:$PATH
cd "/d/AI Tool"
unset AI_TOOL_MEMORY_RUNTIME_DIR
cargo build --release --locked 2>&1 | tail -n 12
ls -l target/release/selection-spike.exe
```

  期望：退出码 0，生成 `target/release/selection-spike.exe`（无警告错误；记录大小与时间）。

- [ ] **9.5 打包正式安装器**（Task 7 运行时目录已就绪；再次运行 Fetch 确认幂等可跳过）：

```bash
cd "/d/AI Tool"
pwsh -NoProfile -File installer/Fetch-MemoryRuntime.ps1
$version = ((Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value)
pwsh -NoProfile -File installer/Build-Installer.ps1 -AppExecutable target\release\selection-spike.exe -Version $version
ls -l target/distribution/
cat target/distribution/AI-Tool-Setup-x64.exe.sha256
sha256sum target/distribution/AI-Tool-Setup-x64.exe
```

  （`$version` 行在 bash 里不可用——请在 bash 中直接写 `cargo metadata --no-deps --format-version 1 | python -c "import sys,json;print(json.load(sys.stdin)['packages'][0]['version'])"` 得到版本字符串，再以字面量传给 `-Version`。期望：Build 输出 `SHA-256: <hex>`；`.sha256` 文件内容为 `<hex>  AI-Tool-Setup-x64.exe`；`sha256sum` 与之一致；安装包大小记录到回报。）

- [ ] **9.6 如实列出未执行项**（写进最终回报，不得标为通过）：
  - `installer/Test-Installer.ps1` 本机无法运行（须 GitHub 托管 runner 且管理员）：安装 / 升级 / 锁 exe / 锁 payload DLL / 卸载与 payload 哈希断言由 `release.yml` 覆盖；本机最多按设计 §10.4 用管理员终端手动装一次新安装包核对 `%ProgramFiles%\AI Tool\resources\memory-runtime` 11 个文件与设置页文案，未做就写「未手动验证」。
  - GitHub Actions 工作流未在本机执行。
  - 未 commit / push / tag / 发布 release（除非用户另行要求）。

- [ ] **9.7 最终回报**：新增/修改文件清单；`cargo test --locked` 的 passed/failed/ignored；探针 passed 证据；release exe 与安装包大小、SHA-256；与计划的偏差与原因；未验证项。
