use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::provider::{collect_search_paths, resolve_executable_in_env};
use crate::usage::parse_rfc3339_unix;

/// 原生 CLI 会话元信息（发现自各原生 CLI 本地会话存储）
#[derive(Debug, Clone)]
pub struct NativeCliSession {
    pub provider_id: String,
    pub provider_name: String,
    pub session_id: String,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub workspace_paths: Vec<PathBuf>,
    pub updated_label: String,
    pub sort_ts: u64,
    pub matches_workspace: bool,
    /// 仅内存携带，供后续标题提炼读取；不参与磁盘持久化。
    pub ai_title_source: Option<NativeTitleAiSource>,
}

/// 零 LLM 标题提炼的原始输入。首句按字符截断，不超过 400。
#[derive(Debug, Clone)]
pub struct NativeTitleAiSource {
    pub raw_title: Option<String>,
    pub first_user_snippet: Option<String>,
    /// 原生摘要候选（不含用户首句）中是否存在含中文的短摘要；用于区分原生中文短摘要与首句截断来源
    pub native_cjk_summary: bool,
    /// 原生会话是否带显式自定义标题标记（如 Claude JSONL 的 custom-title）；应作为显式自定义来源保护
    pub native_custom_title: bool,
}

/// 原生会话展示标题与 AI 提炼来源的统一裁定结果。
#[derive(Debug, Clone)]
pub struct ResolvedNativeTitle {
    /// 按统一优先级清洗后的展示标题。
    pub display_title: Option<String>,
    /// 供 AI 提炼使用的原生来源（含显式自定义/短中文摘要保护标记）。
    pub ai_source: Option<NativeTitleAiSource>,
}

/// 原生会话存在性三态结果（区分确认存在、确认不存在与读库/环境异常不明）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSessionExistence {
    Exists,
    NotFound,
    Unknown(String),
}

/// 规范化路径（去掉末尾冗余分隔符）
fn normalize_clean_path(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        p.to_path_buf()
    } else {
        PathBuf::from(trimmed)
    }
}

/// 解析物理/规范路径用于精确比对（兼容符号链接与末尾分隔符）
pub fn normalize_compare_path(p: &Path) -> PathBuf {
    let resolved = arbiter_workspace::physical_path(p)
        .unwrap_or_else(|_| arbiter_workspace::normalize_path(p));
    normalize_clean_path(&resolved)
}

/// 过滤掉被更具体子路径覆盖的祖先路径（如同时挂载根项目和 Worktree 时，剔除宽泛根项目路径）
pub fn filter_most_specific_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let cleaned: Vec<PathBuf> = paths
        .iter()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| normalize_clean_path(p))
        .collect();
    let mut out = Vec::new();
    for p in &cleaned {
        let has_more_specific = cleaned
            .iter()
            .any(|other| other != p && other.starts_with(p));
        if !has_more_specific && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

fn is_home_dir_path(path: &Path) -> bool {
    let Some(home) = user_home_dir() else {
        return false;
    };
    !path.as_os_str().is_empty() && normalize_clean_path(path) == normalize_clean_path(&home)
}

/// 严格判断 NativeCliSession 是否归属于指定工作区路径集合
pub fn session_matches_workspace(
    session: &NativeCliSession,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> bool {
    let specific = filter_most_specific_paths(&session.workspace_paths);
    if !specific.is_empty() {
        return specific
            .iter()
            .any(|p| matches_strict_workspace(p, workspace_cwd, mounted_repos, root_dir));
    }
    session
        .cwd
        .as_deref()
        .is_some_and(|p| matches_strict_workspace(p, workspace_cwd, mounted_repos, root_dir))
}

/// 严格判断一个会话路径是否归属于当前工作区（防止 Worktree 之间以及 Worktree 与根项目串台）
pub fn matches_strict_workspace(
    sess_path: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> bool {
    if workspace_cwd.as_os_str().is_empty()
        && mounted_repos.is_empty()
        && root_dir.as_os_str().is_empty()
    {
        return true;
    }
    let sess = normalize_clean_path(sess_path);
    let is_worktree_ws = !workspace_cwd.as_os_str().is_empty() && workspace_cwd != root_dir;
    if is_worktree_ws {
        if sess == workspace_cwd || sess.starts_with(workspace_cwd) {
            return true;
        }
        return mounted_repos
            .iter()
            .any(|repo| !repo.as_os_str().is_empty() && (sess == *repo || sess.starts_with(repo)));
    }
    if !root_dir.as_os_str().is_empty() {
        if is_home_dir_path(root_dir) || is_home_dir_path(workspace_cwd) {
            return sess == normalize_clean_path(root_dir);
        }
        let wt_dir = root_dir.join(".worktrees");
        if sess.starts_with(&wt_dir) {
            return false;
        }
        return sess == root_dir || sess.starts_with(root_dir);
    }
    if is_home_dir_path(workspace_cwd) {
        return sess == normalize_clean_path(workspace_cwd);
    }
    !workspace_cwd.as_os_str().is_empty()
        && (sess == workspace_cwd || sess.starts_with(workspace_cwd))
}

/// 计算会话在给定工作区下的精确匹配得分（物理工作区/Worktree 与最长子目录优先，主目录仅精确匹配自身，屏蔽已注册子项目路径）
pub fn workspace_session_match_score(
    session: &NativeCliSession,
    ws_container_dir: &Path,
    ws_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    excluded_roots: &[PathBuf],
) -> Option<usize> {
    let mut effective = filter_most_specific_paths(&session.workspace_paths);
    if effective.is_empty()
        && let Some(c) = session.cwd.as_deref()
        && !c.as_os_str().is_empty()
    {
        effective.push(normalize_clean_path(c));
    }
    if effective.is_empty() {
        return None;
    }

    let root_clean = normalize_clean_path(root_dir);
    let ws_cwd_clean = normalize_clean_path(ws_cwd);
    let ws_cont_clean = normalize_clean_path(ws_container_dir);
    let is_physical_ws = (!ws_cont_clean.as_os_str().is_empty() && ws_cont_clean != root_clean)
        || (!ws_cwd_clean.as_os_str().is_empty() && ws_cwd_clean != root_clean)
        || !mounted_repos.is_empty();

    let mut best: Option<usize> = None;
    for p in &effective {
        let excluded = excluded_roots.iter().any(|ex| {
            let ex_clean = normalize_clean_path(ex);
            !ex_clean.as_os_str().is_empty()
                && (p == &ex_clean || p.starts_with(&ex_clean))
                && !ws_cwd_clean.starts_with(&ex_clean)
                && !ws_cont_clean.starts_with(&ex_clean)
        });
        if excluded {
            continue;
        }

        if is_physical_ws {
            for target in mounted_repos
                .iter()
                .map(|r| normalize_clean_path(r))
                .chain(std::iter::once(ws_cwd_clean.clone()))
                .chain(std::iter::once(ws_cont_clean.clone()))
            {
                if !target.as_os_str().is_empty()
                    && target != root_clean
                    && (p == &target || p.starts_with(&target))
                {
                    let score = target.as_os_str().len() + 10_000;
                    best = Some(best.map_or(score, |b| b.max(score)));
                }
            }
        } else if !root_clean.as_os_str().is_empty() {
            if is_home_dir_path(&root_clean) {
                if p == &root_clean {
                    let score = root_clean.as_os_str().len();
                    best = Some(best.map_or(score, |b| b.max(score)));
                }
            } else {
                let wt_dir = root_clean.join(".worktrees");
                if !p.starts_with(&wt_dir) && (p == &root_clean || p.starts_with(&root_clean)) {
                    let score = root_clean.as_os_str().len();
                    best = Some(best.map_or(score, |b| b.max(score)));
                }
            }
        }
    }
    best
}

/// 扫描当前工作区与本机支持的原生 CLI 会话
pub fn discover_native_sessions(
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    discover_sessions(workspace_cwd, mounted_repos, root_dir, false)
}

/// 全局会话中心按需扫描完整索引；不扩大侧栏和既有弹窗的扫描开销。
pub fn discover_session_catalog() -> Vec<NativeCliSession> {
    discover_sessions(Path::new(""), &[], Path::new(""), true)
}

fn discover_sessions(
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let mut out = Vec::new();
    let Some(home) = user_home_dir() else {
        return out;
    };

    out.extend(scan_agy_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
        full,
    ));
    out.extend(scan_claude_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
        full,
    ));
    out.extend(scan_codex_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
        full,
    ));
    out.extend(scan_grok_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
    ));
    out.extend(scan_cursor_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
    ));
    out.extend(scan_opencode_sessions(
        &home,
        workspace_cwd,
        mounted_repos,
        root_dir,
        full,
    ));
    out.extend(scan_hermes_sessions(
        workspace_cwd,
        mounted_repos,
        root_dir,
        full,
    ));
    out.extend(scan_pi_sessions(workspace_cwd, mounted_repos, root_dir));

    out.sort_by(|a, b| {
        b.matches_workspace
            .cmp(&a.matches_workspace)
            .then_with(|| b.sort_ts.cmp(&a.sort_ts))
    });
    out
}

/// 查找严格属于当前工作区、且尚未被同工作区其他终端占用的最新原生会话
pub fn find_latest_workspace_session(
    provider_id: &str,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    exclude_ids: &HashSet<String>,
) -> Option<NativeCliSession> {
    let sessions = discover_native_sessions(workspace_cwd, mounted_repos, root_dir);
    sessions.into_iter().find(|s| {
        s.provider_id == provider_id && s.matches_workspace && !exclude_ids.contains(&s.session_id)
    })
}

/// 探测运行中终端子进程当前持有的真实 CLI 会话 ID 与最新标题
pub fn detect_live_process_session(
    provider_id: &str,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<(String, Option<String>)> {
    detect_live_process_session_ex(
        provider_id,
        pids,
        term_cwd,
        spawned_unix,
        spawned_unix.saturating_mul(1000),
        false,
        false,
        exclude_ids,
    )
}

/// Hermes 实时会话探测模式：区分常规绑定/复制探测（Normal）与删前防误删核验（StrictDelete）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HermesDetectMode {
    /// 常规后台绑定 / 手动探测 / 复制会话 ID：兼容 `ws_orphan_reap`（允许 `ended_at` 非空）、恢复态与旧宿主 `spawned_unix_ms == 0` 回退
    Normal,
    /// #17 删前首次发现：严格校验 `spawned_unix_ms > 0`、`started_at >= launch_floor_secs` 与 `ended_at IS NULL`
    StrictDelete,
}

/// 探测运行中终端子进程当前持有的真实 CLI 会话 ID 与最新标题（支持毫秒级启动栅栏与同目录未绑定同僚标记；Hermes 固定走 StrictDelete）
#[allow(clippy::too_many_arguments)]
pub fn detect_live_process_session_ex(
    provider_id: &str,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    spawned_unix_ms: u64,
    resumed_from_existing: bool,
    has_same_cwd_unbound_peer: bool,
    exclude_ids: &HashSet<String>,
) -> Option<(String, Option<String>)> {
    detect_live_process_session_with_mode(
        provider_id,
        pids,
        term_cwd,
        spawned_unix,
        spawned_unix_ms,
        resumed_from_existing,
        has_same_cwd_unbound_peer,
        exclude_ids,
        HermesDetectMode::StrictDelete,
    )
}

/// 探测运行中终端子进程当前持有的真实 CLI 会话 ID 与最新标题（支持显式指定 Hermes 探测模式）
#[allow(clippy::too_many_arguments)]
pub fn detect_live_process_session_with_mode(
    provider_id: &str,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    spawned_unix_ms: u64,
    resumed_from_existing: bool,
    has_same_cwd_unbound_peer: bool,
    exclude_ids: &HashSet<String>,
    mode: HermesDetectMode,
) -> Option<(String, Option<String>)> {
    if provider_id == "hermes" {
        let sid = detect_hermes_session(
            pids,
            term_cwd,
            spawned_unix,
            spawned_unix_ms,
            resumed_from_existing,
            has_same_cwd_unbound_peer,
            exclude_ids,
            mode,
        )?;
        let title = query_hermes_title(&sid);
        return Some((sid, title));
    }
    if provider_id == "pi" {
        // 通用入口拿不到实例的粘性禁猜状态，只接受进程强证据。
        return detect_pi_session(
            pids,
            term_cwd,
            spawned_unix_ms,
            true,
            has_same_cwd_unbound_peer,
            exclude_ids,
        )
        .map(|(sid, title, _)| (sid, title));
    }
    let home = user_home_dir()?;
    match provider_id {
        "agy" => {
            let sid = detect_agy_session_from_pids(&home, pids, exclude_ids)?;
            let title = query_agy_title(&home, &sid);
            Some((sid, title))
        }
        "codex" => {
            if let Some(sid) = detect_codex_session_from_pids(pids, exclude_ids) {
                let title = query_codex_title(&home, &sid);
                return Some((sid, title));
            }
            let sid = detect_codex_session_from_sqlite(&home, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_codex_title(&home, &sid);
            Some((sid, title))
        }
        "claude" => {
            let sid = detect_claude_session_by_cwd(&home, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_claude_title(&home, &sid, Some(term_cwd));
            Some((sid, title))
        }
        "grok" => {
            let sid = detect_grok_session(&home, pids, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_grok_title(&home, &sid);
            Some((sid, title))
        }
        "cursor-agent" => {
            let sid = detect_cursor_session(&home, pids, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_cursor_title(&home, &sid);
            Some((sid, title))
        }
        "opencode" => {
            let sid = detect_opencode_session(&home, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_opencode_title(&home, &sid);
            Some((sid, title))
        }
        _ => None,
    }
}

/// 该提供方是否支持只读原生会话标题探查。
pub fn supports_native_title_probe(provider_id: &str) -> bool {
    matches!(
        provider_id.trim(),
        "agy" | "claude" | "codex" | "grok" | "cursor-agent" | "opencode" | "hermes" | "pi"
    )
}

/// 根据已知 provider 与 session_id 轻量查询最新会话标题
pub fn query_session_title(
    provider_id: &str,
    session_id: &str,
    cwd: Option<&Path>,
) -> Option<String> {
    query_session_title_ai_source(provider_id, session_id, cwd).and_then(|(title, _)| title)
}

/// 单会话只读解析：一次读取产出展示标题与 `NativeTitleAiSource`，与全量扫描共用
/// [`resolve_native_title_and_ai_source`]，全程只读不写外部原生库。
pub fn query_session_title_ai_source(
    provider_id: &str,
    session_id: &str,
    cwd: Option<&Path>,
) -> Option<(Option<String>, Option<NativeTitleAiSource>)> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return None;
    }
    let provider = provider_id.trim();
    if provider == "hermes" {
        let pair = query_hermes_title_and_source(sid);
        return (pair.0.is_some() || pair.1.is_some()).then_some(pair);
    }
    let home = user_home_dir()?;
    let pair = match provider {
        "agy" => Some(query_agy_title_and_source(&home, sid)),
        "claude" => query_claude_title_and_source(&home, sid, cwd),
        "codex" => Some(query_codex_title_and_source(&home, sid)),
        "grok" => query_grok_title_and_source(&home, sid),
        "cursor-agent" => query_cursor_title_and_source(&home, sid),
        "opencode" => Some(query_opencode_title_and_source(&home, sid)),
        "pi" => {
            let dirs = resolve_pi_sessions_dirs().ok()?;
            let title = dirs.locate_pi_session_file(sid, true).ok()??.title;
            Some((title.display_title, title.ai_source))
        }
        _ => None,
    }?;
    (pair.0.is_some() || pair.1.is_some()).then_some(pair)
}

/// 读取受支持原生会话最后一条助手正文，供显式开启的会话蒸馏使用。
pub fn read_native_assistant_summary(
    provider_id: &str,
    session_id: &str,
    cwd: &Path,
) -> std::io::Result<Option<String>> {
    use std::io;
    const MAX_TAIL: u64 = 2 * 1024 * 1024;
    const MAX_SUMMARY: usize = 8000;

    if !is_safe_native_session_id(session_id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "原生会话 ID 无效"));
    }
    let Some(home) = user_home_dir() else { return Ok(None); };
    let path = match provider_id {
        "claude" => find_claude_session_file(&home, session_id, Some(cwd)),
        "codex" => find_codex_rollout(&home.join(".codex/sessions"), session_id, 5),
        _ => None,
    };
    let Some(path) = path else { return Ok(None); };
    if !fs::symlink_metadata(&path)?.is_file() {
        return Ok(None);
    }
    let mut file = fs::File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(MAX_TAIL);
    file.seek(SeekFrom::Start(offset))?;
    let mut contents = Vec::new();
    file.take(MAX_TAIL).read_to_end(&mut contents)?;
    let mut lines = contents.split(|byte| *byte == b'\n');
    if offset != 0 {
        lines.next();
    }
    for line in lines.rev() {
        let Ok(event) = serde_json::from_slice::<Value>(line) else { continue; };
        let content = match provider_id {
            "claude" if event["type"] == "assistant" && event["message"]["role"] == "assistant" => {
                event["message"]["content"].as_array()
            }
            "codex" if event["type"] == "response_item" && event["payload"]["type"] == "message"
                && event["payload"]["role"] == "assistant" => {
                event["payload"]["content"].as_array()
            }
            _ => None,
        };
        let Some(content) = content else { continue; };
        let text = content.iter().filter_map(|block| {
            if matches!(block["type"].as_str(), Some("text" | "output_text")) {
                block["text"].as_str()
            } else {
                None
            }
        }).collect::<Vec<_>>().join("\n");
        let text = text.trim();
        if !text.is_empty() {
            return Ok(Some(text[..text.floor_char_boundary(MAX_SUMMARY)].to_owned()));
        }
    }
    Ok(None)
}

pub fn supports_native_session_rename(provider_id: &str) -> bool {
    matches!(provider_id, "agy" | "claude" | "codex" | "opencode")
}

pub fn supports_native_session_delete(provider_id: &str) -> bool {
    matches!(
        provider_id,
        "agy" | "claude" | "codex" | "grok" | "cursor-agent" | "opencode" | "hermes" | "pi"
    )
}

pub fn is_safe_native_session_id(sid: &str) -> bool {
    sid.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && sid.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn verify_session_storage_path(path: &Path, root: &Path) -> Result<()> {
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root.canonicalize()?) || path.symlink_metadata()?.is_symlink() {
        bail!("会话路径不在预期存储目录内");
    }
    Ok(())
}

/// 同步修改底层原生 CLI 会话标题；若该 Agent 暂不支持原生改名则返回 Ok(false)，由调用方仅保存 Arbiter 本地名称
pub fn rename_native_session(
    provider_id: &str,
    session_id: &str,
    cwd: Option<&Path>,
    new_title: &str,
) -> Result<bool> {
    let sid = session_id.trim();
    let title = new_title.trim();
    if !is_safe_native_session_id(sid) {
        bail!("无效会话 ID");
    }
    if title.is_empty() {
        bail!("会话名称不能为空");
    }
    let home = user_home_dir().context("无法定位用户主目录")?;
    match provider_id {
        "agy" => {
            rename_agy_session(&home, sid, title)?;
            Ok(true)
        }
        "claude" => {
            rename_claude_session(&home, sid, cwd, title)?;
            Ok(true)
        }
        "codex" => {
            rename_codex_session(&home, sid, title)?;
            Ok(true)
        }
        "opencode" => {
            rename_opencode_session(&home, sid, title)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

enum PathFileProbe {
    File,
    Missing,
    Inaccessible(String),
}

fn probe_regular_file(path: &Path) -> PathFileProbe {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => PathFileProbe::File,
        Ok(_) => PathFileProbe::Inaccessible(format!("路径存在但不是常规文件: {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PathFileProbe::Missing,
        Err(err) => {
            PathFileProbe::Inaccessible(format!("无法读取路径元数据 ({}): {err}", path.display()))
        }
    }
}

enum PathDirProbe {
    Dir,
    Missing,
    Inaccessible(String),
}

fn probe_directory(path: &Path) -> PathDirProbe {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => PathDirProbe::Dir,
        Ok(_) => PathDirProbe::Inaccessible(format!("路径存在但不是目录: {}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => PathDirProbe::Missing,
        Err(err) => {
            PathDirProbe::Inaccessible(format!("无法读取目录元数据 ({}): {err}", path.display()))
        }
    }
}

fn check_claude_session_exists(home: &Path, sid: &str) -> NativeSessionExistence {
    let proj_root = home.join(".claude").join("projects");
    let target_name = format!("{sid}.jsonl");
    let entries = match fs::read_dir(&proj_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return NativeSessionExistence::NotFound;
        }
        Err(err) => {
            return NativeSessionExistence::Unknown(format!(
                "无法读取 Claude 会话目录 ({}): {err}",
                proj_root.display()
            ));
        }
    };
    let mut first_io_err: Option<String> = None;
    for entry_res in entries {
        let dir = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!(
                        "遍历 Claude 会话目录失败 ({}): {err}",
                        proj_root.display()
                    ));
                }
                continue;
            }
        };
        match probe_regular_file(&dir.path().join(&target_name)) {
            PathFileProbe::File => return NativeSessionExistence::Exists,
            PathFileProbe::Missing => {}
            PathFileProbe::Inaccessible(reason) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!("无法访问 Claude 会话文件: {reason}"));
                }
            }
        }
    }
    match first_io_err {
        Some(reason) => NativeSessionExistence::Unknown(reason),
        None => NativeSessionExistence::NotFound,
    }
}

