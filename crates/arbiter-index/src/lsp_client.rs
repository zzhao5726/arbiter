use crate::lsp_registry::{LspLangId, LspServerSpec};
use crate::lsp_uri::{
    LspLocationHit, LspTargetUri, MAX_JAR_ENTRY_BYTES, char_col_1based_to_utf16_col,
    parse_location_hits, parse_lsp_uri, path_to_uri_string, resolve_hit_char_columns,
    utf16_col_0based_to_char_col_1based,
};
use crate::model::SymbolKind;
use anyhow::{Context, Result, anyhow};
use futures_lite::future;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HIGH_QUEUE_CAP: usize = 256;
const LOW_QUEUE_CAP: usize = 32;
const MAX_RPC_FRAME_BYTES: usize = 32 * 1024 * 1024;
const STDERR_RING_CAPACITY: usize = 200;
const STDERR_LINE_MAX_CHARS: usize = 1024;
const CLASS_FILE_CACHE_CAPACITY: usize = 32;
const CONSECUTIVE_TIMEOUT_THRESHOLD: u32 = 5;

const NAV_REQUEST_TIMEOUT: Duration = Duration::from_millis(2500);
const HOVER_REQUEST_TIMEOUT: Duration = Duration::from_millis(800);
const SHUTDOWN_RPC_TIMEOUT: Duration = Duration::from_millis(800);
const PROCESS_EXIT_POLL_TIMEOUT: Duration = Duration::from_millis(500);
const PROCESS_EXIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

const PHASE_IDLE: u8 = 0;
const PHASE_STARTING: u8 = 1;
const PHASE_INDEXING: u8 = 2;
const PHASE_READY: u8 = 3;
const PHASE_ERROR: u8 = 4;

const CIRCUIT_BREAKER_ERR_MSG: &str = "LSP 连续请求超时，已熔断并回退轻索引";

/// 多语言多仓库 LSP 会话隔离键。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LspKey {
    pub repo_root: PathBuf,
    pub lang_id: LspLangId,
}

/// LSP 客户端实时生命周期阶段。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LspPhase {
    #[default]
    Idle,
    Starting,
    Indexing {
        title: String,
        percent: Option<u8>,
    },
    Ready,
    Error {
        message: String,
    },
}

/// 用于 UI 展示与诊断的完整状态快照。
#[derive(Debug, Clone)]
pub struct LspStatusSnapshot {
    pub key: LspKey,
    pub server_label: String,
    pub phase: LspPhase,
    pub last_used_secs: u64,
    pub opened_doc_count: usize,
    pub consecutive_timeouts: u32,
    pub recent_stderr: Vec<String>,
}

/// 外部 LSP 进程声明的服务端能力集。
#[derive(Debug, Clone, Default)]
pub struct LspServerCapabilities {
    pub hover: bool,
    pub definition: bool,
    pub implementation: bool,
    pub type_definition: bool,
    pub references: bool,
    pub document_symbol: bool,
    pub workspace_symbol: bool,
    pub class_file_contents: bool,
}

/// 全局符号搜索（`workspace/symbol`）命中条目。
#[derive(Debug, Clone)]
pub struct WorkspaceSymbolHit {
    pub name: String,
    pub container_name: Option<String>,
    pub kind: SymbolKind,
    pub location: LspLocationHit,
    pub from_lsp: bool,
}

/// 文档符号树节点（`textDocument/documentSymbol`）。
#[derive(Debug, Clone)]
pub struct DocumentSymbolNode {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub children: Vec<DocumentSymbolNode>,
}

type PendingSender = async_channel::Sender<Result<Value>>;
type PendingMap = Arc<Mutex<HashMap<u64, PendingSender>>>;

enum SelectedFrame {
    High(Vec<u8>),
    Low(Vec<u8>),
}

struct SharedStatus {
    phase_code: AtomicU8,
    status_version: AtomicU64,
    phase: RwLock<LspPhase>,
    stderr_buf: Mutex<VecDeque<String>>,
}

impl SharedStatus {
    fn new(initial_phase: LspPhase) -> Self {
        let code = phase_to_code(&initial_phase);
        Self {
            phase_code: AtomicU8::new(code),
            status_version: AtomicU64::new(1),
            phase: RwLock::new(initial_phase),
            stderr_buf: Mutex::new(VecDeque::with_capacity(STDERR_RING_CAPACITY)),
        }
    }

    fn set_phase(&self, new_phase: LspPhase) {
        let code = phase_to_code(&new_phase);
        if let Ok(mut guard) = self.phase.write() {
            *guard = new_phase;
        }
        self.phase_code.store(code, Ordering::Release);
        self.status_version.fetch_add(1, Ordering::Release);
    }

    fn push_stderr(&self, raw_line: &str) {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return;
        }
        let truncated: String = if trimmed.chars().count() > STDERR_LINE_MAX_CHARS {
            trimmed.chars().take(STDERR_LINE_MAX_CHARS).collect()
        } else {
            trimmed.to_string()
        };
        if let Ok(mut buf) = self.stderr_buf.lock() {
            if buf.len() >= STDERR_RING_CAPACITY {
                buf.pop_front();
            }
            buf.push_back(truncated);
        }
        self.status_version.fetch_add(1, Ordering::Release);
    }

    fn recent_stderr(&self) -> Vec<String> {
        self.stderr_buf
            .lock()
            .map(|buf| buf.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn recent_stderr_summary(&self, max_lines: usize) -> Option<String> {
        let lines = self.recent_stderr();
        if lines.is_empty() {
            return None;
        }
        let start = lines.len().saturating_sub(max_lines);
        Some(lines[start..].join(" | "))
    }

    fn snapshot_phase(&self) -> LspPhase {
        self.phase
            .read()
            .map(|p| p.clone())
            .unwrap_or(LspPhase::Idle)
    }
}

#[derive(Clone)]
struct ShutdownHandle {
    alive: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    high_tx: async_channel::Sender<Vec<u8>>,
    low_tx: async_channel::Sender<Vec<u8>>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    child: Arc<Mutex<Option<Child>>>,
    status: Arc<SharedStatus>,
}

impl ShutdownHandle {
    async fn shutdown_async(&self, send_rpc: bool, preserve_error_phase: bool) {
        let was_alive = self.alive.swap(false, Ordering::AcqRel);
        self.shutting_down.store(true, Ordering::Release);

        if !preserve_error_phase && self.status.phase_code.load(Ordering::Acquire) != PHASE_ERROR {
            self.status.set_phase(LspPhase::Idle);
        }

        let child_opt = self.child.lock().ok().and_then(|mut g| g.take());
        let Some(mut child) = child_opt else {
            self.high_tx.close();
            self.low_tx.close();
            drain_pending_with_err(&self.pending, "LSP 客户端已关闭");
            return;
        };

        let already_exited = matches!(child.try_wait(), Ok(Some(_)));
        if !already_exited && (was_alive || send_rpc) {
            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = async_channel::bounded::<Result<Value>>(1);
            if let Ok(mut map) = self.pending.lock() {
                map.insert(req_id, tx);
            }
            if let Ok(frame) = build_request_frame(req_id, "shutdown", Value::Null)
                && self.high_tx.try_send(frame).is_ok()
            {
                let _ = future::or(
                    async {
                        let _ = rx.recv().await;
                    },
                    async {
                        smol::Timer::after(SHUTDOWN_RPC_TIMEOUT).await;
                    },
                )
                .await;
            }
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&req_id);
            }

            if let Ok(exit_frame) = build_notification_frame("exit", Value::Null) {
                let _ = self.high_tx.try_send(exit_frame);
            }
        }

        // 先关闭通道触发 Writer 线程把排队的 exit 帧 flush 后退出，再异步等待子进程收敛
        self.low_tx.close();
        self.high_tx.close();

        if !matches!(child.try_wait(), Ok(Some(_))) {
            let deadline = std::time::Instant::now() + PROCESS_EXIT_POLL_TIMEOUT;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        smol::Timer::after(PROCESS_EXIT_POLL_INTERVAL).await;
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }

        drain_pending_with_err(&self.pending, "LSP 客户端已关闭");
    }
}

struct ClassFileLruCache {
    entries: VecDeque<(String, String)>,
}

impl ClassFileLruCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(CLASS_FILE_CACHE_CAPACITY),
        }
    }

    fn get(&mut self, uri: &str) -> Option<String> {
        let pos = self.entries.iter().position(|(k, _)| k == uri)?;
        let item = self.entries.remove(pos)?;
        let val = item.1.clone();
        self.entries.push_back(item);
        Some(val)
    }

    fn insert(&mut self, uri: String, content: String) {
        if content.len() > MAX_JAR_ENTRY_BYTES {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &uri) {
            self.entries.remove(pos);
        }
        if self.entries.len() >= CLASS_FILE_CACHE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((uri, content));
    }
}

