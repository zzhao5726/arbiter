pub use crate::lsp_registry::detect_lsp_language_id;
pub use crate::lsp_uri::*;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type SharedLsp = Arc<SingleActiveLsp>;

const LSP_RPC_TIMEOUT: Duration = Duration::from_millis(1500);
const LSP_INIT_TIMEOUT: Duration = Duration::from_millis(4000);
const LSP_JDTLS_INIT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct JavaLspConfig {
    pub selected_java_home: Option<PathBuf>,
    pub selected_jdtls_bin: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedJdk {
    pub home: PathBuf,
    pub version_str: String,
    pub major: u32,
    pub vendor: Option<String>,
    pub source: String,
    pub jdtls_compatible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedJdtls {
    pub bin_path: PathBuf,
    pub version: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Default)]
pub struct JavaLspEnvStatus {
    pub jdtls_installed: bool,
    pub effective_jdtls: Option<DetectedJdtls>,
    pub detected_jdtls: Vec<DetectedJdtls>,
    pub effective_jdk: Option<DetectedJdk>,
    pub detected_jdks: Vec<DetectedJdk>,
    pub has_brew: bool,
    pub jdk_ready_for_jdtls: bool,
}

pub struct SingleActiveLsp {
    inner: Mutex<Option<LspSession>>,
    next_id: AtomicU64,
    last_used_secs: AtomicU64,
    active_server_name: Mutex<Option<(PathBuf, String)>>,
}

struct LspSession {
    root: PathBuf,
    server_cmd: String,
    _child: Child,
    writer: Arc<Mutex<BufWriter<ChildStdin>>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value>>>>>,
    opened_docs: HashMap<PathBuf, i32>,
    alive: Arc<AtomicBool>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Default for SingleActiveLsp {
    fn default() -> Self {
        Self::new()
    }
}

impl SingleActiveLsp {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            next_id: AtomicU64::new(1),
            last_used_secs: AtomicU64::new(0),
            active_server_name: Mutex::new(None),
        }
    }

    pub fn is_attached(&self) -> bool {
        let guard = self.inner.lock().ok();
        guard
            .as_ref()
            .and_then(|g| g.as_ref())
            .map(|s| s.alive.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    pub fn active_info(&self) -> Option<(PathBuf, String)> {
        if !self.is_attached() {
            return None;
        }
        self.active_server_name.lock().ok().and_then(|g| g.clone())
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            if let Some(mut sess) = guard.take() {
                sess.alive.store(false, Ordering::Relaxed);
                let _ = write_lsp_notification(
                    &sess.writer,
                    "exit",
                    json!(null),
                );
                let _ = sess._child.kill();
                let _ = sess._child.wait();
            }
        }
        if let Ok(mut info) = self.active_server_name.lock() {
            *info = None;
        }
    }

    pub fn shutdown_if_idle(&self, max_idle_secs: u64) -> bool {
        if !self.is_attached() {
            return false;
        }
        let last = self.last_used_secs.load(Ordering::Relaxed);
        if last > 0 && now_secs().saturating_sub(last) >= max_idle_secs {
            self.shutdown();
            return true;
        }
        false
    }

    pub fn attach(&self, root: &Path, server_cmd: &str, args: &[&str]) -> Result<()> {
        self.attach_with_env(root, server_cmd, args, None, None)
    }

    pub fn attach_with_env(
        &self,
        root: &Path,
        server_cmd: &str,
        args: &[&str],
        arbiter_home: Option<&Path>,
        java_cfg: Option<&JavaLspConfig>,
    ) -> Result<()> {
        if let Ok(guard) = self.inner.lock() {
            if let Some(sess) = guard.as_ref() {
                if sess.alive.load(Ordering::Relaxed)
                    && sess.root == root
                    && sess.server_cmd == server_cmd
                {
                    self.last_used_secs.store(now_secs(), Ordering::Relaxed);
                    return Ok(());
                }
            }
        }
        self.shutdown();

        let mut spawn_bin = PathBuf::from(server_cmd);
        let mut owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let mut extra_path_entries: Vec<PathBuf> = Vec::new();
        let mut java_home_env: Option<PathBuf> = None;
        let mut init_timeout = LSP_INIT_TIMEOUT;

        if server_cmd == "jdtls" {
            let home_dir = arbiter_home
                .map(Path::to_path_buf)
                .unwrap_or_else(default_arbiter_home);
            let cfg = java_cfg.cloned().unwrap_or_default();
            let env_status = probe_java_lsp_env(&home_dir, &cfg);
            let Some(eff_jdtls) = env_status.effective_jdtls else {
                return Err(anyhow!(
                    "未检测到 `jdtls`（可在顶部「Agent → Java 语义引擎」一键安装或选择本地 jdtls）"
                ));
            };
            let Some(eff_jdk) = env_status.effective_jdk else {
                return Err(anyhow!(
                    "未检测到可用 JDK（运行 `jdtls` 需要 JDK 21+，可在顶部「Agent → Java 语义引擎」一键安装 JDK 21 或选择本地 JDK）"
                ));
            };
            if !eff_jdk.jdtls_compatible {
                return Err(anyhow!(
                    "当前选用 JDK 为 Java {} ({})，但运行 `jdtls` 需要 JDK 21+（业务项目可继续保持 JDK 8/11/17）。请在「Agent → Java 语义引擎」切换本地 JDK 21+ 或一键安装 JDK 21",
                    eff_jdk.major,
                    eff_jdk.home.display()
                ));
            }
            spawn_bin = eff_jdtls.bin_path;
            extra_path_entries.push(eff_jdk.home.join("bin"));
            java_home_env = Some(eff_jdk.home);
            if !owned_args.iter().any(|a| a == "-data") {
                owned_args.push("-data".to_string());
                owned_args.push(
                    jdtls_workspace_data_dir(&home_dir, root)
                        .to_string_lossy()
                        .to_string(),
                );
            }
            init_timeout = LSP_JDTLS_INIT_TIMEOUT;
        } else if !spawn_bin.is_absolute()
            && let Some(resolved) =
                crate::lsp_registry::resolve_executable_with_prefix(server_cmd, &[])
        {
            spawn_bin = resolved;
        }

        let mut cmd = Command::new(&spawn_bin);
        cmd.args(&owned_args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("PATH", crate::lsp_registry::build_enriched_path(&extra_path_entries));
        if let Some(jh) = &java_home_env {
            cmd.env("JAVA_HOME", jh);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("启动 LSP 服务失败: {}", spawn_bin.display()))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("LSP stdin 不可用"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("LSP stdout 不可用"))?;

        let writer = Arc::new(Mutex::new(BufWriter::new(stdin)));
        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        spawn_lsp_reader_thread(stdout, writer.clone(), pending.clone(), alive.clone());

        let init_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let init_params = json!({
            "processId": std::process::id(),
            "rootUri": path_to_uri_string(root),
            "capabilities": {
                "textDocument": {
                    "synchronization": {
                        "didSave": true,
                        "willSave": false,
                        "dynamicRegistration": false
                    },
                    "definition": { "linkSupport": true },
                    "implementation": { "linkSupport": true },
                    "typeDefinition": { "linkSupport": true },
                    "hover": { "contentFormat": ["markdown", "plaintext"] }
                }
            }
        });
        let init_rx = register_pending(&pending, init_id);
        if let Err(err) = write_lsp_request(&writer, init_id, "initialize", init_params) {
            let _ = child.kill();
            return Err(err);
        }
        match init_rx.recv_timeout(init_timeout) {
            Ok(Ok(_)) => {
                let _ = write_lsp_notification(&writer, "initialized", json!({}));
            }
            Ok(Err(e)) => {
                let _ = child.kill();
                return Err(e);
            }
            Err(_) => {
                let _ = child.kill();
                return Err(anyhow!("LSP initialize 超时"));
            }
        }

        let session = LspSession {
            root: root.to_path_buf(),
            server_cmd: server_cmd.to_string(),
            _child: child,
            writer,
            pending,
            opened_docs: HashMap::new(),
            alive,
        };
        if let Ok(mut guard) = self.inner.lock() {
            *guard = Some(session);
        }
        if let Ok(mut info) = self.active_server_name.lock() {
            *info = Some((root.to_path_buf(), server_cmd.to_string()));
        }
        self.last_used_secs.store(now_secs(), Ordering::Relaxed);
        Ok(())
    }

    pub fn sync_document(&self, file: &Path, text: &str, version: i32) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| anyhow!("LSP session lock poisoned"))?;
        let sess = guard
            .as_mut()
            .ok_or_else(|| anyhow!("LSP 未启动"))?;
        if !sess.alive.load(Ordering::Relaxed) {
            return Err(anyhow!("LSP 进程已退出"));
        }
        self.last_used_secs.store(now_secs(), Ordering::Relaxed);
        let uri = path_to_uri_string(file);
        if let Some(prev_ver) = sess.opened_docs.get_mut(file) {
            if *prev_ver == version {
                return Ok(());
            }
            *prev_ver = version;
            write_lsp_notification(
                &sess.writer,
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": text }]
                }),
            )
        } else {
            sess.opened_docs.insert(file.to_path_buf(), version);
            let lang_id = detect_lsp_language_id(file);
            write_lsp_notification(
                &sess.writer,
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": lang_id,
                        "version": version,
                        "text": text
                    }
                }),
            )
        }
    }

    pub fn notify_saved(&self, file: &Path, text: Option<&str>) {
        let Ok(guard) = self.inner.lock() else {
            return;
        };
        let Some(sess) = guard.as_ref() else {
            return;
        };
        if !sess.alive.load(Ordering::Relaxed) || !sess.opened_docs.contains_key(file) {
            return;
        }
        let mut params = json!({
            "textDocument": { "uri": path_to_uri_string(file) }
        });
        if let Some(t) = text {
            params["text"] = json!(t);
        }
        let _ = write_lsp_notification(&sess.writer, "textDocument/didSave", params);
    }

    pub fn definition(
        &self,
        file: &Path,
        line_1based: u32,
        col_1based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations("textDocument/definition", file, line_1based, col_1based, text_for_sync)
    }

    pub fn implementation(
        &self,
        file: &Path,
        line_1based: u32,
        col_1based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/implementation",
            file,
            line_1based,
            col_1based,
            text_for_sync,
        )
    }

    pub fn type_definition(
        &self,
        file: &Path,
        line_1based: u32,
        col_1based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        self.request_locations(
            "textDocument/typeDefinition",
            file,
            line_1based,
            col_1based,
            text_for_sync,
        )
    }

    pub fn hover(
        &self,
        file: &Path,
        line_1based: u32,
        col_1based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Option<String>> {
        let line_text = text_for_sync
            .and_then(|t| t.lines().nth(line_1based.saturating_sub(1) as usize))
            .unwrap_or("");
        let utf16_col = char_col_1based_to_utf16_col(line_text, col_1based);
        let resp = self.send_doc_request(
            "textDocument/hover",
            file,
            line_1based.saturating_sub(1),
            utf16_col,
            text_for_sync,
        )?;
        Ok(parse_hover_markdown(&resp))
    }

    fn request_locations(
        &self,
        method: &str,
        file: &Path,
        line_1based: u32,
        col_1based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Vec<LspLocationHit>> {
        let line_text = text_for_sync
            .and_then(|t| t.lines().nth(line_1based.saturating_sub(1) as usize))
            .unwrap_or("");
        let utf16_col = char_col_1based_to_utf16_col(line_text, col_1based);
        let resp = self.send_doc_request(
            method,
            file,
            line_1based.saturating_sub(1),
            utf16_col,
            text_for_sync,
        )?;
        Ok(parse_location_hits(&resp))
    }

    fn send_doc_request(
        &self,
        method: &str,
        file: &Path,
        line_0based: u32,
        utf16_char_0based: u32,
        text_for_sync: Option<&str>,
    ) -> Result<Value> {
        let (writer, pending, rx, req_id) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| anyhow!("LSP session lock poisoned"))?;
            let sess = guard.as_mut().ok_or_else(|| anyhow!("LSP 未启用"))?;
            if !sess.alive.load(Ordering::Relaxed) {
                return Err(anyhow!("LSP 进程不可用"));
            }
            if !sess.opened_docs.contains_key(file) {
                let text = if let Some(t) = text_for_sync {
                    t.to_string()
                } else {
                    std::fs::read_to_string(file).unwrap_or_default()
                };
                let lang_id = detect_lsp_language_id(file);
                let _ = write_lsp_notification(
                    &sess.writer,
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": path_to_uri_string(file),
                            "languageId": lang_id,
                            "version": 1,
                            "text": text
                        }
                    }),
                );
                sess.opened_docs.insert(file.to_path_buf(), 1);
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let rx = register_pending(&sess.pending, id);
            (sess.writer.clone(), sess.pending.clone(), rx, id)
        };

        self.last_used_secs.store(now_secs(), Ordering::Relaxed);
        let params = json!({
            "textDocument": { "uri": path_to_uri_string(file) },
            "position": { "line": line_0based, "character": utf16_char_0based }
        });
        if let Err(err) = write_lsp_request(&writer, req_id, method, params) {
            if let Ok(mut map) = pending.lock() {
                map.remove(&req_id);
            }
            return Err(err);
        }

        match rx.recv_timeout(LSP_RPC_TIMEOUT) {
            Ok(res) => res,
            Err(_) => {
                if let Ok(mut map) = pending.lock() {
                    map.remove(&req_id);
                }
                Err(anyhow!("LSP 请求 `{method}` 超时"))
            }
        }
    }
}