fn check_codex_rollout_exists(dir: &Path, sid: &str, depth: usize) -> NativeSessionExistence {
    if depth == 0 {
        return NativeSessionExistence::NotFound;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return NativeSessionExistence::NotFound;
        }
        Err(err) => {
            return NativeSessionExistence::Unknown(format!(
                "无法读取 Codex 会话目录 ({}): {err}",
                dir.display()
            ));
        }
    };
    let mut first_io_err: Option<String> = None;
    for entry_res in entries {
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!(
                        "遍历 Codex 会话目录失败 ({}): {err}",
                        dir.display()
                    ));
                }
                continue;
            }
        };
        let p = entry.path();
        match fs::metadata(&p) {
            Ok(meta) if meta.is_dir() => match check_codex_rollout_exists(&p, sid, depth - 1) {
                NativeSessionExistence::Exists => return NativeSessionExistence::Exists,
                NativeSessionExistence::NotFound => {}
                NativeSessionExistence::Unknown(reason) => {
                    if first_io_err.is_none() {
                        first_io_err = Some(reason);
                    }
                }
            },
            Ok(meta) if meta.is_file() => {
                if codex_rollout_matches_id(&p, sid) {
                    return NativeSessionExistence::Exists;
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!(
                        "读取 Codex 会话路径元数据失败 ({}): {err}",
                        p.display()
                    ));
                }
            }
        }
    }
    match first_io_err {
        Some(reason) => NativeSessionExistence::Unknown(reason),
        None => NativeSessionExistence::NotFound,
    }
}

fn check_grok_session_exists(home: &Path, sid: &str) -> NativeSessionExistence {
    let root = grok_sessions_root(home);
    let groups = match fs::read_dir(&root) {
        Ok(groups) => groups,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return NativeSessionExistence::NotFound;
        }
        Err(err) => {
            return NativeSessionExistence::Unknown(format!(
                "无法读取 Grok 会话目录 ({}): {err}",
                root.display()
            ));
        }
    };
    let mut first_io_err: Option<String> = None;
    for group_res in groups {
        let group = match group_res {
            Ok(entry) => entry,
            Err(err) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!(
                        "遍历 Grok 会话目录失败 ({}): {err}",
                        root.display()
                    ));
                }
                continue;
            }
        };
        let gp = group.path();
        match probe_directory(&gp) {
            PathDirProbe::Dir => {}
            PathDirProbe::Missing => continue,
            PathDirProbe::Inaccessible(reason) => {
                if first_io_err.is_none() {
                    first_io_err = Some(reason);
                }
                continue;
            }
        }
        let candidate = gp.join(sid);
        match probe_directory(&candidate) {
            PathDirProbe::Dir => {}
            PathDirProbe::Missing => continue,
            PathDirProbe::Inaccessible(reason) => {
                if first_io_err.is_none() {
                    first_io_err = Some(reason);
                }
                continue;
            }
        }
        for name in ["summary.json", "updates.jsonl", "chat_history.jsonl"] {
            match probe_regular_file(&candidate.join(name)) {
                PathFileProbe::File => return NativeSessionExistence::Exists,
                PathFileProbe::Missing => {}
                PathFileProbe::Inaccessible(reason) => {
                    if first_io_err.is_none() {
                        first_io_err = Some(reason);
                    }
                }
            }
        }
    }
    match first_io_err {
        Some(reason) => NativeSessionExistence::Unknown(reason),
        None => NativeSessionExistence::NotFound,
    }
}

fn check_cursor_session_exists(home: &Path, sid: &str) -> NativeSessionExistence {
    let root = home.join(".cursor").join("chats");
    let groups = match fs::read_dir(&root) {
        Ok(groups) => groups,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return NativeSessionExistence::NotFound;
        }
        Err(err) => {
            return NativeSessionExistence::Unknown(format!(
                "无法读取 Cursor 会话目录 ({}): {err}",
                root.display()
            ));
        }
    };
    let mut first_io_err: Option<String> = None;
    for group_res in groups {
        let group = match group_res {
            Ok(entry) => entry,
            Err(err) => {
                if first_io_err.is_none() {
                    first_io_err = Some(format!(
                        "遍历 Cursor 会话目录失败 ({}): {err}",
                        root.display()
                    ));
                }
                continue;
            }
        };
        let gp = group.path();
        match probe_directory(&gp) {
            PathDirProbe::Dir => {}
            PathDirProbe::Missing => continue,
            PathDirProbe::Inaccessible(reason) => {
                if first_io_err.is_none() {
                    first_io_err = Some(reason);
                }
                continue;
            }
        }
        let sp = gp.join(sid);
        match probe_directory(&sp) {
            PathDirProbe::Dir => {}
            PathDirProbe::Missing => continue,
            PathDirProbe::Inaccessible(reason) => {
                if first_io_err.is_none() {
                    first_io_err = Some(reason);
                }
                continue;
            }
        }
        for name in ["meta.json", "store.db"] {
            match probe_regular_file(&sp.join(name)) {
                PathFileProbe::File => return NativeSessionExistence::Exists,
                PathFileProbe::Missing => {}
                PathFileProbe::Inaccessible(reason) => {
                    if first_io_err.is_none() {
                        first_io_err = Some(reason);
                    }
                }
            }
        }
    }
    match first_io_err {
        Some(reason) => NativeSessionExistence::Unknown(reason),
        None => NativeSessionExistence::NotFound,
    }
}

/// 精确检查原生会话是否存在，显式区分「存在 / 确认不存在 / 读库或环境异常不明」
pub fn check_native_session_exists(provider_id: &str, session_id: &str) -> NativeSessionExistence {
    let sid = session_id.trim();
    if sid.is_empty() {
        return NativeSessionExistence::NotFound;
    }
    if provider_id == "hermes" {
        return check_hermes_session_exists(sid);
    }
    let Some(home) = user_home_dir() else {
        return NativeSessionExistence::Unknown("无法定位用户主目录".to_string());
    };
    match provider_id {
        "agy" => check_agy_session_exists(&home, sid),
        "claude" => check_claude_session_exists(&home, sid),
        "codex" => {
            let codex_dir = home.join(".codex");
            let db_path = codex_dir.join("state_5.sqlite");
            let sessions_dir = codex_dir.join("sessions");
            match probe_regular_file(&db_path) {
                PathFileProbe::Missing => {}
                PathFileProbe::Inaccessible(reason) => {
                    if matches!(
                        check_codex_rollout_exists(&sessions_dir, sid, 5),
                        NativeSessionExistence::Exists
                    ) {
                        return NativeSessionExistence::Exists;
                    }
                    return NativeSessionExistence::Unknown(format!(
                        "无法访问 Codex 会话数据库: {reason}"
                    ));
                }
                PathFileProbe::File => {
                    let escaped = sql_escape(sid);
                    match run_sqlite_json_result(
                        &db_path,
                        &format!("SELECT rollout_path FROM threads WHERE id = '{escaped}' LIMIT 1;"),
                    ) {
                        Ok(rows) => {
                            if let Some(row) = rows.first() {
                                return match row.get("rollout_path").and_then(|v| v.as_str()) {
                                    Some(rp) => {
                                        let trimmed = rp.trim();
                                        if trimmed.is_empty() {
                                            NativeSessionExistence::Exists
                                        } else {
                                            match probe_regular_file(Path::new(trimmed)) {
                                                PathFileProbe::File => {
                                                    NativeSessionExistence::Exists
                                                }
                                                PathFileProbe::Missing => {
                                                    NativeSessionExistence::NotFound
                                                }
                                                PathFileProbe::Inaccessible(reason) => {
                                                    NativeSessionExistence::Unknown(format!(
                                                        "无法访问 Codex 会话文件: {reason}"
                                                    ))
                                                }
                                            }
                                        }
                                    }
                                    None => NativeSessionExistence::Exists,
                                };
                            }
                        }
                        Err(err) => {
                            if matches!(
                                check_codex_rollout_exists(&sessions_dir, sid, 5),
                                NativeSessionExistence::Exists
                            ) {
                                return NativeSessionExistence::Exists;
                            }
                            return NativeSessionExistence::Unknown(format!(
                                "读取 Codex 会话数据库失败: {err}"
                            ));
                        }
                    }
                }
            }
            check_codex_rollout_exists(&sessions_dir, sid, 5)
        }
        "grok" => check_grok_session_exists(&home, sid),
        "cursor-agent" => check_cursor_session_exists(&home, sid),
        "opencode" => check_opencode_session_exists(&home, sid),
        "pi" => check_pi_session_exists(sid),
        _ => NativeSessionExistence::Exists,
    }
}

/// 判断原生会话底层磁盘文件是否真实存在（读库不明时保守返回 true，不误删记录）
pub fn native_session_exists(provider_id: &str, session_id: &str) -> bool {
    !matches!(
        check_native_session_exists(provider_id, session_id),
        NativeSessionExistence::NotFound
    )
}

/// 通过 CLI 原生能力或本地会话存储删除指定会话；暂不支持原生删除的 Agent 返回 Ok(false)
pub fn delete_native_session(provider_id: &str, session_id: &str) -> Result<bool> {
    let sid = session_id.trim();
    if !is_safe_native_session_id(sid) {
        bail!("无效会话 ID");
    }
    if !supports_native_session_delete(provider_id) {
        return Ok(false);
    }
    match provider_id {
        "agy" => {
            let Some(bin) = resolve_executable_in_env("agy") else {
                bail!("未检测到 agy 命令");
            };
            let home = user_home_dir().context("无法定位用户主目录")?;
            let agy_dir = home.join(".gemini").join("antigravity-cli");
            match check_agy_session_exists(&home, sid) {
                NativeSessionExistence::Exists => {}
                NativeSessionExistence::NotFound => {
                    bail!("未找到可删除的 Antigravity 顶层会话");
                }
                NativeSessionExistence::Unknown(reason) => {
                    bail!("无法确认 Antigravity 会话状态，已中止删除: {reason}");
                }
            }
            let ann_path = agy_dir.join("annotations").join(format!("{sid}.pbtxt"));
            let db_path = agy_dir.join("conversation_summaries.db");
            if ann_path.is_file() {
                verify_session_storage_path(&ann_path, &agy_dir)?;
            }

            let mut cmd = Command::new(bin);
            if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
                cmd.env("PATH", joined);
            }
            let out = cmd
                .args(["conversations", "clean", "--yes", sid])
                .output()?;
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stdout.contains("Skipped ") && stdout.contains("active conversation") {
                bail!("该 Antigravity 会话正在其他进程中打开，无法删除");
            }
            let not_found_on_disk = !out.status.success() && stderr.contains("not found");
            if !out.status.success() && !not_found_on_disk {
                let msg = if stderr.trim().is_empty() {
                    stdout.trim()
                } else {
                    stderr.trim()
                };
                bail!("agy 清理会话失败: {msg}");
            }

            let conv_dir = agy_dir.join("conversations");
            let conv_db = conv_dir.join(format!("{sid}.db"));
            let conv_pb = conv_dir.join(format!("{sid}.pb"));
            if conv_db.is_file() || conv_pb.is_file() {
                bail!("agy 会话文件未能删除，可能仍被占用");
            }

            if ann_path.is_file() {
                let _ = fs::remove_file(&ann_path);
            }
            if db_path.is_file() {
                let escaped = sql_escape(sid);
                let _ = run_sqlite_exec(
                    &db_path,
                    &format!(
                        "DELETE FROM conversation_summaries WHERE conversation_id = '{escaped}';\n\
                         DELETE FROM conversations_fts WHERE conversation_id = '{escaped}';\n\
                         DELETE FROM conversation_parents WHERE conversation_id = '{escaped}';"
                    ),
                );
            }
            Ok(true)
        }
        "claude" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            let target_name = format!("{sid}.jsonl");
            let proj_root = home.join(".claude").join("projects");
            let mut matches = fs::read_dir(&proj_root)?.flatten()
                .map(|dir| dir.path().join(&target_name)).filter(|path| path.is_file());
            let target = matches.next().context("未找到对应 Claude 会话文件")?;
            if matches.next().is_some() {
                bail!("找到多个同 ID 的 Claude 文件，已取消删除");
            }
            verify_session_storage_path(&target, &proj_root)?;
            fs::remove_file(target)?;
            Ok(true)
        }
        "codex" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            let codex_dir = home.join(".codex");
            let db_path = codex_dir.join("state_5.sqlite");
            let root = codex_dir.join("sessions");
            let escaped = sql_escape(sid);

            let mut had_db_row = false;
            let mut removed_file = false;
            let (has_db, rows) = match probe_regular_file(&db_path) {
                PathFileProbe::File => (
                    true,
                    run_sqlite_json_result(
                        &db_path,
                        &format!("SELECT rollout_path FROM threads WHERE id = '{escaped}' LIMIT 1;"),
                    )
                    .context("无法核对 Codex 本地索引，已取消删除")?,
                ),
                PathFileProbe::Missing => (false, Vec::new()),
                PathFileProbe::Inaccessible(reason) => {
                    bail!("无法访问 Codex 本地索引，已取消删除: {reason}");
                }
            };
            if let Some(row) = rows.first() {
                had_db_row = true;
                if let Some(rp) = row.get("rollout_path").and_then(|v| v.as_str()) {
                    let trimmed = rp.trim();
                    if !trimmed.is_empty() {
                        let p = Path::new(trimmed);
                        if p.is_file() {
                            verify_session_storage_path(p, &root)?;
                            if !codex_rollout_matches_id(p, sid) {
                                bail!("Codex 会话文件与指定 ID 不一致");
                            }
                            fs::remove_file(p)?;
                            removed_file = true;
                        }
                    }
                }
            }
            if !removed_file && let Some(found) = find_codex_rollout(&root, sid, 5)
            {
                verify_session_storage_path(&found, &root)?;
                fs::remove_file(found)?;
                removed_file = true;
            }
            if has_db {
                run_sqlite_exec(
                    &db_path,
                    &format!(
                        "PRAGMA foreign_keys = ON;\nBEGIN IMMEDIATE;\n\
                         DELETE FROM thread_dynamic_tools WHERE thread_id = '{escaped}';\n\
                         DELETE FROM threads WHERE id = '{escaped}';\nCOMMIT;"
                    ),
                )?;
            }
            if !removed_file && !had_db_row {
                bail!("未找到对应 Codex 会话文件或数据库记录");
            }
            Ok(true)
        }
        "grok" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            if let Some(bin) = resolve_executable_in_env("grok") {
                let mut cmd = Command::new(bin);
                if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
                    cmd.env("PATH", joined);
                }
                let out = cmd.args(["sessions", "delete", sid]).output()?;
                if !out.status.success() {
                    bail!("Grok CLI 未确认删除：{}", String::from_utf8_lossy(&out.stderr).trim());
                }
                if let Some(dir) = find_grok_session_dir(&home, sid) {
                    verify_session_storage_path(&dir, &grok_sessions_root(&home))?;
                    fs::remove_dir_all(dir)?;
                }
                return Ok(true);
            }
            if let Some(dir) = find_grok_session_dir(&home, sid) {
                verify_session_storage_path(&dir, &grok_sessions_root(&home))?;
                fs::remove_dir_all(dir)?;
                return Ok(true);
            }
            bail!("未找到对应 Grok 会话目录");
        }
        "cursor-agent" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            if let Some(dir) = find_cursor_session_dir(&home, sid) {
                verify_session_storage_path(&dir, &home.join(".cursor/chats"))?;
                fs::remove_dir_all(dir)?;
                return Ok(true);
            }
            bail!("未找到对应 Cursor Agent 会话目录");
        }
        "opencode" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            delete_opencode_session(&home, sid)?;
            Ok(true)
        }
        "hermes" => {
            delete_hermes_session(sid)?;
            Ok(true)
        }
        "pi" => {
            let session = resolve_pi_sessions_dirs()?
                .locate_pi_session_file(sid, false)?
                .context("未找到对应 Pi 会话文件")?;
            verify_pi_session_path(&session.path)?;
            fs::remove_file(session.path)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn scan_agy_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let history_cwds = load_agy_history_cwds(&agy_dir.join("history.jsonl"));
    let db_path = agy_dir.join("conversation_summaries.db");

    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!("SELECT conversation_id, title, preview, workspace_uris, \
             CAST(strftime('%s', last_modified_time) AS INTEGER) AS ts \
             FROM conversation_summaries \
             WHERE parent_conversation_id = '' AND killed = 0 \
             AND NOT (step_count = 0 AND last_modified_time LIKE '0001-01-01%') \
             ORDER BY last_modified_time DESC{};", scan_limit(full)),
        )
    {
        let fts_bodies = load_agy_fts_user_bodies(&db_path);
        let history_displays = load_agy_history_displays(&agy_dir.join("history.jsonl"));
        let mut sessions = Vec::new();
        for row in rows {
            let Some(sid) = row.get("conversation_id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !is_uuid_like(sid) {
                continue;
            }
            let conv_dir = agy_dir.join("conversations");
            if !conv_dir.join(format!("{sid}.db")).is_file()
                && !conv_dir.join(format!("{sid}.pb")).is_file()
            {
                continue;
            }
            let ann_title = read_agy_annotation_title(&agy_dir, sid);
            let db_title = row.get("title").and_then(|v| v.as_str());
            let preview_title = row.get("preview").and_then(|v| v.as_str());
            let mut summaries: Vec<&str> = Vec::new();
            if let Some(ref ann) = ann_title {
                summaries.push(ann.as_str());
            }
            if let Some(dt) = db_title {
                summaries.push(dt);
            }
            let first_user = resolve_agy_first_user(
                &agy_dir,
                sid,
                &fts_bodies,
                &history_displays,
                preview_title,
            );
            let resolved = resolve_native_title_and_ai_source(
                None,
                &summaries,
                first_user.as_deref(),
            );
            let title = resolved
                .display_title
                .unwrap_or_else(|| short_id_fallback(sid));
            let ai_title_source = resolved.ai_source;

            let sort_ts = row
                .get("ts")
                .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|n| n.max(0) as u64)))
                .unwrap_or(0);

            let mut uri_paths = parse_workspace_uri_paths(
                row.get("workspace_uris")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
            );
            if let Some(hist_p) = history_cwds.get(sid)
                && !uri_paths.iter().any(|p| p == hist_p)
            {
                uri_paths.insert(0, hist_p.clone());
            }
            let specific_paths = filter_most_specific_paths(&uri_paths);
            let effective_paths = if specific_paths.is_empty() {
                uri_paths
            } else {
                specific_paths
            };

            let preferred_cwd = history_cwds.get(sid).cloned().or_else(|| {
                effective_paths
                    .iter()
                    .max_by_key(|p| {
                        let s = p.to_string_lossy();
                        let bonus = if s.contains(".worktrees") { 1000 } else { 0 };
                        bonus + s.len()
                    })
                    .cloned()
            });

            let matches_ws = effective_paths
                .iter()
                .any(|p| matches_strict_workspace(p, workspace_cwd, mounted_repos, root_dir));

            sessions.push(NativeCliSession {
                provider_id: "agy".to_string(),
                provider_name: "Antigravity CLI".to_string(),
                session_id: sid.to_string(),
                title,
                cwd: preferred_cwd,
                workspace_paths: effective_paths,
                updated_label: if sort_ts > 0 {
                    format_relative_ts(sort_ts)
                } else {
                    "-".to_string()
                },
                sort_ts,
                matches_workspace: matches_ws,
                ai_title_source,
            });
        }
        return sessions;
    }

    scan_agy_sessions_cli_fallback(
        &agy_dir,
        &history_cwds,
        workspace_cwd,
        mounted_repos,
        root_dir,
    )
}

