//! PTY Host 多路复用客户端（跨平台读写拆分复用帧传输）

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::protocol::{
    ClientMessage, FRAME_TYPE_CONTROL, FRAME_TYPE_PTY_DATA, FRAME_TYPE_REPLAY_DATA,
    HostEndpointRecord, HostTerminalInfo, HostTerminalMeta, MAX_FRAME_PAYLOAD, PTY_DATA_CHUNK_MAX,
    PTY_HOST_PROTOCOL_VERSION, ServerMessage, clamp_pty_size, decode_pty_data_payload,
    decode_replay_data_payload, encode_pty_data_payload, endpoint_record_path, read_frame,
    write_frame,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(5);
const START_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
const START_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// 托管终端流式事件
#[derive(Debug, Clone)]
pub enum TerminalStreamEvent {
    AttachBegin {
        cols: u16,
        rows: u16,
    },
    ReplayData {
        seq_end: u64,
        data: Vec<u8>,
    },
    AttachReady {
        child_pid: Option<u32>,
        alive: bool,
        exit_code: Option<i32>,
        last_output_age_ms: u64,
        replay_bytes: u64,
        truncated: bool,
    },
    LiveData(Vec<u8>),
    Exited {
        exit_code: Option<i32>,
    },
    Disconnected {
        reason: String,
    },
}

/// 创建托管终端请求参数
#[derive(Debug, Clone)]
pub struct CreateTerminalRequest {
    pub meta: HostTerminalMeta,
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: HashMap<String, String>,
    pub cols: u16,
    pub rows: u16,
}

/// 创建托管终端成功句柄
#[derive(Debug)]
pub struct CreatedTerminalHandle {
    pub terminal_id: Uuid,
    pub child_pid: Option<u32>,
    pub spawned_unix: u64,
    pub events: mpsc::Receiver<TerminalStreamEvent>,
}

/// 附着已有托管终端成功句柄
#[derive(Debug)]
pub struct AttachedTerminalHandle {
    pub terminal_id: Uuid,
    pub events: mpsc::Receiver<TerminalStreamEvent>,
}

enum TransportStream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl TransportStream {
    fn try_clone(&self) -> std::io::Result<Self> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.try_clone().map(Self::Unix),
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp),
        }
    }

    fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(dur),
            Self::Tcp(stream) => stream.set_read_timeout(dur),
        }
    }

    fn set_write_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(dur),
            Self::Tcp(stream) => stream.set_write_timeout(dur),
        }
    }

    fn shutdown_both(&self) {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Tcp(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Read for TransportStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
            Self::Tcp(stream) => stream.read(buf),
        }
    }
}

impl Write for TransportStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
            Self::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
    }
}

struct OutgoingFrame {
    frame_type: u8,
    payload: Vec<u8>,
    socket_ack: Option<mpsc::Sender<std::io::Result<()>>>,
}

enum PendingResult {
    Message(ServerMessage),
    Disconnected(String),
}

struct PendingRequest {
    inner: Arc<ClientInner>,
    req_id: u64,
    rx: mpsc::Receiver<PendingResult>,
}

impl PendingRequest {
    fn wait(self, timeout: Duration) -> anyhow::Result<ServerMessage> {
        match self.rx.recv_timeout(timeout) {
            Ok(PendingResult::Message(response)) => Ok(response),
            Ok(PendingResult::Disconnected(reason)) => {
                anyhow::bail!("等待 PTY Host 响应期间连接断开: {reason}");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                anyhow::bail!("等待 PTY Host 请求 (req_id={}) 响应超时", self.req_id);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("PTY Host 响应通道已关闭");
            }
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.inner
            .pending_requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.req_id);
    }
}

enum PtyWriteAcknowledgements {
    Host(Vec<PendingRequest>),
    Socket(Vec<mpsc::Receiver<std::io::Result<()>>>),
}

pub struct PtyWriteReceipt(PtyWriteAcknowledgements);

