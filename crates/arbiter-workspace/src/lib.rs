//! Arbiter 工作区模型与多子仓 Worktree 管理

pub mod model;
pub mod scanner;
pub mod store;
pub mod worktree_ops;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const CURRENT_VERSION: &str = match option_env!("ARBITER_BUILD_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

const fn parse_const_u64(raw: Option<&str>) -> u64 {
    let Some(s) = raw else {
        return 0;
    };
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let mut i = 0;
    let mut val: u64 = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < b'0' || b > b'9' {
            return 0;
        }
        val = val.saturating_mul(10).saturating_add((b - b'0') as u64);
        i += 1;
    }
    val
}

pub const CURRENT_BUILD_SEQ: u64 = parse_const_u64(option_env!("ARBITER_BUILD_SEQ"));

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastRunRecord {
    pub version: String,
    #[serde(default)]
    pub build_seq: u64,
}

/// 启动级防降级护栏：禁止用低序号构建读写高版本已写入的数据目录
pub fn enforce_startup_version_guard() -> anyhow::Result<()> {
    if CURRENT_BUILD_SEQ == 0 {
        return Ok(());
    }
    let home = arbiter_home();
    let guard_path = home.join("last_run.json");
    if let Ok(raw) = fs::read_to_string(&guard_path)
        && let Ok(stored) = serde_json::from_str::<LastRunRecord>(&raw)
    {
        if CURRENT_BUILD_SEQ < stored.build_seq {
            anyhow::bail!(
                "数据目录已由更高版本 v{} (build #{}) 写入，当前版本 v{} (build #{}) 禁止降级运行，请升级后再启动",
                stored.version,
                stored.build_seq,
                CURRENT_VERSION,
                CURRENT_BUILD_SEQ
            );
        }
        if stored.build_seq == CURRENT_BUILD_SEQ && stored.version == CURRENT_VERSION {
            return Ok(());
        }
    }

    fs::create_dir_all(&home)?;
    let record = LastRunRecord {
        version: CURRENT_VERSION.to_string(),
        build_seq: CURRENT_BUILD_SEQ,
    };
    let json = serde_json::to_string_pretty(&record)?;
    let tmp_path = home.join(format!("last_run.{}.tmp", std::process::id()));
    fs::write(&tmp_path, json)?;
    if let Err(err) = fs::rename(&tmp_path, &guard_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

pub use model::{
    BranchNamingConfig, DEFAULT_WORKSPACE_NAME, MountedSubRepo, ProjectId, RepoMeta, RootProject,
    SpecHubConfig, SpecHubMode, Workspace, WorkspaceId, WorkspaceKind, WorkspaceRegistry,
    WorktreeSpec,
};
pub use scanner::{discover_project, refresh_project};
pub use store::ProjectStore;
pub use worktree_ops::{
    RemoveGuardError, RemoveSubRepoOptions, RepoMountPlan, RepoRemoveReadiness,
    WorktreeCleanupReport, add_sub_repos, add_sub_repos_ex, create_spec_worktree_workspace,
    create_worktree_workspace, delete_worktree_workspace, delete_worktree_workspace_with_report,
    inspect_repo_remove_readiness, remove_sub_repo, remove_sub_repo_with_options,
};

/// 剥离 Windows `std::fs::canonicalize` 返回的 `\\?\` / `\\?\UNC\` verbatim 前缀，防止子进程（如 cmd.exe / Node / git）无法识别工作目录
pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path
}

/// 规范化路径并剥离 Windows `\\?\` verbatim 前缀
pub fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(strip_windows_verbatim_prefix)
}

/// 规范化用户输入路径（去除空白/成对引号，展开 `~` 与 `~/...`）
pub fn normalize_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim();

    if unquoted == "~" {
        if let Some(home) = user_home_dir() {
            return home;
        }
    } else if let Some(rest) = unquoted
        .strip_prefix("~/")
        .or_else(|| unquoted.strip_prefix("~\\"))
        && let Some(home) = user_home_dir()
    {
        return if rest.is_empty() {
            home
        } else {
            home.join(rest)
        };
    }

    PathBuf::from(unquoted)
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// 判断给定路径是否为当前用户主目录（用于保护 `$HOME` 免受全盘子仓与 AST 扫描）
pub fn is_home_root(path: &Path) -> bool {
    let Some(home) = user_home_dir() else {
        return false;
    };
    if path == home {
        return true;
    }
    matches!(
        (std::fs::canonicalize(path), std::fs::canonicalize(&home)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// 获取 Arbiter 本地持久化根目录（支持环境变量 ARBITER_HOME 覆盖）
pub fn arbiter_home() -> PathBuf {
    if let Some(custom) = std::env::var_os("ARBITER_HOME")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("arbiter");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile).join(".arbiter");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".arbiter");
    }
    std::env::temp_dir().join(".arbiter")
}

static ATOMIC_WRITE_NONCE: AtomicU64 = AtomicU64::new(0);

/// 原子写入字节到目标路径：同目录写临时文件（可选设置 Unix 0o600 权限）并 rename，Windows 下对并发读锁执行退避重试
pub fn atomic_write_bytes(path: &Path, data: &[u8], unix_mode_0600: bool) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| std::borrow::Cow::Borrowed("file"));
    let nonce = ATOMIC_WRITE_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{}.{}.{}.tmp", file_name, std::process::id(), nonce);
    let tmp = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(&tmp_name),
        _ => PathBuf::from(&tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.flush()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }

    #[cfg(unix)]
    if unix_mode_0600 {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
    }
    #[cfg(not(unix))]
    let _ = unix_mode_0600;

    let rename_res = rename_with_retry(&tmp, path);
    if let Err(err) = rename_res {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }

    Ok(())
}

fn rename_with_retry(tmp: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        const RETRY_DELAYS_MS: [u64; 8] = [15, 30, 50, 80, 120, 180, 250, 350];
        let mut attempt = 0;
        loop {
            match fs::rename(tmp, path) {
                Ok(()) => return Ok(()),
                Err(err)
                    if attempt < RETRY_DELAYS_MS.len()
                        && (err.kind() == std::io::ErrorKind::PermissionDenied
                            || matches!(err.raw_os_error(), Some(5 | 32))) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(RETRY_DELAYS_MS[attempt]));
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_windows_verbatim_prefix_handles_drive_unc_and_unix() {
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\D:\AA")),
            PathBuf::from(r"D:\AA")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(PathBuf::from("/Users/foo/project")),
            PathBuf::from("/Users/foo/project")
        );
    }
}
