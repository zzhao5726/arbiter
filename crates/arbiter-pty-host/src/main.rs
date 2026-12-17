//! Arbiter 跨平台极简独立 PTY 托管守护进程

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

#[cfg(windows)]
use std::net::{SocketAddr, TcpListener, TcpStream};

use anyhow::{Context, Result, bail};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use uuid::Uuid;

use arbiter_pty_host::{
    ATTACH_STAGE_MAX_BYTES, ClientMessage, FRAME_TYPE_CONTROL, FRAME_TYPE_PTY_DATA,
    FRAME_TYPE_REPLAY_DATA, HostEndpointRecord, HostTerminalInfo, HostTerminalMeta,
    PTY_DATA_CHUNK_MAX, PTY_HOST_PROTOCOL_VERSION, ReplayRingBuffer, ServerMessage, clamp_pty_size,
    decode_pty_data_payload, encode_pty_data_payload, encode_replay_data_payload,
    endpoint_record_path, read_frame, resolve_pty_host_socket_path, write_frame,
};

/// 已退出终端保留时间（秒）
const RETENTION_SECS: u64 = 60;
/// 进程启动宽限时间（秒），未满此时间不因空槽位自动退出
const STARTUP_GRACE_SECS: u64 = 30;
/// 全部槽位清空后的空窗退出时间（秒）
const EMPTY_IDLE_EXIT_SECS: u64 = 15;
/// 单连接异步写通道容量（帧数）
const CLIENT_OUTBOUND_QUEUE_CAP: usize = 1024;
/// 单实例探测与握手超时（毫秒）
const PROBE_TIMEOUT_MS: u64 = 500;
/// 服务端等待 Hello 握手超时（秒）
const HANDSHAKE_TIMEOUT_SECS: u64 = 5;
/// 跨进程启动锁等待超时（秒）
const STARTUP_LOCK_TIMEOUT_SECS: u64 = 5;
/// 跨进程启动锁抢占重试间隔（毫秒）
const STARTUP_LOCK_RETRY_INTERVAL_MS: u64 = 20;
/// KillTerminal 阻塞等待子进程真实退出的默认超时（毫秒）
const KILL_WAIT_EXIT_TIMEOUT: Duration = Duration::from_millis(2500);
/// KillTerminal 轮询 try_wait 的间隔（毫秒）
const KILL_WAIT_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[cfg(unix)]
type IpcStream = UnixStream;
#[cfg(unix)]
type IpcListener = UnixListener;

#[cfg(windows)]
type IpcStream = TcpStream;
#[cfg(windows)]
type IpcListener = TcpListener;

enum CliAction {
    Run { home: Option<PathBuf> },
    Version,
    Help,
}

struct OutboundFrame {
    frame_type: u8,
    payload: Vec<u8>,
}

struct ClientHandle {
    conn_id: u64,
    tx: Mutex<Option<mpsc::SyncSender<OutboundFrame>>>,
    closed: AtomicBool,
    shutdown_stream: Mutex<Option<IpcStream>>,
}

