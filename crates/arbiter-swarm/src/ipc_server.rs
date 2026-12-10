use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::hub::SwarmHub;
use crate::protocol::{IpcRequestEnvelope, IpcResponse};

/// 活跃 IPC 发现文件协议版本
pub const IPC_ACTIVE_VERSION: u32 = 1;
/// 单次 IPC 连接与读写超时
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// 持久化在 ~/.arbiter/run/ipc-active.json 的当前活跃 IPC 发现记录
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveIpcRecord {
    pub version: u32,
    pub pid: u32,
    pub endpoint: String,
    pub auth_token: String,
    pub updated_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flavor: Option<String>,
}

/// IPC 客户端与目标服务端应用风味不一致错误（非瞬态错误，禁止退避重试）
#[derive(Debug, Clone)]
pub struct IpcFlavorMismatchError {
    pub client_flavor: String,
    pub server_flavor: String,
    pub endpoint: String,
}

impl std::fmt::Display for IpcFlavorMismatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "IPC 风味冲突: 客户端风味为 \"{}\"，目标服务端 ({}) 风味为 \"{}\"",
            self.client_flavor, self.endpoint, self.server_flavor
        )
    }
}

impl std::error::Error for IpcFlavorMismatchError {}

/// 跨平台本地 IPC 服务（Unix 走 Domain Socket，Windows 走 127.0.0.1 回环 TCP + Token）
pub struct IpcServer {
    pub endpoint: String,
    sock_path: Option<PathBuf>,
    active_record_path: PathBuf,
    owner_pid: u32,
    running: Arc<AtomicBool>,
}

fn handle_ipc_stream<S: io::Read + io::Write>(mut stream: S, reader_stream: S, hub: &SwarmHub) {
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
        let resp = match serde_json::from_str::<IpcRequestEnvelope>(&line) {
            Ok(env) => hub.handle_ipc(env),
            Err(e) => IpcResponse::err(format!("解析 IPC 请求失败: {e}")),
        };
        if let Ok(raw) = serde_json::to_string(&resp) {
            let _ = writeln!(stream, "{raw}");
        }
    }
}

fn resolve_ipc_socket_path(arbiter_home: &Path, run_dir: &Path, owner_pid: u32) -> PathBuf {
    let default_path = run_dir.join(format!("arbiter-{owner_pid}.sock"));
    if default_path.to_string_lossy().len() <= arbiter_pty_host::UDS_MAX_PATH_BYTES {
        return default_path;
    }
    let canonical = arbiter_workspace::canonicalize_clean(arbiter_home)
        .unwrap_or_else(|_| arbiter_home.to_path_buf());
    let hash = arbiter_pty_host::fnv1a_64_hex(&canonical.to_string_lossy());
    PathBuf::from(format!("/tmp/arbiter-ipc-{hash}-{owner_pid}.sock"))
}

impl IpcServer {
    pub fn start(arbiter_home: &Path, hub: Arc<SwarmHub>) -> Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let owner_pid = std::process::id();
        let run_dir = arbiter_home.join("run");
        fs::create_dir_all(&run_dir)
            .with_context(|| format!("创建 IPC 运行目录失败: {}", run_dir.display()))?;
        let auth_token = hub.ipc_token().to_string();

