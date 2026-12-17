//! Arbiter 工作区模型与多子仓 Worktree 管理

pub mod env_probe;
pub mod model;
pub mod scanner;
pub mod standard_import;
pub mod store;
pub mod worktree_ops;

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

pub const CURRENT_VERSION: &str = match option_env!("ARBITER_BUILD_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

pub const DATA_SCHEMA_VERSION: u32 = 1;

/// 返回用户主目录（优先 `HOME` / `USERPROFILE`，其次回退到 Arbiter Home 的父目录）。
pub fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .or_else(|| arbiter_home().parent().map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
}

/// 词法规范化路径，不访问文件系统，因而也适用于尚未创建的目标路径。
pub fn normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::RootDir if normalized.as_os_str().is_empty() => {
                normalized.push(component.as_os_str());
            }
            Component::RootDir => {
                let mut joined = normalized.as_os_str().to_os_string();
                joined.push(component.as_os_str());
                normalized = PathBuf::from(joined);
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// 解析物理路径，保留 symlink 与后续 `..` 的真实文件系统语义，并支持未创建的尾部路径。
pub fn physical_path(path: &Path) -> std::io::Result<PathBuf> {
    fn resolve(absolute: &Path, depth: usize) -> std::io::Result<PathBuf> {
        let mut prefix = absolute;
        let mut tail = Vec::new();
        loop {
            match fs::canonicalize(prefix) {
                Ok(mut resolved) => {
                    resolved.extend(tail.into_iter().rev());
                    return Ok(normalize_path(&resolved));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let Some(parent) = prefix.parent() else {
                        return Err(error);
                    };
                    if fs::symlink_metadata(prefix).is_ok_and(|metadata| metadata.is_symlink()) {
                        if depth >= 40 {
                            return Err(std::io::Error::other("too many symlinks in target path"));
                        }
                        let mut resolved = resolve(&parent.join(fs::read_link(prefix)?), depth + 1)?;
                        resolved.extend(tail.into_iter().rev());
                        return Ok(normalize_path(&resolved));
                    }
                    tail.push(prefix.components().next_back().unwrap().as_os_str());
                    prefix = parent;
                }
                Err(error) => return Err(error),
            }
        }
    }
    resolve(&std::path::absolute(path)?, 0)
}

/// 编译期应用风味（正式版/预览版共用 Standard，测试版使用独立隔离的 Test）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppFlavor {
    Standard,
    Test,
}

const fn bytes_eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i].to_ascii_lowercase() != b[i].to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

const fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    let mut i = 0;
    while i <= haystack.len() - needle.len() {
        let mut j = 0;
        let mut matched = true;
        while j < needle.len() {
            if haystack[i + j] != needle[j] {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            return true;
        }
        i += 1;
    }
    false
}

/// 返回当前构建的编译期风味（优先判定 `ARBITER_APP_VARIANT=test`，其次判定版本号含 `-test.`）
pub const fn current_app_flavor() -> AppFlavor {
    if let Some(variant) = option_env!("ARBITER_APP_VARIANT")
        && bytes_eq_ignore_ascii_case(variant.as_bytes(), b"test")
    {
        return AppFlavor::Test;
    }
    if bytes_contains(CURRENT_VERSION.as_bytes(), b"-test.") {
        return AppFlavor::Test;
    }
    AppFlavor::Standard
}

/// 判断当前是否为测试版风味
pub const fn is_test_flavor() -> bool {
    matches!(current_app_flavor(), AppFlavor::Test)
}

/// 返回当前风味的应用展示名称
pub const fn app_display_name() -> &'static str {
    match current_app_flavor() {
        AppFlavor::Standard => "Arbiter",
        AppFlavor::Test => "Arbiter Test",
    }
}

/// 返回指定风味的标识字符串（`"standard"` / `"test"`）
pub const fn app_flavor_id(flavor: AppFlavor) -> &'static str {
    match flavor {
        AppFlavor::Standard => "standard",
        AppFlavor::Test => "test",
    }
}

/// 返回与给定风味相反的另一风味
pub const fn opposite_app_flavor(flavor: AppFlavor) -> AppFlavor {
    match flavor {
        AppFlavor::Standard => AppFlavor::Test,
        AppFlavor::Test => AppFlavor::Standard,
    }
}