fn register_pending(
    pending: &Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value>>>>>,
    id: u64,
) -> mpsc::Receiver<Result<Value>> {
    let (tx, rx) = mpsc::channel();
    if let Ok(mut map) = pending.lock() {
        map.insert(id, tx);
    }
    rx
}

fn spawn_lsp_reader_thread(
    stdout: ChildStdout,
    writer: Arc<Mutex<BufWriter<ChildStdin>>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value>>>>>,
    alive: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_rpc_frame(&mut reader) {
                Ok(Some(msg)) => {
                    let has_method = msg.get("method").and_then(|v| v.as_str()).is_some();
                    if has_method {
                        // Server->client request expects an empty reply if it has an id
                        if let Some(req_id) = msg.get("id").cloned() {
                            if !req_id.is_null() {
                                let reply = json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": null
                                });
                                let _ = write_raw_frame(&writer, &reply);
                            }
                        }
                        continue;
                    }
                    if let Some(id_val) = msg.get("id").and_then(|v| v.as_u64()) {
                        let sender = pending.lock().ok().and_then(|mut m| m.remove(&id_val));
                        if let Some(tx) = sender {
                            if let Some(err) = msg.get("error") {
                                let _ = tx.send(Err(anyhow!("LSP error: {err}")));
                            } else {
                                let res = msg.get("result").cloned().unwrap_or(Value::Null);
                                let _ = tx.send(Ok(res));
                            }
                        }
                    }
                }
                Ok(None) | Err(_) => {
                    alive.store(false, Ordering::Relaxed);
                    if let Ok(mut map) = pending.lock() {
                        for (_, tx) in map.drain() {
                            let _ = tx.send(Err(anyhow!("LSP 通道已关闭")));
                        }
                    }
                    break;
                }
            }
        }
    });
}

