//! 清单模型与加密载荷。明文哈希用于比较，独立的密文哈希用于不可变寻址。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::backend::{Result, SyncBackend, SyncError};
use crate::envelope::{CryptoEnvelope, E2eeCipher, item_sha256_hex};
use crate::filter::{classify_rel, prepare_payload};

macro_rules! validated_string {
    ($name:ident, $valid:expr, $why:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self> {
                Self::try_from(value.into())
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl TryFrom<String> for $name {
            type Error = SyncError;
            fn try_from(value: String) -> Result<Self> {
                if ($valid)(&value) {
                    Ok(Self(value))
                } else {
                    Err(SyncError::Invalid($why))
                }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

validated_string!(
    Sha256Hex,
    |s: &str| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
    "非法 SHA-256"
);
validated_string!(
    DeviceId,
    |s: &str| !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'-' | b'_')),
    "非法设备 ID"
);
validated_string!(
    ItemKey,
    |s: &str| !s.starts_with("./") && classify_rel(s).is_include(),
    "条目不在同步白名单"
);

impl DeviceId {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl Sha256Hex {
    pub fn of(bytes: &[u8]) -> Self {
        Self(item_sha256_hex(bytes))
    }

    pub(crate) fn verify(&self, bytes: &[u8]) -> Result<()> {
        if *self == Self::of(bytes) {
            Ok(())
        } else {
            Err(SyncError::Invalid("密文 SHA-256 不匹配"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemData {
    pub sha256: Option<Sha256Hex>,
    pub blob_sha256: Option<Sha256Hex>,
    pub updated_at_unix: u64,
    pub deleted_at_unix: Option<u64>,
}

impl ItemData {
    pub fn tombstone(updated_at_unix: u64, deleted_at_unix: u64) -> Self {
        Self {
            sha256: None,
            blob_sha256: None,
            updated_at_unix,
            deleted_at_unix: Some(deleted_at_unix),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match (&self.sha256, &self.blob_sha256, self.deleted_at_unix) {
            (Some(_), Some(_), _) | (None, None, Some(_)) => Ok(()),
            _ => Err(SyncError::Invalid("条目载荷引用不完整")),
        }
    }

    pub(crate) fn same_value(&self, other: &Self) -> bool {
        self.sha256 == other.sha256
            && self.deleted_at_unix.is_some() == other.deleted_at_unix.is_some()
    }

    /// 读取并验证条目；只返回经 10.1 导入侧过滤后的内容，不写本地资产。
    pub fn open(
        &self,
        backend: &mut dyn SyncBackend,
        cipher: &E2eeCipher,
        key: &ItemKey,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let Some(id) = &self.blob_sha256 else {
            self.validate()?;
            return Ok(None);
        };
        let bytes = backend
            .read_blob(id)?
            .ok_or_else(|| SyncError::MissingBlob(id.clone()))?;
        self.open_blob(cipher, key, &bytes).map(Some)
    }

    pub(crate) fn open_blob(
        &self,
        cipher: &E2eeCipher,
        key: &ItemKey,
        bytes: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        self.blob_sha256
            .as_ref()
            .ok_or(SyncError::Invalid("缺少密文地址"))?
            .verify(bytes)?;
        let envelope: CryptoEnvelope = serde_json::from_slice(bytes)?;
        if self.sha256.as_ref().map(Sha256Hex::as_str) != Some(&envelope.item_sha256)
            || self.updated_at_unix != envelope.updated_at_unix
        {
            return Err(SyncError::Invalid("信封与清单条目不匹配"));
        }
        let plaintext = Zeroizing::new(cipher.decrypt(&envelope)?);
        match prepare_payload(Path::new(key.as_str()), &plaintext)? {
            std::borrow::Cow::Borrowed(_) => Ok(plaintext),
            std::borrow::Cow::Owned(filtered) => Ok(Zeroizing::new(filtered)),
        }
    }
}

/// 本次事务的候选密文；只会上传最终清单中仍被引用的对象。
#[derive(Default)]
pub struct StagedBlobs(pub(crate) BTreeMap<Sha256Hex, Vec<u8>>);

impl StagedBlobs {
    pub fn stage(
        &mut self,
        cipher: &E2eeCipher,
        key: &ItemKey,
        plaintext: &[u8],
        updated_at_unix: u64,
    ) -> Result<ItemData> {
        let payload =
            Zeroizing::new(prepare_payload(Path::new(key.as_str()), plaintext)?.into_owned());
        let envelope = cipher.encrypt(&payload, updated_at_unix)?;
        let bytes = serde_json::to_vec(&envelope)?;
        let blob_sha256 = Sha256Hex::of(&bytes);
        let sha256 = Sha256Hex(envelope.item_sha256);
        self.0.insert(blob_sha256.clone(), bytes);
        Ok(ItemData {
            sha256: Some(sha256),
            blob_sha256: Some(blob_sha256),
            updated_at_unix,
            deleted_at_unix: None,
        })
    }
}

pub type ItemVector = BTreeMap<DeviceId, u64>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemVersionSnapshot {
    #[serde(flatten)]
    pub data: ItemData,
    pub item_vv: ItemVector,
}

impl ItemVersionSnapshot {
    fn validate(&self) -> Result<()> {
        self.data.validate()?;
        if self.item_vv.is_empty() || self.item_vv.values().any(|&counter| counter == 0) {
            return Err(SyncError::Invalid("非法条目版本向量"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShardItem {
    pub item_key: ItemKey,
    #[serde(flatten)]
    pub primary: ItemVersionSnapshot,
    pub unresolved_siblings: Vec<ItemVersionSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceManifest {
    pub device_id: DeviceId,
    pub device_seq: u64,
    pub tombstone_gc_before: Option<u64>,
    pub items: Vec<ShardItem>,
}

impl DeviceManifest {
    pub(crate) fn validate(&self, device: &DeviceId) -> Result<()> {
        if &self.device_id != device || self.device_seq == 0 {
            return Err(SyncError::ShardNotConfirmed(device.clone()));
        }
        let mut keys = BTreeSet::new();
        for item in &self.items {
            if !keys.insert(&item.item_key) {
                return Err(SyncError::Invalid("分片条目键重复"));
            }
            item.primary.validate()?;
            for sibling in &item.unresolved_siblings {
                sibling.validate()?;
            }
        }
        Ok(())
    }

    pub(crate) fn references(&self) -> BTreeSet<Sha256Hex> {
        self.items
            .iter()
            .flat_map(|item| std::iter::once(&item.primary).chain(&item.unresolved_siblings))
            .filter_map(|version| version.data.blob_sha256.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SingleManifest {
    pub tombstone_gc_before: Option<u64>,
    pub items: BTreeMap<ItemKey, ItemData>,
}

impl SingleManifest {
    pub(crate) fn validate(&self) -> Result<()> {
        self.items.values().try_for_each(ItemData::validate)
    }

    pub(crate) fn references(&self) -> BTreeSet<Sha256Hex> {
        self.items
            .values()
            .filter_map(|item| item.blob_sha256.clone())
            .collect()
    }
}

pub(crate) fn seal<T: Serialize>(cipher: &E2eeCipher, manifest: &T, now: u64) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&cipher.encrypt_json(manifest, now)?)?)
}

pub(crate) fn unseal<T: serde::de::DeserializeOwned>(
    cipher: &E2eeCipher,
    bytes: &[u8],
) -> Result<T> {
    Ok(cipher.decrypt_json(&serde_json::from_slice(bytes)?)?)
}