/// 返回当前风味的应用唯一标识（Bundle ID / Window app_id）
pub const fn app_id() -> &'static str {
    match current_app_flavor() {
        AppFlavor::Standard => "io.github.arbiter.desktop",
        AppFlavor::Test => "io.github.arbiter.desktop.test",
    }
}

/// 启动目录护栏阻断原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupGuardReason {
    SchemaTooNew,
    FlavorMismatch {
        stored_flavor: String,
        current_flavor: String,
    },
}

/// 数据目录启动护栏错误（架构版本过高或风味冲突）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupGuardError {
    pub reason: StartupGuardReason,
    pub stored_version: String,
    pub stored_schema_version: u32,
    pub current_version: String,
    pub current_schema_version: u32,
    pub home_path: PathBuf,
}

impl std::fmt::Display for StartupGuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.reason {
            StartupGuardReason::SchemaTooNew => write!(
                f,
                "数据目录 {} 已由更高架构版本 v{} (schema v{}) 写入，当前版本 v{} (schema v{}) 禁止降级运行，请升级后再启动",
                self.home_path.display(),
                self.stored_version,
                self.stored_schema_version,
                self.current_version,
                self.current_schema_version
            ),
            StartupGuardReason::FlavorMismatch {
                stored_flavor,
                current_flavor,
            } => {
                let guard_file = self.home_path.join("last_run.json");
                write!(
                    f,
                    "数据目录 {} 风味冲突：目录记录风味为 \"{}\"，当前程序风味为 \"{}\"。建议取消自定义 ARBITER_HOME 环境变量，或在确认数据归属无误后手动删除 {} 再重启",
                    self.home_path.display(),
                    stored_flavor,
                    current_flavor,
                    guard_file.display()
                )
            }
        }
    }
}

impl std::error::Error for StartupGuardError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastRunRecord {
    pub version: String,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub build_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flavor: Option<String>,
}

/// 启动级数据架构与风味护栏：在指定数据目录校验 `last_run.json` 并在需要时原子更新（返回更新前记录的 `previous_version`）
pub fn check_startup_schema_guard_in_home(
    home: &Path,
    write_if_changed: bool,
) -> Result<Option<String>, StartupGuardError> {
    let guard_path = home.join("last_run.json");
    let stored = fs::read_to_string(&guard_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<LastRunRecord>(&raw).ok());
    let current_flavor = app_flavor_id(current_app_flavor());

    let previous_version = if let Some(ref rec) = stored {
        if let Some(ref stored_flavor) = rec.flavor
            && stored_flavor != current_flavor
        {
            return Err(StartupGuardError {
                reason: StartupGuardReason::FlavorMismatch {
                    stored_flavor: stored_flavor.clone(),
                    current_flavor: current_flavor.to_string(),
                },
                stored_version: rec.version.clone(),
                stored_schema_version: rec.schema_version,
                current_version: CURRENT_VERSION.to_string(),
                current_schema_version: DATA_SCHEMA_VERSION,
                home_path: home.to_path_buf(),
            });
        }
        if rec.schema_version > DATA_SCHEMA_VERSION {
            return Err(StartupGuardError {
                reason: StartupGuardReason::SchemaTooNew,
                stored_version: rec.version.clone(),
                stored_schema_version: rec.schema_version,
                current_version: CURRENT_VERSION.to_string(),
                current_schema_version: DATA_SCHEMA_VERSION,
                home_path: home.to_path_buf(),
            });
        }
        Some(rec.version.clone())
    } else {
        None
    };

    if !write_if_changed {
        return Ok(previous_version);
    }

    let needs_write = match &stored {
        Some(rec) => {
            rec.schema_version != DATA_SCHEMA_VERSION
                || rec.version != CURRENT_VERSION
                || rec.flavor.as_deref() != Some(current_flavor)
        }
        None => true,
    };

    if needs_write {
        let record = LastRunRecord {
            version: CURRENT_VERSION.to_string(),
            schema_version: DATA_SCHEMA_VERSION,
            build_seq: if DATA_SCHEMA_VERSION > 1 { u64::MAX } else { 0 },
            flavor: Some(current_flavor.to_string()),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
            let _ = atomic_write_bytes(&guard_path, &bytes, false);
        }
    }

    Ok(previous_version)
}

/// 启动级数据架构与风味护栏：校验 `last_run.json` 并在需要时原子更新（返回更新前记录的 `previous_version`）
pub fn check_startup_schema_guard(write_if_changed: bool) -> Result<Option<String>, StartupGuardError> {
    check_startup_schema_guard_in_home(&arbiter_home(), write_if_changed)
}

