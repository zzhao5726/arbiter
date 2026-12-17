//! PTY Host 跨进程二进制帧传输协议与控制消息定义

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// PTY Host 通信协议主版本号
pub const PTY_HOST_PROTOCOL_VERSION: u32 = 1;

/// 控制帧类型（UTF-8 JSON 载荷）
pub const FRAME_TYPE_CONTROL: u8 = 0x01;
/// 实时 PTY 数据帧类型（[16B terminal_id][raw bytes]）
pub const FRAME_TYPE_PTY_DATA: u8 = 0x02;
/// 历史回放数据帧类型（[16B terminal_id][8B seq_end u64 BE][raw bytes]）
pub const FRAME_TYPE_REPLAY_DATA: u8 = 0x03;

/// 单帧最大载荷长度（4 MiB）
pub const MAX_FRAME_PAYLOAD: usize = 4 * 1024 * 1024;
/// 实时 PTY 数据分片最大长度（64 KiB）
pub const PTY_DATA_CHUNK_MAX: usize = 64 * 1024;
/// Attach 并发暂存队列上限（4 MiB），防止慢客户端引发 OOM
pub const ATTACH_STAGE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Unix Domain Socket 路径字节长度上限（规避 macOS 104B SUN_LEN 限制）
pub const UDS_MAX_PATH_BYTES: usize = 96;

/// 二进制传输帧
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: u8,
    pub payload: Vec<u8>,
}

/// 写出单帧二进制数据（4B 大端载荷长度 + 1B 帧类型 + 载荷）
pub fn write_frame<W: Write>(w: &mut W, frame_type: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "帧载荷长度 {} 超过最大限制 {}",
                payload.len(),
                MAX_FRAME_PAYLOAD
            ),
        ));
    }
    let len_bytes = (payload.len() as u32).to_be_bytes();
    let header = [
        len_bytes[0],
        len_bytes[1],
        len_bytes[2],
        len_bytes[3],
        frame_type,
    ];
    w.write_all(&header)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()?;
    Ok(())
}

/// 读取单帧二进制数据，校验载荷长度不超过 MAX_FRAME_PAYLOAD
pub fn read_frame<R: Read>(r: &mut R) -> io::Result<Frame> {
    let mut header = [0u8; 5];
    r.read_exact(&mut header)?;
    let payload_len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let frame_type = header[4];
    if payload_len > MAX_FRAME_PAYLOAD {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "帧载荷长度 {} 超过最大限制 {}",
                payload_len, MAX_FRAME_PAYLOAD
            ),
        ));
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok(Frame {
        frame_type,
        payload,
    })
}

/// 编码 0x02 实时 PTY 数据载荷
pub fn encode_pty_data_payload(terminal_id: Uuid, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + data.len());
    buf.extend_from_slice(terminal_id.as_bytes());
    buf.extend_from_slice(data);
    buf
}

/// 解码 0x02 实时 PTY 数据载荷
pub fn decode_pty_data_payload(payload: &[u8]) -> io::Result<(Uuid, &[u8])> {
    if payload.len() < 16 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("实时 PTY 数据载荷长度 {} 不足 16 字节", payload.len()),
        ));
    }
    let terminal_id = Uuid::from_slice(&payload[..16])
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, format!("解析终端 UUID 失败: {err}")))?;
    Ok((terminal_id, &payload[16..]))
}

/// 编码 0x03 历史回放数据载荷
pub fn encode_replay_data_payload(terminal_id: Uuid, seq_end: u64, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(24 + data.len());
    buf.extend_from_slice(terminal_id.as_bytes());
    buf.extend_from_slice(&seq_end.to_be_bytes());
    buf.extend_from_slice(data);
    buf
}

/// 解码 0x03 历史回放数据载荷
pub fn decode_replay_data_payload(payload: &[u8]) -> io::Result<(Uuid, u64, &[u8])> {
    if payload.len() < 24 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("历史回放数据载荷长度 {} 不足 24 字节", payload.len()),
        ));
    }
    let terminal_id = Uuid::from_slice(&payload[..16])
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, format!("解析终端 UUID 失败: {err}")))?;
    let seq_bytes: [u8; 8] = payload[16..24]
        .try_into()
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, format!("解析回放序号失败: {err}")))?;
    let seq_end = u64::from_be_bytes(seq_bytes);
    Ok((terminal_id, seq_end, &payload[24..]))
}

/// 计算字符串的 64 位 FNV-1a 哈希（16 位小写十六进制）
pub fn fnv1a_64_hex(input: &str) -> String {
    const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET_BASIS;
    for &byte in input.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

/// 获取指定协议版本的端点发现文件路径（`<home>/run/pty-host-v{proto}.json`）
pub fn endpoint_record_path(arbiter_home: &Path, protocol_version: u32) -> PathBuf {
    arbiter_home
        .join("run")
        .join(format!("pty-host-v{protocol_version}.json"))
}

/// 解析 Unix Domain Socket 监听路径，超出 96 字节时回退到 `/tmp/arbiter-pty-host-<hash>-v{proto}.sock`
pub fn resolve_pty_host_socket_path(arbiter_home: &Path, protocol_version: u32) -> PathBuf {
    let default_path = arbiter_home
        .join("run")
        .join(format!("pty-host-v{protocol_version}.sock"));
    if default_path.to_string_lossy().len() <= UDS_MAX_PATH_BYTES {
        return default_path;
    }
    let canonical = arbiter_workspace::canonicalize_clean(arbiter_home)
        .unwrap_or_else(|_| arbiter_home.to_path_buf());
    let hash = fnv1a_64_hex(&canonical.to_string_lossy());
    PathBuf::from(format!(
        "/tmp/arbiter-pty-host-{hash}-v{protocol_version}.sock"
    ))
}

/// 钳位 PTY 行列尺寸，防止过小尺寸导致模拟终端或 ConPTY 异常
pub fn clamp_pty_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.max(20), rows.max(6))
}