impl ClientHandle {
    fn is_alive(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    fn send_frame(&self, frame_type: u8, payload: Vec<u8>) -> bool {
        if !self.is_alive() {
            return false;
        }
        let send_res = {
            let Ok(guard) = self.tx.lock() else {
                return false;
            };
            let Some(tx) = guard.as_ref() else {
                return false;
            };
            tx.try_send(OutboundFrame {
                frame_type,
                payload,
            })
        };
        match send_res {
            Ok(()) => true,
            Err(_) => {
                self.close();
                false
            }
        }
    }

    fn send_control(&self, msg: &ServerMessage) -> bool {
        match serde_json::to_vec(msg) {
            Ok(bytes) => self.send_frame(FRAME_TYPE_CONTROL, bytes),
            Err(_) => false,
        }
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.tx.lock() {
            let _ = guard.take();
        }
        if let Ok(mut guard) = self.shutdown_stream.lock()
            && let Some(stream) = guard.take()
        {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

struct ClientSubscriber {
    conn_id: u64,
    client: Arc<ClientHandle>,
}

struct AttachStage {
    attach_seq: u64,
    conn_id: u64,
    client: Arc<ClientHandle>,
    staged: Vec<u8>,
}

struct SlotInner {
    meta: HostTerminalMeta,
    alive: bool,
    killed: bool,
    child_reaped: bool,
    reap_error: Option<String>,
    child_pid: Option<u32>,
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
    last_output_at: Instant,
    cols: u16,
    rows: u16,
    master: Option<Box<dyn MasterPty + Send>>,
    child: Option<Box<dyn Child + Send + Sync>>,
    killer: Option<Box<dyn ChildKiller + Send + Sync>>,
    replay: ReplayRingBuffer,
    subscriber: Option<ClientSubscriber>,
    attach_stage: Option<AttachStage>,
    next_attach_seq: u64,
}

struct HostedPtySlot {
    inner: Mutex<SlotInner>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    exit_cond: Condvar,
}

struct HostState {
    scrollback_dir: PathBuf,
    auth_token: String,
    started_at: Instant,
    slots: Mutex<HashMap<Uuid, Arc<HostedPtySlot>>>,
    next_conn_id: AtomicU64,
    shutdown: AtomicBool,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("arbiter-pty-host 启动或运行失败: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match parse_args()? {
        CliAction::Version => {
            println!(
                "arbiter-pty-host {} (protocol v{})",
                arbiter_workspace::CURRENT_VERSION,
                PTY_HOST_PROTOCOL_VERSION
            );
            Ok(())
        }
        CliAction::Help => {
            print_help();
            Ok(())
        }
        CliAction::Run { home } => run_server(home),
    }
}

fn parse_args() -> Result<CliAction> {
    let mut args = std::env::args_os().skip(1);
    let mut home: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "-V" | "--version" => return Ok(CliAction::Version),
            "-h" | "--help" => return Ok(CliAction::Help),
            "--home" => {
                let Some(val) = args.next() else {
                    bail!("参数 --home 缺少目录路径");
                };
                if val.is_empty() {
                    bail!("参数 --home 不能为空");
                }
                home = Some(PathBuf::from(val));
            }
            _ if s.starts_with("--home=") => {
                let val = &s["--home=".len()..];
                if val.is_empty() {
                    bail!("参数 --home= 不能为空");
                }
                home = Some(PathBuf::from(val));
            }
            _ => {
                bail!("未知参数: {s}，请使用 --help 查看帮助");
            }
        }
    }

    Ok(CliAction::Run { home })
}

fn print_help() {
    println!(
        "用法: arbiter-pty-host [选项]\n\n选项:\n  --home <路径>    指定 Arbiter 数据根目录（默认读取 ARBITER_HOME 或用户目录）\n  -V, --version    显示版本与协议版本信息\n  -h, --help       显示此帮助信息"
    );
}

fn run_server(custom_home: Option<PathBuf>) -> Result<()> {
    let home = custom_home.unwrap_or_else(arbiter_workspace::arbiter_home);
    let record_path = endpoint_record_path(&home, PTY_HOST_PROTOCOL_VERSION);

    // 启动单实例收敛：若已有健康同协议实例在运行则直接以退出码 0 退出
    if probe_record_healthy(&record_path) {
        return Ok(());
    }

    let run_dir = home.join("run");
    let scrollback_dir = home.join("runtime").join("scrollback");
    fs::create_dir_all(&run_dir).with_context(|| format!("创建运行目录失败: {}", run_dir.display()))?;
    fs::create_dir_all(&scrollback_dir)
        .with_context(|| format!("创建回放目录失败: {}", scrollback_dir.display()))?;

    // 跨进程启动互斥锁：串行化清理陈旧端点、绑定监听与原子落盘，防止双进程并发踩踏
    let Some(startup_lock) = acquire_startup_lock(&run_dir, &record_path)? else {
        return Ok(());
    };

    // 持锁后二次探测，若先抢到锁的竞争进程已完成启动则释放锁并直接退出
    let old_record = read_endpoint_record(&record_path);
    if let Some(rec) = old_record.as_ref()
        && probe_existing_host(rec)
    {
        drop(startup_lock);
        return Ok(());
    }

    // 持锁期间清理失效的端点记录与本地过期 socket，再绑定并落盘
    if record_path.exists() {
        let _ = fs::remove_file(&record_path);
    }

    #[cfg(unix)]
    let socket_path = resolve_pty_host_socket_path(&home, PTY_HOST_PROTOCOL_VERSION);
    #[cfg(unix)]
    cleanup_stale_unix_socket(&home, &socket_path, old_record.as_ref());

    #[cfg(unix)]
    let (listener, transport, endpoint) = bind_unix_listener(&socket_path)?;
    #[cfg(windows)]
    let (listener, transport, endpoint) = bind_windows_listener()?;

    listener
        .set_nonblocking(true)
        .context("设置监听套接字非阻塞模式失败")?;

    let auth_token = Uuid::new_v4().to_string();
    let executable_path = std::env::current_exe()
        .ok()
        .map(|p| arbiter_workspace::canonicalize_clean(&p).unwrap_or(p))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let record = HostEndpointRecord {
        protocol_version: PTY_HOST_PROTOCOL_VERSION,
        host_version: arbiter_workspace::CURRENT_VERSION.to_string(),
        pid: std::process::id(),
        transport,
        endpoint,
        executable_path,
        auth_token: auth_token.clone(),
        started_at_unix: unix_now_secs(),
    };
    let json_bytes = serde_json::to_vec_pretty(&record).context("序列化端点记录失败")?;
    arbiter_workspace::atomic_write_bytes(&record_path, &json_bytes, true)
        .context("原子写入端点记录失败")?;

    drop(startup_lock);

    let state = Arc::new(HostState {
        scrollback_dir,
        auth_token,
        started_at: Instant::now(),
        slots: Mutex::new(HashMap::new()),
        next_conn_id: AtomicU64::new(1),
        shutdown: AtomicBool::new(false),
    });

    spawn_reaper_thread(state.clone());

    while !state.shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(err) = stream.set_nonblocking(false) {
                    eprintln!("arbiter-pty-host: 恢复客户端套接字阻塞模式失败: {err}");
                    continue;
                }
                #[cfg(windows)]
                {
                    let _ = stream.set_nodelay(true);
                }
                let state_ref = state.clone();
                thread::spawn(move || handle_connection(state_ref, stream));
            }
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(ref err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                eprintln!("arbiter-pty-host: 接收客户端连接失败: {err}");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    // 留出短暂窗口使 ShutdownIfEmpty 回执得以刷出
    thread::sleep(Duration::from_millis(50));
    drop(listener);

    #[cfg(unix)]
    cleanup_endpoint_on_exit(&record_path, Some(&socket_path));
    #[cfg(windows)]
    cleanup_endpoint_on_exit(&record_path, None);

    Ok(())
}

/// 跨进程启动互斥锁守卫，析构时仅释放内核文件锁（绝不删除锁文件以保证同 inode 零 TOCTOU）
struct StartupLockGuard(fs::File);

impl Drop for StartupLockGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn acquire_startup_lock(run_dir: &Path, record_path: &Path) -> Result<Option<StartupLockGuard>> {
    let lock_path = run_dir.join(format!("pty-host-v{PTY_HOST_PROTOCOL_VERSION}.lock"));
    let mut opts = fs::OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(unix)]
    opts.mode(0o600);

    let file = opts
        .open(&lock_path)
        .with_context(|| format!("打开启动锁文件失败: {}", lock_path.display()))?;

    let timeout = Duration::from_secs(STARTUP_LOCK_TIMEOUT_SECS);
    let started = Instant::now();

    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(StartupLockGuard(file))),
            Err(fs::TryLockError::WouldBlock) => {
                // 竞争对手可能已完成落盘并正在监听，快速探测命中即可直接收敛退出
                if probe_record_healthy(record_path) {
                    return Ok(None);
                }
                if started.elapsed() >= timeout {
                    bail!("等待启动锁超时: {}", lock_path.display());
                }
                thread::sleep(Duration::from_millis(STARTUP_LOCK_RETRY_INTERVAL_MS));
            }
            Err(fs::TryLockError::Error(err)) => {
                return Err(err)
                    .with_context(|| format!("获取启动锁失败: {}", lock_path.display()));
            }
        }
    }
}

fn probe_record_healthy(record_path: &Path) -> bool {
    let Some(rec) = read_endpoint_record(record_path) else {
        return false;
    };
    probe_existing_host(&rec)
}

fn read_endpoint_record(record_path: &Path) -> Option<HostEndpointRecord> {
    let raw = fs::read_to_string(record_path).ok()?;
    serde_json::from_str::<HostEndpointRecord>(&raw).ok()
}