/// 启动级防降级护栏兼容包装（默认写入更新 `last_run.json`）
pub fn enforce_startup_version_guard() -> anyhow::Result<()> {
    check_startup_schema_guard(true)
        .map(|_| ())
        .map_err(anyhow::Error::from)
}

pub use model::{
    BaseRefOrigin, BranchNamingConfig, DEFAULT_WORKSPACE_NAME, MountedSubRepo, ProjectId, RepoMeta,
    ResolvedWorktreeBase, RootProject, SpecHubConfig, SpecHubMode, Workspace, WorkspaceId,
    WorkspaceKind, WorkspaceRegistry, WorktreeSpec,
};
pub use scanner::{discover_project, refresh_project, rescan_project_repos};
pub use standard_import::{
    StandardImportProjectPreview, StandardImportReport, StandardImportScanResult,
    import_selected_from_standard, scan_standard_flavor_for_import,
};
pub use store::{
    CollectedRepoBaseBranches, ProjectStore, RecordedBaseBranchesBatch,
    RecordedBaseBranchesSnapshot, verified_git_common_dir,
};
pub use worktree_ops::{
    CreateWorktreeReport, RemoveGuardError, RemoveSubRepoOptions, RepoMountPlan,
    RepoRemoveReadiness, WorktreeCleanupReport, add_sub_repos, add_sub_repos_ex,
    create_spec_worktree_workspace, create_spec_worktree_workspace_with_report,
    create_worktree_workspace, delete_worktree_workspace, delete_worktree_workspace_with_report,
    inspect_repo_remove_readiness, precheck_delete_worktree_workspace, remove_sub_repo,
    remove_sub_repo_with_options,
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

/// 归一化待比较路径：优先 `canonicalize_clean`，失败时剥离 verbatim 前缀并词法消除 `.` 与折叠 `..`
pub fn normalize_compare_path(path: &Path) -> PathBuf {
    if let Ok(canon) = canonicalize_clean(path) {
        return canon;
    }
    let stripped = strip_windows_verbatim_prefix(path.to_path_buf());
    let mut out = PathBuf::new();
    for comp in stripped.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.push(comp);
                }
            }
            _ => out.push(comp),
        }
    }
    out
}

