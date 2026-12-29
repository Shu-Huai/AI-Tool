//! 跨对话长期记忆：数据、校验、检索与召回文本。

use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const SCHEMA: u32 = 1;
pub const MAX_TEXT_CHARS: usize = 2000;
pub const MAX_TAGS: usize = 8;
pub const MAX_TAG_CHARS: usize = 24;
pub const RECALL_LIMIT: usize = 8;
pub const RECALL_CHARS: usize = 2400;
pub const RECALL_ENTRY_CHARS: usize = 600;
pub const SEARCH_DEFAULT_LIMIT: usize = 8;
pub const SEARCH_MAX_LIMIT: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Preference,
    Fact,
    Decision,
    Note,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Preference => "偏好",
            Kind::Fact => "事实",
            Kind::Decision => "决定",
            Kind::Note => "备注",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        match name {
            "preference" => Some(Kind::Preference),
            "fact" => Some(Kind::Fact),
            "decision" => Some(Kind::Decision),
            "note" => Some(Kind::Note),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub session_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub schema: u32,
    pub id: String,
    pub kind: Kind,
    pub text: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub source: Option<Source>,
    pub created_at: u64,
    pub updated_at: u64,
    pub revision: u64,
    pub device: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryError {
    Io(String),
    Corrupt { file: String, message: String },
    Invalid(String),
    NotFound(String),
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemoryError::Io(message) => write!(f, "读写记忆失败：{message}"),
            MemoryError::Corrupt { file, message } => write!(f, "记忆文件 {file} 已损坏：{message}"),
            MemoryError::Invalid(message) => write!(f, "{message}"),
            MemoryError::NotFound(id) => write!(f, "记忆 {id} 不存在或已删除"),
        }
    }
}

impl std::error::Error for MemoryError {}

pub fn is_valid_id(id: &str) -> bool {
    match id.strip_prefix("m-") {
        Some(rest) => rest.len() == 12 && rest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        None => false,
    }
}

pub fn is_valid_device(device: &str) -> bool {
    device.len() == 8 && device.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

impl Memory {
    pub fn validate(&self) -> Result<(), MemoryError> {
        if self.schema != SCHEMA {
            return Err(MemoryError::Invalid(format!("不支持的记忆版本：{}", self.schema)));
        }
        if !is_valid_id(&self.id) {
            return Err(MemoryError::Invalid(format!("记忆标识不合法：{}", self.id)));
        }
        if !is_valid_device(&self.device) {
            return Err(MemoryError::Invalid(format!("设备标识不合法：{}", self.device)));
        }
        if self.revision < 1 {
            return Err(MemoryError::Invalid("记忆修订号必须大于 0".to_owned()));
        }
        if self.updated_at < self.created_at {
            return Err(MemoryError::Invalid("记忆的更新时间不能早于创建时间".to_owned()));
        }
        if self.deleted {
            if self.kind != Kind::Note || !self.text.is_empty() || !self.tags.is_empty() || self.source.is_some() {
                return Err(MemoryError::Invalid("删除标记记录不能带正文、标签或来源，且类型必须是备注".to_owned()));
            }
            if self.created_at != self.updated_at {
                return Err(MemoryError::Invalid("删除标记记录的创建时间必须等于更新时间".to_owned()));
            }
        } else {
            let length = self.text.chars().count();
            if length == 0 || length > MAX_TEXT_CHARS || self.text.trim() != self.text {
                return Err(MemoryError::Invalid(format!("记忆正文必须是 1 到 {MAX_TEXT_CHARS} 个字符，且首尾不能有空白")));
            }
            if self.tags.len() > MAX_TAGS {
                return Err(MemoryError::Invalid(format!("标签最多 {MAX_TAGS} 个")));
            }
            let mut seen = std::collections::BTreeSet::new();
            for tag in &self.tags {
                let length = tag.chars().count();
                if length == 0 || length > MAX_TAG_CHARS || tag.trim() != tag {
                    return Err(MemoryError::Invalid(format!("标签必须是 1 到 {MAX_TAG_CHARS} 个字符且首尾不能有空白：{tag}")));
                }
                if !seen.insert(tag.as_str()) {
                    return Err(MemoryError::Invalid(format!("标签不能重复：{tag}")));
                }
            }
        }
        if let Some(source) = &self.source {
            let length = source.session_id.chars().count();
            if length == 0 || length > 128 {
                return Err(MemoryError::Invalid("来源会话标识必须是 1 到 128 个字符".to_owned()));
            }
            if source.title.chars().count() > 200 {
                return Err(MemoryError::Invalid("来源会话标题不能超过 200 个字符".to_owned()));
            }
        }
        Ok(())
    }
}

fn is_han(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
            | 0x2A700..=0x2EBEF | 0x30000..=0x323AF
    )
}

pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut latin = String::new();
    let mut han: Vec<char> = Vec::new();
    let flush_latin = |buffer: &mut String, out: &mut Vec<String>| {
        if buffer.len() >= 2 {
            out.push(buffer.to_ascii_lowercase());
        }
        buffer.clear();
    };
    let flush_han = |chars: &mut Vec<char>, out: &mut Vec<String>| {
        match chars.len() {
            0 => {}
            1 => out.push(chars[0].to_string()),
            _ => {
                for pair in chars.windows(2) {
                    out.push(pair.iter().collect());
                }
            }
        }
        chars.clear();
    };
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            flush_han(&mut han, &mut out);
            latin.push(character);
        } else if is_han(character) {
            flush_latin(&mut latin, &mut out);
            han.push(character);
        } else {
            flush_latin(&mut latin, &mut out);
            flush_han(&mut han, &mut out);
        }
    }
    flush_latin(&mut latin, &mut out);
    flush_han(&mut han, &mut out);
    out
}

