//! 记忆同步：远端索引、单条决策、计划、合并（纯逻辑）与一次完整同步（Task 4）。

use crate::memory::{self, Memory};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

pub const INDEX_PATH: &str = "vault/memory-index.json";
pub const RECORD_PREFIX: &str = "vault/memory/";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub revision: u64,
    pub updated_at: u64,
    pub device: String,
    #[serde(default)]
    pub deleted: bool,
}

impl Entry {
    pub fn from_memory(memory: &Memory) -> Entry {
        Entry { revision: memory.revision, updated_at: memory.updated_at, device: memory.device.clone(), deleted: memory.deleted }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub schema: u32,
    pub memories: BTreeMap<String, Entry>,
}

impl Index {
    pub fn empty() -> Index {
        Index { schema: memory::SCHEMA, memories: BTreeMap::new() }
    }

    pub fn decode(bytes: &[u8]) -> Result<Index, String> {
        let index: Index = serde_json::from_slice(bytes).map_err(|error| format!("记忆索引无法解析：{error}"))?;
        if index.schema != memory::SCHEMA {
            return Err(format!("不支持的记忆索引版本：{}", index.schema));
        }
        for (id, entry) in &index.memories {
            if !memory::is_valid_id(id) {
                return Err(format!("记忆索引包含不合法的标识：{id}"));
            }
            if entry.revision < 1 {
                return Err(format!("记忆索引 {id} 的修订号必须大于 0"));
            }
            if !memory::is_valid_device(&entry.device) {
                return Err(format!("记忆索引 {id} 的设备标识不合法：{}", entry.device));
            }
        }
        Ok(index)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|error| format!("记忆索引无法编码：{error}"))
    }

    pub fn from_store(store: &memory::Store) -> Result<Index, String> {
        let mut index = Index::empty();
        for memory in store.all().map_err(|error| error.to_string())? {
            index.memories.insert(memory.id.clone(), Entry::from_memory(&memory));
        }
        Ok(index)
    }
}

/// 版本文件路径：文件名包含 `(id, revision, device)`，不同修订/设备永不共用同一路径。
pub fn record_path(id: &str, entry: &Entry) -> String {
    format!("{RECORD_PREFIX}{id}-{}-{}.json", entry.revision, entry.device)
}