impl PtyWriteReceipt {
    pub fn wait(self) -> anyhow::Result<()> {
        let deadline = Instant::now() + DEFAULT_RPC_TIMEOUT;
        match self.0 {
            PtyWriteAcknowledgements::Host(requests) => {
                for pending in requests {
                    match pending.wait(deadline.saturating_duration_since(Instant::now()))? {
                        ServerMessage::PtyWriteAck { .. } => {}
                        ServerMessage::Error { message, .. } => anyhow::bail!("{message}"),
                        other => anyhow::bail!("PTY 写入收到非预期响应: {other:?}"),
                    }
                }
            }
            PtyWriteAcknowledgements::Socket(receipts) => {
                for receipt in receipts {
                    let result = receipt
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .map_err(|error| anyhow::Error::new(error).context("等待旧版 PTY Host 的 Socket 写入结果失败"))?;
                    result.map_err(|error| anyhow::Error::new(error).context("向旧版 PTY Host 的 Socket 写入失败"))?;
                }
            }
        }
        Ok(())
    }
}

struct SubscriberEntry {
    id: u64,
    tx: mpsc::Sender<TerminalStreamEvent>,
}

struct ClientInner {
    host_pid: u32,
    host_version: String,
    pty_write_ack: bool,
    kill_waits_exit: bool,
    connected: AtomicBool,
    closed_by_user: AtomicBool,
    disconnect_notified: AtomicBool,
    next_req_id: AtomicU64,
    next_sub_id: AtomicU64,
    transport: TransportStream,
    write_tx: Mutex<Option<mpsc::Sender<OutgoingFrame>>>,
    pending_requests: Mutex<HashMap<u64, mpsc::Sender<PendingResult>>>,
    subscribers: Mutex<HashMap<Uuid, SubscriberEntry>>,
    disconnect_callback: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl ClientInner {
    fn next_req_id(&self) -> u64 {
        self.next_req_id.fetch_add(1, Ordering::Relaxed)
    }

    fn register_subscriber(
        &self,
        terminal_id: Uuid,
        tx: mpsc::Sender<TerminalStreamEvent>,
    ) -> u64 {
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let mut guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(terminal_id, SubscriberEntry { id, tx });
        id
    }

    fn unregister_subscriber(&self, terminal_id: Uuid) {
        let mut guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.remove(&terminal_id);
    }

    fn unregister_subscriber_if_matches(&self, terminal_id: Uuid, sub_id: u64) {
        let mut guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.get(&terminal_id).is_some_and(|entry| entry.id == sub_id) {
            guard.remove(&terminal_id);
        }
    }

    fn rekey_subscriber(&self, old_id: Uuid, sub_id: u64, new_id: Uuid) {
        let mut guard = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.get(&old_id).is_some_and(|entry| entry.id == sub_id)
            && let Some(entry) = guard.remove(&old_id)
        {
            guard.insert(new_id, entry);
        }
    }

    fn dispatch_event(&self, terminal_id: Uuid, event: TerminalStreamEvent) {
        let entry = {
            let guard = self
                .subscribers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .get(&terminal_id)
                .map(|item| (item.id, item.tx.clone()))
        };
        if let Some((sub_id, tx)) = entry
            && tx.send(event).is_err()
        {
            self.unregister_subscriber_if_matches(terminal_id, sub_id);
        }
    }

    fn complete_pending(&self, req_id: u64, result: PendingResult) {
        let tx = {
            let mut guard = self
                .pending_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(&req_id)
        };
        if let Some(tx) = tx {
            let _ = tx.send(result);
        }
    }

    fn send_frame(&self, frame_type: u8, payload: Vec<u8>) -> anyhow::Result<()> {
        self.enqueue_frame(OutgoingFrame {
            frame_type,
            payload,
            socket_ack: None,
        })
    }

    fn enqueue_frame(&self, frame: OutgoingFrame) -> anyhow::Result<()> {
        if !self.connected.load(Ordering::Acquire) {
            anyhow::bail!("PTY Host 连接已断开");
        }
        if frame.payload.len() > MAX_FRAME_PAYLOAD {
            anyhow::bail!(
                "发送帧载荷长度 {} 超过最大限制 {}",
                frame.payload.len(),
                MAX_FRAME_PAYLOAD
            );
        }
        let tx = {
            let guard = self
                .write_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.clone()
        }
        .ok_or_else(|| anyhow::anyhow!("PTY Host 写通道已关闭"))?;

        tx.send(frame)
            .map_err(|_| anyhow::anyhow!("PTY Host 写线程已退出"))
    }

    fn send_control(&self, msg: &ClientMessage) -> anyhow::Result<()> {
        let payload = serde_json::to_vec(msg)?;
        self.send_frame(FRAME_TYPE_CONTROL, payload)
    }

    fn handle_disconnect(&self, reason: &str, by_user: bool) {
        if by_user {
            self.closed_by_user.store(true, Ordering::SeqCst);
        }
        self.connected.store(false, Ordering::SeqCst);

        {
            let mut tx_guard = self
                .write_tx
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tx_guard.take();
        }
        self.transport.shutdown_both();

        let pending = {
            let mut guard = self
                .pending_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain().map(|(_, tx)| tx).collect::<Vec<_>>()
        };
        for tx in pending {
            let _ = tx.send(PendingResult::Disconnected(reason.to_string()));
        }

        let subs = {
            let mut guard = self
                .subscribers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain().map(|(_, entry)| entry.tx).collect::<Vec<_>>()
        };
        for tx in subs {
            let _ = tx.send(TerminalStreamEvent::Disconnected {
                reason: reason.to_string(),
            });
        }

        if !self.closed_by_user.load(Ordering::SeqCst)
            && !self.disconnect_notified.swap(true, Ordering::SeqCst)
        {
            let cb = {
                let guard = self
                    .disconnect_callback
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.clone()
            };
            if let Some(cb) = cb {
                cb();
            }
        }
    }
}

/// 面向 arbiter-swarm 的 PTY Host 线程安全客户端
pub struct PtyHostClient {
    inner: Arc<ClientInner>,
    reader_thread: Mutex<Option<JoinHandle<()>>>,
    writer_thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for PtyHostClient {
    fn drop(&mut self) {
        self.inner.handle_disconnect("客户端实例已释放", true);
    }
}

impl PtyHostClient {
    /// 仅尝试连接已存活的同协议 Host，若不存在或握手失败则返回 Ok(None)
    pub fn connect_existing(arbiter_home: &Path) -> anyhow::Result<Option<Arc<Self>>> {
        let record_path = endpoint_record_path(arbiter_home, PTY_HOST_PROTOCOL_VERSION);
        let Ok(raw) = fs::read_to_string(&record_path) else {
            return Ok(None);
        };
        let Ok(record) = serde_json::from_str::<HostEndpointRecord>(&raw) else {
            return Ok(None);
        };
        if record.protocol_version != PTY_HOST_PROTOCOL_VERSION {
            return Ok(None);
        }

        let mut stream = match record.transport.as_str() {
            #[cfg(unix)]
            "unix" => match UnixStream::connect(&record.endpoint) {
                Ok(stream) => TransportStream::Unix(stream),
                Err(_) => return Ok(None),
            },
            "tcp" => {
                let connected = if let Ok(addr) = record.endpoint.parse::<SocketAddr>() {
                    TcpStream::connect_timeout(&addr, HANDSHAKE_TIMEOUT)
                } else {
                    TcpStream::connect(&record.endpoint)
                };
                match connected {
                    Ok(stream) => {
                        let _ = stream.set_nodelay(true);
                        TransportStream::Tcp(stream)
                    }
                    Err(_) => return Ok(None),
                }
            }
            _ => return Ok(None),
        };

        if stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).is_err()
        {
            return Ok(None);
        }

