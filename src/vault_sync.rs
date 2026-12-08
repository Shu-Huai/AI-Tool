//! 会话历史的 WebDAV 镜像：只搬运文件，不合并消息内容。
//!
//! 冲突口径按设计文档来：段文件一旦封段就是只读的，远端与本地各自新增的段
//! 互相补齐即可；真正可能冲突的只有会话头（标题、版本号、更新时间）。这里
//! 的 [`plan`] 只决定「拉、推、删」，具体搬运由 [`crate::webdav`] 的远端层
//! 执行。版本号是单调的保存次数：远端更大说明对方在这条线上更靠后，本地
//! 更大说明自己更靠后；两边一样大却不是同一份，就是真的分叉了，本地副本
//! 另存为冲突会话，不覆盖任何一方。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::vault::{self, Vault};

/// 远端索引文件的版本号；布局变了才动它。
pub const INDEX_SCHEMA: u32 = 1;
/// 索引文件相对数据目录的位置。
pub const INDEX_PATH: &str = "vault/index.json";
/// 会话文件相对数据目录的位置。
pub fn session_dir(id: &str) -> String {
    format!("vault/sessions/{id}")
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
            if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-') {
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
    pub fn is_empty(&self) -> bool {
        self.pull.is_empty()
            && self.push.is_empty()
            && self.remove_remote.is_empty()
            && self.remove_local.is_empty()
            && self.conflicts.is_empty()
    }
}

/// 按「版本号优先、更新时间次之」决定每个会话谁说了算。
pub fn plan(local: &Index, remote: &Index) -> Plan {
    let mut plan = Plan::default();
    let ids: Vec<&String> = local
        .sessions
        .keys()
        .chain(remote.sessions.keys())
        .collect::<std::collections::BTreeSet<_>>()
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
        (Some(_), None) => plan.push.push(id),
        (None, Some(entry)) => {
            if !entry.deleted {
                plan.pull.push(id);
            }
        }
        (Some(local), Some(remote)) => {
            if local.deleted && remote.deleted {
                return;
            }
            if local.deleted {
                if local.updated_at >= remote.updated_at {
                    plan.remove_remote.push(id);
                } else {
                    plan.pull.push(id);
                }
                return;
            }
            if remote.deleted {
                if remote.updated_at > local.updated_at {
                    plan.remove_local.push(id);
                } else {
                    plan.push.push(id);
                }
                return;
            }
            if local.revision == remote.revision && local.updated_at == remote.updated_at {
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
    let mut index = Index::default();
    for manifest in vault.manifests()? {
        index.sessions.insert(
            manifest.id.clone(),
            Entry {
                revision: manifest.revision,
                updated_at: manifest.updated_at,
                device: device.to_owned(),
                chunks: manifest.chunks,
                attachments: manifest.attachments,
                deleted: false,
            },
        );
    }
    for (id, deleted_at) in vault.tombstone_times()? {
        let entry = index.sessions.entry(id).or_default();
        entry.deleted = true;
        entry.updated_at = entry.updated_at.max(deleted_at);
    }
    Ok(index)
}

/// 合并两份索引：同一条线取版本大的，分叉时两边都留着（本地为准）。
pub fn merge(local: &Index, remote: &Index) -> Index {
    let mut merged = local.clone();
    for (id, entry) in &remote.sessions {
        match merged.sessions.get(id) {
            None => {
                merged.sessions.insert(id.clone(), entry.clone());
            }
            Some(current) => {
                if entry.revision > current.revision
                    || (entry.deleted && entry.updated_at > current.updated_at)
                {
                    merged.sessions.insert(id.clone(), entry.clone());
                }
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn editing_after_a_remote_delete_brings_the_session_back() {
        let local = index(&[("8888", entry(4, 950, "a"))]);
        let remote = index(&[("8888", deleted(900))]);
        assert_eq!(plan(&local, &remote).push, ["8888"]);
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

    #[test]
    fn decoding_rejects_foreign_schemas_and_odd_ids() {
        assert!(Index::decode(br#"{"schema":99,"sessions":{}}"#).is_err());
        assert!(Index::decode(br#"{"schema":1,"sessions":{"../evil":{}}}"#).is_err());
        assert!(Index::decode(Index::default().encode().as_slice()).is_ok());
    }
}
