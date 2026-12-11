use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use arbiter_workspace::gateway_credentials;
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use crate::backend::{Result, SyncError, atomic_file};
use crate::filter::{
    ExcludeReason, PayloadError, WHITELIST_FILES, classify_rel, is_private_field, prepare_payload,
};
use crate::manifest::{ItemKey, Sha256Hex};
use crate::memory::{self, TombstoneIndex};
use crate::merge::{LocalChange, LocalSnapshot, LocalValue};

const DIRECTORY_ROOTS: &[&str] = &[
    "providers",
    "library/instructions",
    "library/rules",
    "library/skills",
    "library/memories/global",
    "library/memories/project",
    "library/memories/agent",
];

pub(super) struct Capture {
    pub snapshot: LocalSnapshot,
    pub skipped: usize,
    hashes: BTreeMap<ItemKey, Sha256Hex>,
    index: TombstoneIndex,
}

impl Capture {
    pub fn read(home: &Path, now: u64) -> Result<Self> {
        let mut keys = WHITELIST_FILES
            .iter()
            .map(|key| (*key).to_owned())
            .collect::<BTreeSet<_>>();
        keys.insert(memory::INDEX.to_owned());
        for root in DIRECTORY_ROOTS {
            collect(home, root, &mut keys)?;
        }
        let mut result = Self {
            snapshot: LocalSnapshot::default(),
            skipped: 0,
            hashes: BTreeMap::new(),
            index: TombstoneIndex::default(),
        };
        for key in keys {
            let key = ItemKey::new(key)?;
            let Some(raw) = read(home, key.as_str())? else {
                continue;
            };
            result.hashes.insert(key.clone(), Sha256Hex::of(&raw));
            if key.as_str() == memory::INDEX {
                result.index = serde_json::from_slice(&raw)?;
                result.snapshot.set_tombstones(result.index.clone());
                continue;
            }
            match prepare_payload(Path::new(key.as_str()), &raw) {
                Ok(filtered) => {
                    let empty = filtered == b"{}".as_slice() || filtered.is_empty();
                    if empty && restore_private(key.as_str(), Some(&raw), None)?.is_some() {
                        result.snapshot.protect_local_only(key);
                        result.skipped += 1;
                    } else {
                        result.snapshot.insert_filtered(
                            key,
                            Zeroizing::new(filtered.into_owned()),
                            now,
                        )?;
                    }
                }
                Err(PayloadError::Excluded(ExcludeReason::MachinePrivatePath)) => {
                    result.snapshot.protect_local_only(key);
                    result.skipped += 1;
                }
                Err(PayloadError::InvalidContent(reason))
                    if key.as_str().starts_with("library/skills/")
                        && matches!(reason, "要求 UTF-8" | "不允许二进制载荷") =>
                {
                    result.snapshot.protect_local_only(key);
                    result.skipped += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(result)
    }

    pub fn apply(
        &self,
        home: &Path,
        changes: Vec<LocalChange>,
        index: &TombstoneIndex,
    ) -> Result<usize> {
        let index_changed = self.index != *index;
        let memory_changed = changes
            .iter()
            .any(|change| change.key.as_str().starts_with("library/memories/"));
        let _lock = if index_changed || memory_changed {
            let dir = destination(home, "library/memories/.memory.lock")?;
            fs::create_dir_all(dir.parent().expect("Memory lock has parent"))?;
            let lock = super::open_lock(&dir)?;
            lock.lock()?;
            Some(lock)
        } else {
            None
        };
        let credentials_lock = changes
            .iter()
            .any(|change| change.key.as_str() == gateway_credentials::RELATIVE_PATH)
            .then(|| gateway_credentials::lock(home))
            .transpose()?;
        let mut pending = Vec::with_capacity(changes.len());
        for change in changes {
            let raw = self.verify(home, &change.key)?;
            let path = destination(home, change.key.as_str())?;
            let output = match change.value {
                LocalValue::Put(bytes) => Some(
                    restore_private(
                        change.key.as_str(),
                        raw.as_deref().map(Vec::as_slice),
                        Some(&bytes),
                    )?
                    .unwrap_or(bytes),
                ),
                LocalValue::Delete => {
                    restore_private(change.key.as_str(), raw.as_deref().map(Vec::as_slice), None)?
                }
                LocalValue::MemoryDeleted(marker) => {
                    let Some(raw) = raw else {
                        continue;
                    };
                    Some(Zeroizing::new(memory::soft_delete(
                        &change.key,
                        &raw,
                        marker,
                    )?))
                }
            };
            let output = if change.key.as_str() == gateway_credentials::RELATIVE_PATH {
                let lock = credentials_lock.as_ref().expect("凭据写入持有锁");
                output
                    .as_deref()
                    .map(|bytes| lock.seal(bytes))
                    .transpose()?
                    .map(Zeroizing::new)
            } else {
                output
            };
            if change.key.as_str() == gateway_credentials::CONFIG_PATH
                && output.is_some()
                && credentials_lock.is_none()
            {
                gateway_credentials::ensure_directory(home)?;
            }
            pending.push((change.key, path, output));
        }
        let index_path = if index_changed {
            self.verify(home, &ItemKey::new(memory::INDEX)?)?;
            Some(destination(home, memory::INDEX)?)
        } else {
            None
        };
        for (key, path, content) in &pending {
            self.verify(home, key)?;
            if let Some(content) = content {
                fs::create_dir_all(path.parent().expect("目标文件有父目录"))?;
                atomic_file(path, |file| {
                    file.write_all(content)?;
                    Ok(())
                })?;
            } else {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        if let Some(path) = index_path {
            super::write_json(&path, index)?;
        }
        Ok(pending.len() + usize::from(index_changed))
    }

    fn verify(&self, home: &Path, key: &ItemKey) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let actual = read(home, key.as_str())?;
        if self.hashes.get(key) != actual.as_ref().map(|bytes| Sha256Hex::of(bytes)).as_ref() {
            return Err(SyncError::LocalChanged(key.as_str().to_owned()));
        }
        Ok(actual)
    }
}

fn collect(home: &Path, relative: &str, keys: &mut BTreeSet<String>) -> Result<()> {
    let dir = destination(home, relative)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| SyncError::Invalid("同步资产文件名不是 UTF-8"))?;
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{relative}/{name}");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            // 跳过独立工具缓存、Git 元数据与同名运行目录。
            if !matches!(name.as_str(), "cache" | "logs" | "history") {
                collect(home, &path, keys)?;
            }
        } else if classify_rel(&path).is_include() {
            keys.insert(path);
        }
    }
    Ok(())
}

fn destination(home: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = home.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', ':']) {
            return Err(SyncError::Invalid("同步路径不是安全相对路径"));
        }
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_symlink() => {
                return Err(SyncError::Invalid("拒绝同步符号链接"));
            }
            Ok(metadata) if parts.peek().is_some() && !metadata.is_dir() => {
                return Err(SyncError::Invalid("同步目标父级不是目录"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(path)
}

pub(super) fn read(home: &Path, relative: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let path = destination(home, relative)?;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Err(SyncError::Invalid("同步资产不是常规文件"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(SyncError::Invalid("拒绝同步硬链接"));
        }
    }
    let bytes = Zeroizing::new(fs::read(path)?);
    if relative == gateway_credentials::RELATIVE_PATH {
        return Ok(Some(gateway_credentials::open(home, &bytes)?));
    }
    Ok(Some(bytes))
}

fn restore_private(
    path: &str,
    local: Option<&[u8]>,
    incoming: Option<&[u8]>,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    if path == gateway_credentials::RELATIVE_PATH {
        return Ok(None);
    }
    let Some(local) = local else {
        return Ok(None);
    };
    if path.ends_with(".json") {
        let Value::Object(local) = serde_json::from_slice(local)? else {
            return Ok(None);
        };
        let mut result = match incoming.map(serde_json::from_slice).transpose()? {
            Some(Value::Object(value)) => value,
            Some(_) => return Ok(None),
            None => Map::new(),
        };
        merge_json(&local, &mut result, incoming.is_none());
        if result.is_empty() && incoming.is_none() {
            return Ok(None);
        }
        return Ok(Some(Zeroizing::new(serde_json::to_vec(&result)?)));
    }
    if path.ends_with(".toml") {
        let parse = |bytes: &[u8]| -> Result<toml::Table> {
            let text =
                std::str::from_utf8(bytes).map_err(|_| SyncError::Invalid("TOML 不是 UTF-8"))?;
            toml::from_str(text).map_err(|_| SyncError::Invalid("TOML 配置无效"))
        };
        let local = parse(local)?;
        let mut result = incoming.map(parse).transpose()?.unwrap_or_default();
        merge_toml(&local, &mut result, incoming.is_none());
        if result.is_empty() && incoming.is_none() {
            return Ok(None);
        }
        let rendered =
            toml::to_string(&result).map_err(|_| SyncError::Invalid("无法写回本机 TOML 字段"))?;
        return Ok(Some(Zeroizing::new(rendered.into_bytes())));
    }
    Ok(None)
}

fn merge_json(local: &Map<String, Value>, target: &mut Map<String, Value>, private_only: bool) {
    for (key, value) in local {
        if is_private_field(key) {
            target.insert(key.clone(), value.clone());
        } else if let Value::Object(local) = value {
            if let Some(Value::Object(target)) = target.get_mut(key) {
                merge_json(local, target, false);
            } else if private_only {
                let mut private = Map::new();
                merge_json(local, &mut private, true);
                if !private.is_empty() {
                    target.insert(key.clone(), Value::Object(private));
                }
            }
        } else if let Value::Array(local_items) = value
            && let Some(Value::Array(items)) = target.get_mut(key)
        {
            for (position, item) in items.iter_mut().enumerate() {
                let Some(item) = item.as_object_mut() else {
                    continue;
                };
                let matching = ["id", "name"]
                    .iter()
                    .find_map(|field| item.get(*field).map(|id| (*field, id)));
                let original = if let Some((field, id)) = matching {
                    local_items
                        .iter()
                        .filter_map(Value::as_object)
                        .find(|item| item.get(field) == Some(id))
                } else {
                    local_items.get(position).and_then(Value::as_object)
                };
                if let Some(original) = original {
                    merge_json(original, item, false);
                }
            }
        }
    }
}

fn merge_toml(local: &toml::Table, target: &mut toml::Table, private_only: bool) {
    for (key, value) in local {
        if is_private_field(key) {
            target.insert(key.clone(), value.clone());
        } else if let toml::Value::Table(local) = value {
            if let Some(toml::Value::Table(target)) = target.get_mut(key) {
                merge_toml(local, target, false);
            } else if private_only {
                let mut private = toml::Table::new();
                merge_toml(local, &mut private, true);
                if !private.is_empty() {
                    target.insert(key.clone(), toml::Value::Table(private));
                }
            }
        }
    }
}