struct PendingRequestGuard {
    req_id: u64,
    pending: PendingMap,
    high_tx: async_channel::Sender<Vec<u8>>,
    completed: bool,
}

impl PendingRequestGuard {
    fn new(req_id: u64, pending: PendingMap, high_tx: async_channel::Sender<Vec<u8>>) -> Self {
        Self {
            req_id,
            pending,
            high_tx,
            completed: false,
        }
    }

    fn disarm(&mut self) {
        self.completed = true;
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if !self.completed {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&self.req_id);
            }
            if let Ok(cancel) =
                build_notification_frame("$/cancelRequest", json!({ "id": self.req_id }))
            {
                let _ = self.high_tx.try_send(cancel);
            }
        }
    }
}

/// 单 LSP 进程的真·异步双工 Actor 客户端。
pub struct AsyncLspClient {
    key: LspKey,
    server_label: String,
    status: Arc<SharedStatus>,
    alive: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    last_used_secs: AtomicU64,
    consecutive_timeouts: AtomicU32,
    opened_docs: Mutex<HashMap<PathBuf, i32>>,
    capabilities: RwLock<LspServerCapabilities>,
    next_id: Arc<AtomicU64>,
    pending: PendingMap,
    high_tx: async_channel::Sender<Vec<u8>>,
    low_tx: async_channel::Sender<Vec<u8>>,
    shutdown_handle: ShutdownHandle,
    class_file_cache: Mutex<ClassFileLruCache>,
}

impl Drop for AsyncLspClient {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.shutting_down.store(true, Ordering::Release);
        self.high_tx.close();
        self.low_tx.close();
        if let Ok(mut guard) = self.shutdown_handle.child.lock()
            && let Some(mut child) = guard.take()
            && !matches!(child.try_wait(), Ok(Some(_)))
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl AsyncLspClient {
    /// 启动子进程、拉起异步双工 Actor 线程并完成 `initialize` / `initialized` 握手。
    pub async fn spawn_and_initialize(key: LspKey, spec: LspServerSpec) -> Result<Arc<Self>> {
        Self::spawn_and_initialize_cancellable(key, spec, None).await
    }

    /// 启动子进程、拉起异步双工 Actor 线程并完成 `initialize` / `initialized` 握手（支持外部取消信号提前终止子进程）。
    pub async fn spawn_and_initialize_cancellable(
        key: LspKey,
        spec: LspServerSpec,
        cancel_rx: Option<async_channel::Receiver<()>>,
    ) -> Result<Arc<Self>> {
        if cancel_rx
            .as_ref()
            .is_some_and(|rx| rx.is_closed() || !rx.is_empty())
        {
            return Err(anyhow!("LSP 启动在启动子进程前已取消"));
        }

        let mut cmd = Command::new(&spec.command);
        cmd.args(&spec.args)
            .current_dir(&key.repo_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "启动 {} LSP 服务失败: {}",
                spec.server_label,
                spec.command.display()
            )
        })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("LSP stdin 不可用"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("LSP stdout 不可用"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("LSP stderr 不可用"))?;

        let (high_tx, high_rx) = async_channel::bounded::<Vec<u8>>(HIGH_QUEUE_CAP);
        let (low_tx, low_rx) = async_channel::bounded::<Vec<u8>>(LOW_QUEUE_CAP);

        let status = Arc::new(SharedStatus::new(LspPhase::Starting));
        let alive = Arc::new(AtomicBool::new(true));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        let shutdown_handle = ShutdownHandle {
            alive: alive.clone(),
            shutting_down: shutting_down.clone(),
            high_tx: high_tx.clone(),
            low_tx: low_tx.clone(),
            pending: pending.clone(),
            next_id: next_id.clone(),
            child: child_arc,
            status: status.clone(),
        };

        let client = Arc::new(Self {
            key: key.clone(),
            server_label: spec.server_label.clone(),
            status: status.clone(),
            alive: alive.clone(),
            shutting_down: shutting_down.clone(),
            last_used_secs: AtomicU64::new(now_secs()),
            consecutive_timeouts: AtomicU32::new(0),
            opened_docs: Mutex::new(HashMap::new()),
            capabilities: RwLock::new(LspServerCapabilities::default()),
            next_id,
            pending: pending.clone(),
            high_tx: high_tx.clone(),
            low_tx,
            shutdown_handle,
            class_file_cache: Mutex::new(ClassFileLruCache::new()),
        });

        spawn_stderr_thread(stderr, status.clone());
        spawn_writer_thread(stdin, high_rx, low_rx, alive.clone());
        spawn_reader_thread(
            stdout,
            high_tx,
            pending,
            alive,
            shutting_down,
            status,
            spec.workspace_configuration.clone(),
        );

        let init_timeout = Duration::from_millis(spec.init_timeout_ms.max(100));
        let init_params = build_initialize_params(&key.repo_root, &spec.initialization_options);
        let init_res = if let Some(ref cancel_rx) = cancel_rx {
            enum InitRace {
                Rpc(Result<Value>),
                Cancelled,
            }
            match futures_lite::future::or(
                async {
                    InitRace::Rpc(
                        client
                            .send_request_raw("initialize", init_params, true, init_timeout, false)
                            .await,
                    )
                },
                async {
                    let _ = cancel_rx.recv().await;
                    InitRace::Cancelled
                },
            )
            .await
            {
                InitRace::Rpc(res) => res,
                InitRace::Cancelled => {
                    client.shutdown_handle.shutdown_async(false, true).await;
                    return Err(anyhow!("LSP 启动在初始化阶段被取消"));
                }
            }
        } else {
            client
                .send_request_raw("initialize", init_params, true, init_timeout, false)
                .await
        };

        let init_val = match init_res {
            Ok(val) => val,
            Err(err) => {
                let stderr_tail = client
                    .status
                    .recent_stderr_summary(3)
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                let msg = format!("LSP 初始化失败: {err}{stderr_tail}");
                client.status.set_phase(LspPhase::Error { message: msg });
                client.shutdown_handle.shutdown_async(false, true).await;
                return Err(err);
            }
        };

        let parsed_caps = parse_server_capabilities(&init_val, &spec);
        if let Ok(mut caps) = client.capabilities.write() {
            *caps = parsed_caps;
        }

        if let Err(err) = client.send_notification_high("initialized", json!({})) {
            let msg = format!("发送 initialized 通知失败: {err}");
            client.status.set_phase(LspPhase::Error { message: msg });
            client.shutdown_handle.shutdown_async(false, true).await;
            return Err(err);
        }

        if client.phase_code() == PHASE_STARTING {
            client.status.set_phase(LspPhase::Ready);
        }
        client.touch();
        Ok(client)
    }

    pub fn key(&self) -> &LspKey {
        &self.key
    }

    pub fn server_label(&self) -> &str {
        &self.server_label
    }

    /// 纯原子读取阶段码（`0=Idle, 1=Starting, 2=Indexing, 3=Ready, 4=Error`），零锁。
    pub fn phase_code(&self) -> u8 {
        self.status.phase_code.load(Ordering::Acquire)
    }

    /// 纯原子读取状态版本号，零锁。
    pub fn status_version(&self) -> u64 {
        self.status.status_version.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        self.phase_code() == PHASE_READY && self.is_alive()
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn last_used_secs(&self) -> u64 {
        self.last_used_secs.load(Ordering::Relaxed)
    }

    pub fn touch(&self) {
        self.last_used_secs.store(now_secs(), Ordering::Relaxed);
    }

    pub fn status_snapshot(&self) -> LspStatusSnapshot {
        let opened_doc_count = self.opened_docs.lock().map(|m| m.len()).unwrap_or(0);
        LspStatusSnapshot {
            key: self.key.clone(),
            server_label: self.server_label.clone(),
            phase: self.status.snapshot_phase(),
            last_used_secs: self.last_used_secs(),
            opened_doc_count,
            consecutive_timeouts: self.consecutive_timeouts.load(Ordering::Acquire),
            recent_stderr: self.status.recent_stderr(),
        }
    }

    pub fn capabilities(&self) -> LspServerCapabilities {
        self.capabilities
            .read()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    pub fn recent_stderr(&self) -> Vec<String> {
        self.status.recent_stderr()
    }

    pub fn did_open(&self, file: &Path, language_id: &str, version: i32, text: &str) -> Result<()> {
        self.ensure_alive()?;
        if let Ok(mut docs) = self.opened_docs.lock() {
            docs.insert(file.to_path_buf(), version);
        }
        let params = json!({
            "textDocument": {
                "uri": path_to_uri_string(file),
                "languageId": language_id,
                "version": version,
                "text": text,
            }
        });
        self.send_notification_high("textDocument/didOpen", params)?;
        self.touch();
        Ok(())
    }

    pub fn did_change(&self, file: &Path, version: i32, text: &str) -> Result<()> {
        self.ensure_alive()?;
        if let Ok(mut docs) = self.opened_docs.lock() {
            docs.insert(file.to_path_buf(), version);
        }
        let params = json!({
            "textDocument": {
                "uri": path_to_uri_string(file),
                "version": version,
            },
            "contentChanges": [{ "text": text }]
        });
        self.send_notification_high("textDocument/didChange", params)?;
        self.touch();
        Ok(())
    }

    pub fn did_save(&self, file: &Path, text: Option<&str>) -> Result<()> {
        self.ensure_alive()?;
        let mut params = json!({
            "textDocument": { "uri": path_to_uri_string(file) }
        });
        if let Some(t) = text {
            params["text"] = json!(t);
        }
        self.send_notification_high("textDocument/didSave", params)?;
        self.touch();
        Ok(())
    }

    pub fn did_close(&self, file: &Path) -> Result<()> {
        self.ensure_alive()?;
        if let Ok(mut docs) = self.opened_docs.lock() {
            docs.remove(file);
        }
        let params = json!({
            "textDocument": { "uri": path_to_uri_string(file) }
        });
        self.send_notification_high("textDocument/didClose", params)?;
        self.touch();
        Ok(())
    }

    pub async fn definition(
        &self,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/definition",
            file,
            line_1,
            col_1,
            line_text,
            None,
        )
        .await
    }

    pub async fn implementation(
        &self,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/implementation",
            file,
            line_1,
            col_1,
            line_text,
            None,
        )
        .await
    }

