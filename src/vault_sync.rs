//! 会话历史的 WebDAV 镜像：只搬运文件，不合并消息内容。
//!
//! 冲突口径按设计文档来：段文件一旦封段就是只读的，远端与本地各自新增的段
//! 互相补齐即可；真正可能冲突的只有会话头（标题、版本号、更新时间）。这里
//! 的 [`plan`] 只决定「拉、推、删」，具体搬运由 [`crate::webdav`] 的远端层
//! 执行。版本号是单调的保存次数：远端更大说明对方在这条线上更靠后，本地
//! 更大说明自己更靠后；两边一样大却不是同一份，就是真的分叉了，本地副本
//! 另存为冲突会话，不覆盖任何一方。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::vault::{self, Vault};

/// 远端索引文件的版本号；布局变了才动它。
pub const INDEX_SCHEMA: u32 = 1;
/// 索引文件在远端目录里的名字。
pub const REMOTE_INDEX: &str = "index.json";
/// 会话文件相对数据目录的位置（本地与远端共用这一套相对路径）。
fn local_dir(id: &str) -> String {
    format!("sessions/{id}")
}

/// 一份会话在索引里的样子。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub revision: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub chunks: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    tombstone_published: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 同步索引：id → 会话摘要。只增不改的段文件名也记在这里，下载时不必探测目录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub schema: u32,
    #[serde(default)]
    pub sessions: BTreeMap<String, Entry>,
}

impl Default for Index {
    fn default() -> Self {
        Index { schema: INDEX_SCHEMA, sessions: BTreeMap::new() }
    }
}

impl Index {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let index: Index = serde_json::from_slice(bytes)
            .map_err(|_| "远端会话索引损坏或格式不正确。".to_owned())?;
        if index.schema != INDEX_SCHEMA {
            return Err("远端会话索引版本不受支持。".to_owned());
        }
        for id in index.sessions.keys() {
            if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-') {
                return Err("远端会话索引里有不认识的会话标识。".to_owned());
            }
        }
        Ok(index)
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// 一次同步要做的事。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// 远端更新（或本地缺失），要下载。
    pub pull: Vec<String>,
    /// 本地更新（或远端缺失），要上传。
    pub push: Vec<String>,
    /// 本地已删除，要删远端。
    pub remove_remote: Vec<String>,
    /// 远端已删除，要删本地。
    pub remove_local: Vec<String>,
    /// 两边都改过且不是同一条线：保留本地，远端那份也要拉下来留档。
    pub conflicts: Vec<String>,
}

impl Plan {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.pull.is_empty()
            && self.push.is_empty()
            && self.remove_remote.is_empty()
            && self.remove_local.is_empty()
            && self.conflicts.is_empty()
    }
}

/// 删除优先于版本号；其余会话按版本号决定搬运方向。
pub fn plan(local: &Index, remote: &Index) -> Plan {
    let mut plan = Plan::default();
    let ids: Vec<&String> = local
        .sessions
        .keys()
        .chain(remote.sessions.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for id in ids {
        decide(id, local.sessions.get(id), remote.sessions.get(id), &mut plan);
    }
    plan
}

fn decide(id: &str, local: Option<&Entry>, remote: Option<&Entry>, plan: &mut Plan) {
    let id = id.to_owned();
    match (local, remote) {
        (None, None) => {}
        (Some(entry), None) => {
            if entry.deleted {
                plan.remove_remote.push(id);
            } else {
                plan.push.push(id);
            }
        }
        (None, Some(entry)) => {
            if entry.deleted {
                plan.remove_local.push(id);
            } else {
                plan.pull.push(id);
            }
        }
        (Some(local), Some(remote)) => {
            if local.deleted && remote.deleted {
                return;
            }
            if local.deleted {
                plan.remove_remote.push(id);
                return;
            }
            if remote.deleted {
                plan.remove_local.push(id);
                return;
            }
            if local.revision == remote.revision && local.updated_at == remote.updated_at {
                // 旧版远端索引可能只记了版本却漏了段文件清单；完整设备重传一次，
                // 让索引和消息段一起恢复，而不是把缺段的索引继续留给别人。
                if local.chunks != remote.chunks || local.attachments != remote.attachments {
                    plan.push.push(id);
                }
                return;
            }
            if remote.revision > local.revision {
                plan.pull.push(id);
                return;
            }
            if local.revision > remote.revision {
                plan.push.push(id);
                return;
            }
            // 版本号一样大却不是同一份：两条线各自保存过一次，谁都不该被覆盖。
            plan.pull.push(id.clone());
            plan.conflicts.push(id);
        }
    }
}

/// 把本地会话头 + 墓碑整理成索引；`device` 记下这些会话最后是这台机器写的。
pub fn local_index(vault: &Vault, device: &str) -> vault::Result<Index> {
    local_snapshot(vault, device).map(|(index, _)| index)
}

fn local_snapshot(vault: &Vault, device: &str) -> vault::Result<(Index, usize)> {
    let mut index = Index::default();
    let mut incomplete = 0usize;
    for manifest in vault.manifests()? {
        // 不能把旧版本留下的空壳会话当成可发布的完整副本；完整设备之后会把它补回来。
        if !manifest.complete {
            incomplete += 1;
            continue;
        }
        index.sessions.insert(
            manifest.id.clone(),
            Entry {
                revision: manifest.revision,
                updated_at: manifest.updated_at,
                device: device.to_owned(),
                chunks: manifest.chunks,
                attachments: manifest.attachments,
                deleted: false,
                tombstone_published: false,
            },
        );
    }
    for (id, deleted_at) in vault.tombstone_times()? {
        index.sessions.insert(id, deleted_entry(deleted_at, false));
    }
    Ok((index, incomplete))
}

/// 合并两份索引：同一条线取版本大的，分叉时两边都留着（本地为准）。
pub fn merge(local: &Index, remote: &Index) -> Index {
    let mut merged = local.clone();
    for (id, entry) in &remote.sessions {
        match merged.sessions.get(id) {
            None => {
                merged.sessions.insert(id.clone(), entry.clone());
            }
            Some(current) if current.deleted && entry.deleted => {
                let updated_at = current.updated_at.max(entry.updated_at);
                let published = current.tombstone_published || entry.tombstone_published;
                merged.sessions.insert(id.clone(), deleted_entry(updated_at, published));
            }
            Some(current) if entry.deleted || (!current.deleted && entry.revision > current.revision) => {
                merged.sessions.insert(id.clone(), entry.clone());
            }
            Some(_) => {}
        }
    }
    merged
}

fn deleted_entry(updated_at: u64, tombstone_published: bool) -> Entry {
    Entry { updated_at, deleted: true, tombstone_published, ..Entry::default() }
}

/// 远端文件的最小子集：同步只用到这三个动作。
pub trait RemoteFiles {
    fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String>;
    fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String>;
    fn delete(&mut self, path: &str) -> Result<(), String>;
    fn rename(&mut self, _from: &str, _to: &str) -> Result<(), String> {
        Err("远端存储不支持重命名。".to_owned())
    }
}

impl RemoteFiles for crate::dav::Dav {
    fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        self.get(path)
    }

    fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.put(path, bytes)
    }

    fn delete(&mut self, path: &str) -> Result<(), String> {
        self.delete(path)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.rename(from, to)
    }
}

