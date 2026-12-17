//! 两层有界落盘回放缓冲（512 KiB 内存热环 + 2×2 MiB 落盘轮转）

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use uuid::Uuid;

/// 内存热环容量上限（512 KiB）
pub const HOT_RING_CAP: usize = 512 * 1024;
/// 落盘单段文件容量上限（2 MiB）
pub const DISK_SEGMENT_MAX: usize = 2 * 1024 * 1024;
/// 落盘双段总容量上限（4 MiB）
const DISK_TOTAL_MAX: usize = 2 * DISK_SEGMENT_MAX;
/// 截断边界 resync 向前搜索换行符的最大字节窗口（4 KiB）
const RESYNC_NEWLINE_SCAN_MAX: usize = 4096;

/// 历史回放快照
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaySnapshot {
    pub data: Vec<u8>,
    pub seq_end: u64,
    pub truncated: bool,
}

/// 每终端两层有界回放环形缓冲
#[derive(Debug)]
pub struct ReplayRingBuffer {
    terminal_id: Uuid,
    scrollback_dir: PathBuf,
    hot_ring: VecDeque<u8>,
    seq_end: u64,
    active_seg: u8,
    seg_written: [usize; 2],
    active_file: Option<File>,
    disk_degraded: AtomicBool,
    truncated: bool,
}

impl ReplayRingBuffer {
    /// 创建终端对应的两层回放缓冲
    pub fn new(scrollback_dir: &Path, terminal_id: Uuid) -> Self {
        let dir = scrollback_dir.to_path_buf();
        let mut active_file = None;
        let mut degraded = false;

        if fs::create_dir_all(&dir).is_err() {
            degraded = true;
        } else {
            // 清理可能遗留的段 1 文件，避免极低概率 UUID 复用导致读取脏数据
            let _ = fs::remove_file(segment_path(&dir, terminal_id, 1));
            match open_segment_truncated(&segment_path(&dir, terminal_id, 0)) {
                Ok(file) => active_file = Some(file),
                Err(_) => degraded = true,
            }
        }

        Self {
            terminal_id,
            scrollback_dir: dir,
            hot_ring: VecDeque::new(),
            seq_end: 0,
            active_seg: 0,
            seg_written: [0, 0],
            active_file,
            disk_degraded: AtomicBool::new(degraded),
            truncated: false,
        }
    }

