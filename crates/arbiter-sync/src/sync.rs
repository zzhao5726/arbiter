//! 强 CAS 与设备分片提交协议。拉取和准备阶段不推进已确认基线。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::backend::{BlobWrites, Result, Revision, SyncBackend, SyncError, atomic_file};
use crate::envelope::E2eeCipher;
use crate::manifest::{
    DeviceId, DeviceManifest, ItemData, ItemKey, ItemVector, ItemVersionSnapshot, Sha256Hex,
    ShardItem, SingleManifest, StagedBlobs, seal, unseal,
};
use crate::merge::ConflictReason;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncMode {
    #[default]
    StrongCasSingleManifest,
    ShardedDeviceManifest,
}

/// 对应一个同步目标的 `sync/state.json`。显式启用分片时使用独立基线，不能复用强 CAS 基线。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    mode: SyncMode,
    base_sha256: BTreeMap<ItemKey, Sha256Hex>,
    #[serde(default)]
    base_item_vvs: BTreeMap<ItemKey, ItemVector>,
    last_synced_rev: Option<Revision>,
    observed_device_seqs: BTreeMap<DeviceId, u64>,
    #[serde(default)]
    pub(crate) last_synced_at: Option<u64>,
    #[serde(default)]
    pub(crate) tombstone_gc_before: Option<u64>,
    #[serde(default)]
    pub(crate) pending: BTreeMap<ItemKey, ConflictReason>,
}

impl SyncState {
    pub fn new(mode: SyncMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    pub fn load(path: &Path, mode: SyncMode) -> Result<Self> {
        let state: Self = match File::open(path) {
            Ok(file) => serde_json::from_reader(io::BufReader::new(file))?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::new(mode),
            Err(err) => return Err(err.into()),
        };
        state.require_mode(mode)?;
        Ok(state)
    }

    /// 调用方在提交成功后保存基线。原子替换便于进程异常后重新拉取。
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_file(path, |file| Ok(serde_json::to_writer(file, self)?))
    }

    pub fn mode(&self) -> SyncMode {
        self.mode
    }
    pub fn base_sha256(&self) -> &BTreeMap<ItemKey, Sha256Hex> {
        &self.base_sha256
    }
    pub fn last_synced_rev(&self) -> Option<&Revision> {
        self.last_synced_rev.as_ref()
    }
    pub fn observed_device_seqs(&self) -> &BTreeMap<DeviceId, u64> {
        &self.observed_device_seqs
    }
    pub fn last_synced_at(&self) -> Option<u64> {
        self.last_synced_at
    }
    pub fn tombstone_gc_before(&self) -> Option<u64> {
        self.tombstone_gc_before
    }

    fn require_mode(&self, mode: SyncMode) -> Result<()> {
        if self.mode != mode {
            return Err(SyncError::UnsupportedMode);
        }
        Ok(())
    }

    fn advance_base<'a>(
        &mut self,
        items: impl IntoIterator<Item = (&'a ItemKey, &'a ItemData)>,
        deferred: &BTreeSet<ItemKey>,
    ) {
        let mut base = BTreeMap::new();
        for (key, data) in items {
            if !deferred.contains(key)
                && data.deleted_at_unix.is_none()
                && let Some(hash) = &data.sha256
            {
                base.insert(key.clone(), hash.clone());
            }
        }
        for key in deferred {
            if let Some(hash) = self.base_sha256.get(key) {
                base.insert(key.clone(), hash.clone());
            }
        }
        self.base_sha256 = base;
    }
}

#[derive(Default)]
pub struct StrongUpdate {
    pub manifest: SingleManifest,
    pub staged: StagedBlobs,
    /// 由调用方的三路合并器标记；未决条目不得推进基线。
    pub deferred: BTreeSet<ItemKey>,
}

/// 只拉取已认证清单，无本地写入与基线变化。
pub fn pull_strong(
    backend: &mut dyn SyncBackend,
    cipher: &E2eeCipher,
) -> Result<Option<(Revision, SingleManifest)>> {
    backend
        .read_manifest()?
        .map(|remote| {
            let manifest: SingleManifest = unseal(cipher, &remote.encrypted)?;
            manifest.validate()?;
            Ok((remote.revision, manifest))
        })
        .transpose()
}