fn read_rpc_frame<R: Read>(reader: &mut BufReader<R>) -> Result<Option<Value>> {
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(val) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            content_length = val.trim().parse::<usize>().unwrap_or(0);
        }
    }
    if content_length == 0 {
        return Ok(None);
    }
    let mut buf = vec![0u8; content_length];
    reader.read_exact(&mut buf)?;
    let val: Value = serde_json::from_slice(&buf)?;
    Ok(Some(val))
}

fn write_raw_frame(writer: &Arc<Mutex<BufWriter<ChildStdin>>>, payload: &Value) -> Result<()> {
    let body = serde_json::to_vec(payload)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut w = writer
        .lock()
        .map_err(|_| anyhow!("LSP writer lock poisoned"))?;
    w.write_all(header.as_bytes())?;
    w.write_all(&body)?;
    w.flush()?;
    Ok(())
}

fn write_lsp_request(
    writer: &Arc<Mutex<BufWriter<ChildStdin>>>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<()> {
    write_raw_frame(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }),
    )
}

fn write_lsp_notification(
    writer: &Arc<Mutex<BufWriter<ChildStdin>>>,
    method: &str,
    params: Value,
) -> Result<()> {
    write_raw_frame(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }),
    )
}

pub fn default_lsp_command_for_path(path: &Path) -> Option<(&'static str, &'static [&'static str])> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "rs" => Some(("rust-analyzer", &[])),
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => {
            Some(("typescript-language-server", &["--stdio"]))
        }
        "vue" => Some(("vue-language-server", &["--stdio"])),
        "py" | "pyi" => Some(("pyright-langserver", &["--stdio"])),
        "java" => Some(("jdtls", &[])),
        _ => None,
    }
}