    /// 追加 PTY 输出字节到热环与落盘轮转段
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }

        self.push_hot_ring(bytes);
        self.seq_end = self.seq_end.saturating_add(bytes.len() as u64);

        if self.disk_degraded.load(Ordering::Relaxed) {
            if self.seq_end > self.hot_ring.len() as u64 {
                self.truncated = true;
            }
            return;
        }

        // 单次写入达到或超过双段总容量（4 MiB）时，仅保留末尾最多 4 MiB 轮转落盘
        let to_write = if bytes.len() >= DISK_TOTAL_MAX {
            if bytes.len() > DISK_TOTAL_MAX || self.seg_written[0] > 0 || self.seg_written[1] > 0 {
                self.truncated = true;
            }
            if self.seg_written[0] > 0 || self.seg_written[1] > 0 {
                // 关闭当前句柄并从段 0 重新截断写入，完整保留末尾 4 MiB
                self.active_file = None;
                let seg0_path = segment_path(&self.scrollback_dir, self.terminal_id, 0);
                match open_segment_truncated(&seg0_path) {
                    Ok(file) => {
                        self.active_seg = 0;
                        self.seg_written = [0, 0];
                        self.active_file = Some(file);
                    }
                    Err(_) => {
                        self.degrade_disk();
                        return;
                    }
                }
            }
            &bytes[bytes.len() - DISK_TOTAL_MAX..]
        } else {
            bytes
        };

        self.write_disk_rotating(to_write);
    }

    /// 获取当前累计写入序号
    pub fn current_seq(&self) -> u64 {
        self.seq_end
    }

    /// 读取当前可回放快照与截止序号
    pub fn snapshot(&self) -> ReplaySnapshot {
        let (raw, truncated) = if !self.disk_degraded.load(Ordering::Relaxed) {
            match self.read_disk_segments() {
                Ok(buf) => (buf, self.truncated),
                Err(_) => {
                    self.disk_degraded.store(true, Ordering::Relaxed);
                    (
                        self.hot_ring.iter().copied().collect(),
                        self.truncated || self.seq_end > self.hot_ring.len() as u64,
                    )
                }
            }
        } else {
            (
                self.hot_ring.iter().copied().collect(),
                self.truncated || self.seq_end > self.hot_ring.len() as u64,
            )
        };

        let data = if truncated && !raw.is_empty() {
            resync_truncated_bytes(&raw)
        } else {
            raw
        };

        ReplaySnapshot {
            data,
            seq_end: self.seq_end,
            truncated,
        }
    }

    /// 清理该终端关联的落盘回放文件
    pub fn cleanup(&mut self) {
        self.active_file = None;
        for seg in [0u8, 1u8] {
            let path = segment_path(&self.scrollback_dir, self.terminal_id, seg);
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                // 尽力清理，忽略非 NotFound 的文件系统错误
            }
        }
    }

    fn push_hot_ring(&mut self, bytes: &[u8]) {
        if bytes.len() >= HOT_RING_CAP {
            self.hot_ring.clear();
            self.hot_ring
                .extend(&bytes[bytes.len() - HOT_RING_CAP..]);
            return;
        }
        let overflow = (self.hot_ring.len() + bytes.len()).saturating_sub(HOT_RING_CAP);
        if overflow > 0 {
            self.hot_ring.drain(..overflow);
        }
        self.hot_ring.extend(bytes);
    }

    fn write_disk_rotating(&mut self, mut remaining: &[u8]) {
        while !remaining.is_empty() {
            let cur_seg = self.active_seg as usize;
            let space_left = DISK_SEGMENT_MAX.saturating_sub(self.seg_written[cur_seg]);
            if space_left == 0 {
                if !self.rotate_segment() {
                    return;
                }
                continue;
            }

            let chunk_len = remaining.len().min(space_left);
            let write_res = match self.active_file.as_mut() {
                Some(file) => file.write_all(&remaining[..chunk_len]),
                None => {
                    self.degrade_disk();
                    return;
                }
            };
            if write_res.is_err() {
                self.degrade_disk();
                return;
            }
            self.seg_written[cur_seg] += chunk_len;
            remaining = &remaining[chunk_len..];
        }
    }

    fn rotate_segment(&mut self) -> bool {
        // 先关闭当前活跃段句柄，再打开另一段
        self.active_file = None;
        let next_seg = 1 - self.active_seg;
        // 仅当目标段此前已写入数据时，截断清空才意味着历史发生丢失
        if self.seg_written[next_seg as usize] > 0 {
            self.truncated = true;
        }
        let next_path = segment_path(&self.scrollback_dir, self.terminal_id, next_seg);
        match open_segment_truncated(&next_path) {
            Ok(file) => {
                self.active_seg = next_seg;
                self.seg_written[next_seg as usize] = 0;
                self.active_file = Some(file);
                true
            }
            Err(_) => {
                self.degrade_disk();
                false
            }
        }
    }

    fn degrade_disk(&mut self) {
        self.active_file = None;
        self.disk_degraded.store(true, Ordering::Relaxed);
        if self.seq_end > self.hot_ring.len() as u64 {
            self.truncated = true;
        }
    }

    fn read_disk_segments(&self) -> std::io::Result<Vec<u8>> {
        let inactive_seg = 1 - self.active_seg;
        let has_inactive = self.seg_written[inactive_seg as usize] > 0;
        let has_active = self.seg_written[self.active_seg as usize] > 0;

        let mut buf = Vec::new();
        if has_inactive {
            let inactive_bytes = fs::read(segment_path(
                &self.scrollback_dir,
                self.terminal_id,
                inactive_seg,
            ))?;
            buf.extend_from_slice(&inactive_bytes);
        }
        if has_active {
            let active_bytes = fs::read(segment_path(
                &self.scrollback_dir,
                self.terminal_id,
                self.active_seg,
            ))?;
            buf.extend_from_slice(&active_bytes);
        }
        Ok(buf)
    }
}

fn segment_path(scrollback_dir: &Path, terminal_id: Uuid, seg: u8) -> PathBuf {
    scrollback_dir.join(format!("{terminal_id}.{seg}.log"))
}

fn open_segment_truncated(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// 截断边界 resync：优先跳过前 4 KiB 内首个换行符之前的残行，否则跳过前导 UTF-8 续字节，并在非空时前置 SGR 重置序列
fn resync_truncated_bytes(raw: &[u8]) -> Vec<u8> {
    let scan_end = raw.len().min(RESYNC_NEWLINE_SCAN_MAX);
    let skip = if let Some(nl_pos) = raw[..scan_end].iter().position(|&b| b == b'\n') {
        nl_pos + 1
    } else {
        let mut idx = 0;
        while idx < raw.len() && (raw[idx] & 0xC0) == 0x80 {
            idx += 1;
        }
        idx
    };

    if skip >= raw.len() {
        return Vec::new();
    }

    let tail = &raw[skip..];
    let mut out = Vec::with_capacity(4 + tail.len());
    out.extend_from_slice(b"\x1b[0m");
    out.extend_from_slice(tail);
    out
}
