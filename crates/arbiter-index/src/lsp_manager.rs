use crate::lsp_client::{AsyncLspClient, LspKey, LspPhase, LspStatusSnapshot};
use crate::lsp_registry::{
    JavaBackendKind, LspLangId, LspRegistry, MultiLspConfig, resolve_lsp_root,
};
use anyhow::{Result, anyhow};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MIN_ACTIVE_SERVERS: usize = 1;
const MAX_ACTIVE_SERVERS: usize = 8;

pub type SharedLspManager = Arc<LspManager>;

#[derive(Debug, Clone)]
pub struct LspPoolEntrySummary {
    pub key: LspKey,
    pub server_label: String,
    pub phase: LspPhase,
    pub last_used_secs: u64,
    pub opened_doc_count: usize,
    pub recent_stderr: Vec<String>,
}

type InflightWaiter = async_channel::Sender<std::result::Result<Arc<AsyncLspClient>, String>>;

struct InflightEntry {
    epoch: u64,
    waiters: Vec<InflightWaiter>,
    cancel_tx: async_channel::Sender<()>,
    done_rx: async_channel::Receiver<()>,
}

struct ManagerState {
    config: MultiLspConfig,
    epoch: u64,
    clients: HashMap<LspKey, Arc<AsyncLspClient>>,
    inflight: HashMap<LspKey, InflightEntry>,
    last_errors: HashMap<LspKey, LspStatusSnapshot>,
}

/// 多语言、多仓库（含隔离 Worktree）外部 LSP 会话池管理器。
pub struct LspManager {
    arbiter_home: PathBuf,
    state: RwLock<ManagerState>,
}

struct InflightCleanupGuard<'a> {
    manager: &'a LspManager,
    key: LspKey,
    epoch: u64,
    armed: bool,
}