        let hello = ClientMessage::Hello {
            protocol_version: PTY_HOST_PROTOCOL_VERSION,
            client_version: arbiter_workspace::CURRENT_VERSION.to_string(),
            auth_token: record.auth_token,
        };
        let Ok(hello_payload) = serde_json::to_vec(&hello) else {
            return Ok(None);
        };
        if write_frame(&mut stream, FRAME_TYPE_CONTROL, &hello_payload).is_err() {
            return Ok(None);
        }

        let Ok(ack_frame) = read_frame(&mut stream) else {
            return Ok(None);
        };
        if ack_frame.frame_type != FRAME_TYPE_CONTROL {
            return Ok(None);
        }
        let Ok(ack_msg) = serde_json::from_slice::<ServerMessage>(&ack_frame.payload) else {
            return Ok(None);
        };
        let ServerMessage::HelloAck {
            protocol_version,
            host_version,
            host_pid,
            pty_write_ack,
            kill_waits_exit,
        } = ack_msg
        else {
            return Ok(None);
        };
        if protocol_version != PTY_HOST_PROTOCOL_VERSION {
            return Ok(None);
        }

        stream.set_read_timeout(None)?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

        let mut reader_stream = stream.try_clone()?;
        let mut writer_stream = stream.try_clone()?;
        let (write_tx, write_rx) = mpsc::channel::<OutgoingFrame>();

