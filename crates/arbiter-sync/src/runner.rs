mod local;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::backend::{
    GitRepoBackend, LocalArchiveBackend, Result, S3Backend, S3Credentials, SyncBackend, SyncError,
    WebDavAuth, WebDavBackend, atomic_file,
};
use crate::envelope::{CryptoEnvelope, E2eeCipher};
use crate::manifest::{DeviceId, ItemKey, Sha256Hex};
use crate::merge::{
    ConflictDecision, ConflictId, MergeOptions, ResolutionStatus, SyncConflictEntry,
    reconcile_sharded, reconcile_strong,
};
use crate::sync::{SyncMode, SyncState};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncSettings {
    pub target: Option<SyncTarget>,
    pub mode: SyncMode,
    pub interval_minutes: Option<u64>,
    pub auto_apply: bool,
    pub remember_password: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SyncTarget {
    Git {
        remote: String,
        branch: String,
    },
    WebDav {
        collection: String,
        username: Option<String>,
    },
    S3 {
        endpoint: String,
        bucket: String,
        prefix: String,
        region: String,
        access_key_id: String,
    },
    LocalArchive {
        path: PathBuf,
    },
}

pub struct SyncCredentials<'a> {
    pub password: &'a str,
    pub backend_secret: Option<&'a str>,
    pub session_token: Option<&'a str>,
}

pub struct SyncRun {
    pub applied: usize,
    pub conflicts: Vec<SyncConflictEntry>,
    pub resolutions: BTreeMap<ItemKey, ResolutionStatus>,
    pub skipped_local: usize,
}

impl SyncSettings {
    pub fn load(home: &Path) -> Result<Self> {
        Ok(read_optional(&home.join("sync/config.json"))?.unwrap_or_default())
    }

    pub fn validate(&self) -> Result<()> {
        if self.interval_minutes == Some(0) {
            return Err(SyncError::Invalid("同步周期必须大于零"));
        }
        Ok(())
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        self.validate()?;
        let dir = home.join("sync");
        fs::create_dir_all(&dir)?;
        write_json(&dir.join("config.json"), self)
    }
}

impl SyncTarget {
    fn backend(
        &self,
        home: &Path,
        credentials: &SyncCredentials<'_>,
        mode: SyncMode,
    ) -> Result<Box<dyn SyncBackend>> {
        Ok(match self {
            Self::Git { remote, branch } => {
                if mode != SyncMode::StrongCasSingleManifest {
                    return Err(SyncError::UnsupportedMode);
                }
                Box::new(GitRepoBackend::new(remote, branch)?)
            }
            Self::WebDav {
                collection,
                username,
            } => {
                let auth = match (username, credentials.backend_secret) {
                    (Some(username), Some(password)) => WebDavAuth::Basic {
                        username: username.clone(),
                        password: Zeroizing::new(password.to_owned()),
                    },
                    (None, Some(token)) => WebDavAuth::Bearer(Zeroizing::new(token.to_owned())),
                    (None, None) => WebDavAuth::Anonymous,
                    (Some(_), None) => return Err(SyncError::Invalid("WebDAV 缺少密码")),
                };
                Box::new(WebDavBackend::new(collection, auth)?)
            }
            Self::S3 {
                endpoint,
                bucket,
                prefix,
                region,
                access_key_id,
            } => {
                let secret = credentials
                    .backend_secret
                    .ok_or(SyncError::Invalid("S3 缺少密钥"))?;
                Box::new(S3Backend::new(
                    endpoint,
                    bucket,
                    prefix,
                    region,
                    S3Credentials {
                        access_key_id: access_key_id.clone(),
                        secret_access_key: Zeroizing::new(secret.to_owned()),
                        session_token: credentials
                            .session_token
                            .map(|token| Zeroizing::new(token.to_owned())),
                    },
                )?)
            }
            Self::LocalArchive { path } => {
                if mode != SyncMode::StrongCasSingleManifest {
                    return Err(SyncError::UnsupportedMode);
                }
                let path = arbiter_library::physical_path(path)?;
                if path.starts_with(home) {
                    return Err(SyncError::Invalid(
                        "同步归档必须保存在 Arbiter 数据目录之外",
                    ));
                }
                Box::new(LocalArchiveBackend::new(path))
            }
        })
    }
}

#[derive(Serialize, Deserialize)]
struct DeviceSettings {
    device_id: DeviceId,
    salt: [u8; 16],
}

impl DeviceSettings {
    fn load(path: &Path) -> Result<Self> {
        if let Some(settings) = read_optional(path)? {
            return Ok(settings);
        }
        let settings = Self {
            device_id: DeviceId::generate(),
            salt: E2eeCipher::generate_salt(),
        };
        // 分片写入前持久化 ID，避免崩溃重试从另一个设备身份覆盖基线。
        write_json(path, &settings)?;
        Ok(settings)
    }
}