    pub async fn type_definition(
        &self,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/typeDefinition",
            file,
            line_1,
            col_1,
            line_text,
            None,
        )
        .await
    }

    pub async fn references(
        &self,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
        include_declaration: bool,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/references",
            file,
            line_1,
            col_1,
            line_text,
            Some(json!({ "includeDeclaration": include_declaration })),
        )
        .await
    }

    pub async fn hover(
        &self,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
    ) -> Result<Option<String>> {
        self.ensure_alive()?;
        let params = position_params(file, line_1, col_1, line_text);
        let val = self
            .send_request_raw("textDocument/hover", params, false, HOVER_REQUEST_TIMEOUT, true)
            .await?;
        Ok(parse_hover_markdown(&val))
    }

    pub async fn document_symbol(&self, file: &Path) -> Result<Vec<DocumentSymbolNode>> {
        self.ensure_alive()?;
        let params = json!({
            "textDocument": { "uri": path_to_uri_string(file) }
        });
        let val = self
            .send_request_raw(
                "textDocument/documentSymbol",
                params,
                true,
                NAV_REQUEST_TIMEOUT,
                true,
            )
            .await?;
        let file_text = std::fs::read_to_string(file).ok();
        let line_refs: Option<Vec<&str>> = file_text.as_deref().map(|t| t.split('\n').collect());
        Ok(parse_document_symbols(&val, line_refs.as_deref()))
    }

    pub async fn workspace_symbol(&self, query: &str) -> Result<Vec<WorkspaceSymbolHit>> {
        self.ensure_alive()?;
        let params = json!({ "query": query });
        let val = self
            .send_request_raw(
                "workspace/symbol",
                params,
                true,
                NAV_REQUEST_TIMEOUT,
                true,
            )
            .await?;
        Ok(parse_workspace_symbols(&val))
    }

    pub async fn class_file_contents(&self, uri: &str) -> Result<String> {
        if let Ok(mut cache) = self.class_file_cache.lock()
            && let Some(cached) = cache.get(uri)
        {
            self.touch();
            return Ok(cached);
        }

        self.ensure_alive()?;
        let params = json!({ "uri": uri });
        let val = self
            .send_request_raw(
                "java/classFileContents",
                params,
                true,
                NAV_REQUEST_TIMEOUT,
                true,
            )
            .await?;
        let text = val
            .as_str()
            .ok_or_else(|| anyhow!("java/classFileContents 返回空或非字符串内容"))?
            .to_string();

        if let Ok(mut cache) = self.class_file_cache.lock() {
            cache.insert(uri.to_string(), text.clone());
        }
        Ok(text)
    }

    /// 异步优雅关闭并回收子进程，支持幂等多次调用。
    pub async fn shutdown_async(&self) {
        self.shutdown_handle.shutdown_async(true, false).await;
    }

    fn ensure_alive(&self) -> Result<()> {
        if !self.is_alive() {
            return Err(anyhow!("LSP 进程不可用"));
        }
        Ok(())
    }

    async fn request_locations(
        &self,
        method: &str,
        file: &Path,
        line_1: u32,
        col_1: u32,
        line_text: Option<&str>,
        context: Option<Value>,
    ) -> Result<Vec<LspLocationHit>> {
        self.ensure_alive()?;
        let mut params = position_params(file, line_1, col_1, line_text);
        if let Some(ctx) = context {
            params["context"] = ctx;
        }
        let val = self
            .send_request_raw(method, params, true, NAV_REQUEST_TIMEOUT, true)
            .await?;
        let mut hits = parse_location_hits(&val);
        for hit in &mut hits {
            resolve_hit_char_columns(hit, None);
        }
        Ok(hits)
    }

    fn send_notification_high(&self, method: &str, params: Value) -> Result<()> {
        let frame = build_notification_frame(method, params)?;
        self.high_tx
            .try_send(frame)
            .map_err(|err| anyhow!("投递 LSP 通知 `{method}` 失败: {err}"))
    }

    async fn send_request_raw(
        &self,
        method: &str,
        params: Value,
        high_priority: bool,
        timeout: Duration,
        count_timeouts: bool,
    ) -> Result<Value> {
        let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = build_request_frame(req_id, method, params)?;
        let (tx, rx) = async_channel::bounded::<Result<Value>>(1);

        if let Ok(mut map) = self.pending.lock() {
            map.insert(req_id, tx);
        }

        let target_tx = if high_priority {
            &self.high_tx
        } else {
            &self.low_tx
        };

        let mut guard = PendingRequestGuard::new(req_id, self.pending.clone(), self.high_tx.clone());
        if let Err(err) = target_tx.try_send(frame) {
            // 队列满丢弃或通道已关闭时未发送出包，不应发送 $/cancelRequest 或计入连续超时
            guard.disarm();
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&req_id);
            }
            return Err(anyhow!("LSP 发送队列不可用 (`{method}`): {err}"));
        }

        self.touch();

        let wait_result = future::or(
            async { Some(rx.recv().await) },
            async {
                smol::Timer::after(timeout).await;
                None
            },
        )
        .await;

        match wait_result {
            Some(Ok(rpc_res)) => {
                guard.disarm();
                if self.consecutive_timeouts.swap(0, Ordering::AcqRel) > 0 {
                    self.status.status_version.fetch_add(1, Ordering::Release);
                }
                rpc_res
            }
            Some(Err(_closed)) => {
                guard.disarm();
                Err(anyhow!("LSP 通道已关闭 (`{method}`)"))
            }
            None => {
                // guard 在此处或函数返回时 Drop 自动清理 pending 并发送 $/cancelRequest
                drop(guard);
                if count_timeouts
                    && self.phase_code() == PHASE_READY
                    && !self.shutting_down.load(Ordering::Acquire)
                {
                    let count = self.consecutive_timeouts.fetch_add(1, Ordering::AcqRel) + 1;
                    self.status.status_version.fetch_add(1, Ordering::Release);
                    if count >= CONSECUTIVE_TIMEOUT_THRESHOLD
                        && !self.shutting_down.swap(true, Ordering::AcqRel)
                    {
                        self.alive.store(false, Ordering::Release);
                        self.status.set_phase(LspPhase::Error {
                            message: CIRCUIT_BREAKER_ERR_MSG.to_string(),
                        });
                        let handle = self.shutdown_handle.clone();
                        let _ = std::thread::Builder::new()
                            .name("arbiter-lsp-circuit-shutdown".to_string())
                            .spawn(move || {
                                future::block_on(handle.shutdown_async(true, true));
                            });
                    }
                }
                Err(anyhow!("LSP 请求 `{method}` 超时 ({}ms)", timeout.as_millis()))
            }
        }
    }
}

fn spawn_stderr_thread(stderr: ChildStderr, status: Arc<SharedStatus>) {
    let _ = std::thread::Builder::new()
        .name("arbiter-lsp-stderr".to_string())
        .spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::with_capacity(256);
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        status.push_stderr(&line);
                    }
                }
            }
        });
}