fn parse_hover_markdown(val: &Value) -> Option<String> {
    let contents = val.get("contents")?;
    if let Some(s) = contents.as_str() {
        let trimmed = s.trim();
        return if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
    if let Some(obj) = contents.as_object() {
        if let Some(v) = obj.get("value").and_then(|v| v.as_str()) {
            let trimmed = v.trim();
            return if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
    }
    if let Some(arr) = contents.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str().map(|s| s.to_string()).or_else(|| {
                    item.get("value")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
            })
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// jdtls & JDK 探测、配置持久化与一键安装/升级/卸载
// ---------------------------------------------------------------------------

fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn default_arbiter_home() -> PathBuf {
    arbiter_workspace::arbiter_home()
}

fn jdtls_workspace_data_dir(arbiter_home: &Path, root: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    arbiter_home
        .join("cache")
        .join("jdtls-data")
        .join(format!("{:016x}", hasher.finish()))
}

pub fn load_java_lsp_config(arbiter_home: &Path) -> JavaLspConfig {
    let path = arbiter_home.join("java_lsp.json");
    let Ok(txt) = fs::read_to_string(&path) else {
        return JavaLspConfig::default();
    };
    serde_json::from_str(&txt).unwrap_or_default()
}

pub fn save_java_lsp_config(arbiter_home: &Path, cfg: &JavaLspConfig) -> Result<()> {
    fs::create_dir_all(arbiter_home)?;
    let path = arbiter_home.join("java_lsp.json");
    let body = serde_json::to_string_pretty(cfg)?;
    fs::write(path, body)?;
    Ok(())
}

pub fn find_jdk_java_bin(home: &Path) -> Option<PathBuf> {
    let candidates = if cfg!(target_os = "windows") {
        ["bin/java.exe", "bin/java"]
    } else {
        ["bin/java", "bin/java.exe"]
    };
    for rel in candidates {
        let p = home.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn java_ee_name_for_major(major: u32) -> String {
    match major {
        0 => "JavaSE-21".to_string(),
        1..=8 => format!("JavaSE-1.{major}"),
        _ => format!("JavaSE-{major}"),
    }
}

pub fn normalize_jdk_home(raw: &Path) -> PathBuf {
    let mut cur = raw.to_path_buf();
    let is_java_bin = cur
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("java") || name.eq_ignore_ascii_case("java.exe")
        });
    let parent_is_bin = cur
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"));
    if is_java_bin
        && parent_is_bin
        && let Some(home) = cur.parent().and_then(|p| p.parent())
    {
        cur = home.to_path_buf();
    }
    let mac_home = cur.join("Contents/Home");
    if find_jdk_java_bin(&mac_home).is_some() {
        return mac_home;
    }
    cur
}

pub fn normalize_jdtls_bin(raw: &Path) -> PathBuf {
    if raw.is_dir() {
        let sub = raw.join("bin/jdtls");
        if sub.is_file() {
            return sub;
        }
    }
    raw.to_path_buf()
}

pub fn parse_java_major_version(ver: &str) -> u32 {
    let trimmed = ver.trim().trim_matches('"');
    let mut parts = trimmed.split(['.', '-', '_', '+']);
    let Some(first) = parts.next() else {
        return 0;
    };
    let Ok(n1) = first.parse::<u32>() else {
        return 0;
    };
    if n1 == 1
        && let Some(second) = parts.next()
        && let Ok(n2) = second.parse::<u32>()
    {
        return n2;
    }
    n1
}

pub fn parse_jdk_release_file(content: &str) -> Option<(String, Option<String>)> {
    let mut ver: Option<String> = None;
    let mut vendor: Option<String> = None;
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("JAVA_VERSION=") {
            let v = rest.trim().trim_matches('"').trim();
            if !v.is_empty() {
                ver = Some(v.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("IMPLEMENTOR=") {
            let v = rest.trim().trim_matches('"').trim();
            if !v.is_empty() {
                vendor = Some(v.to_string());
            }
        }
    }
    ver.map(|v| (v, vendor))
}

fn inspect_jdk_home(raw_path: &Path, source: &str) -> Option<DetectedJdk> {
    let home = normalize_jdk_home(raw_path);
    let java_bin = find_jdk_java_bin(&home)?;
    let release_info = fs::read_to_string(home.join("release"))
        .ok()
        .and_then(|c| parse_jdk_release_file(&c));

    let (version_str, vendor) = if let Some((v, vend)) = release_info {
        (v, vend)
    } else {
        let out = Command::new(&java_bin).arg("-version").output().ok()?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let combined = format!("{stderr}\n{stdout}");
        let v = combined
            .lines()
            .find_map(|l| {
                let q1 = l.find('"')?;
                let rest = &l[q1 + 1..];
                let q2 = rest.find('"')?;
                Some(rest[..q2].to_string())
            })
            .unwrap_or_else(|| "unknown".to_string());
        (v, None)
    };
    let major = parse_java_major_version(&version_str);
    Some(DetectedJdk {
        home,
        version_str,
        major,
        vendor,
        source: source.to_string(),
        jdtls_compatible: major >= 21,
    })
}

pub fn validate_jdk_home(raw_path: &Path) -> Result<DetectedJdk> {
    inspect_jdk_home(raw_path, "自定义").ok_or_else(|| {
        anyhow!(
            "目录中未找到有效的 `bin/java` 或 `bin/java.exe` 可执行程序: {}",
            raw_path.display()
        )
    })
}

pub fn validate_jdtls_bin(raw_path: &Path) -> Result<PathBuf> {
    let bin = normalize_jdtls_bin(raw_path);
    if !bin.is_file() {
        return Err(anyhow!(
            "未找到 `jdtls` 可执行文件: {}（可选择 jdtls 安装目录或 bin/jdtls）",
            bin.display()
        ));
    }
    Ok(bin)
}

pub fn detect_installed_jdks(arbiter_home: &Path, custom: Option<&Path>) -> Vec<DetectedJdk> {
    let home_dir = user_home_dir();
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(c) = custom {
        candidates.push((c.to_path_buf(), "自定义"));
    }
    if let Some(jh) = std::env::var_os("JAVA_HOME")
        && !jh.is_empty()
    {
        candidates.push((PathBuf::from(jh), "JAVA_HOME"));
    }

    let push_children = |parent: PathBuf, label: &'static str, depth2: bool, out: &mut Vec<(PathBuf, &'static str)>| {
        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            if depth2 {
                if let Ok(sub) = fs::read_dir(&p) {
                    let mut had_child_jdk = false;
                    for sub_ent in sub.flatten() {
                        let sp = sub_ent.path();
                        if sp.is_dir() && find_jdk_java_bin(&normalize_jdk_home(&sp)).is_some() {
                            out.push((sp, label));
                            had_child_jdk = true;
                        }
                    }
                    if had_child_jdk {
                        continue;
                    }
                }
            }
            out.push((p, label));
        }
    };

    push_children(arbiter_home.join("tools/jdk"), "Arbiter 托管", false, &mut candidates);
    push_children(PathBuf::from("/Library/soft/jdk"), "本机环境", true, &mut candidates);
    push_children(
        PathBuf::from("/Library/Java/JavaVirtualMachines"),
        "系统 JVM",
        false,
        &mut candidates,
    );
    push_children(
        home_dir.join("Library/Java/JavaVirtualMachines"),
        "用户 JVM",
        false,
        &mut candidates,
    );
    for brew_opt in ["/opt/homebrew/opt", "/usr/local/opt"] {
        if let Ok(entries) = fs::read_dir(brew_opt) {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with("openjdk") {
                    candidates.push((
                        ent.path().join("libexec/openjdk.jdk/Contents/Home"),
                        "Homebrew",
                    ));
                }
            }
        }
    }
    push_children(
        home_dir.join(".sdkman/candidates/java"),
        "SDKMAN",
        false,
        &mut candidates,
    );
    push_children(home_dir.join(".jenv/versions"), "jEnv", false, &mut candidates);
    push_children(home_dir.join(".asdf/installs/java"), "asdf", false, &mut candidates);
    push_children(
        home_dir.join(".local/share/mise/installs/java"),
        "mise",
        true,
        &mut candidates,
    );
    push_children(PathBuf::from("/usr/lib/jvm"), "系统 JVM", false, &mut candidates);

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<DetectedJdk> = Vec::new();
    for (cand, src) in candidates {
        let Some(jdk) = inspect_jdk_home(&cand, src) else {
            continue;
        };
        let canon = fs::canonicalize(&jdk.home).unwrap_or_else(|_| jdk.home.clone());
        if seen.insert(canon) {
            out.push(jdk);
        }
    }
    out.sort_by(|a, b| {
        b.jdtls_compatible
            .cmp(&a.jdtls_compatible)
            .then_with(|| b.major.cmp(&a.major))
            .then_with(|| a.home.cmp(&b.home))
    });
    out
}

fn parse_jdtls_core_jar_name(name: &str) -> Option<(String, Option<String>)> {
    let rest = name.strip_prefix("org.eclipse.jdt.ls.core_")?;
    let jar_ver = rest.strip_suffix(".jar")?;
    let mut segs = jar_ver.split('.');
    let (Some(a), Some(b), Some(c)) = (segs.next(), segs.next(), segs.next()) else {
        return Some((jar_ver.to_string(), None));
    };
    let display_ver = format!("{a}.{b}.{c}");
    let build_ts = segs
        .next()
        .map(|s| {
            s.chars()
                .filter(|ch| ch.is_ascii_digit())
                .collect::<String>()
        })
        .filter(|digits| digits.len() >= 8);
    Some((display_ver, build_ts))
}

pub(crate) fn detect_jdtls_version_and_build_from_bin(
    bin_path: &Path,
) -> (Option<String>, Option<String>) {
    let mut plugin_dirs: Vec<PathBuf> = Vec::new();
    let canon = fs::canonicalize(bin_path).unwrap_or_else(|_| bin_path.to_path_buf());
    for base in [bin_path, &canon] {
        if let Some(parent) = base.parent().and_then(|p| p.parent()) {
            plugin_dirs.push(parent.join("plugins"));
            plugin_dirs.push(parent.join("libexec/plugins"));
        }
    }
    for dir in plugin_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if let Some((ver, build_ts)) = parse_jdtls_core_jar_name(&name) {
                return (Some(ver), build_ts);
            }
        }
    }
    (None, None)
}