        let inner = Arc::new(ClientInner {
            host_pid,
            host_version,
            pty_write_ack,
            kill_waits_exit,
            connected: AtomicBool::new(true),
            closed_by_user: AtomicBool::new(false),
            disconnect_notified: AtomicBool::new(false),
            next_req_id: AtomicU64::new(1),
            next_sub_id: AtomicU64::new(1),
            transport: stream,
            write_tx: Mutex::new(Some(write_tx)),
            pending_requests: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(HashMap::new()),
            disconnect_callback: Mutex::new(None),
        });

        let writer_inner = Arc::clone(&inner);
        let writer_handle = thread::Builder::new()
            .name("pty-host-client-writer".to_string())
            .spawn(move || {
                while let Ok(frame) = write_rx.recv() {
                    let written = write_frame(&mut writer_stream, frame.frame_type, &frame.payload);
                    let failed = written.is_err();
                    if let Some(ack) = frame.socket_ack {
                        let _ = ack.send(written);
                    }
                    if failed {
                        writer_inner.transport.shutdown_both();
                        break;
                    }
                }
            })?;

        let reader_inner = Arc::clone(&inner);
        let reader_handle = thread::Builder::new()
            .name("pty-host-client-reader".to_string())
            .spawn(move || {
                let disconnect_reason = loop {
                    let frame = match read_frame(&mut reader_stream) {
                        Ok(frame) => frame,
                        Err(err) => {
                            if err.kind() == ErrorKind::UnexpectedEof {
                                break "PTY Host 连接已关闭 (EOF)".to_string();
                            }
                            break format!("读取 PTY Host 帧失败: {err}");
                        }
                    };

                    match frame.frame_type {
                        FRAME_TYPE_CONTROL => {
                            let msg = match serde_json::from_slice::<ServerMessage>(&frame.payload)
                            {
                                Ok(msg) => msg,
                                Err(err) => {
                                    break format!("解析 PTY Host 控制消息失败: {err}");
                                }
                            };
                            match msg {
                                ServerMessage::HelloAck { .. } => {}
                                ServerMessage::Pong { req_id }
                                | ServerMessage::PtyWriteAck { req_id }
                                | ServerMessage::TerminalList { req_id, .. }
                                | ServerMessage::CreateTerminalAck { req_id, .. }
                                | ServerMessage::DetachAllAck { req_id }
                                | ServerMessage::KillAck { req_id }
                                | ServerMessage::Error {
                                    req_id: Some(req_id),
                                    ..
                                } => {
                                    reader_inner
                                        .complete_pending(req_id, PendingResult::Message(msg));
                                }
                                ServerMessage::AttachBegin {
                                    req_id,
                                    terminal_id,
                                    cols,
                                    rows,
                                } => {
                                    let (cols, rows) = clamp_pty_size(cols, rows);
                                    reader_inner.dispatch_event(
                                        terminal_id,
                                        TerminalStreamEvent::AttachBegin { cols, rows },
                                    );
                                    reader_inner
                                        .complete_pending(req_id, PendingResult::Message(msg));
                                }
                                ServerMessage::AttachReady {
                                    req_id: _,
                                    terminal_id,
                                    child_pid,
                                    alive,
                                    exit_code,
                                    last_output_age_ms,
                                    replay_bytes,
                                    truncated,
                                } => {
                                    reader_inner.dispatch_event(
                                        terminal_id,
                                        TerminalStreamEvent::AttachReady {
                                            child_pid,
                                            alive,
                                            exit_code,
                                            last_output_age_ms,
                                            replay_bytes,
                                            truncated,
                                        },
                                    );
                                }
                                ServerMessage::TerminalExited {
                                    terminal_id,
                                    exit_code,
                                } => {
                                    reader_inner.dispatch_event(
                                        terminal_id,
                                        TerminalStreamEvent::Exited { exit_code },
                                    );
                                }
                                ServerMessage::Error {
                                    req_id: None,
                                    message,
                                } => {
                                    eprintln!(
                                        "[arbiter-pty-host-client] 服务端通知错误: {message}"
                                    );
                                }
                            }
                        }
                        FRAME_TYPE_PTY_DATA => {
                            let (terminal_id, bytes) =
                                match decode_pty_data_payload(&frame.payload) {
                                    Ok(decoded) => decoded,
                                    Err(err) => {
                                        break format!("解码 PTY 实时数据帧失败: {err}");
                                    }
                                };
                            reader_inner.dispatch_event(
                                terminal_id,
                                TerminalStreamEvent::LiveData(bytes.to_vec()),
                            );
                        }
                        FRAME_TYPE_REPLAY_DATA => {
                            let (terminal_id, seq_end, bytes) =
                                match decode_replay_data_payload(&frame.payload) {
                                    Ok(decoded) => decoded,
                                    Err(err) => {
                                        break format!("解码 PTY 历史回放帧失败: {err}");
                                    }
                                };
                            reader_inner.dispatch_event(
                                terminal_id,
                                TerminalStreamEvent::ReplayData {
                                    seq_end,
                                    data: bytes.to_vec(),
                                },
                            );
                        }
                        other => {
                            break format!("收到未知 PTY Host 帧类型: 0x{other:02x}");
                        }
                    }
                };

                reader_inner.handle_disconnect(&disconnect_reason, false);
            })?;