fn scan_agy_sessions_cli_fallback(
    agy_dir: &Path,
    history_cwds: &HashMap<String, PathBuf>,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    let Some(bin) = resolve_executable_in_env("agy") else {
        return Vec::new();
    };
    let mut cmd = Command::new(bin);
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    let Ok(out) = cmd
        .args(["conversations", "list", "--sort", "age", "--limit", "100"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut title_col_byte: Option<usize> = None;
    let mut sessions = Vec::new();
    let fts_bodies = load_agy_fts_user_bodies(&agy_dir.join("conversation_summaries.db"));
    let history_displays = load_agy_history_displays(&agy_dir.join("history.jsonl"));
    let now_base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000);

    for (idx, line) in text.lines().enumerate() {
        if title_col_byte.is_none() {
            if line.contains("ID") && line.contains("TITLE") {
                title_col_byte = line.find("TITLE");
            }
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(sid) = tokens.first().copied() else {
            continue;
        };
        if !is_uuid_like(sid) {
            continue;
        }
        let modified = tokens.get(2).copied().unwrap_or("-");
        let raw_title = if let Some(col) = title_col_byte
            && line.len() > col
            && line.is_char_boundary(col)
        {
            line[col..].trim()
        } else if tokens.len() > 4 {
            tokens[4]
        } else {
            ""
        };
        let ann_title = read_agy_annotation_title(agy_dir, sid);
        let mut summaries: Vec<&str> = Vec::new();
        if let Some(ref ann) = ann_title {
            summaries.push(ann.as_str());
        }
        if !raw_title.is_empty() {
            summaries.push(raw_title);
        }
        let first_user = resolve_agy_first_user(agy_dir, sid, &fts_bodies, &history_displays, None);
        let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user.as_deref());
        let title = resolved
            .display_title
            .unwrap_or_else(|| short_id_fallback(sid));
        let ai_title_source = resolved.ai_source;
        let cwd = history_cwds.get(sid).cloned();
        let matches_ws = cwd
            .as_ref()
            .is_some_and(|p| matches_strict_workspace(p, workspace_cwd, mounted_repos, root_dir));
        let workspace_paths: Vec<PathBuf> = cwd.iter().cloned().collect();
        sessions.push(NativeCliSession {
            provider_id: "agy".to_string(),
            provider_name: "Antigravity CLI".to_string(),
            session_id: sid.to_string(),
            title,
            cwd,
            workspace_paths,
            updated_label: modified.to_string(),
            sort_ts: now_base.saturating_sub(idx as u64),
            matches_workspace: matches_ws,
            ai_title_source,
        });
    }
    sessions
}

pub(crate) fn load_agy_history_cwds(history_path: &Path) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for line in read_tail_lines(history_path, 262_144) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(sid) = val.get("conversationId").and_then(|v| v.as_str())
            && let Some(ws) = val.get("workspace").and_then(|v| v.as_str())
            && !ws.trim().is_empty()
        {
            map.insert(sid.to_string(), PathBuf::from(ws.trim()));
        }
    }
    map
}

pub(crate) fn parse_workspace_uri_paths(raw_json: &str) -> Vec<PathBuf> {
    let Ok(arr) = serde_json::from_str::<Vec<String>>(raw_json) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|u| file_uri_to_path(&u))
        .collect()
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let mut out = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

fn read_agy_annotation_title(agy_dir: &Path, sid: &str) -> Option<String> {
    let p = agy_dir.join("annotations").join(format!("{sid}.pbtxt"));
    let raw = fs::read_to_string(p).ok()?;
    parse_pbtxt_title(&raw).and_then(|s| clean_native_title_candidate(&s))
}

fn parse_pbtxt_title(raw: &str) -> Option<String> {
    let idx = raw.find("title:")?;
    let rest = raw[idx + "title:".len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => out.push(other),
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            let trimmed = out.trim().to_string();
            return (!trimmed.is_empty()).then_some(trimmed);
        }
        out.push(ch);
    }
    None
}

fn query_agy_title(home: &Path, sid: &str) -> Option<String> {
    query_agy_title_and_source(home, sid).0
}

fn query_agy_title_and_source(
    home: &Path,
    sid: &str,
) -> (Option<String>, Option<NativeTitleAiSource>) {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let ann_title = read_agy_annotation_title(&agy_dir, sid);
    let db_path = agy_dir.join("conversation_summaries.db");
    let mut db_title: Option<String> = None;
    let mut preview_title: Option<String> = None;
    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!(
                "SELECT title, preview FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
                sql_escape(sid)
            ),
        )
        && let Some(row) = rows.first()
    {
        db_title = row.get("title").and_then(|v| v.as_str()).and_then(nonempty_owned);
        preview_title = row.get("preview").and_then(|v| v.as_str()).and_then(nonempty_owned);
    }
    let fts_body = agy_one_fts_user_body(&db_path, sid);
    let history_display = agy_one_history_display(&agy_dir.join("history.jsonl"), sid);
    let transcript = read_agy_transcript_user_request(&agy_dir, sid);
    let first_user = pick_agy_first_user(
        preview_title.as_deref(),
        fts_body.as_deref(),
        history_display.as_deref(),
        transcript.as_deref(),
    );
    let mut summaries: Vec<&str> = Vec::new();
    if let Some(ref ann) = ann_title {
        summaries.push(ann.as_str());
    }
    if let Some(ref dt) = db_title {
        summaries.push(dt.as_str());
    }
    let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user.as_deref());
    (resolved.display_title, resolved.ai_source)
}

fn load_agy_fts_user_bodies(db_path: &Path) -> HashMap<String, String> {
    if !db_path.is_file() {
        return HashMap::new();
    }
    let Some(rows) = run_sqlite_json(
        db_path,
        "SELECT conversation_id, user_body FROM conversations_fts          WHERE chunk_index = 0 AND user_body IS NOT NULL AND TRIM(user_body) != '';",
    ) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for row in rows {
        let Some(sid) = row.get("conversation_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(body) = row.get("user_body").and_then(|v| v.as_str()) else {
            continue;
        };
        if body.trim().is_empty() {
            continue;
        }
        map.entry(sid.to_string()).or_insert_with(|| body.to_string());
    }
    map
}

fn load_agy_history_displays(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(file) = fs::File::open(path) else {
        return map;
    };
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(sid) = val.get("conversationId").and_then(|v| v.as_str()) else {
            continue;
        };
        if map.contains_key(sid) {
            continue;
        }
        let Some(display) = val.get("display").and_then(|v| v.as_str()) else {
            continue;
        };
        if display.trim().is_empty() {
            continue;
        }
        map.insert(sid.to_string(), display.to_string());
    }
    map
}

fn read_agy_transcript_user_request(agy_dir: &Path, sid: &str) -> Option<String> {
    let path = agy_dir
        .join("brain")
        .join(sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    let file = fs::File::open(path).ok()?;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(content) = val.get("content").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(inner) = tagged_inner(content, "USER_REQUEST") {
            return Some(inner);
        }
    }
    None
}

fn pick_agy_first_user(
    preview: Option<&str>,
    fts: Option<&str>,
    history: Option<&str>,
    transcript: Option<&str>,
) -> Option<String> {
    let mut english = None;
    for raw in [preview, fts, history, transcript].into_iter().flatten() {
        let Some(cleaned) = clean_native_title_candidate(raw) else {
            continue;
        };
        if contains_cjk(&cleaned) {
            return Some(raw.to_string());
        }
        if english.is_none() {
            english = Some(raw.to_string());
        }
    }
    english
}

fn resolve_agy_first_user(
    agy_dir: &Path,
    sid: &str,
    fts_bodies: &HashMap<String, String>,
    history_displays: &HashMap<String, String>,
    preview: Option<&str>,
) -> Option<String> {
    let transcript = read_agy_transcript_user_request(agy_dir, sid);
    pick_agy_first_user(
        preview,
        fts_bodies.get(sid).map(String::as_str),
        history_displays.get(sid).map(String::as_str),
        transcript.as_deref(),
    )
}

fn agy_one_fts_user_body(db_path: &Path, sid: &str) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let rows = run_sqlite_json(
        db_path,
        &format!(
            "SELECT user_body FROM conversations_fts WHERE conversation_id = '{}' AND chunk_index = 0 AND TRIM(COALESCE(user_body, '')) != '' LIMIT 1;",
            sql_escape(sid)
        ),
    )?;
    rows.first()
        .and_then(|row| row.get("user_body"))
        .and_then(|v| v.as_str())
        .and_then(nonempty_owned)
}

fn agy_one_history_display(path: &Path, sid: &str) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if val.get("conversationId").and_then(|v| v.as_str()) != Some(sid) {
            continue;
        }
        if let Some(display) = val.get("display").and_then(|v| v.as_str()).and_then(nonempty_owned) {
            return Some(display);
        }
    }
    None
}

fn nonempty_str(raw: &str) -> Option<&str> {
    if raw.trim().is_empty() { None } else { Some(raw) }
}

fn rename_agy_session(home: &Path, sid: &str, new_title: &str) -> Result<()> {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let ann_dir = agy_dir.join("annotations");
    fs::create_dir_all(&ann_dir)?;
    let ann_path = ann_dir.join(format!("{sid}.pbtxt"));
    let escaped = new_title
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ");
    let new_title_field = format!("title:\"{escaped}\"");

    let updated_pbtxt = if let Ok(existing) = fs::read_to_string(&ann_path) {
        if let Some(start) = existing.find("title:") {
            let after_key = &existing[start + "title:".len()..];
            let trimmed_ws_len = after_key.len() - after_key.trim_start().len();
            let quote_start = start + "title:".len() + trimmed_ws_len;
            if existing[quote_start..].starts_with('"') {
                let mut end = quote_start + 1;
                let bytes = existing.as_bytes();
                let mut esc = false;
                while end < bytes.len() {
                    if esc {
                        esc = false;
                    } else if bytes[end] == b'\\' {
                        esc = true;
                    } else if bytes[end] == b'"' {
                        end += 1;
                        break;
                    }
                    end += 1;
                }
                let mut out = String::new();
                out.push_str(&existing[..start]);
                out.push_str(&new_title_field);
                out.push_str(&existing[end..]);
                out
            } else {
                format!("{new_title_field}  {existing}")
            }
        } else if existing.trim().is_empty() {
            new_title_field
        } else {
            format!("{new_title_field}  {}", existing.trim())
        }
    } else {
        new_title_field
    };
    fs::write(&ann_path, updated_pbtxt)
        .with_context(|| format!("写入 agy annotations 失败: {}", ann_path.display()))?;

    let db_path = agy_dir.join("conversation_summaries.db");
    if db_path.is_file() {
        let sql = format!(
            "UPDATE conversation_summaries SET title = '{}' WHERE conversation_id = '{}';",
            sql_escape(new_title),
            sql_escape(sid)
        );
        let _ = run_sqlite_exec(&db_path, &sql);
    }
    Ok(())
}

fn scan_claude_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let proj_root = home.join(".claude").join("projects");
    let Ok(project_dirs) = fs::read_dir(&proj_root) else {
        return Vec::new();
    };
    let mut allowed_enc: Vec<String> = Vec::new();
    let is_wt = !workspace_cwd.as_os_str().is_empty() && workspace_cwd != root_dir;
    if is_wt {
        allowed_enc.push(encode_claude_dir(workspace_cwd));
        for m in mounted_repos {
            allowed_enc.push(encode_claude_dir(m));
        }
    } else if !root_dir.as_os_str().is_empty() {
        allowed_enc.push(encode_claude_dir(root_dir));
    } else if !workspace_cwd.as_os_str().is_empty() {
        allowed_enc.push(encode_claude_dir(workspace_cwd));
    }
    let wt_enc = if !root_dir.as_os_str().is_empty() {
        encode_claude_dir(&root_dir.join(".worktrees"))
    } else {
        String::new()
    };

    let mut candidates: Vec<(bool, u64, PathBuf, String, String)> = Vec::new();
    for dir_entry in project_dirs.flatten() {
        let dir_path = dir_entry.path();
        if !dir_path.is_dir() {
            continue;
        }
        let encoded_name = dir_entry.file_name().to_string_lossy().to_string();
        let enc_matches = allowed_enc
            .iter()
            .any(|e| !e.is_empty() && (encoded_name == *e || encoded_name.starts_with(e)))
            && (is_wt || wt_enc.is_empty() || !encoded_name.starts_with(&wt_enc));

        let Ok(files) = fs::read_dir(&dir_path) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if !is_uuid_like(&stem) {
                continue;
            }
            let sort_ts = file_mtime_secs(&path);
            candidates.push((enc_matches, sort_ts, path, stem, encoded_name.clone()));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    if !full {
        candidates.truncate(200);
    }

    let mut sessions = Vec::with_capacity(candidates.len());
    for (enc_matches, sort_ts, path, stem, _encoded_name) in candidates {
        let (title_opt, cwd_opt, ai_title_source) = parse_claude_session_meta(&path);
        let title = title_opt.unwrap_or_else(|| short_id_fallback(&stem));
        let matches_ws = if let Some(c) = &cwd_opt {
            matches_strict_workspace(c, workspace_cwd, mounted_repos, root_dir)
        } else {
            enc_matches
        };
        let workspace_paths: Vec<PathBuf> = cwd_opt.iter().cloned().collect();
        sessions.push(NativeCliSession {
            provider_id: "claude".to_string(),
            provider_name: "Claude Code".to_string(),
            session_id: stem,
            title,
            cwd: cwd_opt,
            workspace_paths,
            updated_label: format_relative_ts(sort_ts),
            sort_ts,
            matches_workspace: matches_ws,
            ai_title_source,
        });
    }

    sessions.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    if !full {
        sessions.truncate(160);
    }
    sessions
}

