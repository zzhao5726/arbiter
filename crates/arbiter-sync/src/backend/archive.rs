use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{BlobWrites, RemoteManifest, Result, Revision, SyncBackend, SyncError};
use crate::envelope::{CryptoEnvelope, E2eeCipher};
use crate::manifest::{ItemKey, Sha256Hex, SingleManifest};

const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;

/// 自包含的 gzip 包：通过 [`crate::sync::push_strong`] 导出加密清单和条目。
pub struct LocalArchiveBackend {
    path: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    version: u32,
    manifest: String,
    blobs: BTreeMap<Sha256Hex, String>,
}

pub struct ArchiveImport {
    pub manifest: SingleManifest,
    /// 只返回校验、认证和过滤均成功的内容。调用方把它交给条目级合并器。
    pub contents: BTreeMap<ItemKey, Zeroizing<Vec<u8>>>,
}

impl LocalArchiveBackend {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 不落地解压，也不覆盖用户设置。整个包校验成功后才返回合并输入。
    pub fn import(&self, password: impl AsRef<[u8]>) -> Result<ArchiveImport> {
        let archive = self.load()?.ok_or(SyncError::Invalid("归档不存在"))?;
        let envelope: CryptoEnvelope = serde_json::from_str(&archive.manifest)?;
        let cipher = E2eeCipher::derive(password, envelope.salt()?)?;
        let manifest: SingleManifest = cipher.decrypt_json(&envelope)?;
        manifest.validate()?;
        if !manifest.references().iter().eq(archive.blobs.keys()) {
            return Err(SyncError::Invalid("归档密文与清单不一致"));
        }
        let mut contents = BTreeMap::new();
        for (key, item) in &manifest.items {
            if let Some(id) = &item.blob_sha256 {
                contents.insert(
                    key.clone(),
                    item.open_blob(&cipher, key, archive.blobs[id].as_bytes())?,
                );
            }
        }
        Ok(ArchiveImport { manifest, contents })
    }

    fn load(&self) -> Result<Option<Archive>> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let mut decoded = Vec::new();
        MultiGzDecoder::new(file)
            .take(MAX_ARCHIVE + 1)
            .read_to_end(&mut decoded)?;
        if decoded.len() as u64 > MAX_ARCHIVE {
            return Err(SyncError::Invalid("归档超出大小限制"));
        }
        let archive: Archive = serde_json::from_slice(&decoded)?;
        if archive.version != 1 {
            return Err(SyncError::Invalid("归档版本不支持"));
        }
        Ok(Some(archive))
    }

    fn lock(&self) -> Result<File> {
        let mut lock_path = self.path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock()?;
        Ok(lock)
    }
}

impl SyncBackend for LocalArchiveBackend {
    fn read_blob(&mut self, id: &Sha256Hex) -> Result<Option<Vec<u8>>> {
        Ok(self
            .load()?
            .and_then(|mut archive| archive.blobs.remove(id).map(String::into_bytes)))
    }

    fn read_manifest(&mut self) -> Result<Option<RemoteManifest>> {
        Ok(self.load()?.map(|archive| RemoteManifest {
            revision: revision(archive.manifest.as_bytes()),
            encrypted: archive.manifest.into_bytes(),
        }))
    }

    fn commit_manifest(
        &mut self,
        expected: Option<&Revision>,
        encrypted: &[u8],
        blobs: BlobWrites<'_>,
    ) -> Result<Revision> {
        let _lock = self.lock()?;
        let previous = self.load()?;
        if previous
            .as_ref()
            .map(|archive| revision(archive.manifest.as_bytes()))
            .as_ref()
            != expected
        {
            return Err(SyncError::PreconditionFailed);
        }
        let mut old_blobs = previous.map(|archive| archive.blobs).unwrap_or_default();
        let mut records = BTreeMap::new();
        for id in blobs.referenced {
            let record = match old_blobs.remove(id) {
                Some(record) => record,
                None => as_json(
                    blobs
                        .staged
                        .get(id)
                        .ok_or_else(|| SyncError::MissingBlob(id.clone()))?,
                )?
                .to_owned(),
            };
            id.verify(record.as_bytes())?;
            records.insert(id.clone(), record);
        }
        let archive = Archive {
            version: 1,
            manifest: as_json(encrypted)?.to_owned(),
            blobs: records,
        };
        let bytes = serde_json::to_vec(&archive)?;
        if bytes.len() as u64 > MAX_ARCHIVE {
            return Err(SyncError::Invalid("归档超出大小限制"));
        }
        atomic_file(&self.path, |file| {
            let mut encoder = GzEncoder::new(file, Compression::default());
            encoder.write_all(&bytes)?;
            encoder.finish()?;
            Ok(())
        })?;
        Ok(revision(encrypted))
    }
}

fn revision(bytes: &[u8]) -> Revision {
    Revision(Sha256Hex::of(bytes).to_string())
}

fn as_json(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| SyncError::Invalid("密文信封不是 UTF-8"))
}

pub(crate) fn atomic_file(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}