fn probe_existing_host(record: &HostEndpointRecord) -> bool {
    if record.protocol_version != PTY_HOST_PROTOCOL_VERSION || record.endpoint.is_empty() {
        return false;
    }

    let timeout = Duration::from_millis(PROBE_TIMEOUT_MS);
    let mut stream = match connect_probe_stream(record, timeout) {
        Some(s) => s,
        None => return false,
    };

    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let hello = ClientMessage::Hello {
        protocol_version: PTY_HOST_PROTOCOL_VERSION,
        client_version: arbiter_workspace::CURRENT_VERSION.to_string(),
        auth_token: record.auth_token.clone(),
    };
    let Ok(payload) = serde_json::to_vec(&hello) else {
        return false;
    };
    if write_frame(&mut stream, FRAME_TYPE_CONTROL, &payload).is_err() {
        return false;
    }

    let Ok(frame) = read_frame(&mut stream) else {
        return false;
    };
    if frame.frame_type != FRAME_TYPE_CONTROL {
        return false;
    }

    matches!(
        serde_json::from_slice::<ServerMessage>(&frame.payload),
        Ok(ServerMessage::HelloAck {
            protocol_version,
            ..
        }) if protocol_version == PTY_HOST_PROTOCOL_VERSION
    )
}

#[cfg(unix)]
fn connect_probe_stream(record: &HostEndpointRecord, _timeout: Duration) -> Option<IpcStream> {
    if record.transport != "unix" {
        return None;
    }
    UnixStream::connect(&record.endpoint).ok()
}

#[cfg(windows)]
fn connect_probe_stream(record: &HostEndpointRecord, timeout: Duration) -> Option<IpcStream> {
    if record.transport != "tcp" {
        return None;
    }
    let addr: SocketAddr = record.endpoint.parse().ok()?;
    TcpStream::connect_timeout(&addr, timeout).ok()
}

#[cfg(unix)]
fn cleanup_stale_unix_socket(
    home: &Path,
    socket_path: &Path,
    old_record: Option<&HostEndpointRecord>,
) {
    let default_sock = home
        .join("run")
        .join(format!("pty-host-v{PTY_HOST_PROTOCOL_VERSION}.sock"));
    if let Some(rec) = old_record
        && rec.transport == "unix"
        && !rec.endpoint.is_empty()
    {
        let old_sock = PathBuf::from(&rec.endpoint);
        let is_tmp_fallback = rec.endpoint.starts_with("/tmp/arbiter-pty-host-")
            && rec
                .endpoint
                .ends_with(&format!("-v{PTY_HOST_PROTOCOL_VERSION}.sock"));
        if old_sock == socket_path || old_sock == default_sock || is_tmp_fallback {
            let _ = fs::remove_file(&old_sock);
        }
    }
    let _ = fs::remove_file(socket_path);
}

#[cfg(unix)]
fn bind_unix_listener(socket_path: &Path) -> Result<(IpcListener, String, String)> {
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建 Unix Socket 父目录失败: {}", parent.display()))?;
    }
    let listener = UnixListener::bind(socket_path)
        .with_context(|| format!("绑定 Unix Socket 失败: {}", socket_path.display()))?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("设置 Unix Socket 0600 权限失败: {}", socket_path.display()))?;
    Ok((
        listener,
        "unix".to_string(),
        socket_path.to_string_lossy().into_owned(),
    ))
}

#[cfg(windows)]
fn bind_windows_listener() -> Result<(IpcListener, String, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").context("绑定本地回环 TCP 端口失败")?;
    let addr = listener.local_addr().context("获取回环监听地址失败")?;
    Ok((listener, "tcp".to_string(), addr.to_string()))
}

fn cleanup_endpoint_on_exit(record_path: &Path, socket_path: Option<&Path>) {
    let my_pid = std::process::id();
    let Some(record) = read_endpoint_record(record_path) else {
        return;
    };
    if record.pid != my_pid {
        return;
    }
    let _ = fs::remove_file(record_path);
    if let Some(sock) = socket_path {
        let _ = fs::remove_file(sock);
    }
}

fn handle_connection(state: Arc<HostState>, mut reader_stream: IpcStream) {
    let _ = reader_stream.set_read_timeout(Some(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS)));
    let _ = reader_stream.set_write_timeout(Some(Duration::from_secs(HANDSHAKE_TIMEOUT_SECS)));

    // 首个控制帧必须为 Hello 握手并校验协议版本与鉴权令牌
    let first_frame = match read_frame(&mut reader_stream) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    if first_frame.frame_type != FRAME_TYPE_CONTROL {
        send_handshake_error(&mut reader_stream, "首个传输帧必须为控制帧");
        return;
    }
    let hello = match serde_json::from_slice::<ClientMessage>(&first_frame.payload) {
        Ok(ClientMessage::Hello {
            protocol_version,
            auth_token,
            ..
        }) => (protocol_version, auth_token),
        Ok(_) => {
            send_handshake_error(&mut reader_stream, "首个控制消息必须为 Hello");
            return;
        }
        Err(err) => {
            send_handshake_error(&mut reader_stream, &format!("解析 Hello 握手失败: {err}"));
            return;
        }
    };

    if hello.0 != PTY_HOST_PROTOCOL_VERSION {
        send_handshake_error(
            &mut reader_stream,
            &format!(
                "协议版本不匹配: Host v{}, 客户端 v{}",
                PTY_HOST_PROTOCOL_VERSION, hello.0
            ),
        );
        return;
    }
    if hello.1 != state.auth_token {
        send_handshake_error(&mut reader_stream, "鉴权令牌无效");
        return;
    }

    let _ = reader_stream.set_read_timeout(None);

    let Ok(mut writer_stream) = reader_stream.try_clone() else {
        return;
    };
    let Ok(shutdown_stream) = reader_stream.try_clone() else {
        return;
    };

    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::sync_channel::<OutboundFrame>(CLIENT_OUTBOUND_QUEUE_CAP);
    let client = Arc::new(ClientHandle {
        conn_id,
        tx: Mutex::new(Some(tx)),
        closed: AtomicBool::new(false),
        shutdown_stream: Mutex::new(Some(shutdown_stream)),
    });

    let writer_client = client.clone();
    thread::spawn(move || {
        while let Ok(frame) = rx.recv() {
            if write_frame(&mut writer_stream, frame.frame_type, &frame.payload).is_err() {
                break;
            }
        }
        writer_client.close();
    });

    if !client.send_control(&ServerMessage::HelloAck {
        protocol_version: PTY_HOST_PROTOCOL_VERSION,
        host_version: arbiter_workspace::CURRENT_VERSION.to_string(),
        host_pid: std::process::id(),
        pty_write_ack: true,
        kill_waits_exit: true,
    }) {
        client.close();
        return;
    }

    loop {
        if !client.is_alive() {
            break;
        }
        let frame = match read_frame(&mut reader_stream) {
            Ok(f) => f,
            Err(_) => break,
        };
        match frame.frame_type {
            FRAME_TYPE_CONTROL => {
                let msg = match serde_json::from_slice::<ClientMessage>(&frame.payload) {
                    Ok(m) => m,
                    Err(err) => {
                        client.send_control(&ServerMessage::Error {
                            req_id: None,
                            message: format!("解析控制消息失败: {err}"),
                        });
                        continue;
                    }
                };
                handle_control_message(&state, &client, msg);
            }
            FRAME_TYPE_PTY_DATA => match decode_pty_data_payload(&frame.payload) {
                Ok((terminal_id, data)) => {
                    let _ = write_pty_input(&state, terminal_id, data);
                }
                Err(err) => {
                    client.send_control(&ServerMessage::Error {
                        req_id: None,
                        message: format!("解码 PTY 输入帧失败: {err}"),
                    });
                }
            },
            other => {
                client.send_control(&ServerMessage::Error {
                    req_id: None,
                    message: format!("不支持的上行帧类型: {other}"),
                });
            }
        }
    }

    client.close();
    detach_client_subscriptions(&state, conn_id);
}

