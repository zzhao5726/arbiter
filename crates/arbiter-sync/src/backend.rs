//! 密文存储接口。基线和条目合并不由传输后端管理。

mod archive;
mod git;
mod http;

pub(crate) use archive::atomic_file;
pub use archive::{ArchiveImport, LocalArchiveBackend};
pub use git::GitRepoBackend;
pub use http::{S3Backend, S3Credentials, WebDavAuth, WebDavBackend};

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use crate::manifest::{DeviceId, Sha256Hex};

pub type Result<T> = std::result::Result<T, SyncError>;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("远端不支持强条件写：请更换服务端或显式使用设备分片模式")]
    WeakPreconditionUnsupported,
    #[error("远端版本已变化，必须重新拉取合并")]
    PreconditionFailed,
    #[error("后端或本地同步状态不支持此模式")]
    UnsupportedMode,
    #[error("分片缺失、回退或写后回读不一致：{0}")]
    ShardNotConfirmed(DeviceId),
    #[error("条目存在未决冲突，必须显式裁决：{0}")]
    ResolutionRequired(String),
    #[error("同步期间本机条目已改变，请重试：{0}")]
    LocalChanged(String),
    #[error("同步数据无效：{0}")]
    Invalid(&'static str),
    #[error("同步对象缺失：{0}")]
    MissingBlob(Sha256Hex),
    #[error("HTTP {method} 返回 {status}")]
    HttpStatus { method: &'static str, status: u16 },
    #[error("HTTP 传输失败：{0}")]
    Http(#[source] reqwest::Error),
    #[error("Git {operation} 失败 ({status})：{stderr}")]
    Git {
        operation: &'static str,
        status: std::process::ExitStatus,
        stderr: String,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Envelope(#[from] crate::envelope::EnvelopeError),
    #[error(transparent)]
    Payload(#[from] crate::filter::PayloadError),
}

impl From<reqwest::Error> for SyncError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

/// 后端专用的不透明修订号：强 ETag、Git 提交或归档摘要。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Revision(pub String);

pub struct RemoteManifest {
    pub revision: Revision,
    pub encrypted: Vec<u8>,
}

/// `referenced` 包含清单的全部密文地址（包括未决候选），`staged` 是本轮准备的密文。
pub struct BlobWrites<'a> {
    pub referenced: &'a BTreeSet<Sha256Hex>,
    pub staged: &'a BTreeMap<Sha256Hex, Vec<u8>>,
}

/// 同步阻塞 I/O；调用方应在后台执行。每个设备 ID 的分片只能有一个写者。
pub trait SyncBackend {
    fn read_blob(&mut self, id: &Sha256Hex) -> Result<Option<Vec<u8>>>;

    fn read_manifest(&mut self) -> Result<Option<RemoteManifest>>;

    /// `None` 只允许首次创建。仅在远端确认条件提交成功后返回 `Ok`。
    fn commit_manifest(
        &mut self,
        expected: Option<&Revision>,
        encrypted: &[u8],
        blobs: BlobWrites<'_>,
    ) -> Result<Revision>;

    fn list_shards(&mut self) -> Result<Vec<DeviceId>> {
        Err(SyncError::UnsupportedMode)
    }
    fn read_shard(&mut self, _device: &DeviceId) -> Result<Option<Vec<u8>>> {
        Err(SyncError::UnsupportedMode)
    }
    fn write_shard(
        &mut self,
        _self_device: &DeviceId,
        _encrypted: &[u8],
        _blobs: BlobWrites<'_>,
    ) -> Result<()> {
        Err(SyncError::UnsupportedMode)
    }
}

pub(super) const MANIFEST: &str = "manifest.json";

pub(super) fn blob_path(id: &Sha256Hex) -> String {
    format!("blobs/{id}.enc")
}

pub(super) fn shard_path(device: &DeviceId) -> String {
    format!("manifests/{device}.json")
}