fn detect_jdtls_version_from_bin(bin_path: &Path) -> Option<String> {
    detect_jdtls_version_and_build_from_bin(bin_path).0
}

pub fn detect_installed_jdtls(arbiter_home: &Path, custom: Option<&Path>) -> Vec<DetectedJdtls> {
    let home_dir = user_home_dir();
    let managed = arbiter_home.join("tools/jdtls/bin/jdtls");
    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(c) = custom {
        candidates.push((normalize_jdtls_bin(c), "自定义"));
    }
    candidates.push((managed.clone(), "Arbiter 托管"));
    candidates.push((PathBuf::from("/opt/homebrew/bin/jdtls"), "Homebrew"));
    candidates.push((PathBuf::from("/usr/local/bin/jdtls"), "本地路径"));
    candidates.push((home_dir.join(".local/bin/jdtls"), "本地路径"));
    if let Some(p) = crate::lsp_registry::resolve_executable_with_prefix("jdtls", &[]) {
        let src = if p.to_string_lossy().contains("homebrew") {
            "Homebrew"
        } else {
            "系统 PATH"
        };
        candidates.push((p, src));
    }

    let managed_canon = fs::canonicalize(&managed).ok();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<DetectedJdtls> = Vec::new();
    for (bin_path, default_src) in candidates {
        if !crate::lsp_registry::is_executable_file(&bin_path) {
            continue;
        }
        let canon = fs::canonicalize(&bin_path).unwrap_or_else(|_| bin_path.clone());
        if !seen.insert(canon.clone()) {
            continue;
        }
        let source = if custom.is_some_and(|c| normalize_jdtls_bin(c) == bin_path) {
            if managed_canon.as_ref() == Some(&canon) {
                "Arbiter 托管"
            } else if canon.to_string_lossy().contains("homebrew")
                || canon.to_string_lossy().contains("/Cellar/jdtls")
            {
                "Homebrew"
            } else {
                default_src
            }
        } else if canon.to_string_lossy().contains("/Cellar/jdtls") {
            "Homebrew"
        } else {
            default_src
        };
        let version = detect_jdtls_version_from_bin(&bin_path);
        out.push(DetectedJdtls {
            bin_path,
            version,
            source: source.to_string(),
        });
    }
    out
}