fn send_handshake_error(stream: &mut IpcStream, message: &str) {
    let err_msg = ServerMessage::Error {
        req_id: None,
        message: message.to_string(),
    };
    if let Ok(payload) = serde_json::to_vec(&err_msg) {
        let _ = write_frame(stream, FRAME_TYPE_CONTROL, &payload);
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn handle_control_message(state: &Arc<HostState>, client: &Arc<ClientHandle>, msg: ClientMessage) {
    match msg {
        ClientMessage::Hello { .. } => {
            client.send_control(&ServerMessage::Error {
                req_id: None,
                message: "连接已完成握手，禁止重复发送 Hello".to_string(),
            });
        }
        ClientMessage::Ping { req_id } => {
            client.send_control(&ServerMessage::Pong { req_id });
        }
        ClientMessage::WritePty { req_id, terminal_id, data } => {
            match write_pty_input(state, terminal_id, &data) {
                Ok(()) => {
                    client.send_control(&ServerMessage::PtyWriteAck { req_id });
                }
                Err(error) => {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: format!("{error:#}"),
                    });
                }
            }
        }
        ClientMessage::ListTerminals { req_id } => {
            let slot_arcs: Vec<Arc<HostedPtySlot>> = {
                let Ok(slots) = state.slots.lock() else {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: "读取终端槽位表失败".to_string(),
                    });
                    return;
                };
                slots.values().cloned().collect()
            };

            let mut terminals = Vec::with_capacity(slot_arcs.len());
            for slot_arc in slot_arcs {
                if let Ok(inner) = slot_arc.inner.lock() {
                    if inner.killed {
                        continue;
                    }
                    terminals.push(HostTerminalInfo {
                        meta: inner.meta.clone(),
                        alive: inner.alive,
                        child_pid: inner.child_pid,
                        cols: inner.cols,
                        rows: inner.rows,
                        exit_code: inner.exit_code,
                        last_output_age_ms: elapsed_ms_u64(inner.last_output_at),
                    });
                }
            }
            client.send_control(&ServerMessage::TerminalList { req_id, terminals });
        }
        ClientMessage::CreateTerminal {
            req_id,
            meta,
            bin,
            args,
            cwd,
            env,
            cols,
            rows,
            pixel_width,
            pixel_height,
        } => {
            handle_create_terminal(
                state,
                client,
                req_id,
                meta,
                bin,
                args,
                cwd,
                env,
                cols,
                rows,
                pixel_width,
                pixel_height,
            );
        }
        ClientMessage::Attach {
            req_id,
            terminal_id,
        } => {
            handle_attach(state, client, req_id, terminal_id);
        }
        ClientMessage::Detach { terminal_id } => {
            let slot_opt = state
                .slots
                .lock()
                .ok()
                .and_then(|slots| slots.get(&terminal_id).cloned());
            if let Some(slot_arc) = slot_opt
                && let Ok(mut inner) = slot_arc.inner.lock()
            {
                clear_slot_client(&mut inner, client.conn_id);
            }
        }
        ClientMessage::DetachAll { req_id } => {
            detach_client_subscriptions(state, client.conn_id);
            client.send_control(&ServerMessage::DetachAllAck { req_id });
        }
        ClientMessage::Resize {
            terminal_id,
            cols,
            rows,
            pixel_width,
            pixel_height,
        } => {
            let (cols, rows) = clamp_pty_size(cols, rows);
            let slot_opt = state
                .slots
                .lock()
                .ok()
                .and_then(|slots| slots.get(&terminal_id).cloned());
            if let Some(slot_arc) = slot_opt
                && let Ok(mut inner) = slot_arc.inner.lock()
            {
                inner.cols = cols;
                inner.rows = rows;
                if inner.alive
                    && let Some(master) = inner.master.as_ref()
                {
                    let _ = master.resize(PtySize {
                        rows,
                        cols,
                        pixel_width,
                        pixel_height,
                    });
                }
            }
        }
        ClientMessage::UpdateMeta { terminal_id, mut meta } => {
            meta.terminal_id = terminal_id;
            let slot_opt = state
                .slots
                .lock()
                .ok()
                .and_then(|slots| slots.get(&terminal_id).cloned());
            if let Some(slot_arc) = slot_opt
                && let Ok(mut inner) = slot_arc.inner.lock()
            {
                inner.meta = meta;
            }
        }
        ClientMessage::KillTerminal {
            req_id,
            terminal_id,
        } => {
            let slot_arc = match state.slots.lock() {
                Ok(slots) => match slots.get(&terminal_id).cloned() {
                    Some(slot) => slot,
                    None => {
                        client.send_control(&ServerMessage::Error {
                            req_id: Some(req_id),
                            message: format!(
                                "未找到可核验的 PTY 终端槽位 ({terminal_id})，无法确认进程已退出"
                            ),
                        });
                        return;
                    }
                },
                Err(err) => {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: format!("锁定 PTY 槽位表失败: {err}"),
                    });
                    return;
                }
            };
            if let Err(err) = kill_and_cleanup_slot(&slot_arc, KILL_WAIT_EXIT_TIMEOUT) {
                client.send_control(&ServerMessage::Error {
                    req_id: Some(req_id),
                    message: format!("{err:#}"),
                });
                return;
            }
            match state.slots.lock() {
                Ok(mut slots) => {
                    if slots
                        .get(&terminal_id)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &slot_arc))
                    {
                        slots.remove(&terminal_id);
                    }
                }
                Err(err) => {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: format!("清理 PTY 槽位表失败: {err}"),
                    });
                    return;
                }
            }
            client.send_control(&ServerMessage::KillAck { req_id });
        }
        ClientMessage::KillAll { req_id } => {
            let snapshot: Vec<(Uuid, Arc<HostedPtySlot>)> = match state.slots.lock() {
                Ok(slots) => slots.iter().map(|(&id, s)| (id, s.clone())).collect(),
                Err(err) => {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: format!("锁定 PTY 槽位表失败: {err}"),
                    });
                    return;
                }
            };
            let mut failures: Vec<String> = Vec::new();
            for (terminal_id, slot_arc) in snapshot {
                match kill_and_cleanup_slot(&slot_arc, KILL_WAIT_EXIT_TIMEOUT) {
                    Ok(()) => match state.slots.lock() {
                        Ok(mut slots) => {
                            if slots
                                .get(&terminal_id)
                                .is_some_and(|cur| Arc::ptr_eq(cur, &slot_arc))
                            {
                                slots.remove(&terminal_id);
                            }
                        }
                        Err(err) => {
                            failures.push(format!("清理槽位 {terminal_id} 失败: {err}"));
                        }
                    },
                    Err(err) => {
                        failures.push(format!("终端 {terminal_id} 停机失败: {err:#}"));
                    }
                }
            }
            if !failures.is_empty() {
                client.send_control(&ServerMessage::Error {
                    req_id: Some(req_id),
                    message: format!("部分 PTY 终端未能确认退出: {}", failures.join("; ")),
                });
                return;
            }
            client.send_control(&ServerMessage::KillAck { req_id });
        }
        ClientMessage::ShutdownIfEmpty { req_id } => {
            let retained_to_clean = {
                let Ok(mut slots) = state.slots.lock() else {
                    client.send_control(&ServerMessage::Error {
                        req_id: Some(req_id),
                        message: "检查槽位状态失败".to_string(),
                    });
                    return;
                };
                let any_alive = slots
                    .values()
                    .any(|s| s.inner.lock().map(|g| g.alive).unwrap_or(false));
                if any_alive {
                    Vec::new()
                } else {
                    state.shutdown.store(true, Ordering::SeqCst);
                    slots.drain().map(|(_, s)| s).collect()
                }
            };

            for slot_arc in retained_to_clean {
                let _ = kill_and_cleanup_slot(&slot_arc, KILL_WAIT_EXIT_TIMEOUT);
            }
            client.send_control(&ServerMessage::KillAck { req_id });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_create_terminal(
    state: &Arc<HostState>,
    client: &Arc<ClientHandle>,
    req_id: u64,
    mut meta: HostTerminalMeta,
    bin: String,
    args: Vec<String>,
    cwd: String,
    env: HashMap<String, String>,
    cols: u16,
    rows: u16,
    pixel_width: u16,
    pixel_height: u16,
) {
    let terminal_id = if meta.terminal_id.is_nil() {
        let id = Uuid::new_v4();
        meta.terminal_id = id;
        id
    } else {
        meta.terminal_id
    };

    if state.shutdown.load(Ordering::SeqCst) {
        client.send_control(&ServerMessage::Error {
            req_id: Some(req_id),
            message: "Host 正在退出，请重连新实例".to_string(),
        });
        return;
    }

    let (cols, rows) = clamp_pty_size(cols, rows);
    let pty_system = native_pty_system();
    let pair = match pty_system.openpty(PtySize {
        rows,
        cols,
        pixel_width,
        pixel_height,
    }) {
        Ok(p) => p,
        Err(err) => {
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("打开系统 PTY 失败: {err}"),
            });
            return;
        }
    };

    // 按客户端透传参数原样启动，不做二次 shim 解析或环境猜测；先清除宿主进程继承的旧 ARBITER_*
    let mut cmd = CommandBuilder::new(&bin);
    cmd.args(&args);
    if !cwd.trim().is_empty() {
        cmd.cwd(&cwd);
    }
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().to_ascii_uppercase().starts_with("ARBITER_") {
            cmd.env_remove(k);
        }
    }
    for (k, v) in &env {
        cmd.env(k, v);
    }

    let child = match pair.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(err) => {
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("启动 PTY 子进程失败 ({bin}): {err}"),
            });
            return;
        }
    };
    drop(pair.slave);

    let child_pid = child.process_id();
    let reader = match pair.master.try_clone_reader() {
        Ok(r) => r,
        Err(err) => {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("克隆 PTY 读取句柄失败: {err}"),
            });
            return;
        }
    };
    let writer = match pair.master.take_writer() {
        Ok(w) => w,
        Err(err) => {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("获取 PTY 写入句柄失败: {err}"),
            });
            return;
        }
    };

    let now_unix = unix_now_secs();
    if meta.spawned_unix == 0 {
        meta.spawned_unix = now_unix;
    }
    if meta.created_at_unix == 0 {
        meta.created_at_unix = meta.spawned_unix;
    }
    let spawned_unix = meta.spawned_unix;

    let replay = ReplayRingBuffer::new(&state.scrollback_dir, terminal_id);
    let slot = Arc::new(HostedPtySlot {
        inner: Mutex::new(SlotInner {
            meta,
            alive: true,
            killed: false,
            child_reaped: false,
            reap_error: None,
            child_pid,
            exit_code: None,
            exited_at: None,
            last_output_at: Instant::now(),
            cols,
            rows,
            master: Some(pair.master),
            child: Some(child),
            killer: None,
            replay,
            subscriber: Some(ClientSubscriber {
                conn_id: client.conn_id,
                client: client.clone(),
            }),
            attach_stage: None,
            next_attach_seq: 0,
        }),
        writer: Mutex::new(Some(writer)),
        exit_cond: Condvar::new(),
    });

    {
        let Ok(mut slots) = state.slots.lock() else {
            let _ = kill_and_cleanup_slot(&slot, KILL_WAIT_EXIT_TIMEOUT);
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: "获取终端槽位锁失败".to_string(),
            });
            return;
        };
        if state.shutdown.load(Ordering::SeqCst) {
            drop(slots);
            let _ = kill_and_cleanup_slot(&slot, KILL_WAIT_EXIT_TIMEOUT);
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: "Host 正在退出，请重连新实例".to_string(),
            });
            return;
        }
        if slots.contains_key(&terminal_id) {
            drop(slots);
            let _ = kill_and_cleanup_slot(&slot, KILL_WAIT_EXIT_TIMEOUT);
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("终端 {terminal_id} 已存在"),
            });
            return;
        }
        slots.insert(terminal_id, slot.clone());
    }

    // 先发送 CreateTerminalAck 再启动读线程，确保应答帧严密排在首批 PTY 输出之前
    client.send_control(&ServerMessage::CreateTerminalAck {
        req_id,
        terminal_id,
        child_pid,
        spawned_unix,
    });

    spawn_pty_reader(terminal_id, slot, reader);
}

