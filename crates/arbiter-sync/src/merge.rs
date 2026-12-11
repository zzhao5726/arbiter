//! 条目级同步入口。先生成、备份并提交合并结果，再交给本地存储层按快照落盘。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::backend::{Result, SyncBackend, SyncError};
use crate::envelope::E2eeCipher;
use crate::filter::{prepare_payload, read_syncable_file};
use crate::manifest::{
    DeviceId, ItemData, ItemKey, ItemVersionSnapshot, Sha256Hex, SingleManifest,
};
use crate::memory::{self, MemoryMeta};
use crate::sync::{ItemEdit, Resolution, ShardSession, StrongUpdate, SyncState, push_strong};

pub use crate::memory::{MemoryScope, MemoryTombstone, TombstoneIndex};

#[derive(Clone)]
struct Record {
    bytes: Option<Zeroizing<Vec<u8>>>,
    sha: Option<Sha256Hex>,
    updated: u64,
    deleted: Option<u64>,
    memory: Option<MemoryMeta>,
}

impl Record {
    fn from_payload(key: &ItemKey, bytes: Zeroizing<Vec<u8>>, updated: u64) -> Result<Self> {
        let meta = memory::identity(key)?
            .map(|_| memory::parse(key, &bytes))
            .transpose()?;
        let updated = meta.map_or(updated, |m| m.updated_at);
        let deleted = meta.and_then(|m| m.deleted_at);
        let bytes = deleted.is_none().then_some(bytes);
        Ok(Self {
            sha: bytes.as_ref().map(|b| Sha256Hex::of(b)),
            bytes,
            updated,
            deleted,
            memory: meta,
        })
    }

    fn tombstone(marker: MemoryTombstone) -> Self {
        Self {
            bytes: None,
            sha: None,
            updated: marker.updated_at,
            deleted: Some(marker.deleted_at),
            memory: Some(MemoryMeta {
                created_at: None,
                updated_at: marker.updated_at,
                deleted_at: Some(marker.deleted_at),
            }),
        }
    }

    fn edit(&self) -> ItemEdit<'_> {
        match &self.bytes {
            Some(bytes) => ItemEdit::Put {
                plaintext: bytes,
                updated_at_unix: self.updated,
            },
            None => ItemEdit::Delete {
                updated_at_unix: self.updated,
                deleted_at_unix: self.deleted.expect("compact tombstone"),
            },
        }
    }
}

/// 一个完整本地同步快照。缺失的普通配置键表示本地删除；未扫描完不得提交。
#[derive(Default)]
pub struct LocalSnapshot {
    items: BTreeMap<ItemKey, Record>,
    index: TombstoneIndex,
    local_only: BTreeSet<ItemKey>,
}

impl LocalSnapshot {
    /// 调用方保证源码来自稳定、无链接的本地快照。Memory 时间取自 frontmatter。
    pub fn insert(&mut self, key: ItemKey, bytes: &[u8], updated_at_unix: u64) -> Result<()> {
        let filtered =
            Zeroizing::new(prepare_payload(Path::new(key.as_str()), bytes)?.into_owned());
        self.insert_filtered(key, filtered, updated_at_unix)
    }

    /// 走 10.1 文件读取边界：拒绝链接、私有及派生内容。
    pub fn read(&mut self, home: &Path, key: ItemKey, updated_at_unix: u64) -> Result<()> {
        let bytes = Zeroizing::new(read_syncable_file(home, Path::new(key.as_str()))?);
        self.insert_filtered(key, bytes, updated_at_unix)
    }

    pub(crate) fn insert_filtered(
        &mut self,
        key: ItemKey,
        bytes: Zeroizing<Vec<u8>>,
        updated: u64,
    ) -> Result<()> {
        if key.as_str() == memory::INDEX {
            let index = serde_json::from_slice(&bytes)
                .map_err(|_| SyncError::Invalid("Memory 删除索引无效"))?;
            self.set_tombstones(index);
        } else {
            let record = Record::from_payload(&key, bytes, updated)?;
            self.items.insert(key, record);
        }
        Ok(())
    }