pub fn probe_java_lsp_env(arbiter_home: &Path, cfg: &JavaLspConfig) -> JavaLspEnvStatus {
    let detected_jdtls = detect_installed_jdtls(arbiter_home, cfg.selected_jdtls_bin.as_deref());
    let effective_jdtls = if let Some(sel) = cfg.selected_jdtls_bin.as_deref() {
        let norm = normalize_jdtls_bin(sel);
        let sel_canon = fs::canonicalize(&norm).unwrap_or_else(|_| norm.clone());
        detected_jdtls
            .iter()
            .find(|d| {
                d.bin_path == norm
                    || fs::canonicalize(&d.bin_path).ok().as_ref() == Some(&sel_canon)
            })
            .cloned()
    } else {
        detected_jdtls.first().cloned()
    };

    let detected_jdks = detect_installed_jdks(arbiter_home, cfg.selected_java_home.as_deref());
    let effective_jdk = if let Some(sel) = cfg.selected_java_home.as_deref() {
        let norm = normalize_jdk_home(sel);
        let sel_canon = fs::canonicalize(&norm).unwrap_or_else(|_| norm.clone());
        detected_jdks
            .iter()
            .find(|j| {
                j.home == norm || fs::canonicalize(&j.home).ok().as_ref() == Some(&sel_canon)
            })
            .cloned()
    } else {
        detected_jdks
            .iter()
            .find(|j| j.jdtls_compatible)
            .or_else(|| detected_jdks.first())
            .cloned()
    };

    let jdtls_installed = effective_jdtls.is_some() || !detected_jdtls.is_empty();
    let jdk_ready_for_jdtls = effective_jdk.as_ref().is_some_and(|j| j.jdtls_compatible);
    let has_brew = crate::lsp_registry::resolve_executable_with_prefix("brew", &[]).is_some();

    JavaLspEnvStatus {
        jdtls_installed,
        effective_jdtls,
        detected_jdtls,
        effective_jdk,
        detected_jdks,
        has_brew,
        jdk_ready_for_jdtls,
    }
}

fn sh_quote(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\'', "'\\''");
    format!("'{s}'")
}