fn handle_attach(
    state: &Arc<HostState>,
    client: &Arc<ClientHandle>,
    req_id: u64,
    terminal_id: Uuid,
) {
    let slot_opt = state
        .slots
        .lock()
        .ok()
        .and_then(|slots| slots.get(&terminal_id).cloned());
    let Some(slot_arc) = slot_opt else {
        client.send_control(&ServerMessage::Error {
            req_id: Some(req_id),
            message: format!("终端 {terminal_id} 不存在或已回收"),
        });
        return;
    };

    // 第 1-2 步：持槽位锁抢占旧订阅、生成回放快照并安装并发暂存队列
    let (attach_seq, replay_snap) = {
        let Ok(mut inner) = slot_arc.inner.lock() else {
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("锁定终端 {terminal_id} 失败"),
            });
            return;
        };
        if inner.killed {
            client.send_control(&ServerMessage::Error {
                req_id: Some(req_id),
                message: format!("终端 {terminal_id} 已被终止"),
            });
            return;
        }

        inner.subscriber = None;
        inner.attach_stage = None;
        inner.next_attach_seq = inner.next_attach_seq.wrapping_add(1);
        let attach_seq = inner.next_attach_seq;
        let replay_snap = inner.replay.snapshot();
        inner.attach_stage = Some(AttachStage {
            attach_seq,
            conn_id: client.conn_id,
            client: client.clone(),
            staged: Vec::new(),
        });

        let sent = client.send_control(&ServerMessage::AttachBegin {
            req_id,
            terminal_id,
            cols: inner.cols,
            rows: inner.rows,
        });
        if !sent {
            inner.attach_stage = None;
            return;
        }

        (attach_seq, replay_snap)
    };

    // 第 3 步：释放槽位锁后按 <= 64 KiB 分片发送 0x03 ReplayData
    for chunk in replay_snap.data.chunks(PTY_DATA_CHUNK_MAX) {
        let payload = encode_replay_data_payload(terminal_id, replay_snap.seq_end, chunk);
        if !client.send_frame(FRAME_TYPE_REPLAY_DATA, payload) {
            break;
        }
    }

    // 第 4 步：重新持锁校验 attach_stage 有效性，发送 AttachReady 并排空增量输出后切换实时订阅
    let Ok(mut inner) = slot_arc.inner.lock() else {
        return;
    };
    let still_valid = !inner.killed
        && client.is_alive()
        && inner
            .attach_stage
            .as_ref()
            .is_some_and(|s| s.attach_seq == attach_seq && s.conn_id == client.conn_id);
    if !still_valid {
        if inner
            .attach_stage
            .as_ref()
            .is_some_and(|s| s.attach_seq == attach_seq)
        {
            inner.attach_stage = None;
        }
        return;
    }

    let stage = inner.attach_stage.take().expect("已校验 attach_stage 存在");
    let ready_sent = client.send_control(&ServerMessage::AttachReady {
        req_id,
        terminal_id,
        child_pid: inner.child_pid,
        alive: inner.alive,
        exit_code: inner.exit_code,
        last_output_age_ms: elapsed_ms_u64(inner.last_output_at),
        replay_bytes: replay_snap.data.len() as u64,
        truncated: replay_snap.truncated,
    });
    if !ready_sent {
        return;
    }

    for chunk in stage.staged.chunks(PTY_DATA_CHUNK_MAX) {
        let payload = encode_pty_data_payload(terminal_id, chunk);
        if !client.send_frame(FRAME_TYPE_PTY_DATA, payload) {
            return;
        }
    }

    inner.subscriber = Some(ClientSubscriber {
        conn_id: client.conn_id,
        client: client.clone(),
    });
}