/// Host 端点发现记录（`<home>/run/pty-host-v{proto}.json`）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostEndpointRecord {
    pub protocol_version: u32,
    pub host_version: String,
    pub pid: u32,
    pub transport: String,
    pub endpoint: String,
    #[serde(default)]
    pub executable_path: String,
    pub auth_token: String,
    pub started_at_unix: u64,
}

/// 托管终端业务与会话元数据
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostTerminalMeta {
    pub terminal_id: Uuid,
    pub workspace_id: Uuid,
    pub agent_name: String,
    pub role: String,
    pub provider_id: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub cli_version_at_spawn: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub phase_tag: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_title: Option<String>,
    #[serde(default)]
    pub custom_title: Option<String>,
    #[serde(default)]
    pub auto_titled: bool,
    #[serde(default)]
    pub use_first_message_hint: bool,
    #[serde(default)]
    pub first_message_hint: String,
    #[serde(default)]
    pub first_message_sent: bool,
    #[serde(default)]
    pub approval_patterns: Vec<String>,
    #[serde(default)]
    pub created_at_unix: u64,
    #[serde(default)]
    pub spawned_unix: u64,
    /// 启动前采集的毫秒级 Unix 时间戳（旧宿主缺省为 0）
    #[serde(default)]
    pub spawned_unix_ms: u64,
    /// 是否显式恢复自既有会话（--resume / --continue，旧宿主缺省为 false）
    #[serde(default)]
    pub resumed_from_existing: bool,
    /// 是否在启动时显式指定有效会话 ID 且 Provider 支持按 ID 恢复（--resume <sid>，旧宿主缺省为 false）
    #[serde(default)]
    pub resumed_by_explicit_id: bool,
    /// 首次就绪三态：`None` 为旧版宿主记录，`Some(false)` 仍在首次启动阶段，`Some(true)` 已完成首次就绪
    #[serde(default)]
    pub initial_ready_confirmed: Option<bool>,
}

/// Host 枚举返回的托管终端状态信息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostTerminalInfo {
    pub meta: HostTerminalMeta,
    pub alive: bool,
    #[serde(default)]
    pub child_pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub last_output_age_ms: u64,
}

/// 客户端发往 Host 的控制消息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        protocol_version: u32,
        client_version: String,
        auth_token: String,
    },
    Ping {
        req_id: u64,
    },
    ListTerminals {
        req_id: u64,
    },
    CreateTerminal {
        req_id: u64,
        meta: HostTerminalMeta,
        bin: String,
        #[serde(default)]
        args: Vec<String>,
        cwd: String,
        #[serde(default)]
        env: HashMap<String, String>,
        cols: u16,
        rows: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    Attach {
        req_id: u64,
        terminal_id: Uuid,
    },
    Detach {
        terminal_id: Uuid,
    },
    DetachAll {
        req_id: u64,
    },
    Resize {
        terminal_id: Uuid,
        cols: u16,
        rows: u16,
        #[serde(default)]
        pixel_width: u16,
        #[serde(default)]
        pixel_height: u16,
    },
    WritePty {
        req_id: u64,
        terminal_id: Uuid,
        data: Vec<u8>,
    },
    KillTerminal {
        req_id: u64,
        terminal_id: Uuid,
    },
    KillAll {
        req_id: u64,
    },
    UpdateMeta {
        terminal_id: Uuid,
        meta: HostTerminalMeta,
    },
    ShutdownIfEmpty {
        req_id: u64,
    },
}

/// Host 发往客户端的控制消息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    HelloAck {
        protocol_version: u32,
        host_version: String,
        host_pid: u32,
        #[serde(default)]
        pty_write_ack: bool,
        #[serde(default)]
        kill_waits_exit: bool,
    },
    Pong {
        req_id: u64,
    },
    PtyWriteAck {
        req_id: u64,
    },
    TerminalList {
        req_id: u64,
        terminals: Vec<HostTerminalInfo>,
    },
    CreateTerminalAck {
        req_id: u64,
        terminal_id: Uuid,
        #[serde(default)]
        child_pid: Option<u32>,
        spawned_unix: u64,
    },
    AttachBegin {
        req_id: u64,
        terminal_id: Uuid,
        cols: u16,
        rows: u16,
    },
    AttachReady {
        req_id: u64,
        terminal_id: Uuid,
        #[serde(default)]
        child_pid: Option<u32>,
        alive: bool,
        #[serde(default)]
        exit_code: Option<i32>,
        last_output_age_ms: u64,
        replay_bytes: u64,
        truncated: bool,
    },
    DetachAllAck {
        req_id: u64,
    },
    KillAck {
        req_id: u64,
    },
    TerminalExited {
        terminal_id: Uuid,
        #[serde(default)]
        exit_code: Option<i32>,
    },
    Error {
        #[serde(default)]
        req_id: Option<u64>,
        message: String,
    },
}