fn spawn_writer_thread(
    stdin: ChildStdin,
    high_rx: async_channel::Receiver<Vec<u8>>,
    low_rx: async_channel::Receiver<Vec<u8>>,
    alive: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("arbiter-lsp-writer".to_string())
        .spawn(move || {
            let mut writer = BufWriter::new(stdin);
            loop {
                let first = match high_rx.try_recv() {
                    Ok(bytes) => Some(SelectedFrame::High(bytes)),
                    Err(async_channel::TryRecvError::Empty) => {
                        let sel = future::block_on(future::or(
                            async { high_rx.recv().await.map(SelectedFrame::High) },
                            async { low_rx.recv().await.map(SelectedFrame::Low) },
                        ));
                        sel.ok()
                    }
                    Err(async_channel::TryRecvError::Closed) => None,
                };

                let Some(frame) = first else {
                    while let Ok(bytes) = high_rx.try_recv() {
                        if writer.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    let _ = writer.flush();
                    break;
                };

                let bytes = match frame {
                    SelectedFrame::High(b) | SelectedFrame::Low(b) => b,
                };
                if writer.write_all(&bytes).is_err() {
                    alive.store(false, Ordering::Release);
                    break;
                }

                // 批处理排空就绪帧后统一 flush，高优先级始终优先
                loop {
                    if let Ok(b) = high_rx.try_recv() {
                        if writer.write_all(&b).is_err() {
                            alive.store(false, Ordering::Release);
                            let _ = writer.flush();
                            return;
                        }
                        continue;
                    }
                    if let Ok(b) = low_rx.try_recv() {
                        if writer.write_all(&b).is_err() {
                            alive.store(false, Ordering::Release);
                            let _ = writer.flush();
                            return;
                        }
                        continue;
                    }
                    break;
                }

                if writer.flush().is_err() {
                    alive.store(false, Ordering::Release);
                    break;
                }
            }
        });
}

fn spawn_reader_thread(
    stdout: ChildStdout,
    high_tx: async_channel::Sender<Vec<u8>>,
    pending: PendingMap,
    alive: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    status: Arc<SharedStatus>,
    workspace_configuration: Value,
) {
    let _ = std::thread::Builder::new()
        .name("arbiter-lsp-reader".to_string())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut active_progress: HashMap<String, (String, Option<u8>)> = HashMap::new();
            let mut saw_language_status = false;
            let mut service_ready = false;

            loop {
                match read_rpc_frame(&mut reader) {
                    Ok(Some(msg)) => {
                        let method_opt = msg.get("method").and_then(|v| v.as_str());
                        let id_opt = msg.get("id").filter(|v| !v.is_null());

                        if let Some(method) = method_opt {
                            if let Some(req_id) = id_opt {
                                // Server -> Client Request：绝不在 Reader 写 stdin，投回 High 队列
                                let reply = build_server_request_reply(
                                    req_id,
                                    method,
                                    msg.get("params"),
                                    &workspace_configuration,
                                );
                                if let Ok(bytes) = encode_json_frame(&reply) {
                                    let _ = high_tx.try_send(bytes);
                                }
                            } else {
                                handle_server_notification(
                                    method,
                                    msg.get("params"),
                                    &status,
                                    &mut active_progress,
                                    &mut saw_language_status,
                                    &mut service_ready,
                                );
                            }
                            continue;
                        }

                        if let Some(id_val) = id_opt.and_then(|v| v.as_u64()) {
                            let sender = pending.lock().ok().and_then(|mut m| m.remove(&id_val));
                            if let Some(tx) = sender {
                                let reply = if let Some(err) = msg.get("error").filter(|v| !v.is_null())
                                {
                                    Err(anyhow!("LSP error: {err}"))
                                } else {
                                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                                };
                                let _ = tx.try_send(reply);
                            }
                        }
                    }
                    Ok(None) => {
                        handle_reader_eof(&alive, &shutting_down, &pending, &status, None);
                        break;
                    }
                    Err(err) => {
                        handle_reader_eof(
                            &alive,
                            &shutting_down,
                            &pending,
                            &status,
                            Some(err.to_string()),
                        );
                        break;
                    }
                }
            }
        });
}

fn handle_reader_eof(
    alive: &AtomicBool,
    shutting_down: &AtomicBool,
    pending: &PendingMap,
    status: &SharedStatus,
    read_err: Option<String>,
) {
    alive.store(false, Ordering::Release);
    drain_pending_with_err(pending, "LSP 通道已关闭");

    if !shutting_down.load(Ordering::Acquire) && status.phase_code.load(Ordering::Acquire) != PHASE_ERROR
    {
        let mut msg = String::from("LSP 进程意外退出");
        if let Some(err) = read_err {
            msg.push_str(&format!(": {err}"));
        } else if let Some(summary) = status.recent_stderr_summary(3) {
            msg.push_str(&format!(": {summary}"));
        }
        status.set_phase(LspPhase::Error { message: msg });
    }
}

fn drain_pending_with_err(pending: &PendingMap, reason: &str) {
    if let Ok(mut map) = pending.lock() {
        for (_, tx) in map.drain() {
            let _ = tx.try_send(Err(anyhow!("{reason}")));
        }
    }
}

fn build_server_request_reply(
    req_id: &Value,
    method: &str,
    params: Option<&Value>,
    workspace_configuration: &Value,
) -> Value {
    let result = match method {
        "workspace/configuration" => {
            let items = params
                .and_then(|p| p.get("items"))
                .and_then(|v| v.as_array())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let resolved: Vec<Value> = items
                .iter()
                .map(|item| {
                    let section = item.get("section").and_then(|s| s.as_str());
                    resolve_config_section(workspace_configuration, section)
                })
                .collect();
            Value::Array(resolved)
        }
        "workspace/applyEdit" => json!({ "applied": false }),
        "window/workDoneProgress/create" | "client/registerCapability" => Value::Null,
        _ => Value::Null,
    };

    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": result,
    })
}

fn resolve_config_section(config: &Value, section: Option<&str>) -> Value {
    let non_empty_obj = config.as_object().is_some_and(|m| !m.is_empty());
    let Some(sec) = section.map(str::trim).filter(|s| !s.is_empty()) else {
        return if non_empty_obj {
            config.clone()
        } else {
            Value::Null
        };
    };

    if sec == "java" {
        if let Some(v) = config.get("java") {
            return v.clone();
        }
        return if non_empty_obj {
            config.clone()
        } else {
            Value::Null
        };
    }

    if let Some(v) = config.get(sec) {
        return v.clone();
    }

    let mut cur = config;
    for part in sec.split('.') {
        match cur.get(part) {
            Some(next) => cur = next,
            None => return Value::Null,
        }
    }
    cur.clone()
}

fn handle_server_notification(
    method: &str,
    params_opt: Option<&Value>,
    status: &SharedStatus,
    active_progress: &mut HashMap<String, (String, Option<u8>)>,
    saw_language_status: &mut bool,
    service_ready: &mut bool,
) {
    let Some(params) = params_opt else {
        return;
    };

    match method {
        "$/progress" => {
            let token_key = match params.get("token") {
                Some(Value::String(s)) => s.clone(),
                Some(other) if !other.is_null() => other.to_string(),
                _ => return,
            };
            let Some(value) = params.get("value") else {
                return;
            };
            let kind = value.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            match kind {
                "begin" => {
                    let title = value
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Indexing")
                        .to_string();
                    let percent = value
                        .get("percentage")
                        .and_then(|v| v.as_u64())
                        .map(|p| p.min(100) as u8);
                    active_progress.insert(token_key, (title.clone(), percent));
                    status.set_phase(LspPhase::Indexing { title, percent });
                }
                "report" => {
                    let percent = value
                        .get("percentage")
                        .and_then(|v| v.as_u64())
                        .map(|p| p.min(100) as u8);
                    let entry = active_progress
                        .entry(token_key)
                        .or_insert_with(|| ("Indexing".to_string(), None));
                    if let Some(title) = value
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        entry.0 = title.to_string();
                    }
                    if percent.is_some() {
                        entry.1 = percent;
                    }
                    status.set_phase(LspPhase::Indexing {
                        title: entry.0.clone(),
                        percent: entry.1,
                    });
                }
                "end" => {
                    active_progress.remove(&token_key);
                    if let Some((title, percent)) = active_progress.values().next().cloned() {
                        status.set_phase(LspPhase::Indexing { title, percent });
                    } else if !*saw_language_status || *service_ready {
                        status.set_phase(LspPhase::Ready);
                    }
                }
                _ => {}
            }
        }
        "language/status" => {
            let status_type = params.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let msg = params
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            match status_type {
                "ServiceReady" => {
                    *saw_language_status = true;
                    *service_ready = true;
                    status.set_phase(LspPhase::Ready);
                }
                "Starting" | "Message" => {
                    *saw_language_status = true;
                    *service_ready = false;
                    let percent = extract_percent_from_text(msg);
                    let title = if msg.is_empty() {
                        "Starting".to_string()
                    } else {
                        msg.to_string()
                    };
                    status.set_phase(LspPhase::Indexing { title, percent });
                }
                "Error" => {
                    let err_msg = if msg.is_empty() {
                        "LSP language/status Error".to_string()
                    } else {
                        msg.to_string()
                    };
                    status.push_stderr(&err_msg);
                    status.set_phase(LspPhase::Error { message: err_msg });
                }
                _ => {}
            }
        }
        "window/logMessage" | "window/showMessage" => {
            let msg_type = params.get("type").and_then(|v| v.as_u64()).unwrap_or(4);
            if msg_type <= 2
                && let Some(msg) = params.get("message").and_then(|v| v.as_str())
            {
                let prefix = if msg_type == 1 {
                    "[LSP error]"
                } else {
                    "[LSP warn]"
                };
                status.push_stderr(&format!("{prefix} {msg}"));
            }
        }
        _ => {}
    }
}