        #[cfg(unix)]
        let (endpoint, sock_path) = {
            use std::os::unix::net::UnixListener;
            let sock_path = resolve_ipc_socket_path(arbiter_home, &run_dir, owner_pid);
            if sock_path.exists() {
                let _ = fs::remove_file(&sock_path);
            }
            let listener = UnixListener::bind(&sock_path)
                .with_context(|| format!("绑定 Unix Socket 失败: {}", sock_path.display()))?;
            let endpoint = sock_path.to_string_lossy().to_string();
            hub.set_ipc_info(endpoint.clone());

            let run_flag = running.clone();
            let hub_accept = hub.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if !run_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(s) = stream {
                        let hub_ref = hub_accept.clone();
                        thread::spawn(move || {
                            if let Ok(reader_stream) = s.try_clone() {
                                handle_ipc_stream(s, reader_stream, &hub_ref);
                            }
                        });
                    }
                }
            });

            (endpoint, Some(sock_path))
        };

        #[cfg(not(unix))]
        let (endpoint, sock_path) = {
            use std::net::TcpListener;
            let listener = TcpListener::bind("127.0.0.1:0").context("绑定本地 IPC 端口失败")?;
            let endpoint = listener.local_addr()?.to_string();
            hub.set_ipc_info(endpoint.clone());

            let run_flag = running.clone();
            let hub_accept = hub.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if !run_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(s) = stream {
                        let hub_ref = hub_accept.clone();
                        thread::spawn(move || {
                            if let Ok(reader_stream) = s.try_clone() {
                                handle_ipc_stream(s, reader_stream, &hub_ref);
                            }
                        });
                    }
                }
            });

            (endpoint, None)
        };

        let active_record_path = run_dir.join("ipc-active.json");
        let updated_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let record = ActiveIpcRecord {
            version: IPC_ACTIVE_VERSION,
            pid: owner_pid,
            endpoint: endpoint.clone(),
            auth_token,
            updated_at_unix,
            flavor: Some(
                arbiter_workspace::app_flavor_id(arbiter_workspace::current_app_flavor())
                    .to_string(),
            ),
        };
        let bytes = serde_json::to_vec_pretty(&record).context("序列化 IPC 发现记录失败")?;
        arbiter_workspace::atomic_write_bytes(&active_record_path, &bytes, true)
            .with_context(|| format!("写入 IPC 发现文件失败: {}", active_record_path.display()))?;

        Ok(Self {
            endpoint,
            sock_path,
            active_record_path,
            owner_pid,
            running,
        })
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(p) = &self.sock_path {
            let _ = fs::remove_file(p);
        }
        // 仅当发现文件仍属于当前进程时才删除，防止旧实例退出误删新实例写入的记录
        if let Ok(raw) = fs::read(&self.active_record_path)
            && let Ok(record) = serde_json::from_slice::<ActiveIpcRecord>(&raw)
            && record.pid == self.owner_pid
        {
            let _ = fs::remove_file(&self.active_record_path);
        }
    }
}

fn exchange_ipc_line<S: io::Read + io::Write>(stream: &mut S, line: &str) -> Result<IpcResponse> {
    writeln!(stream, "{line}")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let read_bytes = reader.read_line(&mut resp_line)?;
    if read_bytes == 0 || resp_line.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Arbiter IPC 连接在返回响应前已关闭",
        )
        .into());
    }
    let resp: IpcResponse = serde_json::from_str(&resp_line)
        .with_context(|| format!("解析 Arbiter IPC 响应失败: {resp_line}"))?;
    Ok(resp)
}

/// IPC 客户端单次请求发送（供 arbiter-ctl 与自检使用）
pub fn send_ipc_request(endpoint: &str, envelope: &IpcRequestEnvelope) -> Result<IpcResponse> {
    let line = serde_json::to_string(envelope)?;

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)
            .with_context(|| format!("连接 Arbiter IPC 失败: {endpoint}"))?;
        stream
            .set_read_timeout(Some(IPC_IO_TIMEOUT))
            .with_context(|| format!("设置 IPC 读取超时失败: {endpoint}"))?;
        stream
            .set_write_timeout(Some(IPC_IO_TIMEOUT))
            .with_context(|| format!("设置 IPC 写入超时失败: {endpoint}"))?;
        exchange_ipc_line(&mut stream, &line)
    }

    #[cfg(not(unix))]
    {
        use std::net::{SocketAddr, TcpStream};
        let mut stream = match endpoint.parse::<SocketAddr>() {
            Ok(addr) => TcpStream::connect_timeout(&addr, IPC_IO_TIMEOUT)
                .with_context(|| format!("连接 Arbiter IPC 失败: {endpoint}"))?,
            Err(_) => TcpStream::connect(endpoint)
                .with_context(|| format!("连接 Arbiter IPC 失败: {endpoint}"))?,
        };
        stream
            .set_read_timeout(Some(IPC_IO_TIMEOUT))
            .with_context(|| format!("设置 IPC 读取超时失败: {endpoint}"))?;
        stream
            .set_write_timeout(Some(IPC_IO_TIMEOUT))
            .with_context(|| format!("设置 IPC 写入超时失败: {endpoint}"))?;
        exchange_ipc_line(&mut stream, &line)
    }
}

fn read_active_ipc_record(arbiter_home: &Path) -> Option<ActiveIpcRecord> {
    let path = arbiter_home.join("run").join("ipc-active.json");
    let raw = fs::read(path).ok()?;
    let record = serde_json::from_slice::<ActiveIpcRecord>(&raw).ok()?;
    if record.endpoint.trim().is_empty() {
        return None;
    }
    Some(record)
}

fn is_auth_invalid(resp: &IpcResponse) -> bool {
    resp.error_code.as_deref() == Some(crate::protocol::IPC_ERR_AUTH_INVALID)
        || (!resp.ok && resp.message.contains("鉴权令牌无效"))
}