        Ok(Some(Arc::new(Self {
            inner,
            reader_thread: Mutex::new(Some(reader_handle)),
            writer_thread: Mutex::new(Some(writer_handle)),
        })))
    }

    /// 连接已存活的同协议 Host，若不可用则拉起指定 Host 二进制并完成握手
    pub fn connect_or_start(arbiter_home: &Path, host_binary: &Path) -> anyhow::Result<Arc<Self>> {
        if let Some(client) = Self::connect_existing(arbiter_home)? {
            return Ok(client);
        }

        static START_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = START_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(client) = Self::connect_existing(arbiter_home)? {
            return Ok(client);
        }

        let mut cmd = Command::new(host_binary);
        cmd.arg("--home")
            .arg(arbiter_home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        }

        let mut child = cmd.spawn().map_err(|err| {
            anyhow::anyhow!("拉起 PTY Host 进程 {} 失败: {err}", host_binary.display())
        })?;

        let deadline = Instant::now() + START_WAIT_TIMEOUT;
        loop {
            if let Some(client) = Self::connect_existing(arbiter_home)? {
                return Ok(client);
            }

            if let Some(status) = child.try_wait()? {
                if let Some(client) = Self::connect_existing(arbiter_home)? {
                    return Ok(client);
                }
                anyhow::bail!(
                    "PTY Host 进程 ({}) 在握手完成前提前退出，退出状态: {status}",
                    host_binary.display()
                );
            }

            let now = Instant::now();
            if now >= deadline {
                anyhow::bail!(
                    "等待 PTY Host ({}) 启动并完成握手超时（{}ms）",
                    host_binary.display(),
                    START_WAIT_TIMEOUT.as_millis()
                );
            }

            let sleep_dur = (deadline - now).min(START_POLL_INTERVAL);
            thread::sleep(sleep_dur);
        }
    }

    fn send_rpc(
        &self,
        req_id: u64,
        msg: &ClientMessage,
        timeout: Duration,
    ) -> anyhow::Result<ServerMessage> {
        let pending = self.start_rpc(req_id, msg)?;
        pending.wait(timeout)
    }

    fn start_rpc(&self, req_id: u64, msg: &ClientMessage) -> anyhow::Result<PendingRequest> {
        let (tx, rx) = mpsc::channel();
        {
            let mut guard = self
                .inner
                .pending_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.insert(req_id, tx);
        }

        let pending = PendingRequest { inner: self.inner.clone(), req_id, rx };
        self.inner.send_control(msg)?;
        Ok(pending)
    }