fn extract_percent_from_text(text: &str) -> Option<u8> {
    let pct_idx = text.find('%')?;
    let before = &text[..pct_idx];
    let digits: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if digits.is_empty() {
        return None;
    }
    let val = digits.parse::<u16>().ok()?;
    Some(val.min(100) as u8)
}

fn read_rpc_frame<R: Read>(reader: &mut BufReader<R>) -> Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if saw_header {
                break;
            }
            continue;
        }
        saw_header = true;
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed = val
                .trim()
                .parse::<usize>()
                .context("LSP Content-Length 解析失败")?;
            if parsed > MAX_RPC_FRAME_BYTES {
                return Err(anyhow!(
                    "LSP 帧长度 {parsed} 超过最大限制 {MAX_RPC_FRAME_BYTES} 字节"
                ));
            }
            content_length = Some(parsed);
        }
    }

    let len = match content_length {
        Some(0) | None => return Ok(None),
        Some(len) => len,
    };

    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let val: Value = serde_json::from_slice(&buf)?;
    Ok(Some(val))
}

fn encode_json_frame(payload: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(payload)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

fn build_request_frame(id: u64, method: &str, params: Value) -> Result<Vec<u8>> {
    encode_json_frame(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    }))
}

fn build_notification_frame(method: &str, params: Value) -> Result<Vec<u8>> {
    encode_json_frame(&json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    }))
}

fn build_initialize_params(repo_root: &Path, initialization_options: &Value) -> Value {
    let root_uri = path_to_uri_string(repo_root);
    let root_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace");

    let symbol_kinds = json!([
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26
    ]);

    let mut params = json!({
        "processId": std::process::id(),
        "rootUri": root_uri,
        "rootPath": repo_root.to_string_lossy(),
        "workspaceFolders": [{
            "uri": root_uri,
            "name": root_name,
        }],
        "capabilities": {
            "workspace": {
                "workspaceFolders": true,
                "configuration": true,
                "applyEdit": false,
                "symbol": {
                    "dynamicRegistration": false,
                    "symbolKind": { "valueSet": symbol_kinds },
                },
            },
            "window": {
                "workDoneProgress": true,
            },
            "textDocument": {
                "synchronization": {
                    "dynamicRegistration": false,
                    "willSave": false,
                    "willSaveWaitUntil": false,
                    "didSave": true,
                    "change": 1,
                },
                "definition": { "dynamicRegistration": false, "linkSupport": true },
                "implementation": { "dynamicRegistration": false, "linkSupport": true },
                "typeDefinition": { "dynamicRegistration": false, "linkSupport": true },
                "references": { "dynamicRegistration": false },
                "documentSymbol": {
                    "dynamicRegistration": false,
                    "hierarchicalDocumentSymbolSupport": true,
                    "symbolKind": { "valueSet": symbol_kinds },
                },
                "hover": {
                    "dynamicRegistration": false,
                    "contentFormat": ["markdown", "plaintext"],
                },
            },
        },
    });

    if !initialization_options.is_null() {
        params["initializationOptions"] = initialization_options.clone();
    }
    params
}

fn cap_enabled(caps: &Value, field: &str) -> bool {
    match caps.get(field) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

fn parse_server_capabilities(init_val: &Value, spec: &LspServerSpec) -> LspServerCapabilities {
    let caps = init_val.get("capabilities").unwrap_or(&Value::Null);
    let class_file_contents = spec.is_java_jdtls
        || spec
            .initialization_options
            .pointer("/extendedClientCapabilities/classFileContentsSupport")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || cap_enabled(caps, "classFileContentsProvider");

    LspServerCapabilities {
        hover: cap_enabled(caps, "hoverProvider"),
        definition: cap_enabled(caps, "definitionProvider"),
        implementation: cap_enabled(caps, "implementationProvider"),
        type_definition: cap_enabled(caps, "typeDefinitionProvider"),
        references: cap_enabled(caps, "referencesProvider"),
        document_symbol: cap_enabled(caps, "documentSymbolProvider"),
        workspace_symbol: cap_enabled(caps, "workspaceSymbolProvider"),
        class_file_contents,
    }
}

fn position_params(file: &Path, line_1: u32, col_1: u32, line_text: Option<&str>) -> Value {
    let utf16_col = match line_text {
        Some(text) => char_col_1based_to_utf16_col(text, col_1),
        None => col_1.saturating_sub(1),
    };
    json!({
        "textDocument": { "uri": path_to_uri_string(file) },
        "position": {
            "line": line_1.saturating_sub(1),
            "character": utf16_col,
        }
    })
}

fn parse_hover_markdown(val: &Value) -> Option<String> {
    let contents = val.get("contents")?;
    if let Some(s) = contents.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(obj) = contents.as_object() {
        let v = obj.get("value").and_then(|v| v.as_str())?.trim();
        return (!v.is_empty()).then(|| v.to_string());
    }
    if let Some(arr) = contents.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .or_else(|| item.get("value").and_then(|v| v.as_str()).map(str::to_string))
            })
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
    }
    None
}

fn lsp_symbol_kind_to_model(raw: u64) -> SymbolKind {
    match raw {
        1 | 2 | 3 | 4 => SymbolKind::Module,
        5 => SymbolKind::Class,
        6 | 9 => SymbolKind::Method,
        7 | 20 | 24 => SymbolKind::Property,
        8 | 13 | 18 => SymbolKind::Field,
        10 => SymbolKind::Enum,
        11 => SymbolKind::Interface,
        12 | 25 => SymbolKind::Function,
        14 | 15 | 16 | 17 | 21 => SymbolKind::Constant,
        19 | 23 => SymbolKind::Struct,
        22 => SymbolKind::EnumVariant,
        26 => SymbolKind::TypeAlias,
        _ => SymbolKind::Field,
    }
}

fn resolve_doc_col(line_0: u32, char_0: u32, file_lines: Option<&[&str]>) -> u32 {
    if let Some(line) = file_lines.and_then(|lines| lines.get(line_0 as usize)) {
        utf16_col_0based_to_char_col_1based(line.trim_end_matches('\r'), char_0)
    } else {
        char_0 + 1
    }
}

fn parse_document_symbols(val: &Value, file_lines: Option<&[&str]>) -> Vec<DocumentSymbolNode> {
    let Some(items) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let kind = lsp_symbol_kind_to_model(item.get("kind").and_then(|v| v.as_u64()).unwrap_or(0));

        if let Some(sel) = item
            .get("selectionRange")
            .or_else(|| item.get("range"))
        {
            let full = item.get("range").unwrap_or(sel);
            let line0 = sel
                .pointer("/start/line")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let char0 = sel
                .pointer("/start/character")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let end_line0 = full
                .pointer("/end/line")
                .and_then(|v| v.as_u64())
                .unwrap_or(line0 as u64) as u32;
            let detail = item
                .get("detail")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let children = item
                .get("children")
                .map(|c| parse_document_symbols(c, file_lines))
                .unwrap_or_default();

            out.push(DocumentSymbolNode {
                name: name.to_string(),
                detail,
                kind,
                line: line0 + 1,
                col: resolve_doc_col(line0, char0, file_lines),
                end_line: end_line0 + 1,
                children,
            });
        } else if let Some(range) = item.pointer("/location/range") {
            let line0 = range
                .pointer("/start/line")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let char0 = range
                .pointer("/start/character")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let end_line0 = range
                .pointer("/end/line")
                .and_then(|v| v.as_u64())
                .unwrap_or(line0 as u64) as u32;
            let detail = item
                .get("containerName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            out.push(DocumentSymbolNode {
                name: name.to_string(),
                detail,
                kind,
                line: line0 + 1,
                col: resolve_doc_col(line0, char0, file_lines),
                end_line: end_line0 + 1,
                children: Vec::new(),
            });
        }
    }
    out
}

fn parse_workspace_symbols(val: &Value) -> Vec<WorkspaceSymbolHit> {
    let Some(items) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let container_name = item
            .get("containerName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let kind = lsp_symbol_kind_to_model(item.get("kind").and_then(|v| v.as_u64()).unwrap_or(0));
        let Some(loc_val) = item.get("location") else {
            continue;
        };

        let hit_opt = if let Some(mut hit) = parse_location_hits(loc_val).into_iter().next() {
            resolve_hit_char_columns(&mut hit, None);
            Some(hit)
        } else if let Some(raw_uri) = loc_val.get("uri").and_then(|v| v.as_str()) {
            parse_lsp_uri(raw_uri).map(|target| {
                let path = match &target {
                    LspTargetUri::File(p) => p.clone(),
                    LspTargetUri::Jdt { display_name, .. }
                    | LspTargetUri::Jar { display_name, .. } => PathBuf::from(display_name),
                };
                LspLocationHit {
                    path,
                    target,
                    raw_uri: raw_uri.to_string(),
                    line: 1,
                    col: 1,
                    end_line: 1,
                    end_col: 1,
                }
            })
        } else {
            None
        };

        if let Some(location) = hit_opt {
            out.push(WorkspaceSymbolHit {
                name: name.to_string(),
                container_name,
                kind,
                location,
                from_lsp: true,
            });
        }
    }
    out
}