/// 一次同步的结果，用来给界面报数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub pushed: usize,
    pub pulled: usize,
    pub removed: usize,
    /// 分叉时另存的副本标识。
    pub conflicts: Vec<String>,
}

/// 把本地会话镜像到远端，再把远端别人的会话拉回来。
pub fn sync(
    vault: &mut Vault,
    remote: &mut dyn RemoteFiles,
    device: &str,
    at: u64,
) -> Result<Report, String> {
    let original = read_index(remote)?;
    let mut remote_index = original.clone();
    let (local, _) = local_snapshot(vault, device).map_err(|error| error.to_string())?;
    let mut report = Report::default();
    let candidates = local.sessions.keys().chain(original.sessions.keys()).collect::<BTreeSet<_>>();

    // A stale writer may replace index.json. Check a separate, permanent marker
    // before using an active entry from either device's index.
    for id in candidates {
        let here = local.sessions.get(id);
        let there = original.sessions.get(id);
        if let Some(deleted) = reconcile_deletion(vault, remote, id, here, there, false)? {
            report.removed += usize::from(here.is_some_and(|entry| !entry.deleted)
                || there.is_some_and(|entry| !entry.deleted));
            remote_index.sessions.insert(id.clone(), deleted);
        }
    }
    let plan = plan(&local, &remote_index);
    let mut transfer_errors = BTreeMap::new();

    // 分叉：本地这次保存另存为副本，原标识跟随远端，才不会再撞第二次。
    // 副本必须完整落盘后才能丢弃本地原标识；否则返回错误，保留现场等下次重试。
    for id in &plan.conflicts {
        let copy = vault
            .copy_session(id, at)
            .map_err(|error| format!("无法为冲突会话保留本地副本：{error}"))?
            .ok_or_else(|| "无法为冲突会话保留本地副本：本地会话不存在。".to_owned())?;
        vault
            .drop_session(id)
            .map_err(|error| format!("冲突副本已保留，但清理本地旧标识失败：{error}"))?;
        report.conflicts.push(copy);
    }
    for id in &plan.pull {
        let Some(entry) = remote_index.sessions.get(id) else { continue };
        match pull_files(vault, remote, id, entry) {
            Ok(entry) => {
                report.pulled += 1;
                remote_index.sessions.insert(id.clone(), entry);
            }
            Err(error) => { transfer_errors.insert(id, error); }
        }
    }
    for id in &plan.push {
        match push_files(vault, remote, id) {
            Ok(()) => report.pushed += 1,
            Err(error) => { transfer_errors.insert(id, error); }
        }
    }

    // A peer can delete while this device is transferring a session. Recheck
    // before publishing, and remove anything uploaded after the peer's DELETE.
    let (updated, incomplete) = local_snapshot(vault, device).map_err(|error| error.to_string())?;
    let after_transfer = plan.pull.iter().chain(&plan.push)
        .chain(updated.sessions.iter().filter_map(|(id, entry)| {
            (entry.deleted && !remote_index.sessions.get(id).is_some_and(|remote| remote.deleted))
                .then_some(id)
        }))
        .collect::<BTreeSet<_>>();
    let pushed = plan.push.iter().collect::<BTreeSet<_>>();
    let pulled = plan.pull.iter().collect::<BTreeSet<_>>();
    for id in after_transfer {
        if let Some(deleted) = reconcile_deletion(
            vault, remote, id, updated.sessions.get(id), remote_index.sessions.get(id), pushed.contains(id),
        )? {
            if transfer_errors.remove(id).is_none() {
                report.pushed -= usize::from(pushed.contains(id));
                report.pulled -= usize::from(pulled.contains(id));
            }
            report.removed += 1;
            remote_index.sessions.insert(id.clone(), deleted);
        }
    }
    let rebuild = report.pulled > 0 || !report.conflicts.is_empty() || incomplete > 0;
    if let Some(error) = transfer_errors.into_values().next() {
        if rebuild {
            vault.rebuild_index().map_err(|error| error.to_string())?;
        }
        return Err(error);
    }

    if rebuild {
        vault.rebuild_index().map_err(|error| error.to_string())?;
    }
    let latest = read_index(remote)?;
    let merged = merge(&merge(&updated, &remote_index), &latest);
    if merged != latest {
        remote.put(REMOTE_INDEX, &merged.encode())?;
    }
    Ok(report)
}