/// 墓碑比较用的确定性全序：`(revision, updated_at, device)` 字典序。
pub fn ord(a: &Entry, b: &Entry) -> Ordering {
    (a.revision, a.updated_at, a.device.as_str()).cmp(&(b.revision, b.updated_at, b.device.as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    EnsureTombstone,
    Pull,
    Push,
    VerifySame,
    ForkThenPull,
}

#[cfg(test)]
pub fn decide(local: Option<&Memory>, remote: Option<&Entry>) -> Action {
    let local = local.map(Entry::from_memory);
    decide_entries(local.as_ref(), remote)
}

fn decide_entries(local: Option<&Entry>, remote: Option<&Entry>) -> Action {
    match (local, remote) {
        (_, Some(entry)) if entry.deleted => Action::EnsureTombstone,
        (None, None) => Action::None,
        (None, Some(_)) => Action::Pull,
        (Some(_), None) => Action::Push,
        (Some(local), Some(remote)) => {
            if local.deleted {
                // 删除优先：本地墓碑对远端有效记录无条件上传（不看 revision）。
                Action::Push
            } else if local.revision == remote.revision
                && local.updated_at == remote.updated_at
                && local.device == remote.device
            {
                Action::VerifySame
            } else if remote.revision > local.revision {
                Action::Pull
            } else if local.revision > remote.revision {
                Action::Push
            } else {
                Action::ForkThenPull
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub pull: Vec<String>,
    pub push: Vec<String>,
    pub fork: Vec<String>,
    pub verify: Vec<String>,
}

/// 只对远端有效条目与本地独有条目生成动作；远端墓碑统一由同步步骤 3 的 EnsureTombstone 处理。
/// `fork` 只列 ForkThenPull 的原 id；调用方在分叉上传后还要拉取这些原 id（sync 的拉取集合 = pull ∪ fork）。
pub fn plan(local: &Index, remote: &Index) -> Plan {
    let mut out = Plan::default();
    let ids: BTreeSet<&String> = local.memories.keys().chain(remote.memories.keys()).collect();
    for id in ids {
        match decide_entries(local.memories.get(id), remote.memories.get(id)) {
            Action::None | Action::EnsureTombstone => {}
            Action::Pull => out.pull.push(id.clone()),
            Action::Push => out.push.push(id.clone()),
            Action::VerifySame => out.verify.push(id.clone()),
            Action::ForkThenPull => out.fork.push(id.clone()),
        }
    }
    out
}

/// 合并两份索引快照：墓碑优先；两边都是墓碑或都有效时 revision 大者胜，修订相同取 `ord` 大者，`ord` 全同取本地。
pub fn merge(local: &Index, remote: &Index) -> Index {
    let mut memories = BTreeMap::new();
    for (id, local_entry) in &local.memories {
        let winner = match remote.memories.get(id) {
            Some(remote_entry) => {
                if local_entry.deleted || remote_entry.deleted {
                    if local_entry.deleted && remote_entry.deleted {
                        if ord(local_entry, remote_entry) == Ordering::Less { remote_entry.clone() } else { local_entry.clone() }
                    } else if local_entry.deleted {
                        local_entry.clone()
                    } else {
                        remote_entry.clone()
                    }
                } else if remote_entry.revision > local_entry.revision {
                    remote_entry.clone()
                } else if local_entry.revision > remote_entry.revision {
                    local_entry.clone()
                } else if ord(local_entry, remote_entry) == Ordering::Less {
                    remote_entry.clone()
                } else {
                    local_entry.clone()
                }
            }
            None => local_entry.clone(),
        };
        memories.insert(id.clone(), winner);
    }
    for (id, remote_entry) in &remote.memories {
        if !local.memories.contains_key(id) {
            memories.insert(id.clone(), remote_entry.clone());
        }
    }
    Index { schema: memory::SCHEMA, memories }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub pushed: usize,
    pub pulled: usize,
    pub conflicts: Vec<String>,
}

/// 执行一次完整同步。整个流程（含网络读写）持有记忆互斥锁：期间本进程的本地记忆修改等待结束。
/// 任一步失败立即返回 `Err`：已完成的本地落盘和远端上传保留，索引不写，挂起清空标记不清除。
pub fn sync(
    store: &memory::Store,
    remote: &mut dyn crate::vault_sync::RemoteFiles,
    at: u64,
) -> Result<Report, String> {
    memory::with_lock(|| sync_locked(store, remote, at))
}

fn sync_locked(
    store: &memory::Store,
    files: &mut dyn crate::vault_sync::RemoteFiles,
    at: u64,
) -> Result<Report, String> {
    let mut report = Report::default();
    let pending = store.clear_pending().map_err(|error| error.to_string())?;
    // 1. 挂起清空：把远端索引中本机没有的有效条目也墓碑化；快照留给步骤 2 复用。
    let pending_snapshot = if pending {
        let snapshot = read_index(&mut *files)?;
        if let Some(remote) = &snapshot {
            for (id, entry) in &remote.memories {
                if entry.deleted {
                    continue;
                }
                if store.get(id).map_err(|error| error.to_string())?.is_none() {
                    let updated_at = at.max(entry.updated_at);
                    let revision = entry
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| format!("记忆 {id} 的修订号溢出，无法为挂起清空生成墓碑"))?;
                    store
                        .put_local_tombstone(id, revision, updated_at, store.device())
                        .map_err(|error| error.to_string())?;
                }
            }
        }
        Some(snapshot)
    } else {
        None
    };
    // 2. 本地预快照先于步骤 3 的 EnsureTombstone：任何本地损坏都在任何落盘/上传前失败，
    //    不得让远端墓碑覆盖本地损坏记录后静默成功；再取远端索引（挂起清空时复用步骤 1 的快照）。
    let _local_pre_snapshot = Index::from_store(store)?;
    let remote = match pending_snapshot {
        Some(snapshot) => snapshot,
        None => read_index(&mut *files)?,
    };
    let (remote, had_index) = match remote {
        Some(index) => (index, true),
        None => (Index::empty(), false),
    };
    // 3. 远端墓碑：无论本地处于无记录、有效记录、旧墓碑、同一墓碑哪种状态，都对齐到同一规范化墓碑。
    for (id, entry) in &remote.memories {
        if entry.deleted {
            ensure_tombstone(store, &mut *files, id, entry, &mut report)?;
        }
    }
    // 4. 重取本地快照并生成计划。
    let local = Index::from_store(store)?;
    let actions = plan(&local, &remote);
    // 5. 分叉：先把本地版本另存副本并上传；原 id 之后跟随远端版本。
    for id in &actions.fork {
        let copy = store.fork_local(id, at).map_err(|error| error.to_string())?;
        store.drop_record(id).map_err(|error| error.to_string())?;
        push(store, &mut *files, &copy.id, &mut report)?;
        report.conflicts.push(copy.id);
    }
    // 6. 拉取：分叉的原 id 也跟随远端版本。
    for id in actions.fork.iter().chain(actions.pull.iter()) {
        let entry = remote
            .memories
            .get(id)
            .ok_or_else(|| format!("内部错误：远端索引缺少 {id} 的版本"))?;
        pull(store, &mut *files, id, entry, &mut report)?;
    }
    // 7. 上传。
    for id in &actions.push {
        push(store, &mut *files, id, &mut report)?;
    }
    // 8. 同版本记录核对。
    for id in &actions.verify {
        let entry = remote
            .memories
            .get(id)
            .ok_or_else(|| format!("内部错误：远端索引缺少 {id} 的版本"))?;
        verify_same(store, &mut *files, id, entry, &mut report)?;
    }
    // 10. 收尾：本地最新条目、步骤 2 的远端快照、重新读取的远端索引三方合并后写回。
    let after = Index::from_store(store)?;
    let latest = read_index(&mut *files)?.unwrap_or_else(Index::empty);
    let merged = merge(&merge(&after, &remote), &latest);
    if !had_index || merged != latest {
        files
            .put(INDEX_PATH, &merged.encode()?)
            .map_err(|error| format!("写入记忆索引失败：{error}"))?;
    }
    // 11. 挂起清空成功收尾。
    if pending {
        store.finish_clear().map_err(|error| error.to_string())?;
    }
    Ok(report)
}

fn read_index(files: &mut dyn crate::vault_sync::RemoteFiles) -> Result<Option<Index>, String> {
    match files.get(INDEX_PATH).map_err(|error| format!("读取记忆索引失败：{error}"))? {
        None => Ok(None),
        Some(bytes) => Index::decode(&bytes).map(Some),
    }
}

fn decode_remote_record(bytes: &[u8], path: &str) -> Result<Memory, String> {
    let memory: Memory =
        serde_json::from_slice(bytes).map_err(|error| format!("远端记忆 {path} 无法解析：{error}"))?;
    memory
        .validate()
        .map_err(|error| format!("远端记忆 {path} 内容不合法：{error}"))?;
    Ok(memory)
}

fn ensure_tombstone(
    store: &memory::Store,
    files: &mut dyn crate::vault_sync::RemoteFiles,
    id: &str,
    r: &Entry,
    report: &mut Report,
) -> Result<(), String> {
    let path = record_path(id, r);
    match files.get(&path).map_err(|error| format!("读取远端记忆 {path} 失败：{error}"))? {
        None => {
            let record = Memory {
                schema: memory::SCHEMA,
                id: id.to_owned(),
                kind: memory::Kind::Note,
                text: String::new(),
                tags: Vec::new(),
                source: None,
                created_at: r.updated_at,
                updated_at: r.updated_at,
                revision: r.revision,
                device: r.device.clone(),
                deleted: true,
            };
            record
                .validate()
                .map_err(|error| format!("记忆索引 {id} 的墓碑版本不合法：{error}"))?;
            let bytes = serde_json::to_vec_pretty(&record)
                .map_err(|error| format!("记忆 {id} 无法编码：{error}"))?;
            files
                .put(&path, &bytes)
                .map_err(|error| format!("上传记忆墓碑 {path} 失败：{error}"))?;
            report.pushed += 1;
            store.put_remote(record).map_err(|error| error.to_string())?;
        }
        Some(bytes) => {
            let record = decode_remote_record(&bytes, &path)?;
            let matches = record.deleted
                && record.kind == memory::Kind::Note
                && record.created_at == record.updated_at
                && record.id == id
                && record.revision == r.revision
                && record.updated_at == r.updated_at
                && record.device == r.device;
            if !matches {
                return Err(format!("远端记忆 {path} 与索引中的墓碑版本不一致，拒绝使用"));
            }
            store.put_remote(record).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn pull(
    store: &memory::Store,
    files: &mut dyn crate::vault_sync::RemoteFiles,
    id: &str,
    r: &Entry,
    report: &mut Report,
) -> Result<(), String> {
    let path = record_path(id, r);
    let bytes = files
        .get(&path)
        .map_err(|error| format!("读取远端记忆 {path} 失败：{error}"))?
        .ok_or_else(|| format!("远端缺少记忆记录 {path}（索引指向的版本不存在）"))?;
    let record = decode_remote_record(&bytes, &path)?;
    let matches = !record.deleted
        && record.id == id
        && record.revision == r.revision
        && record.updated_at == r.updated_at
        && record.device == r.device;
    if !matches {
        return Err(format!("远端记忆 {path} 与索引中的版本不一致，拒绝拉取"));
    }
    store.put_remote(record).map_err(|error| error.to_string())?;
    report.pulled += 1;
    Ok(())
}

fn push(
    store: &memory::Store,
    files: &mut dyn crate::vault_sync::RemoteFiles,
    id: &str,
    report: &mut Report,
) -> Result<(), String> {
    let memory = store
        .get(id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("本机缺少记忆 {id}，无法上传"))?;
    let entry = Entry::from_memory(&memory);
    let path = record_path(id, &entry);
    match files.get(&path).map_err(|error| format!("读取远端记忆 {path} 失败：{error}"))? {
        None => {
            let bytes = serde_json::to_vec_pretty(&memory)
                .map_err(|error| format!("记忆 {id} 无法编码：{error}"))?;
            files
                .put(&path, &bytes)
                .map_err(|error| format!("上传记忆 {id} 失败：{error}"))?;
            report.pushed += 1;
        }
        Some(bytes) => {
            let existing = decode_remote_record(&bytes, &path)?;
            if existing != memory {
                return Err(format!("远端记忆 {path} 已有不同内容，拒绝覆盖（可能复制了含 device.json 的 Vault）"));
            }
        }
    }
    Ok(())
}

fn verify_same(
    store: &memory::Store,
    files: &mut dyn crate::vault_sync::RemoteFiles,
    id: &str,
    r: &Entry,
    report: &mut Report,
) -> Result<(), String> {
    let local = store
        .get(id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("本机缺少记忆 {id}，无法核对同版本记录"))?;
    let local_matches = !local.deleted
        && local.id == id
        && local.revision == r.revision
        && local.updated_at == r.updated_at
        && local.device == r.device;
    if !local_matches {
        return Err(format!("本机记忆 {id} 与远端索引版本不一致，无法核对同版本记录"));
    }
    let path = record_path(id, r);
    match files.get(&path).map_err(|error| format!("读取远端记忆 {path} 失败：{error}"))? {
        None => {
            let bytes = serde_json::to_vec_pretty(&local)
                .map_err(|error| format!("记忆 {id} 无法编码：{error}"))?;
            files
                .put(&path, &bytes)
                .map_err(|error| format!("补传记忆 {path} 失败：{error}"))?;
            report.pushed += 1;
        }
        Some(bytes) => {
            let existing = decode_remote_record(&bytes, &path)?;
            let matches = !existing.deleted
                && existing.id == id
                && existing.revision == r.revision
                && existing.updated_at == r.updated_at
                && existing.device == r.device
                && existing == local;
            if !matches {
                return Err(format!("远端记忆 {path} 与本地同版本记录不一致，拒绝覆盖"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Kind, Memory, SCHEMA};
    use crate::vault_sync::RemoteFiles;
    use std::collections::BTreeMap;

    fn entry(revision: u64, updated_at: u64, device: &str, deleted: bool) -> Entry {
        Entry { revision, updated_at, device: device.to_owned(), deleted }
    }

    fn memory(id: &str, revision: u64, updated_at: u64, device: &str, deleted: bool) -> Memory {
        if deleted {
            Memory {
                schema: SCHEMA, id: id.to_owned(), kind: Kind::Note, text: String::new(), tags: Vec::new(), source: None,
                created_at: updated_at, updated_at, revision, device: device.to_owned(), deleted: true,
            }
        } else {
            Memory {
                schema: SCHEMA, id: id.to_owned(), kind: Kind::Fact, text: "正文".to_owned(), tags: Vec::new(), source: None,
                created_at: 1, updated_at, revision, device: device.to_owned(), deleted: false,
            }
        }
    }

    fn index(entries: &[(&str, Entry)]) -> Index {
        let mut out = Index::empty();
        for (id, value) in entries {
            out.memories.insert((*id).to_owned(), value.clone());
        }
        out
    }

    #[test]
    fn decide_covers_every_row_of_the_table() {
        use Action::*;
        let id = "m-000000000001";
        let tomb = entry(2, 500, "bbbb0002", true);
        assert_eq!(decide(Option::None, Some(&tomb)), EnsureTombstone);
        assert_eq!(decide(Some(&memory(id, 1, 100, "aaaa0001", false)), Some(&tomb)), EnsureTombstone);
        assert_eq!(decide(Some(&memory(id, 9, 900, "cccc0003", true)), Some(&tomb)), EnsureTombstone);
        assert_eq!(decide(Some(&memory(id, 2, 500, "bbbb0002", true)), Some(&tomb)), EnsureTombstone);
        assert_eq!(decide(Option::None, Option::None), None);
        let valid = entry(1, 100, "aaaa0001", false);
        assert_eq!(decide(Option::None, Some(&valid)), Pull);
        assert_eq!(decide(Some(&memory(id, 1, 100, "aaaa0001", false)), Option::None), Push);
        assert_eq!(decide(Some(&memory(id, 1, 100, "aaaa0001", true)), Option::None), Push);
        let same = memory(id, 1, 100, "aaaa0001", false);
        assert_eq!(decide(Some(&same), Some(&valid)), VerifySame);
        let newer_remote = entry(2, 50, "bbbb0002", false); // revision 优先于时间
        assert_eq!(decide(Some(&memory(id, 1, 900, "aaaa0001", false)), Some(&newer_remote)), Pull);
        let newer_local = memory(id, 3, 10, "aaaa0001", false);
        assert_eq!(decide(Some(&newer_local), Some(&entry(2, 9_999, "bbbb0002", false))), Push);
        let remote_same_rev = entry(2, 200, "bbbb0002", false);
        assert_eq!(decide(Some(&memory(id, 2, 100, "aaaa0001", false)), Some(&remote_same_rev)), ForkThenPull);
        assert_eq!(decide(Some(&memory(id, 2, 200, "aaaa0001", false)), Some(&remote_same_rev)), ForkThenPull, "同 revision 同时间不同设备也要分叉");
        assert_eq!(decide(Some(&memory(id, 2, 100, "bbbb0002", false)), Some(&remote_same_rev)), ForkThenPull, "同设备同 revision 仅 updated_at 不同仍属同修订不同版本，必须分叉（无同设备例外）");
        assert_eq!(decide(Some(&memory(id, 2, 100, "aaaa0001", true)), Some(&remote_same_rev)), Push, "本地墓碑对远端有效无条件 Push");
        assert_eq!(decide(Some(&memory(id, 1, 100, "aaaa0001", true)), Some(&entry(9, 9, "bbbb0002", false))), Push, "本地墓碑即使 revision 更低也删除优先");
    }

    #[test]
    fn plan_classifies_actions_sorted_and_skips_remote_tombstones() {
        let tomb = entry(3, 300, "cccc0003", true);
        let local = index(&[("m-000000000001", entry(3, 300, "cccc0003", true))]);
        let remote = index(&[("m-000000000001", tomb.clone())]);
        assert_eq!(plan(&local, &remote), Plan::default(), "远端墓碑不进入 plan");
        let mut local = index(&[
            ("m-000000000003", entry(2, 200, "aaaa0001", false)), // 本地高 → Push
            ("m-000000000004", entry(1, 100, "aaaa0001", false)), // 同修订不同版本 → fork
            ("m-000000000005", entry(1, 100, "aaaa0001", true)),  // 本地墓碑 vs 远端有效 → Push
            ("m-000000000007", entry(3, 300, "aaaa0001", false)), // 本地低 → Pull
            ("m-000000000008", entry(2, 200, "aaaa0001", false)), // 同版本 → VerifySame
        ]);
        local.memories.insert("m-000000000002".to_owned(), entry(1, 100, "aaaa0001", false)); // 远端无 → Push
        let remote = index(&[
            ("m-000000000003", entry(1, 50, "bbbb0002", false)),
            ("m-000000000004", entry(1, 100, "bbbb0002", false)),
            ("m-000000000005", entry(1, 100, "bbbb0002", false)),
            ("m-000000000006", entry(1, 100, "bbbb0002", false)), // 本地无 → Pull
            ("m-000000000007", entry(4, 400, "aaaa0001", false)),
            ("m-000000000008", entry(2, 200, "aaaa0001", false)),
            ("m-000000000009", entry(5, 500, "cccc0003", true)),  // 远端墓碑跳过
        ]);
        let plan = plan(&local, &remote);
        assert_eq!(plan.pull, vec!["m-000000000006", "m-000000000007"]);
        assert_eq!(plan.push, vec!["m-000000000002", "m-000000000003", "m-000000000005"]);
        assert_eq!(plan.fork, vec!["m-000000000004"]);
        assert_eq!(plan.verify, vec!["m-000000000008"]);
    }

    #[test]
    fn merge_prefers_tombstones_then_higher_revision_then_ord() {
        let l = index(&[
            ("m-000000000001", entry(1, 100, "aaaa0001", false)),
            ("m-000000000002", entry(2, 200, "aaaa0001", false)),
            ("m-000000000003", entry(1, 100, "aaaa0001", true)),
            ("m-000000000004", entry(2, 300, "aaaa0001", true)),
            ("m-000000000005", entry(1, 100, "aaaa0001", false)),
            ("m-000000000006", entry(1, 100, "aaaa0001", false)),
        ]);
        let r = index(&[
            ("m-000000000001", entry(2, 50, "bbbb0002", false)), // revision 大者胜（时间更小也胜）
            ("m-000000000002", entry(2, 200, "bbbb0002", false)), // 修订、时间同 → 设备字典序 bbbb > aaaa
            ("m-000000000003", entry(1, 100, "bbbb0002", false)), // 删 vs 改 → 墓碑胜
            ("m-000000000004", entry(3, 10, "bbbb0002", true)),  // 两个墓碑 → revision 3 大者
            ("m-000000000005", entry(1, 100, "aaaa0001", false)), // ord 全同 → 取本地
            ("m-000000000009", entry(1, 100, "cccc0003", false)), // 仅远端
        ]);
        let merged = merge(&l, &r);
        assert_eq!(merged.schema, SCHEMA);
        assert_eq!(merged.memories.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["m-000000000001", "m-000000000002", "m-000000000003", "m-000000000004", "m-000000000005", "m-000000000006", "m-000000000009"]);
        assert_eq!(merged.memories["m-000000000001"], r.memories["m-000000000001"]);
        assert_eq!(merged.memories["m-000000000002"], r.memories["m-000000000002"]);
        assert_eq!(merged.memories["m-000000000003"], l.memories["m-000000000003"]);
        assert_eq!(merged.memories["m-000000000004"], r.memories["m-000000000004"]);
        assert_eq!(merged.memories["m-000000000005"], l.memories["m-000000000005"]);
        assert_eq!(merged.memories["m-000000000006"], l.memories["m-000000000006"]);
        assert_eq!(merged.memories["m-000000000009"], r.memories["m-000000000009"]);
        // 墓碑 vs 有效时即使有效方 revision 更高也取墓碑
        let l2 = index(&[("m-000000000001", entry(2, 200, "aaaa0001", true))]);
        let r2 = index(&[("m-000000000001", entry(7, 700, "bbbb0002", false))]);
        assert_eq!(merge(&l2, &r2).memories["m-000000000001"], l2.memories["m-000000000001"]);
        assert_eq!(merge(&r2, &l2).memories["m-000000000001"], l2.memories["m-000000000001"]);
    }

    #[test]
    fn index_round_trips_and_decode_rejects_bad_schema_ids_revisions_and_devices() {
        let original = index(&[("m-000000000001", entry(2, 300, "aaaa0001", true)), ("m-000000000002", entry(1, 100, "bbbb0002", false))]);
        let bytes = original.encode().unwrap();
        assert_eq!(Index::decode(&bytes).unwrap(), original);
        assert_eq!(Index::decode(br#"{"schema":1,"memories":{}}"#).unwrap(), Index::empty());
        for (name, text) in [
            ("bad json", "{oops"),
            ("schema", r#"{"schema":2,"memories":{}}"#),
            ("bad id", r#"{"schema":1,"memories":{"bad-id":{"revision":1,"updated_at":1,"device":"aaaa0001"}}}"#),
            ("revision 0", r#"{"schema":1,"memories":{"m-000000000001":{"revision":0,"updated_at":1,"device":"aaaa0001"}}}"#),
            ("device", r#"{"schema":1,"memories":{"m-000000000001":{"revision":1,"updated_at":1,"device":"AAAA0001"}}}"#),
        ] {
            assert!(Index::decode(text.as_bytes()).is_err(), "{name} 应被拒绝");
        }
        let parsed = Index::decode(br#"{"schema":1,"extra":true,"memories":{"m-000000000001":{"revision":1,"updated_at":1,"device":"aaaa0001"}}}"#).unwrap();
        assert!(!parsed.memories["m-000000000001"].deleted, "deleted 缺省为 false，未知字段忽略");
        let m = memory("m-000000000001", 3, 300, "aaaa0001", true);
        assert_eq!(Entry::from_memory(&m), entry(3, 300, "aaaa0001", true));
    }

    #[test]
    fn record_path_contains_the_immutable_version_triple() {
        assert_eq!(record_path("m-3f9a1c0b7d2e", &entry(12, 300, "0a1b2c3d", false)), "vault/memory/m-3f9a1c0b7d2e-12-0a1b2c3d.json");
        assert_eq!(record_path("m-3f9a1c0b7d2e", &entry(1, 300, "0a1b2c3d", true)), "vault/memory/m-3f9a1c0b7d2e-1-0a1b2c3d.json");
        assert_eq!(INDEX_PATH, "vault/memory-index.json");
        assert_eq!(ord(&entry(1, 500, "ffffffff", false), &entry(2, 1, "00000000", false)), std::cmp::Ordering::Less);
        assert_eq!(ord(&entry(2, 500, "aaaa0001", false), &entry(2, 500, "aaaa0002", false)), std::cmp::Ordering::Less);
    }

    #[derive(Default)]
    struct FakeRemote {
        files: BTreeMap<String, Vec<u8>>,
        gets_fail: BTreeMap<String, usize>,       // 路径 → 剩余 GET 失败次数
        puts_fail: BTreeMap<String, usize>,       // 路径 → 剩余 PUT 失败次数
        fail_memory_puts: usize,                  // 接下来多少次以 vault/memory/ 开头的 PUT 失败
        puts: Vec<String>,                        // 成功写入的路径（按顺序）
        index_gets: usize,
        inject_on_index_get: Option<(usize, String, Entry, Vec<u8>)>, // 第 N 次 GET 索引时先让“另一台设备”插入一条再返回
    }

    impl RemoteFiles for FakeRemote {
        fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
            if let Some(remaining) = self.gets_fail.get_mut(path) {
                if *remaining > 0 {
                    *remaining -= 1;
                    return Err(format!("模拟 GET 失败：{path}"));
                }
            }
            if path == INDEX_PATH {
                self.index_gets += 1;
                if let Some((trigger, id, entry, record)) = self.inject_on_index_get.take() {
                    if self.index_gets == trigger {
                        let mut index = self.files.get(INDEX_PATH).map(|bytes| Index::decode(bytes).unwrap()).unwrap_or_else(Index::empty);
                        index.memories.insert(id.clone(), entry.clone());
                        self.files.insert(INDEX_PATH.to_owned(), index.encode().unwrap());
                        self.files.insert(record_path(&id, &entry), record);
                    } else {
                        self.inject_on_index_get = Some((trigger, id, entry, record));
                    }
                }
            }
            Ok(self.files.get(path).cloned())
        }

        fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
            if let Some(remaining) = self.puts_fail.get_mut(path) {
                if *remaining > 0 {
                    *remaining -= 1;
                    return Err(format!("模拟 PUT 失败：{path}"));
                }
            }
            if path.starts_with(RECORD_PREFIX) && self.fail_memory_puts > 0 {
                self.fail_memory_puts -= 1;
                return Err(format!("模拟记忆文件 PUT 失败：{path}"));
            }
            self.puts.push(path.to_owned());
            self.files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        }

        fn delete(&mut self, path: &str) -> Result<(), String> {
            self.files.remove(path);
            Ok(())
        }
    }

    static STORE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "ai-tool-memory-sync-{tag}-{}-{}",
                std::process::id(),
                STORE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn device_store(tag: &str, device: &str) -> (Scratch, memory::Store) {
        let scratch = Scratch::new(tag);
        std::fs::write(scratch.0.join("device.json"), format!("{{\"id\":\"{device}\"}}")).unwrap();
        let store = memory::Store::open(&scratch.0).unwrap();
        (scratch, store)
    }

    fn valid_memory(id: &str, text: &str, revision: u64, updated_at: u64, device: &str) -> Memory {
        Memory {
            schema: SCHEMA, id: id.to_owned(), kind: Kind::Fact, text: text.to_owned(), tags: vec!["标签".to_owned()],
            source: None, created_at: 100, updated_at, revision, device: device.to_owned(), deleted: false,
        }
    }

    fn tombstone(id: &str, revision: u64, updated_at: u64, device: &str) -> Memory {
        Memory {
            schema: SCHEMA, id: id.to_owned(), kind: Kind::Note, text: String::new(), tags: Vec::new(), source: None,
            created_at: updated_at, updated_at, revision, device: device.to_owned(), deleted: true,
        }
    }

    fn index_bytes(index: &Index) -> Vec<u8> {
        index.encode().unwrap()
    }

    fn parsed(bytes: &[u8]) -> Memory {
        serde_json::from_slice(bytes).unwrap()
    }

    fn remote_get_index(remote: &FakeRemote) -> Option<Index> {
        remote.files.get(INDEX_PATH).map(|bytes| Index::decode(bytes).unwrap())
    }

    fn remote_has_record(remote: &FakeRemote, id: &str, entry: &Entry) -> bool {
        remote.files.contains_key(&record_path(id, entry))
    }

    /// 把一条远端索引条目与对应记录文件直接放进假远端（模拟另一台设备的发布）。
    fn seed_remote(remote: &mut FakeRemote, memory: &Memory) {
        let entry = Entry::from_memory(memory);
        let mut index = remote_get_index(remote).unwrap_or_else(Index::empty);
        index.memories.insert(memory.id.clone(), entry.clone());
        remote.files.insert(INDEX_PATH.to_owned(), index_bytes(&index));
        remote.files.insert(record_path(&memory.id, &entry), serde_json::to_vec_pretty(memory).unwrap());
    }

    fn publish(store: &memory::Store, remote: &mut FakeRemote, at: u64) -> Report {
        sync(store, remote, at).unwrap()
    }

    #[test]
    fn sync_pushes_new_local_memory_and_is_idempotent() {
        let (_scratch, store) = device_store("push", "aaaa0001");
        let memory = store.create(Kind::Preference, "回答默认用中文", &["语言".to_owned()], None, 1_000).unwrap();
        let mut remote = FakeRemote::default();
        let report = publish(&store, &mut remote, 1_100);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let entry = Entry::from_memory(&memory);
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&entry));
        let path = record_path(&memory.id, &entry);
        assert_eq!(parsed(&remote.files[&path]), memory);
        assert_eq!(remote.puts, vec![path, INDEX_PATH.to_owned()]);
        let report = publish(&store, &mut remote, 1_200);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote.puts.len(), 2, "第二次同步不应再上传记录或重写索引（同版本记录走 VerifySame）");
        assert_eq!(store.get(&memory.id).unwrap(), Some(memory));
    }

    #[test]
    fn sync_pulls_remote_only_memory() {
        let (_scratch, store) = device_store("pull", "aaaa0001");
        let memory = valid_memory("m-000000000001", "远端正文", 2, 300, "bbbb0002");
        let entry = Entry::from_memory(&memory);
        let mut remote = FakeRemote::default();
        seed_remote(&mut remote, &memory);
        let before = remote.files[INDEX_PATH].clone();
        let report = publish(&store, &mut remote, 1_000);
        assert_eq!(report, Report { pushed: 0, pulled: 1, conflicts: Vec::new() });
        assert_eq!(store.get(&memory.id).unwrap(), Some(memory.clone()));
        assert!(remote.puts.is_empty(), "拉取成功且索引已一致时不应重写索引");
        assert_eq!(remote.files[INDEX_PATH], before);
        assert!(remote_has_record(&remote, &memory.id, &entry));
    }

    #[test]
    fn sync_local_higher_revision_pushes_to_new_path_and_keeps_old_file() {
        let (_scratch, store) = device_store("higher", "aaaa0001");
        let memory = store.create(Kind::Preference, "本机正文", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let first = Entry::from_memory(&memory);
        let old_path = record_path(&memory.id, &first);
        let old_bytes = remote.files[&old_path].clone();
        let updated = store.update(&memory.id, None, "本机正文 v2", None, 200).unwrap();
        let report = publish(&store, &mut remote, 250);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let entry = Entry::from_memory(&updated);
        assert_eq!(remote_get_index(&remote).unwrap().memories[&updated.id], entry);
        assert_eq!(parsed(&remote.files[&record_path(&updated.id, &entry)]), updated);
        assert_eq!(remote.files[&old_path], old_bytes, "旧版本文件不被覆盖也不删除");
        assert_eq!(parsed(&remote.files[&old_path]), memory);
    }

    #[test]
    fn sync_same_revision_with_different_identity_forks_local_and_follows_remote() {
        let (_scratch, store) = device_store("fork", "aaaa0001");
        let memory = store.create(Kind::Preference, "本机正文", &["甲".to_owned()], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let updated = store.update(&memory.id, None, "本机正文 v2", None, 200).unwrap();
        let remote_version = valid_memory(&memory.id, "远端版本", 2, 300, "cccc0003");
        seed_remote(&mut remote, &remote_version);
        let report = publish(&store, &mut remote, 400);
        assert_eq!(report.pulled, 1);
        assert_eq!(report.pushed, 1);
        assert_eq!(report.conflicts.len(), 1);
        let copy_id = report.conflicts[0].clone();
        assert!(memory::is_valid_id(&copy_id) && copy_id != updated.id);
        let copy = store.get(&copy_id).unwrap().unwrap();
        assert_eq!(copy.text, "本机正文 v2");
        assert_eq!(copy.tags, vec!["甲".to_owned(), "冲突副本".to_owned()]);
        assert_eq!((copy.revision, copy.created_at, copy.updated_at, copy.device.as_str()), (1, 400, 400, "aaaa0001"));
        let original = store.get(&memory.id).unwrap().unwrap();
        assert_eq!(original, remote_version, "原 id 跟随远端版本");
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&Entry::from_memory(&remote_version)));
        assert_eq!(index.memories.get(&copy_id), Some(&Entry::from_memory(&copy)));
        assert!(remote_has_record(&remote, &copy_id, &Entry::from_memory(&copy)));
        let puts = remote.puts.len();
        let index_before = remote.files[INDEX_PATH].clone();
        let report = publish(&store, &mut remote, 500);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote.puts.len(), puts, "收敛后再次同步不应写入任何东西");
        assert_eq!(remote.files[INDEX_PATH], index_before);
    }

    #[test]
    fn sync_local_tombstone_over_remote_valid_pushes_tombstone_and_tombstone_wins_index() {
        let (_a, a) = device_store("del-a", "aaaa0001");
        let (_b, b) = device_store("del-b", "bbbb0002");
        let memory = a.create(Kind::Fact, "会被删除", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&a, &mut remote, 150);
        publish(&b, &mut remote, 160);
        assert_eq!(b.get(&memory.id).unwrap(), Some(memory.clone()));
        let old_entry = Entry::from_memory(&memory);
        let old_path = record_path(&memory.id, &old_entry);
        let old_bytes = remote.files[&old_path].clone();
        let deleted = b.delete(&memory.id, 300).unwrap();
        let report = publish(&b, &mut remote, 350);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let entry = Entry::from_memory(&deleted);
        assert!(entry.deleted);
        assert_eq!(remote_get_index(&remote).unwrap().memories[&deleted.id], entry);
        assert!(remote_has_record(&remote, &deleted.id, &entry));
        assert_eq!(remote.files[&old_path], old_bytes, "远端有效旧版本文件仍在，但索引指向墓碑");
        // A 同步：远端索引是墓碑 → EnsureTombstone 对齐本地，不重新发布 A 的有效记录
        let report = publish(&a, &mut remote, 400);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() });
        assert_eq!(a.get(&memory.id).unwrap(), Some(deleted.clone()));
        assert!(a.list().unwrap().is_empty());
        assert_eq!(remote_get_index(&remote).unwrap().memories[&deleted.id], entry);
    }

    #[test]
    fn ensure_tombstone_repairs_missing_file_for_all_local_states_and_is_idempotent() {
        let id = "m-000000000001";
        let entry = entry(2, 500, "bbbb0002", true);
        let canonical = tombstone(id, 2, 500, "bbbb0002");
        let path = record_path(id, &entry);
        for name in ["none", "valid", "old_tombstone", "same_tombstone"] {
            let (_scratch, store) = device_store(&format!("ensure-{name}"), "aaaa0001");
            match name {
                "none" => {}
                "valid" => store.put_remote(valid_memory(id, "旧本地有效", 1, 100, "aaaa0001")).unwrap(),
                "old_tombstone" => { store.put_local_tombstone(id, 1, 100, "cccc0003").unwrap(); }
                _ => { store.put_local_tombstone(id, 2, 500, "bbbb0002").unwrap(); }
            }
            let mut remote = FakeRemote::default();
            let mut index = Index::empty();
            index.memories.insert(id.to_owned(), entry.clone());
            let index_raw = index_bytes(&index);
            remote.files.insert(INDEX_PATH.to_owned(), index_raw.clone());
            assert!(!remote_has_record(&remote, id, &entry), "{name}: 起始远端缺少墓碑文件");
            let report = publish(&store, &mut remote, 900);
            assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "{name}");
            assert!(remote_has_record(&remote, id, &entry));
            assert_eq!(parsed(&remote.files[&path]), canonical);
            assert_eq!(store.get(id).unwrap(), Some(canonical.clone()), "{name}: 本地对齐为同一规范化墓碑");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{name}: 无需改写索引");
            let puts = remote.puts.clone();
            let report = publish(&store, &mut remote, 1_000);
            assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() }, "{name}: 第二次应无动作");
            assert_eq!(remote.puts, puts, "{name}: 第二次不应写入");
        }
    }

    #[test]
    fn ensure_tombstone_put_failure_leaves_local_untouched_and_retries_next_sync() {
        let id = "m-000000000001";
        let entry = entry(2, 500, "bbbb0002", true);
        let canonical = tombstone(id, 2, 500, "bbbb0002");
        let path = record_path(id, &entry);
        let (_scratch, store) = device_store("ensure-fail", "aaaa0001");
        let local_valid = valid_memory(id, "本机有效", 1, 100, "aaaa0001");
        store.put_remote(local_valid.clone()).unwrap();
        let mut remote = FakeRemote::default();
        let mut index = Index::empty();
        index.memories.insert(id.to_owned(), entry.clone());
        remote.files.insert(INDEX_PATH.to_owned(), index_bytes(&index));
        remote.puts_fail.insert(path.clone(), 1);
        assert!(sync(&store, &mut remote, 900).is_err());
        assert_eq!(store.get(id).unwrap(), Some(local_valid), "PUT 失败时不得改写本地");
        assert_eq!(remote.files[INDEX_PATH], index_bytes(&index), "失败时索引不写");
        assert!(!remote_has_record(&remote, id, &entry));
        let report = publish(&store, &mut remote, 1_000);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "下次同步仍能进入 EnsureTombstone 补传");
        assert_eq!(parsed(&remote.files[&path]), canonical);
        assert_eq!(store.get(id).unwrap(), Some(canonical));
    }

    #[test]
    fn ensure_tombstone_rejects_mismatched_or_invalid_remote_files() {
        let id = "m-000000000001";
        let entry = entry(2, 500, "bbbb0002", true);
        let path = record_path(id, &entry);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("valid-record", serde_json::to_vec_pretty(&valid_memory(id, "不是墓碑", 2, 500, "bbbb0002")).unwrap()),
            ("different-time", serde_json::to_vec_pretty(&tombstone(id, 2, 499, "bbbb0002")).unwrap()),
            ("different-device", serde_json::to_vec_pretty(&tombstone(id, 2, 500, "cccc0003")).unwrap()),
            ("different-revision", serde_json::to_vec_pretty(&tombstone(id, 3, 500, "bbbb0002")).unwrap()),
            ("different-id", serde_json::to_vec_pretty(&tombstone("m-000000000002", 2, 500, "bbbb0002")).unwrap()),
            ("created-not-updated", serde_json::to_vec_pretty(&Memory { created_at: 499, ..tombstone(id, 2, 500, "bbbb0002") }).unwrap()),
            ("not-json", b"{broken".to_vec()),
            ("kind-not-note", serde_json::to_vec_pretty(&Memory { kind: Kind::Fact, ..tombstone(id, 2, 500, "bbbb0002") }).unwrap()),
        ];
        for (name, bytes) in cases {
            let (_scratch, store) = device_store(&format!("ensure-bad-{name}"), "aaaa0001");
            let local = valid_memory(id, "本机有效", 1, 100, "aaaa0001");
            store.put_remote(local.clone()).unwrap();
            let mut remote = FakeRemote::default();
            let mut index = Index::empty();
            index.memories.insert(id.to_owned(), entry.clone());
            let index_raw = index_bytes(&index);
            remote.files.insert(INDEX_PATH.to_owned(), index_raw.clone());
            remote.files.insert(path.clone(), bytes.clone());
            let error = sync(&store, &mut remote, 900).unwrap_err();
            assert!(!error.is_empty(), "{name}");
            assert_eq!(store.get(id).unwrap(), Some(local.clone()), "{name}: 本地不得被删或被改");
            assert_eq!(remote.files[&path], bytes, "{name}: 远端文件不得被覆盖");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{name}: 索引不得被改写");
            assert!(remote.puts.is_empty(), "{name}: 不应有任何写入");
        }
    }

    #[test]
    fn sync_repairs_deleted_remote_tombstone_file_after_losing_index() {
        // B 删除并上传墓碑；远端墓碑文件被删；C 用旧有效记录同步时重建墓碑文件；远端索引又丢失；B 再同步应跳过上传并恢复索引。
        let (_b_scratch, b) = device_store("tomb-b", "bbbb0002");
        let (_c_scratch, c) = device_store("tomb-c", "cccc0003");
        let memory = b.create(Kind::Fact, "正文", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&b, &mut remote, 150);
        c.put_remote(memory.clone()).unwrap(); // C 持有旧有效记录
        let deleted = b.delete(&memory.id, 300).unwrap();
        let tomb_entry = Entry::from_memory(&deleted);
        let tomb_path = record_path(&memory.id, &tomb_entry);
        publish(&b, &mut remote, 350);
        assert_eq!(parsed(&remote.files[&tomb_path]), deleted);
        remote.files.remove(&tomb_path); // 远端墓碑文件被删除
        let report = publish(&c, &mut remote, 400); // C 同步：EnsureTombstone 重建并 PUT
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        assert_eq!(parsed(&remote.files[&tomb_path]), deleted);
        assert_eq!(c.get(&memory.id).unwrap(), Some(deleted.clone()));
        remote.files.remove(INDEX_PATH); // 远端索引丢失
        let puts_before = remote.puts.len();
        let report = publish(&b, &mut remote, 500);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() }, "同路径整条相等应跳过上传而不是报错");
        assert_eq!(remote_get_index(&remote).unwrap().memories[&memory.id], tomb_entry);
        assert_eq!(remote.puts[puts_before..], vec![INDEX_PATH.to_owned()], "只补写索引");
        assert_eq!(parsed(&remote.files[&tomb_path]), deleted);
    }

    #[test]
    fn verify_same_healthy_is_noop_and_keeps_index() {
        let (_scratch, store) = device_store("verify-ok", "aaaa0001");
        let _memory = store.create(Kind::Fact, "同版本", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let puts = remote.puts.clone();
        let index = remote.files[INDEX_PATH].clone();
        let report = publish(&store, &mut remote, 200);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts, "同版本记录合格时无任何写入");
        assert_eq!(remote.files[INDEX_PATH], index);
    }

    #[test]
    fn verify_same_restores_missing_remote_file_and_retries_after_failed_put() {
        let (_scratch, store) = device_store("verify-missing", "aaaa0001");
        let memory = store.create(Kind::Fact, "会被误删", &[], None, 100).unwrap();
        let entry = Entry::from_memory(&memory);
        let path = record_path(&memory.id, &entry);
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        remote.files.remove(&path); // 远端同版本记录文件丢失
        let index = remote.files[INDEX_PATH].clone();
        remote.puts_fail.insert(path.clone(), 1);
        let error = sync(&store, &mut remote, 200).unwrap_err();
        assert!(!error.is_empty());
        assert!(!remote.files.contains_key(&path), "补传失败后远端仍缺失");
        assert_eq!(remote.files[INDEX_PATH], index);
        let report = publish(&store, &mut remote, 300);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        assert_eq!(parsed(&remote.files[&path]), memory, "用本地同版本记录补传");
        assert_eq!(remote.files[INDEX_PATH], index, "补传记录不改写索引");
        let puts = remote.puts.clone();
        let report = publish(&store, &mut remote, 400);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts, "补传成功后再次同步无动作");
    }

    #[test]
    fn verify_same_rejects_tampered_or_mismatched_remote_files() {
        for name in ["different-text", "metadata-mismatch", "tombstone-at-same-triple", "invalid-json", "invalid-record"] {
            let (_scratch, store) = device_store(&format!("verify-bad-{name}"), "aaaa0001");
            let memory = store.create(Kind::Fact, "同版本", &[], None, 100).unwrap();
            let entry = Entry::from_memory(&memory);
            let path = record_path(&memory.id, &entry);
            let mut remote = FakeRemote::default();
            publish(&store, &mut remote, 150);
            let tampered: Vec<u8> = match name {
                "different-text" => serde_json::to_vec_pretty(&Memory { text: "被篡改的正文".to_owned(), ..memory.clone() }).unwrap(),
                "metadata-mismatch" => serde_json::to_vec_pretty(&valid_memory(&memory.id, "同版本", 2, 100, "aaaa0001")).unwrap(),
                "tombstone-at-same-triple" => serde_json::to_vec_pretty(&tombstone(&memory.id, 1, 100, "aaaa0001")).unwrap(),
                "invalid-json" => b"{broken".to_vec(),
                _ => serde_json::to_vec_pretty(&Memory { kind: Kind::Fact, ..tombstone(&memory.id, 1, 100, "aaaa0001") }).unwrap(),
            };
            remote.files.insert(path.clone(), tampered.clone());
            let index = remote.files[INDEX_PATH].clone();
            let puts = remote.puts.clone();
            assert!(sync(&store, &mut remote, 200).is_err(), "{name} 应报错");
            assert_eq!(remote.files[&path], tampered, "{name}: 不得覆盖远端文件");
            assert_eq!(remote.files[INDEX_PATH], index, "{name}: 不得改写索引");
            assert_eq!(remote.puts, puts, "{name}: 不得写入");
            assert_eq!(store.get(&memory.id).unwrap(), Some(memory.clone()), "{name}: 本地不变");
        }
    }

    #[test]
    fn verify_same_rejects_local_record_mismatch_or_corruption() {
        // 直接调用 verify_same，确保真正进入 local_matches 拒绝分支（同步流程中 plan 会先分叉，不会走到这里）。
        let (_scratch, store) = device_store("verify-local-mismatch", "aaaa0001");
        let memory = store.create(Kind::Fact, "同版本", &[], None, 100).unwrap();
        let entry = Entry::from_memory(&memory);
        let path = record_path(&memory.id, &entry);
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let index = remote.files[INDEX_PATH].clone();
        let remote_record = remote.files[&path].clone();
        let puts = remote.puts.clone();
        // 本地记录与索引版本元数据不一致
        let mismatched = valid_memory(&memory.id, "同版本", 1, 101, "aaaa0001");
        store.put_remote(mismatched.clone()).unwrap();
        let mut report = Report::default();
        let error = verify_same(&store, &mut remote, &memory.id, &entry, &mut report).unwrap_err();
        assert!(error.contains(&memory.id), "{error}");
        assert!(error.contains("本机记忆") && error.contains("版本不一致"), "{error}");
        assert_eq!(report, Report::default(), "拒绝前不得计数");
        assert_eq!(store.get(&memory.id).unwrap(), Some(mismatched.clone()), "本地记录不得被改写");
        assert_eq!(remote.files[&path], remote_record, "远端记录不得被覆盖");
        assert_eq!(remote.files[INDEX_PATH], index);
        assert_eq!(remote.puts, puts, "不应有任何写入");
        // 本地同修订同设备但是墓碑：不是有效记录，同样不是同版本
        let local_tomb = tombstone(&memory.id, 1, 100, "aaaa0001");
        store.put_remote(local_tomb.clone()).unwrap();
        let error = verify_same(&store, &mut remote, &memory.id, &entry, &mut report).unwrap_err();
        assert!(error.contains("不一致"), "{error}");
        assert_eq!(store.get(&memory.id).unwrap(), Some(local_tomb));
        assert_eq!(remote.puts, puts);
        // 本地记录缺失
        store.drop_record(&memory.id).unwrap();
        let error = verify_same(&store, &mut remote, &memory.id, &entry, &mut report).unwrap_err();
        assert!(error.contains("缺少") && error.contains(&memory.id), "{error}");
        assert_eq!(remote.puts, puts);
        // 本地记录文件损坏：store.get 失败，verify_same 直接返回 Err
        let (scratch2, store2) = device_store("verify-local-corrupt", "aaaa0001");
        let memory2 = store2.create(Kind::Fact, "同版本", &[], None, 100).unwrap();
        let entry2 = Entry::from_memory(&memory2);
        let mut remote2 = FakeRemote::default();
        publish(&store2, &mut remote2, 150);
        let index2 = remote2.files[INDEX_PATH].clone();
        let puts2 = remote2.puts.clone();
        std::fs::write(scratch2.0.join("memory").join(format!("{}.json", memory2.id)), b"{broken").unwrap();
        let mut report2 = Report::default();
        let error = verify_same(&store2, &mut remote2, &memory2.id, &entry2, &mut report2).unwrap_err();
        assert!(error.contains("已损坏"), "{error}");
        assert_eq!(report2, Report::default());
        assert_eq!(remote2.files[INDEX_PATH], index2);
        assert_eq!(remote2.puts, puts2);
    }

    #[test]
    fn sync_same_device_same_revision_only_updated_at_differs_forks_local_and_follows_remote() {
        // §7.2：版本标识是 (revision, updated_at, device) 三元组；同设备同 revision 仅 updated_at 不同
        // 仍属“同修订不同版本”，必须 ForkThenPull（本地另存副本，原 id 跟随远端），不得失败关闭。
        let (_scratch, store) = device_store("same-device-fork", "aaaa0001");
        let memory = store.create(Kind::Fact, "原始", &["甲".to_owned()], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let remote_entry = Entry::from_memory(&memory);
        let remote_path = record_path(&memory.id, &remote_entry);
        let remote_record = remote.files[&remote_path].clone();
        // 模拟复制含 device.json 的 Vault 后，本地记录被改写为同 revision/device、仅 updated_at 不同
        let local_changed = valid_memory(&memory.id, "本机改写", 1, 200, "aaaa0001");
        store.put_remote(local_changed.clone()).unwrap();
        let report = publish(&store, &mut remote, 300);
        assert_eq!(report.conflicts.len(), 1, "必须按 §7.2 分叉而不是报错");
        let copy_id = report.conflicts[0].clone();
        assert!(copy_id != memory.id);
        assert_eq!(report, Report { pushed: 1, pulled: 1, conflicts: vec![copy_id.clone()] });
        let copy = store.get(&copy_id).unwrap().expect("副本应保留在本地与远端");
        assert_eq!(
            (copy.kind, copy.text.as_str(), copy.revision, copy.created_at, copy.updated_at, copy.device.as_str(), copy.deleted),
            (Kind::Fact, "本机改写", 1, 300, 300, "aaaa0001", false)
        );
        assert_eq!(copy.tags, vec!["标签".to_owned(), "冲突副本".to_owned()], "副本保留本机内容并带冲突标记");
        // 原 id 跟随远端版本（不覆盖同路径远端记录）
        assert_eq!(store.get(&memory.id).unwrap(), Some(memory.clone()));
        assert_eq!(remote.files[&remote_path], remote_record, "远端原 id 记录保持远端版本");
        let copy_entry = Entry::from_memory(&copy);
        assert_eq!(parsed(&remote.files[&record_path(&copy_id, &copy_entry)]), copy, "副本文件已上传");
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&remote_entry), "索引原 id 指向远端版本");
        assert_eq!(index.memories.get(&copy_id), Some(&copy_entry), "索引包含副本");
        assert_eq!(remote.files[INDEX_PATH], index_bytes(&index));
        assert_eq!(store.all().unwrap().len(), 2);
        // 再次同步收敛且无动作
        let puts = remote.puts.clone();
        assert_eq!(publish(&store, &mut remote, 400), Report::default());
        assert_eq!(remote.puts, puts);
    }

    #[test]
    fn sync_rejects_local_corruption_before_ensure_tombstone_can_overwrite_it() {
        // §7.4 步骤 2 本地预快照必须先于步骤 3 EnsureTombstone：本地损坏记录不得被远端墓碑覆盖后静默成功。
        let id = "m-000000000001";
        let tomb_entry = entry(2, 500, "bbbb0002", true);
        let canonical = tombstone(id, 2, 500, "bbbb0002");
        let tomb_path = record_path(id, &tomb_entry);
        let canonical_bytes = serde_json::to_vec_pretty(&canonical).unwrap();
        for remote_file_present in [false, true] {
            let label = if remote_file_present { "present" } else { "missing" };
            let (scratch, store) = device_store(&format!("preflight-{label}"), "aaaa0001");
            std::fs::create_dir_all(scratch.0.join("memory")).unwrap();
            let local_path = scratch.0.join("memory").join(format!("{id}.json"));
            let corrupt = b"{broken".to_vec();
            std::fs::write(&local_path, &corrupt).unwrap();
            let mut remote = FakeRemote::default();
            let mut index = Index::empty();
            index.memories.insert(id.to_owned(), tomb_entry.clone());
            let index_raw = index_bytes(&index);
            remote.files.insert(INDEX_PATH.to_owned(), index_raw.clone());
            if remote_file_present {
                remote.files.insert(tomb_path.clone(), canonical_bytes.clone());
            }
            let error = sync(&store, &mut remote, 900).unwrap_err();
            assert!(error.contains("已损坏"), "{label}: 应在步骤 2 本地预快照失败：{error}");
            assert_eq!(std::fs::read(&local_path).unwrap(), corrupt, "{label}: 本地损坏字节必须原样保留");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{label}: 索引不得改写");
            assert!(remote.puts.is_empty(), "{label}: 不得有任何远端 PUT（EnsureTombstone 不得执行）");
            assert_eq!(remote_has_record(&remote, id, &tomb_entry), remote_file_present, "{label}: 远端墓碑文件状态不变");
            if remote_file_present {
                assert_eq!(remote.files[&tomb_path], canonical_bytes, "{label}: 已有墓碑文件不被改写");
            }
        }
    }

    #[test]
    fn pending_clear_with_u64_max_remote_revision_returns_err_without_panic() {
        let id = "m-000000000001";
        let (_scratch, a) = device_store("clear-overflow", "aaaa0001");
        assert_eq!(a.clear_all(500).unwrap(), 0);
        let extreme = Memory { revision: u64::MAX, ..valid_memory(id, "远端极值", u64::MAX, 9000, "cccc0003") };
        extreme.validate().unwrap();
        let mut remote = FakeRemote::default();
        seed_remote(&mut remote, &extreme);
        let extreme_entry = Entry::from_memory(&extreme);
        let extreme_path = record_path(id, &extreme_entry);
        let index_raw = remote.files[INDEX_PATH].clone();
        let record_raw = remote.files[&extreme_path].clone();
        let puts = remote.puts.clone();
        let error = sync(&a, &mut remote, 600).unwrap_err();
        assert!(error.contains("溢出"), "应返回可读的修订号溢出错误：{error}");
        assert!(a.clear_pending().unwrap(), "失败的同步不得清除挂起清空标记");
        assert!(a.all().unwrap().is_empty(), "本地不应留下部分墓碑");
        assert_eq!(remote.files[INDEX_PATH], index_raw);
        assert_eq!(remote.files[&extreme_path], record_raw);
        assert_eq!(remote.puts, puts);
    }

    #[test]
    fn pull_rejects_missing_corrupt_invalid_deleted_or_mismatched_remote_record() {
        let id = "m-000000000001";
        let base = entry(2, 300, "bbbb0002", false);
        let record_for = |memory: &Memory| serde_json::to_vec_pretty(memory).unwrap();
        let cases: Vec<(&str, Entry, Option<Vec<u8>>)> = vec![
            ("missing", base.clone(), None),
            ("invalid-json", base.clone(), Some(b"{broken".to_vec())),
            ("validate-fails", base.clone(), Some(record_for(&valid_memory(id, "", 2, 300, "bbbb0002")))),
            ("deleted", base.clone(), Some(record_for(&tombstone(id, 2, 300, "bbbb0002")))),
            ("revision-mismatch", base.clone(), Some(record_for(&valid_memory(id, "远端正文", 3, 300, "bbbb0002")))),
            ("device-mismatch", base.clone(), Some(record_for(&valid_memory(id, "远端正文", 2, 300, "cccc0003")))),
            ("updated-mismatch", base.clone(), Some(record_for(&valid_memory(id, "远端正文", 2, 301, "bbbb0002")))),
            ("id-mismatch", base.clone(), Some(record_for(&valid_memory("m-0000000000ff", "远端正文", 2, 300, "bbbb0002")))),
        ];
        for (name, entry, record) in cases {
            let (_scratch, store) = device_store(&format!("pull-bad-{name}"), "aaaa0001");
            let path = record_path(id, &entry);
            let mut remote = FakeRemote::default();
            let mut index = Index::empty();
            index.memories.insert(id.to_owned(), entry);
            let index_raw = index_bytes(&index);
            remote.files.insert(INDEX_PATH.to_owned(), index_raw.clone());
            if let Some(bytes) = &record {
                remote.files.insert(path.clone(), bytes.clone());
            }
            let error = sync(&store, &mut remote, 900).unwrap_err();
            assert!(!error.is_empty(), "{name}");
            assert!(store.all().unwrap().is_empty(), "{name}: 本地不得写入任何记忆");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{name}: 索引不得改写");
            assert!(remote.puts.is_empty(), "{name}: 不得上传任何文件");
            match &record {
                Some(bytes) => assert_eq!(remote.files[&path], *bytes, "{name}: 远端记录不得被覆盖"),
                None => assert!(!remote.files.contains_key(&path), "{name}: 缺失记录不得被补建"),
            }
        }
    }

    #[test]
    fn ensure_tombstone_put_failure_leaves_all_four_local_states_untouched_and_retries() {
        let id = "m-000000000001";
        let tomb_entry = entry(2, 500, "bbbb0002", true);
        let canonical = tombstone(id, 2, 500, "bbbb0002");
        let path = record_path(id, &tomb_entry);
        for state in ["none", "valid", "old_tombstone", "same_tombstone"] {
            let (_scratch, store) = device_store(&format!("ensure-fail-{state}"), "aaaa0001");
            let local_before: Option<Memory> = match state {
                "none" => None,
                "valid" => {
                    let valid = valid_memory(id, "本机有效", 1, 100, "aaaa0001");
                    store.put_remote(valid.clone()).unwrap();
                    Some(valid)
                }
                "old_tombstone" => Some(store.put_local_tombstone(id, 1, 100, "cccc0003").unwrap()),
                "same_tombstone" => Some(store.put_local_tombstone(id, 2, 500, "bbbb0002").unwrap()),
                _ => unreachable!(),
            };
            assert_eq!(store.get(id).unwrap(), local_before, "{state}: 前置状态");
            let mut remote = FakeRemote::default();
            let mut index = Index::empty();
            index.memories.insert(id.to_owned(), tomb_entry.clone());
            let index_raw = index_bytes(&index);
            remote.files.insert(INDEX_PATH.to_owned(), index_raw.clone());
            remote.puts_fail.insert(path.clone(), 1);
            let error = sync(&store, &mut remote, 900).unwrap_err();
            assert!(!error.is_empty(), "{state}: 应返回 PUT 失败");
            assert_eq!(store.get(id).unwrap(), local_before, "{state}: PUT 失败时本地任何状态都不得改写");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{state}: 失败时索引不写");
            assert!(!remote_has_record(&remote, id, &tomb_entry), "{state}: 远端记录仍未建立");
            assert!(remote.puts.is_empty(), "{state}: PUT 失败不应计入成功写入");
            // 重试成功：补传同一规范化墓碑，本地对齐，索引不重写。
            let report = publish(&store, &mut remote, 1_000);
            assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "{state}: 下次同步仍能补传");
            assert_eq!(remote.files[&path], serde_json::to_vec_pretty(&canonical).unwrap(), "{state}: 规范化墓碑字节");
            assert_eq!(store.get(id).unwrap(), Some(canonical.clone()), "{state}: 本地对齐到同一墓碑");
            assert_eq!(remote.files[INDEX_PATH], index_raw, "{state}: 仅补传记录无需改写索引");
            assert_eq!(remote.puts, vec![path.clone()], "{state}: 只写入墓碑记录");
            let puts = remote.puts.clone();
            let report = publish(&store, &mut remote, 1_100);
            assert_eq!(report, Report::default(), "{state}: 第二次同步应无动作");
            assert_eq!(remote.puts, puts, "{state}: 第二次同步不应写入");
        }
    }

    #[test]
    fn tombstone_loop_from_put_local_tombstone_and_ensure_alignment_survives_file_and_index_loss() {
        let id = "m-000000000001";
        for source in ["put_local_tombstone", "aligned"] {
            let (_b_scratch, b) = device_store(&format!("loop-b-{source}"), "bbbb0002");
            let mut remote = FakeRemote::default();
            if source == "put_local_tombstone" {
                // 来源一：B 的墓碑由 put_local_tombstone 生成并上传。
                b.put_local_tombstone(id, 2, 300, "bbbb0002").unwrap();
                let report = publish(&b, &mut remote, 350);
                assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "{source}");
            } else {
                // 来源二：远端索引先有另一设备的墓碑（文件缺失），B 持旧有效记录同步 → EnsureTombstone 对齐并生成 B 的本地墓碑。
                let remote_tomb = tombstone(id, 2, 300, "cccc0003");
                let remote_entry = Entry::from_memory(&remote_tomb);
                b.put_remote(valid_memory(id, "本机旧有效", 1, 100, "bbbb0002")).unwrap();
                let mut index = Index::empty();
                index.memories.insert(id.to_owned(), remote_entry);
                remote.files.insert(INDEX_PATH.to_owned(), index_bytes(&index));
                let report = publish(&b, &mut remote, 350);
                assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "{source}");
                assert_eq!(b.get(id).unwrap(), Some(remote_tomb.clone()), "{source}: B 对齐到远端墓碑");
            }
            let tomb_memory = b.get(id).unwrap().unwrap();
            let tomb_entry = Entry::from_memory(&tomb_memory);
            let tomb_path = record_path(id, &tomb_entry);
            assert_eq!(parsed(&remote.files[&tomb_path]), tomb_memory, "{source}: B 的墓碑已上传");
            // 远端墓碑文件被删除，另一台设备用远端索引墓碑的 EnsureTombstone 重建。
            remote.files.remove(&tomb_path);
            let (_c_scratch, c) = device_store(&format!("loop-c-{source}"), "dddd0004");
            let report = publish(&c, &mut remote, 400);
            assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "{source}: 重建墓碑文件");
            assert_eq!(parsed(&remote.files[&tomb_path]), tomb_memory, "{source}: 重建字节与 B 的墓碑一致");
            assert_eq!(c.get(id).unwrap(), Some(tomb_memory.clone()), "{source}: 重建设备对齐同一墓碑");
            // 远端索引丢失后 B 再同步：GET 到重建文件整条相等 → 跳过上传，只补写索引。
            remote.files.remove(INDEX_PATH);
            let puts_before = remote.puts.len();
            let report = publish(&b, &mut remote, 500);
            assert_eq!(report, Report::default(), "{source}: 同路径整条相等跳过上传");
            assert_eq!(remote.puts[puts_before..], vec![INDEX_PATH.to_owned()], "{source}: 只补写索引");
            let index = remote_get_index(&remote).unwrap();
            assert_eq!(index.memories.get(id), Some(&tomb_entry), "{source}: 索引恢复该墓碑");
            assert_eq!(parsed(&remote.files[&tomb_path]), tomb_memory, "{source}: 墓碑文件保持原字节");
            assert_eq!(b.get(id).unwrap(), Some(tomb_memory.clone()), "{source}: 本地墓碑不变");
            assert_eq!(remote.files.keys().filter(|key| key.starts_with(RECORD_PREFIX)).count(), 1, "{source}: 只应有一份记录文件");
            // 收敛后再同步无动作。
            let puts = remote.puts.clone();
            assert_eq!(publish(&b, &mut remote, 600), Report::default(), "{source}: 收敛");
            assert_eq!(remote.puts, puts, "{source}: 收敛后不再写入");
        }
    }

    #[test]
    fn fork_pull_failure_retry_keeps_single_copy_and_converges() {
        let (_scratch, store) = device_store("fork-pull-retry", "aaaa0001");
        let memory = store.create(Kind::Preference, "本机原文", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        store.update(&memory.id, None, "本机新版", None, 200).unwrap();
        let remote_version = valid_memory(&memory.id, "远端新版", 2, 300, "cccc0003");
        seed_remote(&mut remote, &remote_version);
        let index_before = remote.files[INDEX_PATH].clone();
        let remote_entry = Entry::from_memory(&remote_version);
        let remote_path = record_path(&memory.id, &remote_entry);
        let remote_record = remote.files[&remote_path].clone();
        remote.gets_fail.insert(remote_path.clone(), 1); // 副本 Push 成功后的 Pull GET 失败
        assert!(sync(&store, &mut remote, 250).is_err());
        let all = store.all().unwrap();
        assert_eq!(all.len(), 1, "原 id 已丢弃、只剩副本");
        let copy = all[0].clone();
        assert!(copy.id != memory.id && !copy.deleted);
        assert_eq!((copy.text.as_str(), copy.revision, copy.device.as_str()), ("本机新版", 1, "aaaa0001"));
        assert_eq!(copy.tags, vec!["冲突副本".to_owned()]);
        assert_eq!((copy.created_at, copy.updated_at), (250, 250));
        let copy_entry = Entry::from_memory(&copy);
        let copy_path = record_path(&copy.id, &copy_entry);
        assert_eq!(parsed(&remote.files[&copy_path]), copy, "Pull 失败前副本文件已上传");
        assert_eq!(remote.files[INDEX_PATH], index_before, "失败的同步不写索引");
        assert_eq!(remote.files[&remote_path], remote_record, "远端原 id 记录未被改写");
        // 重试：不再分叉，只把副本 Push（远端已有相同文件则跳过）并把原 id Pull 回来。
        let report = publish(&store, &mut remote, 300);
        assert_eq!(report, Report { pushed: 0, pulled: 1, conflicts: Vec::new() });
        assert_eq!(store.get(&memory.id).unwrap(), Some(remote_version.clone()));
        assert_eq!(store.get(&copy.id).unwrap(), Some(copy.clone()));
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&remote_entry));
        assert_eq!(index.memories.get(&copy.id), Some(&copy_entry));
        assert_eq!(store.all().unwrap().len(), 2, "只应有一个副本");
        let record_paths: Vec<&String> = remote.files.keys().filter(|key| key.starts_with(RECORD_PREFIX)).collect();
        assert!(record_paths.contains(&&copy_path));
        let puts = remote.puts.clone();
        assert_eq!(publish(&store, &mut remote, 400), Report::default(), "收敛后无动作");
        assert_eq!(remote.puts, puts, "收敛后不再上传");
        assert_eq!(store.all().unwrap().len(), 2, "重试后仍只有一份副本");
    }

    #[test]
    fn push_new_local_record_put_failure_retries_without_duplicate() {
        let (_scratch, store) = device_store("push-retry", "aaaa0001");
        let memory = store.create(Kind::Note, "新条目", &["标签".to_owned()], None, 100).unwrap();
        let entry = Entry::from_memory(&memory);
        let path = record_path(&memory.id, &entry);
        let mut remote = FakeRemote::default();
        remote.puts_fail.insert(path.clone(), 1);
        let error = sync(&store, &mut remote, 150).unwrap_err();
        assert!(error.contains("上传"), "应返回上传失败：{error}");
        assert!(!remote.files.contains_key(INDEX_PATH), "记录 PUT 失败时不得写索引");
        assert!(!remote.files.contains_key(&path));
        assert!(remote.puts.is_empty());
        assert_eq!(store.get(&memory.id).unwrap(), Some(memory.clone()), "失败后本地记录不变");
        let report = publish(&store, &mut remote, 200);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote.files[&path], serde_json::to_vec_pretty(&memory).unwrap());
        assert_eq!(parsed(&remote.files[&path]), memory, "重试不改写本地内容/修订号");
        assert_eq!(store.get(&memory.id).unwrap(), Some(memory.clone()));
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&entry));
        assert_eq!(remote.puts, vec![path.clone(), INDEX_PATH.to_owned()]);
        let record_paths: Vec<&String> = remote.files.keys().filter(|key| key.starts_with(RECORD_PREFIX)).collect();
        assert_eq!(record_paths, vec![&path], "不应产生重复记录文件");
        let puts = remote.puts.clone();
        assert_eq!(publish(&store, &mut remote, 300), Report::default());
        assert_eq!(remote.puts, puts);
    }

    #[test]
    fn push_skips_identical_existing_record_and_rejects_conflicting_or_invalid_file() {
        // 相同内容已存在：不重复 PUT，只补索引
        let (_s1, store1) = device_store("push-pre-1", "aaaa0001");
        let m1 = store1.create(Kind::Fact, "已存在", &[], None, 100).unwrap();
        let e1 = Entry::from_memory(&m1);
        let path1 = record_path(&m1.id, &e1);
        let mut remote1 = FakeRemote::default();
        remote1.files.insert(path1.clone(), serde_json::to_vec_pretty(&m1).unwrap());
        let report = publish(&store1, &mut remote1, 200);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote1.puts, vec![INDEX_PATH.to_owned()], "记录未重复上传，只写索引");
        assert_eq!(remote_get_index(&remote1).unwrap().memories[&m1.id], e1);
        assert_eq!(parsed(&remote1.files[&path1]), m1);
        // 同一路径已有不同内容：拒绝、不覆盖、不写索引
        let (_s2, store2) = device_store("push-pre-2", "aaaa0001");
        let m2 = store2.create(Kind::Fact, "本机内容", &[], None, 100).unwrap();
        let e2 = Entry::from_memory(&m2);
        let path2 = record_path(&m2.id, &e2);
        let bytes2 = serde_json::to_vec_pretty(&valid_memory(&m2.id, "远端别的正文", 1, 100, "aaaa0001")).unwrap();
        let mut remote2 = FakeRemote::default();
        remote2.files.insert(path2.clone(), bytes2.clone());
        assert!(sync(&store2, &mut remote2, 200).is_err());
        assert_eq!(remote2.files[&path2], bytes2);
        assert!(!remote2.files.contains_key(INDEX_PATH));
        assert!(remote2.puts.is_empty());
        // 同一路径是不可解析文件：拒绝、不覆盖、不写索引
        let (_s3, store3) = device_store("push-pre-3", "aaaa0001");
        let m3 = store3.create(Kind::Fact, "本机内容", &[], None, 100).unwrap();
        let e3 = Entry::from_memory(&m3);
        let path3 = record_path(&m3.id, &e3);
        let mut remote3 = FakeRemote::default();
        remote3.files.insert(path3.clone(), b"{broken".to_vec());
        assert!(sync(&store3, &mut remote3, 200).is_err());
        assert_eq!(remote3.files[&path3], b"{broken".to_vec());
        assert!(!remote3.files.contains_key(INDEX_PATH));
        assert!(remote3.puts.is_empty());
    }

    #[test]
    fn sync_rebuilds_missing_remote_index_from_local() {
        let (_scratch, store) = device_store("rebuild", "aaaa0001");
        let a = store.create(Kind::Note, "一", &[], None, 100).unwrap();
        let b = store.create(Kind::Note, "二", &[], None, 110).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        remote.files.remove(INDEX_PATH);
        let puts = remote.puts.len();
        let report = publish(&store, &mut remote, 200);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote.puts[puts..], vec![INDEX_PATH.to_owned()], "记录已在远端则只补写索引");
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.len(), 2);
        assert!(index.memories.contains_key(&a.id) && index.memories.contains_key(&b.id));
    }

    #[test]
    fn lost_index_registration_recovers_when_writer_syncs_again() {
        let (_a, a) = device_store("lost-a", "aaaa0001");
        let (_b, b) = device_store("lost-b", "bbbb0002");
        let m1 = a.create(Kind::Note, "共同记忆", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&a, &mut remote, 150);
        publish(&b, &mut remote, 160);
        assert_eq!(b.get(&m1.id).unwrap(), Some(m1.clone()));
        let ma = a.create(Kind::Fact, "A 新增", &[], None, 200).unwrap();
        let mb = b.create(Kind::Fact, "B 新增", &[], None, 210).unwrap();
        publish(&a, &mut remote, 250);
        // 模拟 B 用旧索引写回，覆盖掉 ma 的登记（最后写入者胜）；两个记录文件都已存在
        let mut stale = remote_get_index(&remote).unwrap();
        stale.memories.remove(&ma.id);
        stale.memories.insert(mb.id.clone(), Entry::from_memory(&mb));
        remote.files.insert(INDEX_PATH.to_owned(), index_bytes(&stale));
        remote.files.insert(record_path(&mb.id, &Entry::from_memory(&mb)), serde_json::to_vec_pretty(&mb).unwrap());
        let puts_before = remote.puts.len();
        let report = publish(&a, &mut remote, 300);
        assert_eq!(report.pushed, 0, "ma 的文件已存在且整条相等，不重复上传");
        assert_eq!(report.pulled, 1, "同时拉回 mb");
        assert_eq!(remote.puts.len(), puts_before + 1, "只补写一次索引");
        assert_eq!(remote.puts[puts_before], INDEX_PATH);
        let index = remote_get_index(&remote).unwrap();
        assert!(index.memories.contains_key(&ma.id));
        assert!(index.memories.contains_key(&mb.id), "合并保留别方新增");
        assert!(index.memories.contains_key(&m1.id));
        let report = publish(&b, &mut remote, 400);
        assert_eq!(report, Report { pushed: 0, pulled: 1, conflicts: Vec::new() });
        assert_eq!(b.get(&ma.id).unwrap(), Some(ma));
        let report = publish(&a, &mut remote, 500);
        assert_eq!(report, Report::default(), "两处索引登记恢复后收敛，再同步零动作");
        assert_eq!(a.get(&mb.id).unwrap(), Some(mb));
    }

    #[test]
    fn final_merge_keeps_entry_that_appeared_in_latest_index_during_sync() {
        let (_scratch, store) = device_store("latest", "aaaa0001");
        let m1 = store.create(Kind::Note, "先有", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        let m2 = store.create(Kind::Note, "本轮新增", &[], None, 200).unwrap();
        let z_id = "m-0000000000aa";
        let z = Memory { created_at: 250, ..valid_memory(z_id, "别的设备新增", 1, 250, "cccc0003") };
        let z_entry = Entry::from_memory(&z);
        let z_bytes = serde_json::to_vec_pretty(&z).unwrap();
        // 首次同步会 GET 索引两次（步骤 2 与步骤 10）；第二次同步中第 3 次是步骤 2 的快照，第 4 次是步骤 10 的 latest；在 latest 读取时插入 Z
        remote.inject_on_index_get = Some((4, z_id.to_owned(), z_entry.clone(), z_bytes.clone()));
        let report = publish(&store, &mut remote, 300);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        assert_eq!(remote.index_gets, 4, "首次同步步骤 2 与步骤 10 各一次，第二次同步步骤 2 与步骤 10 各一次");
        let index = remote_get_index(&remote).unwrap();
        assert!(index.memories.contains_key(&m1.id));
        assert!(index.memories.contains_key(&m2.id));
        assert_eq!(index.memories.get(z_id), Some(&z_entry), "latest 中出现的新条目被三方合并保留");
        assert_eq!(remote.files[&record_path(z_id, &z_entry)], z_bytes);
        assert_eq!(remote.puts.last().unwrap(), INDEX_PATH);
    }

    #[test]
    fn two_devices_concurrent_edits_both_keep_versions_and_converge() {
        let (_a, a) = device_store("conc-a", "aaaa0001");
        let (_b, b) = device_store("conc-b", "bbbb0002");
        let memory = a.create(Kind::Fact, "原始", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&a, &mut remote, 150);
        publish(&b, &mut remote, 160);
        a.update(&memory.id, None, "A 的修改", None, 200).unwrap();
        b.update(&memory.id, None, "B 的修改", None, 300).unwrap();
        // B 先同步：本地 rev2 200? 不，B 的 rev2 = (2, 300, bbbb0002) 覆盖远端 rev1
        let report = publish(&b, &mut remote, 350);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        // A 同步：同 revision 不同版本 → 先另存副本上传，原 id 跟随 B
        let report = publish(&a, &mut remote, 400);
        assert_eq!(report.pushed, 1);
        assert_eq!(report.pulled, 1);
        assert_eq!(report.conflicts.len(), 1);
        let copy_id = report.conflicts[0].clone();
        let copy = a.get(&copy_id).unwrap().unwrap();
        assert_eq!((copy.text.as_str(), copy.tags.clone(), copy.revision, copy.device.as_str()), ("A 的修改", vec!["冲突副本".to_owned()], 1, "aaaa0001"));
        let original = a.get(&memory.id).unwrap().unwrap();
        assert_eq!((original.text.as_str(), original.revision, original.device.as_str()), ("B 的修改", 2, "bbbb0002"));
        // B 同步：拉回 A 的副本
        let report = publish(&b, &mut remote, 500);
        assert_eq!(report, Report { pushed: 0, pulled: 1, conflicts: Vec::new() });
        let b_copy = b.get(&copy_id).unwrap().unwrap();
        assert_eq!(b_copy, copy);
        // A 再同步：全部一致，零动作
        let puts = remote.puts.clone();
        let index = remote.files[INDEX_PATH].clone();
        let report = publish(&a, &mut remote, 600);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts);
        assert_eq!(remote.files[INDEX_PATH], index);
        // 两台设备最终持有同样的三条? 两条：原 id（B 的版本）与副本（A 的版本）
        let texts = |store: &memory::Store| {
            let mut rows: Vec<(String, String)> = store.list().unwrap().into_iter().map(|m| (m.id, m.text)).collect();
            rows.sort();
            rows
        };
        assert_eq!(texts(&a), texts(&b));
        assert_eq!(texts(&a).len(), 2);
        let mut expected = vec![(copy_id.clone(), "A 的修改".to_owned()), (memory.id.clone(), "B 的修改".to_owned())];
        expected.sort();
        assert_eq!(texts(&a), expected, "两个版本都保留，行按 id 排序后与期望集合一致（id 随机，不假设副本 id 的大小顺序）");
    }

    #[test]
    fn edit_and_delete_converge_with_tombstone_winning() {
        let (_a, a) = device_store("editdel-a", "aaaa0001");
        let (_b, b) = device_store("editdel-b", "bbbb0002");
        let memory = a.create(Kind::Fact, "原始", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&a, &mut remote, 150);
        publish(&b, &mut remote, 160);
        a.update(&memory.id, None, "A 的修改", None, 200).unwrap(); // A 改成 rev2 (200, aaaa0001)
        let deleted = b.delete(&memory.id, 300).unwrap();            // B 删成 rev2 (300, bbbb0002) 墓碑
        let report = publish(&b, &mut remote, 350);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let entry = Entry::from_memory(&deleted);
        assert!(entry.deleted);
        assert_eq!(remote_get_index(&remote).unwrap().memories[&memory.id], entry, "同 revision 下墓碑在收尾合并中胜出");
        let report = publish(&a, &mut remote, 400);
        assert_eq!(report, Report { pushed: 0, pulled: 0, conflicts: Vec::new() }, "A 的有效高时间版本不得重新发布");
        assert_eq!(a.get(&memory.id).unwrap(), Some(deleted.clone()));
        assert!(a.list().unwrap().is_empty());
        assert_eq!(remote_get_index(&remote).unwrap().memories[&memory.id], entry);
        assert_eq!(b.get(&memory.id).unwrap(), Some(deleted));
    }

    #[test]
    fn two_devices_deleting_same_memory_converge_on_index_tombstone() {
        let id = "m-000000000001";
        // 子用例 a：L（rev3, updated 5000）先同步；R（rev4, updated 2000）后同步 → 对齐到 L，R 的 rev4 不被发布
        {
            let (_l, l) = device_store("skew-l", "aaaa0001");
            let (_r, r) = device_store("skew-r", "bbbb0002");
            l.put_local_tombstone(id, 3, 5000, "aaaa0001").unwrap();
            r.put_local_tombstone(id, 4, 2000, "bbbb0002").unwrap();
            let mut remote = FakeRemote::default();
            let report = publish(&l, &mut remote, 6000);
            assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
            let index_before = remote.files[INDEX_PATH].clone();
            let puts_before = remote.puts.len();
            let report = publish(&r, &mut remote, 7000);
            assert_eq!(report, Report::default(), "R 对齐成功且无写入，不得报 Invalid");
            assert_eq!(r.get(id).unwrap(), Some(tombstone(id, 3, 5000, "aaaa0001")));
            assert_eq!(remote.files[INDEX_PATH], index_before);
            assert_eq!(remote.puts.len(), puts_before);
            assert!(!remote_has_record(&remote, id, &entry(4, 2000, "bbbb0002", true)), "R 的较新 revision 墓碑不发布");
            assert_eq!(remote_get_index(&remote).unwrap().memories[id], entry(3, 5000, "aaaa0001", true));
            assert_eq!(publish(&r, &mut remote, 8000), Report::default());
        }
        // 子用例 b：R（rev4, updated 2000）先同步；L（rev3, updated 5000）后同步 → 同样对齐到 R
        {
            let (_l, l) = device_store("skew-l2", "aaaa0001");
            let (_r, r) = device_store("skew-r2", "bbbb0002");
            r.put_local_tombstone(id, 4, 2000, "bbbb0002").unwrap();
            l.put_local_tombstone(id, 3, 5000, "aaaa0001").unwrap();
            let mut remote = FakeRemote::default();
            let report = publish(&r, &mut remote, 6000);
            assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
            let index_before = remote.files[INDEX_PATH].clone();
            let puts_before = remote.puts.len();
            let report = publish(&l, &mut remote, 7000);
            assert_eq!(report, Report::default());
            assert_eq!(l.get(id).unwrap(), Some(tombstone(id, 4, 2000, "bbbb0002")));
            assert_eq!(remote.files[INDEX_PATH], index_before);
            assert_eq!(remote.puts.len(), puts_before);
            assert_eq!(remote_get_index(&remote).unwrap().memories[id], entry(4, 2000, "bbbb0002", true));
            assert_eq!(publish(&l, &mut remote, 8000), Report::default());
        }
    }

    #[test]
    fn fork_copy_push_failure_retries_as_plain_push_and_pull_without_second_fork() {
        let (_scratch, store) = device_store("fork-retry", "aaaa0001");
        let memory = store.create(Kind::Preference, "本机原文", &[], None, 100).unwrap();
        let mut remote = FakeRemote::default();
        publish(&store, &mut remote, 150);
        store.update(&memory.id, None, "本机新版", None, 200).unwrap();
        let remote_version = valid_memory(&memory.id, "远端新版", 2, 300, "cccc0003");
        seed_remote(&mut remote, &remote_version);
        let index_before = remote.files[INDEX_PATH].clone();
        remote.fail_memory_puts = 1; // 第一次 PUT 记忆文件（副本）失败
        assert!(sync(&store, &mut remote, 250).is_err());
        let all = store.all().unwrap();
        assert_eq!(all.len(), 1, "原 id 已丢弃、只剩副本");
        let copy = all[0].clone();
        assert!(copy.id != memory.id && !copy.deleted);
        assert_eq!((copy.text.as_str(), copy.revision, copy.device.as_str()), ("本机新版", 1, "aaaa0001"));
        assert_eq!(copy.tags, vec!["冲突副本".to_owned()]);
        assert_eq!((copy.created_at, copy.updated_at), (250, 250));
        assert_eq!(remote.files[INDEX_PATH], index_before, "失败的同步不写索引");
        assert!(!remote_has_record(&remote, &copy.id, &Entry::from_memory(&copy)));
        assert_eq!(parsed(&remote.files[&record_path(&memory.id, &Entry::from_memory(&remote_version))]), remote_version);
        // 重试：不再分叉，只是把副本 Push、把原 id Pull 回来
        let report = publish(&store, &mut remote, 300);
        assert_eq!(report, Report { pushed: 1, pulled: 1, conflicts: Vec::new() });
        assert_eq!(store.get(&memory.id).unwrap(), Some(remote_version.clone()));
        assert_eq!(store.get(&copy.id).unwrap(), Some(copy.clone()));
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories.get(&memory.id), Some(&Entry::from_memory(&remote_version)));
        assert_eq!(index.memories.get(&copy.id), Some(&Entry::from_memory(&copy)));
        assert_eq!(store.all().unwrap().len(), 2, "只应有一个副本");
        let puts = remote.puts.clone();
        let report = publish(&store, &mut remote, 400);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts);
    }

    #[test]
    fn pending_clear_deletes_remote_only_entries_and_finishes() {
        let (_scratch, a) = device_store("clear-remote", "aaaa0001");
        let x = valid_memory("m-000000000001", "远端 X", 2, 9000, "cccc0003");
        let y = valid_memory("m-000000000002", "远端 Y", 1, 100, "dddd0004");
        let mut remote = FakeRemote::default();
        seed_remote(&mut remote, &x);
        seed_remote(&mut remote, &y);
        assert_eq!(a.clear_all(500).unwrap(), 0, "本机没有记忆也能发起清空");
        assert!(a.clear_pending().unwrap(), "本机清空后留下挂起标记");
        let report = publish(&a, &mut remote, 600);
        assert_eq!(report, Report { pushed: 2, pulled: 0, conflicts: Vec::new() });
        assert!(!a.clear_pending().unwrap(), "同步成功后清除标记");
        let tx = a.get(&x.id).unwrap().unwrap();
        assert_eq!(tx, tombstone(&x.id, 3, 9000, "aaaa0001"), "updated_at 取 at 与远端 updated_at 的较大者");
        let ty = a.get(&y.id).unwrap().unwrap();
        assert_eq!(ty, tombstone(&y.id, 2, 600, "aaaa0001"));
        assert!(a.list().unwrap().is_empty());
        let index = remote_get_index(&remote).unwrap();
        assert_eq!(index.memories[&x.id], Entry::from_memory(&tx));
        assert_eq!(index.memories[&y.id], Entry::from_memory(&ty));
        assert!(index.memories.values().all(|entry| entry.deleted));
        assert!(remote_has_record(&remote, &x.id, &Entry::from_memory(&tx)));
        assert!(remote_has_record(&remote, &y.id, &Entry::from_memory(&ty)));
        let puts = remote.puts.clone();
        let report = publish(&a, &mut remote, 700);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts);
    }

    #[test]
    fn pending_clear_failure_keeps_marker_and_retry_deletes_entry_published_in_between() {
        let (_scratch, a) = device_store("clear-retry", "aaaa0001");
        let m = a.create(Kind::Fact, "本机残留", &[], None, 100).unwrap();
        let x = valid_memory("m-000000000002", "远端 X", 1, 300, "cccc0003");
        let mut remote = FakeRemote::default();
        seed_remote(&mut remote, &m);
        seed_remote(&mut remote, &x);
        assert_eq!(a.clear_all(500).unwrap(), 1);
        let m_tomb = a.get(&m.id).unwrap().unwrap();
        assert_eq!((m_tomb.deleted, m_tomb.revision, m_tomb.created_at, m_tomb.updated_at), (true, 2, 500, 500));
        remote.puts_fail.insert(INDEX_PATH.to_owned(), 1); // 先让索引写回失败
        assert!(sync(&a, &mut remote, 600).is_err());
        assert!(a.clear_pending().unwrap(), "失败后挂起标记保留");
        assert_eq!(remote_get_index(&remote).unwrap().memories[&x.id], Entry::from_memory(&x), "远端索引未更新，X 仍有效");
        let x_tomb = a.get(&x.id).unwrap().unwrap();
        assert_eq!(x_tomb, tombstone(&x.id, 2, 600, "aaaa0001"), "首轮已把同步开始时可见的远端有效条目墓碑化");
        assert!(remote_has_record(&remote, &x.id, &Entry::from_memory(&x_tomb)), "失败前已上传的墓碑文件保留");
        // 首轮失败后，另一台设备发布了新条目 Z
        let z = valid_memory("m-000000000003", "B 新发布", 1, 700, "bbbb0002");
        seed_remote(&mut remote, &z);
        let report = publish(&a, &mut remote, 800);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() }, "m/X 的墓碑文件已存在跳过，只上传 Z 的墓碑");
        assert!(!a.clear_pending().unwrap(), "成功后清除标记");
        let z_tomb = a.get(&z.id).unwrap().unwrap();
        assert_eq!(z_tomb, tombstone(&z.id, 2, 800, "aaaa0001"), "重试范围覆盖首次失败期间新发布的条目");
        assert!(a.list().unwrap().is_empty());
        let index = remote_get_index(&remote).unwrap();
        assert!(index.memories.values().all(|entry| entry.deleted));
        assert_eq!(index.memories[&z.id], Entry::from_memory(&z_tomb));
        assert!(remote_has_record(&remote, &z.id, &Entry::from_memory(&z_tomb)));
        let puts = remote.puts.clone();
        let report = publish(&a, &mut remote, 900);
        assert_eq!(report, Report::default());
        assert_eq!(remote.puts, puts, "清空成功后不会被回滚或重做");
    }

    #[test]
    fn end_to_end_two_devices_add_update_delete_and_sync_together() {
        let (_a, a) = device_store("e2e-a", "aaaa0001");
        let (_b, b) = device_store("e2e-b", "bbbb0002");
        let m1 = a.create(Kind::Preference, "偏好一", &["语言".to_owned()], Some(memory::Source { session_id: "s-1".to_owned(), title: "第一会话".to_owned() }), 100).unwrap();
        let m2 = a.create(Kind::Fact, "事实二", &[], None, 110).unwrap();
        let mut remote = FakeRemote::default();
        publish(&a, &mut remote, 150);
        assert_eq!(publish(&b, &mut remote, 160), Report { pushed: 0, pulled: 2, conflicts: Vec::new() });
        assert_eq!(b.list().unwrap().len(), 2);
        b.update(&m1.id, None, "偏好一（修订）", Some(&["语言".to_owned(), "回答".to_owned()]), 300).unwrap();
        b.delete(&m2.id, 310).unwrap();
        let m3 = b.create(Kind::Decision, "决定三", &["项目".to_owned()], None, 320).unwrap();
        let report = publish(&b, &mut remote, 350);
        assert_eq!(report, Report { pushed: 3, pulled: 0, conflicts: Vec::new() });
        let report = publish(&a, &mut remote, 400);
        assert_eq!(report, Report { pushed: 0, pulled: 2, conflicts: Vec::new() });
        let m1a = a.get(&m1.id).unwrap().unwrap();
        assert_eq!((m1a.text.as_str(), m1a.revision, m1a.device.as_str()), ("偏好一（修订）", 2, "bbbb0002"));
        assert_eq!(m1a.tags, vec!["语言".to_owned(), "回答".to_owned()], "更新后的标签完整到达对方");
        let m2a = a.get(&m2.id).unwrap().unwrap();
        assert!(m2a.deleted && m2a.text.is_empty());
        assert_eq!(a.get(&m3.id).unwrap(), Some(m3.clone()));
        let rows = |store: &memory::Store| {
            let mut rows: Vec<(String, memory::Kind, String, Vec<String>, u64, u64)> = store.list().unwrap().into_iter()
                .map(|m| (m.id, m.kind, m.text, m.tags, m.created_at, m.updated_at)).collect();
            rows.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.label().cmp(b.1.label()))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.3.cmp(&b.3))
                    .then_with(|| a.4.cmp(&b.4))
                    .then_with(|| a.5.cmp(&b.5))
            });
            rows
        };
        assert_eq!(rows(&a), rows(&b));
        assert_eq!(rows(&a).len(), 2, "有效条目只剩修订后的偏好与新增决定");
        let puts = remote.puts.clone();
        let index = remote.files[INDEX_PATH].clone();
        assert_eq!(publish(&a, &mut remote, 500), Report::default());
        assert_eq!(publish(&b, &mut remote, 600), Report::default());
        assert_eq!(remote.puts, puts);
        assert_eq!(remote.files[INDEX_PATH], index);
    }

    struct BlockingRemote {
        inner: FakeRemote,
        reached: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl RemoteFiles for BlockingRemote {
        fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
            self.inner.get(path)
        }

        fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
            if path == INDEX_PATH {
                let _ = self.reached.send(());
                let _ = self.release.recv_timeout(std::time::Duration::from_secs(5));
            }
            self.inner.put(path, bytes)
        }

        fn delete(&mut self, path: &str) -> Result<(), String> {
            self.inner.delete(path)
        }
    }

    #[test]
    fn sync_holds_the_memory_lock_across_network_writes() {
        let (_scratch, store) = device_store("lock", "aaaa0001");
        let first = store.create(Kind::Note, "先写入", &[], None, 100).unwrap();
        let (reached_tx, reached_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let mut remote = BlockingRemote { inner: FakeRemote::default(), reached: reached_tx, release: release_rx };
        let worker = store.clone();
        let handle = std::thread::spawn(move || {
            let report = sync(&worker, &mut remote, 200).unwrap();
            (report, remote.inner)
        });
        reached_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("同步应走到写索引");
        let creator = store.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let creating = std::thread::spawn(move || {
            let created = creator.create(Kind::Note, "同步期间写入", &[], None, 300).unwrap();
            let _ = done_tx.send(created);
        });
        assert!(done_rx.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "同步持锁期间 create 必须等待");
        release_tx.send(()).unwrap();
        let (report, inner) = handle.join().unwrap();
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let created = done_rx.recv_timeout(std::time::Duration::from_secs(5)).expect("释放后 create 应完成");
        creating.join().unwrap();
        assert_eq!(store.get(&created.id).unwrap(), Some(created.clone()));
        // 同步结束时释放锁后新增的条目不在刚才的索引里，下一次同步会补传并合并
        let mut remote = inner;
        let report = publish(&store, &mut remote, 400);
        assert_eq!(report, Report { pushed: 1, pulled: 0, conflicts: Vec::new() });
        let index = remote_get_index(&remote).unwrap();
        assert!(index.memories.contains_key(&created.id));
        assert!(index.memories.contains_key(&first.id));
    }
}
