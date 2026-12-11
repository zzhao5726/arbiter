use std::fs::OpenOptions;
#[cfg(feature = "server")]
use std::io::Write;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[cfg(feature = "server")]
use anyhow::ensure;
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

#[cfg(feature = "server")]
use crate::fs::ensure_dir;
use crate::fs::{is_not_found, open_private};

/// 仅记录路由、用量和计费摘要。调用者须从已认证主体和可信路由状态填充标识，
/// 不得把凭据、任意请求头、URL 或请求/响应正文放入这些字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub ts: DateTime<Utc>,
    pub request_id: String,
    pub agent_id: Option<String>,
    pub workspace_id: Option<String>,
    pub route_group: String,
    pub provider_id: String,
    pub model: String,
    pub status: u16,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub cached_savings_usd: f64,
    pub failover_chain: Vec<String>,
}

#[derive(Clone)]
pub struct Ledger {
    gateway_dir: PathBuf,
}

impl Ledger {
    /// `home` 应使用宿主运行元数据中的 Arbiter Home；首次追加时才建账本目录。
    pub fn new(home: &Path) -> Self {
        Self {
            gateway_dir: home.join("gateway"),
        }
    }

    pub fn read_day(&self, day: NaiveDate) -> Result<Vec<LedgerEntry>> {
        let path = self
            .gateway_dir
            .join("ledger")
            .join(format!("{}.jsonl", day.format("%Y-%m-%d")));
        let file = match open_private(&path, OpenOptions::new().read(true)) {
            Ok(file) => file,
            Err(error) if is_not_found(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        file.lock_shared().context("读取网关账本时加锁失败")?;
        BufReader::new(file)
            .lines()
            .enumerate()
            .map(|(index, line)| {
                let line = line?;
                serde_json::from_str(&line)
                    .with_context(|| format!("网关账本第 {} 行格式无效", index + 1))
            })
            .collect()
    }

    /// 按记录时间的 UTC 日期追加完整 JSON 行，不阻塞异步执行器。
    #[cfg(feature = "server")]
    pub async fn append(&self, entry: LedgerEntry) -> Result<()> {
        let gateway_dir = self.gateway_dir.clone();
        tokio::task::spawn_blocking(move || {
            ensure!(
                entry.cost_usd.is_finite() && entry.cost_usd >= 0.0,
                "网关账本费用无效"
            );
            let mut line = serde_json::to_vec(&entry)?;
            line.push(b'\n');

            ensure_dir(&gateway_dir, true)?;
            let dir = gateway_dir.join("ledger");
            ensure_dir(&dir, true)?;
            let path = dir.join(format!("{}.jsonl", entry.ts.format("%Y-%m-%d")));
            let mut file = open_private(
                &path,
                OpenOptions::new().read(true).append(true).create(true),
            )?;
            file.lock().context("锁定网关账本失败")?;
            file.write_all(&line).context("追加网关账本失败")
        })
        .await?
    }
}
