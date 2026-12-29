//! 跨对话长期记忆的语义检索：纯函数与编排层。
//!
//! 本文件当前只包含可免模型、免 LanceDB 测试的纯函数与编排缝隙；
//! 索引作业、后台线程与全局入口在后续任务中追加到同一文件顶部。

use crate::memory::{self, Memory, MemoryError};
use futures::TryStreamExt;
use lancedb::arrow::arrow_array::types::Float32Type;
use lancedb::arrow::arrow_array::{Array, FixedSizeListArray, Float32Array, Int64Array, RecordBatch, StringArray};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema, SchemaRef};
use lancedb::connection::Connection;
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use lancedb::Table;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::sync::Arc;
use std::time::Duration;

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
pub(crate) fn embedding_input(memory: &Memory) -> String {
    let mut out = memory.text.clone();
    if !memory.tags.is_empty() {
        out.push_str("\n标签：");
        out.push_str(&memory.tags.join("、"));
    }
    out
}

/// hex(sha256("memory-embed\0" + embedding_input(memory)))，小写 64 位。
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

/// 长度必须等于 MODEL_DIM；非有限值/零向量 → Err(String)。用 f64 累加。
pub(crate) fn normalize(vector: &[f32]) -> Result<Vec<f32>, String> {
    if vector.len() != MODEL_DIM {
        return Err(format!("嵌入维度不符：期望 {MODEL_DIM}，实际 {}", vector.len()));
    }
    for x in vector {
        if !x.is_finite() {
            return Err("嵌入向量包含非有限值".to_owned());
        }
    }
    let sum: f64 = vector.iter().map(|x| (*x as f64) * (*x as f64)).sum();
    if !(sum > 0.0) || !sum.is_finite() {
        return Err("嵌入向量范数为零或非有限".to_owned());
    }
    let norm = sum.sqrt();
    Ok(vector.iter().map(|x| (*x as f64 / norm) as f32).collect())
}

/// 1 - distance / 2，clamp 到 [-1.0, 1.0]；非有限 distance → 0.0。
pub(crate) fn similarity_from_distance(distance: f32) -> f32 {
    let value = 1.0 - distance / 2.0;
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn hybrid_rank(
    memories: &[Memory],
    query: &str,
    semantic: Option<&[Candidate]>,
    limit: usize,
) -> Vec<Memory> {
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
        if !candidate.similarity.is_finite() {
            continue;
        }
        let Some(memory) = live.get(candidate.id.as_str()) else {
            continue;
        };
        if content_hash(memory) != candidate.content_hash {
            continue;
        }
        let entry = best.entry(candidate.id.as_str()).or_insert(f32::NEG_INFINITY);
        if candidate.similarity > *entry {
            *entry = candidate.similarity;
        }
    }
    let mut semantic_order: Vec<(&str, f32)> = best.into_iter().collect();
    semantic_order.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut scores: HashMap<&str, f32> = HashMap::new();
    let literal = memory::search(memories, query, memory::SEARCH_MAX_LIMIT);
    for (index, memory) in literal.iter().enumerate() {
        *scores.entry(memory.id.as_str()).or_insert(0.0) += 1.0 / (RRF_K + index as f32 + 1.0);
    }
    for (index, (id, _)) in semantic_order.iter().take(SEMANTIC_CANDIDATES).enumerate() {
        *scores.entry(id).or_insert(0.0) += 1.0 / (RRF_K + index as f32 + 1.0);
    }
    let mut ranked: Vec<&Memory> = memories.iter().filter(|m| !m.deleted && scores.contains_key(m.id.as_str())).collect();
    ranked.sort_by(|a, b| {
        scores[b.id.as_str()]
            .total_cmp(&scores[a.id.as_str()])
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    ranked.into_iter().take(limit).cloned().collect()
}

fn search_with(
    list: Vec<Memory>,
    query: &str,
    limit: usize,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>,
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,
) -> Result<Vec<Memory>, MemoryError> {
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

fn recall_with(
    list: Vec<Memory>,
    query: &str,
    candidates: impl FnOnce() -> Result<Vec<Candidate>, String>,
    reread: impl FnOnce() -> Result<Vec<Memory>, MemoryError>,
) -> Result<Vec<Memory>, MemoryError> {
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

type RowMap = BTreeMap<String, Row>;

fn row_of(memory: &Memory) -> Option<Row> {
    Some(Row {
        revision: i64::try_from(memory.revision).ok()?,
        updated_at: i64::try_from(memory.updated_at).ok()?,
        device: memory.device.clone(),
        content_hash: content_hash(memory),
    })
}

fn table_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("revision", DataType::Int64, false),
        Field::new("updated_at", DataType::Int64, false),
        Field::new("device", DataType::Utf8, false),
        Field::new("content_hash", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), MODEL_DIM as i32),
            false,
        ),
    ]))
}

fn schema_matches(schema: &Schema) -> bool {
    let fields = schema.fields();
    if fields.len() != 6 {
        return false;
    }
    let expected: [(&str, DataType); 5] = [
        ("id", DataType::Utf8),
        ("revision", DataType::Int64),
        ("updated_at", DataType::Int64),
        ("device", DataType::Utf8),
        ("content_hash", DataType::Utf8),
    ];
    for (index, (name, data_type)) in expected.iter().enumerate() {
        if fields[index].name().as_str() != *name || fields[index].data_type() != data_type {
            return false;
        }
    }
    let vector = &fields[5];
    if vector.name().as_str() != "vector" {
        return false;
    }
    match vector.data_type() {
        DataType::FixedSizeList(item, size) => {
            *size == MODEL_DIM as i32 && item.name().as_str() == "item" && item.data_type() == &DataType::Float32
        }
        _ => false,
    }
}

fn meta_json() -> String {
    serde_json::json!({"schema": INDEX_SCHEMA, "model": MODEL_ID, "dim": MODEL_DIM}).to_string()
}

fn build_batch(ids: &[String], want: &RowMap, vectors: &[Vec<f32>]) -> Result<RecordBatch, String> {
    if ids.len() != vectors.len() {
        return Err(format!("嵌入结果条数不符：期望 {}，实际 {}", ids.len(), vectors.len()));
    }
    let mut revisions = Vec::with_capacity(ids.len());
    let mut updated = Vec::with_capacity(ids.len());
    let mut devices = Vec::with_capacity(ids.len());
    let mut hashes = Vec::with_capacity(ids.len());
    for id in ids {
        let row = want.get(id).ok_or_else(|| format!("缺少待索引的记忆行：{id}"))?;
        revisions.push(row.revision);
        updated.push(row.updated_at);
        devices.push(row.device.as_str());
        hashes.push(row.content_hash.as_str());
    }
    for vector in vectors {
        if vector.len() != MODEL_DIM {
            return Err(format!("向量维度不符：期望 {MODEL_DIM}，实际 {}", vector.len()));
        }
    }
    let list_array = FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
        vectors
            .iter()
            .map(|vector| Some(vector.iter().map(|value| Some(*value)).collect::<Vec<_>>()))
            .collect::<Vec<_>>()
            .into_iter(),
        MODEL_DIM as i32,
    );
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(StringArray::from(ids.iter().map(String::as_str).collect::<Vec<_>>())),
        Arc::new(Int64Array::from(revisions)),
        Arc::new(Int64Array::from(updated)),
        Arc::new(StringArray::from(devices)),
        Arc::new(StringArray::from(hashes)),
        Arc::new(list_array),
    ];
    RecordBatch::try_new(table_schema(), columns).map_err(|error| error.to_string())
}

enum Failure {
    Init(String),
    Job(String),
    Index(String),
}

fn column_as<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, Failure> {
    batch
        .column_by_name(name)
        .and_then(|column| column.as_any().downcast_ref::<T>())
        .ok_or_else(|| Failure::Index(format!("语义索引列缺失或类型不符：{name}")))
}