fn parse_claude_session_meta(
    path: &Path,
) -> (Option<String>, Option<PathBuf>, Option<NativeTitleAiSource>) {
    let Ok(file) = fs::File::open(path) else {
        return (None, None, None);
    };
    let reader = BufReader::new(file);
    let mut cwd_opt = None;
    let mut first_user = None;

    for line in reader.lines().take(40).flatten() {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if cwd_opt.is_none()
            && let Some(cwd_str) = val.get("cwd").and_then(|v| v.as_str())
        {
            cwd_opt = Some(PathBuf::from(cwd_str));
        }
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if first_user.is_none()
            && kind == "user"
            && let Some(content) = val.get("message").and_then(|m| m.get("content"))
            && let Some(txt) = raw_message_text(content)
            && let Some(usable) = usable_user_record(&txt)
        {
            first_user = Some(usable);
        }
        if cwd_opt.is_some() && first_user.is_some() {
            break;
        }
    }

    let mut custom_title = None;
    let mut ai_title = None;
    let mut summary_title = None;
    for line in read_tail_lines(path, 65_536) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match val.get("type").and_then(|v| v.as_str()).unwrap_or("") {
            "custom-title" => {
                if let Some(s) = val.get("customTitle").and_then(|v| v.as_str())
                    && !s.trim().is_empty()
                {
                    custom_title = Some(s.to_string());
                }
            }
            "ai-title" => {
                if let Some(s) = val.get("aiTitle").and_then(|v| v.as_str())
                    && !s.trim().is_empty()
                {
                    ai_title = Some(s.to_string());
                }
            }
            "summary" => {
                if let Some(s) = val.get("summary").and_then(|v| v.as_str())
                    && !s.trim().is_empty()
                {
                    summary_title = Some(s.to_string());
                }
            }
            _ => {}
        }
    }

    let mut summaries: Vec<&str> = Vec::new();
    if let Some(ref s) = ai_title {
        summaries.push(s.as_str());
    }
    if let Some(ref s) = summary_title {
        summaries.push(s.as_str());
    }
    let resolved = resolve_native_title_and_ai_source(
        custom_title.as_deref(),
        &summaries,
        first_user.as_deref(),
    );
    (resolved.display_title, cwd_opt, resolved.ai_source)
}

fn find_claude_session_file(home: &Path, sid: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let proj_root = home.join(".claude").join("projects");
    let target_name = format!("{sid}.jsonl");
    if let Some(c) = cwd {
        let p = proj_root.join(encode_claude_dir(c)).join(&target_name);
        if p.is_file() {
            return Some(p);
        }
    }
    for dir in fs::read_dir(&proj_root).ok()?.flatten() {
        let p = dir.path().join(&target_name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn query_claude_title(home: &Path, sid: &str, cwd: Option<&Path>) -> Option<String> {
    query_claude_title_and_source(home, sid, cwd).and_then(|(title, _)| title)
}

fn query_claude_title_and_source(
    home: &Path,
    sid: &str,
    cwd: Option<&Path>,
) -> Option<(Option<String>, Option<NativeTitleAiSource>)> {
    let p = find_claude_session_file(home, sid, cwd)?;
    let (title, _cwd, source) = parse_claude_session_meta(&p);
    Some((title, source))
}

fn rename_claude_session(
    home: &Path,
    sid: &str,
    cwd: Option<&Path>,
    new_title: &str,
) -> Result<()> {
    let path = find_claude_session_file(home, sid, cwd).context("未找到对应的 Claude 会话文件")?;
    let line = serde_json::json!({
        "type": "custom-title",
        "customTitle": new_title,
        "sessionId": sid,
    });
    let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(f, "{line}")?;
    Ok(())
}

fn scan_codex_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let codex_dir = home.join(".codex");
    let index_titles = load_codex_index_titles(&codex_dir.join("session_index.jsonl"));
    let db_path = codex_dir.join("state_5.sqlite");

    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!("SELECT id, cwd, rollout_path, name, title, first_user_message, \
             updated_at FROM threads WHERE archived = 0 ORDER BY updated_at DESC{};", scan_limit(full)),
        )
    {
        let mut sessions = Vec::new();
        for row in rows {
            let Some(sid) = row.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if let Some(rp) = row.get("rollout_path").and_then(|v| v.as_str()) {
                let trimmed = rp.trim();
                if !trimmed.is_empty() && !Path::new(trimmed).is_file() {
                    continue;
                }
            }
            let cwd_opt = row
                .get("cwd")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
            let thread_name = row
                .get("name")
                .and_then(|v| v.as_str())
                .and_then(nonempty_str);
            let db_title = row.get("title").and_then(|v| v.as_str()).and_then(nonempty_str);
            let rollout_path = row.get("rollout_path").and_then(|v| v.as_str());
            let db_first = row
                .get("first_user_message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let first_user_owned = usable_user_record(db_first).or_else(|| {
                let path = rollout_path.unwrap_or("").trim();
                if path.is_empty() {
                    None
                } else {
                    read_codex_jsonl_first_user(Path::new(path))
                }
            });
            let first_user = first_user_owned.as_deref();
            let mut summaries: Vec<&str> = Vec::new();
            if let Some(name) = thread_name {
                summaries.push(name);
            }
            if let Some(idx_t) = index_titles.get(sid) {
                summaries.push(idx_t.as_str());
            }
            if let Some(dt) = db_title {
                summaries.push(dt);
            }
            let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user);
            let title = resolved
                .display_title
                .unwrap_or_else(|| short_id_fallback(sid));
            let ai_title_source = resolved.ai_source;
            let sort_ts = row
                .get("updated_at")
                .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|n| n.max(0) as u64)))
                .unwrap_or(0);
            let matches_ws = cwd_opt.as_ref().is_some_and(|c| {
                matches_strict_workspace(c, workspace_cwd, mounted_repos, root_dir)
            });
            let workspace_paths: Vec<PathBuf> = cwd_opt.iter().cloned().collect();
            sessions.push(NativeCliSession {
                provider_id: "codex".to_string(),
                provider_name: "Codex CLI".to_string(),
                session_id: sid.to_string(),
                title,
                cwd: cwd_opt,
                workspace_paths,
                updated_label: format_relative_ts(sort_ts),
                sort_ts,
                matches_workspace: matches_ws,
                ai_title_source,
            });
        }
        return sessions;
    }

    let root = codex_dir.join("sessions");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut jsonl_files = Vec::new();
    collect_recent_jsonl(&root, 4, &mut jsonl_files);
    jsonl_files.sort_by(|a, b| file_mtime_secs(b).cmp(&file_mtime_secs(a)));
    if !full {
        jsonl_files.truncate(60);
    }

    let mut sessions = Vec::new();
    for path in jsonl_files {
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let reader = BufReader::new(file);
        let mut session_id = None;
        let mut cwd_opt: Option<PathBuf> = None;
        let mut first_user_raw = None;

        for line in reader.lines().take(80).flatten() {
            let Ok(val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "session_meta"
                && let Some(payload) = val.get("payload")
            {
                if let Some(id) = payload.get("id").and_then(|v| v.as_str()) {
                    session_id = Some(id.to_string());
                }
                if let Some(cwd_s) = payload.get("cwd").and_then(|v| v.as_str()) {
                    cwd_opt = Some(PathBuf::from(cwd_s));
                }
            }
            if first_user_raw.is_none()
                && let Some(txt) = codex_event_user_text(&val)
            {
                first_user_raw = Some(txt);
            }
        }

        let Some(sid) = session_id else {
            continue;
        };
        let matches_ws = cwd_opt
            .as_ref()
            .is_some_and(|c| matches_strict_workspace(c, workspace_cwd, mounted_repos, root_dir));
        let sort_ts = file_mtime_secs(&path);
        let summaries: Vec<&str> = index_titles.get(&sid).map(String::as_str).into_iter().collect();
        let resolved =
            resolve_native_title_and_ai_source(None, &summaries, first_user_raw.as_deref());
        let title = resolved
            .display_title
            .unwrap_or_else(|| short_id_fallback(&sid));
        let ai_title_source = resolved.ai_source;
        let workspace_paths: Vec<PathBuf> = cwd_opt.iter().cloned().collect();
        sessions.push(NativeCliSession {
            provider_id: "codex".to_string(),
            provider_name: "Codex CLI".to_string(),
            session_id: sid,
            title,
            cwd: cwd_opt,
            workspace_paths,
            updated_label: format_relative_ts(sort_ts),
            sort_ts,
            matches_workspace: matches_ws,
            ai_title_source,
        });
    }
    sessions
}

fn load_codex_index_titles(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in read_tail_lines(path, 262_144) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(id) = val.get("id").and_then(|v| v.as_str())
            && let Some(name) = val.get("thread_name").and_then(|v| v.as_str())
            && let Some(cleaned) = clean_native_title_candidate(name)
        {
            map.insert(id.to_string(), cleaned);
        }
    }
    map
}

fn query_codex_title(home: &Path, sid: &str) -> Option<String> {
    query_codex_title_and_source(home, sid).0
}

fn query_codex_title_and_source(
    home: &Path,
    sid: &str,
) -> (Option<String>, Option<NativeTitleAiSource>) {
    let codex_dir = home.join(".codex");
    let index_titles = load_codex_index_titles(&codex_dir.join("session_index.jsonl"));
    let index_title = index_titles.get(sid).map(String::as_str);

    let db_path = codex_dir.join("state_5.sqlite");
    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!(
                "SELECT name, title, first_user_message, rollout_path \
                 FROM threads WHERE id = '{}' LIMIT 1;",
                sql_escape(sid)
            ),
        )
        && let Some(row) = rows.first()
    {
        let thread_name = row.get("name").and_then(|v| v.as_str()).and_then(nonempty_str);
        let db_title = row.get("title").and_then(|v| v.as_str()).and_then(nonempty_str);
        let db_first = row
            .get("first_user_message")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let rollout_path = row.get("rollout_path").and_then(|v| v.as_str());
        let first_user_owned = usable_user_record(db_first).or_else(|| {
            let path = rollout_path.unwrap_or("").trim();
            if !path.is_empty() {
                return read_codex_jsonl_first_user(Path::new(path));
            }
            find_codex_rollout(&codex_dir.join("sessions"), sid, 5)
                .and_then(|path| read_codex_jsonl_first_user(&path))
        });
        let mut summaries: Vec<&str> = Vec::new();
        if let Some(name) = thread_name {
            summaries.push(name);
        }
        if let Some(it) = index_title {
            summaries.push(it);
        }
        if let Some(dt) = db_title {
            summaries.push(dt);
        }
        let resolved =
            resolve_native_title_and_ai_source(None, &summaries, first_user_owned.as_deref());
        return (resolved.display_title, resolved.ai_source);
    }

    let summaries: Vec<&str> = index_title.into_iter().collect();
    let first_user = find_codex_rollout(&codex_dir.join("sessions"), sid, 5)
        .and_then(|path| read_codex_jsonl_first_user(&path));
    let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user.as_deref());
    (resolved.display_title, resolved.ai_source)
}

fn codex_event_user_text(val: &Value) -> Option<String> {
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let payload = val.get("payload")?;
    match kind {
        "response_item" => {
            if payload.get("role").and_then(|v| v.as_str()) != Some("user") {
                return None;
            }
            let raw = payload.get("content").and_then(raw_message_text)?;
            usable_user_record(&raw)
        }
        "event_msg" => {
            let ptype = payload.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ptype == "user_message" || payload.get("role").and_then(|v| v.as_str()) == Some("user")
            {
                if let Some(msg) = payload.get("message").and_then(|v| v.as_str())
                    && let Some(usable) = usable_user_record(msg)
                {
                    return Some(usable);
                }
                let raw = payload.get("content").and_then(raw_message_text)?;
                return usable_user_record(&raw);
            }
            None
        }
        _ => None,
    }
}

fn read_codex_jsonl_first_user(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    for line in BufReader::new(file).lines().take(80) {
        let Ok(line) = line else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(text) = codex_event_user_text(&val) {
            return Some(text);
        }
    }
    None
}

fn rename_codex_session(home: &Path, sid: &str, new_title: &str) -> Result<()> {
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir)?;
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let idx_line = serde_json::json!({
        "id": sid,
        "thread_name": new_title,
        "updated_at": format!("{now_secs}"),
    });
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(codex_dir.join("session_index.jsonl"))?;
    writeln!(f, "{idx_line}")?;

    let db_path = codex_dir.join("state_5.sqlite");
    if db_path.is_file() {
        let escaped = sql_escape(new_title);
        let sql = format!(
            "UPDATE threads SET title = '{escaped}', name = '{escaped}' WHERE id = '{}';",
            sql_escape(sid)
        );
        let _ = run_sqlite_exec(&db_path, &sql);
    }
    Ok(())
}

fn check_agy_session_exists(home: &Path, sid: &str) -> NativeSessionExistence {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let conv_dir = agy_dir.join("conversations");
    let db_probe = probe_regular_file(&conv_dir.join(format!("{sid}.db")));
    let pb_probe = probe_regular_file(&conv_dir.join(format!("{sid}.pb")));
    match (db_probe, pb_probe) {
        (PathFileProbe::File, _) | (_, PathFileProbe::File) => {}
        (PathFileProbe::Missing, PathFileProbe::Missing) => {
            return NativeSessionExistence::NotFound;
        }
        (PathFileProbe::Inaccessible(reason), _) | (_, PathFileProbe::Inaccessible(reason)) => {
            return NativeSessionExistence::Unknown(format!(
                "无法访问 Antigravity 会话文件: {reason}"
            ));
        }
    }
    let db_path = agy_dir.join("conversation_summaries.db");
    match probe_regular_file(&db_path) {
        PathFileProbe::Missing => {}
        PathFileProbe::Inaccessible(reason) => {
            return NativeSessionExistence::Unknown(format!(
                "无法访问 Antigravity 会话索引库: {reason}"
            ));
        }
        PathFileProbe::File => {
            match run_sqlite_json_result(
                &db_path,
                &format!(
                    "SELECT parent_conversation_id, step_count, killed FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
                    sql_escape(sid)
                ),
            ) {
                Ok(rows) => {
                    if let Some(row) = rows.first() {
                        let parent = row
                            .get("parent_conversation_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        let killed = row.get("killed").and_then(|v| v.as_i64()).unwrap_or(0);
                        if !parent.is_empty() || killed != 0 {
                            return NativeSessionExistence::NotFound;
                        }
                    }
                }
                Err(err) => {
                    return NativeSessionExistence::Unknown(format!(
                        "读取 Antigravity 会话索引库失败: {err}"
                    ));
                }
            }
        }
    }
    NativeSessionExistence::Exists
}

fn is_valid_top_level_agy_session(home: &Path, sid: &str) -> bool {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let conv_dir = agy_dir.join("conversations");
    if !conv_dir.join(format!("{sid}.db")).is_file()
        && !conv_dir.join(format!("{sid}.pb")).is_file()
    {
        return false;
    }
    let db_path = agy_dir.join("conversation_summaries.db");
    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!(
                "SELECT parent_conversation_id, step_count, killed FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
                sql_escape(sid)
            ),
        )
        && let Some(row) = rows.first()
    {
        let parent = row
            .get("parent_conversation_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let killed = row.get("killed").and_then(|v| v.as_i64()).unwrap_or(0);
        if !parent.is_empty() || killed != 0 {
            return false;
        }
    }
    true
}

fn detect_agy_session_from_pids(
    home: &Path,
    pids: &[u32],
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let paths = list_open_files_for_pids(pids);
    let mut candidates = Vec::new();
    for p in &paths {
        if let Some(rest) = p.split("/presence/").nth(1)
            && let Some(sid) = rest.strip_suffix(".lock")
            && is_uuid_like(sid)
            && !exclude_ids.contains(sid)
            && !candidates.iter().any(|c| c == sid)
        {
            candidates.push(sid.to_string());
        }
    }
    for p in &paths {
        if let Some(rest) = p.split("/conversations/").nth(1)
            && let Some(sid) = rest.split('.').next()
            && is_uuid_like(sid)
            && !exclude_ids.contains(sid)
            && !candidates.iter().any(|c| c == sid)
        {
            candidates.push(sid.to_string());
        }
    }
    candidates
        .into_iter()
        .find(|sid| is_valid_top_level_agy_session(home, sid))
}

fn detect_codex_session_from_pids(pids: &[u32], exclude_ids: &HashSet<String>) -> Option<String> {
    for p in list_open_files_for_pids(pids) {
        if let Some(rest) = p.split("/thread-writer-locks/").nth(1)
            && let Some(sid) = rest.strip_suffix(".lock")
            && is_uuid_like(sid)
            && !exclude_ids.contains(sid)
        {
            return Some(sid.to_string());
        }
    }
    None
}

fn detect_codex_session_from_sqlite(
    home: &Path,
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let db_path = home.join(".codex").join("state_5.sqlite");
    if !db_path.is_file() {
        return None;
    }
    let cwd_str = sql_escape(&term_cwd.to_string_lossy());
    let min_ts = spawned_unix.saturating_sub(5);
    let rows = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT id FROM threads WHERE archived = 0 AND cwd = '{cwd_str}' AND updated_at >= {min_ts} \
             ORDER BY updated_at DESC LIMIT 10;"
        ),
    )?;
    for row in rows {
        if let Some(id) = row.get("id").and_then(|v| v.as_str())
            && !exclude_ids.contains(id)
        {
            return Some(id.to_string());
        }
    }
    None
}