    /// 返回当前客户端连接是否仍然存活
    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::Acquire)
    }

    /// 返回对端 Host 进程 PID
    pub fn host_pid(&self) -> u32 {
        self.inner.host_pid
    }

    /// 返回对端 Host 版本号
    pub fn host_version(&self) -> &str {
        &self.inner.host_version
    }

    /// 注册连接意外断开回调
    pub fn set_disconnect_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        let mut guard = self
            .inner
            .disconnect_callback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(cb);
    }

    /// 发送心跳请求并等待 Pong
    pub fn ping(&self, timeout: Duration) -> anyhow::Result<()> {
        let req_id = self.inner.next_req_id();
        match self.send_rpc(req_id, &ClientMessage::Ping { req_id }, timeout)? {
            ServerMessage::Pong { .. } => Ok(()),
            ServerMessage::Error { message, .. } => anyhow::bail!("PTY Host 心跳失败: {message}"),
            other => anyhow::bail!("PTY Host 心跳收到非预期响应: {other:?}"),
        }
    }

    /// 枚举 Host 当前全部存活与保留期终端
    pub fn list_terminals(&self) -> anyhow::Result<Vec<HostTerminalInfo>> {
        let req_id = self.inner.next_req_id();
        match self.send_rpc(
            req_id,
            &ClientMessage::ListTerminals { req_id },
            DEFAULT_RPC_TIMEOUT,
        )? {
            ServerMessage::TerminalList { terminals, .. } => Ok(terminals),
            ServerMessage::Error { message, .. } => {
                anyhow::bail!("枚举 PTY Host 终端失败: {message}");
            }
            other => anyhow::bail!("枚举 PTY Host 终端收到非预期响应: {other:?}"),
        }
    }

    /// 在 Host 中创建并托管新终端（像素尺寸默认 0）
    pub fn create_terminal(
        &self,
        req: CreateTerminalRequest,
    ) -> anyhow::Result<CreatedTerminalHandle> {
        self.create_terminal_with_pixels(req, 0, 0)
    }

    /// 在 Host 中创建并托管新终端，并携带像素尺寸透传至 `portable_pty::PtySize`
    pub fn create_terminal_with_pixels(
        &self,
        mut req: CreateTerminalRequest,
        pixel_width: u16,
        pixel_height: u16,
    ) -> anyhow::Result<CreatedTerminalHandle> {
        let terminal_id = if req.meta.terminal_id.is_nil() {
            let id = Uuid::new_v4();
            req.meta.terminal_id = id;
            id
        } else {
            req.meta.terminal_id
        };
        let (cols, rows) = clamp_pty_size(req.cols, req.rows);

        let (event_tx, event_rx) = mpsc::channel();
        let sub_id = self.inner.register_subscriber(terminal_id, event_tx);
        let req_id = self.inner.next_req_id();
        let msg = ClientMessage::CreateTerminal {
            req_id,
            meta: req.meta,
            bin: req.bin,
            args: req.args,
            cwd: req.cwd,
            env: req.env,
            cols,
            rows,
            pixel_width,
            pixel_height,
        };

        let resp = match self.send_rpc(req_id, &msg, DEFAULT_RPC_TIMEOUT) {
            Ok(resp) => resp,
            Err(err) => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                return Err(err);
            }
        };

        match resp {
            ServerMessage::CreateTerminalAck {
                terminal_id: ack_tid,
                child_pid,
                spawned_unix,
                ..
            } => {
                if ack_tid != terminal_id {
                    self.inner.rekey_subscriber(terminal_id, sub_id, ack_tid);
                }
                Ok(CreatedTerminalHandle {
                    terminal_id: ack_tid,
                    child_pid,
                    spawned_unix,
                    events: event_rx,
                })
            }
            ServerMessage::Error { message, .. } => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                anyhow::bail!("创建托管终端失败: {message}");
            }
            other => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                anyhow::bail!("创建托管终端收到非预期响应: {other:?}");
            }
        }
    }

    /// 附着到指定托管终端并接收回放与实时输出流
    pub fn attach(&self, terminal_id: Uuid) -> anyhow::Result<AttachedTerminalHandle> {
        let (event_tx, event_rx) = mpsc::channel();
        let sub_id = self.inner.register_subscriber(terminal_id, event_tx);
        let req_id = self.inner.next_req_id();
        let msg = ClientMessage::Attach {
            req_id,
            terminal_id,
        };

        let resp = match self.send_rpc(req_id, &msg, DEFAULT_RPC_TIMEOUT) {
            Ok(resp) => resp,
            Err(err) => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                return Err(err);
            }
        };

        match resp {
            ServerMessage::AttachBegin { .. } => Ok(AttachedTerminalHandle {
                terminal_id,
                events: event_rx,
            }),
            ServerMessage::Error { message, .. } => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                anyhow::bail!("附着托管终端 {terminal_id} 失败: {message}");
            }
            other => {
                self.inner
                    .unregister_subscriber_if_matches(terminal_id, sub_id);
                anyhow::bail!("附着托管终端 {terminal_id} 收到非预期响应: {other:?}");
            }
        }
    }

    /// 向指定托管终端写入输入字节（内部按 PTY_DATA_CHUNK_MAX 自动分片）
    pub fn write_pty_data(&self, terminal_id: Uuid, data: &[u8]) -> anyhow::Result<()> {
        if !self.is_connected() {
            anyhow::bail!("PTY Host 连接已断开");
        }
        if data.is_empty() {
            return Ok(());
        }
        for chunk in data.chunks(PTY_DATA_CHUNK_MAX) {
            let payload = encode_pty_data_payload(terminal_id, chunk);
            self.inner.send_frame(FRAME_TYPE_PTY_DATA, payload)?;
        }
        Ok(())
    }

    /// 排入 PTY 写入，持锁调用者可在放锁后等待新版 Host 回执或旧版 Socket 写入结果。
    pub fn begin_pty_write(&self, terminal_id: Uuid, data: &[u8]) -> anyhow::Result<PtyWriteReceipt> {
        if !self.supports_acknowledged_pty_writes() {
            let mut receipts = Vec::new();
            for chunk in data.chunks(PTY_DATA_CHUNK_MAX) {
                let (tx, rx) = mpsc::channel();
                self.inner.enqueue_frame(OutgoingFrame {
                    frame_type: FRAME_TYPE_PTY_DATA,
                    payload: encode_pty_data_payload(terminal_id, chunk),
                    socket_ack: Some(tx),
                })?;
                receipts.push(rx);
            }
            return Ok(PtyWriteReceipt(PtyWriteAcknowledgements::Socket(receipts)));
        }
        let mut pending = Vec::new();
        for chunk in data.chunks(PTY_DATA_CHUNK_MAX) {
            let req_id = self.inner.next_req_id();
            pending.push(self.start_rpc(req_id, &ClientMessage::WritePty {
                req_id,
                terminal_id,
                data: chunk.to_vec(),
            })?);
        }
        Ok(PtyWriteReceipt(PtyWriteAcknowledgements::Host(pending)))
    }

    pub fn supports_acknowledged_pty_writes(&self) -> bool {
        self.inner.pty_write_ack
    }

    /// 返回对端 Host 是否支持在 KillTerminal 回执前阻塞确认子进程真实退出
    pub fn supports_kill_waits_exit(&self) -> bool {
        self.inner.kill_waits_exit
    }

    /// 通知 Host 调整指定托管终端尺寸（像素尺寸默认 0）
    pub fn resize(&self, terminal_id: Uuid, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.resize_with_pixels(terminal_id, cols, rows, 0, 0)
    }

    /// 通知 Host 调整指定托管终端尺寸，并携带像素尺寸透传至 `portable_pty::PtySize`
    pub fn resize_with_pixels(
        &self,
        terminal_id: Uuid,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> anyhow::Result<()> {
        let (cols, rows) = clamp_pty_size(cols, rows);
        self.inner.send_control(&ClientMessage::Resize {
            terminal_id,
            cols,
            rows,
            pixel_width,
            pixel_height,
        })
    }

    /// 同步最新终端元数据到 Host
    pub fn update_meta(&self, terminal_id: Uuid, meta: HostTerminalMeta) -> anyhow::Result<()> {
        self.inner
            .send_control(&ClientMessage::UpdateMeta { terminal_id, meta })
    }

    /// 解除单个终端订阅，保持远端 PTY 存活
    pub fn detach(&self, terminal_id: Uuid) -> anyhow::Result<()> {
        self.inner.unregister_subscriber(terminal_id);
        self.inner
            .send_control(&ClientMessage::Detach { terminal_id })
    }

    /// 解除本连接全部终端订阅并等待 Host 确认
    pub fn detach_all(&self, timeout: Duration) -> anyhow::Result<()> {
        let req_id = self.inner.next_req_id();
        match self.send_rpc(req_id, &ClientMessage::DetachAll { req_id }, timeout)? {
            ServerMessage::DetachAllAck { .. } => {
                let mut guard = self
                    .inner
                    .subscribers
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.clear();
                Ok(())
            }
            ServerMessage::Error { message, .. } => {
                anyhow::bail!("解除全部终端订阅失败: {message}");
            }
            other => anyhow::bail!("解除全部终端订阅收到非预期响应: {other:?}"),
        }
    }

    /// 强制终止指定终端并销毁保留槽位与回放缓冲
    pub fn kill_terminal(&self, terminal_id: Uuid, timeout: Duration) -> anyhow::Result<()> {
        let req_id = self.inner.next_req_id();
        match self.send_rpc(
            req_id,
            &ClientMessage::KillTerminal {
                req_id,
                terminal_id,
            },
            timeout,
        )? {
            ServerMessage::KillAck { .. } => {
                self.inner.unregister_subscriber(terminal_id);
                Ok(())
            }
            ServerMessage::Error { message, .. } => {
                anyhow::bail!("终止托管终端 {terminal_id} 失败: {message}");
            }
            other => anyhow::bail!("终止托管终端 {terminal_id} 收到非预期响应: {other:?}"),
        }
    }

    /// 强制终止 Host 全部托管终端并等待确认
    pub fn kill_all(&self, timeout: Duration) -> anyhow::Result<()> {
        let req_id = self.inner.next_req_id();
        match self.send_rpc(req_id, &ClientMessage::KillAll { req_id }, timeout)? {
            ServerMessage::KillAck { .. } => {
                let mut guard = self
                    .inner
                    .subscribers
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.clear();
                Ok(())
            }
            ServerMessage::Error { message, .. } => {
                anyhow::bail!("终止全部托管终端失败: {message}");
            }
            other => anyhow::bail!("终止全部托管终端收到非预期响应: {other:?}"),
        }
    }

    /// 若 Host 当前无存活终端则请求立即退出
    pub fn shutdown_if_empty(&self) -> anyhow::Result<()> {
        if !self.is_connected() {
            anyhow::bail!("PTY Host 连接已断开");
        }
        let req_id = self.inner.next_req_id();
        let (tx, rx) = mpsc::channel();
        {
            let mut guard = self
                .inner
                .pending_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.insert(req_id, tx);
        }

        if let Err(err) = self
            .inner
            .send_control(&ClientMessage::ShutdownIfEmpty { req_id })
        {
            let mut guard = self
                .inner
                .pending_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(&req_id);
            return Err(err);
        }

        match rx.recv_timeout(DEFAULT_RPC_TIMEOUT) {
            Ok(PendingResult::Message(
                ServerMessage::KillAck { .. } | ServerMessage::Pong { .. },
            )) => Ok(()),
            Ok(PendingResult::Disconnected(_)) => Ok(()),
            Ok(PendingResult::Message(ServerMessage::Error { message, .. })) => {
                anyhow::bail!("请求 PTY Host 空闲退出失败: {message}");
            }
            Ok(PendingResult::Message(other)) => {
                anyhow::bail!("请求 PTY Host 空闲退出收到非预期响应: {other:?}");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut guard = self
                    .inner
                    .pending_requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.remove(&req_id);
                anyhow::bail!("等待 PTY Host 空闲退出响应超时");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
        }
    }

    /// 关闭本地客户端连接并释放后台读写线程
    pub fn close(&self) {
        self.inner.handle_disconnect("客户端主动关闭连接", true);

        let cur_id = thread::current().id();
        let writer = {
            let mut guard = self
                .writer_thread
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        if let Some(handle) = writer
            && handle.thread().id() != cur_id
        {
            let _ = handle.join();
        }

        let reader = {
            let mut guard = self
                .reader_thread
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        if let Some(handle) = reader
            && handle.thread().id() != cur_id
        {
            let _ = handle.join();
        }
    }
}
