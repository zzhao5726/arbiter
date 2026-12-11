//! 写前快照备份 `~/.arbiter/library/backups/<YYYYMMDD-HHMMSS>/`（design.md §4.4.1）。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 一次同步写盘前的完整快照
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// 快照目录 `backups/<YYYYMMDD-HHMMSS>/`
    pub dir: PathBuf,
    /// 原文件 -> 备份文件
    pub files: BTreeMap<PathBuf, PathBuf>,
}

/// UTC `YYYYMMDD-HHMMSS` 目录名
pub fn timestamp_dir_name(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        y,
        m,
        d,
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Howard Hinnant `civil_from_days`：Unix 纪元天数 -> (年, 月, 日)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 备份每个既有物理目标；不存在的路径跳过，其他错误阻止写盘。
/// 同秒多次快照使用序号后缀，绝不重用旧目录。编号到原路径的映射一并保存在快照内。
pub fn snapshot_files(backups_root: &Path, files: &[PathBuf]) -> io::Result<Option<Snapshot>> {
    let mut existing = BTreeSet::new();
    for path in files {
        // 解析父目录，原样备份符号链接本身，包括悬空链接。
        let path = match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => crate::layout::physical_path(parent)?.join(name),
            _ => crate::layout::physical_path(path)?,
        };
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                existing.insert(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if existing.is_empty() {
        return Ok(None);
    }
    ensure_backup_root(backups_root)?;
    let root = crate::layout::physical_path(backups_root)?;
    // 避免递归快照把刚创建的快照本身再次当成源目录。
    if existing.iter().any(|source| root.starts_with(source)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "snapshot source contains backup storage",
        ));
    }
    let stamp = timestamp_dir_name(SystemTime::now());
    let dir = (0..)
        .find_map(|i| {
            let dir = backups_root.join(if i == 0 {
                stamp.clone()
            } else {
                format!("{stamp}-{i}")
            });
            match private_dir(&dir) {
                Ok(()) => Some(Ok(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .expect("unbounded snapshot suffixes")?;
    let result = (|| {
        let mut map = BTreeMap::new();
        let mut index = BTreeMap::new();
        for (i, src) in existing.into_iter().enumerate() {
            let name = format!("target-{i}");
            let dst = dir.join(&name);
            copy_private(&src, &dst)?;
            index.insert(name, src.clone());
            map.insert(src, dst);
        }
        let json = serde_json::to_vec_pretty(&index).map_err(io::Error::other)?;
        arbiter_workspace::atomic_write_bytes(&dir.join("index.json"), &json, true)
            .map_err(io::Error::other)?;
        Ok(Some(Snapshot {
            dir: dir.clone(),
            files: map,
        }))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

pub(crate) fn ensure_backup_root(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match private_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let md = fs::symlink_metadata(path)?;
        if !md.is_dir() || md.permissions().mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "backup root must be a directory without group/other write access",
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    fs::create_dir_all(path)
}

#[cfg(unix)]
fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn private_dir(_: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private snapshot directory requires a platform implementation",
    ))
}

fn copy_private(src: &Path, dst: &Path) -> io::Result<()> {
    let ty = fs::symlink_metadata(src)?.file_type();
    if ty.is_dir() {
        private_dir(dst)?;
        for child in fs::read_dir(src)? {
            let child = child?;
            copy_private(&child.path(), &dst.join(child.file_name()))?;
        }
    } else if ty.is_file() {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        io::copy(&mut fs::File::open(src)?, &mut options.open(dst)?)?;
    } else if ty.is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(fs::read_link(src)?, dst)?;
        #[cfg(not(unix))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "snapshot of symlink",
        ));
    } else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "snapshot of special file",
        ));
    }
    Ok(())
}