fn detect_claude_session_by_cwd(
    home: &Path,
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let dir = home
        .join(".claude")
        .join("projects")
        .join(encode_claude_dir(term_cwd));
    let entries = fs::read_dir(dir).ok()?;
    let min_ts = spawned_unix.saturating_sub(5);
    let mut best: Option<(u64, String)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_uuid_like(stem) || exclude_ids.contains(stem) {
            continue;
        }
        let mtime = file_mtime_secs(&p);
        if mtime >= min_ts && best.as_ref().is_none_or(|(b_ts, _)| mtime > *b_ts) {
            best = Some((mtime, stem.to_string()));
        }
    }
    best.map(|(_, sid)| sid)
}

/// 判断给定进程集合中是否有进程打开了目标会话的独占锁文件
/// （Antigravity `presence/<sid>.lock` / Codex `thread-writer-locks/<sid>.lock`），
/// 用于在缺少槽位 session_id 元数据时核验进程归属。
pub fn pids_hold_session_lock(pids: &[u32], provider_id: &str, session_id: &str) -> bool {
    let lock_dir = match provider_id {
        "agy" => "/presence/",
        "codex" => "/thread-writer-locks/",
        _ => return false,
    };
    if session_id.is_empty() {
        return false;
    }
    let suffix = format!("{lock_dir}{session_id}.lock");
    list_open_files_for_pids(pids)
        .iter()
        .any(|path| path.ends_with(&suffix))
}

#[cfg(unix)]
fn list_open_files_for_pids(pids: &[u32]) -> Vec<String> {
    if pids.is_empty() {
        return Vec::new();
    }
    let pid_arg = pids
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let lsof_bin =
        resolve_executable_in_env("lsof").unwrap_or_else(|| PathBuf::from("/usr/sbin/lsof"));
    let Ok(out) = Command::new(lsof_bin)
        .args(["-w", "-n", "-Fn", "-p", &pid_arg])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n').map(str::to_string))
        .collect()
}

#[cfg(not(unix))]
fn list_open_files_for_pids(_pids: &[u32]) -> Vec<String> {
    Vec::new()
}

pub(crate) fn find_sqlite3_bin() -> Option<PathBuf> {
    resolve_executable_in_env("sqlite3").or_else(|| {
        let mac_bin = PathBuf::from("/usr/bin/sqlite3");
        mac_bin.is_file().then_some(mac_bin)
    })
}

pub(crate) fn run_sqlite_json_result(db_path: &Path, sql: &str) -> Result<Vec<Value>> {
    match probe_regular_file(db_path) {
        PathFileProbe::File => {}
        PathFileProbe::Missing => bail!("SQLite 数据库文件不存在: {}", db_path.display()),
        PathFileProbe::Inaccessible(reason) => bail!("无法访问 SQLite 数据库: {reason}"),
    }
    let bin = find_sqlite3_bin().context("未检测到 sqlite3 命令")?;
    // WAL 模式库无 -shm/-wal 伴随文件时传 -readonly 会报 SQLITE_CANTOPEN(14)，改用连接级 query_only=ON 保持只读
    let out = Command::new(bin)
        .arg("-cmd")
        .arg(".timeout 1500")
        .arg("-cmd")
        .arg("PRAGMA query_only = ON;")
        .arg("-json")
        .arg(db_path)
        .arg(sql)
        .output()
        .context("执行 sqlite3 失败")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit code {:?}", out.status.code())
        };
        bail!("sqlite3 查询失败: {detail}");
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    let trimmed = txt.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<Value>>(trimmed).context("解析 sqlite3 JSON 输出失败")
}

pub(crate) fn run_sqlite_json(db_path: &Path, sql: &str) -> Option<Vec<Value>> {
    run_sqlite_json_result(db_path, sql).ok()
}

fn run_sqlite_exec(db_path: &Path, sql: &str) -> Result<()> {
    let bin = find_sqlite3_bin().context("未找到 sqlite3 命令")?;
    let out = Command::new(bin)
        .arg("-cmd")
        .arg(".timeout 5000")
        .arg(db_path)
        .arg(sql)
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("sqlite3 更新失败: {}", err.trim());
    }
    Ok(())
}

pub(crate) fn sql_escape(raw: &str) -> String {
    raw.replace('\'', "''")
}

fn read_tail_lines(path: &Path, max_bytes: u64) -> Vec<String> {
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines
}

pub(crate) fn encode_claude_dir(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub(crate) fn is_uuid_like(s: &str) -> bool {
    s.len() >= 32 && s.contains('-') && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 判断文本是否包含 CJK 中文字符
pub fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
        )
    })
}

fn is_meaningless_title_placeholder(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    matches!(
        lower.as_str(),
        "(untitled)"
            | "untitled"
            | "untitled session"
            | "untitled chat"
            | "new chat"
            | "new session"
            | "new conversation"
            | "new thread"
            | "no title"
            | "empty"
            | "-"
            | "..."
    ) || lower.starts_with("new session -")
        || lower.starts_with("new chat -")
}

fn strip_injection_blocks(raw: &str) -> String {
    const TAGS: &[&str] = &[
        "system-reminder",
        "task",
        "environment_context",
        "user_info",
        "rules",
        "agent_transcripts",
        "agent_skills",
    ];
    let mut out = String::new();
    let mut rest = raw;
    loop {
        let mut hit: Option<(usize, usize)> = None;
        for tag in TAGS {
            let open = format!("<{tag}>");
            let Some(pos) = rest.find(&open) else {
                continue;
            };
            let close = format!("</{tag}>");
            let after = pos + open.len();
            let end = rest[after..]
                .find(&close)
                .map(|rel| after + rel + close.len())
                .unwrap_or(rest.len());
            if hit.map(|(at, _)| pos < at).unwrap_or(true) {
                hit = Some((pos, end));
            }
        }
        let Some((pos, end)) = hit else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        rest = &rest[end..];
    }
    out
}

fn is_preamble_user_record(raw: &str) -> bool {
    raw.trim_start().starts_with("# AGENTS.md")
}

fn usable_user_record(raw: &str) -> Option<String> {
    if raw.trim().is_empty() || is_preamble_user_record(raw) {
        return None;
    }
    clean_native_title_candidate(raw)?;
    Some(raw.to_string())
}

fn strip_system_injection_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("[Arbiter 协同身份:") {
        if let Some(end) = rest.find(']') {
            return rest[end + 1..].trim();
        }
        return "";
    }
    if let Some(rest) = trimmed.strip_prefix("[Cron]") {
        return rest.trim();
    }
    trimmed
}

fn is_ignored_native_title_line(stripped: &str) -> bool {
    stripped.is_empty()
        || stripped.starts_with('<')
        || stripped.starts_with("常用命令:")
        || stripped.starts_with("[工作区固定提示词]")
        || stripped.starts_with("Current working directory:")
        || stripped.starts_with("# AGENTS.md")
        || is_meaningless_title_placeholder(stripped)
}

fn tagged_inner(raw: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = raw.find(&open)? + open.len();
    let rest = &raw[start..];
    let end = rest.find(&close).unwrap_or(rest.len());
    let inner = rest[..end].trim();
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_string())
    }
}

fn unwrap_user_request(raw: &str) -> String {
    for tag in ["USER_REQUEST", "user_query"] {
        if let Some(inner) = tagged_inner(raw, tag) {
            return inner;
        }
    }
    raw.to_string()
}

fn clean_native_title_candidate(raw: &str) -> Option<String> {
    let unwrapped = unwrap_user_request(&strip_injection_blocks(raw));
    for raw_line in unwrapped.lines() {
        let stripped = strip_system_injection_prefix(raw_line);
        if is_ignored_native_title_line(stripped) {
            continue;
        }
        let cleaned = clean_title_line(stripped);
        if !cleaned.is_empty() && !is_meaningless_title_placeholder(&cleaned) {
            return Some(cleaned);
        }
    }
    None
}

fn first_user_snippet(raw: &str) -> Option<String> {
    let unwrapped = unwrap_user_request(&strip_injection_blocks(raw));
    for raw_line in unwrapped.lines() {
        let stripped = strip_system_injection_prefix(raw_line);
        if is_ignored_native_title_line(stripped) {
            continue;
        }
        let snippet: String = stripped.chars().take(400).collect();
        if snippet.is_empty() {
            continue;
        }
        return Some(snippet);
    }
    None
}

/// 优胜原生中文摘要保持保护的字符上限（超过则允许进入 AI 短标题提炼）。
const NATIVE_CJK_SUMMARY_CHAR_LIMIT: usize = 10;

/// 统一裁定原生会话的展示标题与 AI 提炼来源。
/// - 显式非空 `custom` 的保护判定（`native_custom_title`）与展示清洗完全解耦：
///   即使 `custom` 被展示清洗过滤为 `None`，仍产出 `native_custom_title = true` 的来源。
/// - 非显式自定义会话以首个含 CJK 的清洗后摘要作为优胜原生摘要，统一决定展示标题、
///   `native_cjk_summary`（仅当优胜展示摘要 `chars().count() <= 10`）与 AI `raw_title`。
pub fn resolve_native_title_and_ai_source(
    custom: Option<&str>,
    summaries: &[&str],
    first_user: Option<&str>,
) -> ResolvedNativeTitle {
    let has_explicit_custom = custom.is_some_and(|s| !s.trim().is_empty());
    let cleaned_custom = custom.and_then(clean_native_title_candidate);

    // 保留每项原始 trimmed 文本与清洗后展示标题，按候选优先级顺序排列。
    let mut cleaned_summaries: Vec<(String, String)> = Vec::new();
    for raw in summaries {
        if let Some(cleaned) = clean_native_title_candidate(raw) {
            cleaned_summaries.push((raw.trim().to_string(), cleaned));
        }
    }
    let winning_cjk = cleaned_summaries
        .iter()
        .find(|(_, cleaned)| contains_cjk(cleaned))
        .cloned();

    let cleaned_first_user = first_user.and_then(clean_native_title_candidate);

    let display_title = if let Some(custom_cleaned) = cleaned_custom.clone() {
        Some(custom_cleaned)
    } else if let Some((_, cleaned)) = winning_cjk.as_ref() {
        Some(cleaned.clone())
    } else if cleaned_first_user.as_ref().is_some_and(|u| contains_cjk(u)) {
        cleaned_first_user.clone()
    } else if let Some((_, cleaned)) = cleaned_summaries.first() {
        Some(cleaned.clone())
    } else {
        cleaned_first_user
    };

    let first_user_snip = first_user.and_then(first_user_snippet);

    let ai_source = if has_explicit_custom {
        let custom_raw = custom
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Some(NativeTitleAiSource {
            raw_title: cleaned_custom.or(custom_raw),
            first_user_snippet: first_user_snip,
            native_cjk_summary: false,
            native_custom_title: true,
        })
    } else {
        let (raw_title, native_cjk_summary) = if let Some((raw, cleaned)) = winning_cjk {
            (Some(raw), cleaned.chars().count() <= NATIVE_CJK_SUMMARY_CHAR_LIMIT)
        } else {
            (cleaned_summaries.first().map(|(raw, _)| raw.clone()), false)
        };
        if raw_title.is_none() && first_user_snip.is_none() {
            None
        } else {
            Some(NativeTitleAiSource {
                raw_title,
                first_user_snippet: first_user_snip,
                native_cjk_summary,
                native_custom_title: false,
            })
        }
    };

    ResolvedNativeTitle {
        display_title,
        ai_source,
    }
}

fn raw_message_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    let arr = content.as_array()?;
    let mut parts = Vec::new();
    for item in arr {
        let text = item
            .get("text")
            .and_then(|v| v.as_str())
            .or_else(|| item.as_str());
        if let Some(text) = text
            && !text.trim().is_empty()
        {
            parts.push(text);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn nonempty_owned(raw: &str) -> Option<String> {
    if raw.trim().is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

/// 零额外 LLM 调用的原生会话中文优先标题择优：
/// 清洗无意义英文占位与 `[Arbiter 协同身份:...]` 系统前缀；
/// 按「显式 `custom` > 含 CJK 的 `summaries` > 含 CJK 的 `first_user` > 其余非空候选」择优
pub fn pick_preferred_native_title(
    custom: Option<&str>,
    summaries: &[&str],
    first_user: Option<&str>,
) -> Option<String> {
    resolve_native_title_and_ai_source(custom, summaries, first_user).display_title
}

fn clean_title_line(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let chars: Vec<char> = first.chars().collect();
    if chars.len() > 64 {
        let head: String = chars.into_iter().take(64).collect();
        format!("{head}…")
    } else {
        first.to_string()
    }
}

/// 生成中文化无标题会话占位名称
pub fn short_id_fallback(sid: &str) -> String {
    let short: String = sid.chars().take(8).collect();
    if short.is_empty() {
        "未命名会话".to_string()
    } else {
        format!("未命名会话 ({short})")
    }
}

fn collect_recent_jsonl(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_recent_jsonl(&p, depth - 1, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            out.push(p);
        }
    }
}

fn codex_rollout_matches_id(path: &Path, sid: &str) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
        name.strip_prefix("rollout-")
            .and_then(|name| name.strip_suffix(".jsonl"))
            .and_then(|name| name.strip_suffix(sid))
            .is_some_and(|prefix| prefix.len() == 20 && prefix.ends_with('-'))
    })
}

fn find_codex_rollout(dir: &Path, sid: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(hit) = find_codex_rollout(&p, sid, depth - 1) {
                return Some(hit);
            }
        } else if codex_rollout_matches_id(&p, sid) {
            return Some(p);
        }
    }
    None
}

fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_relative_ts(ts: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(ts);
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "刚刚".to_string()
    } else if diff < 3600 {
        format!("{}分钟前", diff / 60)
    } else if diff < 86400 {
        format!("{}小时前", diff / 3600)
    } else {
        format!("{}天前", diff / 86400)
    }
}

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn normalize_unix_ts(raw: u64) -> u64 {
    if raw >= 1_000_000_000_000 {
        raw / 1000
    } else {
        raw
    }
}

pub(crate) fn json_ts_secs(v: Option<&Value>) -> u64 {
    let Some(val) = v else {
        return 0;
    };
    if let Some(n) = val.as_i64() {
        return normalize_unix_ts(n.max(0) as u64);
    }
    if let Some(n) = val.as_u64() {
        return normalize_unix_ts(n);
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f > 0.0 {
            return normalize_unix_ts(f as u64);
        }
        return 0;
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if let Ok(n) = trimmed.parse::<u64>() {
            return normalize_unix_ts(n);
        }
        if let Ok(f) = trimmed.parse::<f64>()
            && f.is_finite()
            && f > 0.0
        {
            return normalize_unix_ts(f as u64);
        }
        if let Some(ts) = parse_rfc3339_unix(trimmed) {
            return ts;
        }
    }
    0
}

fn json_ts_f64(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    let raw = if let Some(f) = val.as_f64() {
        f
    } else if let Some(n) = val.as_i64() {
        n as f64
    } else if let Some(n) = val.as_u64() {
        n as f64
    } else if let Some(s) = val.as_str() {
        s.trim().parse::<f64>().ok()?
    } else {
        return None;
    };
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    if raw > 10_000_000_000.0 {
        Some(raw / 1000.0)
    } else {
        Some(raw)
    }
}

fn file_mtime_secs_f64(path: &Path) -> Option<f64> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
}

fn build_scanned_session(
    provider_id: &str,
    provider_name: &str,
    session_id: String,
    title: String,
    cwd: Option<PathBuf>,
    sort_ts: u64,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    ai_title_source: Option<NativeTitleAiSource>,
) -> NativeCliSession {
    let workspace_paths = cwd.iter().cloned().collect::<Vec<_>>();
    let matches_ws = cwd
        .as_deref()
        .is_some_and(|c| matches_strict_workspace(c, workspace_cwd, mounted_repos, root_dir));
    NativeCliSession {
        provider_id: provider_id.to_string(),
        provider_name: provider_name.to_string(),
        session_id,
        title,
        cwd,
        workspace_paths,
        updated_label: format_relative_ts(sort_ts),
        sort_ts,
        matches_workspace: matches_ws,
        ai_title_source,
    }
}

struct PiSessionDirs {
    provider_override: bool,
    flat: Option<PathBuf>,
    grouped: PathBuf,
    files: Vec<PathBuf>,
    error: Option<String>,
}

// 仅枚举一层，目录和文件均不跟随符号链接。保留遍历错误，仍允许后续目录命中。
fn pi_entries(dir: &Path, groups: bool, error: &mut Option<String>) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                *error = Some(format!("读取 Pi 会话目录 {} 失败: {err}", dir.display()));
            }
            return Vec::new();
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        let (path, kind) = match entry.and_then(|e| Ok((e.path(), e.file_type()?))) {
            Ok(pair) => pair,
            Err(err) => {
                *error = Some(format!("读取 Pi 会话目录项 {} 失败: {err}", dir.display()));
                continue;
            }
        };
        if groups {
            if kind.is_dir()
                && path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with("--") && s.ends_with("--") && s.len() >= 4)
            {
                paths.push(path);
            }
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            paths.push(path);
        }
    }
    // read_dir 顺序不稳定；同一优先级的重复 ID 固定取路径字典序最小的有效文件。
    paths.sort_unstable();
    paths
}