/// 比较两条路径在归一化后是否等价（Windows 忽略 ASCII 大小写）
pub fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    let na = normalize_compare_path(a);
    let nb = normalize_compare_path(b);
    #[cfg(windows)]
    {
        na.to_string_lossy()
            .eq_ignore_ascii_case(&nb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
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

/// 判断给定路径是否为用户主目录下受保护的 macOS 系统直接子目录（仅检查父目录为 `$HOME` 的直接子目录，放行 `~/Documents/<repo>` 等子项目）
pub fn is_protected_home_subdir(path: &Path) -> bool {
    const PROTECTED_DIRS: &[&str] = &[
        "Desktop",
        "Documents",
        "Downloads",
        "Library",
        "Pictures",
        "Movies",
        "Music",
        "Public",
        "Applications",
    ];
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    PROTECTED_DIRS
        .iter()
        .any(|dir| name.eq_ignore_ascii_case(dir))
        && path.parent().is_some_and(is_home_root)
}

/// 返回指定风味的默认持久化根目录（不受 `current_app_flavor()` 与 `ARBITER_HOME` 环境变量影响）
pub fn arbiter_home_for_flavor(flavor: AppFlavor) -> PathBuf {
    let dot_dir = match flavor {
        AppFlavor::Standard => ".arbiter",
        AppFlavor::Test => ".arbiter-test",
    };
    #[cfg(target_os = "windows")]
    {
        let appdata_dir = match flavor {
            AppFlavor::Standard => "arbiter",
            AppFlavor::Test => "arbiter-test",
        };
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join(appdata_dir);
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile).join(dot_dir);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(dot_dir);
    }
    std::env::temp_dir().join(dot_dir)
}

/// 判断给定路径在归一化后是否命中任一风味（正式版 / 测试版）的默认数据目录
pub fn is_any_flavor_default_home(path: &Path) -> bool {
    let normalized = normalize_path(&strip_windows_verbatim_prefix(path.to_path_buf()));
    [AppFlavor::Standard, AppFlavor::Test]
        .into_iter()
        .any(|flavor| {
            let default_home = arbiter_home_for_flavor(flavor);
            paths_equal_normalized(path, &default_home)
                || paths_equal_normalized(&normalized, &normalize_path(&default_home))
        })
}

static ARBITER_HOME_FALLBACK_WARNED: OnceLock<()> = OnceLock::new();
static ARBITER_HOME_FALLBACK_NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// 校验并净化自定义 `ARBITER_HOME` 环境变量；若指向对端风味默认目录则记录告警并回退返回 `None`
pub fn sanitize_custom_arbiter_home_env() -> Option<PathBuf> {
    let custom = std::env::var_os("ARBITER_HOME").filter(|v| !v.is_empty())?;
    let custom_path = PathBuf::from(custom);
    let current_flavor = current_app_flavor();
    let opposite_flavor = opposite_app_flavor(current_flavor);
    let opposite_home = arbiter_home_for_flavor(opposite_flavor);

    if paths_equal_normalized(&custom_path, &opposite_home) {
        let current_default = arbiter_home_for_flavor(current_flavor);
        ARBITER_HOME_FALLBACK_WARNED.get_or_init(|| {
            let opposite_label = match opposite_flavor {
                AppFlavor::Standard => "正式版",
                AppFlavor::Test => "测试版",
            };
            let current_label = match current_flavor {
                AppFlavor::Standard => "正式版",
                AppFlavor::Test => "测试版",
            };
            let notice = format!(
                "检测到环境变量 ARBITER_HOME 指向{}默认目录 ({})，已自动回退到{}默认目录 ({})",
                opposite_label,
                custom_path.display(),
                current_label,
                current_default.display()
            );
            eprintln!("[arbiter-workspace] {notice}");
            if let Ok(mut guard) = ARBITER_HOME_FALLBACK_NOTICE.lock() {
                *guard = Some(notice);
            }
        });
        return None;
    }

    Some(custom_path)
}

/// 取出（消费）一次 `ARBITER_HOME` 污染回退首帧可见通知文案
pub fn take_arbiter_home_fallback_notice() -> Option<String> {
    ARBITER_HOME_FALLBACK_NOTICE
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
}

/// 获取 Arbiter 本地持久化根目录（支持合法自定义 `ARBITER_HOME` 覆盖，否则按编译期风味隔离）
pub fn arbiter_home() -> PathBuf {
    sanitize_custom_arbiter_home_env()
        .unwrap_or_else(|| arbiter_home_for_flavor(current_app_flavor()))
}

/// 返回用于 UI/提示展示的可读 Arbiter 数据根目录路径
pub fn arbiter_home_display_path() -> String {
    let home = arbiter_home();
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            && let Ok(rest) = home.strip_prefix(&appdata)
        {
            return if rest.as_os_str().is_empty() {
                "%APPDATA%".to_string()
            } else {
                format!(r"%APPDATA%\{}", rest.display())
            };
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(user_home) = user_home_dir()
            && let Ok(rest) = home.strip_prefix(&user_home)
        {
            return if rest.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    home.display().to_string()
}

pub(crate) fn list_repo_remotes_sorted(repo_dir: &Path) -> Vec<String> {
    let Some(raw) = scanner::run_git_capture(repo_dir, &["remote"]) else {
        return Vec::new();
    };
    let mut remotes: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    remotes.dedup();
    remotes
}

fn split_remote_tracking_ref(full_ref: &str, remotes: &[String]) -> Option<(String, String)> {
    let rest = full_ref.strip_prefix("refs/remotes/")?;
    for remote in remotes {
        if let Some(branch) = rest
            .strip_prefix(remote.as_str())
            .and_then(|s| s.strip_prefix('/'))
            && !branch.is_empty()
        {
            return Some((remote.clone(), branch.to_string()));
        }
    }
    if let Some((remote, branch)) = rest.split_once('/')
        && !remote.is_empty()
        && !branch.is_empty()
    {
        return Some((remote.to_string(), branch.to_string()));
    }
    None
}

fn git_commit_ref_exists(repo_dir: &Path, git_ref: &str) -> bool {
    let target = format!("{git_ref}^{{commit}}");
    scanner::run_git_capture(repo_dir, &["rev-parse", "--verify", "--quiet", &target]).is_some()
}

fn resolve_local_branch_tracking(
    repo_dir: &Path,
    local_short: &str,
    remotes: &[String],
) -> (Option<String>, Option<BaseRefOrigin>) {
    let upstream_query = format!("{local_short}@{{upstream}}");
    if let Some(full_ref) = scanner::run_git_capture(
        repo_dir,
        &["rev-parse", "--symbolic-full-name", &upstream_query],
    ) && let Some((up_remote, up_short)) = split_remote_tracking_ref(&full_ref, remotes)
    {
        return (
            Some(up_short),
            Some(BaseRefOrigin::Remote { remote: up_remote }),
        );
    }
    (Some(local_short.to_string()), Some(BaseRefOrigin::Local))
}

/// 按已知远端列表规范化分支短名：严格剥离 `refs/heads/`、`refs/remotes/<remote>/` 及已知远端前缀，保留 `release/v2` 等斜杠分支名
pub(crate) fn normalize_branch_short_name_with_remotes(
    raw: &str,
    known_remotes: &[String],
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.contains('/') {
        return trimmed.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("refs/heads/") {
        return rest.to_string();
    }
    let mut remotes = known_remotes.to_vec();
    if let Some(rest) = trimmed.strip_prefix("refs/remotes/") {
        if let Some((_, branch)) = split_remote_tracking_ref(trimmed, &remotes) {
            return branch;
        }
        return rest.to_string();
    }
    for fallback in ["origin", "upstream"] {
        if !remotes.iter().any(|r| r == fallback) {
            remotes.push(fallback.to_string());
        }
    }
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    for remote in &remotes {
        let r = remote.trim().trim_end_matches('/');
        if !r.is_empty()
            && let Some(rest) = trimmed.strip_prefix(r).and_then(|s| s.strip_prefix('/'))
            && !rest.is_empty()
        {
            return rest.to_string();
        }
    }
    trimmed.to_string()
}

/// 规范化分支短名：严格剥离 `refs/heads/`、`refs/remotes/<remote>/` 及已知远端前缀，保留 `release/v2` 等斜杠分支名
pub fn normalize_branch_short_name(raw: &str, repo_dir: Option<&Path>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.contains('/') || trimmed.starts_with("refs/heads/") {
        return normalize_branch_short_name_with_remotes(trimmed, &[]);
    }
    let known_remotes = repo_dir.map(list_repo_remotes_sorted).unwrap_or_default();
    normalize_branch_short_name_with_remotes(trimmed, &known_remotes)
}

/// 解析 Worktree 建树基准引用与归档目标（保持 `Remote { remote }` 与真实远端分支短名一致的不变式）
pub fn resolve_worktree_base_ref(
    origin_path: &Path,
    raw_base: &str,
) -> anyhow::Result<ResolvedWorktreeBase> {
    let trimmed = raw_base.trim();
    if trimmed.is_empty() {
        anyhow::bail!("基准分支不能为空");
    }
    let remotes = list_repo_remotes_sorted(origin_path);

    // 规则 1：HEAD 分离建树 refs/heads/<cur> 与持久化归档目标（异名上游映射 / 纯本地 / detached HEAD）
    if trimmed == "HEAD" {
        if let Some(full_head) = scanner::run_git_capture(origin_path, &["symbolic-ref", "--quiet", "HEAD"])
            && let Some(cur) = full_head.strip_prefix("refs/heads/")
            && !cur.is_empty()
        {
            let git_ref = format!("refs/heads/{cur}");
            if !git_commit_ref_exists(origin_path, &git_ref) {
                anyhow::bail!("当前本地分支尚无有效提交: {git_ref}");
            }
            let (short_branch, origin) =
                resolve_local_branch_tracking(origin_path, cur, &remotes);
            return Ok(ResolvedWorktreeBase {
                git_ref,
                short_branch,
                origin,
            });
        }
        if !git_commit_ref_exists(origin_path, "HEAD") {
            anyhow::bail!("源仓库 HEAD 无有效提交，无法作为建树基准");
        }
        return Ok(ResolvedWorktreeBase {
            git_ref: "HEAD".to_string(),
            short_branch: None,
            origin: None,
        });
    }

    // 规则 2a：显式 refs/remotes/<remote>/<short>
    if trimmed.starts_with("refs/remotes/") {
        let Some((remote, short)) = split_remote_tracking_ref(trimmed, &remotes) else {
            anyhow::bail!("远端基准引用格式无效: {trimmed}");
        };
        let git_ref = format!("refs/remotes/{remote}/{short}");
        if !git_commit_ref_exists(origin_path, &git_ref) {
            anyhow::bail!("远端基准引用不存在: {git_ref}");
        }
        return Ok(ResolvedWorktreeBase {
            git_ref,
            short_branch: Some(short),
            origin: Some(BaseRefOrigin::Remote { remote }),
        });
    }

    // 规则 3：显式 refs/heads/<short>（严格锁定纯本地来源，绝不伪装为 Remote）
    if let Some(short) = trimmed.strip_prefix("refs/heads/") {
        if short.is_empty() {
            anyhow::bail!("本地基准引用格式无效: {trimmed}");
        }
        let git_ref = format!("refs/heads/{short}");
        if !git_commit_ref_exists(origin_path, &git_ref) {
            anyhow::bail!("本地基准分支不存在: {git_ref}");
        }
        return Ok(ResolvedWorktreeBase {
            git_ref,
            short_branch: Some(short.to_string()),
            origin: Some(BaseRefOrigin::Local),
        });
    }

    if trimmed.starts_with("refs/") {
        anyhow::bail!("不支持的基准引用格式: {trimmed}");
    }

    // 规则 2b：显式 <remote>/<short>（匹配已知 git remote 列表）
    for remote in &remotes {
        if let Some(short) = trimmed
            .strip_prefix(remote.as_str())
            .and_then(|s| s.strip_prefix('/'))
            && !short.is_empty()
        {
            let git_ref = format!("refs/remotes/{remote}/{short}");
            if !git_commit_ref_exists(origin_path, &git_ref) {
                anyhow::bail!("远端基准引用不存在: {git_ref}");
            }
            return Ok(ResolvedWorktreeBase {
                git_ref,
                short_branch: Some(short.to_string()),
                origin: Some(BaseRefOrigin::Remote {
                    remote: remote.clone(),
                }),
            });
        }
    }

    // 规则 4：裸短名配置（origin 远端优先 -> 本地分支及其上游跟踪 -> 唯一其他远端）
    let origin_ref = format!("refs/remotes/origin/{trimmed}");
    if git_commit_ref_exists(origin_path, &origin_ref) {
        return Ok(ResolvedWorktreeBase {
            git_ref: origin_ref,
            short_branch: Some(trimmed.to_string()),
            origin: Some(BaseRefOrigin::Remote {
                remote: "origin".to_string(),
            }),
        });
    }

    let local_ref = format!("refs/heads/{trimmed}");
    if git_commit_ref_exists(origin_path, &local_ref) {
        let (short_branch, origin) =
            resolve_local_branch_tracking(origin_path, trimmed, &remotes);
        return Ok(ResolvedWorktreeBase {
            git_ref: local_ref,
            short_branch,
            origin,
        });
    }

    let mut matched_others: Vec<(String, String)> = Vec::new();
    for remote in &remotes {
        if remote == "origin" {
            continue;
        }
        let remote_ref = format!("refs/remotes/{remote}/{trimmed}");
        if git_commit_ref_exists(origin_path, &remote_ref) {
            matched_others.push((remote.clone(), remote_ref));
        }
    }
    match matched_others.len() {
        1 => {
            let (remote, git_ref) = matched_others.into_iter().next().unwrap();
            Ok(ResolvedWorktreeBase {
                git_ref,
                short_branch: Some(trimmed.to_string()),
                origin: Some(BaseRefOrigin::Remote { remote }),
            })
        }
        0 => anyhow::bail!("未找到基准分支 \"{trimmed}\"（已检查 origin、本地分支及其他远端）"),
        _ => {
            let names: Vec<&str> = matched_others.iter().map(|(r, _)| r.as_str()).collect();
            anyhow::bail!(
                "基准分支 \"{trimmed}\" 同时存在于多个远端 ({})，请显式配置为 <remote>/{trimmed}",
                names.join(", ")
            )
        }
    }
}

static ATOMIC_WRITE_NONCE: AtomicU64 = AtomicU64::new(0);

/// 原子写入字节到目标路径：同目录写临时文件（可选设置 Unix 0o600 权限）并 rename，Windows 下对并发读锁执行退避重试
pub fn atomic_write_bytes(path: &Path, data: &[u8], unix_mode_0600: bool) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        #[cfg(unix)]
        {
            if unix_mode_0600 {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            } else {
                fs::create_dir_all(parent)?;
            }
        }
        #[cfg(not(unix))]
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
        #[cfg(unix)]
        let mut file = if unix_mode_0600 {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
        } else {
            fs::File::create(&tmp)?
        };
        #[cfg(not(unix))]
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.flush()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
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