    /// 7.1/7.2 可直接提供结构化索引，无须依赖临时 JSON 形状。水位必须已由 Tidy 确认。
    pub fn set_tombstones(&mut self, index: TombstoneIndex) {
        self.index = index;
    }

    pub(crate) fn protect_local_only(&mut self, key: ItemKey) {
        self.local_only.insert(key);
    }

    fn effective(&self) -> Result<BTreeMap<ItemKey, Record>> {
        let mut records = self.items.clone();
        for (&id, &marker) in &self.index.tombstones {
            let key = marker.item_key(id)?;
            let compact = Record::tombstone(marker);
            if memory_order(records.get(&key)) < memory_order(Some(&compact)) {
                records.insert(key, compact);
            }
        }
        Ok(records)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictReason {
    ConcurrentConfig,
    ConcurrentShardVersions,
    MemoryTimestampTie,
    OfflineGuard,
}

/// 不含明文、明文哈希或凭据的裁决令牌，与本次看到的本地值、基线、远端候选绑定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConflictId([u8; 32]);

pub(crate) fn read_preview(
    cipher: &E2eeCipher,
    envelope: &crate::envelope::CryptoEnvelope,
    entry: &SyncConflictEntry,
    remote: usize,
) -> Result<(Option<String>, Option<String>)> {
    type Contents = (Option<Vec<u8>>, Option<serde_json::Value>);
    type Backup = (
        Uuid,
        Vec<u8>,
        Option<Contents>,
        Vec<(ItemVersionSnapshot, Option<Contents>)>,
    );
    let (_, signature, local, remotes): Backup = cipher.decrypt_json(envelope)?;
    if ConflictId(cipher.conflict_tag(&signature)) != entry.id {
        return Err(SyncError::Invalid("冲突备份签名与条目不符"));
    }
    let remote = if remotes.is_empty() && remote == 0 {
        None
    } else {
        remotes
            .into_iter()
            .nth(remote)
            .ok_or(SyncError::Invalid("远端候选序号无效"))?
            .1
    };
    let as_text = |contents: Option<Contents>| {
        contents
            .and_then(|(bytes, _)| bytes)
            .map(String::from_utf8)
            .transpose()
            .map_err(|_| SyncError::Invalid("冲突候选正文不是 UTF-8"))
    };
    Ok((as_text(local)?, as_text(remote)?))
}

/// 脱敏 Diff：只暴露每侧变更行数和删除状态，不回显行内容或配置键值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictDiff {
    pub local_present: bool,
    pub remote_present: bool,
    pub local_changed_lines: usize,
    pub remote_changed_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflictEntry {
    pub id: ConflictId,
    pub key: ItemKey,
    pub reason: ConflictReason,
    /// 每项对应一个远端候选序号；远端缺失时序号 0 表示删除。
    pub diffs: Vec<ConflictDiff>,
    /// 相对 arbiter_home 的加密备份，不可提交或作为同步输入。
    pub backup: PathBuf,
}

impl SyncConflictEntry {
    pub fn allows_copy(&self) -> bool {
        matches!(memory::identity(&self.key), Ok(None))
    }
}

pub enum ConflictDecision<'a> {
    KeepLocal,
    TakeRemote(usize),
    /// 原键采用远端。支持同类同目录多文件资产时可指定空闲副本键；否则只在加密备份保留副本。
    KeepCopy {
        remote: usize,
        copy_to: Option<ItemKey>,
    },
    /// 普通配置的手动合并结果，仍走 10.1 过滤。
    Merge(&'a [u8]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionStatus {
    ResolvedLocal,
    ResolvedRemote,
    KeptCopy,
    Merged,
}

pub struct MergeOptions<'a> {
    /// 当前风味的可信家目录；调用方须串行化同一目标的同步和落盘。
    pub home: &'a Path,
    pub now_unix: u64,
    pub decisions: &'a BTreeMap<ConflictId, ConflictDecision<'a>>,
}

/// 仅交给可信的本地应用层，不实现 Debug/Serialize，不能直接用作 UI 数据。
pub enum LocalValue {
    /// 经过导入侧过滤。结构化配置落盘时需保留本机私有字段。
    Put(Zeroizing<Vec<u8>>),
    Delete,
    /// 正文仍在时做软删；正文缺失时只落轻量标记。物理清理由 Tidy 负责。
    MemoryDeleted(MemoryTombstone),
}

pub struct LocalChange {
    pub key: ItemKey,
    pub value: LocalValue,
}

/// 仅在强 CAS / 分片回读成功后返回。用原快照核验并应用 `changes`、合并本地删除索引，
/// 成功后才保存 `next_state`，再按 10.4 策略触发资源库 Apply。
pub struct MergeOutcome {
    pub changes: Vec<LocalChange>,
    pub tombstones: TombstoneIndex,
    pub conflicts: Vec<SyncConflictEntry>,
    pub resolutions: BTreeMap<ItemKey, ResolutionStatus>,
    pub next_state: SyncState,
}

struct Candidate {
    wire: ItemVersionSnapshot,
    record: Option<Record>,
}

impl Candidate {
    fn from_payload(
        key: &ItemKey,
        wire: ItemVersionSnapshot,
        bytes: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<Self> {
        let data = &wire.data;
        let record = match (memory::identity(key)?, data.deleted_at_unix, bytes) {
            (Some((_, scope)), Some(deleted), body) => {
                if let Some(body) = body {
                    let meta = memory::parse(key, &body)?;
                    if meta.deleted_at != Some(deleted) || meta.updated_at != data.updated_at_unix {
                        return Err(SyncError::Invalid("Memory 删除标记与清单不一致"));
                    }
                }
                Some(Record::tombstone(MemoryTombstone {
                    scope,
                    updated_at: data.updated_at_unix,
                    deleted_at: deleted,
                }))
            }
            (_, Some(_), _) => None,
            (_, None, Some(bytes)) => {
                let record = Record::from_payload(key, bytes, data.updated_at_unix)?;
                if record.deleted.is_some() || record.updated != data.updated_at_unix {
                    return Err(SyncError::Invalid("Memory frontmatter 与清单不一致"));
                }
                Some(record)
            }
            (_, None, None) => return Err(SyncError::Invalid("远端缺少活跃条目正文")),
        };
        Ok(Self { wire, record })
    }
}

type Remotes = BTreeMap<ItemKey, Vec<Candidate>>;

struct Plan {
    selected: BTreeMap<ItemKey, Option<Record>>,
    conflicts: Vec<SyncConflictEntry>,
    resolutions: BTreeMap<ItemKey, ResolutionStatus>,
    watermark: Option<u64>,
}

impl Plan {
    fn finish(
        self,
        snapshot: &LocalSnapshot,
        mut state: SyncState,
        now: u64,
    ) -> Result<MergeOutcome> {
        let mut tombstones = snapshot.index.clone();
        tombstones.tombstone_gc_before = self.watermark;
        let mut changes = Vec::new();
        for (key, selected) in self.selected {
            let old = snapshot.items.get(&key);
            let identity = memory::identity(&key)?;
            let marker = identity.and_then(|(_, scope)| {
                let record = selected.as_ref()?;
                Some(MemoryTombstone {
                    scope,
                    updated_at: record.updated,
                    deleted_at: record.deleted?,
                })
            });
            if let Some((uuid, _)) = identity {
                if let Some(marker) = marker {
                    if tombstones.tombstones.insert(uuid, marker) != Some(marker)
                        || (old.is_some() && !same(old, selected.as_ref()))
                    {
                        changes.push(LocalChange {
                            key,
                            value: LocalValue::MemoryDeleted(marker),
                        });
                    }
                    continue;
                }
                tombstones.tombstones.remove(&uuid);
            }
            if !same(old, selected.as_ref()) {
                let value = selected
                    .and_then(|record| record.bytes)
                    .map_or(LocalValue::Delete, LocalValue::Put);
                changes.push(LocalChange { key, value });
            }
        }
        state.last_synced_at = state.last_synced_at.max(Some(now));
        state.tombstone_gc_before = self.watermark;
        state.pending = self
            .conflicts
            .iter()
            .map(|entry| (entry.key.clone(), entry.reason))
            .collect();
        Ok(MergeOutcome {
            changes,
            tombstones,
            conflicts: self.conflicts,
            resolutions: self.resolutions,
            next_state: state,
        })
    }
}

/// Git/WebDAV/S3 强 CAS 及本地加密包共用。每次重试都对最新认证清单重新判定裁决令牌。
pub fn reconcile_strong(
    backend: &mut dyn SyncBackend,
    cipher: &E2eeCipher,
    state: &SyncState,
    snapshot: &LocalSnapshot,
    options: &MergeOptions<'_>,
) -> Result<MergeOutcome> {
    let local = snapshot.effective()?;
    let mut next = state.clone();
    let mut result = None;
    push_strong(
        backend,
        cipher,
        &mut next,
        options.now_unix,
        |backend, manifest, state| {
            let mut remotes = Remotes::new();
            let mut remote_watermark = manifest.and_then(|m| m.tombstone_gc_before);
            let mut legacy = None;
            for (key, data) in manifest.into_iter().flat_map(|m| &m.items) {
                let bytes = data.open(backend, cipher, key)?;
                if key.as_str() == memory::INDEX {
                    legacy = bytes.map(|bytes| decode_index(&bytes)).transpose()?;
                    continue;
                }
                let version = ItemVersionSnapshot {
                    data: data.clone(),
                    item_vv: BTreeMap::new(),
                };
                remotes.insert(
                    key.clone(),
                    vec![Candidate::from_payload(key, version, bytes)?],
                );
            }
            if let Some(index) = legacy {
                remote_watermark = remote_watermark.max(index.tombstone_gc_before);
                overlay_index(&mut remotes, index)?;
            }
            let plan = plan_merge(
                cipher,
                options,
                state,
                snapshot,
                &local,
                &remotes,
                remote_watermark,
                &BTreeSet::new(),
            )?;
            let mut update = StrongUpdate {
                manifest: SingleManifest {
                    tombstone_gc_before: plan.watermark,
                    items: BTreeMap::new(),
                },
                ..StrongUpdate::default()
            };
            for entry in &plan.conflicts {
                update.deferred.insert(entry.key.clone());
                if let Some(candidate) = remotes.get(&entry.key).and_then(|c| c.first()) {
                    update
                        .manifest
                        .items
                        .insert(entry.key.clone(), candidate.wire.data.clone());
                }
            }
            for key in &snapshot.local_only {
                update.deferred.insert(key.clone());
                if let Some(candidate) = remotes.get(key).and_then(|c| c.first()) {
                    update
                        .manifest
                        .items
                        .insert(key.clone(), candidate.wire.data.clone());
                }
            }
            for (key, record) in &plan.selected {
                if let Some(record) = record {
                    let data = match remotes
                        .get(key)
                        .and_then(|c| c.first())
                        .map(|c| &c.wire.data)
                    {
                        Some(data)
                            if data.sha256 == record.sha
                                && data.updated_at_unix == record.updated
                                && data.deleted_at_unix == record.deleted =>
                        {
                            data.clone()
                        }
                        _ => match record.edit() {
                            ItemEdit::Put {
                                plaintext,
                                updated_at_unix,
                            } => update
                                .staged
                                .stage(cipher, key, plaintext, updated_at_unix)?,
                            ItemEdit::Delete {
                                updated_at_unix,
                                deleted_at_unix,
                            } => ItemData::tombstone(updated_at_unix, deleted_at_unix),
                        },
                    };
                    update.manifest.items.insert(key.clone(), data);
                }
            }
            result = Some(plan);
            Ok(update)
        },
    )?;
    result
        .expect("confirmed plan")
        .finish(snapshot, next, options.now_unix)
}

/// 无条件多分片入口。互不支配且内容相异的版本仍全部保留；仅裁决可合并因果向量。
pub fn reconcile_sharded(
    backend: &mut dyn SyncBackend,
    cipher: &E2eeCipher,
    state: &SyncState,
    device: DeviceId,
    snapshot: &LocalSnapshot,
    options: &MergeOptions<'_>,
) -> Result<MergeOutcome> {
    let local = snapshot.effective()?;
    let mut next = state.clone();
    let mut session = ShardSession::pull(backend, cipher, &mut next, device)?;
    let remote_watermark = session
        .watermarks()
        .filter_map(|(_, watermark)| watermark)
        .max();
    let view = session.view();
    let mut remotes = Remotes::new();
    for (key, versions) in view
        .items
        .into_iter()
        .map(|(k, v)| (k, vec![v]))
        .chain(view.conflicts)
    {
        // 10.3 不发布整份删除索引。单清单旧包可迁移，分片不可绕过既有条目的因果裁决。
        if key.as_str() == memory::INDEX {
            return Err(SyncError::Invalid("分片删除索引必须先迁移为条目级标记"));
        }
        remotes.insert(
            key.clone(),
            read_shard_candidates(&mut session, &key, versions)?,
        );
    }
    let mut resolved_elsewhere = BTreeSet::new();
    for (key, candidates) in &mut remotes {
        if candidates.len() != 1 || snapshot.local_only.contains(key) {
            continue;
        }
        let identity = memory::identity(key)?;
        let local_record = local.get(key);
        if state.pending.get(key) == Some(&ConflictReason::ConcurrentShardVersions) {
            let remote = &candidates[0];
            let sha = local_record.and_then(|r| r.sha.as_ref());
            let locally_unchanged = session.covered_local_data(key, &remote.wire).map_or(
                (sha.is_some() || local_record.is_none()) && sha == state.base_sha256().get(key),
                |own| {
                    sha == own.sha256.as_ref()
                        && (identity.is_none()
                            || local_record.is_some_and(|r| {
                                r.updated == own.updated_at_unix && r.deleted == own.deleted_at_unix
                            }))
                },
            );
            if same(local_record, remote.record.as_ref()) || locally_unchanged {
                resolved_elsewhere.insert(key.clone());
            }
            // 未发布的后续编辑仍需显式裁决。以过时基线直接发版会拒绝整个同步。
            continue;
        }
        if identity.is_some() || state.pending.contains_key(key) {
            continue;
        }
        let local = local.get(key);
        let local_hash = local.and_then(|record| record.sha.as_ref());
        let remote_hash = candidates[0]
            .record
            .as_ref()
            .and_then(|record| record.sha.as_ref());
        let base = state.base_sha256().get(key);
        if local_hash != remote_hash && local_hash != base && remote_hash != base {
            let edit = local.map_or(
                ItemEdit::Delete {
                    updated_at_unix: options.now_unix,
                    deleted_at_unix: options.now_unix,
                },
                Record::edit,
            );
            session.edit(key.clone(), edit)?;
            let versions = session.snapshots(key);
            *candidates = read_shard_candidates(&mut session, key, versions)?;
        }
    }
    let mut plan = plan_merge(
        cipher,
        options,
        state,
        snapshot,
        &local,
        &remotes,
        remote_watermark,
        &resolved_elsewhere,
    )?;
    if let Some(watermark) = plan.watermark {
        session.advance_local_watermark(watermark);
    }
    for (key, selected) in &plan.selected {
        let remote = remotes.get(key).and_then(|c| c.first());
        let edit = selected.as_ref().map_or(
            ItemEdit::Delete {
                updated_at_unix: options.now_unix,
                deleted_at_unix: options.now_unix,
            },
            Record::edit,
        );
        if plan.resolutions.contains_key(key) {
            let seen = session.snapshots(key);
            session.resolve_merge(key.clone(), &seen, Resolution::Replace(edit))?;
        } else if !same(selected.as_ref(), remote.and_then(|c| c.record.as_ref())) {
            session.edit(key.clone(), edit)?;
        }
    }
    // 离线本地编辑可能在发布前新形成因果分叉。先保留所有候选并制备备份，再发布。
    for (key, versions) in session.view().conflicts {
        if plan.selected.remove(&key).is_some() {
            let candidates = read_shard_candidates(&mut session, &key, versions)?;
            plan.conflicts.push(backup_conflict(
                cipher,
                options,
                &key,
                ConflictReason::ConcurrentShardVersions,
                state.base_sha256().get(&key),
                local.get(&key),
                &candidates,
                None,
            )?);
        }
    }
    session.defer_merge(
        plan.conflicts
            .iter()
            .map(|entry| entry.key.clone())
            .chain(snapshot.local_only.iter().cloned()),
    );
    session.push(options.now_unix)?;
    plan.finish(snapshot, next, options.now_unix)
}

fn read_shard_candidates(
    session: &mut ShardSession<'_>,
    key: &ItemKey,
    versions: Vec<ItemVersionSnapshot>,
) -> Result<Vec<Candidate>> {
    versions
        .into_iter()
        .map(|version| {
            let bytes = session.read_item(key, &version)?;
            Candidate::from_payload(key, version, bytes)
        })
        .collect()
}

fn decode_index(bytes: &[u8]) -> Result<TombstoneIndex> {
    serde_json::from_slice(bytes).map_err(|_| SyncError::Invalid("Memory 删除索引无效"))
}

fn overlay_index(remotes: &mut Remotes, index: TombstoneIndex) -> Result<()> {
    for (uuid, marker) in index.tombstones {
        let key = marker.item_key(uuid)?;
        let record = Record::tombstone(marker);
        let current = remotes
            .get(&key)
            .and_then(|c| c.first())
            .and_then(|c| c.record.as_ref());
        if memory_order(current) < memory_order(Some(&record)) {
            remotes.insert(
                key,
                vec![Candidate {
                    wire: ItemVersionSnapshot {
                        data: ItemData::tombstone(marker.updated_at, marker.deleted_at),
                        item_vv: BTreeMap::new(),
                    },
                    record: Some(record),
                }],
            );
        }
    }
    Ok(())
}

fn same(a: Option<&Record>, b: Option<&Record>) -> bool {
    a.map(|r| (&r.sha, r.deleted, r.deleted.map(|_| r.updated)))
        == b.map(|r| (&r.sha, r.deleted, r.deleted.map(|_| r.updated)))
}

fn memory_order(record: Option<&Record>) -> Option<(u64, bool, u64, u64)> {
    record.and_then(|r| r.memory).map(MemoryMeta::order)
}

fn plan_merge(
    cipher: &E2eeCipher,
    options: &MergeOptions<'_>,
    state: &SyncState,
    snapshot: &LocalSnapshot,
    local: &BTreeMap<ItemKey, Record>,
    remotes: &Remotes,
    remote_watermark: Option<u64>,
    resolved_elsewhere: &BTreeSet<ItemKey>,
) -> Result<Plan> {
    let guard_watermark = remote_watermark.max(state.tombstone_gc_before);
    let watermark = guard_watermark.max(snapshot.index.tombstone_gc_before);
    let keys: BTreeSet<_> = local
        .keys()
        .chain(remotes.keys())
        .chain(state.base_sha256().keys())
        .chain(state.pending.keys())
        .filter(|key| key.as_str() != memory::INDEX)
        .cloned()
        .collect();
    // UUID 是身份；同一 UUID 不可借改目录成为另一条记录。作用域迁移需由存储层显式处理。
    let mut scopes = BTreeMap::new();
    for key in &keys {
        if let Some((uuid, scope)) = memory::identity(key)?
            && scopes.insert(uuid, scope).is_some_and(|old| old != scope)
        {
            return Err(SyncError::Invalid("同一 Memory UUID 出现在不同作用域"));
        }
    }
    let mut plan = Plan {
        selected: BTreeMap::new(),
        conflicts: Vec::new(),
        resolutions: BTreeMap::new(),
        watermark,
    };
    for key in &keys {
        if snapshot.local_only.contains(key) {
            continue;
        }
        let local_record = local.get(key);
        let candidates = remotes.get(key).map(Vec::as_slice).unwrap_or_default();
        let remote = candidates.first().and_then(|c| c.record.as_ref());
        let base = state.base_sha256().get(key);
        let identity = memory::identity(key)?;
        let guarded = guard_watermark.is_some_and(|cutoff| {
            state.last_synced_at.is_none_or(|t| t < cutoff)
                && local_record.and_then(|r| r.memory).is_some_and(|m| {
                    m.deleted_at.is_none() && m.created_at.is_some_and(|created| created <= cutoff)
                })
                && candidates
                    .iter()
                    .all(|c| c.record.as_ref().is_none_or(|r| r.deleted.is_some()))
        });
        if !guarded && resolved_elsewhere.contains(key) {
            plan.selected.insert(key.clone(), remote.cloned());
            continue;
        }
        let conflict = state.pending.get(key).copied().or_else(|| {
            if guarded {
                Some(ConflictReason::OfflineGuard)
            } else if candidates.len() > 1 {
                Some(ConflictReason::ConcurrentShardVersions)
            } else if identity.is_some() {
                (memory_order(local_record) == memory_order(remote) && !same(local_record, remote))
                    .then_some(ConflictReason::MemoryTimestampTie)
            } else {
                let local = local_record.and_then(|r| r.sha.as_ref());
                let remote = remote.and_then(|r| r.sha.as_ref());
                (local != remote && local != base && remote != base)
                    .then_some(ConflictReason::ConcurrentConfig)
            }
        });
        let selected = if let Some(reason) = conflict {
            let entry = backup_conflict(
                cipher,
                options,
                key,
                reason,
                base,
                local_record,
                candidates,
                (reason == ConflictReason::OfflineGuard)
                    .then_some(guard_watermark)
                    .flatten(),
            )?;
            let Some(choice) = options.decisions.get(&entry.id) else {
                plan.conflicts.push(entry);
                continue;
            };
            let (mut selected, status) = match choice {
                ConflictDecision::KeepLocal => {
                    (local_record.cloned(), ResolutionStatus::ResolvedLocal)
                }
                ConflictDecision::TakeRemote(index) => (
                    select_remote(candidates, *index)?.cloned(),
                    ResolutionStatus::ResolvedRemote,
                ),
                ConflictDecision::KeepCopy { remote, copy_to } if identity.is_none() => {
                    if let Some(copy_to) = copy_to {
                        if keys.contains(copy_to)
                            || plan.selected.contains_key(copy_to)
                            || !valid_copy(key, copy_to)
                        {
                            return Err(SyncError::Invalid("副本目标已存在或不属于同类资产"));
                        }
                        let copy =
                            local_record.ok_or(SyncError::Invalid("本地没有可复制的内容"))?;
                        plan.selected.insert(copy_to.clone(), Some(copy.clone()));
                    }
                    (
                        select_remote(candidates, *remote)?.cloned(),
                        ResolutionStatus::KeptCopy,
                    )
                }
                ConflictDecision::Merge(bytes) if identity.is_none() => {
                    let bytes = Zeroizing::new(
                        prepare_payload(Path::new(key.as_str()), bytes)?.into_owned(),
                    );
                    (
                        Some(Record::from_payload(key, bytes, options.now_unix)?),
                        ResolutionStatus::Merged,
                    )
                }
                _ => return Err(SyncError::Invalid("Memory 冲突只能选定保留或删除的版本")),
            };
            if let Some((_, scope)) = identity {
                // 显式选择也是一个新事件，时间严格超越所见 Memory 候选及水位。
                let latest = candidates
                    .iter()
                    .filter_map(|c| c.record.as_ref())
                    .chain(local_record)
                    .filter_map(|r| r.memory)
                    .map(|m| m.order().0)
                    .chain(watermark)
                    .max()
                    .unwrap_or(0);
                let updated = options.now_unix.max(
                    latest
                        .checked_add(1)
                        .ok_or(SyncError::Invalid("Memory 时间溢出"))?,
                );
                selected = Some(
                    if let Some(bytes) = selected.as_ref().and_then(|r| r.bytes.as_ref()) {
                        Record::from_payload(key, memory::restamp(key, bytes, updated)?, updated)?
                    } else {
                        Record::tombstone(MemoryTombstone {
                            scope,
                            updated_at: updated,
                            deleted_at: updated,
                        })
                    },
                );
            }
            plan.resolutions.insert(key.clone(), status);
            selected
        } else if identity.is_some() {
            if memory_order(local_record) > memory_order(remote) {
                local_record.cloned()
            } else {
                remote.cloned()
            }
        } else if local_record.and_then(|r| r.sha.as_ref()) == base {
            remote.cloned()
        } else {
            local_record.cloned()
        };
        plan.selected.insert(key.clone(), selected);
    }
    Ok(plan)
}

fn select_remote(candidates: &[Candidate], index: usize) -> Result<Option<&Record>> {
    if candidates.is_empty() && index == 0 {
        return Ok(None);
    }
    Ok(candidates
        .get(index)
        .ok_or(SyncError::Invalid("远端候选序号无效"))?
        .record
        .as_ref())
}

fn valid_copy(source: &ItemKey, copy: &ItemKey) -> bool {
    let from = Path::new(source.as_str());
    let to = Path::new(copy.as_str());
    ["library/instructions/", "library/rules/", "library/skills/"]
        .iter()
        .any(|prefix| source.as_str().starts_with(prefix))
        && from.parent() == to.parent()
        && from.extension() == to.extension()
}

fn diff(local: Option<&Record>, remote: Option<&Record>) -> ConflictDiff {
    let lines = |record: Option<&Record>| {
        record
            .and_then(|r| r.bytes.as_ref())
            .map_or(0, |b| b.split_inclusive(|byte| *byte == b'\n').count())
    };
    let (mut local_changed_lines, mut remote_changed_lines) = (lines(local), lines(remote));
    if let (Some(left), Some(right)) = (
        local.and_then(|r| r.bytes.as_ref()),
        remote.and_then(|r| r.bytes.as_ref()),
    ) {
        let left: Vec<_> = left.split_inclusive(|b| *b == b'\n').collect();
        let right: Vec<_> = right.split_inclusive(|b| *b == b'\n').collect();
        let prefix = left.iter().zip(&right).take_while(|(a, b)| a == b).count();
        let suffix = left[prefix..]
            .iter()
            .rev()
            .zip(right[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        local_changed_lines -= prefix + suffix;
        remote_changed_lines -= prefix + suffix;
    }
    ConflictDiff {
        local_present: local.is_some_and(|r| r.bytes.is_some()),
        remote_present: remote.is_some_and(|r| r.bytes.is_some()),
        local_changed_lines,
        remote_changed_lines,
    }
}

#[allow(clippy::too_many_arguments)]
fn backup_conflict(
    cipher: &E2eeCipher,
    options: &MergeOptions<'_>,
    key: &ItemKey,
    reason: ConflictReason,
    base: Option<&Sha256Hex>,
    local: Option<&Record>,
    candidates: &[Candidate],
    cutoff: Option<u64>,
) -> Result<SyncConflictEntry> {
    let signature = serde_json::to_vec(&(
        key,
        reason,
        base,
        local.map(|r| (&r.sha, r.memory)),
        candidates.iter().map(|c| &c.wire).collect::<Vec<_>>(),
        cutoff,
    ))?;
    let id = ConflictId(cipher.conflict_tag(&signature));
    let diffs = if candidates.is_empty() {
        vec![diff(local, None)]
    } else {
        candidates
            .iter()
            .map(|c| diff(local, c.record.as_ref()))
            .collect()
    };

    let relative = PathBuf::from("sync/conflicts").join(options.now_unix.to_string());
    // 嵌入独立随机量，避免外层信封的明文哈希可用于猜测备份内的值。
    let nonce = Uuid::new_v4();
    fn contents(record: &Record) -> (Option<&[u8]>, Option<MemoryMeta>) {
        (
            record.bytes.as_ref().map(|bytes| bytes.as_slice()),
            record.memory,
        )
    }
    let local_copy = local.map(contents);
    let remote_copies: Vec<_> = candidates
        .iter()
        .map(|c| (&c.wire, c.record.as_ref().map(contents)))
        .collect();
    let envelope = crate::manifest::seal(
        cipher,
        &(nonce, &signature, &local_copy, &remote_copies),
        options.now_unix,
    )?;
    let mut parent = options.home.to_path_buf();
    for part in &relative {
        parent.push(part);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(error) = builder.create(&parent) {
            if error.kind() != io::ErrorKind::AlreadyExists
                || !fs::symlink_metadata(&parent)?.is_dir()
            {
                return Err(error.into());
            }
        }
    }
    let file = format!("{}.enc", Uuid::new_v4());
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    use io::Write;
    temp.write_all(&envelope)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(parent.join(&file))
        .map_err(|err| err.error)?;
    #[cfg(unix)]
    File::open(&parent)?.sync_all()?;
    Ok(SyncConflictEntry {
        id,
        key: key.clone(),
        reason,
        diffs,
        backup: relative.join(file),
    })
}