fn phase_to_code(phase: &LspPhase) -> u8 {
    match phase {
        LspPhase::Idle => PHASE_IDLE,
        LspPhase::Starting => PHASE_STARTING,
        LspPhase::Indexing { .. } => PHASE_INDEXING,
        LspPhase::Ready => PHASE_READY,
        LspPhase::Error { .. } => PHASE_ERROR,
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::task::{Context as TaskContext, Poll, RawWaker, RawWakerVTable, Waker};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "arbiter_lsp_client_test_{name}_{}_{nanos}",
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

    fn make_mock_spec(script_path: &Path, is_java_jdtls: bool) -> LspServerSpec {
        LspServerSpec {
            lang_id: if is_java_jdtls {
                LspLangId::Java
            } else {
                LspLangId::Rust
            },
            server_label: "mock-lsp".to_string(),
            command: PathBuf::from("/usr/bin/python3"),
            args: vec![script_path.to_string_lossy().to_string()],
            env: Vec::new(),
            initialization_options: json!({
                "extendedClientCapabilities": { "classFileContentsSupport": true }
            }),
            workspace_configuration: json!({
                "java": {
                    "autobuild": { "enabled": false },
                    "maven": { "downloadSources": true }
                }
            }),
            init_timeout_ms: 4000,
            is_java_jdtls,
        }
    }

    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, body).expect("write mock lsp script");
        p
    }

    fn noop_waker() -> Waker {
        fn no_op(_: *const ()) {}
        fn clone(p: *const ()) -> RawWaker {
            RawWaker::new(p, &VTABLE)
        }
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, no_op, no_op, no_op);
        unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
    }

    fn mock_python_preamble() -> &'static str {
        r#"
import json, sys, threading, time

write_lock = threading.Lock()

def send_msg(obj):
    body = json.dumps(obj).encode("utf-8")
    header = f"Content-Length: {len(body)}\r\n\r\n".encode("ascii")
    with write_lock:
        sys.stdout.buffer.write(header + body)
        sys.stdout.buffer.flush()

def read_msg():
    content_length = None
    saw_header = False
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        s = line.decode("ascii", errors="replace").strip()
        if not s:
            if saw_header:
                break
            continue
        saw_header = True
        if ":" in s:
            k, v = s.split(":", 1)
            if k.strip().lower() == "content-length":
                content_length = int(v.strip())
    if not content_length:
        return None
    buf = b""
    while len(buf) < content_length:
        chunk = sys.stdin.buffer.read(content_length - len(buf))
        if not chunk:
            return None
        buf += chunk
    return json.loads(buf.decode("utf-8"))
"#
    }

    #[test]
    fn test_duplex_pipe_no_deadlock_under_server_request_flood() {
        let tmp = TempDirGuard::new("duplex_flood");
        let log_file = tmp.0.join("server_log.json");
        let script = write_mock_script(
            &tmp.0,
            "mock_flood.py",
            &format!(
                "{}\nLOG_PATH = {:?}\n{}",
                mock_python_preamble(),
                log_file.to_string_lossy(),
                r#"
server_replies = {}
reply_event = threading.Event()
pending_lock = threading.Lock()
next_srv_id = 9000
cancelled = []

def alloc_srv_id():
    global next_srv_id
    next_srv_id += 1
    return next_srv_id

def reader_loop():
    while True:
        msg = read_msg()
        if msg is None:
            break
        if "method" in msg:
            m = msg["method"]
            if m == "initialize":
                # Before replying to initialize, flood 100 server->client requests
                for i in range(50):
                    send_msg({
                        "jsonrpc": "2.0",
                        "id": alloc_srv_id(),
                        "method": "workspace/configuration",
                        "params": {"items": [{"section": "java"}, {"section": "nonexistent"}]}
                    })
                    send_msg({
                        "jsonrpc": "2.0",
                        "id": alloc_srv_id(),
                        "method": "client/registerCapability",
                        "params": {"registrations": []}
                    })
                send_msg({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": {
                        "capabilities": {
                            "definitionProvider": True,
                            "hoverProvider": True
                        }
                    }
                })
            elif m == "initialized":
                pass
            elif m == "textDocument/definition":
                # Send server->client applyEdit & progress create concurrently
                send_msg({
                    "jsonrpc": "2.0",
                    "id": alloc_srv_id(),
                    "method": "workspace/applyEdit",
                    "params": {"edit": {}}
                })
                send_msg({
                    "jsonrpc": "2.0",
                    "id": alloc_srv_id(),
                    "method": "window/workDoneProgress/create",
                    "params": {"token": "t-flood"}
                })
                uri = msg["params"]["textDocument"]["uri"]
                send_msg({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": [{
                        "uri": uri,
                        "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 10}}
                    }]
                })
            elif m == "shutdown":
                with open(LOG_PATH, "w") as f:
                    json.dump(server_replies, f)
                send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
            elif m == "exit":
                break
        elif "id" in msg:
            with pending_lock:
                server_replies[str(msg["id"])] = msg.get("result")