fn resolve_pi_sessions_dirs() -> Result<PiSessionDirs> {
    let home = user_home_dir()
        .filter(|p| p.is_absolute())
        .context("无法定位用户主目录")?;
    let expand = |value: &str| {
        let path = Path::new(value.trim());
        if let Ok(rest) = path.strip_prefix("~") {
            Some(home.join(rest))
        } else {
            path.is_absolute().then(|| path.to_path_buf())
        }
    };
    // 与 PTY 环境合并顺序一致：Provider 覆盖登录 Shell，最后继承宿主环境。
    let [agent_dir, session_dir] = crate::provider::PI_DIRECTORY_ENV.read().unwrap().clone();
    let mut shell = crate::provider::collect_shell_env();
    let mut provider_override = false;
    let mut env_dir = |key: &str, configured: Option<String>| {
        let inherited = shell.remove(key).or_else(|| std::env::var(key).ok());
        provider_override |= configured.is_some() && configured != inherited;
        configured.or(inherited).as_deref().and_then(expand)
    };
    let agent = env_dir("PI_CODING_AGENT_DIR", agent_dir).unwrap_or_else(|| home.join(".pi/agent"));
    let settings = agent.join("settings.json");
    let mut error = None;
    let configured = match fs::read(&settings) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => v["sessionDir"].as_str().and_then(expand),
            Err(err) => {
                error = Some(format!("解析 Pi 设置 {} 失败: {err}", settings.display()));
                None
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            error = Some(format!("读取 Pi 设置 {} 失败: {err}", settings.display()));
            None
        }
    };
    // 不对不可访问路径做词法折叠，避免绕过出错的路径分量后访问另一个目录。
    let resolve = |dir: PathBuf| dir.canonicalize().unwrap_or(dir);
    let grouped = resolve(agent.join("sessions"));
    let session_dir = env_dir("PI_CODING_AGENT_SESSION_DIR", session_dir);
    let mut dirs: Vec<_> = [session_dir, configured]
        .into_iter()
        .flatten()
        .map(resolve)
        .collect();
    let flat = dirs.first().cloned();
    dirs.extend(pi_entries(&grouped, true, &mut error));
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for dir in dirs {
        if seen.insert(dir.clone()) {
            files.extend(pi_entries(&dir, false, &mut error));
        }
    }
    Ok(PiSessionDirs {
        provider_override,
        flat,
        grouped,
        files,
        error,
    })
}

// Pi 1.10 的 findById 限制头部扫描字节数；按路径打开时可回退到完整加载。
const PI_HEADER_SCAN_BYTES: usize = 1024 * 1024;

enum PiHeaderId {
    Searchable,
    PathOnly,
    Invalid,
}

struct PiSessionFile {
    path: PathBuf,
    sid: String,
    header_id: PiHeaderId,
    cwd: Option<PathBuf>,
    timestamp: u64,
    title: ResolvedNativeTitle,
}

// path 只能来自已规范化根下的直接目录项。再次解析不得改变路径（包括分组目录）。
fn verify_pi_session_path(path: &Path) -> Result<()> {
    if path.extension().is_none_or(|ext| ext != "jsonl")
        || !path.symlink_metadata()?.is_file()
        || path.canonicalize()? != path
    {
        bail!("Pi 会话路径不在预期存储目录内: {}", path.display());
    }
    Ok(())
}

fn read_pi_session(
    path: &Path,
    wanted: Option<&str>,
    with_title: bool,
) -> Result<Option<PiSessionFile>> {
    verify_pi_session_path(path)?;
    let mut lines = BufReader::new(fs::File::open(path)?).split(b'\n');
    let Some(line) = lines.next().transpose()? else {
        return Ok(None);
    };
    let Ok(header) = serde_json::from_slice::<Value>(&line) else {
        return Ok(None);
    };
    if header["type"] != "session" {
        return Ok(None);
    }
    let sid = match &header["id"] {
        Value::String(id) if !id.trim().is_empty() => Some(id.trim()),
        Value::Null | Value::String(_) => path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.rsplit_once('_'))
            .map(|(_, id)| id)
            .filter(|id| uuid::Uuid::try_parse(id).is_ok()),
        _ => None,
    };
    let Some(sid) = sid.filter(|id| is_safe_native_session_id(id)) else {
        return Ok(None);
    };
    // 文件名不能覆盖 header.id；按 ID 查询时其余文件只读首行。
    if wanted.is_some_and(|id| id != sid) {
        return Ok(None);
    }
    let mut name = None;
    let mut first_user = None;
    let mut has_message = false;
    for line in lines {
        let Ok(mut event) = serde_json::from_slice::<Value>(&line?) else {
            continue;
        };
        match event["type"].as_str() {
            Some("session_info") if with_title => {
                if let Some(title) = event["name"].as_str().map(str::trim).and_then(nonempty_str) {
                    name = Some(title.to_owned());
                }
            }
            Some("message") => {
                let message = &event["message"];
                let Some(role @ ("user" | "assistant")) = message["role"].as_str() else {
                    continue;
                };
                has_message = true;
                if !with_title {
                    break;
                }
                if role == "user" && first_user.is_none() {
                    let content = &mut event["message"]["content"];
                    if let Some(blocks) = content.as_array_mut() {
                        blocks.retain(|b| b["type"] == "text");
                    }
                    first_user = raw_message_text(content);
                }
            }
            _ => {}
        }
    }
    if !has_message {
        return Ok(None);
    }
    Ok(Some(PiSessionFile {
        path: path.to_path_buf(),
        sid: sid.to_owned(),
        // 有消息的文件首行必有换行符，Pi 的扫描上限包含该字节。
        header_id: match header["id"].as_str() {
            Some(raw) if raw == sid && line.len() < PI_HEADER_SCAN_BYTES => PiHeaderId::Searchable,
            Some(_) => PiHeaderId::PathOnly,
            None => PiHeaderId::Invalid,
        },
        cwd: header["cwd"]
            .as_str()
            .and_then(nonempty_str)
            .map(PathBuf::from),
        timestamp: json_ts_secs(header.get("timestamp")),
        title: resolve_native_title_and_ai_source(name.as_deref(), &[], first_user.as_deref()),
    }))
}

impl PiSessionDirs {
    fn locate_pi_session_file(&self, sid: &str, with_title: bool) -> Result<Option<PiSessionFile>> {
        let mut error = self.error.clone();
        for path in &self.files {
            match read_pi_session(path, Some(sid), with_title) {
                Ok(Some(file)) => return Ok(Some(file)),
                Ok(None) => {}
                Err(err) => error = Some(format!("读取 Pi 会话 {} 失败: {err:#}", path.display())),
            }
        }
        if let Some(reason) = error {
            bail!("{reason}");
        }
        Ok(None)
    }

    fn resume_file(&self, sid: &str) -> Result<PiSessionFile> {
        let file = self.locate_pi_session_file(sid, false)?.with_context(|| {
            format!("未找到 Pi 会话 {sid} 的有效原文件，恢复要求会话头 id 为字符串")
        })?;
        if matches!(file.header_id, PiHeaderId::Invalid) {
            bail!(
                "Pi 会话头 id 缺失或不是字符串，无法恢复: {}",
                file.path.display()
            );
        }
        Ok(file)
    }
}

fn check_pi_session_exists(sid: &str) -> NativeSessionExistence {
    match resolve_pi_sessions_dirs().and_then(|dirs| dirs.locate_pi_session_file(sid, false)) {
        Ok(Some(_)) => NativeSessionExistence::Exists,
        Ok(None) => NativeSessionExistence::NotFound,
        Err(err) => NativeSessionExistence::Unknown(format!("{err:#}")),
    }
}

impl PiSessionFile {
    // 仅恢复时检查同目录。Pi 会跟随链接，也可能命中没有消息、首行损坏或名为 .jsonl 的文件。
    fn has_competing_header(&self, parent: &Path) -> std::io::Result<bool> {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            if !entry.file_name().as_encoded_bytes().ends_with(b".jsonl")
                || entry.path() == self.path
            {
                continue;
            }
            // 不跟随链接探查存储边界外的内容，也不打开特殊文件。
            if !entry.file_type()?.is_file() {
                return Ok(true);
            }
            let file = fs::File::open(entry.path())?;
            let mut reader = BufReader::new(file.take(PI_HEADER_SCAN_BYTES as u64 + 1));
            let mut line = Vec::new();
            let mut scanned = 0;
            loop {
                line.clear();
                let n = reader.read_until(b'\n', &mut line)?;
                scanned += n;
                if n == 0 || scanned > PI_HEADER_SCAN_BYTES {
                    break;
                }
                // readSessionHeader 跳过空行、坏行和 JSON.parse 得到的假值。
                let text = String::from_utf8_lossy(&line);
                let Ok(header) = serde_json::from_str::<Value>(&text) else {
                    // JSON.parse 可接受超过 serde_json 嵌套深度限制的对象。
                    if text.trim_start().starts_with('{') {
                        return Ok(true);
                    }
                    continue;
                };
                if header.is_null()
                    || header == false
                    || header == ""
                    || header.as_f64() == Some(0.0)
                {
                    continue;
                }
                if header["type"] == "session" && header["id"].as_str() == Some(self.sid.as_str()) {
                    return Ok(true);
                }
                break;
            }
        }
        Ok(false)
    }

    fn validated_cwd(&self) -> Result<&Path> {
        let cwd = self.cwd.as_deref().context("Pi 会话缺少原工作目录")?;
        if !cwd.is_absolute() {
            bail!("Pi 会话原工作目录不是绝对路径: {}", cwd.display());
        }
        let meta = cwd
            .metadata()
            .with_context(|| format!("无法访问 Pi 会话原工作目录: {}", cwd.display()))?;
        if !meta.is_dir() {
            bail!("Pi 会话原工作目录无效: {}", cwd.display());
        }
        Ok(cwd)
    }
}

/// 返回权威会话文件中的原始 cwd，由调用方校验工作区归属后用于恢复。
pub fn pi_session_cwd(sid: &str) -> Result<PathBuf> {
    let file = resolve_pi_sessions_dirs()?.resume_file(sid)?;
    Ok(file.validated_cwd()?.to_path_buf())
}

pub(crate) fn pi_resume_target(
    sid: &str,
    cwd: &Path,
    shell: bool,
) -> Result<(String, Option<PathBuf>)> {
    // Pi 1.10 将含路径分隔符或以 .jsonl 结尾的 --session 值直接当作路径。
    if !is_safe_native_session_id(sid) {
        bail!("无效的 Pi 会话 ID: {sid}");
    }
    let dirs = resolve_pi_sessions_dirs()?;
    // 精确匹配失败时 Pi 还会按前缀查找，缺失原文件时必须在启动前拦截。
    let file = dirs.resume_file(sid)?;
    if file.validated_cwd()? != cwd {
        bail!("Pi 会话 {sid} 的原工作目录与恢复目录不一致");
    }
    // process.cwd() 会解析符号链接，Pi 的平铺目录查找却按路径字符串匹配 header.cwd。
    let process_cwd = arbiter_workspace::canonicalize_clean(cwd)?;
    let parent = file.path.parent().context("Pi 会话文件缺少父目录")?;
    let session = if sid.ends_with(".jsonl")
        || process_cwd != cwd
        || matches!(file.header_id, PiHeaderId::PathOnly)
        // 同目录读取出错时也不让 Pi 猜测文件。
        || file.has_competing_header(parent).unwrap_or(true)
    {
        file.path
            .to_str()
            .context("Pi 会话路径不是 UTF-8")?
            .to_owned()
    } else {
        sid.to_owned()
    };
    // 同目录排查期间原文件可能已被移除或替换为链接。
    verify_pi_session_path(&file.path)?;
    let active = dirs.flat.unwrap_or_else(|| {
        let encoded = process_cwd
            .to_string_lossy()
            .trim_start_matches(['/', '\\'])
            .replace(['/', '\\', ':'], "-");
        dirs.grouped.join(format!("--{encoded}--"))
    });
    // 复制出的 Shell 命令不携带 Provider 的环境变量。
    let dir = (parent != active || (shell && dirs.provider_override)).then(|| parent.to_path_buf());
    Ok((session, dir))
}

fn scan_pi_sessions(
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    let Ok(dirs) = resolve_pi_sessions_dirs() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in dirs.files {
        let Ok(Some(file)) = read_pi_session(&path, None, true) else {
            continue;
        };
        if !seen.insert(file.sid.clone()) {
            continue;
        }
        let title = file
            .title
            .display_title
            .unwrap_or_else(|| short_id_fallback(&file.sid));
        out.push(build_scanned_session(
            "pi",
            "Pi Coding Agent",
            file.sid,
            title,
            file.cwd,
            file_mtime_secs(&path).max(file.timestamp),
            workspace_cwd,
            mounted_repos,
            root_dir,
            file.title.ai_source,
        ));
    }
    out
}

// collect_descendant_pids 首项是 PTY 主进程。工具子进程可能只是在读其他会话。
fn pi_process_evidence(pids: &[u32]) -> (HashSet<String>, Vec<String>) {
    let Some(pid) = pids.first() else {
        return Default::default();
    };
    #[cfg(target_os = "linux")]
    let args = fs::read_to_string(format!("/proc/{pid}/cmdline")).map(|line| {
        line.split_terminator('\0')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    #[cfg(not(target_os = "linux"))]
    let args = Command::new("/bin/ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let Ok(args) = args else {
        return Default::default();
    };
    let executable = args.first().and_then(|arg| Path::new(arg).file_name());
    let is_pi = executable.is_some_and(|name| name == "pi")
        || (executable.is_some_and(|name| name == "node")
            && args.get(1).is_some_and(|script| {
                Path::new(script)
                    .file_name()
                    .is_some_and(|name| name == "pi")
                    || script.ends_with("/pi-coding-agent/dist/cli.js")
            }));
    if !is_pi {
        return Default::default();
    }
    let mut values = HashSet::new();
    let mut args = args
        .iter()
        .map(String::as_str)
        .skip(1)
        .take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        let value = match arg {
            "--session" | "--session-id" => args.next(),
            _ => arg
                .strip_prefix("--session=")
                .or_else(|| arg.strip_prefix("--session-id=")),
        };
        if let Some(value) = value {
            values.insert(value.to_owned());
        }
    }
    (values, list_open_files_for_pids(std::slice::from_ref(pid)))
}

/// 末项标记进程强证据，供 Hub 在锁内复核同目录未绑定终端冲突。
pub fn detect_pi_session(
    pids: &[u32],
    cwd: &Path,
    spawned_floor_ms: u64,
    pi_dir_fallback_blocked: bool,
    has_same_cwd_unbound_peer: bool,
    exclude_ids: &HashSet<String>,
) -> Option<(String, Option<String>, bool)> {
    let (mut ids, handles) = pi_process_evidence(pids);
    let mut opened: HashSet<_> = handles
        .into_iter()
        .filter(|p| p.ends_with(".jsonl"))
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();
    let allow_fallback = !pi_dir_fallback_blocked && !has_same_cwd_unbound_peer;
    if !allow_fallback && ids.is_empty() && opened.is_empty() {
        return None;
    }
    let dirs = resolve_pi_sessions_dirs().ok()?;
    let cwd = normalize_compare_path(cwd);
    // --session 也接受文件路径。只信任扫描范围内的文件，且句柄与命令行不得互相冲突。
    let mut expected = None;
    for value in ids.iter().filter(|v| v.ends_with(".jsonl")) {
        let path = cwd.join(value).canonicalize().ok()?;
        if !dirs.files.contains(&path) {
            return None;
        }
        opened.insert(path);
    }
    ids.retain(|id| !id.ends_with(".jsonl"));
    for path in dirs.files.iter().filter(|p| opened.contains(*p)) {
        let file = read_pi_session(path, None, false).ok()??;
        if expected.replace(path).is_some() {
            return None;
        }
        ids.insert(file.sid);
    }
    let strong = !ids.is_empty();
    if !strong {
        if !allow_fallback || dirs.error.is_some() {
            return None;
        }
        for path in &dirs.files {
            let meta = path.metadata().ok()?;
            let time = meta.modified().or_else(|_| meta.created()).ok()?;
            if time.duration_since(UNIX_EPOCH).ok()?.as_millis() < u128::from(spawned_floor_ms) {
                continue;
            }
            let Some(file) = read_pi_session(path, None, false).ok()? else {
                continue;
            };
            if exclude_ids.contains(&file.sid)
                || file.cwd.as_deref().map(normalize_compare_path).as_ref() != Some(&cwd)
            {
                continue;
            }
            if expected.replace(path).is_some() {
                return None;
            }
            ids.insert(file.sid);
        }
    }
    if ids.len() != 1 {
        return None;
    }
    let sid = ids.into_iter().next()?;
    if exclude_ids.contains(&sid) {
        return None;
    }
    let file = dirs.locate_pi_session_file(&sid, true).ok()??;
    if expected.is_some_and(|path| *path != file.path)
        || normalize_compare_path(file.cwd.as_deref()?) != cwd
    {
        return None;
    }
    Some((sid, file.title.display_title, strong))
}

fn decode_percent_path(raw: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%'
            && i + 2 < src.len()
            && let Ok(hex) = std::str::from_utf8(&src[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            bytes.push(val);
            i += 3;
            continue;
        }
        bytes.push(src[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed = decoded.trim();
    if trimmed.starts_with('/') || trimmed.contains(":\\") {
        Some(PathBuf::from(trimmed))
    } else {
        None
    }
}

fn grok_sessions_root(home: &Path) -> PathBuf {
    let base = std::env::var_os("GROK_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".grok"));
    base.join("sessions")
}

fn read_grok_group_cwd(group_dir: &Path) -> Option<PathBuf> {
    if let Ok(raw) = fs::read_to_string(group_dir.join(".cwd")) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    group_dir
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(decode_percent_path)
}

fn read_grok_summary_meta(
    dir: &Path,
) -> (
    Option<String>,
    Option<PathBuf>,
    u64,
    Option<NativeTitleAiSource>,
) {
    let summary_path = dir.join("summary.json");
    let group_cwd = dir.parent().and_then(read_grok_group_cwd);
    let mut ts = file_mtime_secs(&summary_path).max(file_mtime_secs(&dir.join("updates.jsonl")));
    let mut title = None;
    let mut cwd = group_cwd;
    let mut ai_title_source = None;

    if let Ok(raw) = fs::read_to_string(&summary_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let summaries: Vec<&str> = ["title", "summary", "last_turn_summary"]
            .into_iter()
            .filter_map(|k| val.get(k).and_then(|v| v.as_str()))
            .collect();
        let first_user = val
            .get("first_user_message")
            .and_then(|v| v.as_str())
            .and_then(nonempty_str);
        let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user);
        title = resolved.display_title;
        ai_title_source = resolved.ai_source;
        if cwd.is_none()
            && let Some(c) = val
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            cwd = Some(PathBuf::from(c));
        }
        let parsed_ts = json_ts_secs(
            val.get("updated_at")
                .or_else(|| val.get("updatedAt"))
                .or_else(|| val.get("created_at")),
        );
        if parsed_ts > 0 {
            ts = parsed_ts;
        }
    }
    (title, cwd, ts, ai_title_source)
}

fn find_grok_session_dir(home: &Path, sid: &str) -> Option<PathBuf> {
    let groups = fs::read_dir(grok_sessions_root(home)).ok()?;
    for group in groups.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let candidate = gp.join(sid);
        if candidate.is_dir()
            && (candidate.join("summary.json").is_file()
                || candidate.join("updates.jsonl").is_file()
                || candidate.join("chat_history.jsonl").is_file())
        {
            return Some(candidate);
        }
    }
    None
}

fn scan_grok_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    let mut out = Vec::new();
    let Ok(groups) = fs::read_dir(grok_sessions_root(home)) else {
        return out;
    };
    for group in groups.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let Ok(sessions) = fs::read_dir(&gp) else {
            continue;
        };
        for sess in sessions.flatten() {
            let sp = sess.path();
            if !sp.is_dir() {
                continue;
            }
            if !sp.join("summary.json").is_file() && !sp.join("updates.jsonl").is_file() {
                continue;
            }
            let Some(sid) = sp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let (title_opt, cwd, sort_ts, ai_title_source) = read_grok_summary_meta(&sp);
            let title = title_opt.unwrap_or_else(|| short_id_fallback(sid));
            out.push(build_scanned_session(
                "grok",
                "Grok Build",
                sid.to_string(),
                title,
                cwd,
                sort_ts,
                workspace_cwd,
                mounted_repos,
                root_dir,
                ai_title_source,
            ));
        }
    }
    out
}