fn spawn_pty_reader(
    terminal_id: Uuid,
    slot: Arc<HostedPtySlot>,
    mut reader: Box<dyn Read + Send>,
) {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let data = &buf[..n];
                    let mut slow_client: Option<Arc<ClientHandle>> = None;
                    {
                        let Ok(mut inner) = slot.inner.lock() else {
                            break;
                        };
                        if inner.killed {
                            break;
                        }
                        inner.last_output_at = Instant::now();
                        inner.replay.push(data);

                        if let Some(stage) = inner.attach_stage.as_mut() {
                            if stage.staged.len().saturating_add(data.len())
                                > ATTACH_STAGE_MAX_BYTES
                            {
                                let stage = inner.attach_stage.take().expect("attach_stage 存在");
                                if inner
                                    .subscriber
                                    .as_ref()
                                    .is_some_and(|s| s.conn_id == stage.conn_id)
                                {
                                    inner.subscriber = None;
                                }
                                slow_client = Some(stage.client);
                            } else {
                                stage.staged.extend_from_slice(data);
                            }
                        } else if let Some(sub) = inner.subscriber.as_ref() {
                            let client = sub.client.clone();
                            let mut offset = 0;
                            while offset < data.len() {
                                let end = (offset + PTY_DATA_CHUNK_MAX).min(data.len());
                                let payload =
                                    encode_pty_data_payload(terminal_id, &data[offset..end]);
                                if !client.send_frame(FRAME_TYPE_PTY_DATA, payload) {
                                    break;
                                }
                                offset = end;
                            }
                        }
                    }

                    if let Some(client) = slow_client {
                        eprintln!(
                            "arbiter-pty-host: 终端 {} 附着暂存超 {} 字节，已中止慢客户端 conn_id={}",
                            terminal_id, ATTACH_STAGE_MAX_BYTES, client.conn_id
                        );
                        client.close();
                    }
                }
                Err(ref err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        let mut child_to_wait: Option<Box<dyn Child + Send + Sync>> = None;
        {
            let Ok(mut inner) = slot.inner.lock() else {
                return;
            };
            if inner.killed {
                return;
            }
            if let Some(mut child) = inner.child.take() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        inner.exit_code = Some(status.exit_code() as i32);
                        inner.child_reaped = true;
                        inner.reap_error = None;
                        slot.exit_cond.notify_all();
                    }
                    Ok(None) => {
                        inner.killer = Some(child.clone_killer());
                        child_to_wait = Some(child);
                    }
                    Err(err) => {
                        inner.reap_error = Some(format!("检查 PTY 子进程退出状态失败: {err}"));
                        slot.exit_cond.notify_all();
                    }
                }
            }
            if child_to_wait.is_none() {
                finalize_slot_exit(&mut inner, &slot, terminal_id);
                return;
            }
        }

        if let Some(mut child) = child_to_wait {
            let wait_res = child.wait();
            if let Ok(mut inner) = slot.inner.lock() {
                inner.killer = None;
                match wait_res {
                    Ok(status) => {
                        if inner.exit_code.is_none() {
                            inner.exit_code = Some(status.exit_code() as i32);
                        }
                        inner.child_reaped = true;
                        inner.reap_error = None;
                    }
                    Err(err) => {
                        inner.reap_error = Some(format!("等待 PTY 子进程退出失败: {err}"));
                    }
                }
                slot.exit_cond.notify_all();
                if inner.killed {
                    return;
                }
                finalize_slot_exit(&mut inner, &slot, terminal_id);
            }
        }
    });
}