reader_loop()
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Java,
        };
        let spec = make_mock_spec(&script, true);
        let target_file = tmp.0.join("Main.java");
        fs::write(&target_file, "class Main {\n  void a() {}\n  void b() {}\n}\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("spawn_and_initialize should succeed despite 100 server requests");
            assert!(client.is_ready());
            assert!(client.capabilities().definition);
            assert!(client.capabilities().hover);

            let futs: Vec<_> = (0..20)
                .map(|_| client.definition(&target_file, 1, 1, Some("class Main {")))
                .collect();
            for fut in futs {
                let hits = fut.await.expect("definition should succeed");
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].line, 3);
                assert_eq!(hits[0].col, 5);
            }

            client.shutdown_async().await;
        });

        let raw_log = fs::read_to_string(&log_file).expect("server log should exist");
        let replies: serde_json::Map<String, Value> =
            serde_json::from_str(&raw_log).expect("valid log json");
        assert!(
            replies.len() >= 140,
            "expected >=140 server request replies, got {}",
            replies.len()
        );
        // Verify workspace/configuration returned structured java object + null
        let first_cfg = replies.get("9001").expect("first workspace/configuration reply");
        assert_eq!(first_cfg[0]["autobuild"]["enabled"], json!(false));
        assert_eq!(first_cfg[1], Value::Null);
        // Verify workspace/applyEdit returned applied: false
        let apply_edit_reply = replies.get("9101").expect("applyEdit reply");
        assert_eq!(apply_edit_reply["applied"], json!(false));
    }

    #[test]
    fn test_progress_and_language_status_transitions() {
        let tmp = TempDirGuard::new("progress_status");
        let script = write_mock_script(
            &tmp.0,
            "mock_progress.py",
            &format!(
                "{}\n{}",
                mock_python_preamble(),
                r#"
def main():
    while True:
        msg = read_msg()
        if msg is None:
            break
        m = msg.get("method")
        if m == "initialize":
            send_msg({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "result": {"capabilities": {"definitionProvider": True}}
            })
        elif m == "initialized":
            sys.stderr.write("mock jdtls boot diagnostic\n")
            sys.stderr.flush()
            send_msg({
                "jsonrpc": "2.0",
                "method": "window/logMessage",
                "params": {"type": 1, "message": "warn-or-err sample"}
            })
            send_msg({
                "jsonrpc": "2.0",
                "method": "language/status",
                "params": {"type": "Starting", "message": "Importing Maven 25%"}
            })
            time.sleep(0.06)
            send_msg({
                "jsonrpc": "2.0",
                "method": "$/progress",
                "params": {"token": "idx-1", "value": {"kind": "begin", "title": "Building workspace", "percentage": 40}}
            })
            time.sleep(0.06)
            send_msg({
                "jsonrpc": "2.0",
                "method": "$/progress",
                "params": {"token": "idx-1", "value": {"kind": "report", "percentage": 85}}
            })
            time.sleep(0.06)
            send_msg({
                "jsonrpc": "2.0",
                "method": "$/progress",
                "params": {"token": "idx-1", "value": {"kind": "end"}}
            })
            time.sleep(0.08)
            send_msg({
                "jsonrpc": "2.0",
                "method": "language/status",
                "params": {"type": "ServiceReady", "message": "ServiceReady"}
            })
        elif m == "shutdown":
            send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
        elif m == "exit":
            break

main()
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Java,
        };
        let spec = make_mock_spec(&script, true);

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");

            let mut saw_starting_pct = false;
            let mut saw_building_pct = false;
            let mut became_ready = false;

            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                let snap = client.status_snapshot();
                match &snap.phase {
                    LspPhase::Indexing { title, percent } => {
                        if title.contains("Importing") && *percent == Some(25) {
                            saw_starting_pct = true;
                        }
                        if title == "Building workspace" && (*percent == Some(40) || *percent == Some(85))
                        {
                            saw_building_pct = true;
                        }
                    }
                    LspPhase::Ready => {
                        if saw_building_pct {
                            became_ready = true;
                            break;
                        }
                    }
                    _ => {}
                }
                smol::Timer::after(Duration::from_millis(15)).await;
            }

            assert!(saw_starting_pct, "should observe language/status 25%");
            assert!(saw_building_pct, "should observe $/progress Building workspace");
            assert!(became_ready, "should transition to Ready after ServiceReady");
            assert!(client.is_ready());
            assert_eq!(client.phase_code(), PHASE_READY);

            let stderr = client.recent_stderr();
            assert!(stderr.iter().any(|l| l.contains("mock jdtls boot diagnostic")));
            assert!(stderr.iter().any(|l| l.contains("warn-or-err sample")));

            client.shutdown_async().await;
            assert_eq!(client.phase_code(), PHASE_IDLE);
        });
    }

    #[test]
    fn test_future_drop_triggers_cancel_request() {
        let tmp = TempDirGuard::new("cancel_drop");
        let script = write_mock_script(
            &tmp.0,
            "mock_cancel.py",
            &format!(
                "{}\n{}",
                mock_python_preamble(),
                r#"
cancelled_ids = []

while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"capabilities": {"definitionProvider": True, "workspaceSymbolProvider": True}}
        })
    elif m == "textDocument/definition":
        # Deliberately hold response so client drops the future and cancels it
        pass
    elif m == "$/cancelRequest":
        cancelled_ids.append(msg["params"]["id"])
    elif m == "workspace/symbol":
        hits = [
            {
                "name": f"cancelled:{cid}",
                "kind": 5,
                "location": {
                    "uri": "file:///tmp/Dummy.rs",
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
                }
            }
            for cid in cancelled_ids
        ]
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": hits})
    elif m == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif m == "exit":
        break
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Rust,
        };
        let spec = make_mock_spec(&script, false);
        let file = tmp.0.join("lib.rs");
        fs::write(&file, "fn main() {}\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");

            {
                let mut def_fut = Box::pin(client.definition(&file, 1, 1, Some("fn main() {}")));
                let waker = noop_waker();
                let mut cx = TaskContext::from_waker(&waker);
                let poll_res = def_fut.as_mut().poll(&mut cx);
                assert!(matches!(poll_res, Poll::Pending));
                // Drop def_fut before completion -> triggers $/cancelRequest
            }

            smol::Timer::after(Duration::from_millis(80)).await;
            let syms = client
                .workspace_symbol("")
                .await
                .expect("workspace_symbol should succeed");
            assert_eq!(syms.len(), 1);
            assert!(
                syms[0].name.starts_with("cancelled:"),
                "unexpected symbol: {:?}",
                syms[0].name
            );
            assert!(syms[0].from_lsp);

            client.shutdown_async().await;
        });
    }

    #[test]
    fn test_low_queue_overflow_drops_hover_without_blocking_high_queue() {
        let tmp = TempDirGuard::new("low_queue_drop");
        let script = write_mock_script(
            &tmp.0,
            "mock_pause_stdin.py",
            &format!(
                "{}\n{}",
                mock_python_preamble(),
                r#"
while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"capabilities": {"hoverProvider": True, "definitionProvider": True}}
        })
    elif m == "initialized":
        # Pause reading stdin for 350ms so OS pipe fills up when client sends large didOpen
        time.sleep(0.35)
    elif m == "textDocument/definition":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{"uri": uri, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}}}]
        })
    elif m == "textDocument/hover":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": {"contents": "hover ok"}})
    elif m == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif m == "exit":
        break
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Rust,
        };
        let spec = make_mock_spec(&script, false);
        let file = tmp.0.join("big.rs");
        // 512KB payload saturates OS pipe buffer while mock server sleeps 350ms
        let big_text = "let x = 1;\n".repeat(48 * 1024);
        fs::write(&file, "let x = 1;\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");

            // Fill pipe with big didOpen notifications so Writer blocks on pipe write_all
            for i in 1..=4 {
                client
                    .did_open(&file, "rust", i, &big_text)
                    .expect("did_open high queue should enqueue");
            }
            smol::Timer::after(Duration::from_millis(30)).await;

            // Fire 50 hover requests concurrently; >32 should immediately fail due to low_tx full
            let waker = noop_waker();
            let mut cx = TaskContext::from_waker(&waker);
            let mut dropped_immediately = 0usize;
            let mut hover_futs = Vec::new();
            for _ in 0..50 {
                let mut f = Box::pin(client.hover(&file, 1, 1, Some("let x = 1;")));
                match f.as_mut().poll(&mut cx) {
                    Poll::Ready(Err(e)) if e.to_string().contains("队列不可用") => {
                        dropped_immediately += 1;
                    }
                    _ => hover_futs.push(f),
                }
            }
            assert!(
                dropped_immediately >= 10,
                "expected low queue drops when saturated, got {dropped_immediately}"
            );

            // High-priority definition must STILL enqueue immediately and succeed once stdin resumes
            let hits = client
                .definition(&file, 1, 1, Some("let x = 1;"))
                .await
                .expect("high priority definition must not be blocked by full hover queue");
            assert_eq!(hits.len(), 1);

            drop(hover_futs);
            client.shutdown_async().await;
        });
    }

    #[test]
    fn test_five_consecutive_timeouts_trigger_circuit_breaker_and_reap() {
        let tmp = TempDirGuard::new("circuit_breaker");
        let pid_file = tmp.0.join("mock.pid");
        let script = write_mock_script(
            &tmp.0,
            "mock_hang_hover.py",
            &format!(
                "{}\nPID_PATH = {:?}\n{}",
                mock_python_preamble(),
                pid_file.to_string_lossy(),
                r#"
import os
with open(PID_PATH, "w") as f:
    f.write(str(os.getpid()))

while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"capabilities": {"hoverProvider": True, "definitionProvider": True}}
        })
    elif m == "textDocument/definition":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{"uri": uri, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}]
        })
    elif m == "textDocument/hover":
        # Deliberately time out every hover
        pass
    elif m == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif m == "exit":
        break
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Rust,
        };
        let spec = make_mock_spec(&script, false);
        let file = tmp.0.join("app.rs");
        fs::write(&file, "fn app() {}\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");

            // 2 timeouts followed by 1 success must reset consecutive_timeouts back to 0
            assert!(client.hover(&file, 1, 1, None).await.is_err());
            assert!(client.hover(&file, 1, 1, None).await.is_err());
            assert_eq!(client.status_snapshot().consecutive_timeouts, 2);

            client
                .definition(&file, 1, 1, None)
                .await
                .expect("definition succeeds");
            assert_eq!(client.status_snapshot().consecutive_timeouts, 0);
            assert!(client.is_ready());

            // 4 consecutive timeouts stay Ready; 5th trips circuit breaker
            for i in 1..=4 {
                assert!(client.hover(&file, 1, 1, None).await.is_err());
                assert_eq!(client.status_snapshot().consecutive_timeouts, i);
                assert!(client.is_ready());
            }

            assert!(client.hover(&file, 1, 1, None).await.is_err());
            assert_eq!(client.phase_code(), PHASE_ERROR);
            assert!(!client.is_ready());
            assert!(!client.is_alive());
            assert_eq!(
                client.status_snapshot().phase,
                LspPhase::Error {
                    message: CIRCUIT_BREAKER_ERR_MSG.to_string()
                }
            );

            // Allow background circuit-breaker shutdown to finish reaping child
            let pid_str = fs::read_to_string(&pid_file).expect("pid file");
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut reaped = false;
            while std::time::Instant::now() < deadline {
                let status = Command::new("/bin/kill")
                    .arg("-0")
                    .arg(pid_str.trim())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .expect("run kill -0");
                if !status.success() {
                    reaped = true;
                    break;
                }
                smol::Timer::after(Duration::from_millis(40)).await;
            }
            assert!(reaped, "child process should be reaped after circuit breaker");
        });
    }

    #[test]
    fn test_shutdown_async_clean_exit_and_force_kill_no_zombie() {
        let tmp = TempDirGuard::new("shutdown_reap");

        // 1. Cooperative server exits cleanly on shutdown + exit
        let clean_pid_file = tmp.0.join("clean.pid");
        let clean_script = write_mock_script(
            &tmp.0,
            "mock_clean_exit.py",
            &format!(
                "{}\nPID_PATH = {:?}\n{}",
                mock_python_preamble(),
                clean_pid_file.to_string_lossy(),
                r#"
import os
with open(PID_PATH, "w") as f:
    f.write(str(os.getpid()))

while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": {"capabilities": {}}})
    elif m == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif m == "exit":
        break
"#
            ),
        );

        let clean_key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Go,
        };
        let clean_spec = make_mock_spec(&clean_script, false);
        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(clean_key, clean_spec)
                .await
                .expect("clean init ok");
            let pid_str = fs::read_to_string(&clean_pid_file).expect("clean pid file");
            client.shutdown_async().await;
            client.shutdown_async().await;
            assert!(!client.is_alive());
            assert_eq!(client.phase_code(), PHASE_IDLE);
            let alive_check = Command::new("/bin/kill")
                .arg("-0")
                .arg(pid_str.trim())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("kill -0");
            assert!(!alive_check.success(), "cooperative process must exit cleanly");
        });

        // 2. Stubborn server ignores shutdown & exit -> force kill + wait
        let pid_file = tmp.0.join("stubborn.pid");
        let script = write_mock_script(
            &tmp.0,
            "mock_stubborn.py",
            &format!(
                "{}\nPID_PATH = {:?}\n{}",
                mock_python_preamble(),
                pid_file.to_string_lossy(),
                r#"
import os
with open(PID_PATH, "w") as f:
    f.write(str(os.getpid()))

while True:
    msg = read_msg()
    if msg is None:
        time.sleep(5)
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"capabilities": {}}
        })
    elif m == "shutdown":
        # Ignore shutdown & exit to force kill+wait path
        pass
    elif m == "exit":
        time.sleep(5)
        break
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Python,
        };
        let spec = make_mock_spec(&script, false);

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");
            let pid_str = fs::read_to_string(&pid_file).expect("pid file");

            client.shutdown_async().await;
            // Idempotent second call must be instant & safe
            client.shutdown_async().await;

            assert!(!client.is_alive());
            assert_eq!(client.phase_code(), PHASE_IDLE);

            let alive_check = Command::new("/bin/kill")
                .arg("-0")
                .arg(pid_str.trim())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("kill -0");
            assert!(
                !alive_check.success(),
                "stubborn process must be killed and reaped with no zombie"
            );
        });
    }

    #[test]
    fn test_non_jdtls_progress_eof_crash_and_frame_limit() {
        // 1. 32MB frame size guard
        let oversized = b"Content-Length: 33554433\r\n\r\n{}".as_slice();
        let mut reader = BufReader::new(oversized);
        let err = read_rpc_frame(&mut reader).expect_err("oversized frame must error");
        assert!(err.to_string().contains("超过最大限制"));

        // 2. Non-jdtls $/progress begin->end transitions directly to Ready, and unexpected crash -> Error
        let tmp = TempDirGuard::new("progress_crash");
        let script = write_mock_script(
            &tmp.0,
            "mock_crash.py",
            &format!(
                "{}\n{}",
                mock_python_preamble(),
                r#"
while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {"capabilities": {"implementationProvider": True, "typeDefinitionProvider": True}}
        })
    elif m == "initialized":
        send_msg({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": {"token": 1, "value": {"kind": "begin", "title": "Indexing crate", "percentage": 10}}
        })
        time.sleep(0.05)
        send_msg({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": {"token": 1, "value": {"kind": "end"}}
        })
    elif m == "textDocument/implementation":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{"uri": uri, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 4}}}]
        })
    elif m == "textDocument/typeDefinition":
        sys.stderr.write("fatal panic in mock server\n")
        sys.stderr.flush()
        os._exit(1)
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Rust,
        };
        let spec = make_mock_spec(&script, false);
        let file = tmp.0.join("mod.rs");
        fs::write(&file, "pub trait T {}\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline && !client.is_ready() {
                smol::Timer::after(Duration::from_millis(15)).await;
            }
            assert!(client.is_ready());

            let impl_hits = client
                .implementation(&file, 1, 1, None)
                .await
                .expect("implementation ok");
            assert_eq!(impl_hits.len(), 1);

            // Next request causes server to os._exit(1) -> EOF -> Error phase with stderr summary
            let err = client.type_definition(&file, 1, 1, None).await.unwrap_err();
            assert!(err.to_string().contains("关闭") || err.to_string().contains("退出"));

            let err_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < err_deadline && client.phase_code() != PHASE_ERROR {
                smol::Timer::after(Duration::from_millis(15)).await;
            }
            assert_eq!(client.phase_code(), PHASE_ERROR);
            assert!(!client.is_alive());
            match client.status_snapshot().phase {
                LspPhase::Error { message } => {
                    assert!(message.contains("LSP 进程意外退出"), "got: {message}");
                }
                other => panic!("expected Error phase, got {other:?}"),
            }
        });
    }

    #[test]
    fn test_symbols_docs_and_class_file_contents_lru_cache() {
        let tmp = TempDirGuard::new("symbols_cache");
        let script = write_mock_script(
            &tmp.0,
            "mock_features.py",
            &format!(
                "{}\n{}",
                mock_python_preamble(),
                r#"
class_req_count = 0
doc_events = []

while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "capabilities": {
                    "documentSymbolProvider": True,
                    "workspaceSymbolProvider": True,
                    "referencesProvider": True,
                    "implementationProvider": True,
                    "typeDefinitionProvider": True
                }
            }
        })
    elif m in ("textDocument/didOpen", "textDocument/didChange", "textDocument/didSave", "textDocument/didClose"):
        doc_events.append(m)
    elif m == "textDocument/documentSymbol":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{
                "name": "Demo",
                "detail": "class",
                "kind": 5,
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 4, "character": 1}},
                "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 10}},
                "children": [{
                    "name": "run",
                    "kind": 6,
                    "range": {"start": {"line": 1, "character": 2}, "end": {"line": 3, "character": 3}},
                    "selectionRange": {"start": {"line": 1, "character": 7}, "end": {"line": 1, "character": 10}}
                }]
            }]
        })
    elif m == "workspace/symbol":
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{
                "name": "String",
                "containerName": "java.lang",
                "kind": 5,
                "location": {"uri": "jdt://contents/rt.jar/java.lang/String.class?=demo"}
            }]
        })
    elif m == "java/classFileContents":
        class_req_count += 1
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": f"// count={class_req_count} events={','.join(doc_events)}\npublic final class String {{}}"
        })
    elif m == "textDocument/references":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": [{"uri": uri, "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}}}]
        })
    elif m == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif m == "exit":
        break
