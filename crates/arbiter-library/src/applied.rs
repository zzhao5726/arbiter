//! 按物理路径聚合归属，按逻辑条目记录授权（不能用路径级 owners 代替）。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::layout::physical_path;

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn file_sha256(path: &Path) -> io::Result<String> {
    Ok(sha256_hex(&std::fs::read(path)?))
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn normalize_target_path(path: &Path) -> io::Result<PathBuf> {
    physical_path(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedKind {
    Fence,
    ConfigKey,
    Directory,
    File,
    Symlink,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppliedScope {
    Global,
    Project(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedItem {
    pub requested_name: String,
    pub name: String,
    pub owners: BTreeSet<String>,
    pub targets: BTreeSet<String>,
    pub content_hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedEntry {
    pub target_path: PathBuf,
    pub scope: AppliedScope,
    pub kind: ManagedKind,
    pub owners: BTreeSet<String>,
    /// 仅同步创建的文件才可在最后一项撤出后删除空壳。
    pub created_by_sync: bool,
    /// key = 资源条目稳定 ID；多个 Fence 条目共用物理文件中的一个围栏。
    pub items: BTreeMap<String, AppliedItem>,
    /// 文件字节或确定性目录清单的 SHA-256。
    pub content_hash: String,
    /// 适配器的可逆补丁账本（例如仅由同步创建的配置父节点）。不保存配置载荷。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub adapter_state: BTreeSet<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedManifest {
    pub version: u32,
    pub updated_at: u64,
    pub entries: BTreeMap<PathBuf, AppliedEntry>,
}

const VERSION: u32 = 2;

impl Default for AppliedManifest {
    fn default() -> Self {
        Self {
            version: VERSION,
            updated_at: 0,
            entries: BTreeMap::new(),
        }
    }
}

impl AppliedManifest {
    pub fn load(path: &Path) -> io::Result<Self> {
        let invalid = |msg| io::Error::new(io::ErrorKind::InvalidData, msg);
        let raw = match std::fs::read(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let manifest: Self = serde_json::from_slice(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if manifest.version != VERSION {
            return Err(invalid("unsupported library_applied.json version"));
        }
        for (path, entry) in &manifest.entries {
            // 不把已记录的路径静默改绑到新 symlink 指向的文件。
            if !path.is_absolute()
                || path != &entry.target_path
                || entry.items.is_empty()
                || entry
                    .items
                    .values()
                    .any(|item| item.owners.is_empty() || !item.owners.is_subset(&item.targets))
                || entry.owners
                    != entry
                        .items
                        .values()
                        .flat_map(|it| it.owners.iter().cloned())
                        .collect()
                || entry
                    .items
                    .values()
                    .map(|it| &it.name)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != entry.items.len()
            {
                return Err(invalid("invalid library_applied.json target or ownership"));
            }
        }
        Ok(manifest)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        arbiter_workspace::atomic_write_bytes(path, &json, true).map_err(io::Error::other)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    Fence,
    ConfigKey,
    McpServerKey,
    SkillDirectory,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictItem {
    pub target_path: PathBuf,
    pub item_id: String,
    pub name: String,
    pub kind: ConflictKind,
    pub existing_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDecision {
    Skip,
    BackupAndTakeover,
    /// 以新名称写入资源条目，保留原有同名项。
    Rename {
        new_name: String,
    },
}