/// 最多三轮读取、合并和提交。`merge` 每轮用最新远端重算，须无本地应用副作用。
/// 条目业务合并（例如 10.3 的三路/Tombstone）由 `merge` 提供。
pub fn push_strong(
    backend: &mut dyn SyncBackend,
    cipher: &E2eeCipher,
    state: &mut SyncState,
    now: u64,
    mut merge: impl FnMut(
        &mut dyn SyncBackend,
        Option<&SingleManifest>,
        &SyncState,
    ) -> Result<StrongUpdate>,
) -> Result<SingleManifest> {
    state.require_mode(SyncMode::StrongCasSingleManifest)?;
    for _ in 0..3 {
        let remote = pull_strong(backend, cipher)?;
        let update = merge(
            backend,
            remote.as_ref().map(|(_, manifest)| manifest),
            state,
        )?;
        update.manifest.validate()?;
        let encrypted = seal(cipher, &update.manifest, now)?;
        let result = backend.commit_manifest(
            remote.as_ref().map(|(rev, _)| rev),
            &encrypted,
            BlobWrites {
                referenced: &update.manifest.references(),
                staged: &update.staged.0,
            },
        );
        match result {
            Ok(revision) => {
                state.advance_base(&update.manifest.items, &update.deferred);
                state.last_synced_rev = Some(revision);
                return Ok(update.manifest);
            }
            Err(SyncError::PreconditionFailed) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(SyncError::PreconditionFailed)
}

#[derive(Debug, Default)]
pub struct ShardView {
    /// 可直接快进的候选。并发但内容一致时，仅选择代表，不合并向量。
    pub items: BTreeMap<ItemKey, ItemVersionSnapshot>,
    /// 相异并发项的所有极大候选，供后续冲突备份及 Diff 使用。
    pub conflicts: BTreeMap<ItemKey, Vec<ItemVersionSnapshot>>,
}

pub enum ItemEdit<'a> {
    Put {
        plaintext: &'a [u8],
        updated_at_unix: u64,
    },
    Delete {
        updated_at_unix: u64,
        deleted_at_unix: u64,
    },
}

pub enum Resolution<'a> {
    /// 保留选定候选的内容和时间戳。
    Choose(&'a ItemVersionSnapshot),
    /// 用户手动合并，或显式裁决为删除。
    Replace(ItemEdit<'a>),
}

/// 一个设备的拉取/编辑/推送会话。后端调用方须保证同一个设备 ID 只有一个写入进程。
pub struct ShardSession<'a> {
    backend: &'a mut dyn SyncBackend,
    cipher: &'a E2eeCipher,
    state: &'a mut SyncState,
    draft: DeviceManifest,
    remotes: BTreeMap<DeviceId, DeviceManifest>,
    staged: StagedBlobs,
    edited: BTreeSet<ItemKey>,
    deferred: BTreeSet<ItemKey>,
}

impl<'a> ShardSession<'a> {
    pub fn pull(
        backend: &'a mut dyn SyncBackend,
        cipher: &'a E2eeCipher,
        state: &'a mut SyncState,
        device: DeviceId,
    ) -> Result<Self> {
        state.require_mode(SyncMode::ShardedDeviceManifest)?;
        let mut devices: BTreeSet<_> = backend.list_shards()?.into_iter().collect();
        let listed_self = devices.contains(&device);
        devices.extend(state.observed_device_seqs.keys().cloned());
        devices.insert(device.clone());
        let mut remotes = BTreeMap::new();
        for id in devices {
            let min_seq = state.observed_device_seqs.get(&id).copied().unwrap_or(0);
            match backend.read_shard(&id)? {
                Some(bytes) => {
                    let manifest: DeviceManifest = unseal(cipher, &bytes)?;
                    manifest.validate(&id)?;
                    if manifest.device_seq < min_seq {
                        return Err(SyncError::ShardNotConfirmed(id));
                    }
                    remotes.insert(id, manifest);
                }
                None if id == device && !listed_self && min_seq == 0 => {}
                None => return Err(SyncError::ShardNotConfirmed(id)),
            }
        }
        let draft = remotes.remove(&device).unwrap_or(DeviceManifest {
            device_id: device,
            device_seq: 0,
            tombstone_gc_before: None,
            items: Vec::new(),
        });
        Ok(Self {
            backend,
            cipher,
            state,
            draft,
            remotes,
            staged: StagedBlobs::default(),
            edited: BTreeSet::new(),
            deferred: BTreeSet::new(),
        })
    }

    pub fn view(&self) -> ShardView {
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for item in self.all_items() {
            grouped
                .entry(item.item_key.clone())
                .or_default()
                .extend(std::iter::once(&item.primary).chain(&item.unresolved_siblings));
        }
        let mut view = ShardView::default();
        for (key, candidates) in grouped {
            let maximal = maxima(candidates);
            if is_conflict(&maximal) {
                view.conflicts
                    .insert(key, maximal.into_iter().cloned().collect());
            } else if let Some(candidate) = maximal.into_iter().max_by_key(|v| {
                (
                    // 同内容的 Memory 删除标记也要保留较新的删除时间。
                    key.as_str().starts_with("library/memories/").then_some(
                        v.data
                            .deleted_at_unix
                            .unwrap_or(0)
                            .max(v.data.updated_at_unix),
                    ),
                    counter(&v.item_vv, &self.draft.device_id),
                    v.data.updated_at_unix,
                    v.data.deleted_at_unix,
                )
            }) {
                view.items.insert(key, candidate.clone());
            }
        }
        view
    }

    /// 向 10.3 提供已认证的分片水位线。此处不执行 Tidy 或长期离线条目重传判定。
    pub fn watermarks(&self) -> impl Iterator<Item = (&DeviceId, Option<u64>)> {
        self.remotes
            .values()
            .chain(std::iter::once(&self.draft).filter(|m| m.device_seq != 0))
            .map(|m| (&m.device_id, m.tombstone_gc_before))
    }

    pub fn advance_local_watermark(&mut self, confirmed_before: u64) {
        self.draft.tombstone_gc_before = self.draft.tombstone_gc_before.max(Some(confirmed_before));
    }

    pub fn read_item(
        &mut self,
        key: &ItemKey,
        version: &ItemVersionSnapshot,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        if let Some(bytes) = version
            .data
            .blob_sha256
            .as_ref()
            .and_then(|id| self.staged.0.get(id))
        {
            return version.data.open_blob(self.cipher, key, bytes).map(Some);
        }
        version.data.open(self.backend, self.cipher, key)
    }

    /// 从本地已确认的条目基线（或本会话上次编辑）产生版本。
    /// 即使拉取看到了远端新版本，也不能让基于旧基线的离线编辑继承它。
    pub fn edit(&mut self, key: ItemKey, edit: ItemEdit<'_>) -> Result<()> {
        self.edit_with_parent(key, None, edit)
    }

    /// 用户确实基于本轮拉取并采用的内容编辑时，可以显式提供那个候选作为唯一祖先。
    pub fn edit_observed(
        &mut self,
        key: ItemKey,
        parent: &ItemVersionSnapshot,
        edit: ItemEdit<'_>,
    ) -> Result<()> {
        self.edit_with_parent(key, Some(parent), edit)
    }

    fn edit_with_parent(
        &mut self,
        key: ItemKey,
        observed: Option<&ItemVersionSnapshot>,
        edit: ItemEdit<'_>,
    ) -> Result<()> {
        let candidates = self.candidates(&key);
        if is_conflict(&candidates) {
            return Err(SyncError::ResolutionRequired(key.to_string()));
        }
        let ancestor = if let Some(parent) = observed {
            if !candidates.contains(&parent) {
                return Err(SyncError::Invalid("编辑祖先不是本轮可采用的候选"));
            }
            Some(&parent.item_vv)
        } else if self.edited.contains(&key) {
            self.draft
                .items
                .iter()
                .find(|item| item.item_key == key)
                .map(|item| &item.primary.item_vv)
        } else {
            self.state.base_item_vvs.get(&key)
        };
        let mut item_vv = ancestor.cloned().unwrap_or_default();
        if candidates.iter().any(|v| {
            counter(&v.item_vv, &self.draft.device_id) > counter(&item_vv, &self.draft.device_id)
        }) {
            // 比如上一轮已发布但本地未能保存状态；先采用已发布版本，不能复用同一事件编号。
            return Err(SyncError::Invalid("本设备条目基线落后于已发布版本"));
        }
        bump(&mut item_vv, &self.draft.device_id)?;
        let unresolved_siblings = candidates
            .into_iter()
            .filter(|v| !dominates(&item_vv, &v.item_vv))
            .cloned()
            .collect();
        let data = self.stage_edit(&key, edit)?;
        self.edited.insert(key.clone());
        self.put_item(ShardItem {
            item_key: key,
            primary: ItemVersionSnapshot { data, item_vv },
            unresolved_siblings,
        });
        Ok(())
    }

    /// 唯一允许吸收并发向量的入口。`seen` 是用户裁决时看到的候选集合，避免覆盖新分歧。
    pub fn resolve(
        &mut self,
        key: ItemKey,
        seen: &[ItemVersionSnapshot],
        resolution: Resolution<'_>,
    ) -> Result<()> {
        self.resolve_seen(key, seen, resolution, true)
    }

    /// 三路或水位线冲突也可能只有一个（或零个）已发布候选。
    pub(crate) fn resolve_merge(
        &mut self,
        key: ItemKey,
        seen: &[ItemVersionSnapshot],
        resolution: Resolution<'_>,
    ) -> Result<()> {
        self.resolve_seen(key, seen, resolution, false)
    }

    fn resolve_seen(
        &mut self,
        key: ItemKey,
        seen: &[ItemVersionSnapshot],
        resolution: Resolution<'_>,
        require_conflict: bool,
    ) -> Result<()> {
        let candidates = self.candidates(&key);
        if (require_conflict && !is_conflict(&candidates))
            || candidates.len() != seen.len()
            || !candidates.iter().all(|v| seen.contains(v))
        {
            return Err(SyncError::ResolutionRequired(key.to_string()));
        }
        let mut item_vv = ItemVector::new();
        for candidate in candidates {
            for (device, &counter) in &candidate.item_vv {
                let known = item_vv.entry(device.clone()).or_default();
                *known = (*known).max(counter);
            }
        }
        bump(&mut item_vv, &self.draft.device_id)?;
        let data = match resolution {
            Resolution::Choose(version) if seen.contains(version) => version.data.clone(),
            Resolution::Choose(_) => return Err(SyncError::Invalid("裁决候选不属于此冲突")),
            Resolution::Replace(edit) => self.stage_edit(&key, edit)?,
        };
        self.edited.insert(key.clone());
        self.put_item(ShardItem {
            item_key: key,
            primary: ItemVersionSnapshot { data, item_vv },
            unresolved_siblings: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn defer_merge(&mut self, keys: impl IntoIterator<Item = ItemKey>) {
        self.deferred.extend(keys);
    }

    /// 发布本设备分片后，以序号和密文内容回读确认。失败须重新拉取再重试。
    pub fn push(mut self, now: u64) -> Result<ShardView> {
        // 确保从拉取到提交间没有另一个进程抢用设备 ID，或出现序号回退。
        let device = &self.draft.device_id;
        let old_seq = self.draft.device_seq;
        let own = self.backend.read_shard(device)?;
        match own {
            Some(bytes) => {
                let current: DeviceManifest = unseal(self.cipher, &bytes)?;
                current.validate(device)?;
                if current.device_seq != old_seq {
                    return Err(SyncError::ShardNotConfirmed(device.clone()));
                }
            }
            None if old_seq == 0 => {}
            None => return Err(SyncError::ShardNotConfirmed(device.clone())),
        }

        let view = self.view();
        for item in &mut self.draft.items {
            if let Some(conflict) = view.conflicts.get(&item.item_key) {
                item.unresolved_siblings = conflict
                    .iter()
                    .filter(|&v| *v != item.primary)
                    .cloned()
                    .collect();
            }
            // 对同内容并发，仍保留原有独立向量；不隐式生成支配版本。
        }
        self.draft.device_seq = old_seq
            .checked_add(1)
            .ok_or(SyncError::Invalid("分片序号溢出"))?;
        self.draft.validate(device)?;
        let encrypted = seal(self.cipher, &self.draft, now)?;
        self.backend.write_shard(
            device,
            &encrypted,
            BlobWrites {
                referenced: &self.draft.references(),
                staged: &self.staged.0,
            },
        )?;
        let confirmed = self
            .backend
            .read_shard(device)?
            .filter(|bytes| *bytes == encrypted)
            .ok_or_else(|| SyncError::ShardNotConfirmed(device.clone()))?;
        let readback: DeviceManifest = unseal(self.cipher, &confirmed)?;
        if &readback.device_id != device || readback.device_seq != self.draft.device_seq {
            return Err(SyncError::ShardNotConfirmed(device.clone()));
        }

        self.state.observed_device_seqs.extend(
            self.remotes
                .into_iter()
                .map(|(device, manifest)| (device, manifest.device_seq)),
        );
        self.state
            .observed_device_seqs
            .insert(device.clone(), readback.device_seq);
        let mut deferred = self.deferred;
        deferred.extend(view.conflicts.keys().cloned());
        self.state.advance_base(
            view.items.iter().map(|(key, version)| (key, &version.data)),
            &deferred,
        );
        self.state
            .base_item_vvs
            .retain(|key, _| deferred.contains(key));
        self.state.base_item_vvs.extend(
            view.items
                .iter()
                .filter(|(key, _)| !deferred.contains(*key))
                .map(|(key, version)| (key.clone(), version.item_vv.clone())),
        );
        Ok(view)
    }

    fn all_items(&self) -> impl Iterator<Item = &ShardItem> {
        std::iter::once(&self.draft)
            .chain(self.remotes.values())
            .flat_map(|manifest| &manifest.items)
    }

    fn candidates(&self, key: &ItemKey) -> Vec<&ItemVersionSnapshot> {
        maxima(
            self.all_items()
                .filter(|item| &item.item_key == key)
                .flat_map(|item| std::iter::once(&item.primary).chain(&item.unresolved_siblings))
                .collect(),
        )
    }

    pub(crate) fn covered_local_data(
        &self,
        key: &ItemKey,
        resolved: &ItemVersionSnapshot,
    ) -> Option<&ItemData> {
        let local = &self
            .draft
            .items
            .iter()
            .find(|item| &item.item_key == key)?
            .primary;
        dominates(&resolved.item_vv, &local.item_vv).then_some(&local.data)
    }

    pub(crate) fn snapshots(&self, key: &ItemKey) -> Vec<ItemVersionSnapshot> {
        self.candidates(key).into_iter().cloned().collect()
    }

    fn stage_edit(&mut self, key: &ItemKey, edit: ItemEdit<'_>) -> Result<ItemData> {
        match edit {
            ItemEdit::Put {
                plaintext,
                updated_at_unix,
            } => self
                .staged
                .stage(self.cipher, key, plaintext, updated_at_unix),
            ItemEdit::Delete {
                updated_at_unix,
                deleted_at_unix,
            } => Ok(ItemData::tombstone(updated_at_unix, deleted_at_unix)),
        }
    }

    fn put_item(&mut self, item: ShardItem) {
        if let Some(old) = self
            .draft
            .items
            .iter_mut()
            .find(|old| old.item_key == item.item_key)
        {
            *old = item;
        } else {
            self.draft.items.push(item);
        }
    }
}

fn bump(vv: &mut ItemVector, device: &DeviceId) -> Result<()> {
    let counter = vv.entry(device.clone()).or_default();
    *counter = counter
        .checked_add(1)
        .ok_or(SyncError::Invalid("条目版本向量溢出"))?;
    Ok(())
}

fn counter(vv: &ItemVector, device: &DeviceId) -> u64 {
    vv.get(device).copied().unwrap_or(0)
}

fn maxima(candidates: Vec<&ItemVersionSnapshot>) -> Vec<&ItemVersionSnapshot> {
    let mut maximal = Vec::new();
    for &candidate in &candidates {
        if !maximal.contains(&candidate)
            && !candidates
                .iter()
                .any(|other| dominates(&other.item_vv, &candidate.item_vv))
        {
            maximal.push(candidate);
        }
    }
    maximal
}

fn dominates(a: &ItemVector, b: &ItemVector) -> bool {
    a != b
        && b.iter()
            .all(|(device, counter)| a.get(device).is_some_and(|known| known >= counter))
}

fn is_conflict(candidates: &[&ItemVersionSnapshot]) -> bool {
    candidates.first().is_some_and(|first| {
        candidates
            .iter()
            .any(|other| !first.data.same_value(&other.data))
    })
}