"#
            ),
        );

        let key = LspKey {
            repo_root: tmp.0.clone(),
            lang_id: LspLangId::Java,
        };
        let spec = make_mock_spec(&script, true);
        let file = tmp.0.join("Demo.java");
        fs::write(&file, "class Demo {\n  void run() {}\n}\n").unwrap();

        future::block_on(async {
            let client = AsyncLspClient::spawn_and_initialize(key, spec)
                .await
                .expect("init ok");

            client
                .did_open(&file, "java", 1, "class Demo {}")
                .expect("did_open");
            assert_eq!(client.status_snapshot().opened_doc_count, 1);
            client
                .did_change(&file, 2, "class Demo { void run() {} }")
                .expect("did_change");
            client.did_save(&file, None).expect("did_save");
            client.did_close(&file).expect("did_close");
            assert_eq!(client.status_snapshot().opened_doc_count, 0);

            let doc_syms = client.document_symbol(&file).await.expect("document_symbol");
            assert_eq!(doc_syms.len(), 1);
            assert_eq!(doc_syms[0].name, "Demo");
            assert_eq!(doc_syms[0].kind, SymbolKind::Class);
            assert_eq!(doc_syms[0].children.len(), 1);
            assert_eq!(doc_syms[0].children[0].name, "run");
            assert_eq!(doc_syms[0].children[0].kind, SymbolKind::Method);

            let ws_syms = client.workspace_symbol("String").await.expect("workspace_symbol");
            assert_eq!(ws_syms.len(), 1);
            assert_eq!(ws_syms[0].name, "String");
            assert_eq!(ws_syms[0].container_name.as_deref(), Some("java.lang"));
            assert!(ws_syms[0].location.target.is_virtual());

            let refs = client
                .references(&file, 2, 8, None, true)
                .await
                .expect("references");
            assert_eq!(refs.len(), 1);

            let jdt_uri = "jdt://contents/rt.jar/java.lang/String.class?=demo";
            let c1 = client
                .class_file_contents(jdt_uri)
                .await
                .expect("class_file_contents 1");
            let c2 = client
                .class_file_contents(jdt_uri)
                .await
                .expect("class_file_contents 2 cached");
            assert_eq!(c1, c2);
            assert!(c1.contains("count=1"), "second call must hit LRU cache: {c1}");
            assert!(c1.contains("textDocument/didOpen,textDocument/didChange,textDocument/didSave,textDocument/didClose"));

            client.shutdown_async().await;
        });
    }
}