pub fn search(memories: &[Memory], query: &str, limit: usize) -> Vec<Memory> {
    let limit = limit.clamp(1, SEARCH_MAX_LIMIT);
    let mut terms: Vec<String> = Vec::new();
    for token in tokens(query) {
        if !terms.contains(&token) {
            terms.push(token);
        }
    }
    if terms.is_empty() {
        let mut all: Vec<&Memory> = memories.iter().filter(|memory| !memory.deleted).collect();
        all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        return all.into_iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(usize, &Memory)> = Vec::new();
    for memory in memories.iter().filter(|memory| !memory.deleted) {
        let text = memory.text.to_lowercase();
        let tags: Vec<String> = memory.tags.iter().map(|tag| tag.to_lowercase()).collect();
        let mut score = 0usize;
        for term in &terms {
            if tags.iter().any(|tag| tag.contains(term.as_str())) {
                score += 3;
            }
            let hits = text.matches(term.as_str()).count().min(3);
            score += 2 * hits;
        }
        if score > 0 {
            scored.push((score, memory));
        }
    }
    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score.cmp(left_score)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    scored.into_iter().take(limit).map(|(_, memory)| memory.clone()).collect()
}

pub const RECALL_HEADER: &str = "【长期记忆】\n以下是与当前话题可能相关的用户长期记忆，由用户在其它对话中让 AI 记下。仅作参考：与当前消息冲突时以当前消息为准；不需要提及或复述它们。需要更多时调用 memory_search；需要新增、修改或删除时调用对应工具。";

/// 把检索结果格式化成注入 preamble 的文本块；空列表或全是墓碑时返回 None。
pub fn recall_block(memories: &[Memory]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for memory in memories.iter().filter(|memory| !memory.deleted).take(RECALL_LIMIT) {
        let text: String = memory.text.chars().take(RECALL_ENTRY_CHARS).collect();
        let mut line = format!("- {} [{}] {}", memory.id, memory.kind.label(), text);
        if !memory.tags.is_empty() {
            line.push_str(&format!("（标签：{}）", memory.tags.join("、")));
        }
        let length = line.chars().count();
        if used + length > RECALL_CHARS {
            break;
        }
        used += length;
        lines.push(line);
    }
    if lines.is_empty() {
        None
    } else {
        Some(format!("{RECALL_HEADER}\n{}", lines.join("\n")))
    }
}

#[derive(Clone)]
pub struct MemoryScope {
    pub store: Store,
    pub source: Source,
}

static MEMORY_LOCK: Mutex<()> = Mutex::new(());
thread_local! {
    static LOCK_DEPTH: Cell<usize> = Cell::new(0);
}

struct DepthGuard;

impl Drop for DepthGuard {
    fn drop(&mut self) {
        LOCK_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// 进程级块级锁：同一线程内可重入；`sync` 持锁期间其它线程的写入会等待。
pub(crate) fn with_lock<T>(f: impl FnOnce() -> T) -> T {
    if LOCK_DEPTH.with(|depth| depth.get()) > 0 {
        return f();
    }
    let _locked = MEMORY_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    LOCK_DEPTH.with(|depth| depth.set(depth.get() + 1));
    let _guard = DepthGuard;
    f()
}

static MEMORY_DIRTY: AtomicBool = AtomicBool::new(false);

pub fn mark_dirty() {
    MEMORY_DIRTY.store(true, Ordering::SeqCst);
}

pub fn take_dirty() -> bool {
    MEMORY_DIRTY.swap(false, Ordering::SeqCst)
}

/// 每条记忆一个 `<vault>/memory/<id>.json`，语义索引由 `<vault>/memory-index` 派生；
/// `dir` 与 `vault_root` 都从仓库根目录派生，`Clone` 只复制目录与设备号。
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    vault_root: PathBuf,
    device: String,
}

#[cfg(test)]
thread_local! {
    /// 测试用：下一次读取该路径前先删除它，模拟无锁读取与并发 `drop_record` 交错。
    static DELETE_BEFORE_READ: std::cell::RefCell<Option<PathBuf>> = std::cell::RefCell::new(None);
}

#[cfg(test)]
fn arm_delete_before_read(path: &Path) {
    DELETE_BEFORE_READ.with(|slot| *slot.borrow_mut() = Some(path.to_path_buf()));
}

#[cfg(test)]
fn fire_delete_before_read(path: &Path) {
    let armed = DELETE_BEFORE_READ.with(|slot| {
        let mut slot = slot.borrow_mut();
        let matches = slot.as_deref() == Some(path);
        if matches {
            slot.take();
        }
        matches
    });
    if armed {
        let _ = std::fs::remove_file(path);
    }
}

fn io_error(error: std::io::Error) -> MemoryError {
    MemoryError::Io(error.to_string())
}

fn record_file_name(path: &Path) -> String {
    path.file_name().and_then(|name| name.to_str()).unwrap_or("memory").to_owned()
}

/// 写入/更新前的正文规范化：去首尾空白，长度按字符计。
fn normalize_text(text: &str) -> Result<String, MemoryError> {
    let text = text.trim();
    let length = text.chars().count();
    if length == 0 {
        return Err(MemoryError::Invalid("记忆正文不能为空".to_owned()));
    }
    if length > MAX_TEXT_CHARS {
        return Err(MemoryError::Invalid(format!("记忆正文不能超过 {MAX_TEXT_CHARS} 个字符")));
    }
    Ok(text.to_owned())
}

/// 标签规范化：去首尾空白、去空、去重（保持首次出现顺序）；上限按规范化后的数量计。
fn normalize_tags(tags: &[String]) -> Result<Vec<String>, MemoryError> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_CHARS {
            return Err(MemoryError::Invalid(format!("标签不能超过 {MAX_TAG_CHARS} 个字符：{tag}")));
        }
        if !out.iter().any(|existing| existing == tag) {
            out.push(tag.to_owned());
        }
    }
    if out.len() > MAX_TAGS {
        return Err(MemoryError::Invalid(format!("标签最多 {MAX_TAGS} 个")));
    }
    Ok(out)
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

    pub fn device(&self) -> &str {
        &self.device
    }

    fn record_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn marker_path(&self) -> PathBuf {
        self.dir.join("clear.pending")
    }

    /// 读取并校验一个记录文件。读取时文件已消失返回 `Ok(None)`（与并发 `drop_record` 交错）；
    /// 其余读取/解析/校验失败以及记录 id 与文件名不一致都返回带文件名的 `Corrupt`。
    fn read_record_opt(&self, path: &Path) -> Result<Option<Memory>, MemoryError> {
        let file = record_file_name(path);
        #[cfg(test)]
        fire_delete_before_read(path);
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(MemoryError::Corrupt { file, message: error.to_string() }),
        };
        let memory: Memory = serde_json::from_slice(&bytes).map_err(|error| MemoryError::Corrupt { file: file.clone(), message: error.to_string() })?;
        memory.validate().map_err(|error| match error {
            MemoryError::Invalid(message) => MemoryError::Corrupt { file: file.clone(), message },
            other => other,
        })?;
        if path.file_stem().and_then(|name| name.to_str()) != Some(memory.id.as_str()) {
            return Err(MemoryError::Corrupt { file, message: "记录中的记忆标识与文件名不一致".to_owned() });
        }
        Ok(Some(memory))
    }

    fn records(&self) -> Result<Vec<Memory>, MemoryError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(error)),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            let is_json = path.extension().and_then(|value| value.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            if !is_json {
                continue;
            }
            // 枚举与读取之间文件可能被并发 drop_record 删除：NotFound 跳过该项；
            // 其它元数据/读取错误一律报带文件名的 Corrupt，不当作不存在。
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => return Err(MemoryError::Corrupt { file: record_file_name(&path), message: "不是普通文件".to_owned() }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(MemoryError::Corrupt { file: record_file_name(&path), message: error.to_string() }),
            }
            if let Some(memory) = self.read_record_opt(&path)? {
                out.push(memory);
            }
        }
        Ok(out)
    }

    fn write_record(&self, memory: &Memory) -> Result<(), MemoryError> {
        memory.validate()?;
        std::fs::create_dir_all(&self.dir).map_err(io_error)?;
        let bytes = serde_json::to_vec_pretty(memory).map_err(|error| MemoryError::Io(error.to_string()))?;
        crate::vault::write_atomic(&self.record_path(&memory.id), &bytes).map_err(io_error)
    }

    /// 有效条目，`updated_at` 降序、`id` 升序。读取不加锁（文件都是原子改名写入）。
    pub fn list(&self) -> Result<Vec<Memory>, MemoryError> {
        let mut items: Vec<Memory> = self.records()?.into_iter().filter(|memory| !memory.deleted).collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        Ok(items)
    }

    /// 含墓碑的全部记录，按 `id` 升序。
    pub fn all(&self) -> Result<Vec<Memory>, MemoryError> {
        let mut items = self.records()?;
        items.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(items)
    }

    /// 含墓碑的原始记录；`id` 不合法或文件不存在 → `Ok(None)`；损坏 → `Err(Corrupt)`。
    pub fn get(&self, id: &str) -> Result<Option<Memory>, MemoryError> {
        if !is_valid_id(id) {
            return Ok(None);
        }
        let path = self.record_path(id);
        let file = record_file_name(&path);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => self.read_record_opt(&path),
            Ok(_) => Err(MemoryError::Corrupt { file, message: "不是普通文件".to_owned() }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(MemoryError::Corrupt { file, message: error.to_string() }),
        }
    }

    fn new_id(at: u64, attempt: u32) -> String {
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(at);
        hasher.write_u64(count);
        hasher.write_u32(attempt);
        hasher.write_u64(0x6d65_6d6f_7279_7631);
        let low = hasher.finish() & 0x0000_FFFF_FFFF_FFFF;
        format!("m-{low:012x}")
    }

    pub fn create(&self, kind: Kind, text: &str, tags: &[String], source: Option<Source>, at: u64) -> Result<Memory, MemoryError> {
        let text = normalize_text(text)?;
        let tags = normalize_tags(tags)?;
        with_lock(|| {
            std::fs::create_dir_all(&self.dir).map_err(io_error)?;
            for attempt in 0..8u32 {
                let id = Self::new_id(at, attempt);
                let memory = Memory {
                    schema: SCHEMA, id, kind, text: text.clone(), tags: tags.clone(), source: source.clone(),
                    created_at: at, updated_at: at, revision: 1, device: self.device.clone(), deleted: false,
                };
                let path = self.record_path(&memory.id);
                if path.exists() {
                    continue;
                }
                memory.validate()?;
                self.write_record(&memory)?;
                mark_dirty();
                return Ok(memory);
            }
            Err(MemoryError::Io("无法生成不重复的记忆标识".to_owned()))
        })
    }

    pub fn update(&self, id: &str, kind: Option<Kind>, text: &str, tags: Option<&[String]>, at: u64) -> Result<Memory, MemoryError> {
        let text = normalize_text(text)?;
        let tags = match tags {
            Some(list) => Some(normalize_tags(list)?),
            None => None,
        };
        with_lock(|| {
            let Some(existing) = self.get(id)? else {
                return Err(MemoryError::NotFound(id.to_owned()));
            };
            if existing.deleted {
                return Err(MemoryError::NotFound(id.to_owned()));
            }
            let revision = existing.revision.checked_add(1).ok_or_else(|| MemoryError::Invalid("记忆修订号溢出".to_owned()))?;
            let effective = at.max(existing.updated_at).max(existing.created_at);
            let updated = Memory {
                schema: SCHEMA,
                id: existing.id.clone(),
                kind: kind.unwrap_or(existing.kind),
                text,
                tags: tags.unwrap_or_else(|| existing.tags.clone()),
                source: existing.source.clone(),
                created_at: existing.created_at,
                updated_at: effective,
                revision,
                device: self.device.clone(),
                deleted: false,
            };
            updated.validate()?;
            self.write_record(&updated)?;
            mark_dirty();
            Ok(updated)
        })
    }

    fn tombstone(existing: &Memory, at: u64, device: &str) -> Result<Memory, MemoryError> {
        let revision = existing.revision.checked_add(1).ok_or_else(|| MemoryError::Invalid("记忆修订号溢出".to_owned()))?;
        let effective = at.max(existing.updated_at).max(existing.created_at);
        Ok(Memory {
            schema: SCHEMA,
            id: existing.id.clone(),
            kind: Kind::Note,
            text: String::new(),
            tags: Vec::new(),
            source: None,
            created_at: effective,
            updated_at: effective,
            revision,
            device: device.to_owned(),
            deleted: true,
        })
    }

    pub fn delete(&self, id: &str, at: u64) -> Result<Memory, MemoryError> {
        with_lock(|| {
            let Some(existing) = self.get(id)? else {
                return Err(MemoryError::NotFound(id.to_owned()));
            };
            if existing.deleted {
                return Err(MemoryError::NotFound(id.to_owned()));
            }
            let tombstone = Self::tombstone(&existing, at, &self.device)?;
            tombstone.validate()?;
            self.write_record(&tombstone)?;
            mark_dirty();
            Ok(tombstone)
        })
    }

    /// 墓碑化全部有效条目并写挂起清空标记。先墓碑化、全部成功后才写标记；
    /// 每条墓碑落盘后立即置脏，后续步骤失败时已落盘的部分也会触发同步。
    pub fn clear_all(&self, at: u64) -> Result<usize, MemoryError> {
        with_lock(|| {
            let items = self.list()?;
            let mut count = 0usize;
            for memory in &items {
                let tombstone = Self::tombstone(memory, at, &self.device)?;
                tombstone.validate()?;
                self.write_record(&tombstone)?;
                count += 1;
                mark_dirty();
            }
            std::fs::create_dir_all(&self.dir).map_err(io_error)?;
            crate::vault::write_atomic(&self.marker_path(), at.to_string().as_bytes()).map_err(io_error)?;
            mark_dirty();
            Ok(count)
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Memory>, MemoryError> {
        let items = self.list()?;
        Ok(crate::memory::search(&items, query, limit))
    }

    /// 自动召回用：空查询（或只有会被分词丢弃的字符）不返回任何条目。
    pub fn recall(&self, query: &str) -> Result<Vec<Memory>, MemoryError> {
        if tokens(query).is_empty() {
            return Ok(Vec::new());
        }
        self.search(query, RECALL_LIMIT)
    }

    /// 同步/测试用：完整校验后落盘；不置位变更标志，不自行加锁（由 sync 持锁）。
    pub(crate) fn put_remote(&self, memory: Memory) -> Result<(), MemoryError> {
        self.write_record(&memory)
    }

    /// 冲突分叉：确定性副本 id；已存在且形状一致则复用，否则 Corrupt。
    pub(crate) fn fork_local(&self, id: &str, at: u64) -> Result<Memory, MemoryError> {
        with_lock(|| {
            let Some(original) = self.get(id)? else {
                return Err(MemoryError::NotFound(id.to_owned()));
            };
            if original.deleted {
                return Err(MemoryError::NotFound(id.to_owned()));
            }
            use sha2::{Digest, Sha256};
            let seed = format!("memory-fork\0{}\0{}\0{}\0{}", original.id, original.revision, original.updated_at, original.device);
            let hex: String = Sha256::digest(seed.as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect();
            let copy_id = format!("m-{hex}");
            let mut tags = original.tags.clone();
            if !tags.iter().any(|tag| tag == "冲突副本") && tags.len() < MAX_TAGS {
                tags.push("冲突副本".to_owned());
            }
            let path = self.record_path(&copy_id);
            if let Some(existing) = self.read_record_opt(&path)? {
                let same = existing.id == copy_id
                    && !existing.deleted
                    && existing.revision == 1
                    && existing.kind == original.kind
                    && existing.text == original.text
                    && existing.source == original.source
                    && existing.tags == tags;
                if !same {
                    return Err(MemoryError::Corrupt { file: format!("{copy_id}.json"), message: "冲突副本与期望内容不一致".to_owned() });
                }
                return Ok(existing);
            }
            let copy = Memory {
                schema: SCHEMA, id: copy_id, kind: original.kind, text: original.text.clone(), tags,
                source: original.source.clone(), created_at: at, updated_at: at, revision: 1,
                device: self.device.clone(), deleted: false,
            };
            self.write_record(&copy)?;
            Ok(copy)
        })
    }

    /// 只用于分叉后放弃本地原 id；文件不存在视为成功。
    pub(crate) fn drop_record(&self, id: &str) -> Result<(), MemoryError> {
        if !is_valid_id(id) {
            return Err(MemoryError::Invalid(format!("记忆标识不合法：{id}")));
        }
        with_lock(|| match std::fs::remove_file(self.record_path(id)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        })
    }

    /// 挂起清空用：按给定元数据覆盖为规范化本地墓碑；只校验结果，不检查时间戳单调。
    pub(crate) fn put_local_tombstone(&self, id: &str, revision: u64, updated_at: u64, device: &str) -> Result<Memory, MemoryError> {
        with_lock(|| {
            let tombstone = Memory {
                schema: SCHEMA, id: id.to_owned(), kind: Kind::Note, text: String::new(), tags: Vec::new(),
                source: None, created_at: updated_at, updated_at, revision, device: device.to_owned(), deleted: true,
            };
            tombstone.validate()?;
            self.write_record(&tombstone)?;
            Ok(tombstone)
        })
    }

    pub(crate) fn clear_pending(&self) -> Result<bool, MemoryError> {
        match std::fs::metadata(self.marker_path()) {
            Ok(meta) if meta.is_file() => Ok(true),
            Ok(_) => Err(MemoryError::Io("记忆清空标记不是普通文件".to_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io_error(error)),
        }
    }

    pub(crate) fn finish_clear(&self) -> Result<(), MemoryError> {
        with_lock(|| match std::fs::remove_file(self.marker_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH: AtomicU64 = AtomicU64::new(0);

    // Store 测试共享进程级 MEMORY_DIRTY，并按序验证操作是否置脏：全部串行执行，
    // 否则并行测试的写入置脏会造成假阳性，take_dirty 也可能消费掉本次操作置位的标志。
    static STORE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn store_lock() -> std::sync::MutexGuard<'static, ()> {
        STORE_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "ai-tool-memory-{tag}-{}-{}",
                std::process::id(),
                SCRATCH.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
        fn root(&self) -> &Path { &self.0 }
    }

    impl Drop for Scratch {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn store_with_device(root: &Path, device: &str) -> Store {
        std::fs::write(root.join("device.json"), format!("{{\"id\":\"{device}\"}}")).unwrap();
        Store::open(root).unwrap()
    }

    fn sample(id: &str, revision: u64, updated_at: u64, device: &str, deleted: bool) -> Memory {
        if deleted {
            Memory {
                schema: SCHEMA, id: id.to_owned(), kind: Kind::Note, text: String::new(), tags: Vec::new(),
                source: None, created_at: updated_at, updated_at, revision, device: device.to_owned(), deleted: true,
            }
        } else {
            Memory {
                schema: SCHEMA, id: id.to_owned(), kind: Kind::Preference, text: format!("正文 {revision}"),
                tags: vec!["标签".to_owned()], source: None, created_at: 100, updated_at, revision,
                device: device.to_owned(), deleted: false,
            }
        }
    }

    #[test]
    fn store_create_update_delete_roundtrip_persists_normalized_records() {
        let _store = store_lock();
        let _ = take_dirty();
        let scratch = Scratch::new("roundtrip");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let created = store.create(Kind::Preference, "  回答默认用中文\n", &[" 语言 ".to_owned(), String::new(), "语言".to_owned(), "代码风格".to_owned()], None, 1_000).unwrap();
        assert!(is_valid_id(&created.id));
        assert_eq!(created.text, "回答默认用中文");
        assert_eq!(created.tags, vec!["语言", "代码风格"]);
        assert_eq!((created.revision, created.created_at, created.updated_at, created.device.as_str(), created.deleted), (1, 1_000, 1_000, "aaaa0001", false));
        assert!(Path::new(&scratch.root().join("memory").join(format!("{}.json", created.id))).is_file());
        assert!(take_dirty(), "create 成功应置位变更标志");
        let reopened = Store::open(scratch.root()).unwrap();
        let loaded = reopened.get(&created.id).unwrap().unwrap();
        assert_eq!(loaded, created);

        let updated = store.update(&created.id, None, "新正文", None, 9_000).unwrap();
        assert_eq!((updated.kind, updated.text.as_str()), (Kind::Preference, "新正文"));
        assert_eq!(updated.tags, vec!["语言", "代码风格"], "tags 省略保留原标签");
        assert_eq!((updated.created_at, updated.updated_at, updated.revision, updated.device.as_str()), (1_000, 9_000, 2, "aaaa0001"));
        assert!(take_dirty());

        let cleared = store.update(&created.id, Some(Kind::Fact), "第三条", Some(&[]), 3_000).unwrap();
        assert_eq!((cleared.kind, cleared.tags.len()), (Kind::Fact, 0), "tags: [] 清空标签");
        assert_eq!((cleared.updated_at, cleared.revision), (9_000, 3), "有效时间不得倒退");
        assert_eq!(cleared.created_at, 1_000);

        let tomb = store.delete(&created.id, 10_000).unwrap();
        assert!(tomb.deleted && tomb.kind == Kind::Note && tomb.text.is_empty() && tomb.tags.is_empty() && tomb.source.is_none());
        assert_eq!((tomb.revision, tomb.created_at, tomb.updated_at, tomb.device.as_str()), (4, 10_000, 10_000, "aaaa0001"));
        assert_eq!(store.list().unwrap().len(), 0);
        let all = store.all().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0], tomb);
        assert!(take_dirty(), "delete 成功应置位变更标志");
        assert!(matches!(store.update(&created.id, None, "x", None, 11_000), Err(MemoryError::NotFound(_))));
        assert!(matches!(store.delete(&created.id, 11_000), Err(MemoryError::NotFound(_))));
        assert!(matches!(store.get("m-000000000000").unwrap(), None));
        assert!(matches!(store.get("../evil").unwrap(), None));
        assert!(matches!(store.update("m-000000000000", None, "x", None, 1), Err(MemoryError::NotFound(_))));
    }

    #[test]
    fn store_rejects_invalid_input_and_preserves_source_on_update() {
        let _store = store_lock();
        let scratch = Scratch::new("reject");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let source = Source { session_id: "s-1".to_owned(), title: "标题".to_owned() };
        let created = store.create(Kind::Fact, "正文", &[], Some(source.clone()), 10).unwrap();
        let updated = store.update(&created.id, Some(Kind::Decision), " 改后 ", None, 20).unwrap();
        assert_eq!(updated.source, Some(source));
        for (kind, text, tags) in [
            (Kind::Note, "   ", vec![]),
            (Kind::Note, &*"字".repeat(2001), vec![]),
            (Kind::Note, "ok", vec!["a".repeat(25)]),
            (Kind::Note, "ok", (0..9).map(|i| format!("t{i}")).collect::<Vec<_>>()),
        ] {
            assert!(matches!(store.create(kind, text, &tags, None, 30), Err(MemoryError::Invalid(_))));
        }
        assert_eq!(store.all().unwrap().len(), 1, "被拒的创建不落盘");
        let bad_source = Source { session_id: String::new(), title: String::new() };
        assert!(matches!(store.create(Kind::Note, "x", &[], Some(bad_source), 30), Err(MemoryError::Invalid(_))));
    }

    #[test]
    fn store_list_all_get_sort_and_ignore_non_record_files() {
        let _store = store_lock();
        let scratch = Scratch::new("sort");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let newer = store.create(Kind::Note, "较新", &[], None, 200).unwrap();
        let older_b = store.create(Kind::Note, "较旧 b", &[], None, 100).unwrap();
        let older_a = store.create(Kind::Note, "较旧 a", &[], None, 100).unwrap();
        let mut deleted = store.create(Kind::Note, "将删除", &[], None, 300).unwrap();
        deleted = store.delete(&deleted.id, 400).unwrap();
        std::fs::write(scratch.root().join("memory").join("clear.pending"), b"1").unwrap();
        std::fs::write(scratch.root().join("memory").join("notes.txt"), b"ignored").unwrap();
        std::fs::write(scratch.root().join("memory").join(format!("{}.json.tmp", older_a.id)), b"{broken").unwrap();
        let ids: Vec<String> = store.list().unwrap().into_iter().map(|memory| memory.id).collect();
        // id 是随机哈希（§3.5），同 updated_at 的次序按 id 升序，与创建先后无关
        let mut ties = vec![older_a.id.clone(), older_b.id.clone()];
        ties.sort();
        let mut expected = vec![newer.id.clone()];
        expected.extend(ties);
        assert_eq!(ids, expected);
        let all: Vec<String> = store.all().unwrap().into_iter().map(|memory| memory.id).collect();
        let mut sorted = vec![newer.id.clone(), older_a.id.clone(), older_b.id.clone(), deleted.id.clone()];
        sorted.sort();
        assert_eq!(all, sorted);
        assert!(store.get(&deleted.id).unwrap().unwrap().deleted);
        let clone = store.clone();
        assert_eq!(clone.device(), "aaaa0001");
        assert_eq!(clone.list().unwrap().len(), 3);
    }

    #[test]
    fn store_corrupt_record_is_reported_with_file_name() {
        let _store = store_lock();
        let scratch = Scratch::new("corrupt");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let created = store.create(Kind::Note, "好记录", &[], None, 1).unwrap();
        let bad_path = scratch.root().join("memory").join("m-0000000000ff.json");
        std::fs::write(&bad_path, b"{not json").unwrap();
        for result in [store.list(), store.all()] {
            match result {
                Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-0000000000ff.json"),
                other => panic!("应返回带文件名的 Corrupt，实际 {other:?}"),
            }
        }
        // 结构合法但 validate 不通过（墓碑带正文）同样要报带文件名
        std::fs::write(&bad_path, serde_json::to_vec(&Memory { text: "不该有".to_owned(), ..sample("m-0000000000ff", 1, 1, "bbbb0002", true) }).unwrap()).unwrap();
        match store.get("m-0000000000ff") {
            Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-0000000000ff.json"),
            other => panic!("应返回带文件名的 Corrupt，实际 {other:?}"),
        }
        assert_eq!(store.get(&created.id).unwrap().unwrap(), created, "损坏文件不影响其它记录读取");
    }

    #[test]
    fn store_put_remote_validates_before_writing() {
        let _store = store_lock();
        let scratch = Scratch::new("remote");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let good = sample("m-000000000001", 2, 500, "bbbb0002", false);
        store.put_remote(good.clone()).unwrap();
        assert_eq!(store.get(&good.id).unwrap().unwrap(), good);
        let bad_cases = vec![
            Memory { id: "bad-id".to_owned(), ..good.clone() },
            Memory { schema: 9, ..good.clone() },
            Memory { tags: (0..9).map(|i| format!("t{i}")).collect(), ..good.clone() },
            Memory { text: "墓碑带正文".to_owned(), deleted: true, kind: Kind::Note, ..good.clone() },
            Memory { deleted: true, text: String::new(), kind: Kind::Fact, ..good.clone() },
            Memory { deleted: true, text: String::new(), created_at: 499, ..good.clone() },
            Memory { device: "ZZZZ9999".to_owned(), ..good.clone() },
            Memory { created_at: 600, updated_at: 500, ..good.clone() },
        ];
        for bad in bad_cases {
            let before = store.all().unwrap();
            assert!(bad.validate().is_err());
            assert!(matches!(store.put_remote(bad.clone()), Err(MemoryError::Invalid(_))), "应拒绝 {bad:?}");
            assert_eq!(store.all().unwrap(), before, "被拒的 put_remote 不得改写已有记录");
        }
    }

    #[test]
    fn store_tombstones_are_normalized_and_byte_stable_across_paths() {
        let _store = store_lock();
        let scratch = Scratch::new("tombstones");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let created = store.create(Kind::Fact, "原文", &["t".to_owned()], None, 100).unwrap();
        let local = store.delete(&created.id, 500).unwrap();
        assert_eq!(local.created_at, local.updated_at);
        // 1) 按索引重建（EnsureTombstone 的构造方式）
        let rebuilt = Memory {
            schema: SCHEMA, id: created.id.clone(), kind: Kind::Note, text: String::new(), tags: Vec::new(),
            source: None, created_at: local.updated_at, updated_at: local.updated_at,
            revision: local.revision, device: local.device.clone(), deleted: true,
        };
        assert_eq!(rebuilt, local);
        // 2) put_remote 对齐（从远端字节读回再写）
        let bytes = serde_json::to_vec_pretty(&local).unwrap();
        let parsed: Memory = serde_json::from_slice(&bytes).unwrap();
        store.put_remote(parsed).unwrap();
        assert_eq!(store.get(&created.id).unwrap().unwrap(), local);
        // 3) 挂起清空生成的本地墓碑：revision = 远端 + 1，updated_at = max(at, 远端)
        let remote_entry_updated_at = 300u64;
        let at = 450u64;
        let pending = store.put_local_tombstone(&created.id, 3, at.max(remote_entry_updated_at), "aaaa0001").unwrap();
        assert_eq!(pending.revision, 3);
        assert_eq!((pending.created_at, pending.updated_at), (450, 450));
        assert!(pending.deleted && pending.kind == Kind::Note && pending.text.is_empty());
        // 与「同三元组的本机 delete」逐字节比较：把本地记录重置成 rev2 有效再 delete
        store.put_remote(sample(&created.id, 2, 450, "aaaa0001", false)).unwrap();
        let again = store.put_local_tombstone(&created.id, 3, 450, "aaaa0001").unwrap();
        let serialized = |memory: &Memory| serde_json::to_vec_pretty(memory).unwrap();
        assert_eq!(serialized(&pending), serialized(&again));
        assert_eq!(pending.validate(), Ok(()));
        // 4) clear_all 的墓碑也是规范化墓碑
        store.put_remote(sample("m-000000000002", 1, 100, "aaaa0001", false)).unwrap();
        store.clear_all(700).unwrap();
        let cleared = store.get("m-000000000002").unwrap().unwrap();
        assert!(cleared.deleted && cleared.created_at == 700 && cleared.updated_at == 700 && cleared.revision == 2);
        // device 不同/内容不同的既有文件不应被当作同一份复用（fork 情形在另一测试）
        let _ = (bytes, remote_entry_updated_at);
    }

    #[test]
    fn store_clock_skew_uses_effective_time() {
        let _store = store_lock();
        let scratch = Scratch::new("clock");
        let store = store_with_device(scratch.root(), "aaaa0001");
        store.put_remote(Memory { created_at: 5_000, updated_at: 5_000, revision: 2, ..sample("m-000000000001", 2, 5_000, "bbbb0002", false) }).unwrap();
        let updated = store.update("m-000000000001", None, "本机改了", None, 200).unwrap();
        assert_eq!((updated.created_at, updated.updated_at, updated.revision, updated.device.as_str()), (5_000, 5_000, 3, "aaaa0001"));
        let tomb = store.delete("m-000000000001", 300).unwrap();
        assert_eq!((tomb.created_at, tomb.updated_at, tomb.revision), (5_000, 5_000, 4));
        // put_local_tombstone 允许 updated_at 小于原记录时间，只要最终 validate 通过
        store.put_remote(sample("m-000000000002", 2, 9_000, "aaaa0001", false)).unwrap();
        let old = store.put_local_tombstone("m-000000000002", 3, 1_000, "aaaa0001").unwrap();
        assert_eq!((old.revision, old.updated_at), (3, 1_000));
        assert!(old.validate().is_ok());
    }

    #[test]
    fn store_clear_all_marks_records_and_pending_marker() {
        let _store = store_lock();
        let _ = take_dirty();
        let scratch = Scratch::new("clear");
        let store = store_with_device(scratch.root(), "aaaa0001");
        store.create(Kind::Note, "一", &[], None, 10).unwrap();
        store.create(Kind::Note, "二", &[], None, 20).unwrap();
        assert!(take_dirty(), "前置 create 应置脏");
        assert!(!store.clear_pending().unwrap());
        assert_eq!(store.clear_all(500).unwrap(), 2);
        assert!(store.list().unwrap().is_empty());
        for memory in store.all().unwrap() {
            assert!(memory.deleted && memory.created_at == 500 && memory.updated_at == 500 && memory.revision == 2);
            assert!(memory.text.is_empty());
        }
        assert!(store.clear_pending().unwrap());
        assert!(scratch.root().join("memory").join("clear.pending").is_file());
        assert!(take_dirty());
        store.finish_clear().unwrap();
        assert!(!store.clear_pending().unwrap());
        store.finish_clear().unwrap(); // 再次删除标记是幂等的
        // 本机没有有效条目时 clear_all 仍成功并写标记
        assert_eq!(store.clear_all(600).unwrap(), 0);
        assert!(store.clear_pending().unwrap());
        assert!(take_dirty(), "无条目时写标记成功也应置脏");
    }

    #[test]
    fn store_fork_local_is_deterministic_and_validates_existing_copy() {
        let _store = store_lock();
        let scratch = Scratch::new("fork");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let original = store.create(Kind::Fact, "原文", &["甲".to_owned()], None, 100).unwrap();
        let copy = store.fork_local(&original.id, 400).unwrap();
        assert!(is_valid_id(&copy.id) && copy.id != original.id);
        assert_eq!(copy.id, format!("m-{}", &{
            use sha2::Digest;
            let seed = format!("memory-fork\0{}\0{}\0{}\0{}", original.id, original.revision, original.updated_at, original.device);
            sha2::Sha256::digest(seed.as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect::<String>()
        }));
        assert_eq!((copy.revision, copy.created_at, copy.updated_at, copy.device.as_str()), (1, 400, 400, "aaaa0001"));
        assert_eq!((copy.kind, copy.text.as_str(), copy.tags.clone()), (Kind::Fact, "原文", vec!["甲".to_owned(), "冲突副本".to_owned()]));
        assert_eq!(store.fork_local(&original.id, 999).unwrap(), copy, "再次调用返回同一份（时间不同也复用形状一致的副本）");
        assert_eq!(store.all().unwrap().len(), 2, "不产生第二份副本");
        // 已有副本同 id 但内容被改成别的东西 → Corrupt，不复用
        let tampered = Memory { text: "被改过".to_owned(), ..copy.clone() };
        std::fs::write(scratch.root().join("memory").join(format!("{}.json", copy.id)), serde_json::to_vec(&tampered).unwrap()).unwrap();
        match store.fork_local(&original.id, 1_000) {
            Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, format!("{}.json", copy.id)),
            other => panic!("应报 Corrupt，实际 {other:?}"),
        }
        // 标签满 8 个不再追加「冲突副本」
        let full = store.create(Kind::Note, "满标签", &(0..8).map(|i| format!("t{i}")).collect::<Vec<_>>(), None, 50).unwrap();
        let full_copy = store.fork_local(&full.id, 60).unwrap();
        assert_eq!(full_copy.tags.len(), 8);
        assert!(!full_copy.tags.iter().any(|tag| tag == "冲突副本"));
        // drop_record 幂等；fork 墓碑 → NotFound
        store.drop_record(&copy.id).unwrap();
        store.drop_record(&copy.id).unwrap();
        let tomb = store.delete(&original.id, 700).unwrap();
        assert!(matches!(store.fork_local(&original.id, 800), Err(MemoryError::NotFound(_))));
        assert!(tomb.deleted);
    }

    #[test]
    fn store_ids_are_unique_across_many_creates_and_memory_scope_clones() {
        let _store = store_lock();
        let scratch = Scratch::new("ids");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..1000 {
            let created = store.create(Kind::Note, "唯一", &[], None, 42).unwrap();
            assert!(is_valid_id(&created.id));
            assert!(seen.insert(created.id), "id 重复");
        }
        let scope = MemoryScope { store: store.clone(), source: Source { session_id: "s-1".to_owned(), title: String::new() } };
        let cloned = scope.clone();
        assert_eq!(cloned.store.device(), "aaaa0001");
        assert_eq!(scope.source.session_id, "s-1");
    }

    #[test]
    fn store_search_and_recall_use_persisted_records_with_empty_query_rules() {
        let _store = store_lock();
        let scratch = Scratch::new("search");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let rust = store.create(Kind::Preference, "用 Rust 写工具", &["语言".to_owned()], None, 10).unwrap();
        let other = store.create(Kind::Fact, "喜欢喝茶", &["生活".to_owned()], None, 20).unwrap();
        let hits = store.search("rust", 8).unwrap();
        assert_eq!(hits.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec![rust.id.as_str()]);
        assert_eq!(store.search("", 8).unwrap().len(), 2);
        assert!(store.recall("").unwrap().is_empty(), "自动召回空查询不返回任何条目");
        assert!(store.recall("，。").unwrap().is_empty());
        assert_eq!(store.recall("Rust").unwrap().len(), 1);
        let _ = other;
    }

    #[test]
    fn store_clear_all_partial_write_failure_keeps_written_tombstones_and_marks_dirty() {
        let _store = store_lock();
        let scratch = Scratch::new("clear-partial");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let first = store.create(Kind::Note, "甲", &[], None, 10).unwrap();
        let second = store.create(Kind::Note, "乙", &[], None, 20).unwrap();
        assert!(take_dirty(), "清理前的 create 应置脏");
        // list() 按 updated_at 降序：second(20) 先墓碑化，first(10) 第二；阻塞第二次写
        let blocker = scratch.root().join("memory").join(format!("{}.json.tmp", first.id));
        std::fs::create_dir_all(&blocker).unwrap();
        let result = store.clear_all(500);
        assert!(matches!(result, Err(MemoryError::Io(_))), "第二次墓碑写入应失败：{result:?}");
        let kept = store.get(&second.id).unwrap().unwrap();
        assert!(kept.deleted && kept.created_at == 500 && kept.updated_at == 500 && kept.revision == 2 && kept.text.is_empty(), "已成功落盘的墓碑必须保留");
        let untouched = store.get(&first.id).unwrap().unwrap();
        assert_eq!(untouched, first, "失败条目的原记录保持不变");
        assert!(!scratch.root().join("memory").join("clear.pending").exists(), "墓碑未全部成功不得写标记");
        assert!(!store.clear_pending().unwrap());
        assert!(take_dirty(), "已落盘部分墓碑即已产生本地变更，必须置脏");
    }

    #[test]
    fn store_clear_all_marker_failure_keeps_tombstones_and_marks_dirty() {
        let _store = store_lock();
        let scratch = Scratch::new("clear-marker");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let a = store.create(Kind::Note, "甲", &[], None, 10).unwrap();
        let b = store.create(Kind::Note, "乙", &[], None, 20).unwrap();
        assert!(take_dirty(), "清理前的 create 应置脏");
        let blocker = scratch.root().join("memory").join("clear.pending.tmp");
        std::fs::create_dir_all(&blocker).unwrap();
        let result = store.clear_all(500);
        assert!(matches!(result, Err(MemoryError::Io(_))), "标记写入失败应返回 Err：{result:?}");
        for id in [&a.id, &b.id] {
            let tomb = store.get(id).unwrap().unwrap();
            assert!(tomb.deleted && tomb.created_at == 500 && tomb.updated_at == 500 && tomb.revision == 2 && tomb.text.is_empty());
        }
        assert!(store.list().unwrap().is_empty());
        assert!(!scratch.root().join("memory").join("clear.pending").exists(), "标记写失败不得留下 clear.pending");
        assert!(!store.clear_pending().unwrap());
        assert!(take_dirty(), "全部墓碑已落盘而仅标记失败，也必须置脏");
        // 移除阻塞后重试：已全是墓碑，写标记成功并返回 0
        std::fs::remove_dir_all(&blocker).unwrap();
        assert_eq!(store.clear_all(500).unwrap(), 0);
        assert!(store.clear_pending().unwrap());
        assert!(take_dirty(), "重试成功写标记也应置脏");
    }

    #[test]
    fn store_rejects_valid_record_whose_id_differs_from_file_name() {
        let _store = store_lock();
        let scratch = Scratch::new("mismatch");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let kept = store.create(Kind::Note, "好记录", &[], None, 1).unwrap();
        let foreign = sample("m-000000000001", 1, 100, "aaaa0001", false);
        let wrong_path = scratch.root().join("memory").join("m-000000000002.json");
        std::fs::write(&wrong_path, serde_json::to_vec_pretty(&foreign).unwrap()).unwrap();
        assert!(store.get("m-000000000001").unwrap().is_none(), "不得按内容 id 命中错名记录");
        match store.get("m-000000000002") {
            Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-000000000002.json"),
            other => panic!("错名记录应返回带文件名的 Corrupt，实际 {other:?}"),
        }
        for result in [store.list().map(|_| ()), store.all().map(|_| ()), store.search("正文", 8).map(|_| ())] {
            match result {
                Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-000000000002.json"),
                other => panic!("错名记录应返回带文件名的 Corrupt，实际 {other:?}"),
            }
        }
        assert_eq!(store.get(&kept.id).unwrap().unwrap(), kept, "错名记录不影响按正确路径读取其它记录");
        // 同路径、合法 JSON、不同 id 的已有副本：fork_local 也必须拒绝
        let original = store.create(Kind::Fact, "原文", &["甲".to_owned()], None, 100).unwrap();
        let copy = store.fork_local(&original.id, 400).unwrap();
        let foreign_copy = Memory { id: "m-0000000000aa".to_owned(), ..copy.clone() };
        assert!(foreign_copy.validate().is_ok());
        let copy_path = scratch.root().join("memory").join(format!("{}.json", copy.id));
        std::fs::write(&copy_path, serde_json::to_vec(&foreign_copy).unwrap()).unwrap();
        match store.fork_local(&original.id, 500) {
            Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, format!("{}.json", copy.id)),
            other => panic!("id 与路径不符的副本应报 Corrupt，实际 {other:?}"),
        }
        assert!(store.get(&copy.id).is_err(), "get 也拒绝错名副本");
    }

    #[test]
    fn store_records_skip_record_vanished_between_enumeration_and_read() {
        let _store = store_lock();
        let scratch = Scratch::new("vanish-list");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let gone = store.create(Kind::Note, "将被并发删除", &[], None, 10).unwrap();
        let kept = store.create(Kind::Note, "保留", &[], None, 20).unwrap();
        let gone_path = scratch.root().join("memory").join(format!("{}.json", gone.id));
        arm_delete_before_read(&gone_path);
        let listed = store.list().expect("消失的记录应被跳过而非报损坏");
        assert!(DELETE_BEFORE_READ.with(|slot| slot.borrow().is_none()), "钩子应确实触发过");
        assert_eq!(listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec![kept.id.as_str()]);
        assert!(!gone_path.exists());
        assert_eq!(store.all().unwrap(), vec![kept]);
    }

    #[test]
    fn store_get_returns_none_when_record_vanishes_after_stat() {
        let _store = store_lock();
        let scratch = Scratch::new("vanish-get");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let gone = store.create(Kind::Note, "将被并发删除", &[], None, 10).unwrap();
        let gone_path = scratch.root().join("memory").join(format!("{}.json", gone.id));
        arm_delete_before_read(&gone_path);
        assert_eq!(store.get(&gone.id).expect("消失的记录应视为不存在"), None);
        assert!(DELETE_BEFORE_READ.with(|slot| slot.borrow().is_none()), "钩子应确实触发过");
        assert!(!gone_path.exists());
        assert_eq!(store.get(&gone.id).unwrap(), None, "再次读取仍为不存在");
    }

    #[test]
    fn store_non_regular_json_and_marker_are_reported_not_ignored() {
        let _store = store_lock();
        let scratch = Scratch::new("nonregular");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let created = store.create(Kind::Note, "好记录", &[], None, 1).unwrap();
        let dir_record = scratch.root().join("memory").join("m-0000000000ab.json");
        std::fs::create_dir_all(&dir_record).unwrap();
        for result in [store.list(), store.all()] {
            match result {
                Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-0000000000ab.json"),
                other => panic!("非普通文件的 .json 应报带文件名 Corrupt，实际 {other:?}"),
            }
        }
        match store.get("m-0000000000ab") {
            Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, "m-0000000000ab.json"),
            other => panic!("非普通文件的记录应报 Corrupt，实际 {other:?}"),
        }
        std::fs::remove_dir_all(&dir_record).unwrap();
        assert_eq!(store.get(&created.id).unwrap().unwrap(), created);
        let marker = scratch.root().join("memory").join("clear.pending");
        std::fs::create_dir_all(&marker).unwrap();
        assert!(matches!(store.clear_pending(), Err(MemoryError::Io(_))), "标记为目录应报 Io，不能返回 false");
        std::fs::remove_dir_all(&marker).unwrap();
        assert_eq!(store.clear_pending(), Ok(false));
    }

    #[test]
    fn store_fork_local_rejects_tampered_copy_shapes_and_skips_existing_conflict_tag() {
        let _store = store_lock();
        let scratch = Scratch::new("fork-shapes");
        let store = store_with_device(scratch.root(), "aaaa0001");
        let original = store.create(Kind::Fact, "原文", &["甲".to_owned()], None, 100).unwrap();
        let copy = store.fork_local(&original.id, 400).unwrap();
        let copy_path = scratch.root().join("memory").join(format!("{}.json", copy.id));
        let tampered_cases: Vec<(&str, Memory)> = vec![
            ("deleted", Memory {
                schema: SCHEMA, id: copy.id.clone(), kind: Kind::Note, text: String::new(), tags: Vec::new(),
                source: None, created_at: 500, updated_at: 500, revision: 2, device: "aaaa0001".to_owned(), deleted: true,
            }),
            ("revision", Memory { revision: 2, ..copy.clone() }),
            ("kind", Memory { kind: Kind::Note, ..copy.clone() }),
            ("source", Memory { source: Some(Source { session_id: "s-x".to_owned(), title: "其它".to_owned() }), ..copy.clone() }),
            ("tags", Memory { tags: vec!["乙".to_owned()], ..copy.clone() }),
            ("id", Memory { id: "m-0000000000aa".to_owned(), ..copy.clone() }),
        ];
        for (name, tampered) in &tampered_cases {
            assert!(tampered.validate().is_ok(), "{name} 夹具应本身合法，才能测到形状/身份校验");
            std::fs::write(&copy_path, serde_json::to_vec_pretty(tampered).unwrap()).unwrap();
            match store.fork_local(&original.id, 500) {
                Err(MemoryError::Corrupt { file, .. }) => assert_eq!(file, format!("{}.json", copy.id), "{name} 应报副本文件名"),
                other => panic!("{name} 篡改副本应报 Corrupt，实际 {other:?}"),
            }
        }
        // 恢复原副本后可复用（幂等）
        std::fs::write(&copy_path, serde_json::to_vec_pretty(&copy).unwrap()).unwrap();
        assert_eq!(store.fork_local(&original.id, 999).unwrap(), copy);
        // 原记录已带「冲突副本」标签：不重复追加，重复调用幂等
        let tagged = store.create(Kind::Note, "已带标签", &["甲".to_owned(), "冲突副本".to_owned()], None, 200).unwrap();
        let tagged_copy = store.fork_local(&tagged.id, 300).unwrap();
        assert_eq!(tagged_copy.tags, vec!["甲".to_owned(), "冲突副本".to_owned()]);
        assert_eq!(store.fork_local(&tagged.id, 1_000).unwrap(), tagged_copy);
        assert_eq!(store.fork_local(&tagged.id, 2_000).unwrap(), tagged_copy);
    }

    #[test]
    fn store_tombstones_for_same_version_are_byte_identical_across_four_producers() {
        let _store = store_lock();
        let scratch = Scratch::new("tombstone-bytes");
        let store = store_with_device(scratch.root(), "bbbb0002");
        let id = "m-0000000000a1";
        let (revision, updated_at, device) = (3u64, 777u64, "bbbb0002");
        // 1) 本机 delete：从该 id 的 rev 2 有效记录删除，正好得到目标三元组
        store.put_remote(sample(id, 2, 700, "aaaa0001", false)).unwrap();
        let via_delete = store.delete(id, updated_at).unwrap();
        assert_eq!((via_delete.revision, via_delete.updated_at, via_delete.device.as_str()), (revision, updated_at, device));
        let file_bytes = || std::fs::read(scratch.root().join("memory").join(format!("{id}.json"))).unwrap();
        let expected_bytes = serde_json::to_vec_pretty(&via_delete).unwrap();
        assert_eq!(file_bytes(), expected_bytes, "delete 落盘字节应与序列化一致");
        // 2) 按索引重建（下游 EnsureTombstone 的构造方式：只取索引里的三元组）
        let via_rebuild = Memory {
            schema: SCHEMA, id: id.to_owned(), kind: Kind::Note, text: String::new(), tags: Vec::new(), source: None,
            created_at: updated_at, updated_at, revision, device: device.to_owned(), deleted: true,
        };
        assert_eq!(via_rebuild, via_delete);
        assert_eq!(serde_json::to_vec_pretty(&via_rebuild).unwrap(), expected_bytes, "索引重建字节应一致");
        // 3) put_remote 对齐：模拟从远端字节解析后原样写回
        let remote_bytes = serde_json::to_vec_pretty(&via_rebuild).unwrap();
        let parsed: Memory = serde_json::from_slice(&remote_bytes).unwrap();
        store.put_remote(parsed).unwrap();
        let aligned = store.get(id).unwrap().unwrap();
        assert_eq!(aligned, via_delete);
        assert_eq!(file_bytes(), expected_bytes, "put_remote 对齐后字节应一致");
        // 4) 挂起清空产生：put_local_tombstone(id, rev, updated_at, device)
        let via_pending = store.put_local_tombstone(id, revision, updated_at, device).unwrap();
        assert_eq!(via_pending, via_delete);
        assert_eq!(serde_json::to_vec_pretty(&via_pending).unwrap(), expected_bytes, "put_local_tombstone 字节应一致");
        assert_eq!(file_bytes(), expected_bytes, "最终落盘字节应一致");
        assert_eq!(store.all().unwrap(), vec![via_delete.clone()]);
        assert_eq!(via_delete.validate(), Ok(()));
    }

    fn record(id: &str, text: &str, tags: &[&str], updated_at: u64) -> Memory {
        Memory {
            schema: SCHEMA,
            id: id.to_owned(),
            kind: Kind::Note,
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

    fn valid() -> Memory {
        record("m-3f9a1c0b7d2e", "回答默认用中文", &["语言", "代码风格"], 100)
    }

    #[test]
    fn tokens_handles_han_bigrams_single_han_latin_and_punctuation() {
        assert_eq!(tokens("数据库 与 Rust"), vec!["数据", "据库", "与", "rust"]);
        assert_eq!(tokens("a b ab AB12"), vec!["ab", "ab12"]);
        assert_eq!(tokens("，。！？ Rust！"), vec!["rust"]);
        assert!(tokens("a !!").is_empty());
    }

    #[test]
    fn search_prefers_tag_hits_and_breaks_ties_by_time_then_id() {
        let tagged = record("m-aaaaaaaaaaaa", "喜欢编程", &["rust"], 100);
        let text_only = record("m-000000000000", "用 Rust 写代码", &[], 200);
        let hits = search(&[text_only.clone(), tagged.clone()], "rust", 8);
        assert_eq!(hits.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m-aaaaaaaaaaaa", "m-000000000000"]);

        let older = record("m-aaaaaaaaaaaa", "使用 rust", &[], 100);
        let newer = record("m-000000000000", "也使用 rust", &[], 200);
        let same_time = record("m-111111111111", "也使用 rust", &[], 200);
        let hits = search(&[older, same_time.clone(), newer.clone()], "rust", 8);
        assert_eq!(hits.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m-000000000000", "m-111111111111", "m-aaaaaaaaaaaa"]);

        let many = record("m-222222222222", "rust rust rust rust rust", &[], 1);
        let tag = record("m-333333333333", "rust rust rust rust rust", &["rust"], 1);
        let hits = search(&[many, tag], "rust", 8);
        assert_eq!(hits[0].id, "m-333333333333", "标签 +3 与正文封顶 3 次 +6 比较：正文 6 分应低于标签+正文");
    }

    #[test]
    fn search_ignores_tombstones_and_empty_terms_lists_recent_within_clamped_limit() {
        let mut tomb = record("m-222222222222", "", &[], 300);
        tomb.deleted = true;
        tomb.text.clear();
        let a = record("m-aaaaaaaaaaaa", "旧", &[], 100);
        let b = record("m-000000000000", "新", &[], 200);
        let hits = search(&[a.clone(), b.clone(), tomb], "rust", 8);
        assert!(hits.is_empty(), "有查询词时不得返回 0 分条目");
        let hits = search(&[a.clone(), b.clone()], "，。", 1);
        assert_eq!(hits.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["m-000000000000"]);
        let hits = search(&[a.clone(), b.clone()], "", 0);
        assert_eq!(hits.len(), 1, "limit 夹取到至少 1");
        let hits = search(&[a, b], "", 99);
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn recall_block_formats_entries_and_truncates_each_text_to_600_chars() {
        let long = record("m-000000000001", &"字".repeat(700), &["标签A", "标签B"], 10);
        let block = recall_block(&[long]).expect("应生成召回块");
        assert!(block.starts_with(RECALL_HEADER));
        let line = format!("- m-000000000001 [备注] {}（标签：标签A、标签B）", "字".repeat(600));
        assert!(block.contains(&line));
        assert!(!block.contains(&"字".repeat(601)));
        let plain = record("m-000000000002", "无标签", &[], 9);
        assert!(recall_block(&[plain]).unwrap().contains("- m-000000000002 [备注] 无标签\n") || recall_block(&[record("m-000000000002", "无标签", &[], 9)]).unwrap().ends_with("- m-000000000002 [备注] 无标签"));
        assert!(recall_block(&[]).is_none());
    }

    #[test]
    fn recall_block_stops_before_exceeding_2400_chars() {
        let memories: Vec<Memory> = (0..8)
            .map(|index| record(&format!("m-{:012x}", index + 1), &"字".repeat(590), &[], 100))
            .collect();
        let block = recall_block(&memories).unwrap();
        // 单行 = "- m-…(14) [备注] (6) + 正文(590) = 612 字符；3 行 1836 ≤ 2400，第 4 行会到 2448 → 整条不加入。
        let entries: Vec<&str> = block.lines().skip(2).collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(block.lines().count(), 2 + 3);
    }

    #[test]
    fn recall_block_takes_at_most_eight_entries_and_skips_tombstones() {
        let memories: Vec<Memory> = (0..9)
            .map(|index| record(&format!("m-{:012x}", index + 1), "短", &[], 100))
            .collect();
        let block = recall_block(&memories).unwrap();
        assert_eq!(block.lines().skip(2).count(), 8);
        let mut tomb = record("m-ffffffffffff", "", &[], 999);
        tomb.deleted = true;
        assert!(recall_block(&[tomb]).is_none());
    }

    #[test]
    fn kind_labels_and_names_round_trip() {
        for (name, kind, label) in [
            ("preference", Kind::Preference, "偏好"),
            ("fact", Kind::Fact, "事实"),
            ("decision", Kind::Decision, "决定"),
            ("note", Kind::Note, "备注"),
        ] {
            assert_eq!(Kind::from_name(name), Some(kind));
            assert_eq!(kind.label(), label);
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{name}\""));
        }
        assert_eq!(Kind::from_name("unknown"), None);
        assert_eq!(Kind::from_name("Preference"), None);
    }

    #[test]
    fn is_valid_id_and_device_samples() {
        assert!(is_valid_id("m-3f9a1c0b7d2e"));
        assert!(is_valid_id("m-000000000000"));
        for bad in ["", "m-", "3f9a1c0b7d2e", "m-3F9A1C0B7D2E", "m-3f9a1c0b7d2", "m-3f9a1c0b7d2ee", "m_3f9a1c0b7d2e", "../m-3f9a1c0b7d2e"] {
            assert!(!is_valid_id(bad), "应拒绝 {bad:?}");
        }
        assert!(is_valid_device("aaaa0001"));
        assert!(is_valid_device("0a1b2c3d"));
        for bad in ["", "AAAA0001", "aaaa001", "aaaa00011", "gggg0001", "aaaa-001"] {
            assert!(!is_valid_device(bad), "应拒绝 {bad:?}");
        }
    }

    #[test]
    fn validate_accepts_valid_record_and_normalized_tombstone() {
        assert!(valid().validate().is_ok());
        let mut with_source = valid();
        with_source.source = Some(Source { session_id: "s-1".to_owned(), title: String::new() });
        assert!(with_source.validate().is_ok());
        let tomb = Memory {
            schema: SCHEMA,
            id: "m-3f9a1c0b7d2e".to_owned(),
            kind: Kind::Note,
            text: String::new(),
            tags: Vec::new(),
            source: None,
            created_at: 500,
            updated_at: 500,
            revision: 2,
            device: "aaaa0001".to_owned(),
            deleted: true,
        };
        assert!(tomb.validate().is_ok());
    }

    #[test]
    fn validate_rejects_bad_fields() {
        let cases: Vec<(&str, Memory)> = vec![
            ("schema", Memory { schema: 2, ..valid() }),
            ("id", Memory { id: "m-XYZ".to_owned(), ..valid() }),
            ("device", Memory { device: "AAAA0001".to_owned(), ..valid() }),
            ("revision", Memory { revision: 0, ..valid() }),
            ("chronology", Memory { created_at: 200, updated_at: 100, ..valid() }),
            ("empty text", Memory { text: String::new(), ..valid() }),
            ("untrimmed text", Memory { text: " 有空格".to_owned(), ..valid() }),
            ("long text", Memory { text: "字".repeat(2001), ..valid() }),
            ("too many tags", { let mut m = valid(); m.tags = (0..9).map(|i| format!("t{i}")).collect(); m }),
            ("long tag", Memory { tags: vec!["a".repeat(25)], ..valid() }),
            ("duplicate tag", Memory { tags: vec!["a".to_owned(), "a".to_owned()], ..valid() }),
            ("empty tag", Memory { tags: vec![String::new()], ..valid() }),
            ("padded tag", Memory { tags: vec![" a".to_owned()], ..valid() }),
            ("empty session id", Memory { source: Some(Source { session_id: String::new(), title: "t".to_owned() }), ..valid() }),
            ("long title", Memory { source: Some(Source { session_id: "s".to_owned(), title: "t".repeat(201) }), ..valid() }),
        ];
        for (name, memory) in cases {
            assert!(memory.validate().is_err(), "{name} 应被拒绝");
        }
        let tomb = |f: &dyn Fn(&mut Memory)| {
            let mut m = Memory {
                schema: SCHEMA, id: "m-3f9a1c0b7d2e".to_owned(), kind: Kind::Note,
                text: String::new(), tags: Vec::new(), source: None,
                created_at: 500, updated_at: 500, revision: 2, device: "aaaa0001".to_owned(), deleted: true,
            };
            f(&mut m);
            m
        };
        for (name, memory) in [
            ("tombstone with text", tomb(&|m| m.text = "x".to_owned())),
            ("tombstone with tags", tomb(&|m| m.tags = vec!["t".to_owned()])),
            ("tombstone with source", tomb(&|m| m.source = Some(Source { session_id: "s".to_owned(), title: String::new() }))),
            ("tombstone kind", tomb(&|m| m.kind = Kind::Fact)),
            ("tombstone created != updated", tomb(&|m| m.created_at = 499)),
        ] {
            assert!(memory.validate().is_err(), "{name} 应被拒绝");
        }
    }

    #[test]
    fn store_exposes_vault_root() {
        let scratch = Scratch::new("store-vault-root");
        let root = scratch.root().to_path_buf();
        let store = store_with_device(&root, "aaaa0001");
        assert_eq!(store.vault_root(), root.as_path());
        assert_eq!(store.vault_root().join("memory"), store.dir);
    }
}