pub fn resolve_jdtls_install_cmd(arbiter_home: &Path) -> String {
    let dest = sh_quote(&arbiter_home.join("tools/jdtls"));
    format!(
        "set -e\n\
DEST={dest}\n\
TMP_DIR=$(mktemp -d)\n\
trap 'rm -rf \"$TMP_DIR\"' EXIT\n\
echo \"正在下载 Eclipse jdtls 最新构建...\"\n\
curl -fSL --connect-timeout 20 --retry 2 \"https://download.eclipse.org/jdtls/snapshots/jdt-language-server-latest.tar.gz\" -o \"$TMP_DIR/jdtls.tar.gz\"\n\
mkdir -p \"$TMP_DIR/extract\"\n\
tar -xzf \"$TMP_DIR/jdtls.tar.gz\" -C \"$TMP_DIR/extract\"\n\
test -f \"$TMP_DIR/extract/bin/jdtls\"\n\
chmod +x \"$TMP_DIR/extract/bin/jdtls\" 2>/dev/null || true\n\
mkdir -p \"$(dirname \"$DEST\")\"\n\
rm -rf \"$DEST.old\"\n\
if [ -d \"$DEST\" ]; then mv \"$DEST\" \"$DEST.old\"; fi\n\
mv \"$TMP_DIR/extract\" \"$DEST\"\n\
rm -rf \"$DEST.old\"\n\
echo \"jdtls 安装成功: $DEST/bin/jdtls\""
    )
}

pub fn resolve_jdtls_upgrade_cmd(arbiter_home: &Path, status: &JavaLspEnvStatus) -> String {
    if status
        .effective_jdtls
        .as_ref()
        .is_some_and(|d| d.source == "Homebrew")
    {
        return "brew upgrade jdtls".to_string();
    }
    resolve_jdtls_install_cmd(arbiter_home)
}

pub fn resolve_jdtls_uninstall_cmd(
    arbiter_home: &Path,
    status: &JavaLspEnvStatus,
) -> Result<String> {
    let Some(eff) = &status.effective_jdtls else {
        return Err(anyhow!("当前未检测到已激活的 jdtls 实例"));
    };
    if eff.source == "Arbiter 托管" {
        let managed_root = sh_quote(&arbiter_home.join("tools/jdtls"));
        return Ok(format!(
            "rm -rf {managed_root} && echo \"已卸载 Arbiter 托管 jdtls\""
        ));
    }
    if eff.source == "Homebrew" {
        return Ok("brew uninstall jdtls".to_string());
    }
    Err(anyhow!(
        "当前 jdtls 位于外部路径 ({})，为防止误删系统文件请手动清理，或切回 Arbiter 托管版本",
        eff.bin_path.display()
    ))
}