impl<'a> InflightCleanupGuard<'a> {
    fn new(manager: &'a LspManager, key: LspKey, epoch: u64) -> Self {
        Self {
            manager,
            key,
            epoch,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for InflightCleanupGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let waiters = if let Ok(mut guard) = self.manager.state.write() {
            if guard
                .inflight
                .get(&self.key)
                .is_some_and(|ent| ent.epoch == self.epoch)
            {
                guard
                    .inflight
                    .remove(&self.key)
                    .map(|ent| ent.waiters)
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        for tx in waiters {
            let _ = tx.try_send(Err("LSP 启动任务已取消".to_string()));
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn clamp_max_active(config: &mut MultiLspConfig) {
    config.global.max_active_servers = config
        .global
        .max_active_servers
        .clamp(MIN_ACTIVE_SERVERS, MAX_ACTIVE_SERVERS);
}

fn lexically_normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_repo_root(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let mut missing_suffix: Vec<OsString> = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            missing_suffix.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut full = canon_parent;
            for seg in missing_suffix.into_iter().rev() {
                full.push(seg);
            }
            return lexically_normalize_path(&full);
        }
        cur = parent;
    }
    lexically_normalize_path(path)
}

fn normalize_key(key: LspKey) -> LspKey {
    LspKey {
        repo_root: normalize_repo_root(&key.repo_root),
        lang_id: key.lang_id,
    }
}

fn default_server_label(config: &MultiLspConfig, lang: LspLangId) -> String {
    match lang {
        LspLangId::Java => match config.java.backend {
            JavaBackendKind::Jdtls => "jdtls".to_string(),
            JavaBackendKind::JavaAnalyzer => config
                .java
                .custom_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("java-analyzer")
                .to_string(),
            JavaBackendKind::IntellijServer => "intellij-server".to_string(),
            JavaBackendKind::Custom => config
                .java
                .custom_command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("custom")
                .to_string(),
        },
        _ => config
            .lang_config(lang)
            .and_then(|c| c.command.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|cmd| Path::new(cmd).file_name().and_then(|n| n.to_str()))
            .unwrap_or_else(|| lang.id_str())
            .to_string(),
    }
}

impl LspManager {
    pub fn new(arbiter_home: PathBuf, mut config: MultiLspConfig) -> Self {
        clamp_max_active(&mut config);
        Self {
            arbiter_home,
            state: RwLock::new(ManagerState {
                config,
                epoch: 0,
                clients: HashMap::new(),
                inflight: HashMap::new(),
                last_errors: HashMap::new(),
            }),
        }
    }

    pub fn arbiter_home(&self) -> &Path {
        &self.arbiter_home
    }

    pub fn config(&self) -> MultiLspConfig {
        self.state
            .read()
            .map(|g| g.config.clone())
            .unwrap_or_default()
    }

    pub fn update_config(&self, mut config: MultiLspConfig) {
        clamp_max_active(&mut config);
        if let Ok(mut guard) = self.state.write() {
            guard.config = config;
        }
    }

    /// 解析文件在当前工作区边界内的标准化 `LspKey`；未识别或配置禁用时返回 `None`。
    pub fn resolve_key_for_file(
        &self,
        file: &Path,
        workspace_roots: &[PathBuf],
    ) -> Option<LspKey> {
        let lang_id = LspLangId::from_path(file)?;
        let markers = {
            let guard = self.state.read().ok()?;
            if !guard.config.is_lang_enabled(lang_id) {
                return None;
            }
            guard.config.root_markers_for(lang_id).to_vec()
        };
        let raw_root = resolve_lsp_root(file, workspace_roots, &markers);
        let repo_root = normalize_repo_root(&raw_root);
        Some(LspKey { repo_root, lang_id })
    }

    /// 确保目标 `LspKey` 已有存活实例；同 key 并发请求复用 single-flight，超限触发 LRU 异步淘汰。
    pub async fn ensure_started(&self, key: LspKey) -> Result<Arc<AsyncLspClient>> {
        let key = normalize_key(key);

        enum StartRole {
            Existing(Arc<AsyncLspClient>),
            Wait(async_channel::Receiver<std::result::Result<Arc<AsyncLspClient>, String>>),
            Leader(
                MultiLspConfig,
                u64,
                async_channel::Receiver<()>,
                async_channel::Sender<()>,
            ),
        }

        let role = {
            let mut guard = self
                .state
                .write()
                .map_err(|_| anyhow!("LSP manager lock poisoned"))?;
            if let Some(existing) = guard.clients.get(&key).cloned() {
                if existing.is_alive() {
                    StartRole::Existing(existing)
                } else {
                    guard.clients.remove(&key);
                    if let Some(ent) = guard.inflight.get_mut(&key) {
                        let (tx, rx) = async_channel::bounded(1);
                        ent.waiters.push(tx);
                        StartRole::Wait(rx)
                    } else {
                        guard.epoch = guard.epoch.wrapping_add(1);
                        let my_epoch = guard.epoch;
                        let (cancel_tx, cancel_rx) = async_channel::bounded(1);
                        let (done_tx, done_rx) = async_channel::bounded(1);
                        guard.inflight.insert(
                            key.clone(),
                            InflightEntry {
                                epoch: my_epoch,
                                waiters: Vec::new(),
                                cancel_tx,
                                done_rx,
                            },
                        );
                        StartRole::Leader(guard.config.clone(), my_epoch, cancel_rx, done_tx)
                    }
                }
            } else if let Some(ent) = guard.inflight.get_mut(&key) {
                let (tx, rx) = async_channel::bounded(1);
                ent.waiters.push(tx);
                StartRole::Wait(rx)
            } else {
                guard.epoch = guard.epoch.wrapping_add(1);
                let my_epoch = guard.epoch;
                let (cancel_tx, cancel_rx) = async_channel::bounded(1);
                let (done_tx, done_rx) = async_channel::bounded(1);
                guard.inflight.insert(
                    key.clone(),
                    InflightEntry {
                        epoch: my_epoch,
                        waiters: Vec::new(),
                        cancel_tx,
                        done_rx,
                    },
                );
                StartRole::Leader(guard.config.clone(), my_epoch, cancel_rx, done_tx)
            }
        };

        let (config, my_epoch, cancel_rx, _done_guard) = match role {
            StartRole::Existing(client) => {
                client.touch();
                return Ok(client);
            }
            StartRole::Wait(rx) => {
                return match rx.recv().await {
                    Ok(Ok(client)) => {
                        client.touch();
                        Ok(client)
                    }
                    Ok(Err(msg)) => Err(anyhow!("{msg}")),
                    Err(_) => Err(anyhow!("LSP single-flight channel closed")),
                };
            }
            StartRole::Leader(cfg, ep, cancel_rx, done_tx) => (cfg, ep, cancel_rx, done_tx),
        };

        let mut cleanup_guard = InflightCleanupGuard::new(self, key.clone(), my_epoch);

        let spawn_result = match LspRegistry::resolve_launch_spec(
            key.lang_id,
            &key.repo_root,
            &self.arbiter_home,
            &config,
        ) {
            Ok(spec) => {
                let fallback_label = spec.server_label.clone();
                AsyncLspClient::spawn_and_initialize_cancellable(key.clone(), spec, Some(cancel_rx))
                    .await
                    .map_err(|err| (err.to_string(), fallback_label))
            }
            Err(err) => Err((
                err.to_string(),
                default_server_label(&config, key.lang_id),
            )),
        };

        match spawn_result {
            Ok(client) => {
                let outcome = {
                    let mut guard = self
                        .state
                        .write()
                        .map_err(|_| anyhow!("LSP manager lock poisoned"))?;
                    let epoch_valid = guard
                        .inflight
                        .get(&key)
                        .is_some_and(|ent| ent.epoch == my_epoch);
                    if !epoch_valid {
                        None
                    } else {
                        let waiters = guard
                            .inflight
                            .remove(&key)
                            .map(|ent| ent.waiters)
                            .unwrap_or_default();
                        guard.last_errors.remove(&key);
                        guard.clients.insert(key.clone(), Arc::clone(&client));

                        let max_active = guard
                            .config
                            .global
                            .max_active_servers
                            .clamp(MIN_ACTIVE_SERVERS, MAX_ACTIVE_SERVERS);
                        let mut evicted = Vec::new();
                        while guard.clients.len() > max_active {
                            let victim_key = guard
                                .clients
                                .iter()
                                .filter(|(k, _)| *k != &key)
                                .min_by(|(k1, c1), (k2, c2)| {
                                    c1.is_alive()
                                        .cmp(&c2.is_alive())
                                        .then_with(|| c1.last_used_secs().cmp(&c2.last_used_secs()))
                                        .then_with(|| k1.repo_root.cmp(&k2.repo_root))
                                        .then_with(|| k1.lang_id.cmp(&k2.lang_id))
                                })
                                .map(|(k, _)| k.clone());
                            let Some(vk) = victim_key else {
                                break;
                            };
                            if let Some(vc) = guard.clients.remove(&vk) {
                                if !vc.is_alive() {
                                    let snap = vc.status_snapshot();
                                    if matches!(snap.phase, LspPhase::Error { .. }) {
                                        guard.last_errors.insert(vk, snap);
                                    }
                                }
                                evicted.push(vc);
                            }
                        }
                        Some((waiters, evicted))
                    }
                };

                cleanup_guard.disarm();
                let Some((waiters, evicted)) = outcome else {
                    client.shutdown_async().await;
                    return Err(anyhow!("LSP 启动已在初始化期间被中止或覆盖"));
                };
                for tx in waiters {
                    let _ = tx.try_send(Ok(Arc::clone(&client)));
                }
                for old_client in evicted {
                    old_client.shutdown_async().await;
                }
                Ok(client)
            }
            Err((err_msg, server_label)) => {
                let waiters = {
                    let mut guard = self
                        .state
                        .write()
                        .map_err(|_| anyhow!("LSP manager lock poisoned"))?;
                    if guard
                        .inflight
                        .get(&key)
                        .is_some_and(|ent| ent.epoch == my_epoch)
                    {
                        let waiters = guard
                            .inflight
                            .remove(&key)
                            .map(|ent| ent.waiters)
                            .unwrap_or_default();
                        guard.last_errors.insert(
                            key.clone(),
                            LspStatusSnapshot {
                                key: key.clone(),
                                server_label,
                                phase: LspPhase::Error {
                                    message: err_msg.clone(),
                                },
                                last_used_secs: now_secs(),
                                opened_doc_count: 0,
                                consecutive_timeouts: 0,
                                recent_stderr: Vec::new(),
                            },
                        );
                        waiters
                    } else {
                        Vec::new()
                    }
                };

                cleanup_guard.disarm();
                for tx in waiters {
                    let _ = tx.try_send(Err(err_msg.clone()));
                }
                Err(anyhow!("{err_msg}"))
            }
        }
    }

    pub async fn restart_key(&self, key: LspKey) -> Result<Arc<AsyncLspClient>> {
        let key = normalize_key(key);
        let (old_client, cancelled_inflight) = {
            let mut guard = self
                .state
                .write()
                .map_err(|_| anyhow!("LSP manager lock poisoned"))?;
            guard.epoch = guard.epoch.wrapping_add(1);
            guard.last_errors.remove(&key);
            (guard.clients.remove(&key), guard.inflight.remove(&key))
        };
        if let Some(ent) = cancelled_inflight {
            ent.cancel_tx.close();
            for tx in ent.waiters {
                let _ = tx.try_send(Err("LSP 正在重启，旧启动任务已取消".to_string()));
            }
            if let Some(old) = old_client {
                old.shutdown_async().await;
            }
            let _ = ent.done_rx.recv().await;
        } else if let Some(old) = old_client {
            old.shutdown_async().await;
        }
        self.ensure_started(key).await
    }

    pub async fn stop_key(&self, key: &LspKey) {
        let norm_key = normalize_key(key.clone());
        let (old_client, cancelled_inflight) = if let Ok(mut guard) = self.state.write() {
            guard.epoch = guard.epoch.wrapping_add(1);
            guard.last_errors.remove(&norm_key);
            (guard.clients.remove(&norm_key), guard.inflight.remove(&norm_key))
        } else {
            (None, None)
        };
        if let Some(ent) = cancelled_inflight {
            ent.cancel_tx.close();
            for tx in ent.waiters {
                let _ = tx.try_send(Err("LSP 已手动停止".to_string()));
            }
            if let Some(old) = old_client {
                old.shutdown_async().await;
            }
            let _ = ent.done_rx.recv().await;
        } else if let Some(old) = old_client {
            old.shutdown_async().await;
        }
    }

    /// 异步停止指定语言的所有活跃与启动中会话、清理相关错误状态并返回停止的活跃实例数量。
    pub async fn stop_lang_async(&self, lang_id: LspLangId) -> usize {
        let (clients, cancelled_inflights) = {
            let Ok(mut guard) = self.state.write() else {
                return 0;
            };
            guard.epoch = guard.epoch.wrapping_add(1);

            let client_keys: Vec<LspKey> = guard
                .clients
                .keys()
                .filter(|k| k.lang_id == lang_id)
                .cloned()
                .collect();
            let mut clients = Vec::with_capacity(client_keys.len());
            for k in client_keys {
                if let Some(c) = guard.clients.remove(&k) {
                    clients.push(c);
                }
            }

            let inflight_keys: Vec<LspKey> = guard
                .inflight
                .keys()
                .filter(|k| k.lang_id == lang_id)
                .cloned()
                .collect();
            let mut inflights = Vec::with_capacity(inflight_keys.len());
            for k in inflight_keys {
                if let Some(ent) = guard.inflight.remove(&k) {
                    inflights.push(ent);
                }
            }

            guard.last_errors.retain(|k, _| k.lang_id != lang_id);
            (clients, inflights)
        };

        let mut inflight_done = Vec::with_capacity(cancelled_inflights.len());
        for ent in cancelled_inflights {
            ent.cancel_tx.close();
            for tx in ent.waiters {
                let _ = tx.try_send(Err("LSP 语言服务已停止".to_string()));
            }
            inflight_done.push(ent.done_rx);
        }

        let stopped_count = clients.len();
        for client in clients {
            client.shutdown_async().await;
        }
        for done_rx in inflight_done {
            let _ = done_rx.recv().await;
        }
        stopped_count
    }

    /// 异步停止指定仓库根路径（含子目录）下的所有活跃与启动中 LSP 会话，清理相关错误状态并返回停止的活跃实例数量。
    pub async fn stop_repo_async(&self, repo_root: &Path) -> usize {
        let norm_root = normalize_repo_root(repo_root);
        let matches_repo = |k: &LspKey| normalize_repo_root(&k.repo_root).starts_with(&norm_root);

        let (clients, cancelled_inflights) = {
            let Ok(mut guard) = self.state.write() else {
                return 0;
            };
            guard.epoch = guard.epoch.wrapping_add(1);

            let client_keys: Vec<LspKey> = guard
                .clients
                .keys()
                .filter(|k| matches_repo(k))
                .cloned()
                .collect();
            let mut clients = Vec::with_capacity(client_keys.len());
            for k in client_keys {
                if let Some(c) = guard.clients.remove(&k) {
                    clients.push(c);
                }
            }

            let inflight_keys: Vec<LspKey> = guard
                .inflight
                .keys()
                .filter(|k| matches_repo(k))
                .cloned()
                .collect();
            let mut inflights = Vec::with_capacity(inflight_keys.len());
            for k in inflight_keys {
                if let Some(ent) = guard.inflight.remove(&k) {
                    inflights.push(ent);
                }
            }

            guard.last_errors.retain(|k, _| !matches_repo(k));
            (clients, inflights)
        };

        let mut inflight_done = Vec::with_capacity(cancelled_inflights.len());
        for ent in cancelled_inflights {
            ent.cancel_tx.close();
            for tx in ent.waiters {
                let _ = tx.try_send(Err("LSP 仓库会话已停止".to_string()));
            }
            inflight_done.push(ent.done_rx);
        }

        let stopped_count = clients.len();
        for client in clients {
            client.shutdown_async().await;
        }
        for done_rx in inflight_done {
            let _ = done_rx.recv().await;
        }
        stopped_count
    }

    /// 仅当对应会话已处于 `Ready` 且存活时刷新使用时间戳并返回；其余阶段零等待返回 `None`。
    pub fn ready_client_for_file(
        &self,
        file: &Path,
        workspace_roots: &[PathBuf],
    ) -> Option<Arc<AsyncLspClient>> {
        let key = self.resolve_key_for_file(file, workspace_roots)?;
        let client = {
            let guard = self.state.read().ok()?;
            guard.clients.get(&key).cloned()?
        };
        if client.is_ready() && client.is_alive() {
            client.touch();
            Some(client)
        } else {
            None
        }
    }

    /// 返回对应文件的任意存活会话（含 `Starting`/`Indexing`），供文档同步生命周期使用。
    pub fn active_client_for_file(
        &self,
        file: &Path,
        workspace_roots: &[PathBuf],
    ) -> Option<Arc<AsyncLspClient>> {
        let key = self.resolve_key_for_file(file, workspace_roots)?;
        let client = {
            let guard = self.state.read().ok()?;
            guard.clients.get(&key).cloned()?
        };
        client.is_alive().then_some(client)
    }

    pub fn ready_clients(&self) -> Vec<Arc<AsyncLspClient>> {
        let Ok(guard) = self.state.read() else {
            return Vec::new();
        };
        guard
            .clients
            .values()
            .filter(|c| c.is_ready() && c.is_alive())
            .cloned()
            .collect()
    }

    pub fn any_ready_java_client(&self) -> Option<Arc<AsyncLspClient>> {
        let guard = self.state.read().ok()?;
        guard
            .clients
            .iter()
            .filter(|(k, c)| k.lang_id == LspLangId::Java && c.is_ready() && c.is_alive())
            .max_by_key(|(_, c)| c.last_used_secs())
            .map(|(_, c)| Arc::clone(c))
    }

    /// 快速读取文件对应 LSP 的状态快照（无阻塞）；未启动时回查最近错误或返回 `Idle`。
    pub fn status_for_file(
        &self,
        file: &Path,
        workspace_roots: &[PathBuf],
    ) -> Option<LspStatusSnapshot> {
        let key = self.resolve_key_for_file(file, workspace_roots)?;
        let guard = self.state.read().ok()?;
        if let Some(client) = guard.clients.get(&key) {
            if client.is_alive() {
                return Some(client.status_snapshot());
            }
            if !guard.inflight.contains_key(&key) {
                let snap = client.status_snapshot();
                if matches!(snap.phase, LspPhase::Error { .. }) {
                    return Some(snap);
                }
            }
        }
        if guard.inflight.contains_key(&key) {
            return Some(LspStatusSnapshot {
                server_label: default_server_label(&guard.config, key.lang_id),
                key,
                phase: LspPhase::Starting,
                last_used_secs: 0,
                opened_doc_count: 0,
                consecutive_timeouts: 0,
                recent_stderr: Vec::new(),
            });
        }
        if let Some(err_snap) = guard.last_errors.get(&key) {
            return Some(err_snap.clone());
        }
        Some(LspStatusSnapshot {
            server_label: default_server_label(&guard.config, key.lang_id),
            key,
            phase: LspPhase::Idle,
            last_used_secs: 0,
            opened_doc_count: 0,
            consecutive_timeouts: 0,
            recent_stderr: Vec::new(),
        })
    }

    pub fn all_statuses(&self) -> Vec<LspStatusSnapshot> {
        let Ok(guard) = self.state.read() else {
            return Vec::new();
        };
        let mut by_key: HashMap<LspKey, LspStatusSnapshot> = guard.last_errors.clone();
        for (key, client) in &guard.clients {
            let snap = client.status_snapshot();
            if client.is_alive() || matches!(snap.phase, LspPhase::Error { .. }) || !by_key.contains_key(key) {
                by_key.insert(key.clone(), snap);
            }
        }
        for key in guard.inflight.keys() {
            if !guard.clients.get(key).is_some_and(|c| c.is_alive()) {
                by_key.insert(
                    key.clone(),
                    LspStatusSnapshot {
                        server_label: default_server_label(&guard.config, key.lang_id),
                        key: key.clone(),
                        phase: LspPhase::Starting,
                        last_used_secs: 0,
                        opened_doc_count: 0,
                        consecutive_timeouts: 0,
                        recent_stderr: Vec::new(),
                    },
                );
            }
        }
        let mut out: Vec<LspStatusSnapshot> = by_key.into_values().collect();
        out.sort_by(|a, b| {
            a.key
                .lang_id
                .cmp(&b.key.lang_id)
                .then_with(|| a.key.repo_root.cmp(&b.key.repo_root))
        });
        out
    }

    /// 零堆分配读取全池实时阶段与版本摘要哈希，供 UI 轮询感知进度与阶段跃迁。
    pub fn status_digest(&self) -> u64 {
        let Ok(guard) = self.state.read() else {
            return 0;
        };
        let mut hasher = DefaultHasher::new();
        guard.epoch.hash(&mut hasher);
        guard.last_errors.len().hash(&mut hasher);
        let mut client_keys: Vec<&LspKey> = guard.clients.keys().collect();
        client_keys.sort();
        for k in client_keys {
            if let Some(c) = guard.clients.get(k) {
                k.hash(&mut hasher);
                c.phase_code().hash(&mut hasher);
                c.status_version().hash(&mut hasher);
            }
        }
        let mut inflight_keys: Vec<&LspKey> = guard.inflight.keys().collect();
        inflight_keys.sort();
        inflight_keys.len().hash(&mut hasher);
        for k in inflight_keys {
            k.hash(&mut hasher);
        }
        hasher.finish()
    }

    pub fn pool_summaries(&self) -> Vec<LspPoolEntrySummary> {
        let Ok(guard) = self.state.read() else {
            return Vec::new();
        };
        let mut out: Vec<LspPoolEntrySummary> = guard
            .clients
            .values()
            .map(|c| {
                let snap = c.status_snapshot();
                LspPoolEntrySummary {
                    key: snap.key,
                    server_label: snap.server_label,
                    phase: snap.phase,
                    last_used_secs: snap.last_used_secs,
                    opened_doc_count: snap.opened_doc_count,
                    recent_stderr: snap.recent_stderr,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            a.key
                .lang_id
                .cmp(&b.key.lang_id)
                .then_with(|| a.key.repo_root.cmp(&b.key.repo_root))
        });
        out
    }

    pub async fn evict_idle_async(&self, max_idle_secs: u64) -> usize {
        let now = now_secs();
        let evicted: Vec<Arc<AsyncLspClient>> = {
            let Ok(mut guard) = self.state.write() else {
                return 0;
            };
            let idle_keys: Vec<LspKey> = guard
                .clients
                .iter()
                .filter(|(_, c)| now.saturating_sub(c.last_used_secs()) >= max_idle_secs)
                .map(|(k, _)| k.clone())
                .collect();
            let mut removed = Vec::with_capacity(idle_keys.len());
            for k in idle_keys {
                if let Some(c) = guard.clients.remove(&k) {
                    removed.push(c);
                }
            }
            removed
        };

        let count = evicted.len();
        for client in evicted {
            client.shutdown_async().await;
        }
        count
    }

    pub async fn shutdown_all_async(&self) {
        let (all, inflight_done) = self.take_all_clients_and_inflights();
        for client in all {
            client.shutdown_async().await;
        }
        for done_rx in inflight_done {
            let _ = done_rx.recv().await;
        }
    }

    pub fn shutdown_all_detached(&self) {
        let (all, inflight_done) = self.take_all_clients_and_inflights();
        if all.is_empty() && inflight_done.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            futures_lite::future::block_on(async move {
                for client in all {
                    client.shutdown_async().await;
                }
                for done_rx in inflight_done {
                    let _ = done_rx.recv().await;
                }
            });
        });
    }

    fn take_all_clients_and_inflights(
        &self,
    ) -> (Vec<Arc<AsyncLspClient>>, Vec<async_channel::Receiver<()>>) {
        let (clients, inflights) = {
            let Ok(mut guard) = self.state.write() else {
                return (Vec::new(), Vec::new());
            };
            guard.epoch = guard.epoch.wrapping_add(1);
            guard.last_errors.clear();
            let inflights: Vec<InflightEntry> = guard.inflight.drain().map(|(_, ent)| ent).collect();
            let clients: Vec<Arc<AsyncLspClient>> = guard.clients.drain().map(|(_, c)| c).collect();
            (clients, inflights)
        };
        let mut inflight_done = Vec::with_capacity(inflights.len());
        for ent in inflights {
            ent.cancel_tx.close();
            for tx in ent.waiters {
                let _ = tx.try_send(Err("LSP 会话池已关闭".to_string()));
            }
            inflight_done.push(ent.done_rx);
        }
        (clients, inflight_done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "arbiter-lsp-mgr-{prefix}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_mock_lsp_script(dir: &Path, name: &str) -> PathBuf {
        let script_path = dir.join(name);
        let script = r#"#!/usr/bin/env python3
import json
import sys
import time

count_file = sys.argv[1]
init_delay_ms = int(sys.argv[2]) if len(sys.argv) > 2 else 0

with open(count_file, "a", encoding="utf-8") as f:
    f.write("spawn\n")
    f.flush()

def read_msg():
    content_length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        lower = line.decode("ascii", errors="ignore").strip().lower()
        if lower.startswith("content-length:"):
            content_length = int(lower.split(":", 1)[1].strip())
    if content_length <= 0:
        return None
    body = sys.stdin.buffer.read(content_length)
    if len(body) < content_length:
        return None
    return json.loads(body.decode("utf-8"))

def write_msg(payload):
    raw = json.dumps(payload).encode("utf-8")
    header = f"Content-Length: {len(raw)}\r\n\r\n".encode("ascii")
    sys.stdout.buffer.write(header + raw)
    sys.stdout.buffer.flush()

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    msg_id = msg.get("id")
    if method == "initialize":
        if init_delay_ms > 0:
            time.sleep(init_delay_ms / 1000.0)
        write_msg({"jsonrpc": "2.0", "id": msg_id, "result": {"capabilities": {}}})
    elif method == "shutdown":
        write_msg({"jsonrpc": "2.0", "id": msg_id, "result": None})
    elif method == "exit":
        break
    elif msg_id is not None:
        write_msg({"jsonrpc": "2.0", "id": msg_id, "result": None})
"#;
        fs::write(&script_path, script).expect("write mock lsp script");
        let mut perms = fs::metadata(&script_path).expect("stat script").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod mock script");
        script_path
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(path, content).expect("write file");
    }

    fn test_config_with_mock(script: &Path, count_file: &Path, init_delay_ms: u64) -> MultiLspConfig {
        let mut cfg = MultiLspConfig::default();
        cfg.global.max_active_servers = 2;
        let cmd = Some(script.to_string_lossy().to_string());
        let args = vec![
            count_file.to_string_lossy().to_string(),
            init_delay_ms.to_string(),
        ];
        cfg.rust.command = cmd.clone();
        cfg.rust.args = args.clone();
        cfg.go.command = cmd.clone();
        cfg.go.args = args.clone();
        cfg.python.command = cmd;
        cfg.python.args = args;
        cfg
    }

    #[test]
    fn resolves_isolated_keys_across_different_worktrees_for_same_filename() {
        let sandbox = TempDirGuard::new("worktree-isolation");
        let arbiter_home = sandbox.0.join("arbiter_home");
        let wt1 = sandbox.0.join("repo/.worktrees/feat-a/svc");
        let wt2 = sandbox.0.join("repo/.worktrees/feat-b/svc");
        let f1 = wt1.join("src/main.rs");
        let f2 = wt2.join("src/main.rs");
        write_file(&wt1.join("Cargo.toml"), "[package]\nname = \"svc\"\n");
        write_file(&wt2.join("Cargo.toml"), "[package]\nname = \"svc\"\n");
        write_file(&f1, "fn main() {}\n");
        write_file(&f2, "fn main() {}\n");

        let mgr = LspManager::new(arbiter_home, MultiLspConfig::default());
        let k1 = mgr
            .resolve_key_for_file(&f1, &[wt1.clone(), wt2.clone()])
            .expect("key1");
        let k2 = mgr
            .resolve_key_for_file(&f2, &[wt1.clone(), wt2.clone()])
            .expect("key2");

        assert_eq!(k1.lang_id, LspLangId::Rust);
        assert_eq!(k2.lang_id, LspLangId::Rust);
        assert_ne!(k1.repo_root, k2.repo_root);
        assert_eq!(k1.repo_root, fs::canonicalize(&wt1).unwrap());
        assert_eq!(k2.repo_root, fs::canonicalize(&wt2).unwrap());
        assert_ne!(k1, k2);
    }

    #[test]
    fn concurrent_ensure_started_uses_per_key_single_flight() {
        let sandbox = TempDirGuard::new("single-flight");
        let arbiter_home = sandbox.0.join("home");
        let repo = sandbox.0.join("rust-repo");
        let file = repo.join("src/lib.rs");
        write_file(&repo.join("Cargo.toml"), "[package]\nname = \"demo\"\n");
        write_file(&file, "pub fn hi() {}\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let cfg = test_config_with_mock(&script, &count_file, 150);
        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let key = mgr
            .resolve_key_for_file(&file, &[repo])
            .expect("resolve key");

        let (c1, (c2, (c3, (c4, c5)))) = smol::block_on(async {
            futures_lite::future::zip(
                mgr.ensure_started(key.clone()),
                futures_lite::future::zip(
                    mgr.ensure_started(key.clone()),
                    futures_lite::future::zip(
                        mgr.ensure_started(key.clone()),
                        futures_lite::future::zip(
                            mgr.ensure_started(key.clone()),
                            mgr.ensure_started(key.clone()),
                        ),
                    ),
                ),
            )
            .await
        });

        let c1 = c1.expect("c1");
        let c2 = c2.expect("c2");
        let c3 = c3.expect("c3");
        let c4 = c4.expect("c4");
        let c5 = c5.expect("c5");
        assert!(Arc::ptr_eq(&c1, &c2));
        assert!(Arc::ptr_eq(&c1, &c3));
        assert!(Arc::ptr_eq(&c1, &c4));
        assert!(Arc::ptr_eq(&c1, &c5));

        let spawn_lines = fs::read_to_string(&count_file)
            .expect("read count file")
            .lines()
            .count();
        assert_eq!(spawn_lines, 1, "single-flight must spawn child exactly once");

        smol::block_on(mgr.shutdown_all_async());
    }

    #[test]
    fn lru_evicts_least_recently_used_when_exceeding_max_active_servers() {
        let sandbox = TempDirGuard::new("lru-evict");
        let arbiter_home = sandbox.0.join("home");
        let r1 = sandbox.0.join("repo1");
        let r2 = sandbox.0.join("repo2");
        let r3 = sandbox.0.join("repo3");
        let f1 = r1.join("src/lib.rs");
        let f2 = r2.join("src/lib.rs");
        let f3 = r3.join("src/lib.rs");
        for (r, f) in [(&r1, &f1), (&r2, &f2), (&r3, &f3)] {
            write_file(&r.join("Cargo.toml"), "[package]\nname = \"r\"\n");
            write_file(f, "pub fn x() {}\n");
        }

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let cfg = test_config_with_mock(&script, &count_file, 0);
        let mgr = LspManager::new(arbiter_home, cfg);

        let k1 = mgr.resolve_key_for_file(&f1, &[r1.clone()]).unwrap();
        let k2 = mgr.resolve_key_for_file(&f2, &[r2.clone()]).unwrap();
        let k3 = mgr.resolve_key_for_file(&f3, &[r3.clone()]).unwrap();

        smol::block_on(async {
            let c1 = mgr.ensure_started(k1.clone()).await.expect("start k1");
            let c2 = mgr.ensure_started(k2.clone()).await.expect("start k2");
            // Ensure k2 has a strictly newer second-resolution last_used_secs than k1.
            std::thread::sleep(Duration::from_millis(1200));
            c2.touch();
            assert!(c2.last_used_secs() > c1.last_used_secs());

            let _c3 = mgr.ensure_started(k3.clone()).await.expect("start k3");

            let summaries = mgr.pool_summaries();
            assert_eq!(summaries.len(), 2);
            let active_keys: Vec<&LspKey> = summaries.iter().map(|s| &s.key).collect();
            assert!(!active_keys.contains(&&k1), "k1 (oldest) should be evicted");
            assert!(active_keys.contains(&&k2));
            assert!(active_keys.contains(&&k3));
            assert!(!c1.is_alive(), "evicted client must be shut down");

            mgr.shutdown_all_async().await;
        });
    }

    #[test]
    fn evict_idle_async_reclaims_timed_out_servers_and_keeps_active_ones() {
        let sandbox = TempDirGuard::new("idle-evict");
        let arbiter_home = sandbox.0.join("home");
        let r1 = sandbox.0.join("repo-idle");
        let r2 = sandbox.0.join("repo-active");
        let f1 = r1.join("src/lib.rs");
        let f2 = r2.join("src/lib.rs");
        write_file(&r1.join("Cargo.toml"), "[package]\nname = \"r1\"\n");
        write_file(&r2.join("Cargo.toml"), "[package]\nname = \"r2\"\n");
        write_file(&f1, "pub fn a() {}\n");
        write_file(&f2, "pub fn b() {}\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let cfg = test_config_with_mock(&script, &count_file, 0);
        let mgr = LspManager::new(arbiter_home, cfg);

        let k1 = mgr.resolve_key_for_file(&f1, &[r1.clone()]).unwrap();
        let k2 = mgr.resolve_key_for_file(&f2, &[r2.clone()]).unwrap();

        smol::block_on(async {
            let c1 = mgr.ensure_started(k1.clone()).await.expect("start k1");
            let c2 = mgr.ensure_started(k2.clone()).await.expect("start k2");

            std::thread::sleep(Duration::from_millis(2200));
            c2.touch();

            let evicted_count = mgr.evict_idle_async(2).await;
            assert_eq!(evicted_count, 1);
            assert!(!c1.is_alive(), "idle client c1 should be shut down");
            assert!(c2.is_alive(), "recently touched client c2 should remain alive");

            let summaries = mgr.pool_summaries();
            assert_eq!(summaries.len(), 1);
            assert_eq!(summaries[0].key, k2);

            mgr.shutdown_all_async().await;
            assert!(!c2.is_alive());
        });
    }

    #[test]
    fn status_reports_starting_during_inflight_and_stop_aborts_stale_launch() {
        let sandbox = TempDirGuard::new("inflight-stop-race");
        let arbiter_home = sandbox.0.join("home");
        let repo = sandbox.0.join("rust-race");
        let file = repo.join("src/lib.rs");
        write_file(&repo.join("Cargo.toml"), "[package]\nname = \"race\"\n");
        write_file(&file, "pub fn race() {}\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let cfg = test_config_with_mock(&script, &count_file, 250);
        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let key = mgr.resolve_key_for_file(&file, &[repo.clone()]).unwrap();

        let mgr_bg = Arc::clone(&mgr);
        let key_bg = key.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = smol::block_on(mgr_bg.ensure_started(key_bg));
            let _ = done_tx.send(res.is_err());
        });

        let mut saw_starting = false;
        for _ in 0..40 {
            if let Some(st) = mgr.status_for_file(&file, &[repo.clone()])
                && st.phase == LspPhase::Starting
            {
                saw_starting = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_starting, "inflight launch should report LspPhase::Starting");

        smol::block_on(mgr.stop_key(&key));
        let aborted = done_rx.recv_timeout(Duration::from_secs(3)).expect("leader finished");
        assert!(aborted, "stop_key during inflight must abort stale insertion");
        assert!(mgr.pool_summaries().is_empty(), "aborted client must not stay in pool");
    }

    #[test]
    fn stop_lang_async_stops_only_target_language_and_clears_inflight_and_errors() {
        let sandbox = TempDirGuard::new("stop-lang");
        let arbiter_home = sandbox.0.join("home");
        let r1 = sandbox.0.join("repo-1");
        let r2 = sandbox.0.join("repo-2");
        let go_f1 = r1.join("main.go");
        let go_f2 = r2.join("main.go");
        let rs_f1 = r1.join("src/lib.rs");
        let py_f1 = r1.join("app.py");
        write_file(&r1.join("go.mod"), "module r1\n");
        write_file(&r2.join("go.mod"), "module r2\n");
        write_file(&r1.join("Cargo.toml"), "[package]\nname = \"r1\"\n");
        write_file(&r1.join("pyproject.toml"), "[project]\nname = \"r1\"\n");
        write_file(&go_f1, "package main\n");
        write_file(&go_f2, "package main\n");
        write_file(&rs_f1, "pub fn ok() {}\n");
        write_file(&py_f1, "x = 1\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let mut cfg = test_config_with_mock(&script, &count_file, 0);
        cfg.global.max_active_servers = 4;
        // Make python fail to populate last_errors for Python
        cfg.python.command = Some(sandbox.0.join("missing-python-lsp").to_string_lossy().to_string());

        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let k_go_1 = mgr.resolve_key_for_file(&go_f1, &[r1.clone()]).unwrap();
        let k_go_2 = mgr.resolve_key_for_file(&go_f2, &[r2.clone()]).unwrap();
        let k_rs_1 = mgr.resolve_key_for_file(&rs_f1, &[r1.clone()]).unwrap();
        let k_py_1 = mgr.resolve_key_for_file(&py_f1, &[r1.clone()]).unwrap();

        smol::block_on(async {
            let c_go_1 = mgr.ensure_started(k_go_1.clone()).await.expect("start go 1");
            let c_go_2 = mgr.ensure_started(k_go_2.clone()).await.expect("start go 2");
            let c_rs_1 = mgr.ensure_started(k_rs_1.clone()).await.expect("start rs 1");
            let _ = mgr.ensure_started(k_py_1.clone()).await; // records last_errors for Python

            // Also inject a Go last_errors entry + an inflight Go waiter under a synthetic key
            let k_go_inflight = LspKey {
                repo_root: sandbox.0.join("repo-3"),
                lang_id: LspLangId::Go,
            };
            let (wait_tx, wait_rx) = async_channel::bounded(1);
            let (cancel_tx, _cancel_rx) = async_channel::bounded(1);
            let (done_tx, done_rx) = async_channel::bounded(1);
            drop(done_tx);
            let epoch_before = {
                let mut guard = mgr.state.write().unwrap();
                let ep = guard.epoch;
                guard.inflight.insert(
                    k_go_inflight.clone(),
                    InflightEntry {
                        epoch: ep,
                        waiters: vec![wait_tx],
                        cancel_tx,
                        done_rx,
                    },
                );
                guard.last_errors.insert(
                    k_go_inflight.clone(),
                    LspStatusSnapshot {
                        key: k_go_inflight.clone(),
                        server_label: "gopls".to_string(),
                        phase: LspPhase::Error {
                            message: "simulated".to_string(),
                        },
                        last_used_secs: 0,
                        opened_doc_count: 0,
                        consecutive_timeouts: 0,
                        recent_stderr: Vec::new(),
                    },
                );
                guard.epoch
            };

            let stopped = mgr.stop_lang_async(LspLangId::Go).await;
            assert_eq!(stopped, 2, "must stop both active Go instances");
            assert!(!c_go_1.is_alive());
            assert!(!c_go_2.is_alive());
            assert!(c_rs_1.is_alive(), "Rust client must remain untouched");

            let waiter_res = wait_rx.recv().await.expect("waiter notified");
            assert!(waiter_res.is_err());

            {
                let guard = mgr.state.read().unwrap();
                assert!(guard.epoch > epoch_before, "epoch must advance");
                assert!(guard.clients.keys().all(|k| k.lang_id != LspLangId::Go));
                assert!(guard.clients.contains_key(&k_rs_1));
                assert!(guard.inflight.is_empty());
                assert!(guard.last_errors.keys().all(|k| k.lang_id != LspLangId::Go));
                assert!(
                    guard.last_errors.contains_key(&k_py_1),
                    "other language errors must be preserved"
                );
            }

            mgr.shutdown_all_async().await;
        });
    }

    #[test]
    fn stop_lang_async_cancels_and_awaits_starting_inflight_child_process() {
        let sandbox = TempDirGuard::new("stop-lang-starting");
        let arbiter_home = sandbox.0.join("home");
        let r1 = sandbox.0.join("repo-go");
        let go_f = r1.join("main.go");
        write_file(&r1.join("go.mod"), "module r1\n");
        write_file(&go_f, "package main\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        // Slow initialize (5000ms) simulates a child process stuck in Starting/initialize
        let cfg = test_config_with_mock(&script, &count_file, 5000);
        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let k_go = mgr.resolve_key_for_file(&go_f, &[r1.clone()]).unwrap();

        let mgr_bg = Arc::clone(&mgr);
        let k_bg = k_go.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = smol::block_on(mgr_bg.ensure_started(k_bg));
            let _ = tx.send(res.is_err());
        });

        let mut saw_starting = false;
        for _ in 0..80 {
            if let Some(st) = mgr.status_for_file(&go_f, &[r1.clone()])
                && st.phase == LspPhase::Starting
            {
                saw_starting = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_starting, "expected Go LSP to enter Starting state");

        let t0 = std::time::Instant::now();
        let stopped = smol::block_on(mgr.stop_lang_async(LspLangId::Go));
        assert_eq!(stopped, 0, "no client had reached Ready/clients yet");
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "stop_lang_async must abort Starting child quickly, took {:?}",
            t0.elapsed()
        );
        let leader_err = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("leader must have exited before or with stop_lang_async");
        assert!(leader_err, "cancelled ensure_started must fail cleanly");
        assert!(mgr.pool_summaries().is_empty());
        {
            let guard = mgr.state.read().unwrap();
            assert!(guard.inflight.is_empty());
        }
    }

    #[test]
    fn stop_repo_async_stops_target_repo_and_submodules_without_affecting_prefix_siblings() {
        let sandbox = TempDirGuard::new("stop-repo-prefix");
        let arbiter_home = sandbox.0.join("home");
        let ws_dir = sandbox.0.join("ws");
        let app_root = ws_dir.join("app");
        let app_sub = app_root.join("sub-mod");
        let app_v2_root = ws_dir.join("app-v2");

        let f_app = app_root.join("src/lib.rs");
        let f_sub = app_sub.join("main.go");
        let f_app_v2 = app_v2_root.join("src/lib.rs");
        let f_app_py = app_root.join("helper.py");
        let f_v2_py = app_v2_root.join("helper.py");

        write_file(&app_root.join("Cargo.toml"), "[package]\nname = \"app\"\n");
        write_file(&app_sub.join("go.mod"), "module app/sub\n");
        write_file(
            &app_v2_root.join("Cargo.toml"),
            "[package]\nname = \"app-v2\"\n",
        );
        write_file(&f_app, "pub fn app() {}\n");
        write_file(&f_sub, "package main\n");
        write_file(&f_app_v2, "pub fn v2() {}\n");
        write_file(&f_app_py, "x = 1\n");
        write_file(&f_v2_py, "y = 2\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let mut cfg = test_config_with_mock(&script, &count_file, 0);
        cfg.global.max_active_servers = 6;
        cfg.python.command = Some(
            sandbox
                .0
                .join("missing-python-lsp")
                .to_string_lossy()
                .to_string(),
        );

        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let k_app = mgr
            .resolve_key_for_file(&f_app, std::slice::from_ref(&app_root))
            .unwrap();
        let k_sub = mgr
            .resolve_key_for_file(&f_sub, std::slice::from_ref(&app_root))
            .unwrap();
        let k_app_v2 = mgr
            .resolve_key_for_file(&f_app_v2, std::slice::from_ref(&app_v2_root))
            .unwrap();
        let k_app_py = mgr
            .resolve_key_for_file(&f_app_py, std::slice::from_ref(&app_root))
            .unwrap();
        let k_v2_py = mgr
            .resolve_key_for_file(&f_v2_py, std::slice::from_ref(&app_v2_root))
            .unwrap();

        smol::block_on(async {
            let c_app = mgr.ensure_started(k_app.clone()).await.expect("start app");
            let c_sub = mgr.ensure_started(k_sub.clone()).await.expect("start sub");
            let c_v2 = mgr
                .ensure_started(k_app_v2.clone())
                .await
                .expect("start app-v2");
            let _ = mgr.ensure_started(k_app_py.clone()).await;
            let _ = mgr.ensure_started(k_v2_py.clone()).await;

            let k_inflight = LspKey {
                repo_root: app_root.join("nested-inflight"),
                lang_id: LspLangId::Rust,
            };
            let (wait_tx, wait_rx) = async_channel::bounded(1);
            let (cancel_tx, _cancel_rx) = async_channel::bounded(1);
            let (done_tx, done_rx) = async_channel::bounded(1);
            drop(done_tx);
            let epoch_before = {
                let mut guard = mgr.state.write().unwrap();
                let ep = guard.epoch;
                guard.inflight.insert(
                    k_inflight.clone(),
                    InflightEntry {
                        epoch: ep,
                        waiters: vec![wait_tx],
                        cancel_tx,
                        done_rx,
                    },
                );
                guard.epoch
            };

            let stopped = mgr.stop_repo_async(&app_root).await;
            assert_eq!(stopped, 2, "must stop /ws/app and /ws/app/sub-mod only");
            assert!(!c_app.is_alive());
            assert!(!c_sub.is_alive());
            assert!(
                c_v2.is_alive(),
                "/ws/app-v2 must NOT be affected by stopping /ws/app"
            );

            let waiter_res = wait_rx.recv().await.expect("waiter notified");
            assert!(waiter_res.is_err());

            {
                let guard = mgr.state.read().unwrap();
                assert!(guard.epoch > epoch_before, "epoch must advance");
                assert!(!guard.clients.contains_key(&k_app));
                assert!(!guard.clients.contains_key(&k_sub));
                assert!(guard.clients.contains_key(&k_app_v2));
                assert!(guard.inflight.is_empty());
                assert!(!guard.last_errors.contains_key(&k_app_py));
                assert!(
                    guard.last_errors.contains_key(&k_v2_py),
                    "/ws/app-v2 error state must be preserved"
                );
            }

            mgr.shutdown_all_async().await;
        });
    }

    #[test]
    fn stop_repo_async_cancels_and_awaits_starting_inflight_child_process() {
        let sandbox = TempDirGuard::new("stop-repo-starting");
        let arbiter_home = sandbox.0.join("home");
        let repo = sandbox.0.join("app");
        let file = repo.join("src/lib.rs");
        write_file(&repo.join("Cargo.toml"), "[package]\nname = \"app\"\n");
        write_file(&file, "pub fn app() {}\n");

        let script = write_mock_lsp_script(&sandbox.0, "mock_lsp.py");
        let count_file = sandbox.0.join("spawns.log");
        let cfg = test_config_with_mock(&script, &count_file, 5000);
        let mgr = Arc::new(LspManager::new(arbiter_home, cfg));
        let key = mgr
            .resolve_key_for_file(&file, std::slice::from_ref(&repo))
            .unwrap();

        let mgr_bg = Arc::clone(&mgr);
        let key_bg = key.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = smol::block_on(mgr_bg.ensure_started(key_bg));
            let _ = tx.send(res.is_err());
        });

        let mut saw_starting = false;
        for _ in 0..80 {
            if let Some(st) = mgr.status_for_file(&file, std::slice::from_ref(&repo))
                && st.phase == LspPhase::Starting
            {
                saw_starting = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_starting, "expected LSP to enter Starting state");

        let t0 = std::time::Instant::now();
        let stopped = smol::block_on(mgr.stop_repo_async(&repo));
        assert_eq!(stopped, 0);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "stop_repo_async must abort Starting child quickly, took {:?}",
            t0.elapsed()
        );
        let leader_err = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("leader must have exited");
        assert!(leader_err, "cancelled ensure_started must fail cleanly");
        assert!(mgr.pool_summaries().is_empty());
        assert!(mgr.state.read().unwrap().inflight.is_empty());
    }
}
