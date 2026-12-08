//! Arbiter 极简本地 PTY 托管进程与跨进程通信协议

pub mod client;
pub mod protocol;
pub mod replay;

pub use client::{
    AttachedTerminalHandle, CreateTerminalRequest, CreatedTerminalHandle, PtyHostClient,
    TerminalStreamEvent,
};
pub use protocol::{
    ATTACH_STAGE_MAX_BYTES, ClientMessage, FRAME_TYPE_CONTROL, FRAME_TYPE_PTY_DATA,
    FRAME_TYPE_REPLAY_DATA, Frame, HostEndpointRecord, HostTerminalInfo, HostTerminalMeta,
    MAX_FRAME_PAYLOAD, PTY_DATA_CHUNK_MAX, PTY_HOST_PROTOCOL_VERSION, ServerMessage,
    UDS_MAX_PATH_BYTES, clamp_pty_size, decode_pty_data_payload, decode_replay_data_payload,
    encode_pty_data_payload, encode_replay_data_payload, endpoint_record_path, fnv1a_64_hex,
    read_frame, resolve_pty_host_socket_path, write_frame,
};
pub use replay::{DISK_SEGMENT_MAX, HOT_RING_CAP, ReplayRingBuffer, ReplaySnapshot};