fn finalize_slot_exit(inner: &mut SlotInner, slot: &HostedPtySlot, terminal_id: Uuid) {
    inner.alive = false;
    inner.exited_at = Some(Instant::now());
    inner.master = None;
    if let Ok(mut writer_guard) = slot.writer.lock() {
        let _ = writer_guard.take();
    }
    if let Some(sub) = inner.subscriber.as_ref() {
        sub.client.send_control(&ServerMessage::TerminalExited {
            terminal_id,
            exit_code: inner.exit_code,
        });
    }
}

fn write_pty_input(state: &HostState, terminal_id: Uuid, data: &[u8]) -> anyhow::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let slot = state
        .slots
        .lock()
        .map_err(|error| anyhow::anyhow!("读取终端槽位表失败: {error}"))?
        .get(&terminal_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("未找到托管终端 {terminal_id}"))?;
    let mut writer_guard = slot
        .writer
        .lock()
        .map_err(|error| anyhow::anyhow!("PTY writer 锁异常 ({terminal_id}): {error}"))?;
    let writer = writer_guard.as_mut()
        .ok_or_else(|| anyhow::anyhow!("托管终端 {terminal_id} 的 PTY writer 已关闭"))?;
    if let Err(error) = writer.write_all(data).and_then(|()| writer.flush()) {
        let _ = writer_guard.take();
        return Err(anyhow::Error::new(error).context(format!("写入托管终端 {terminal_id} 失败")));
    }
    Ok(())
}

fn detach_client_subscriptions(state: &Arc<HostState>, conn_id: u64) {
    let slot_arcs: Vec<Arc<HostedPtySlot>> = state
        .slots
        .lock()
        .map(|slots| slots.values().cloned().collect())
        .unwrap_or_default();
    for slot_arc in slot_arcs {
        if let Ok(mut inner) = slot_arc.inner.lock() {
            clear_slot_client(&mut inner, conn_id);
        }
    }
}

fn clear_slot_client(inner: &mut SlotInner, conn_id: u64) {
    if inner
        .subscriber
        .as_ref()
        .is_some_and(|s| s.conn_id == conn_id)
    {
        inner.subscriber = None;
    }
    if inner
        .attach_stage
        .as_ref()
        .is_some_and(|s| s.conn_id == conn_id)
    {
        inner.attach_stage = None;
    }
}

