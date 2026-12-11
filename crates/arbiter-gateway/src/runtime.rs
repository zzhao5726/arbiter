//! 控制面和网关进程共享的运行元数据。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_workspace::AppFlavor;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const PROTOCOL_VERSION: u32 = 1;
const RUNTIME_FILE: &str = "gateway-v1.json";

pub const fn default_port(flavor: AppFlavor) -> u16 {
    match flavor {
        AppFlavor::Standard => 13425,
        AppFlavor::Test => 13426,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeMetadata {
    pub pid: u32,
    /// OS 进程启动时间，Unix 秒，与 `sysinfo` 的探活口径相同。
    pub process_start_time: u64,
    pub instance_id: Uuid,
    /// `Standard` / `Test`。
    pub flavor: String,
    /// 规范化的 `arbiter_home`。验证方比较前也应规范化。
    pub home: PathBuf,
    pub port: u16,
    pub admin_token_sha256: String,
    pub protocol_version: u32,
}

impl RuntimeMetadata {
    pub fn path(home: &Path) -> PathBuf {
        home.join("run").join(RUNTIME_FILE)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub instance_id: Uuid,
    pub flavor: String,
    pub home: PathBuf,
    pub port: u16,
    pub pid: u32,
}

impl From<&RuntimeMetadata> for Health {
    fn from(meta: &RuntimeMetadata) -> Self {
        Self {
            ok: true,
            instance_id: meta.instance_id,
            flavor: meta.flavor.clone(),
            home: meta.home.clone(),
            port: meta.port,
            pid: meta.pid,
        }
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
