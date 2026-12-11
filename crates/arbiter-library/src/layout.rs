//! 资源库目录基座 `~/.arbiter/library/` 布局与路径规范化（design.md §4.4.1）。

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// 资源库根目录布局：`~/.arbiter/library/`
#[derive(Clone, Debug)]
pub struct LibraryLayout {
    root: PathBuf,
}

impl LibraryLayout {
    /// 按 `arbiter_home()`（`ARBITER_HOME` 可覆盖）推导默认资源库根目录
    pub fn discover() -> Self {
        Self {
            root: arbiter_workspace::arbiter_home().join("library"),
        }
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 受管追踪清单 `library_applied.json`
    pub fn applied_file(&self) -> PathBuf {
        self.root.join("library_applied.json")
    }

    /// 写前快照备份目录 `backups/<YYYYMMDD-HHMMSS>/`
    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    /// 统一技能仓 `skills/`
    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    /// 纯文件记忆根 `memories/<scope>/`
    pub fn memories_dir(&self) -> PathBuf {
        self.root.join("memories")
    }

    /// 创建目录基座（幂等）
    pub fn ensure(&self) -> io::Result<()> {
        for dir in [self.root(), &self.skills_dir(), &self.memories_dir()] {
            std::fs::create_dir_all(dir)?;
        }
        crate::backup::ensure_backup_root(&self.backups_dir())
    }
}

/// 用户主目录（`HOME` / `USERPROFILE`，回退 `arbiter_home()` 父目录）
pub fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .or_else(|| {
            arbiter_workspace::arbiter_home()
                .parent()
                .map(PathBuf::from)
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// 词法规范化：相对路径先绝对化，再消解 `.` / `..`（不触碰文件系统，保证对未创建路径稳定）
pub fn normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            // 根分隔符不能直接 push（绝对路径会整体替换缓冲），空缓冲时落根、带盘符前缀时补根
            Component::RootDir if out.as_os_str().is_empty() => out.push(component.as_os_str()),
            Component::RootDir => {
                let mut joined = out.as_os_str().to_os_string();
                joined.push(component.as_os_str());
                out = PathBuf::from(joined);
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 解析物理路径，包括尚未创建的目标；不能把 symlink 之后的 `..` 提前词法消解。
/// 悬空 symlink 归一到它指向的未创建目标；权限等错误仍向上报告。
pub fn physical_path(path: &Path) -> io::Result<PathBuf> {
    fn resolve(absolute: &Path, depth: usize) -> io::Result<PathBuf> {
        let mut prefix = absolute;
        let mut tail = Vec::new();
        loop {
            match fs::canonicalize(prefix) {
                Ok(mut resolved) => {
                    resolved.extend(tail.into_iter().rev());
                    return Ok(normalize_path(&resolved));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let Some(parent) = prefix.parent() else {
                        return Err(e);
                    };
                    if fs::symlink_metadata(prefix).is_ok_and(|md| md.is_symlink()) {
                        if depth >= 40 {
                            return Err(io::Error::other("too many symlinks in target path"));
                        }
                        let mut resolved =
                            resolve(&parent.join(fs::read_link(prefix)?), depth + 1)?;
                        resolved.extend(tail.into_iter().rev());
                        return Ok(normalize_path(&resolved));
                    }
                    tail.push(prefix.components().next_back().unwrap().as_os_str());
                    prefix = parent;
                }
                Err(e) => return Err(e),
            }
        }
    }
    resolve(&std::path::absolute(path)?, 0)
}