fn detect_grok_session(
    home: &Path,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let sess_root = grok_sessions_root(home);
    let root_prefix = format!("{}/", normalize_clean_path(&sess_root).to_string_lossy());
    for p in list_open_files_for_pids(pids) {
        if let Some(rest) = p.strip_prefix(&root_prefix) {
            let mut parts = rest.split('/');
            let _group = parts.next();
            if let Some(sid) = parts.next()
                && !sid.is_empty()
                && !sid.starts_with('.')
                && !exclude_ids.contains(sid)
            {
                return Some(sid.to_string());
            }
        }
    }
    let term_clean = normalize_clean_path(term_cwd);
    let min_ts = spawned_unix.saturating_sub(5);
    let mut best: Option<(u64, String)> = None;
    for group in fs::read_dir(sess_root).ok()?.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        if let Some(c) = read_grok_group_cwd(&gp)
            && normalize_clean_path(&c) != term_clean
        {
            continue;
        }
        let Ok(entries) = fs::read_dir(&gp) else {
            continue;
        };
        for sess in entries.flatten() {
            let sp = sess.path();
            if !sp.is_dir() {
                continue;
            }
            let Some(sid) = sp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if exclude_ids.contains(sid) {
                continue;
            }
            let (_, _, ts, _) = read_grok_summary_meta(&sp);
            if ts >= min_ts && best.as_ref().is_none_or(|(b_ts, _)| ts > *b_ts) {
                best = Some((ts, sid.to_string()));
            }
        }
    }
    best.map(|(_, sid)| sid)
}

fn query_grok_title(home: &Path, sid: &str) -> Option<String> {
    query_grok_title_and_source(home, sid).and_then(|(title, _)| title)
}

fn query_grok_title_and_source(
    home: &Path,
    sid: &str,
) -> Option<(Option<String>, Option<NativeTitleAiSource>)> {
    let dir = find_grok_session_dir(home, sid)?;
    let (title, _, _, source) = read_grok_summary_meta(&dir);
    Some((title, source))
}

fn read_cursor_chat_meta(
    dir: &Path,
) -> Option<(
    Option<String>,
    Option<PathBuf>,
    u64,
    bool,
    Option<NativeTitleAiSource>,
)> {
    let meta_path = dir.join("meta.json");
    let meta_val = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    let store_db = dir.join("store.db");
    if meta_val.is_none() && !store_db.is_file() {
        return None;
    }
    let meta_first_user = meta_val
        .as_ref()
        .and_then(|v| v.get("firstUserMessage"))
        .and_then(|v| v.as_str())
        .and_then(nonempty_owned);
    let need_store = meta_val.is_none()
        || meta_first_user
            .as_ref()
            .map(|s| !contains_cjk(s))
            .unwrap_or(true);
    let store = if need_store {
        read_cursor_store_hints(dir)
    } else {
        None
    };
    let cwd = meta_val.as_ref().and_then(|val| {
        val.get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    });
    let has_conv = meta_val
        .as_ref()
        .and_then(|v| v.get("hasConversation"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let store_name = store.as_ref().and_then(|(name, _, _)| name.as_deref());
    let candidates = [
        meta_val
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str()),
        store_name,
        meta_val
            .as_ref()
            .and_then(|v| v.get("title"))
            .and_then(|v| v.as_str()),
        meta_val
            .as_ref()
            .and_then(|v| v.get("summary"))
            .and_then(|v| v.as_str()),
    ];
    let mut summaries_owned = Vec::new();
    for candidate in candidates {
        let Some(s) = candidate.and_then(nonempty_str) else {
            continue;
        };
        if !summaries_owned.iter().any(|e| e == s) {
            summaries_owned.push(s.to_string());
        }
    }
    let store_user = store.as_ref().and_then(|(_, _, user)| user.clone());
    let first_user = if meta_first_user.as_ref().is_some_and(|s| contains_cjk(s)) {
        meta_first_user
    } else {
        store_user.or(meta_first_user)
    };
    let summary_refs: Vec<&str> = summaries_owned.iter().map(String::as_str).collect();
    let resolved = resolve_native_title_and_ai_source(None, &summary_refs, first_user.as_deref());
    let title = resolved.display_title;
    let source = resolved.ai_source;
    let ts = meta_val
        .as_ref()
        .map(|val| {
            json_ts_secs(
                val.get("updatedAtMs")
                    .or_else(|| val.get("createdAtMs"))
                    .or_else(|| val.get("updated_at")),
            )
        })
        .unwrap_or(0);
    let store_ts = store.as_ref().map(|(_, created, _)| *created).unwrap_or(0);
    let sort_ts = if ts > 0 {
        ts
    } else if store_ts > 0 {
        store_ts
    } else if meta_path.is_file() {
        file_mtime_secs(&meta_path)
    } else {
        file_mtime_secs(&store_db)
    };
    Some((title, cwd, sort_ts, has_conv, source))
}

fn read_cursor_store_hints(dir: &Path) -> Option<(Option<String>, u64, Option<String>)> {
    let db = dir.join("store.db");
    if !db.is_file() {
        return None;
    }
    let mut name = None;
    let mut created_at = 0;
    if let Some(rows) = run_sqlite_json(&db, "SELECT value FROM meta WHERE key = '0' LIMIT 1;")
        && let Some(raw) = rows.first().and_then(|r| r.get("value")).and_then(|v| v.as_str())
        && let Some(text) = decode_hex_utf8(raw).or_else(|| {
            let trimmed = raw.trim();
            trimmed.starts_with('{').then(|| trimmed.to_string())
        })
        && let Ok(val) = serde_json::from_str::<Value>(&text)
    {
        name = val.get("name").and_then(|v| v.as_str()).and_then(nonempty_owned);
        created_at = json_ts_secs(val.get("createdAt"));
    }
    let first_user = read_cursor_store_first_user(&db);
    if name.is_none() && created_at == 0 && first_user.is_none() {
        return None;
    }
    Some((name, created_at, first_user))
}

fn read_cursor_store_first_user(db: &Path) -> Option<String> {
    let rows = run_sqlite_json(
        db,
        "SELECT CAST(data AS TEXT) AS data FROM blobs WHERE json_valid(data) AND json_extract(data, '$.role') = 'user' ORDER BY rowid;",
    )?;
    for row in rows {
        let Some(data) = row.get("data").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(text) = cursor_user_text_from_blob_json(data) else {
            continue;
        };
        if let Some(usable) = usable_user_record(&text) {
            return Some(usable);
        }
    }
    None
}

fn cursor_user_text_from_blob_json(raw: &str) -> Option<String> {
    let val: Value = serde_json::from_str(raw).ok()?;
    if val.get("role").and_then(|v| v.as_str()) != Some("user") {
        return None;
    }
    let text = raw_message_text(val.get("content")?)?;
    if let Some(inner) = tagged_inner(&text, "user_query").or_else(|| tagged_inner(&text, "USER_REQUEST"))
    {
        return Some(inner);
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("<user_info>")
        || trimmed.starts_with("<rules>")
        || trimmed.starts_with("<agent_transcripts>")
    {
        return None;
    }
    Some(text)
}

fn decode_hex_utf8(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() < 2 || s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    let src = s.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let hex = std::str::from_utf8(&src[i..i + 2]).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        i += 2;
    }
    String::from_utf8(bytes).ok()
}

fn find_cursor_session_dir(home: &Path, sid: &str) -> Option<PathBuf> {
    let root = home.join(".cursor").join("chats");
    for group in fs::read_dir(&root).ok()?.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let sp = gp.join(sid);
        if sp.is_dir() && (sp.join("meta.json").is_file() || sp.join("store.db").is_file()) {
            return Some(sp);
        }
    }
    None
}

fn scan_cursor_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    let mut out = Vec::new();
    let Ok(groups) = fs::read_dir(home.join(".cursor").join("chats")) else {
        return out;
    };
    for group in groups.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let Ok(sessions) = fs::read_dir(&gp) else {
            continue;
        };
        for sess in sessions.flatten() {
            let sp = sess.path();
            if !sp.is_dir() {
                continue;
            }
            let Some(sid) = sp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some((title_opt, cwd, sort_ts, has_conv, ai_title_source)) = read_cursor_chat_meta(&sp) else {
                continue;
            };
            if !has_conv && !sp.join("store.db").is_file() {
                continue;
            }
            let title = title_opt.unwrap_or_else(|| short_id_fallback(sid));
            out.push(build_scanned_session(
                "cursor-agent",
                "Cursor Agent",
                sid.to_string(),
                title,
                cwd,
                sort_ts,
                workspace_cwd,
                mounted_repos,
                root_dir,
                ai_title_source,
            ));
        }
    }
    out
}

fn detect_cursor_session(
    home: &Path,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let root = home.join(".cursor").join("chats");
    for p in list_open_files_for_pids(pids) {
        if let Some(rest) = p.split("/.cursor/chats/").nth(1) {
            let mut parts = rest.split('/');
            let _hash = parts.next();
            if let Some(sid) = parts.next()
                && !sid.is_empty()
                && !exclude_ids.contains(sid)
            {
                return Some(sid.to_string());
            }
        }
    }
    let term_clean = normalize_clean_path(term_cwd);
    let min_ts = spawned_unix.saturating_sub(5);
    let mut best: Option<(u64, String)> = None;
    for group in fs::read_dir(root).ok()?.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let Ok(sessions) = fs::read_dir(&gp) else {
            continue;
        };
        for sess in sessions.flatten() {
            let sp = sess.path();
            let Some(sid) = sp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !sp.is_dir() || exclude_ids.contains(sid) {
                continue;
            }
            let Some((_, cwd, ts, _, _)) = read_cursor_chat_meta(&sp) else {
                continue;
            };
            if cwd.as_deref().map(normalize_clean_path).as_ref() == Some(&term_clean)
                && ts >= min_ts
                && best.as_ref().is_none_or(|(b_ts, _)| ts > *b_ts)
            {
                best = Some((ts, sid.to_string()));
            }
        }
    }
    best.map(|(_, sid)| sid)
}

fn query_cursor_title(home: &Path, sid: &str) -> Option<String> {
    query_cursor_title_and_source(home, sid).and_then(|(title, _)| title)
}

fn query_cursor_title_and_source(
    home: &Path,
    sid: &str,
) -> Option<(Option<String>, Option<NativeTitleAiSource>)> {
    let dir = find_cursor_session_dir(home, sid)?;
    let (title, _, _, _, source) = read_cursor_chat_meta(&dir)?;
    Some((title, source))
}

pub(crate) fn opencode_db_path(home: &Path) -> PathBuf {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local").join("share"));
    data_home.join("opencode").join("opencode.db")
}

fn scan_opencode_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        return Vec::new();
    }
    let Some(rows) = run_sqlite_json(
        &db_path,
        &format!("SELECT id, directory, title, time_updated FROM session ORDER BY time_updated DESC{};", scan_limit(full)),
    ) else {
        return Vec::new();
    };
    let first_users = load_opencode_first_users(&db_path);
    let mut out = Vec::new();
    for row in rows {
        let Some(sid) = row.get("id").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let cwd = row
            .get("directory")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let raw_title = row.get("title").and_then(|v| v.as_str());
        let summaries: Vec<&str> = raw_title.into_iter().collect();
        let first_user = first_users.get(sid).map(String::as_str);
        let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user);
        let title = resolved
            .display_title
            .unwrap_or_else(|| short_id_fallback(sid));
        let ai_title_source = resolved.ai_source;
        let sort_ts = json_ts_secs(row.get("time_updated"));
        out.push(build_scanned_session(
            "opencode",
            "OpenCode",
            sid.to_string(),
            title,
            cwd,
            sort_ts,
            workspace_cwd,
            mounted_repos,
            root_dir,
            ai_title_source,
        ));
    }
    out
}

fn scan_limit(full: bool) -> &'static str {
    if full { "" } else { " LIMIT 300" }
}

fn detect_opencode_session(
    home: &Path,
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        return None;
    }
    let cwd_str = sql_escape(&normalize_clean_path(term_cwd).to_string_lossy());
    let rows = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT id, time_updated FROM session WHERE directory = '{cwd_str}' ORDER BY time_updated DESC LIMIT 15;"
        ),
    )?;
    let min_ts = spawned_unix.saturating_sub(5);
    for row in rows {
        if let Some(id) = row.get("id").and_then(|v| v.as_str())
            && !exclude_ids.contains(id)
            && json_ts_secs(row.get("time_updated")) >= min_ts
        {
            return Some(id.to_string());
        }
    }
    None
}

fn query_opencode_title(home: &Path, sid: &str) -> Option<String> {
    query_opencode_title_and_source(home, sid).0
}

fn query_opencode_title_and_source(
    home: &Path,
    sid: &str,
) -> (Option<String>, Option<NativeTitleAiSource>) {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        return (None, None);
    }
    let Some(rows) = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT title FROM session WHERE id = '{}' LIMIT 1;",
            sql_escape(sid)
        ),
    ) else {
        return (None, None);
    };
    let raw_title = rows
        .first()
        .and_then(|r| r.get("title"))
        .and_then(|v| v.as_str());
    let summaries: Vec<&str> = raw_title.into_iter().collect();
    let first_user = query_opencode_first_user(&db_path, sid);
    let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user.as_deref());
    (resolved.display_title, resolved.ai_source)
}

fn load_opencode_first_users(db_path: &Path) -> HashMap<String, String> {
    let Some(rows) = run_sqlite_json(
        db_path,
        "SELECT m.session_id AS session_id, p.data AS data          FROM message m          JOIN part p ON p.message_id = m.id          WHERE json_extract(m.data, '$.role') = 'user'            AND m.id IN (              SELECT id FROM (                SELECT id, ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY time_created ASC) AS rn                FROM message WHERE json_extract(data, '$.role') = 'user'              ) WHERE rn = 1            )          ORDER BY m.session_id, p.time_created ASC;",
    ) else {
        return HashMap::new();
    };
    let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let Some(sid) = row.get("session_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(data) = row.get("data").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(text) = opencode_part_text(data) else {
            continue;
        };
        grouped.entry(sid.to_string()).or_default().push(text);
    }
    grouped
        .into_iter()
        .map(|(sid, parts)| (sid, parts.join("\n")))
        .collect()
}