async fn attempt(
    index_dir: &Path,
    records: &[Memory],
    want: &RowMap,
    query: &str,
    embedder: &mut Option<Box<dyn Embedder>>,
    load_model: &mut dyn FnMut() -> Result<Box<dyn Embedder>, String>,
) -> Result<Vec<Candidate>, Failure> {
    let lance = |error: lancedb::Error| Failure::Index(error.to_string());
    // A. 目录与 meta：缺 → 建；存在但非法/字段不符 → Failure::Index（由 run_job 删目录重建）。
    let meta_path = index_dir.join(INDEX_META);
    match std::fs::read_to_string(&meta_path) {
        Ok(text) => {
            #[derive(serde::Deserialize)]
            struct Meta {
                schema: u32,
                model: String,
                dim: usize,
            }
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
    let batches: Vec<RecordBatch> = table
        .query()
        .select(Select::Columns(vec![
            "id".into(),
            "revision".into(),
            "updated_at".into(),
            "device".into(),
            "content_hash".into(),
        ]))
        .execute()
        .await
        .map_err(lance)?
        .try_collect()
        .await
        .map_err(lance)?;
    let mut existing: HashMap<String, Row> = HashMap::new();
    for batch in &batches {
        let ids = column_as::<StringArray>(batch, "id")?;
        let revisions = column_as::<Int64Array>(batch, "revision")?;
        let updated = column_as::<Int64Array>(batch, "updated_at")?;
        let devices = column_as::<StringArray>(batch, "device")?;
        let hashes = column_as::<StringArray>(batch, "content_hash")?;
        for index in 0..batch.num_rows() {
            let id = ids.value(index);
            if !memory::is_valid_id(id) {
                return Err(Failure::Index("语义索引行 id 非法".to_owned()));
            }
            // 同 id 重复行：后写覆盖先写，后续按「四元组不全等」删整 id。
            existing.insert(
                id.to_owned(),
                Row {
                    revision: revisions.value(index),
                    updated_at: updated.value(index),
                    device: devices.value(index).to_owned(),
                    content_hash: hashes.value(index).to_owned(),
                },
            );
        }
    }
    // D. 删陈旧行（id 不在 want，或四元组不全等）。stale 排序后逐个 delete 谓词。
    let mut stale: Vec<String> = existing
        .iter()
        .filter_map(|(id, row)| (want.get(id) != Some(row)).then(|| id.clone()))
        .collect();
    stale.sort();
    for id in &stale {
        // 只有通过 memory::is_valid_id 的 id 才会到达这里。
        let predicate = format!("id = '{id}'");
        table.delete(predicate.as_str()).await.map_err(lance)?;
    }
    // E. 计算 missing：want 中 existing.get(id) != Some(row) 的 id，按 BTreeMap 顺序（id 升序）。
    let missing: Vec<String> = want
        .iter()
        .filter(|(id, row)| existing.get(id.as_str()) != Some(*row))
        .map(|(id, _)| id.clone())
        .collect();
    // F. want 为空 → 返回空（不加载模型、不嵌查询）。
    if want.is_empty() {
        return Ok(Vec::new());
    }
    // G. 需要嵌入（want 非空）→ 按需加载模型。
    if embedder.is_none() {
        *embedder = Some(load_model().map_err(Failure::Init)?);
    }
    let model: &mut Box<dyn Embedder> = embedder.as_mut().expect("已加载");
    // H. missing 非空 → 嵌入并写入；任何嵌入/校验失败都是 Job，不写索引。
    if !missing.is_empty() {
        let inputs: Vec<String> = missing
            .iter()
            .map(|id| {
                let memory = records.iter().find(|memory| &memory.id == id).expect("want 来自 records");
                embedding_input(memory)
            })
            .collect();
        let vectors = model.embed(&inputs).map_err(|error| Failure::Job(format!("本地嵌入失败：{error}")))?;
        if vectors.len() != inputs.len() {
            return Err(Failure::Job(format!("嵌入结果条数不符：期望 {}，实际 {}", inputs.len(), vectors.len())));
        }
        let mut normalized: Vec<Vec<f32>> = Vec::with_capacity(vectors.len());
        for vector in &vectors {
            normalized.push(normalize(vector).map_err(Failure::Job)?);
        }
        let batch = build_batch(&missing, want, &normalized).map_err(Failure::Job)?;
        table.add(batch).execute().await.map_err(lance)?;
    }
    // I. 查询嵌入：恰好 1 条。
    let query_vectors = model
        .embed(&[query.to_owned()])
        .map_err(|error| Failure::Job(format!("本地嵌入失败：{error}")))?;
    if query_vectors.len() != 1 {
        return Err(Failure::Job("查询嵌入结果条数不符".to_owned()));
    }
    let query_vector = normalize(&query_vectors[0]).map_err(Failure::Job)?;
    // J. kNN → 过滤 → 排序 → 截断。
    let batches: Vec<RecordBatch> = table
        .query()
        .limit(SEMANTIC_CANDIDATES)
        .nearest_to(query_vector.as_slice())
        .map_err(lance)?
        .execute()
        .await
        .map_err(lance)?
        .try_collect()
        .await
        .map_err(lance)?;
    let mut found: Vec<Candidate> = Vec::new();
    for batch in &batches {
        let ids = column_as::<StringArray>(batch, "id")?;
        let hashes = column_as::<StringArray>(batch, "content_hash")?;
        let distances = column_as::<Float32Array>(batch, "_distance")?;
        for index in 0..batch.num_rows() {
            let id = ids.value(index);
            let Some(row) = want.get(id) else { continue };
            let hash = hashes.value(index);
            if hash.len() != 64 || !hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
                continue;
            }
            if hash != row.content_hash {
                continue;
            }
            let distance = distances.value(index);
            if !distance.is_finite() {
                continue;
            }
            let similarity = similarity_from_distance(distance);
            if !similarity.is_finite() || similarity < SEMANTIC_MIN_SIMILARITY {
                continue;
            }
            found.push(Candidate { id: id.to_owned(), content_hash: hash.to_owned(), similarity });
        }
    }
    found.sort_by(|a, b| b.similarity.total_cmp(&a.similarity).then_with(|| a.id.cmp(&b.id)));
    found.truncate(SEMANTIC_CANDIDATES);
    Ok(found)
}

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

// ---- Task 4: 后台线程、ORT/fastembed、全局入口 ----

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

struct Job {
    store: memory::Store,
    query: String,
    reply: Sender<Result<Vec<Candidate>, String>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Status {
    Pending,
    Ready,
    Unavailable(String),
}

pub(crate) fn clean_reason(reason: &str) -> String {
    let sanitized: String = reason.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect();
    let collapsed: String = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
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
        Err(JobFailure::Job(reason)) => *status = Status::Unavailable(clean_reason(&reason)),
        Err(JobFailure::Init(reason)) => {
            let reason = clean_reason(&reason);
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

// fastembed 8.1.2 / ort 2.0.0-rc.15 实际把 Environment 导出在 ort::environment 模块，
// 而不是 ort 根（计划写作 ort::Environment）；仅路径适配，行为不变。
pub(crate) fn ort_environment(runtime_dir: &Path) -> Result<ort::environment::Environment, String> {
    static ORT_ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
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
        // fastembed 8.1.2 的 embed 接收 impl AsRef<[S]>（不是迭代器）；直接传切片，行为不变。
        self.model
            .embed(texts, None)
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
            match response.recv() {
                Ok(result) => return result,
                Err(_) => {
                    // 空闲退出竞态：工作线程可能在 recv_timeout 超时后、本端丢弃 receiver 前退出，
                    // 此时 send 已成功但回包通道已断开；清句柄后重建一次，第二次仍断开才报错。
                    let mut worker = WORKER.lock().unwrap_or_else(|error| error.into_inner());
                    *worker = None;
                    if attempt == 1 {
                        return Err("语义索引线程意外退出".to_owned());
                    }
                    continue;
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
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

    /// 嵌入条数不符用例：忽略输入，固定返回 count 个 unit(0)。
    struct ShortEmbedder(usize);

    impl Embedder for ShortEmbedder {
        fn embed(&mut self, _texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
            Ok(vec![unit(0); self.0])
        }
    }

    fn log() -> Rc<RefCell<Vec<Vec<String>>>> {
        Rc::new(RefCell::new(Vec::new()))
    }

    fn unit(index: usize) -> Vec<f32> {
        // 第 index 维为 1，其余 0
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
            let batches: Vec<RecordBatch> = table
                .query()
                .select(Select::Columns(vec!["id".into(), "revision".into(), "updated_at".into(), "device".into(), "content_hash".into()]))
                .execute()
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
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

    /// 断言索引行与记录一致：`(revision, updated_at, device, content_hash)`。
    fn assert_row_matches(rows: &BTreeMap<String, (i64, i64, String, String)>, memory: &Memory) {
        let row = row_of(memory).unwrap();
        assert_eq!(
            rows.get(&memory.id),
            Some(&(row.revision, row.updated_at, row.device.clone(), row.content_hash.clone())),
            "索引行与记录不一致：{}",
            memory.id
        );
        assert_eq!(row.content_hash, content_hash(memory));
    }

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

    fn tombstone(id: &str, updated_at: u64) -> Memory {
        let mut record = memory(id, "", &[], updated_at);
        record.deleted = true;
        record
    }

    fn ids(memories: &[Memory]) -> Vec<&str> {
        memories.iter().map(|record| record.id.as_str()).collect()
    }

    #[test]
    fn embedding_input_appends_tags_after_text() {
        let plain = memory("m-000000000001", "正文", &[], 10);
        assert_eq!(embedding_input(&plain), "正文");
        let tagged = memory("m-000000000002", "正文", &["Rust", "偏好"], 10);
        assert_eq!(embedding_input(&tagged), "正文\n标签：Rust、偏好");
        let empty_tag = memory("m-000000000003", "正文", &[""], 10);
        assert_eq!(embedding_input(&empty_tag), "正文\n标签：");
    }

    #[test]
    fn content_hash_is_lowercase_sha256_of_embedding_input() {
        use sha2::{Digest, Sha256};
        let record = memory("m-00000000000a", "正文", &["Rust", "偏好"], 10);
        let mut hasher = Sha256::new();
        hasher.update(b"memory-embed\0");
        hasher.update(embedding_input(&record).as_bytes());
        let expected: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        let hash = content_hash(&record);
        assert_eq!(hash.len(), 64);
        assert!(hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(hash, expected);
        assert_eq!(content_hash(&record), hash);
        let other_tags = memory("m-00000000000a", "正文", &["偏好"], 10);
        assert_ne!(content_hash(&other_tags), hash);
        let same = memory("m-00000000000a", "正文", &["Rust", "偏好"], 10);
        assert_eq!(content_hash(&same), hash);
        let swapped = memory("m-00000000000a", "正文", &["偏好", "Rust"], 10);
        assert_ne!(content_hash(&swapped), hash);
    }

    #[test]
    fn normalize_scales_to_unit_length_and_rejects_bad_vectors() {
        let mut unit = vec![0.0f32; MODEL_DIM];
        unit[0] = 3.0;
        unit[1] = 4.0;
        let scaled = normalize(&unit).expect("3-4-5 向量应能归一化");
        assert_eq!(scaled.len(), MODEL_DIM);
        assert!((scaled[0] - 0.6).abs() < 1e-6, "{}", scaled[0]);
        assert!((scaled[1] - 0.8).abs() < 1e-6, "{}", scaled[1]);
        assert!(scaled[2..].iter().all(|value| *value == 0.0));
        let mut huge = vec![0.0f32; MODEL_DIM];
        huge[0] = 1e38;
        huge[1] = 1e38;
        let scaled = normalize(&huge).expect("f64 累加不应溢出");
        let expected = std::f32::consts::FRAC_1_SQRT_2;
        assert!((scaled[0] - expected).abs() < 1e-6, "{}", scaled[0]);
        assert!((scaled[1] - expected).abs() < 1e-6, "{}", scaled[1]);
        assert!(scaled.iter().all(|value| value.is_finite()));
        assert!(normalize(&vec![0.0f32; MODEL_DIM]).is_err());
        let mut nan = vec![0.0f32; MODEL_DIM];
        nan[3] = f32::NAN;
        assert!(normalize(&nan).is_err());
        let mut infinite = vec![0.0f32; MODEL_DIM];
        infinite[5] = f32::INFINITY;
        assert!(normalize(&infinite).is_err());
        let mut negative_infinite = vec![0.0f32; MODEL_DIM];
        negative_infinite[7] = f32::NEG_INFINITY;
        assert!(normalize(&negative_infinite).is_err());
        let short = vec![0.0f32; MODEL_DIM - 1];
        assert_eq!(
            normalize(&short).unwrap_err(),
            format!("嵌入维度不符：期望 {MODEL_DIM}，实际 {}", MODEL_DIM - 1)
        );
    }

    #[test]
    fn similarity_from_distance_maps_and_clamps() {
        assert_eq!(similarity_from_distance(0.0), 1.0);
        assert_eq!(similarity_from_distance(2.0), 0.0);
        assert_eq!(similarity_from_distance(3.0), -0.5);
        assert_eq!(similarity_from_distance(100.0), -1.0);
        assert_eq!(similarity_from_distance(f32::NAN), 0.0);
        for distance in [-100.0f32, -2.0, 0.0, 0.5, 1.0, 2.0, 3.0, 4.0, 100.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            let similarity = similarity_from_distance(distance);
            assert!(similarity.is_finite(), "distance={distance}");
            assert!((-1.0..=1.0).contains(&similarity), "distance={distance} similarity={similarity}");
        }
    }

    #[test]
    fn hybrid_rank_without_semantic_matches_literal_search_exactly() {
        let list = vec![
            memory("m-00000000000a", "Rust 所有权与借用检查", &["Rust", "笔记"], 30),
            memory("m-00000000000b", "记忆检索的混合排序", &["记忆"], 20),
            memory("m-00000000000c", "Rust 记忆 检索 实践", &[], 20),
            memory("m-00000000000d", "与检索无关的日常记录", &["生活"], 50),
            memory("m-00000000000e", "记忆 记忆 检索 Rust", &["Rust"], 10),
            tombstone("m-00000000000f", 99),
            memory("m-000000000010", "偏好深色主题", &["偏好"], 25),
            memory("m-000000000011", "记忆检索", &["记忆", "检索"], 20),
            memory("m-000000000012", "Rust", &[], 20),
            memory("m-000000000013", "note about memory retrieval", &["rust"], 5),
        ];
        let empty_semantic: [Candidate; 0] = [];
        for query in ["Rust", "记忆 检索", "，。", ""] {
            for limit in [0usize, 1, 5, 20, 100] {
                assert_eq!(
                    hybrid_rank(&list, query, None, limit),
                    memory::search(&list, query, limit),
                    "query={query:?} limit={limit}"
                );
                assert_eq!(
                    hybrid_rank(&list, query, Some(&empty_semantic), limit),
                    memory::search(&list, query, limit),
                    "query={query:?} limit={limit}"
                );
            }
        }
    }

    #[test]
    fn hybrid_rank_applies_rrf_to_literal_and_semantic_ranks() {
        let a = memory("m-00000000000a", "Rust Rust", &[], 10);
        let b = memory("m-00000000000b", "Rust", &[], 10);
        let c = memory("m-00000000000c", "只有语义命中", &[], 10);
        let list = vec![a.clone(), b.clone(), c.clone()];
        assert_eq!(
            ids(&memory::search(&list, "Rust", memory::SEARCH_MAX_LIMIT)),
            vec!["m-00000000000a", "m-00000000000b"]
        );
        let semantic = vec![candidate_for(&b, 0.9), candidate_for(&c, 0.8)];
        // A=1/61，B=1/62+1/61，C=1/62 → B > A > C。
        let ranked = hybrid_rank(&list, "Rust", Some(&semantic), 10);
        assert_eq!(ids(&ranked), vec!["m-00000000000b", "m-00000000000a", "m-00000000000c"]);
        assert_eq!(ids(&hybrid_rank(&list, "Rust", Some(&semantic), 2)), vec!["m-00000000000b", "m-00000000000a"]);
    }

    #[test]
    fn hybrid_rank_accepts_semantic_candidates_below_the_floor() {
        let record = memory("m-00000000000a", "晚餐吃了面条", &[], 10);
        let semantic = vec![candidate_for(&record, 0.05)];
        assert!(0.05 < SEMANTIC_MIN_SIMILARITY);
        assert_eq!(hybrid_rank(&[record.clone()], "Rust", Some(&semantic), 5), vec![record]);
    }

    #[test]
    fn hybrid_rank_drops_unbacked_and_stale_candidates() {
        let top = memory("m-00000000000a", "Rust 指南", &[], 10);
        let stale_literal = memory("m-00000000000b", "Rust 旧正文", &[], 20);
        let valid_other = memory("m-00000000000c", "它只是语义相近", &[], 5);
        let stale_only = memory("m-00000000000d", "旧版本内容", &[], 30);
        let nan_mem = memory("m-00000000000e", "晚饭", &[], 12);
        let inf_mem = memory("m-00000000000f", "散步", &[], 13);
        let neg_inf_mem = memory("m-000000000010", "听歌", &[], 14);
        let deleted = tombstone("m-000000000011", 50);
        let list = vec![
            top.clone(),
            stale_literal.clone(),
            valid_other.clone(),
            stale_only.clone(),
            nan_mem.clone(),
            inf_mem.clone(),
            neg_inf_mem.clone(),
            deleted.clone(),
        ];
        let semantic = vec![
            Candidate {
                id: stale_literal.id.clone(),
                content_hash: content_hash(&memory(&stale_literal.id, "Rust 新正文", &[], 20)),
                similarity: 0.99,
            },
            Candidate { id: stale_only.id.clone(), content_hash: "f".repeat(64), similarity: 0.95 },
            Candidate { id: deleted.id.clone(), content_hash: content_hash(&deleted), similarity: 0.97 },
            Candidate { id: "m-0000000000ff".to_owned(), content_hash: "a".repeat(64), similarity: 0.98 },
            candidate_for(&nan_mem, f32::NAN),
            candidate_for(&inf_mem, f32::INFINITY),
            candidate_for(&neg_inf_mem, f32::NEG_INFINITY),
            candidate_for(&valid_other, 0.10),
        ];
        let ranked = hybrid_rank(&list, "Rust", Some(&semantic), 10);
        // 字面名次：stale_literal(1) → top(2)；唯一有效语义候选 valid_other 排语义第 1。
        // stale_literal 与 valid_other 同为 1/61，updated_at 20 > 5 → stale_literal、valid_other；top=1/62。
        assert_eq!(ids(&ranked), vec!["m-00000000000b", "m-00000000000c", "m-00000000000a"]);
        assert_eq!(ranked.iter().filter(|record| record.id == stale_literal.id).count(), 1);
        for dropped in [
            "m-00000000000d",
            "m-00000000000e",
            "m-00000000000f",
            "m-000000000010",
            "m-000000000011",
            "m-0000000000ff",
        ] {
            assert!(!ranked.iter().any(|record| record.id == dropped), "不应出现 {dropped}");
        }
    }

    #[test]
    fn hybrid_rank_dedupes_semantic_ids_and_keeps_highest() {
        let x = memory("m-00000000000a", "苹果", &[], 10);
        let c = memory("m-00000000000c", "橘子", &[], 5);
        let list = vec![x.clone(), c.clone()];
        // 同 id 给 0.2、0.9，C 给 0.8：X 只占一个语义名次（最高 0.9），C 为第 2 名。
        // X=1/61，C=1/62 → X、C。
        let semantic = vec![candidate_for(&x, 0.2), candidate_for(&c, 0.8), candidate_for(&x, 0.9)];
        assert_eq!(ids(&hybrid_rank(&list, "Rust", Some(&semantic), 10)), vec!["m-00000000000a", "m-00000000000c"]);
        let semantic = vec![candidate_for(&x, 0.9), candidate_for(&x, 0.2), candidate_for(&c, 0.8)];
        assert_eq!(ids(&hybrid_rank(&list, "Rust", Some(&semantic), 10)), vec!["m-00000000000a", "m-00000000000c"]);
        // 若重复计数，X 会因多出的 RRF 分数压过字面第 1 名 L（二者本应同为 1/61，由 updated_at 决胜）。
        let literal = memory("m-00000000000d", "Rust 条目", &[], 999);
        let list = vec![literal.clone(), x.clone()];
        let semantic = vec![candidate_for(&x, 0.2), candidate_for(&x, 0.9)];
        assert_eq!(ids(&hybrid_rank(&list, "Rust", Some(&semantic), 10)), vec!["m-00000000000d", "m-00000000000a"]);
    }

    #[test]
    fn hybrid_rank_breaks_rrf_ties_by_updated_at_then_id() {
        // 字面名次 X=1、Y=2（X 正文多命中一次）；语义名次 Y=1、X=2 → 二者 RRF 同为 1/61+1/62。
        let x_old = memory("m-00000000000b", "Rust Rust", &[], 200);
        let y_old = memory("m-00000000000a", "Rust", &[], 100);
        let list = vec![x_old.clone(), y_old.clone()];
        let semantic = vec![candidate_for(&y_old, 0.9), candidate_for(&x_old, 0.8)];
        assert_eq!(
            ids(&hybrid_rank(&list, "Rust", Some(&semantic), 10)),
            vec!["m-00000000000b", "m-00000000000a"]
        );
        // updated_at 相同 → id 字典序小者在前（Y 的 id 更小）。
        let x = memory("m-00000000000b", "Rust Rust", &[], 50);
        let y = memory("m-00000000000a", "Rust", &[], 50);
        let list = vec![x.clone(), y.clone()];
        let semantic = vec![candidate_for(&y, 0.9), candidate_for(&x, 0.8)];
        assert_eq!(
            ids(&hybrid_rank(&list, "Rust", Some(&semantic), 10)),
            vec!["m-00000000000a", "m-00000000000b"]
        );
    }

    #[test]
    fn hybrid_rank_clamps_limit_and_never_repeats_entries() {
        let mut list: Vec<Memory> = (1..=25u32)
            .map(|n| memory(&format!("m-{n:012x}"), &format!("Rust 条目 {n}"), &[], 100 + u64::from(n)))
            .collect();
        list.push(tombstone("m-0000000000f0", 999));
        list.push(tombstone("m-0000000000f1", 998));
        let mut semantic: Vec<Candidate> = list[..25]
            .iter()
            .enumerate()
            .map(|(index, record)| candidate_for(record, 0.9 - index as f32 * 0.01))
            .collect();
        semantic.push(candidate_for(&list[0], 0.5));
        semantic.push(candidate_for(&list[25], 0.99));
        let one = hybrid_rank(&list, "Rust", Some(&semantic), 0);
        assert_eq!(one.len(), 1);
        assert!(!one[0].deleted);
        assert_eq!(hybrid_rank(&list, "Rust", Some(&semantic), 100).len(), 20);
        assert_eq!(hybrid_rank(&list, "Rust", None, 0).len(), 1);
        assert_eq!(hybrid_rank(&list, "Rust", None, 100).len(), 20);
        for option in [Some(&semantic[..]), None] {
            let ranked = hybrid_rank(&list, "Rust", option, 100);
            assert_eq!(ranked.len(), 20);
            let set: std::collections::HashSet<&str> = ranked.iter().map(|record| record.id.as_str()).collect();
            assert_eq!(set.len(), ranked.len());
            assert!(ranked.iter().all(|record| !record.deleted));
            assert!(ranked
                .iter()
                .all(|record| list.iter().any(|source| source.id == record.id && source.updated_at == record.updated_at)));
        }
    }

    #[test]
    fn search_with_uses_fresh_list_when_semantic_succeeds() {
        let a = "m-00000000000a";
        let b = "m-00000000000b";
        let old_list = vec![memory(a, "旧正文 无关", &[], 10)];
        let fresh = vec![memory(a, "新正文 Rust", &[], 10), memory(b, "新增条目", &[], 5)];
        let cands = vec![candidate_for(&fresh[0], 0.9), candidate_for(&fresh[1], 0.8)];
        let candidate_calls = Cell::new(0);
        let reread_calls = Cell::new(0);
        let result = search_with(
            old_list,
            "Rust",
            5,
            || {
                candidate_calls.set(candidate_calls.get() + 1);
                Ok(cands.clone())
            },
            || {
                reread_calls.set(reread_calls.get() + 1);
                Ok(fresh.clone())
            },
        )
        .expect("搜索应成功");
        assert_eq!(candidate_calls.get(), 1);
        assert_eq!(reread_calls.get(), 1);
        assert_eq!(result.len(), 2);
        assert_eq!(ids(&result), vec![a, b]);
        assert_eq!(result[0].text, "新正文 Rust");
        assert_eq!(result, hybrid_rank(&fresh, "Rust", Some(&cands), 5));
    }

    #[test]
    fn search_with_falls_back_to_prefetched_list_without_rereading() {
        let list = vec![
            memory("m-00000000000a", "Rust 指南", &["Rust"], 10),
            memory("m-00000000000b", "无关条目", &[], 20),
        ];
        let result = search_with(list.clone(), "Rust", 5, || Err("炸了".to_owned()), || panic!("不应 reread"))
            .expect("应回退字面");
        assert_eq!(result, memory::search(&list, "Rust", 5));
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn search_with_empty_tokens_skips_both_closures() {
        let list = vec![
            memory("m-00000000000a", "Rust 指南", &[], 10),
            memory("m-00000000000b", "记忆检索", &["记忆"], 20),
        ];
        let result = search_with(list.clone(), "，，。", 3, || panic!("不应调用候选"), || panic!("不应 reread"))
            .expect("空 token 应成功");
        assert_eq!(result, memory::search(&list, "，，。", 3));
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn search_with_empty_list_returns_empty_without_candidates() {
        let result = search_with(Vec::new(), "Rust", 5, || panic!("不应调用候选"), || panic!("不应 reread"))
            .expect("空列表应成功");
        assert!(result.is_empty());
    }

    #[test]
    fn search_with_propagates_reread_error() {
        let list = vec![memory("m-00000000000a", "Rust 指南", &[], 10)];
        let error = search_with(list, "Rust", 5, || Ok(Vec::new()), || Err(MemoryError::Io("盘坏了".into()))).unwrap_err();
        assert!(matches!(error, MemoryError::Io(ref message) if message == "盘坏了"));
        assert_eq!(error, MemoryError::Io("盘坏了".to_owned()));
    }

    #[test]
    fn search_with_clamps_limit_before_literal() {
        let list: Vec<Memory> = (1..=25u32)
            .map(|n| memory(&format!("m-{n:012x}"), &format!("Rust 条目 {n}"), &[], 100 + u64::from(n)))
            .collect();
        let one = search_with(list.clone(), "Rust", 0, || Err("索引不可用".to_owned()), || panic!("不应 reread"))
            .expect("应回退字面");
        assert_eq!(one, memory::search(&list, "Rust", 1));
        let many = search_with(list.clone(), "Rust", 999, || Err("索引不可用".to_owned()), || panic!("不应 reread"))
            .expect("应回退字面");
        assert_eq!(many, memory::search(&list, "Rust", 999));
        assert_eq!(many.len(), 20);
        let empty: [Candidate; 0] = [];
        assert_eq!(hybrid_rank(&list, "Rust", Some(&empty), 999).len(), 20);
    }

    #[test]
    fn recall_with_falls_back_to_pure_literal_ranking() {
        let list: Vec<Memory> = (1..=12u32)
            .map(|n| memory(&format!("m-{n:012x}"), &format!("Rust 条目 {n}"), &[], 100 + u64::from(n)))
            .collect();
        let result = recall_with(list.clone(), "Rust", || Err("索引不可用".to_owned()), || panic!("不应 reread"))
            .expect("应回退字面");
        assert_eq!(result, hybrid_rank(&list, "Rust", None, memory::RECALL_LIMIT));
        assert_eq!(result.len(), memory::RECALL_LIMIT);
        assert_eq!(result, memory::search(&list, "Rust", memory::RECALL_LIMIT));
    }

    #[test]
    fn recall_with_uses_fresh_list_on_success() {
        let old_list = vec![memory("m-0000000000aa", "预读列表里的旧条目", &[], 1)];
        let fresh: Vec<Memory> = (1..=10u32)
            .map(|n| memory(&format!("m-{n:012x}"), &format!("新鲜 Rust 条目 {n}"), &[], 100 + u64::from(n)))
            .collect();
        let cands = vec![candidate_for(&fresh[0], 0.9), candidate_for(&fresh[1], 0.8), candidate_for(&fresh[2], 0.7)];
        let reread_calls = Cell::new(0);
        let candidate_calls = Cell::new(0);
        let result = recall_with(
            old_list,
            "Rust",
            || {
                candidate_calls.set(candidate_calls.get() + 1);
                Ok(cands.clone())
            },
            || {
                reread_calls.set(reread_calls.get() + 1);
                Ok(fresh.clone())
            },
        )
        .expect("召回应成功");
        assert_eq!(candidate_calls.get(), 1);
        assert_eq!(reread_calls.get(), 1);
        assert_eq!(result, hybrid_rank(&fresh, "Rust", Some(&cands), memory::RECALL_LIMIT));
        assert_eq!(result.len(), memory::RECALL_LIMIT);
        assert!(result.iter().all(|record| record.text.starts_with("新鲜 Rust 条目")));
        assert!(!result.iter().any(|record| record.id == "m-0000000000aa"));
    }

    #[test]
    fn recall_with_short_circuits() {
        let list = vec![memory("m-00000000000a", "Rust 指南", &[], 10)];
        let empty_tokens = recall_with(list.clone(), "，，。", || panic!("不应调用候选"), || panic!("不应 reread"))
            .expect("空 token 应成功");
        assert!(empty_tokens.is_empty());
        let empty_list = recall_with(Vec::new(), "Rust", || panic!("不应调用候选"), || panic!("不应 reread"))
            .expect("空列表应成功");
        assert!(empty_list.is_empty());
    }

    #[test]
    fn recall_with_propagates_reread_error() {
        let list = vec![memory("m-00000000000a", "Rust 指南", &[], 10)];
        let error = recall_with(list, "Rust", || Ok(Vec::new()), || Err(MemoryError::Io("盘坏了".into()))).unwrap_err();
        assert!(matches!(error, MemoryError::Io(ref message) if message == "盘坏了"));
        assert_eq!(error, MemoryError::Io("盘坏了".to_owned()));
    }

    #[test]
    fn run_job_with_empty_tokens_touches_nothing() {
        let (root, store) = store_with("job-empty-tokens");
        let index_dir = root.join(INDEX_DIR);
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let rt = rt();
        let candidates = run_job(&rt, &index_dir, &store, "，。", &mut embedder, &mut || panic!("不应加载模型")).expect("空 token 应成功");
        assert!(candidates.is_empty());
        assert!(!index_dir.exists(), "空 token 不应创建索引目录");
        assert!(embedder.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_on_empty_store_does_not_load_model() {
        let (root, store) = store_with("job-empty-store");
        let index_dir = root.join(INDEX_DIR);
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let load_calls = Cell::new(0);
        let rt = rt();
        let result = run_job(&rt, &index_dir, &store, "帮我找", &mut embedder, &mut || {
            load_calls.set(load_calls.get() + 1);
            panic!("不应加载模型")
        })
        .expect("空库应成功");
        assert!(result.is_empty());
        assert_eq!(load_calls.get(), 0);
        assert_eq!(index_count(&rt, &index_dir), 0);
        assert!(embedder.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_embeds_missing_rows_and_returns_filtered_nearest() {
        let (root, store) = store_with("job-nearest");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let c = store.create(memory::Kind::Note, "编辑器是 VS Code", &[], None, 3_000).unwrap();
        let embed_log = log();
        let mut query_vector = vec![0.0f32; MODEL_DIM];
        query_vector[0] = 0.99;
        query_vector[1] = 0.14;
        let expected_similarity = normalize(&query_vector).unwrap()[0];
        assert!((expected_similarity - 0.9901).abs() < 1e-3, "{expected_similarity}");
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(move |text| {
                if text == "暗色模式" {
                    Ok(query_vector.clone())
                } else if text.contains("深色主题") {
                    Ok(unit(0))
                } else if text.contains("Rust") {
                    Ok(unit(1))
                } else {
                    Ok(unit(2))
                }
            }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("应成功");
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].id, a.id);
        assert_eq!(result[0].content_hash, content_hash(&a));
        assert!(
            (result[0].similarity - expected_similarity).abs() < 1e-3,
            "{} vs {}",
            result[0].similarity,
            expected_similarity
        );
        assert_eq!(index_count(&rt, &index_dir), 3);
        let rows = index_rows(&rt, &index_dir);
        assert_eq!(rows.len(), 3);
        let memories = store.list().unwrap();
        assert_eq!(memories.len(), 3);
        assert!(memories.iter().any(|memory| memory.id == b.id));
        assert!(memories.iter().any(|memory| memory.id == c.id));
        for memory in &memories {
            assert_row_matches(&rows, memory);
        }
        let calls = embed_log.borrow().clone();
        assert_eq!(calls.len(), 2, "{calls:?}");
        let mut expected_inputs: Vec<(String, String)> = memories.iter().map(|memory| (memory.id.clone(), embedding_input(memory))).collect();
        expected_inputs.sort();
        assert_eq!(calls[0], expected_inputs.iter().map(|(_, text)| text.clone()).collect::<Vec<_>>());
        assert_eq!(calls[1], vec!["暗色模式".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_then_update_reembeds_only_changed_memory() {
        let (root, store) = store_with("job-update");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(|text| {
                if text == "暗色模式" {
                    Ok(unit(3))
                } else if text.contains("新正文") {
                    Ok(unit(3))
                } else if text.contains("深色主题") {
                    Ok(unit(0))
                } else if text.contains("Rust") {
                    Ok(unit(1))
                } else {
                    Ok(unit(2))
                }
            }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        let first = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("首次应成功");
        assert!(first.is_empty(), "更新前不应命中：{first:?}");
        assert_eq!(embed_log.borrow().len(), 2);
        let updated = store.update(&a.id, None, "新正文：编辑器主题", None, 3_000).unwrap();
        assert_eq!(updated.id, a.id);
        let second = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("更新后应成功");
        let memories = store.list().unwrap();
        assert_eq!(memories.len(), 2);
        let a_updated = memories.iter().find(|memory| memory.id == a.id).expect("更新后的记录应存在");
        assert_eq!(a_updated.text, "新正文：编辑器主题");
        assert_eq!(second.len(), 1, "{second:?}");
        assert_eq!(second[0].id, a.id);
        assert_eq!(second[0].content_hash, content_hash(a_updated));
        assert!((second[0].similarity - 1.0).abs() < 1e-3, "{}", second[0].similarity);
        assert_eq!(index_count(&rt, &index_dir), 2);
        let rows = index_rows(&rt, &index_dir);
        assert_eq!(rows.len(), 2);
        assert_row_matches(&rows, a_updated);
        assert_row_matches(&rows, &b);
        let calls = embed_log.borrow().clone();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert_eq!(calls[2], vec![embedding_input(a_updated)]);
        assert_eq!(calls[3], vec!["暗色模式".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_then_delete_removes_row_without_embedding() {
        let (root, store) = store_with("job-delete");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        let first = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("首次应成功");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, a.id);
        assert_eq!(embed_log.borrow().len(), 2);
        store.delete(&a.id, 3_000).unwrap();
        let second = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("删除后应成功");
        assert!(second.is_empty(), "{second:?}");
        assert_eq!(index_count(&rt, &index_dir), 1);
        let rows = index_rows(&rt, &index_dir);
        assert_eq!(rows.keys().cloned().collect::<Vec<_>>(), vec![b.id.clone()]);
        assert_row_matches(&rows, &b);
        let calls = embed_log.borrow().clone();
        assert_eq!(calls.len(), 3, "本次只应嵌入查询：{calls:?}");
        assert_eq!(calls[2], vec!["暗色模式".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_after_clear_all_returns_empty_and_keeps_loader_untouched() {
        let (root, store) = store_with("job-clear-all");
        let index_dir = root.join(INDEX_DIR);
        let _a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let _b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let load_calls = Cell::new(0);
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let rt = rt();
        let first = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || {
            load_calls.set(load_calls.get() + 1);
            Ok(Box::new(FakeEmbedder {
                // 查询向量取 unit(2)：与两条记录的向量都正交，首次运行不产生语义候选。
                vectors: Box::new(|text| if text == "暗色模式" { Ok(unit(2)) } else if text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
                log: embed_log.clone(),
            }))
        })
        .expect("首次应成功");
        assert!(first.is_empty());
        assert_eq!(load_calls.get(), 1);
        assert!(embedder.is_some());
        assert_eq!(index_count(&rt, &index_dir), 2);
        store.clear_all(5_000).unwrap();
        let second = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || {
            load_calls.set(load_calls.get() + 1);
            panic!("不应再次加载模型")
        })
        .expect("清空后应成功");
        assert!(second.is_empty());
        assert_eq!(index_count(&rt, &index_dir), 0);
        assert_eq!(load_calls.get(), 1, "清空后不应重新加载模型");
        assert!(embedder.is_some(), "embedder 槽应保留");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_self_heals_invalid_or_mismatched_meta() {
        let rt = rt();
        let cases: [Option<&str>; 5] = [
            None,
            Some("{oops"),
            Some(r#"{"schema":2,"model":"bge-small-zh-v1.5-int8","dim":512}"#),
            Some(r#"{"schema":1,"model":"other","dim":512}"#),
            Some(r#"{"schema":1,"model":"bge-small-zh-v1.5-int8","dim":256}"#),
        ];
        for (index, meta) in cases.into_iter().enumerate() {
            let (root, store) = store_with(&format!("job-heal-meta-{index}"));
            let index_dir = root.join(INDEX_DIR);
            let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
            let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
            std::fs::create_dir_all(&index_dir).unwrap();
            if let Some(text) = meta {
                std::fs::write(index_dir.join(INDEX_META), text).unwrap();
            }
            let embed_log = log();
            let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
                vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
                log: embed_log.clone(),
            }));
            let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("应自愈成功");
            assert_eq!(result.len(), 1, "case {index}: {result:?}");
            assert_eq!(result[0].id, a.id, "case {index}");
            assert_eq!(index_count(&rt, &index_dir), 2, "case {index}");
            let rows = index_rows(&rt, &index_dir);
            assert_eq!(rows.len(), 2, "case {index}");
            assert_row_matches(&rows, &a);
            assert_row_matches(&rows, &b);
            let meta_text = std::fs::read_to_string(index_dir.join(INDEX_META)).unwrap();
            let meta_value: serde_json::Value = serde_json::from_str(&meta_text).unwrap();
            assert_eq!(
                meta_value,
                serde_json::json!({"schema": 1, "model": "bge-small-zh-v1.5-int8", "dim": 512}),
                "case {index}"
            );
            let calls = embed_log.borrow().clone();
            assert_eq!(calls.len(), 2, "case {index}: 重建时应嵌入 2 条记录与查询：{calls:?}");
            let memories = store.list().unwrap();
            let mut expected_inputs: Vec<(String, String)> = memories.iter().map(|memory| (memory.id.clone(), embedding_input(memory))).collect();
            expected_inputs.sort();
            assert_eq!(calls[0], expected_inputs.iter().map(|(_, text)| text.clone()).collect::<Vec<_>>(), "case {index}");
            assert_eq!(calls[1], vec!["暗色模式".to_owned()]);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn run_job_self_heals_missing_table_or_wrong_schema() {
        let rt = rt();
        // (a) 合法 meta，但没有 memories 表。
        {
            let (root, store) = store_with("job-heal-missing-table");
            let index_dir = root.join(INDEX_DIR);
            let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
            let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
            std::fs::create_dir_all(&index_dir).unwrap();
            std::fs::write(index_dir.join(INDEX_META), meta_json()).unwrap();
            let embed_log = log();
            let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
                vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
                log: embed_log.clone(),
            }));
            let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("缺表应自愈");
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, a.id);
            assert_eq!(index_count(&rt, &index_dir), 2);
            let rows = index_rows(&rt, &index_dir);
            assert_eq!(rows.len(), 2);
            assert_row_matches(&rows, &a);
            assert_row_matches(&rows, &b);
            assert_eq!(embed_log.borrow().len(), 2, "缺表重建应嵌入 2 条记录与查询");
            let _ = std::fs::remove_dir_all(&root);
        }
        // (b) 合法 meta + 结构错误的 memories 表（只有 id: Utf8 一列）。
        {
            let (root, store) = store_with("job-heal-wrong-schema");
            let index_dir = root.join(INDEX_DIR);
            let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
            let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
            std::fs::create_dir_all(&index_dir).unwrap();
            std::fs::write(index_dir.join(INDEX_META), meta_json()).unwrap();
            rt.block_on(async {
                let db = lancedb::connect(&index_dir.to_string_lossy().replace('\\', "/")).execute().await.unwrap();
                let schema: SchemaRef = Arc::new(Schema::new(vec![Field::new("id", DataType::Utf8, false)]));
                db.create_empty_table(INDEX_TABLE, schema).execute().await.unwrap();
            });
            let embed_log = log();
            let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
                vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
                log: embed_log.clone(),
            }));
            let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("错表结构应自愈");
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, a.id);
            assert_eq!(index_count(&rt, &index_dir), 2);
            let rows = index_rows(&rt, &index_dir);
            assert_eq!(rows.len(), 2);
            assert_row_matches(&rows, &a);
            assert_row_matches(&rows, &b);
            assert_eq!(embed_log.borrow().len(), 2, "错表重建应嵌入 2 条记录与查询");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn run_job_index_dir_occupied_by_file_is_job_failure() {
        let (root, store) = store_with("job-occupied");
        let _a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let index_dir = root.join(INDEX_DIR);
        std::fs::write(&index_dir, b"not a directory").unwrap();
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let load_calls = Cell::new(0);
        let rt = rt();
        let error = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || {
            load_calls.set(load_calls.get() + 1);
            panic!("不应加载模型")
        })
        .unwrap_err();
        match error {
            JobFailure::Job(message) => assert!(!message.is_empty()),
            other => panic!("期望 JobFailure::Job，实际 {other:?}"),
        }
        assert_eq!(load_calls.get(), 0);
        assert!(embedder.is_none());
        assert!(index_dir.is_file(), "索引路径应仍是普通文件");
        assert_eq!(std::fs::read(&index_dir).unwrap(), b"not a directory");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_embed_failures_are_job_failures_and_write_nothing() {
        let rt = rt();
        for case in ["error", "count", "dim"] {
            let (root, store) = store_with(&format!("job-embed-{case}"));
            let index_dir = root.join(INDEX_DIR);
            let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
            let _b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
            let mut embedder: Option<Box<dyn Embedder>> = Some(match case {
                "error" => Box::new(FakeEmbedder { vectors: Box::new(|_| Err("模型炸了".to_owned())), log: log() }),
                "count" => Box::new(ShortEmbedder(1)),
                _ => Box::new(FakeEmbedder { vectors: Box::new(|_| Ok(vec![0.0f32; MODEL_DIM - 1])), log: log() }),
            });
            let error = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).unwrap_err();
            match error {
                JobFailure::Job(message) => {
                    assert!(!message.is_empty());
                    match case {
                        "error" => assert!(message.contains("本地嵌入失败") && message.contains("模型炸了"), "{case}: {message}"),
                        "count" => assert!(message.contains("嵌入结果条数不符"), "{case}: {message}"),
                        _ => assert!(message.contains("嵌入维度不符"), "{case}: {message}"),
                    }
                }
                other => panic!("{case}: 期望 JobFailure::Job，实际 {other:?}"),
            }
            assert_eq!(index_count(&rt, &index_dir), 0, "{case}: 失败时不应写入任何行");
            assert!(index_rows(&rt, &index_dir).is_empty(), "{case}");
            assert!(embedder.is_some(), "{case}: embedder 槽应保留");
            embedder = Some(Box::new(FakeEmbedder {
                vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
                log: log(),
            }));
            let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("换成正常 embedder 后应成功");
            assert_eq!(result.len(), 1, "{case}");
            assert_eq!(result[0].id, a.id, "{case}");
            assert_eq!(index_count(&rt, &index_dir), 2, "{case}");
            let rows = index_rows(&rt, &index_dir);
            for memory in store.list().unwrap() {
                assert_row_matches(&rows, &memory);
            }
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn run_job_load_model_failure_is_init_and_not_retried() {
        let (root, store) = store_with("job-init");
        let index_dir = root.join(INDEX_DIR);
        let _a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let _b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let load_calls = Cell::new(0);
        let rt = rt();
        let error = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || {
            load_calls.set(load_calls.get() + 1);
            Err("缺模型".to_owned())
        })
        .unwrap_err();
        match error {
            JobFailure::Init(message) => assert_eq!(message, "缺模型"),
            other => panic!("期望 JobFailure::Init，实际 {other:?}"),
        }
        assert_eq!(load_calls.get(), 1, "加载失败不应重试");
        assert!(embedder.is_none());
        assert!(index_dir.is_dir(), "Init 失败不应删除索引目录");
        assert!(index_dir.join(INDEX_META).is_file());
        assert_eq!(index_count(&rt, &index_dir), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_keeps_embedder_slot_across_partial_failure() {
        let (root, store) = store_with("job-slot");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let fail_first = Rc::new(Cell::new(true));
        let fail_for_loader = fail_first.clone();
        let mut embedder: Option<Box<dyn Embedder>> = None;
        let load_calls = Cell::new(0);
        let rt = rt();
        let mut load_model = || -> Result<Box<dyn Embedder>, String> {
            load_calls.set(load_calls.get() + 1);
            let fail_first = fail_for_loader.clone();
            Ok(Box::new(FakeEmbedder {
                vectors: Box::new(move |text| {
                    if fail_first.replace(false) {
                        return Err("首次嵌入失败".to_owned());
                    }
                    if text == "暗色模式" || text.contains("深色主题") {
                        Ok(unit(0))
                    } else {
                        Ok(unit(1))
                    }
                }),
                log: embed_log.clone(),
            }))
        };
        let first = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut load_model).unwrap_err();
        match first {
            JobFailure::Job(message) => assert!(message.contains("首次嵌入失败"), "{message}"),
            other => panic!("期望 JobFailure::Job，实际 {other:?}"),
        }
        assert!(embedder.is_some(), "部分失败后应保留 embedder 槽");
        assert_eq!(load_calls.get(), 1);
        assert_eq!(index_count(&rt, &index_dir), 0);
        let second = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut load_model).expect("第二次应成功");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].id, a.id);
        assert_eq!(load_calls.get(), 1, "第二次不应重新加载模型");
        assert_eq!(index_count(&rt, &index_dir), 2);
        let rows = index_rows(&rt, &index_dir);
        assert_row_matches(&rows, &a);
        assert_row_matches(&rows, &b);
        let calls_before_third = embed_log.borrow().len();
        assert_eq!(calls_before_third, 3, "{:?}", embed_log.borrow());
        let third = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut load_model).expect("第三次应成功");
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].id, a.id);
        let calls = embed_log.borrow().clone();
        assert_eq!(calls.len(), calls_before_third + 1, "第三次只应嵌入查询：{calls:?}");
        assert_eq!(calls.last().unwrap(), &vec!["暗色模式".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_replaces_row_with_same_id_but_different_hash() {
        let (root, store) = store_with("job-same-id");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(|text| {
                if text == "检查旧向量" {
                    Ok(unit(5))
                } else if text == "暗色模式" || text.contains("深色主题") {
                    Ok(unit(0))
                } else {
                    Ok(unit(1))
                }
            }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        let first = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("首次应成功");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, a.id);
        // 向 memories 追加一条同 id、hash 被篡改、向量为 unit(5) 的非法行。
        let mut bad_row = row_of(&a).unwrap();
        bad_row.content_hash = "0".repeat(64);
        let mut bad_want = RowMap::new();
        bad_want.insert(a.id.clone(), bad_row);
        let batch = build_batch(&[a.id.clone()], &bad_want, &[unit(5)]).unwrap();
        rt.block_on(async {
            let db = lancedb::connect(&index_dir.to_string_lossy().replace('\\', "/")).execute().await.unwrap();
            let table = db.open_table(INDEX_TABLE).execute().await.unwrap();
            table.add(batch).execute().await.unwrap();
        });
        assert_eq!(index_count(&rt, &index_dir), 3, "追加非法行后应有 3 行");
        let log_before = embed_log.borrow().len();
        let second = run_job(&rt, &index_dir, &store, "检查旧向量", &mut embedder, &mut || panic!("不应加载模型")).expect("应自愈重复行");
        assert!(second.is_empty(), "旧向量 5 的残留不应被命中：{second:?}");
        assert_eq!(index_count(&rt, &index_dir), 2);
        let rows = index_rows(&rt, &index_dir);
        assert_eq!(rows.len(), 2);
        assert_row_matches(&rows, &a);
        assert_row_matches(&rows, &b);
        let calls = embed_log.borrow().clone();
        assert_eq!(calls.len(), log_before + 2, "{calls:?}");
        assert_eq!(calls[log_before], vec![embedding_input(&a)], "被删后重嵌该条");
        assert_eq!(calls[log_before + 1], vec!["检查旧向量".to_owned()]);
        let third = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("正常查询应成功");
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].id, a.id);
        assert_eq!(third[0].content_hash, content_hash(&a));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_is_read_only_on_memory_files() {
        let (root, store) = store_with("job-readonly");
        let index_dir = root.join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let _b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let snapshot = |root: &Path| -> BTreeMap<PathBuf, Vec<u8>> {
            let dir = root.join("memory");
            let mut out = BTreeMap::new();
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    out.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
            out
        };
        let before = snapshot(&root);
        assert_eq!(before.len(), 2);
        let embed_log = log();
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        for _ in 0..2 {
            let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("应成功");
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].id, a.id);
        }
        let after = snapshot(&root);
        assert_eq!(before, after, "记忆目录文件集合与字节不应改变");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_job_does_not_hardcode_cwd_and_supports_relative_paths() {
        let (root, store) = store_with("job-spaces");
        let index_dir = root.join("记忆 索引").join(INDEX_DIR);
        let a = store.create(memory::Kind::Note, "前端用深色主题", &[], None, 1_000).unwrap();
        let _b = store.create(memory::Kind::Note, "后端用 Rust", &[], None, 2_000).unwrap();
        let embed_log = log();
        let mut embedder: Option<Box<dyn Embedder>> = Some(Box::new(FakeEmbedder {
            vectors: Box::new(|text| if text == "暗色模式" || text.contains("深色主题") { Ok(unit(0)) } else { Ok(unit(1)) }),
            log: embed_log.clone(),
        }));
        let rt = rt();
        let result = run_job(&rt, &index_dir, &store, "暗色模式", &mut embedder, &mut || panic!("不应加载模型")).expect("含空格与中文的索引目录应成功");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, a.id);
        assert_eq!(index_count(&rt, &index_dir), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn format_status_exact_copy_for_each_state() {
        assert_eq!(
            format_status(&Status::Pending),
            "语义检索：本地模型 bge-small-zh-v1.5 将在首次检索时启用（离线运行，数据不出本机）。"
        );
        assert_eq!(
            format_status(&Status::Ready),
            "语义检索：已启用（本地模型 bge-small-zh-v1.5，离线运行，数据不出本机）。"
        );
        assert_eq!(
            format_status(&Status::Unavailable("缺少模型".to_owned())),
            "语义检索不可用：缺少模型。当前仅使用关键词检索。"
        );
    }

    #[test]
    fn clean_reason_collapses_whitespace_and_truncates() {
        assert_eq!(clean_reason("a\nb\tc"), "a b c");
        assert_eq!(clean_reason("\r\n  "), "未知原因");
        assert_eq!(clean_reason(""), "未知原因");
        let long = clean_reason(&"x".repeat(200));
        assert_eq!(long.chars().count(), 160);
        assert!(long.ends_with('…'));
        assert!(long.chars().take(159).all(|ch| ch == 'x'));
        assert_eq!(clean_reason("坏\n原因"), "坏 原因");
        assert_eq!(clean_reason("坏\u{0}\u{1b}原因"), "坏 原因");
        assert_eq!(clean_reason("\u{0}\u{1b}\u{7f}"), "未知原因");
    }

    #[test]
    fn format_status_applies_clean_reason_to_unavailable() {
        assert_eq!(
            format_status(&Status::Unavailable("<b>\n炸了</b>".into())),
            "语义检索不可用：<b> 炸了</b>。当前仅使用关键词检索。"
        );
    }

    #[test]
    fn apply_outcome_transitions() {
        let mut status = Status::Pending;
        let mut disabled: Option<String> = None;
        assert!(apply_outcome(&mut status, &mut disabled, Ok(())));
        assert_eq!((status.clone(), disabled.clone()), (Status::Ready, None));
        assert!(apply_outcome(&mut status, &mut disabled, Err(JobFailure::Job("a".to_owned()))));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (Status::Unavailable("a".to_owned()), None)
        );
        assert!(!apply_outcome(&mut status, &mut disabled, Err(JobFailure::Init("b".to_owned()))));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (Status::Unavailable("b".to_owned()), Some("b".to_owned()))
        );
        assert!(!apply_outcome(&mut status, &mut disabled, Ok(())));
        assert_eq!((status.clone(), disabled.clone()), (Status::Ready, Some("b".to_owned())));
        assert!(!apply_outcome(&mut status, &mut disabled, Err(JobFailure::Job("c".to_owned()))));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (Status::Unavailable("c".to_owned()), Some("b".to_owned()))
        );
        assert!(!apply_outcome(&mut status, &mut disabled, Err(JobFailure::Init("d".to_owned()))));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (Status::Unavailable("d".to_owned()), Some("d".to_owned()))
        );
        assert!(!apply_outcome(
            &mut status,
            &mut disabled,
            Err(JobFailure::Job("  任务\n失败\u{0}了  ".to_owned()))
        ));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (Status::Unavailable("任务 失败 了".to_owned()), Some("d".to_owned()))
        );
        assert!(!apply_outcome(
            &mut status,
            &mut disabled,
            Err(JobFailure::Init(" 初始化\n失败\u{1b}了  ".to_owned()))
        ));
        assert_eq!(
            (status.clone(), disabled.clone()),
            (
                Status::Unavailable("初始化 失败 了".to_owned()),
                Some("初始化 失败 了".to_owned())
            )
        );
    }

    #[test]
    fn runtime_dir_from_prefers_non_empty_env_override() {
        assert_eq!(
            runtime_dir_from(Path::new("C:/app"), Some(OsStr::new("D:/rt"))),
            PathBuf::from("D:/rt")
        );
        assert_eq!(
            runtime_dir_from(Path::new("C:/app"), Some(OsStr::new(""))),
            PathBuf::from("C:/app/resources/memory-runtime")
        );
        assert_eq!(
            runtime_dir_from(Path::new("C:/app"), None),
            PathBuf::from("C:/app/resources/memory-runtime")
        );
    }

    #[test]
    fn missing_runtime_files_lists_exactly_seven_runtime_files() {
        let dir = temp_root("runtime-files");
        assert_eq!(missing_runtime_files(&dir), RUNTIME_FILES.to_vec());
        assert_eq!(missing_runtime_files(&dir).len(), 7);
        for relative in RUNTIME_FILES {
            let path = dir.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        assert!(missing_runtime_files(&dir).is_empty(), "此时没有 NOTICE/许可证文件也不影响");
        std::fs::remove_file(dir.join("onnxruntime.dll")).unwrap();
        assert_eq!(missing_runtime_files(&dir), vec!["onnxruntime.dll"]);
        std::fs::remove_file(dir.join("bge-small-zh-v1.5-int8/config.json")).unwrap();
        std::fs::create_dir_all(dir.join("bge-small-zh-v1.5-int8/config.json")).unwrap();
        assert_eq!(
            missing_runtime_files(&dir),
            vec!["onnxruntime.dll", "bge-small-zh-v1.5-int8/config.json"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_on_empty_store_returns_empty_without_runtime() {
        let (root, store) = store_with("search-empty");
        assert!(search(&store, "Rust", 5).unwrap().is_empty());
        assert!(!root.join(INDEX_DIR).exists(), "空列表应短路，不触发 worker");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recall_with_empty_tokens_returns_empty_without_runtime() {
        let (root, store) = store_with("recall-empty-tokens");
        store.create(memory::Kind::Note, "界面用深色主题", &[], None, 1_000).unwrap();
        assert!(recall(&store, "，。").unwrap().is_empty());
        assert!(!root.join(INDEX_DIR).exists(), "空 token 不应触发 worker 建索引");
        let _ = std::fs::remove_dir_all(&root);
    }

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
}