fn read_index(remote: &mut dyn RemoteFiles) -> Result<Index, String> {
    match remote.get(REMOTE_INDEX)? {
        Some(bytes) => Index::decode(&bytes),
        None => Ok(Index::default()),
    }
}

#[derive(Deserialize, Serialize)]
struct Tombstone {
    id: String,
    deleted_at: u64,
}

fn reconcile_deletion(
    vault: &mut Vault,
    remote: &mut dyn RemoteFiles,
    id: &str,
    local: Option<&Entry>,
    listed: Option<&Entry>,
    pushed: bool,
) -> Result<Option<Entry>, String> {
    let indexed = listed.filter(|entry| entry.deleted);
    let published = indexed.is_some_and(|entry| entry.tombstone_published);
    let local_deleted = local.filter(|entry| entry.deleted);
    if let Some(entry) = indexed.filter(|_| published && local_deleted.is_some() && !pushed) {
        if vault.has_session_files(id).map_err(|error| error.to_string())? {
            vault.delete(id, entry.updated_at).map_err(|error| error.to_string())?;
        }
        return Ok(Some(entry.clone()));
    }
    let path = remote_path(&format!("tombstones/{id}.json"));
    let marker = match remote.get(&path)? {
        Some(bytes) => {
            let marker: Tombstone = serde_json::from_slice(&bytes)
                .map_err(|_| "远端会话删除记录损坏。".to_owned())?;
            if marker.id != id {
                return Err("远端会话删除记录与会话标识不匹配。".to_owned());
            }
            Some(marker)
        }
        None => None,
    };
    let deleted_at = local_deleted.map(|entry| entry.updated_at)
        .into_iter()
        .chain(indexed.map(|entry| entry.updated_at))
        .chain(marker.as_ref().map(|marker| marker.deleted_at))
        .max();
    let Some(deleted_at) = deleted_at else { return Ok(None) };
    vault.delete(id, deleted_at).map_err(|error| error.to_string())?;
    if marker.is_none() {
        let marker = Tombstone { id: id.to_owned(), deleted_at };
        let bytes = serde_json::to_vec(&marker).map_err(|error| error.to_string())?;
        remote.put(&path, &bytes)?;
    }
    if !published || pushed || local.is_some_and(|entry| !entry.deleted) {
        // Delete the per-session collection, including files absent from a stale index.
        remote.delete(&remote_path(&local_dir(id)))?;
    }
    Ok(Some(deleted_entry(deleted_at, true)))
}

fn remote_path(relative: &str) -> String {
    format!("vault/{relative}")
}

/// 远端消息段统一用 `.json` 后缀：有些 IIS WebDAV 没给 `.jsonl` 配 MIME 映射，
/// GET 会返回 404.3，但 WebDAV 的 PUT/MOVE/PROPFIND 仍然正常。索引和本地
/// meta 仍保存原本的 `.jsonl` 名字，只在拼接远端路径时换后缀。
fn remote_file_name(relative: &str) -> String {
    if relative.starts_with("sessions/") && relative.contains("/chunks/") {
        if let Some(stem) = relative.strip_suffix(".jsonl") {
            return format!("{stem}.json");
        }
    }
    relative.to_owned()
}

fn download_file(remote: &mut dyn RemoteFiles, file: &str) -> Result<Option<Vec<u8>>, String> {
    let name = remote_file_name(file);
    let current = remote_path(&name);
    if let Some(bytes) = remote.get(&current)? {
        return Ok(Some(bytes));
    }
    if name == file {
        return Ok(None);
    }
    let legacy = remote_path(file);
    if let Some(bytes) = remote.get(&legacy)? {
        return Ok(Some(bytes));
    }
    // 旧文件是 `.jsonl`，服务器又不让 GET：用 WebDAV MOVE 原地迁移一次。
    let _ = remote.rename(&legacy, &current);
    remote.get(&current)
}

#[derive(Deserialize)]
struct RemoteMeta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    chunks: Vec<String>,
    #[serde(default)]
    attachments: Vec<RemoteAttachment>,
}

#[derive(Deserialize)]
struct RemoteAttachment {
    #[serde(default)]
    path: String,
    #[serde(default)]
    state: String,
}