fn query_opencode_first_user(db_path: &Path, sid: &str) -> Option<String> {
    let escaped = sql_escape(sid);
    let rows = run_sqlite_json(
        db_path,
        &format!(
            "SELECT p.data AS data FROM part p              JOIN message m ON m.id = p.message_id              WHERE m.session_id = '{escaped}'                AND json_extract(m.data, '$.role') = 'user'                AND m.id = (                  SELECT id FROM message                  WHERE session_id = '{escaped}' AND json_extract(data, '$.role') = 'user'                  ORDER BY time_created ASC LIMIT 1                )              ORDER BY p.time_created ASC;"
        ),
    )?;
    let mut parts = Vec::new();
    for row in rows {
        let Some(data) = row.get("data").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(text) = opencode_part_text(data) {
            parts.push(text);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn opencode_part_text(data: &str) -> Option<String> {
    let val: Value = serde_json::from_str(data).ok()?;
    if val.get("type").and_then(|v| v.as_str()) != Some("text") {
        return None;
    }
    val.get("text").and_then(|v| v.as_str()).and_then(nonempty_owned)
}

fn check_opencode_session_exists(home: &Path, sid: &str) -> NativeSessionExistence {
    let db_path = opencode_db_path(home);
    match probe_regular_file(&db_path) {
        PathFileProbe::Missing => return NativeSessionExistence::NotFound,
        PathFileProbe::Inaccessible(reason) => {
            return NativeSessionExistence::Unknown(format!(
                "无法访问 OpenCode 会话数据库: {reason}"
            ));
        }
        PathFileProbe::File => {}
    }
    match run_sqlite_json_result(
        &db_path,
        &format!(
            "SELECT COUNT(*) AS cnt FROM session WHERE id = '{}';",
            sql_escape(sid)
        ),
    ) {
        Ok(rows) => match rows
            .first()
            .and_then(|row| row.get("cnt"))
            .and_then(|v| v.as_u64())
        {
            Some(0) => NativeSessionExistence::NotFound,
            Some(_) => NativeSessionExistence::Exists,
            None => NativeSessionExistence::Unknown(
                "无法解析 OpenCode 会话计数查询输出".to_string(),
            ),
        },
        Err(err) => NativeSessionExistence::Unknown(format!(
            "读取 OpenCode 会话数据库失败: {err}"
        )),
    }
}

fn opencode_session_exists(home: &Path, sid: &str) -> bool {
    !matches!(
        check_opencode_session_exists(home, sid),
        NativeSessionExistence::NotFound
    )
}

fn rename_opencode_session(home: &Path, sid: &str, new_title: &str) -> Result<()> {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        bail!("未找到 OpenCode 数据库");
    }
    if !opencode_session_exists(home, sid) {
        bail!("未找到对应 OpenCode 会话记录");
    }
    run_sqlite_exec(
        &db_path,
        &format!(
            "UPDATE session SET title = '{}' WHERE id = '{}';",
            sql_escape(new_title),
            sql_escape(sid)
        ),
    )
}

fn delete_opencode_session(home: &Path, sid: &str) -> Result<()> {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        bail!("未找到对应 OpenCode 会话记录");
    }
    match check_opencode_session_exists(home, sid) {
        NativeSessionExistence::Exists => {}
        NativeSessionExistence::NotFound => bail!("未找到对应 OpenCode 会话记录"),
        NativeSessionExistence::Unknown(reason) => {
            bail!("无法确认 OpenCode 会话状态，已中止删除: {reason}");
        }
    }
    run_sqlite_exec(
        &db_path,
        &format!(
            "PRAGMA foreign_keys = ON;\nDELETE FROM session WHERE id = '{}';",
            sql_escape(sid)
        ),
    )
}

// ---------------------------------------------------------------------------
// Hermes Agent 原生会话（$HERMES_HOME/state.db + $HERMES_HOME/terminal-sessions/）
// ---------------------------------------------------------------------------

fn hermes_state_db_path() -> PathBuf {
    crate::models::hermes_home_path().join("state.db")
}

fn format_unix_ms_as_sql_secs(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn hermes_row_is_top_level(row: &Value) -> bool {
    let parent = row
        .get("parent_session_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if !parent.is_empty() {
        return false;
    }
    let source = row
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(source.as_str(), "cron" | "subagent") {
        return false;
    }
    let hidden = row.get("hidden").and_then(|v| v.as_i64()).unwrap_or(0);
    hidden == 0
}

fn scan_hermes_sessions(
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
    full: bool,
) -> Vec<NativeCliSession> {
    let db_path = hermes_state_db_path();
    let first_users = load_hermes_first_users(&db_path);
    let mut out = Vec::new();
    let Some(rows) = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT id, source, parent_session_id, started_at, last_activity_at, cwd, title, display_name, hidden \
             FROM sessions \
             WHERE (parent_session_id IS NULL OR TRIM(parent_session_id) = '') \
               AND COALESCE(LOWER(TRIM(source)), '') NOT IN ('cron', 'subagent') \
               AND COALESCE(hidden, 0) = 0 \
             ORDER BY COALESCE(last_activity_at, started_at) DESC{};",
            scan_limit(full)
        ),
    ) else {
        return out;
    };

    for row in rows {
        if !hermes_row_is_top_level(&row) {
            continue;
        }
        let Some(sid) = row
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let cwd = row
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let display_name = row.get("display_name").and_then(|v| v.as_str()).and_then(nonempty_str);
        let raw_title = row.get("title").and_then(|v| v.as_str()).and_then(nonempty_str);
        let mut summaries: Vec<&str> = Vec::new();
        if let Some(name) = display_name {
            summaries.push(name);
        }
        if let Some(title_text) = raw_title {
            summaries.push(title_text);
        }
        let first_user = first_users.get(sid).map(String::as_str);
        let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user);
        let title = resolved
            .display_title
            .unwrap_or_else(|| short_id_fallback(sid));
        let ai_title_source = resolved.ai_source;
        let sort_ts = json_ts_secs(row.get("last_activity_at"))
            .max(json_ts_secs(row.get("started_at")));
        out.push(build_scanned_session(
            "hermes",
            "Hermes",
            sid.to_string(),
            title,
            cwd,
            sort_ts,
            workspace_cwd,
            mounted_repos,
            root_dir,
            ai_title_source,
        ));
    }
    out
}

fn query_hermes_title(sid: &str) -> Option<String> {
    query_hermes_title_and_source(sid).0
}

fn query_hermes_title_and_source(sid: &str) -> (Option<String>, Option<NativeTitleAiSource>) {
    let db_path = hermes_state_db_path();
    let escaped = sql_escape(sid);
    let Some(rows) = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT display_name, title FROM sessions WHERE id = '{escaped}' LIMIT 1;"
        ),
    ) else {
        return (None, None);
    };
    let Some(row) = rows.first() else {
        return (None, None);
    };
    let display_name = row.get("display_name").and_then(|v| v.as_str()).and_then(nonempty_str);
    let raw_title = row.get("title").and_then(|v| v.as_str()).and_then(nonempty_str);
    let mut summaries: Vec<&str> = Vec::new();
    if let Some(name) = display_name {
        summaries.push(name);
    }
    if let Some(title_text) = raw_title {
        summaries.push(title_text);
    }
    let first_user = query_hermes_first_user(&db_path, sid);
    let resolved = resolve_native_title_and_ai_source(None, &summaries, first_user.as_deref());
    (resolved.display_title, resolved.ai_source)
}

fn load_hermes_first_users(db_path: &Path) -> HashMap<String, String> {
    if !db_path.is_file() {
        return HashMap::new();
    }
    let Some(rows) = run_sqlite_json(
        db_path,
        "SELECT session_id, content FROM messages WHERE role = 'user' ORDER BY id ASC;",
    ) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for row in rows {
        let Some(sid) = row.get("session_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if map.contains_key(sid) {
            continue;
        }
        let Some(content) = row.get("content").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(usable) = usable_user_record(content) {
            map.insert(sid.to_string(), usable);
        }
    }
    map
}

fn query_hermes_first_user(db_path: &Path, sid: &str) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let rows = run_sqlite_json(
        db_path,
        &format!(
            "SELECT content FROM messages WHERE session_id = '{}' AND role = 'user' ORDER BY id ASC;",
            sql_escape(sid)
        ),
    )?;
    for row in rows {
        let Some(content) = row.get("content").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(usable) = usable_user_record(content) {
            return Some(usable);
        }
    }
    None
}

fn check_hermes_session_exists(sid: &str) -> NativeSessionExistence {
    let db_path = hermes_state_db_path();
    match probe_regular_file(&db_path) {
        PathFileProbe::Missing => return NativeSessionExistence::NotFound,
        PathFileProbe::Inaccessible(reason) => {
            return NativeSessionExistence::Unknown(format!(
                "无法访问 Hermes 会话数据库: {reason}"
            ));
        }
        PathFileProbe::File => {}
    }
    let escaped = sql_escape(sid);
    match run_sqlite_json_result(
        &db_path,
        &format!("SELECT COUNT(*) AS cnt FROM sessions WHERE id = '{escaped}';"),
    ) {
        Ok(rows) => match rows
            .first()
            .and_then(|row| row.get("cnt"))
            .and_then(|v| v.as_u64())
        {
            Some(0) => NativeSessionExistence::NotFound,
            Some(_) => NativeSessionExistence::Exists,
            None => NativeSessionExistence::Unknown(
                "无法解析 Hermes 会话计数查询输出".to_string(),
            ),
        },
        Err(err) => NativeSessionExistence::Unknown(format!(
            "读取 Hermes 会话数据库失败: {err}"
        )),
    }
}

fn delete_hermes_session(sid: &str) -> Result<()> {
    match check_hermes_session_exists(sid) {
        NativeSessionExistence::NotFound => return Ok(()),
        NativeSessionExistence::Unknown(reason) => {
            bail!("无法确认 Hermes 会话状态，已中止删除: {reason}");
        }
        NativeSessionExistence::Exists => {}
    }

    let hermes_bin = resolve_executable_in_env("hermes")
        .ok_or_else(|| anyhow::anyhow!("未检测到 hermes 命令"))?;
    let mut cmd = Command::new(&hermes_bin);
    cmd.args(["sessions", "delete", sid, "--yes"]);
    let search_paths = collect_search_paths();
    if !search_paths.is_empty()
        && let Ok(joined) = std::env::join_paths(&search_paths)
    {
        cmd.env("PATH", joined);
    }
    let out = cmd
        .output()
        .map_err(|err| anyhow::anyhow!("执行 hermes sessions delete 失败: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let combined = format!("{stderr} {stdout}").to_ascii_lowercase();
        if !combined.contains("not found") {
            let detail = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit code {:?}", out.status.code())
            };
            bail!("hermes 删除会话失败: {detail}");
        }
    }

    for attempt in 0..5 {
        match check_hermes_session_exists(sid) {
            NativeSessionExistence::NotFound => return Ok(()),
            NativeSessionExistence::Unknown(reason) => {
                if attempt == 4 {
                    bail!("Hermes 会话删除后复核状态失败: {reason}");
                }
            }
            NativeSessionExistence::Exists => {
                if attempt == 4 {
                    bail!("Hermes 会话删除后仍存在于本地数据库中，可能仍被占用");
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    Ok(())
}

/// 按 Hermes terminal_breadcrumbs.py 规则将从属 TTY 路径编码为 terminal-id（tty-<sanitized-120>）
fn hermes_terminal_id_from_tty(tty_path: &str) -> Option<String> {
    let trimmed = tty_path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let sanitized: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    if sanitized.is_empty() {
        None
    } else {
        Some(format!("tty-{sanitized}"))
    }
}

#[cfg(unix)]
fn extract_slave_tty_paths(pids: &[u32]) -> Vec<String> {
    let mut out = Vec::new();
    for p in list_open_files_for_pids(pids) {
        let trimmed = p.trim();
        if (trimmed.starts_with("/dev/ttys") || trimmed.starts_with("/dev/pts/"))
            && !out.iter().any(|existing| existing == trimmed)
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[cfg(unix)]
struct HermesTtyBreadcrumb {
    session_id: String,
    cwd: Option<PathBuf>,
    ts: f64,
    mtime: f64,
}

#[cfg(unix)]
fn read_hermes_tty_breadcrumb(tty_path: &str) -> Option<HermesTtyBreadcrumb> {
    let terminal_id = hermes_terminal_id_from_tty(tty_path)?;
    let path = crate::models::hermes_home_path()
        .join("terminal-sessions")
        .join(terminal_id);
    if !path.is_file() {
        return None;
    }
    let mtime = file_mtime_secs_f64(&path)?;
    let raw = fs::read_to_string(&path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let sid = val
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let ts = json_ts_f64(val.get("ts"))?;
    let cwd = val
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Some(HermesTtyBreadcrumb {
        session_id: sid,
        cwd,
        ts,
        mtime,
    })
}

fn hermes_db_row_matches_live_session(
    db_path: &Path,
    sid: &str,
    term_cwd_norm: &Path,
    launch_floor_secs: Option<f64>,
    require_not_ended: bool,
) -> bool {
    let escaped = sql_escape(sid);
    let Ok(rows) = run_sqlite_json_result(
        db_path,
        &format!(
            "SELECT id, source, parent_session_id, started_at, ended_at, cwd, hidden \
             FROM sessions WHERE id = '{escaped}' LIMIT 1;"
        ),
    ) else {
        return false;
    };
    let Some(row) = rows.first() else {
        return false;
    };
    if !hermes_row_is_top_level(row) {
        return false;
    }
    if require_not_ended && row.get("ended_at").is_some_and(|v| !v.is_null()) {
        return false;
    }
    if let Some(floor_secs) = launch_floor_secs {
        let Some(started_at) = json_ts_f64(row.get("started_at")) else {
            return false;
        };
        if started_at < floor_secs {
            return false;
        }
    }
    let Some(row_cwd) = row
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    normalize_compare_path(Path::new(row_cwd)) == term_cwd_norm
}

fn detect_hermes_session_from_sqlite(
    db_path: &Path,
    term_cwd_norm: &Path,
    started_floor_ms: Option<u64>,
    require_not_ended: bool,
    has_same_cwd_unbound_peer: bool,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    if has_same_cwd_unbound_peer {
        return None;
    }
    if started_floor_ms == Some(0) {
        return None;
    }
    let launch_floor_secs = started_floor_ms.map(|ms| ms as f64 / 1000.0);
    let mut where_clauses = vec![
        "(parent_session_id IS NULL OR TRIM(parent_session_id) = '')".to_string(),
        "COALESCE(LOWER(TRIM(source)), '') NOT IN ('cron', 'subagent')".to_string(),
        "COALESCE(hidden, 0) = 0".to_string(),
    ];
    if require_not_ended {
        where_clauses.push("ended_at IS NULL".to_string());
    }
    if let Some(ms) = started_floor_ms {
        let floor_sql = format_unix_ms_as_sql_secs(ms);
        where_clauses.push(format!("started_at >= {floor_sql}"));
    }
    let sql = format!(
        "SELECT id, source, parent_session_id, started_at, ended_at, cwd, hidden \
         FROM sessions \
         WHERE {} \
         ORDER BY started_at DESC;",
        where_clauses.join(" AND ")
    );
    let rows = run_sqlite_json(db_path, &sql)?;
    let mut matched: Option<String> = None;
    for row in rows {
        if !hermes_row_is_top_level(&row) {
            continue;
        }
        if require_not_ended && row.get("ended_at").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(id) = row
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !is_safe_native_session_id(id) || exclude_ids.contains(id) {
            continue;
        }
        if let Some(floor_secs) = launch_floor_secs {
            let Some(started_at) = json_ts_f64(row.get("started_at")) else {
                continue;
            };
            if started_at < floor_secs {
                continue;
            }
        }
        let Some(row_cwd) = row
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if normalize_compare_path(Path::new(row_cwd)) == term_cwd_norm {
            if matched.is_some() {
                return None;
            }
            matched = Some(id.to_string());
        }
    }
    matched
}

#[allow(clippy::too_many_arguments)]
fn detect_hermes_session(
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix: u64,
    spawned_unix_ms: u64,
    resumed_from_existing: bool,
    has_same_cwd_unbound_peer: bool,
    exclude_ids: &HashSet<String>,
    mode: HermesDetectMode,
) -> Option<String> {
    let (effective_spawned_ms, require_not_ended, enforce_started_floor) = match mode {
        HermesDetectMode::StrictDelete => {
            if spawned_unix_ms == 0 {
                return None;
            }
            (spawned_unix_ms, true, true)
        }
        HermesDetectMode::Normal => {
            let ms = if spawned_unix_ms > 0 {
                spawned_unix_ms
            } else if !resumed_from_existing && spawned_unix > 0 {
                spawned_unix.saturating_mul(1000)
            } else {
                0
            };
            if ms == 0 && !resumed_from_existing {
                return None;
            }
            (ms, false, !resumed_from_existing)
        }
    };
    let db_path = hermes_state_db_path();
    if !db_path.is_file() {
        return None;
    }
    let term_cwd_norm = normalize_compare_path(term_cwd);
    let breadcrumb_floor_secs = if effective_spawned_ms > 0 {
        Some(effective_spawned_ms as f64 / 1000.0)
    } else if mode == HermesDetectMode::Normal && spawned_unix > 0 {
        Some(spawned_unix as f64)
    } else {
        None
    };
    let db_started_floor_ms = enforce_started_floor.then_some(effective_spawned_ms);
    let db_started_floor_secs = db_started_floor_ms.map(|ms| ms as f64 / 1000.0);

    #[cfg(unix)]
    {
        let mut saw_fresh_breadcrumb = false;
        for tty_path in extract_slave_tty_paths(pids) {
            let Some(bc) = read_hermes_tty_breadcrumb(&tty_path) else {
                continue;
            };
            if let Some(floor) = breadcrumb_floor_secs
                && (bc.mtime < floor || bc.ts < floor)
            {
                continue;
            }
            saw_fresh_breadcrumb = true;
            if !is_safe_native_session_id(&bc.session_id) || exclude_ids.contains(&bc.session_id) {
                continue;
            }
            let Some(bc_cwd) = bc.cwd.as_deref() else {
                continue;
            };
            if normalize_compare_path(bc_cwd) != term_cwd_norm {
                continue;
            }
            if hermes_db_row_matches_live_session(
                &db_path,
                &bc.session_id,
                &term_cwd_norm,
                db_started_floor_secs,
                require_not_ended,
            ) {
                return Some(bc.session_id);
            }
        }
        if saw_fresh_breadcrumb {
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = pids;

    detect_hermes_session_from_sqlite(
        &db_path,
        &term_cwd_norm,
        db_started_floor_ms,
        require_not_ended,
        has_same_cwd_unbound_peer,
        exclude_ids,
    )
}

/// Mode B（已绑定删前核验）：严格核验新建 Hermes 终端绑定的 bound_sid 是否真实归属本终端
pub fn verify_bound_hermes_session_for_delete(
    bound_sid: &str,
    pids: &[u32],
    term_cwd: &Path,
    spawned_unix_ms: u64,
) -> bool {
    let sid = bound_sid.trim();
    if sid.is_empty() || !is_safe_native_session_id(sid) || spawned_unix_ms == 0 || pids.is_empty() {
        return false;
    }
    let db_path = hermes_state_db_path();
    if !db_path.is_file() {
        return false;
    }
    let term_cwd_norm = normalize_compare_path(term_cwd);
    let launch_floor_secs = spawned_unix_ms as f64 / 1000.0;

    if !hermes_db_row_matches_live_session(
        &db_path,
        sid,
        &term_cwd_norm,
        Some(launch_floor_secs),
        true,
    ) {
        return false;
    }

    #[cfg(unix)]
    {
        for tty_path in extract_slave_tty_paths(pids) {
            let Some(bc) = read_hermes_tty_breadcrumb(&tty_path) else {
                continue;
            };
            if bc.mtime >= launch_floor_secs && bc.ts >= launch_floor_secs {
                if bc.session_id != sid {
                    return false;
                }
                if let Some(bc_cwd) = bc.cwd.as_deref()
                    && normalize_compare_path(bc_cwd) != term_cwd_norm
                {
                    return false;
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = pids;

    true
}