pub fn resolve_jdk21_install_cmd(arbiter_home: &Path) -> String {
    let dest = sh_quote(&arbiter_home.join("tools/jdk/temurin-21"));
    format!(
        "set -e\n\
OS_RAW=$(uname -s)\n\
ARCH_RAW=$(uname -m)\n\
case \"$OS_RAW\" in\n\
  Darwin) OS=\"mac\" ;;\n\
  Linux) OS=\"linux\" ;;\n\
  *) echo \"暂不支持的系统: $OS_RAW\" >&2; exit 1 ;;\n\
esac\n\
case \"$ARCH_RAW\" in\n\
  arm64|aarch64) ARCH=\"aarch64\" ;;\n\
  x86_64|amd64) ARCH=\"x64\" ;;\n\
  *) echo \"暂不支持的架构: $ARCH_RAW\" >&2; exit 1 ;;\n\
esac\n\
DEST={dest}\n\
TMP_DIR=$(mktemp -d)\n\
trap 'rm -rf \"$TMP_DIR\"' EXIT\n\
URL=\"https://api.adoptium.net/v3/binary/latest/21/ga/${{OS}}/${{ARCH}}/jdk/hotspot/normal/eclipse\"\n\
echo \"正在下载 Eclipse Temurin JDK 21 (${{OS}}/${{ARCH}})...\"\n\
curl -fSL --connect-timeout 20 --retry 2 \"$URL\" -o \"$TMP_DIR/jdk21.tar.gz\"\n\
mkdir -p \"$TMP_DIR/extract\"\n\
tar -xzf \"$TMP_DIR/jdk21.tar.gz\" -C \"$TMP_DIR/extract\"\n\
TOP_DIR=$(find \"$TMP_DIR/extract\" -mindepth 1 -maxdepth 1 -type d | head -n 1)\n\
test -n \"$TOP_DIR\"\n\
mkdir -p \"$(dirname \"$DEST\")\"\n\
rm -rf \"$DEST.old\"\n\
if [ -d \"$DEST\" ]; then mv \"$DEST\" \"$DEST.old\"; fi\n\
mv \"$TOP_DIR\" \"$DEST\"\n\
rm -rf \"$DEST.old\"\n\
if [ -x \"$DEST/Contents/Home/bin/java\" ]; then\n\
  \"$DEST/Contents/Home/bin/java\" -version 2>&1\n\
else\n\
  \"$DEST/bin/java\" -version 2>&1\n\
fi\n\
echo \"JDK 21 安装完成: $DEST\""
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jdk_release_and_major_versions() {
        let content = r#"
IMPLEMENTOR="Oracle Corporation"
JAVA_VERSION="21.0.5"
OS_ARCH="aarch64"
"#;
        let parsed = parse_jdk_release_file(content).unwrap();
        assert_eq!(parsed.0, "21.0.5");
        assert_eq!(parsed.1.as_deref(), Some("Oracle Corporation"));
        assert_eq!(parse_java_major_version("21.0.5"), 21);
        assert_eq!(parse_java_major_version("1.8.0_422"), 8);
        assert_eq!(parse_java_major_version("17.0.12"), 17);
        assert_eq!(parse_java_major_version("25"), 25);
    }

    #[test]
    fn supports_windows_java_exe_and_java_ee_names() {
        assert_eq!(java_ee_name_for_major(0), "JavaSE-21");
        assert_eq!(java_ee_name_for_major(1), "JavaSE-1.1");
        assert_eq!(java_ee_name_for_major(8), "JavaSE-1.8");
        assert_eq!(java_ee_name_for_major(11), "JavaSE-11");
        assert_eq!(java_ee_name_for_major(17), "JavaSE-17");
        assert_eq!(java_ee_name_for_major(21), "JavaSE-21");
        assert_eq!(java_ee_name_for_major(25), "JavaSE-25");

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "arbiter-jdk-win-{}-{nanos}",
            std::process::id()
        ));
        let jdk_home = root.join("jdk-17");
        fs::create_dir_all(jdk_home.join("bin")).unwrap();
        fs::write(jdk_home.join("bin/java.exe"), b"stub").unwrap();
        fs::write(
            jdk_home.join("release"),
            "IMPLEMENTOR=\"Microsoft\"\nJAVA_VERSION=\"17.0.10\"\n",
        )
        .unwrap();

        assert_eq!(normalize_jdk_home(&jdk_home.join("bin/java.exe")), jdk_home);
        assert_eq!(normalize_jdk_home(&jdk_home.join("bin/JAVA.EXE")), jdk_home);
        assert_eq!(
            find_jdk_java_bin(&jdk_home),
            Some(jdk_home.join("bin/java.exe"))
        );

        let inspected = inspect_jdk_home(&jdk_home.join("bin/java.exe"), "测试")
            .expect("windows bin/java.exe JDK should be inspected");
        assert_eq!(inspected.home, jdk_home);
        assert_eq!(inspected.major, 17);
        assert_eq!(inspected.version_str, "17.0.10");
        assert_eq!(inspected.vendor.as_deref(), Some("Microsoft"));
        assert!(!inspected.jdtls_compatible);

        let mac_bundle = root.join("temurin-21.jdk");
        let mac_home = mac_bundle.join("Contents/Home");
        fs::create_dir_all(mac_home.join("bin")).unwrap();
        fs::write(mac_home.join("bin/java.exe"), b"stub").unwrap();
        assert_eq!(normalize_jdk_home(&mac_bundle), mac_home);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_jdtls_display_version_and_build_timestamp_from_plugins() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "arbiter-jdtls-ver-{}-{nanos}",
            std::process::id()
        ));
        let bin = root.join("bin/jdtls");
        let plugins = root.join("plugins");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::create_dir_all(&plugins).unwrap();
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        fs::write(
            plugins.join("org.eclipse.jdt.ls.core_1.46.0.v20250327-1314.jar"),
            b"jar",
        )
        .unwrap();

        let (ver, build_ts) = detect_jdtls_version_and_build_from_bin(&bin);
        assert_eq!(ver.as_deref(), Some("1.46.0"));
        assert_eq!(build_ts.as_deref(), Some("202503271314"));
        assert_eq!(detect_jdtls_version_from_bin(&bin).as_deref(), Some("1.46.0"));

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn detect_installed_jdtls_ignores_non_executable_files_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "arbiter-jdtls-exec-{}-{nanos}",
            std::process::id()
        ));
        let home = root.join("home");
        let managed_bin = home.join("tools/jdtls/bin/jdtls");
        let custom_bin = root.join("custom/bin/jdtls");
        fs::create_dir_all(managed_bin.parent().unwrap()).unwrap();
        fs::create_dir_all(custom_bin.parent().unwrap()).unwrap();
        fs::write(&managed_bin, "#!/bin/sh\n").unwrap();
        fs::write(&custom_bin, "#!/bin/sh\n").unwrap();

        let mut p1 = fs::metadata(&managed_bin).unwrap().permissions();
        p1.set_mode(0o644);
        fs::set_permissions(&managed_bin, p1).unwrap();
        let mut p2 = fs::metadata(&custom_bin).unwrap().permissions();
        p2.set_mode(0o644);
        fs::set_permissions(&custom_bin, p2).unwrap();

        let detected_before = detect_installed_jdtls(&home, Some(&custom_bin));
        assert!(
            !detected_before
                .iter()
                .any(|d| d.bin_path == managed_bin || d.bin_path == custom_bin),
            "non-executable placeholder jdtls must be ignored on unix"
        );

        let mut p_exec = fs::metadata(&managed_bin).unwrap().permissions();
        p_exec.set_mode(0o755);
        fs::set_permissions(&managed_bin, p_exec).unwrap();

        let detected_after = detect_installed_jdtls(&home, Some(&custom_bin));
        assert!(
            detected_after.iter().any(|d| d.bin_path == managed_bin),
            "executable managed jdtls should be detected"
        );
        assert!(
            !detected_after.iter().any(|d| d.bin_path == custom_bin),
            "non-executable custom jdtls must still be ignored"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