fn valid_chunk_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && name != "."
        && name != ".."
        && name.ends_with(".jsonl")
}

fn relative_attachment_paths(files: &[RemoteAttachment], id: &str) -> Vec<String> {
    let prefix = format!("sessions/{id}/attachments/");
    let mut paths = Vec::new();
    for file in files {
        if !(file.state.is_empty() || file.state == "ready") {
            continue;
        }
        let Some(rest) = file.path.strip_prefix(&prefix) else { continue };
        if rest.is_empty()
            || rest
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".." || part.contains('\\'))
        {
            continue;
        }
        let path = format!("sessions/{id}/attachments/{rest}");
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// 一个会话由哪些文件组成（相对数据目录的路径）。
fn session_files(id: &str, entry: &Entry) -> Vec<String> {
    let base = local_dir(id);
    let mut files = Vec::new();
    for chunk in &entry.chunks {
        files.push(format!("{base}/chunks/{chunk}"));
    }
    files.extend(entry.attachments.iter().cloned());
    files.push(format!("{base}/meta.json"));
    files
}

fn push_files(vault: &Vault, remote: &mut dyn RemoteFiles, id: &str) -> Result<(), String> {
    let Some(manifest) = vault.manifest(id).map_err(|error| error.to_string())? else {
        return Ok(());
    };
    if !manifest.complete {
        return Err(format!("本地会话不完整，暂不上传：{id}"));
    }
    let entry = Entry {
        revision: manifest.revision,
        updated_at: manifest.updated_at,
        chunks: manifest.chunks,
        attachments: manifest.attachments,
        ..Entry::default()
    };
    for file in session_files(id, &entry) {
        let Some(bytes) = vault.read_relative(&file).map_err(|error| error.to_string())? else {
            return Err(format!("本地会话文件在传输中消失：{file}"));
        };
        let target = remote_path(&remote_file_name(&file));
        remote.put(&target, &bytes)?;
    }
    Ok(())
}

fn pull_files(
    vault: &Vault,
    remote: &mut dyn RemoteFiles,
    id: &str,
    entry: &Entry,
) -> Result<Entry, String> {
    // 先把清单里的文件全部读齐再落盘：消息段可能被远端就地追加过，不能因为
    // 本地已有同名文件就跳过；远端少了任何一件也都不能只写一份 meta 留下空壳。
    let base = local_dir(id);
    let meta_file = format!("{base}/meta.json");
    let Some(meta_bytes) = remote.get(&remote_path(&meta_file))? else {
        return Err(format!("远端会话不完整，缺少文件：{meta_file}"));
    };
    let remote_meta: RemoteMeta = serde_json::from_slice(&meta_bytes)
        .map_err(|_| format!("远端会话头损坏：{id}"))?;
    if !remote_meta.id.is_empty() && remote_meta.id != id {
        return Err(format!("远端会话头与索引不一致：{id}"));
    }
    let mut effective = entry.clone();
    let chunks = if remote_meta.chunks.is_empty() && !entry.chunks.is_empty() {
        entry.chunks.clone()
    } else {
        remote_meta.chunks
    };
    if !chunks.iter().all(|chunk| valid_chunk_name(chunk)) {
        return Err(format!("远端会话消息段清单不合法：{id}"));
    }
    effective.chunks = chunks;
    for path in relative_attachment_paths(&remote_meta.attachments, id) {
        if !effective.attachments.contains(&path) {
            effective.attachments.push(path);
        }
    }

    // 旧版远端索引可能漏记段文件；以远端 meta 的清单为准补齐，不能只信索引。
    let mut staged = vec![(meta_file.clone(), meta_bytes)];
    for file in session_files(id, &effective) {
        if file == meta_file {
            continue;
        }
        let Some(bytes) = download_file(remote, &file)? else {
            return Err(format!("远端会话不完整，缺少文件：{file}"));
        };
        staged.push((file, bytes));
    }
    for (file, bytes) in staged {
        vault
            .write_relative(&file, &bytes)
            .map_err(|error| error.to_string())?;
    }
    vault
        .retire_unlisted_chunks(id, &effective.chunks)
        .map_err(|error| error.to_string())?;
    let Some(manifest) = vault.manifest(id).map_err(|error| error.to_string())? else {
        return Err(format!("下载后的会话不存在：{id}"));
    };
    if manifest.chunks != effective.chunks {
        return Err(format!("远端会话索引与消息段不一致：{id}"));
    }
    if !manifest.complete {
        return Err(format!("远端会话不完整，下载后仍未通过校验：{id}"));
    }
    Ok(effective)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Role;

    fn entry(revision: u64, updated_at: u64, device: &str) -> Entry {
        Entry { revision, updated_at, device: device.to_owned(), ..Entry::default() }
    }

    fn deleted(updated_at: u64) -> Entry {
        Entry { deleted: true, updated_at, ..Entry::default() }
    }

    fn index(items: &[(&str, Entry)]) -> Index {
        let mut index = Index::default();
        for (id, entry) in items {
            index.sessions.insert((*id).to_owned(), entry.clone());
        }
        index
    }

    #[test]
    fn a_new_local_session_is_pushed() {
        let plan = plan(&index(&[("aaaa", entry(1, 100, "a"))]), &Index::default());
        assert_eq!(plan.push, ["aaaa"]);
        assert!(plan.pull.is_empty());
    }

    #[test]
    fn a_new_remote_session_is_pulled() {
        let plan = plan(&Index::default(), &index(&[("bbbb", entry(3, 300, "b"))]));
        assert_eq!(plan.pull, ["bbbb"]);
        assert!(plan.push.is_empty());
    }

    #[test]
    fn the_further_along_line_wins() {
        let local = index(&[("cccc", entry(2, 200, "a"))]);
        let remote = index(&[("cccc", entry(5, 400, "b"))]);
        assert_eq!(plan(&local, &remote).pull, ["cccc"]);
        assert_eq!(plan(&remote, &local).push, ["cccc"]);
    }

    #[test]
    fn same_revision_from_two_devices_is_a_conflict() {
        let local = index(&[("dddd", entry(4, 400, "a"))]);
        let remote = index(&[("dddd", entry(4, 401, "b"))]);
        let plan = plan(&local, &remote);
        assert_eq!(plan.conflicts, ["dddd"]);
        assert_eq!(plan.pull, ["dddd"], "远端那份要拉下来留档");
    }

    #[test]
    fn identical_entries_do_nothing() {
        let local = index(&[("eeee", entry(7, 700, "a"))]);
        let plan = plan(&local, &local);
        assert!(plan.is_empty());
    }

    #[test]
    fn a_local_delete_removes_the_remote_copy() {
        let local = index(&[("ffff", deleted(900))]);
        let remote = index(&[("ffff", entry(3, 800, "b"))]);
        assert_eq!(plan(&local, &remote).remove_remote, ["ffff"]);
    }

    #[test]
    fn a_remote_delete_removes_the_local_copy() {
        let local = index(&[("9999", entry(3, 800, "a"))]);
        let remote = index(&[("9999", deleted(900))]);
        assert_eq!(plan(&local, &remote).remove_local, ["9999"]);
    }

    #[test]
    fn a_newer_edit_never_replaces_a_tombstone() {
        let local = index(&[("8888", entry(4, 950, "a"))]);
        let remote = index(&[("8888", deleted(900))]);
        assert_eq!(plan(&local, &remote).remove_local, ["8888"]);
        assert_eq!(plan(&remote, &local).remove_remote, ["8888"]);
        assert!(merge(&local, &remote).sessions["8888"].deleted);
        assert!(merge(&remote, &local).sessions["8888"].deleted);
    }

    #[test]
    fn merging_takes_the_newer_entry_and_keeps_both_when_forked() {
        let merged = merge(
            &index(&[("7777", entry(2, 200, "a"))]),
            &index(&[("7777", entry(3, 300, "b")), ("6666", entry(1, 100, "b"))]),
        );
        assert_eq!(merged.sessions["7777"].revision, 3);
        assert_eq!(merged.sessions["6666"].device, "b");
    }

    #[test]
    fn local_index_carries_sessions_and_tombstones() {
        let dir = std::env::temp_dir().join(format!(
            "ai-tool-sync-{}-{}",
            std::process::id(),
            vault::now_millis()
        ));
        let mut store = Vault::open(&dir).expect("打开数据目录");
        let kept = store.create(vault::Entry::Quick, "保留", 1_000).unwrap();
        let gone = store.create(vault::Entry::Quick, "删掉", 1_001).unwrap();
        store.delete(&gone.id, 2_000).unwrap();

        let index = local_index(&store, "dev-a").expect("整理索引");

        assert_eq!(index.sessions[&kept.id].revision, 1);
        assert!(!index.sessions[&kept.id].deleted);
        assert_eq!(index.sessions[&kept.id].device, "dev-a");
        assert!(index.sessions[&gone.id].deleted);
        assert_eq!(index.sessions[&gone.id].updated_at, 2_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Default)]
    struct Fake {
        files: BTreeMap<String, Vec<u8>>,
        delete_during_put: Option<String>,
        fail_delete_once: bool,
        blocked_suffix: Option<String>,
    }

    impl RemoteFiles for Fake {
        fn get(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
            if self.blocked_suffix.as_deref().is_some_and(|suffix| path.ends_with(suffix)) {
                return Ok(None);
            }
            Ok(self.files.get(path).cloned())
        }

        fn put(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
            if let Some(id) = self.delete_during_put.as_ref().filter(|id| {
                path == format!("vault/sessions/{id}/meta.json")
            }).cloned() {
                self.delete_during_put = None;
                let marker = Tombstone { id: id.clone(), deleted_at: 2_000 };
                self.files.insert(format!("vault/tombstones/{id}.json"), serde_json::to_vec(&marker).unwrap());
                self.delete(&format!("vault/sessions/{id}"))?;
            }
            self.files.insert(path.to_owned(), bytes.to_vec());
            Ok(())
        }

        fn delete(&mut self, path: &str) -> Result<(), String> {
            if std::mem::take(&mut self.fail_delete_once) {
                return Err("模拟服务器暂未删除".to_owned());
            }
            let collection = format!("{path}/");
            self.files.retain(|file, _| file != path && !file.starts_with(&collection));
            Ok(())
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
            let Some(bytes) = self.files.remove(from) else {
                return Err("模拟远端的源文件不存在".to_owned());
            };
            self.files.insert(to.to_owned(), bytes);
            Ok(())
        }
    }

    fn vault_at(tag: &str) -> (std::path::PathBuf, Vault) {
        let dir = std::env::temp_dir().join(format!(
            "ai-tool-sync-{tag}-{}-{}",
            std::process::id(),
            vault::now_millis()
        ));
        let store = Vault::open(&dir).expect("打开数据目录");
        (dir, store)
    }

    fn ask(store: &mut Vault, text: &str, at: u64) -> String {
        let session = store.create(vault::Entry::Quick, text, at).unwrap();
        store.append(&session.id, Role::User, text, at).unwrap();
        session.id
    }

    #[test]
    fn sessions_travel_between_two_devices() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("a");
        let (dir_b, mut b) = vault_at("b");
        let id = ask(&mut a, "你好", 1_000);

        let device_a = a.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).expect("上传");
        let device_b = b.device().to_owned();
        let report = sync(&mut b, &mut remote, &device_b, 2_100).expect("下载");

        assert_eq!(report.pulled, 1);
        let loaded = b.load(&id).unwrap().expect("会话应已存在");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "你好");
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn a_local_delete_travels_to_the_other_device() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("c");
        let (dir_b, mut b) = vault_at("d");
        let id = ask(&mut a, "会消失", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();
        sync(&mut b, &mut remote, &device_b, 2_100).unwrap();
        let stale_index = remote.files[REMOTE_INDEX].clone();
        let unindexed = format!("vault/sessions/{id}/attachments/run-1/orphan.bin");
        remote.put(&unindexed, b"orphan").unwrap();
        b.close_slot(vault::Entry::Quick, &id, 2_200).unwrap();
        b.append(&id, Role::User, "断网时继续", 3_150).unwrap();

        a.delete(&id, 3_000).unwrap();
        sync(&mut a, &mut remote, &device_a, 3_100).unwrap();
        assert!(!remote.files.keys().any(|path| path.starts_with(&format!("vault/sessions/{id}/"))));
        assert!(Index::decode(&remote.files[REMOTE_INDEX]).unwrap().sessions[&id].deleted);
        // 另一台设备可能在删除后提交了先前读到的远端索引。
        remote.put(REMOTE_INDEX, &stale_index).unwrap();
        let report = sync(&mut b, &mut remote, &device_b, 3_200).unwrap();

        assert_eq!(report.removed, 1);
        assert!(b.load(&id).unwrap().is_none());
        assert_eq!(b.tombstone_times().unwrap(), [(id.clone(), 3_000)]);
        assert!(b.page(0, 10).unwrap().sessions.is_empty());
        assert!(b.slot(vault::Entry::Quick).unwrap().is_none());
        assert!(Index::decode(&remote.files[REMOTE_INDEX]).unwrap().sessions[&id].deleted);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn a_delete_between_a_push_and_index_publication_removes_the_late_upload() {
        let (dir, mut store) = vault_at("concurrent-delete");
        let id = ask(&mut store, "最后一次上传", 1_000);
        let mut remote = Fake { delete_during_put: Some(id.clone()), ..Fake::default() };
        let report = sync(&mut store, &mut remote, "device-a", 2_100).unwrap();

        assert_eq!(report.pushed, 0);
        assert_eq!(report.removed, 1);
        assert!(store.is_deleted(&id));
        assert!(!store.has_session_files(&id).unwrap());
        assert!(!remote.files.keys().any(|path| path.starts_with(&format!("vault/sessions/{id}/"))));
        assert!(Index::decode(&remote.files[REMOTE_INDEX]).unwrap().sessions[&id].deleted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_remote_delete_keeps_the_marker_and_retries_the_collection() {
        let (dir, mut store) = vault_at("retry-delete");
        let id = ask(&mut store, "待删", 1_000);
        let mut remote = Fake::default();
        sync(&mut store, &mut remote, "device-a", 1_100).unwrap();
        let collection = format!("vault/sessions/{id}");
        store.delete(&id, 2_000).unwrap();
        remote.fail_delete_once = true;

        assert!(sync(&mut store, &mut remote, "device-a", 2_100).is_err());
        assert!(remote.files.contains_key(&format!("{collection}/meta.json")));
        assert!(remote.files.contains_key(&format!("vault/tombstones/{id}.json")));
        sync(&mut store, &mut remote, "device-a", 2_200).unwrap();
        assert!(!remote.files.contains_key(&format!("{collection}/meta.json")));
        assert!(Index::decode(&remote.files[REMOTE_INDEX]).unwrap().sessions[&id].deleted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn both_devices_saving_at_the_same_revision_keeps_both() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("e");
        let (dir_b, mut b) = vault_at("f");
        let id = ask(&mut a, "原始", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();
        sync(&mut b, &mut remote, &device_b, 2_100).unwrap();

        // 两边各自保存一次，版本号会一样大：这时谁都不该覆盖谁。
        a.append(&id, Role::User, "甲补充", 3_000).unwrap();
        b.append(&id, Role::User, "乙补充", 3_500).unwrap();
        sync(&mut a, &mut remote, &device_a, 4_000).unwrap();
        let report = sync(&mut b, &mut remote, &device_b, 4_100).unwrap();

        assert_eq!(report.conflicts.len(), 1, "同版本不同内容应判为分叉");
        let copy = &report.conflicts[0];
        let kept = b.load(copy).unwrap().expect("本地那份要留下");
        assert!(kept.title.ends_with("（冲突副本）"));
        assert!(kept.messages.iter().any(|message| message.text == "乙补充"));
        let original = b.load(&id).unwrap().expect("原标识跟随远端");
        assert!(original.messages.iter().any(|message| message.text == "甲补充"));
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn conflict_copy_failure_keeps_the_local_branch_and_leaves_remote_untouched() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("conflict-copy-fail-a");
        let (dir_b, mut b) = vault_at("conflict-copy-fail-b");
        let id = ask(&mut a, "原始", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();
        sync(&mut b, &mut remote, &device_b, 2_100).unwrap();

        a.append(&id, Role::User, "甲补充", 3_000).unwrap();
        b.append(&id, Role::User, "乙补充", 3_500).unwrap();
        sync(&mut a, &mut remote, &device_a, 4_000).unwrap();

        // 占满这一毫秒的全部候选 id，让冲突副本的分配在复制前就失败。
        let at = 4_100;
        let sessions = b.root().join("sessions");
        for attempt in 0..=u8::MAX {
            std::fs::write(sessions.join(format!("{at:012x}-{attempt:02x}")), b"occupied").unwrap();
        }
        let remote_before = remote.files.clone();
        let error = sync(&mut b, &mut remote, &device_b, at).expect_err("无法保留冲突副本时必须中止同步");

        assert!(error.contains("冲突"), "{error}");
        let local = b.load(&id).unwrap().expect("本地分支不能因副本失败被删除");
        assert!(local.messages.iter().any(|message| message.text == "乙补充"));
        assert!(!local.messages.iter().any(|message| message.text == "甲补充"));
        assert_eq!(remote.files, remote_before, "副本失败后不应继续拉取或发布索引");
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn a_remote_session_missing_a_chunk_is_not_materialized_as_blank() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("missing-chunk-a");
        let (dir_b, mut b) = vault_at("missing-chunk-b");
        let id = ask(&mut a, "远端缺了一段", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();

        let chunk = remote
            .files
            .keys()
            .find(|path| path.starts_with(&format!("vault/sessions/{id}/chunks/")) && path.ends_with(".json"))
            .cloned()
            .expect("上传后应有消息段");
        let chunk_bytes = remote.files[&chunk].clone();
        remote.files.remove(&chunk);
        let index_before = remote.files[REMOTE_INDEX].clone();

        let error = sync(&mut b, &mut remote, &device_b, 2_100).expect_err("缺少消息段时不能报下载成功");
        assert!(error.contains("不完整"), "{error}");
        assert!(b.load(&id).unwrap().is_none(), "不能只写 meta 把空壳会话落进本地库");
        assert!(b.page(0, 10).unwrap().sessions.is_empty(), "不完整的会话不能出现在历史列表");
        assert_eq!(remote.files[REMOTE_INDEX], index_before, "缺少文件时不应改写远端索引");

        assert!(!chunk_bytes.is_empty());
        remote.files.insert(chunk, chunk_bytes);
        sync(&mut b, &mut remote, &device_b, 2_200).unwrap();
        let loaded = b.load(&id).unwrap().expect("远端修复后应能打开");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "远端缺了一段");
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn a_partial_local_session_is_hidden_and_the_complete_peer_repairs_it() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("partial-local-a");
        let (dir_b, mut b) = vault_at("partial-local-b");
        let id = ask(&mut a, "不要发布空壳", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();
        sync(&mut b, &mut remote, &device_b, 2_100).unwrap();

        // 模拟旧版本只拉下 meta、没有消息段的本地现场，再叠加远端索引丢失。
        std::fs::remove_dir_all(b.root().join("sessions").join(&id).join("chunks")).unwrap();
        remote.files.remove(REMOTE_INDEX);
        remote.files.retain(|path, _| !path.starts_with(&format!("vault/sessions/{id}/chunks/")));

        sync(&mut b, &mut remote, &device_b, 3_000).unwrap();
        assert!(b.page(0, 10).unwrap().sessions.is_empty(), "本地残缺会话应从历史列表隐藏");
        if let Some(bytes) = remote.files.get(REMOTE_INDEX) {
            let published = Index::decode(bytes).unwrap();
            assert!(!published.sessions.contains_key(&id), "残缺设备不能把空壳会话写进远端索引");
        }

        sync(&mut a, &mut remote, &device_a, 3_100).unwrap();
        assert!(
            remote.files.keys().any(|path| path.starts_with(&format!("vault/sessions/{id}/chunks/"))),
            "完整的设备应把缺失消息段重新上传"
        );
        let report = sync(&mut b, &mut remote, &device_b, 3_200).unwrap();
        assert_eq!(report.pulled, 1);
        let loaded = b.load(&id).unwrap().expect("修复后本地应重新出现该会话");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "不要发布空壳");
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn pushed_chunks_use_a_mime_safe_remote_extension() {
        let mut remote = Fake::default();
        let (dir, mut store) = vault_at("mime-safe-upload");
        let id = ask(&mut store, "上传消息段", 1_000);
        sync(&mut store, &mut remote, "device-a", 2_000).unwrap();

        let chunks: Vec<&String> = remote
            .files
            .keys()
            .filter(|path| path.starts_with(&format!("vault/sessions/{id}/chunks/")))
            .collect();
        assert!(!chunks.is_empty());
        assert!(chunks.iter().all(|path| path.ends_with(".json")), "{chunks:?}");

        let published = Index::decode(&remote.files[REMOTE_INDEX]).unwrap();
        assert!(
            published.sessions[&id].chunks.iter().all(|chunk| chunk.ends_with(".jsonl")),
            "远端索引仍应按本地逻辑文件名列出消息段"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_jsonl_chunks_and_a_stale_index_are_repaired_when_downloading() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("legacy-webdav-a");
        let (dir_b, mut b) = vault_at("legacy-webdav-b");
        let id = ask(&mut a, "旧版上传的消息", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();

        // 模拟旧版上传：消息段只有 .jsonl，远端索引也没登记段文件。
        let chunks: Vec<String> = remote
            .files
            .keys()
            .filter(|path| path.starts_with(&format!("vault/sessions/{id}/chunks/")))
            .cloned()
            .collect();
        for path in chunks {
            let legacy = format!("{path}l");
            let bytes = remote.files.remove(&path).unwrap();
            remote.files.insert(legacy, bytes);
        }
        let mut stale = Index::decode(&remote.files[REMOTE_INDEX]).unwrap();
        stale.sessions.get_mut(&id).unwrap().chunks.clear();
        stale.sessions.get_mut(&id).unwrap().attachments.clear();
        remote.files.insert(REMOTE_INDEX.to_owned(), stale.encode());
        remote.blocked_suffix = Some(".jsonl".to_owned());

        let report = sync(&mut b, &mut remote, &device_b, 2_100).unwrap();
        assert_eq!(report.pulled, 1);
        let loaded = b.load(&id).unwrap().expect("旧版消息段应被恢复");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "旧版上传的消息");
        let published = Index::decode(&remote.files[REMOTE_INDEX]).unwrap();
        assert!(!published.sessions[&id].chunks.is_empty(), "同步后应修复远端索引");
        assert!(
            !remote.files.keys().any(|path| {
                path.starts_with(&format!("vault/sessions/{id}/chunks/")) && path.ends_with(".jsonl")
            }),
            "旧版消息段应迁移为可下载的扩展名"
        );
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn a_same_revision_local_copy_repairs_a_stale_remote_index_by_uploading() {
        let mut remote = Fake::default();
        let (dir, mut store) = vault_at("stale-remote-index");
        let id = ask(&mut store, "由完整设备修复", 1_000);
        let device = store.device().to_owned();
        sync(&mut store, &mut remote, &device, 2_000).unwrap();

        let chunks: Vec<String> = remote
            .files
            .keys()
            .filter(|path| path.starts_with(&format!("vault/sessions/{id}/chunks/")))
            .cloned()
            .collect();
        for path in chunks {
            let legacy = format!("{path}l");
            let bytes = remote.files.remove(&path).unwrap();
            remote.files.insert(legacy, bytes);
        }
        let mut stale = Index::decode(&remote.files[REMOTE_INDEX]).unwrap();
        stale.sessions.get_mut(&id).unwrap().chunks.clear();
        remote.files.insert(REMOTE_INDEX.to_owned(), stale.encode());

        let report = sync(&mut store, &mut remote, &device, 2_100).unwrap();
        assert_eq!(report.pushed, 1, "版本号相同但远端索引缺段时应重传修复");
        assert!(remote.files.keys().any(|path| {
            path.starts_with(&format!("vault/sessions/{id}/chunks/")) && path.ends_with(".json")
        }));
        let published = Index::decode(&remote.files[REMOTE_INDEX]).unwrap();
        assert!(!published.sessions[&id].chunks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pulling_retires_local_chunks_that_the_remote_manifest_does_not_live_with() {
        let mut remote = Fake::default();
        let (dir_a, mut a) = vault_at("orphan-chunk-a");
        let (dir_b, mut b) = vault_at("orphan-chunk-b");
        let id = ask(&mut a, "第一条", 1_000);
        let device_a = a.device().to_owned();
        let device_b = b.device().to_owned();
        sync(&mut a, &mut remote, &device_a, 2_000).unwrap();
        sync(&mut b, &mut remote, &device_b, 2_100).unwrap();

        let orphan = b.root().join("sessions").join(&id).join("chunks").join("orphan.jsonl");
        std::fs::write(&orphan, b"{}\n").unwrap();
        a.append(&id, Role::User, "第二条", 3_000).unwrap();
        sync(&mut a, &mut remote, &device_a, 3_100).unwrap();

        let report = sync(&mut b, &mut remote, &device_b, 3_200).unwrap();
        assert_eq!(report.pulled, 1);
        let loaded = b.load(&id).unwrap().expect("应补齐远端新增的消息段");
        assert_eq!(loaded.messages.len(), 2);
        assert!(!orphan.exists(), "未登记的消息段不能留在 chunks 目录里");
        assert!(
            b.root().join("sessions").join(&id).join("chunks").join("orphan.jsonl.orphan").exists(),
            "未登记的消息段应改名留档，不能直接删除"
        );
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn decoding_rejects_foreign_schemas_and_odd_ids() {
        assert!(Index::decode(br#"{"schema":99,"sessions":{}}"#).is_err());
        assert!(Index::decode(br#"{"schema":1,"sessions":{"../evil":{}}}"#).is_err());
        assert!(Index::decode(Index::default().encode().as_slice()).is_ok());
    }
}