fn is_transient_transport_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<io::Error>().is_some_and(|io_err| {
            matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::WouldBlock
            )
        })
    })
}

/// 基于 ipc-active.json 动态发现端点发送 IPC 请求，支持传输层瞬断退避重试与鉴权失效单次刷新重试
pub fn send_ipc_request_with_discovery(
    arbiter_home: &Path,
    fallback_endpoint: Option<&str>,
    fallback_token: Option<&str>,
    build_envelope: impl Fn(String) -> IpcRequestEnvelope,
    max_wait: Duration,
) -> Result<IpcResponse> {
    const BACKOFF_MS: [u64; 5] = [100, 200, 400, 800, 1000];
    let current_flavor = arbiter_workspace::app_flavor_id(arbiter_workspace::current_app_flavor());
    let fallback_ep = fallback_endpoint.map(str::trim).filter(|s| !s.is_empty());
    let fallback_tok = fallback_token.unwrap_or_default();
    let start = Instant::now();
    let mut auth_refreshed = false;
    let mut attempt: usize = 0;

    loop {
        let outcome: Result<(String, String, IpcResponse)> = (|| {
            if let Some(rec) = read_active_ipc_record(arbiter_home) {
                if let Some(ref server_flavor) = rec.flavor
                    && server_flavor != current_flavor
                {
                    return Err(IpcFlavorMismatchError {
                        client_flavor: current_flavor.to_string(),
                        server_flavor: server_flavor.clone(),
                        endpoint: rec.endpoint.clone(),
                    }
                    .into());
                }
                let env = build_envelope(rec.auth_token.clone());
                match send_ipc_request(&rec.endpoint, &env) {
                    Ok(resp) => return Ok((rec.endpoint, rec.auth_token, resp)),
                    Err(err) => {
                        if !is_transient_transport_error(&err) {
                            return Err(err);
                        }
                        if let Some(fb_ep) = fallback_ep
                            && fb_ep != rec.endpoint
                        {
                            let fb_env = build_envelope(fallback_tok.to_string());
                            let fb_resp = send_ipc_request(fb_ep, &fb_env)?;
                            return Ok((fb_ep.to_string(), fallback_tok.to_string(), fb_resp));
                        }
                        return Err(err);
                    }
                }
            }

            if let Some(fb_ep) = fallback_ep {
                let fb_env = build_envelope(fallback_tok.to_string());
                let fb_resp = send_ipc_request(fb_ep, &fb_env)?;
                return Ok((fb_ep.to_string(), fallback_tok.to_string(), fb_resp));
            }

            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "未找到有效的 Arbiter IPC 发现文件 ({}) 且未设置回退端点",
                    arbiter_home.join("run").join("ipc-active.json").display()
                ),
            )
            .into())
        })();

        let err = match outcome {
            Ok((used_ep, used_tok, resp)) => {
                if !resp.ok
                    && !auth_refreshed
                    && is_auth_invalid(&resp)
                    && let Some(fresh) = read_active_ipc_record(arbiter_home)
                    && (fresh.endpoint != used_ep || fresh.auth_token != used_tok)
                {
                    if let Some(ref server_flavor) = fresh.flavor
                        && server_flavor != current_flavor
                    {
                        return Err(IpcFlavorMismatchError {
                            client_flavor: current_flavor.to_string(),
                            server_flavor: server_flavor.clone(),
                            endpoint: fresh.endpoint,
                        }
                        .into());
                    }
                    auth_refreshed = true;
                    let fresh_env = build_envelope(fresh.auth_token);
                    match send_ipc_request(&fresh.endpoint, &fresh_env) {
                        Ok(fresh_resp) => return Ok(fresh_resp),
                        Err(fresh_err) => {
                            if !is_transient_transport_error(&fresh_err) {
                                return Err(fresh_err);
                            }
                            fresh_err
                        }
                    }
                } else {
                    return Ok(resp);
                }
            }
            Err(err) => {
                if !is_transient_transport_error(&err) {
                    return Err(err);
                }
                err
            }
        };

        let delay = Duration::from_millis(BACKOFF_MS[attempt.min(BACKOFF_MS.len() - 1)]);
        let Some(remaining) = max_wait.checked_sub(start.elapsed()) else {
            return Err(err);
        };
        if remaining.is_zero() || delay > remaining {
            return Err(err);
        }
        thread::sleep(delay);
        attempt += 1;
    }
}