/// 阻塞同步入口。调用方应在后台执行，并在成功后按偏好触发资源库 Apply。
pub fn run_sync(
    home: &Path,
    settings: &SyncSettings,
    credentials: SyncCredentials<'_>,
    decisions: &BTreeMap<ConflictId, ConflictDecision<'_>>,
) -> Result<SyncRun> {
    if credentials.password.is_empty() {
        return Err(SyncError::Invalid("同步主密码不能为空"));
    }
    let target = settings
        .target
        .as_ref()
        .ok_or(SyncError::Invalid("尚未配置同步目标"))?;
    let home = home.canonicalize()?;
    let sync_dir = home.join("sync");
    fs::create_dir_all(&sync_dir)?;
    let lock = open_lock(&sync_dir.join(".sync.lock"))?;
    lock.lock()?;
    let target_id = Sha256Hex::of(&serde_json::to_vec(&(target, settings.mode))?);
    let dir = sync_dir.join("targets").join(target_id.as_str());
    fs::create_dir_all(&dir)?;
    let device = DeviceSettings::load(&dir.join("device.json"))?;
    let state_path = dir.join("state.json");
    let state = SyncState::load(&state_path, settings.mode)?;
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    let local = local::Capture::read(&home, now)?;
    let mut backend = target.backend(&home, &credentials, settings.mode)?;
    let options = MergeOptions {
        home: &home,
        now_unix: now,
        decisions,
    };
    let outcome = match settings.mode {
        SyncMode::StrongCasSingleManifest => {
            let remote = backend.read_manifest()?;
            let salt = remote.as_ref().map_or(Ok(device.salt), |manifest| {
                serde_json::from_slice::<CryptoEnvelope>(&manifest.encrypted)?
                    .salt()
                    .map_err(SyncError::from)
            })?;
            let cipher = E2eeCipher::derive(credentials.password, salt)?;
            match reconcile_strong(&mut *backend, &cipher, &state, &local.snapshot, &options) {
                Err(SyncError::Envelope(crate::envelope::EnvelopeError::SaltMismatch))
                    if remote.is_none() =>
                {
                    let manifest = backend
                        .read_manifest()?
                        .ok_or(SyncError::PreconditionFailed)?;
                    let salt =
                        serde_json::from_slice::<CryptoEnvelope>(&manifest.encrypted)?.salt()?;
                    let cipher = E2eeCipher::derive(credentials.password, salt)?;
                    reconcile_strong(&mut *backend, &cipher, &state, &local.snapshot, &options)?
                }
                outcome => outcome?,
            }
        }
        SyncMode::ShardedDeviceManifest => {
            let cipher = E2eeCipher::derive_sharded(credentials.password.as_bytes(), device.salt)?;
            reconcile_sharded(
                &mut *backend,
                &cipher,
                &state,
                device.device_id,
                &local.snapshot,
                &options,
            )?
        }
    };
    let applied = local.apply(&home, outcome.changes, &outcome.tombstones)?;
    outcome.next_state.save(&state_path)?;
    Ok(SyncRun {
        applied,
        conflicts: outcome.conflicts,
        resolutions: outcome.resolutions,
        skipped_local: local.skipped,
    })
}

/// 按需读取、认证已有冲突的候选正文。该入口不连接同步后端。
pub fn read_conflict_preview(
    home: &Path,
    _settings: &SyncSettings,
    credentials: SyncCredentials<'_>,
    entry: &SyncConflictEntry,
    remote_index: usize,
) -> Result<(Option<String>, Option<String>)> {
    let relative = entry
        .backup
        .to_str()
        .ok_or(SyncError::Invalid("无效的冲突备份路径"))?;
    let relative = if cfg!(windows) {
        relative.replace('\\', "/")
    } else {
        relative.to_owned()
    };
    let leaf = relative
        .strip_prefix("sync/conflicts/")
        .ok_or(SyncError::Invalid("无效的冲突备份目录"))?;
    let (time, name) = leaf
        .split_once('/')
        .ok_or(SyncError::Invalid("无效的冲突备份位置"))?;
    if time.parse::<u64>().is_err()
        || name
            .strip_suffix(".enc")
            .is_none_or(|stem| uuid::Uuid::parse_str(stem).is_err())
    {
        return Err(SyncError::Invalid("无效的冲突备份文件名"));
    }
    let encrypted = local::read(&home.canonicalize()?, &relative)?
        .ok_or(SyncError::Invalid("冲突备份不存在"))?;
    let envelope: CryptoEnvelope = serde_json::from_slice(&encrypted)?;
    let cipher = E2eeCipher::derive(credentials.password, envelope.salt()?)?;
    crate::merge::read_preview(&cipher, &envelope, entry, remote_index)
}

fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec_pretty(value)?;
    atomic_file(path, |file| {
        file.write_all(&data)?;
        Ok(())
    })
}

fn open_lock(path: &Path) -> Result<fs::File> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err(SyncError::Invalid("同步锁必须是本机常规文件"));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}