fn kill_and_cleanup_slot(slot: &HostedPtySlot, wait_timeout: Duration) -> Result<()> {
    let (child, killer, master, already_reaped) = {
        let mut inner = slot
            .inner
            .lock()
            .map_err(|err| anyhow::anyhow!("锁定 PTY 槽位失败: {err}"))?;
        inner.killed = true;
        inner.subscriber = None;
        inner.attach_stage = None;
        let child = inner.child.take();
        let killer = inner.killer.take();
        let master = inner.master.take();
        let already_reaped = inner.child_reaped;
        (child, killer, master, already_reaped)
    };

    if let Ok(mut writer_guard) = slot.writer.lock() {
        let _ = writer_guard.take();
    }

    // 先终止子进程再释放 PTY master，避免 Windows ConPTY ClosePseudoConsole 阻塞死锁，最后阻塞确认真实退出
    if let Some(mut child) = child {
        match child.try_wait() {
            Ok(Some(status)) => {
                drop(master);
                if let Ok(mut inner) = slot.inner.lock() {
                    inner.alive = false;
                    if inner.exit_code.is_none() {
                        inner.exit_code = Some(status.exit_code() as i32);
                    }
                    if inner.exited_at.is_none() {
                        inner.exited_at = Some(Instant::now());
                    }
                    inner.child_reaped = true;
                    inner.reap_error = None;
                    inner.replay.cleanup();
                    slot.exit_cond.notify_all();
                }
                return Ok(());
            }
            Ok(None) => {
                if let Err(kill_err) = child.kill() {
                    if let Ok(Some(status)) = child.try_wait() {
                        drop(master);
                        if let Ok(mut inner) = slot.inner.lock() {
                            inner.alive = false;
                            if inner.exit_code.is_none() {
                                inner.exit_code = Some(status.exit_code() as i32);
                            }
                            if inner.exited_at.is_none() {
                                inner.exited_at = Some(Instant::now());
                            }
                            inner.child_reaped = true;
                            inner.reap_error = None;
                            inner.replay.cleanup();
                            slot.exit_cond.notify_all();
                        }
                        return Ok(());
                    }
                    drop(master);
                    if let Ok(mut inner) = slot.inner.lock() {
                        inner.child = Some(child);
                    }
                    bail!("终止 PTY 子进程失败: {kill_err}");
                }
                drop(master);
                let deadline = Instant::now() + wait_timeout;
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if let Ok(mut inner) = slot.inner.lock() {
                                inner.alive = false;
                                if inner.exit_code.is_none() {
                                    inner.exit_code = Some(status.exit_code() as i32);
                                }
                                if inner.exited_at.is_none() {
                                    inner.exited_at = Some(Instant::now());
                                }
                                inner.child_reaped = true;
                                inner.reap_error = None;
                                inner.replay.cleanup();
                                slot.exit_cond.notify_all();
                            }
                            return Ok(());
                        }
                        Ok(None) => {
                            let now = Instant::now();
                            if now >= deadline {
                                if let Ok(mut inner) = slot.inner.lock() {
                                    inner.child = Some(child);
                                }
                                bail!(
                                    "等待 PTY 子进程退出超时（{}ms）",
                                    wait_timeout.as_millis()
                                );
                            }
                            thread::sleep((deadline - now).min(KILL_WAIT_POLL_INTERVAL));
                        }
                        Err(err) => {
                            if let Ok(mut inner) = slot.inner.lock() {
                                inner.child = Some(child);
                                inner.reap_error =
                                    Some(format!("等待 PTY 子进程退出失败: {err}"));
                                slot.exit_cond.notify_all();
                            }
                            bail!("等待 PTY 子进程退出失败: {err}");
                        }
                    }
                }
            }
            Err(err) => {
                drop(master);
                if let Ok(mut inner) = slot.inner.lock() {
                    inner.child = Some(child);
                    inner.reap_error = Some(format!("检查 PTY 子进程退出状态失败: {err}"));
                    slot.exit_cond.notify_all();
                }
                bail!("检查 PTY 子进程退出状态失败: {err}");
            }
        }
    }

    if let Some(mut killer) = killer {
        if !already_reaped
            && let Err(kill_err) = killer.kill()
        {
            let reaped_now = slot
                .inner
                .lock()
                .map(|g| g.child_reaped)
                .unwrap_or(false);
            if !reaped_now {
                drop(master);
                if let Ok(mut inner) = slot.inner.lock() {
                    inner.killer = Some(killer);
                }
                bail!("终止异步回收中的 PTY 子进程失败: {kill_err}");
            }
        }
        drop(master);
        let inner = slot
            .inner
            .lock()
            .map_err(|err| anyhow::anyhow!("锁定 PTY 槽位失败: {err}"))?;
        let (mut inner, _wait_res) = slot
            .exit_cond
            .wait_timeout_while(inner, wait_timeout, |g| {
                !g.child_reaped && g.reap_error.is_none()
            })
            .map_err(|err| anyhow::anyhow!("等待 PTY 槽位退出条件变量失败: {err}"))?;
        if let Some(ref err) = inner.reap_error {
            bail!("{err}");
        }
        if !inner.child_reaped {
            inner.killer = Some(killer);
            bail!(
                "等待 PTY 子进程异步回收超时（{}ms）",
                wait_timeout.as_millis()
            );
        }
        inner.alive = false;
        if inner.exited_at.is_none() {
            inner.exited_at = Some(Instant::now());
        }
        inner.replay.cleanup();
        return Ok(());
    }

    drop(master);
    let inner = slot
        .inner
        .lock()
        .map_err(|err| anyhow::anyhow!("锁定 PTY 槽位失败: {err}"))?;
    let (mut inner, _wait_res) = slot
        .exit_cond
        .wait_timeout_while(inner, wait_timeout, |g| {
            !g.child_reaped && g.reap_error.is_none()
        })
        .map_err(|err| anyhow::anyhow!("等待 PTY 槽位退出条件变量失败: {err}"))?;
    if let Some(ref err) = inner.reap_error {
        bail!("{err}");
    }
    if !inner.child_reaped {
        bail!(
            "等待 PTY 子进程退出确认超时（{}ms）",
            wait_timeout.as_millis()
        );
    }
    inner.alive = false;
    if inner.exited_at.is_none() {
        inner.exited_at = Some(Instant::now());
    }
    inner.replay.cleanup();
    Ok(())
}

fn spawn_reaper_thread(state: Arc<HostState>) {
    thread::spawn(move || {
        let mut empty_since: Option<Instant> = None;
        while !state.shutdown.load(Ordering::SeqCst) {
            for _ in 0..5 {
                if state.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                thread::sleep(Duration::from_millis(200));
            }

            let snapshot: Vec<(Uuid, Arc<HostedPtySlot>)> = state
                .slots
                .lock()
                .map(|slots| slots.iter().map(|(id, s)| (*id, s.clone())).collect())
                .unwrap_or_default();

            let mut expired_ids = Vec::new();
            for (tid, slot_arc) in &snapshot {
                if let Ok(inner) = slot_arc.inner.lock()
                    && !inner.alive
                    && inner
                        .exited_at
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(RETENTION_SECS))
                {
                    expired_ids.push(*tid);
                }
            }

            if !expired_ids.is_empty() {
                let mut removed_slots = Vec::with_capacity(expired_ids.len());
                if let Ok(mut slots) = state.slots.lock() {
                    for tid in expired_ids {
                        let should_remove = slots
                            .get(&tid)
                            .and_then(|s| s.inner.lock().ok().map(|g| !g.alive))
                            .unwrap_or(false);
                        if should_remove && let Some(s) = slots.remove(&tid) {
                            removed_slots.push(s);
                        }
                    }
                }
                for s in removed_slots {
                    let _ = kill_and_cleanup_slot(&s, KILL_WAIT_EXIT_TIMEOUT);
                }
            }

            let Ok(slots) = state.slots.lock() else {
                continue;
            };
            if slots.is_empty() {
                let since = empty_since.get_or_insert_with(Instant::now);
                if state.started_at.elapsed() >= Duration::from_secs(STARTUP_GRACE_SECS)
                    && since.elapsed() >= Duration::from_secs(EMPTY_IDLE_EXIT_SECS)
                {
                    state.shutdown.store(true, Ordering::SeqCst);
                    break;
                }
            } else {
                empty_since = None;
            }
        }
    });
}

fn elapsed_ms_u64(since: Instant) -> u64 {
    since.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
