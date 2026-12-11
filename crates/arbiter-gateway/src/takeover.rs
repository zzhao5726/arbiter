use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use arbiter_library::{
    AppliedEntry, AppliedItem, AppliedScope, ManagedKind, NativeAdapter, Placement, TargetAdapter,
    TargetState, physical_path, sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::control::probe_runtime;
use crate::fs::{is_not_found, open_private, read_private};
use crate::{GatewayControl, GatewayProbeOutcome, PROTOCOL_VERSION, RuntimeMetadata};

const LEASE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct TakeoverChange {
    pub target_path: PathBuf,
    pub key_path: String,
    pub value: Value,
}

#[derive(Clone, Debug)]
pub struct TakeoverWarning {
    pub target_path: PathBuf,
    pub key_path: String,
    pub reason: String,
}

#[derive(Debug)]
pub enum TakeoverRecovery {
    NoLease,
    Attached,
    Restored(Vec<TakeoverWarning>),
    Unverified,
    OtherFlavor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum LeaseState {
    Applying,
    Active,
}

#[derive(Serialize, Deserialize)]
struct Lease {
    state: LeaseState,
    owner_flavor: String,
    owner_home: PathBuf,
    tx_pid: u32,
    gateway_pid: u32,
    gateway_process_start_time: u64,
    gateway_instance_id: Uuid,
    gateway_port: u16,
    updated_at_unix: u64,
    entries: Vec<Entry>,
    #[serde(default)]
    files: BTreeMap<PathBuf, FileState>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    canonical_target_path: PathBuf,
    key_path: String,
    true_original_before_state: Before,
    written_value: Value,
}

#[derive(Serialize, Deserialize)]
enum Before {
    Absent,
    Present(Value),
}

#[derive(Default, Serialize, Deserialize)]
struct FileState {
    created_by_takeover: bool,
    adapter_state: BTreeSet<String>,
}

impl Lease {
    fn new(
        gateway: &RuntimeMetadata,
        entries: Vec<Entry>,
        files: BTreeMap<PathBuf, FileState>,
    ) -> Self {
        Self {
            state: LeaseState::Applying,
            owner_flavor: gateway.flavor.clone(),
            owner_home: gateway.home.clone(),
            tx_pid: std::process::id(),
            gateway_pid: gateway.pid,
            gateway_process_start_time: gateway.process_start_time,
            gateway_instance_id: gateway.instance_id,
            gateway_port: gateway.port,
            updated_at_unix: crate::response_state::now(),
            entries,
            files,
        }
    }

    fn gateway(&self) -> RuntimeMetadata {
        RuntimeMetadata {
            pid: self.gateway_pid,
            process_start_time: self.gateway_process_start_time,
            instance_id: self.gateway_instance_id,
            flavor: self.owner_flavor.clone(),
            home: self.owner_home.clone(),
            port: self.gateway_port,
            admin_token_sha256: String::new(),
            protocol_version: PROTOCOL_VERSION,
        }
    }
}

struct LeaseLock {
    path: PathBuf,
    _lock: File,
}

impl LeaseLock {
    fn acquire() -> Result<Self> {
        let default_home = arbiter_library::user_home();
        let path = std::env::var_os("ARBITER_TAKEOVER_LEASE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_home.join(".arbiter-takeover-lease.json"));
        let path = physical_path(&path)?;
        let lock = open_private(
            &path.with_extension("lock"),
            OpenOptions::new().read(true).write(true).create(true),
        )?;
        lock.lock().context("获取跨风味接管租约锁失败")?;
        Ok(Self { path, _lock: lock })
    }

    fn load(&self) -> Result<Option<Lease>> {
        match read_private(&self.path, LEASE_LIMIT) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .context("接管 WAL 格式无效")
                .map(Some),
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn save(&self, lease: &Lease) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(lease)?;
        ensure!(bytes.len() as u64 <= LEASE_LIMIT, "接管 WAL 超出大小限制");
        arbiter_workspace::atomic_write_bytes(&self.path, &bytes, true)
    }

    fn restore(&self, lease: &Lease) -> Result<Vec<TakeoverWarning>> {
        let warnings = restore_targets(lease)?;
        match fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(warnings)
    }
}

pub fn probe_lease_gateway(home: &Path) -> Result<GatewayProbeOutcome> {
    let lock = LeaseLock::acquire()?;
    let lease = lock.load()?.context("当前没有接管租约")?;
    let home = physical_path(home)?;
    probe_runtime(&lease.gateway(), &home, lease.owner_home != home)
}

pub fn recover_takeover(home: &Path) -> Result<TakeoverRecovery> {
    let home = physical_path(home)?;
    let lock = LeaseLock::acquire()?;
    let Some(lease) = lock.load()? else {
        return Ok(TakeoverRecovery::NoLease);
    };
    if lease.owner_home != home {
        return Ok(TakeoverRecovery::OtherFlavor);
    }
    if lease.state == LeaseState::Applying {
        return Ok(TakeoverRecovery::Restored(lock.restore(&lease)?));
    }
    let gateway = lease.gateway();
    // 已完成的接管归属于宿主，不受发起写事务的桌面 PID 生命周期影响。
    let mut outcome = probe_runtime(&gateway, &home, false)?;
    for delay in [500, 1000, 2000] {
        if outcome != GatewayProbeOutcome::GatewayUnverifiedTransient {
            break;
        }
        std::thread::sleep(Duration::from_millis(delay));
        outcome = probe_runtime(&gateway, &home, false)?;
    }
    match outcome {
        GatewayProbeOutcome::GatewayAlive => Ok(TakeoverRecovery::Attached),
        GatewayProbeOutcome::GatewayUnverifiedTransient => Ok(TakeoverRecovery::Unverified),
        GatewayProbeOutcome::GatewayConfirmedDead => {
            Ok(TakeoverRecovery::Restored(lock.restore(&lease)?))
        }
    }
}

pub fn apply_takeover(control: &GatewayControl, changes: Vec<TakeoverChange>) -> Result<()> {
    ensure!(!changes.is_empty(), "没有配置可接管的外部端点");
    let lock = LeaseLock::acquire()?;
    let gateway = control.metadata();
    ensure!(
        control.probe()? == GatewayProbeOutcome::GatewayAlive,
        "接管前无法验真网关宿主"
    );
    let mut targets: BTreeMap<PathBuf, BTreeMap<String, Value>> = BTreeMap::new();
    for change in changes {
        ensure!(
            change.key_path.starts_with('/') && change.key_path.len() > 1,
            "接管键需使用 JSON Pointer"
        );
        let path = physical_path(&change.target_path)?;
        ensure!(
            !path.starts_with(&gateway.home)
                && path != lock.path
                && path != lock.path.with_extension("lock"),
            "接管目标须为外部 CLI 配置"
        );
        ensure!(
            targets
                .entry(path)
                .or_default()
                .insert(change.key_path, change.value)
                .is_none(),
            "重复接管同一配置键"
        );
    }

    if let Some(lease) = lock.load()? {
        if lease.owner_home != gateway.home {
            return Err(other_owner(&lease, &gateway.home)?);
        }
        match (
            lease.state,
            probe_runtime(&lease.gateway(), &gateway.home, false)?,
        ) {
            (LeaseState::Applying, _) | (_, GatewayProbeOutcome::GatewayConfirmedDead) => {
                lock.restore(&lease)?;
            }
            (_, GatewayProbeOutcome::GatewayUnverifiedTransient) => {
                bail!("现有接管宿主暂无法验真，已保留接管")
            }
            (_, GatewayProbeOutcome::GatewayAlive) => {
                let same = lease.gateway_instance_id == gateway.instance_id
                    && lease.entries.len() == targets.values().map(BTreeMap::len).sum::<usize>()
                    && lease.entries.iter().all(|entry| {
                        targets
                            .get(&entry.canonical_target_path)
                            .and_then(|keys| keys.get(&entry.key_path))
                            == Some(&entry.written_value)
                    });
                ensure!(same, "请先还原当前接管，再变更接管目标");
                return Ok(());
            }
        }
    }

    let adapter = NativeAdapter::default();
    let mut files = BTreeMap::new();
    let mut entries = Vec::new();
    let mut patches = Vec::new();
    for (path, keys) in targets {
        let before = inspect(&adapter, &path)?;
        let payloads = keys
            .iter()
            .map(|(key, value)| Ok((key, serde_json::to_vec(value)?)))
            .collect::<Result<Vec<_>>>()?;
        let placements = payloads
            .iter()
            .map(|(key, value)| Placement {
                id: key,
                name: (*key).to_owned(),
                content: value,
                takeover: true,
            })
            .collect::<Vec<_>>();
        let prepared = adapter.prepare(
            &path,
            ManagedKind::ConfigKey,
            &before.state,
            None,
            &placements,
        )?;
        files.insert(
            path.clone(),
            FileState {
                created_by_takeover: before.state.hash.is_none(),
                adapter_state: prepared.adapter_state,
            },
        );
        entries.extend(keys.into_iter().map(|(key, written_value)| Entry {
            canonical_target_path: path.clone(),
            true_original_before_state: before.value(&key).map_or(Before::Absent, Before::Present),
            key_path: key,
            written_value,
        }));
        patches.push((path, prepared.patch));
    }
    let mut lease = Lease::new(gateway, entries, files);
    lock.save(&lease)?;
    let apply = || -> Result<()> {
        for (path, patch) in patches {
            adapter
                .commit(&path, patch)
                .with_context(|| format!("写入接管目标 {}", path.display()))?;
        }
        Ok(())
    };
    if let Err(error) = apply() {
        return match lock.restore(&lease) {
            Ok(_) => Err(error),
            Err(rollback) => Err(error.context(format!("回滚未完成，已保留 WAL：{rollback:#}"))),
        };
    }
    lease.state = LeaseState::Active;
    if let Err(error) = lock.save(&lease) {
        return match lock.restore(&lease) {
            Ok(_) => Err(error),
            Err(rollback) => Err(error.context(format!("回滚未完成，已保留 WAL：{rollback:#}"))),
        };
    }
    Ok(())
}

pub fn stop_gateway(home: &Path) -> Result<Vec<TakeoverWarning>> {
    stop_gateway_inner(home, false)
}

/// 设置页的显式停止操作。HTTP 健康探测失败时只停止已验证的本风味宿主。
pub fn force_stop_gateway(home: &Path) -> Result<Vec<TakeoverWarning>> {
    stop_gateway_inner(home, true)
}

fn stop_gateway_inner(home: &Path, force: bool) -> Result<Vec<TakeoverWarning>> {
    let home = physical_path(home)?;
    let lock = LeaseLock::acquire()?;
    let warnings = match lock.load()? {
        Some(lease) if lease.owner_home == home => lock.restore(&lease)?,
        _ => Vec::new(),
    };
    let shutdown = GatewayControl::attach(&home)
        .and_then(|control| control.map_or(Ok(()), |control| control.shutdown()));
    if let Err(error) = shutdown {
        if !force {
            return Err(error);
        }
        GatewayControl::stop_unresponsive(&home)
            .with_context(|| format!("网关无法通过 HTTP 停机：{error:#}"))?;
    }
    Ok(warnings)
}

pub fn restore_takeover(home: &Path) -> Result<Vec<TakeoverWarning>> {
    let home = physical_path(home)?;
    let lock = LeaseLock::acquire()?;
    let Some(lease) = lock.load()? else {
        return Ok(Vec::new());
    };
    if lease.owner_home != home {
        return Err(other_owner(&lease, &home)?);
    }
    lock.restore(&lease)
}

fn other_owner(lease: &Lease, home: &Path) -> Result<anyhow::Error> {
    let outcome = probe_runtime(&lease.gateway(), home, true)?;
    let kind = if outcome == GatewayProbeOutcome::GatewayConfirmedDead {
        "StaleLeaseOwnedByOtherFlavor"
    } else {
        "TakeoverOwnedByOtherFlavor"
    };
    let target = lease
        .entries
        .first()
        .map(|entry| entry.canonical_target_path.display().to_string())
        .unwrap_or_default();
    Ok(anyhow::anyhow!(
        "{kind}：{target}，风味 {}，端口 {}",
        lease.owner_flavor,
        lease.gateway_port
    ))
}

struct Observed {
    state: TargetState,
    document: Value,
}

impl Observed {
    fn value(&self, key: &str) -> Option<Value> {
        self.document.pointer(key).cloned()
    }
}

fn inspect(adapter: &NativeAdapter, path: &Path) -> Result<Observed> {
    ensure!(physical_path(path)? == path, "接管目标路径已改变");
    let state = adapter.inspect(path, ManagedKind::ConfigKey)?;
    let Some(hash) = &state.hash else {
        return Ok(Observed {
            state,
            document: Value::Null,
        });
    };
    let raw = fs::read(path)?;
    ensure!(sha256_hex(&raw) == *hash, "接管目标在读取期间已改变");
    let source = std::str::from_utf8(&raw)?.trim_start_matches('\u{feff}');
    let document = if source.trim().is_empty() {
        Value::Null
    } else {
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("json" | "jsonc") => {
                jsonc_parser::parse_to_serde_value(source, &Default::default())?
            }
            Some("toml") => toml_edit::de::from_str(source)?,
            Some("yaml" | "yml") => serde_saphyr::from_str(source)?,
            _ => bail!("未支持的接管配置格式"),
        }
    };
    Ok(Observed { state, document })
}

fn restore_targets(lease: &Lease) -> Result<Vec<TakeoverWarning>> {
    let adapter = NativeAdapter::default();
    let mut targets: BTreeMap<&Path, Vec<&Entry>> = BTreeMap::new();
    for entry in &lease.entries {
        targets
            .entry(&entry.canonical_target_path)
            .or_default()
            .push(entry);
    }
    let mut warnings = Vec::new();
    for (path, entries) in targets {
        let warn = |entry: &Entry, reason: String| TakeoverWarning {
            target_path: path.to_path_buf(),
            key_path: entry.key_path.clone(),
            reason,
        };
        let before =
            match inspect(&adapter, path) {
                Ok(before) => before,
                Err(error) => {
                    warnings.extend(entries.into_iter().map(|entry| {
                        warn(entry, format!("配置无法验真，已保留原文件：{error:#}"))
                    }));
                    continue;
                }
            };
        let mut prior_items = BTreeMap::new();
        let mut old_values = Vec::new();
        for entry in entries {
            let current = before.value(&entry.key_path);
            if current.as_ref() != Some(&entry.written_value) {
                if !matches!(
                    (&entry.true_original_before_state, &current),
                    (Before::Absent, None)
                ) && !matches!((&entry.true_original_before_state, &current),
                    (Before::Present(original), Some(current)) if original == current)
                {
                    warnings.push(warn(entry, "已保留用户手改端点键".into()));
                }
                continue;
            }
            prior_items.insert(
                entry.key_path.clone(),
                AppliedItem {
                    requested_name: entry.key_path.clone(),
                    name: entry.key_path.clone(),
                    owners: BTreeSet::new(),
                    targets: BTreeSet::new(),
                    content_hash: String::new(),
                },
            );
            if let Before::Present(value) = &entry.true_original_before_state {
                old_values.push((entry, serde_json::to_vec(value)?));
            }
        }
        if prior_items.is_empty() {
            continue;
        }
        let state = lease.files.get(path);
        let previous = AppliedEntry {
            target_path: path.to_path_buf(),
            scope: AppliedScope::Global,
            kind: ManagedKind::ConfigKey,
            owners: BTreeSet::new(),
            created_by_sync: state.is_some_and(|state| state.created_by_takeover),
            items: prior_items,
            content_hash: before.state.hash.clone().unwrap_or_default(),
            adapter_state: state.map_or_else(BTreeSet::new, |state| state.adapter_state.clone()),
            updated_at: lease.updated_at_unix,
        };
        let placements = old_values
            .iter()
            .map(|(entry, content)| Placement {
                id: &entry.key_path,
                name: entry.key_path.clone(),
                content,
                takeover: true,
            })
            .collect::<Vec<_>>();
        let patch = adapter.prepare(
            path,
            ManagedKind::ConfigKey,
            &before.state,
            Some(&previous),
            &placements,
        )?;
        adapter
            .commit(path, patch.patch)
            .with_context(|| format!("还原接管目标 {}", path.display()))?;
    }
    Ok(warnings)
}
