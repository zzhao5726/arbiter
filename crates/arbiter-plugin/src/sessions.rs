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
    out.extend(scan_gemini_sessions(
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
        "gemini" => {
            let sid = detect_gemini_session(&home, term_cwd, spawned_unix, exclude_ids)?;
            let title = query_gemini_title(&home, &sid);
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

/// 根据已知 provider 与 session_id 轻量查询最新会话标题
pub fn query_session_title(
    provider_id: &str,
    session_id: &str,
    cwd: Option<&Path>,
) -> Option<String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return None;
    }
    let home = user_home_dir()?;
    match provider_id {
        "agy" => query_agy_title(&home, sid),
        "claude" => query_claude_title(&home, sid, cwd),
        "codex" => query_codex_title(&home, sid),
        "grok" => query_grok_title(&home, sid),
        "cursor-agent" => query_cursor_title(&home, sid),
        "gemini" => query_gemini_title(&home, sid),
        "opencode" => query_opencode_title(&home, sid),
        _ => None,
    }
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

/// 判断原生会话底层磁盘文件是否真实存在（用于自动清理已失效的残留记录）
pub fn native_session_exists(provider_id: &str, session_id: &str) -> bool {
    let sid = session_id.trim();
    if sid.is_empty() {
        return false;
    }
    let Some(home) = user_home_dir() else {
        return true;
    };
    match provider_id {
        "agy" => is_valid_top_level_agy_session(&home, sid),
        "claude" => find_claude_session_file(&home, sid, None).is_some(),
        "codex" => {
            let codex_dir = home.join(".codex");
            let db_path = codex_dir.join("state_5.sqlite");
            if db_path.is_file() {
                let escaped = sql_escape(sid);
                if let Some(rows) = run_sqlite_json(
                    &db_path,
                    &format!("SELECT rollout_path FROM threads WHERE id = '{escaped}' LIMIT 1;"),
                ) && let Some(row) = rows.first()
                {
                    return match row.get("rollout_path").and_then(|v| v.as_str()) {
                        Some(rp) => {
                            let trimmed = rp.trim();
                            trimmed.is_empty() || Path::new(trimmed).is_file()
                        }
                        None => true,
                    };
                }
            }
            find_codex_rollout(&codex_dir.join("sessions"), sid, 5).is_some()
        }
        "grok" => find_grok_session_dir(&home, sid).is_some(),
        "cursor-agent" => find_cursor_session_dir(&home, sid).is_some(),
        "gemini" => find_gemini_session_file(&home, sid).is_some(),
        "opencode" => opencode_session_exists(&home, sid),
        _ => true,
    }
}

/// 判断指定 `provider_id` 是否支持通过原生 CLI 或本地会话存储删除底层会话
pub fn supports_native_session_delete(provider_id: &str) -> bool {
    matches!(
        provider_id,
        "agy" | "claude" | "codex" | "grok" | "cursor-agent" | "gemini" | "opencode"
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
            if !is_valid_top_level_agy_session(&home, sid) {
                bail!("未找到可删除的 Antigravity 顶层会话");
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
            let rows = if db_path.is_file() {
                run_sqlite_json(&db_path, &format!("SELECT rollout_path FROM threads WHERE id = '{escaped}' LIMIT 1;"))
                    .context("无法核对 Codex 本地索引，已取消删除")?
            } else { Vec::new() };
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
            if db_path.is_file() {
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
        "gemini" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            if let Some(file) = find_gemini_session_file(&home, sid) {
                verify_session_storage_path(&file, &home.join(".gemini/tmp"))?;
                fs::remove_file(file)?;
                return Ok(true);
            }
            bail!("未找到对应 Gemini CLI 会话文件");
        }
        "opencode" => {
            let Some(home) = user_home_dir() else {
                bail!("无法定位用户主目录");
            };
            delete_opencode_session(&home, sid)?;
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
            let summaries: Vec<&str> = db_title.into_iter().collect();
            let title = pick_preferred_native_title(
                ann_title.as_deref(),
                &summaries,
                preview_title,
            )
            .unwrap_or_else(|| short_id_fallback(sid));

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
        let summaries: Vec<&str> = if raw_title.is_empty() {
            Vec::new()
        } else {
            vec![raw_title]
        };
        let title = pick_preferred_native_title(ann_title.as_deref(), &summaries, None)
            .unwrap_or_else(|| short_id_fallback(sid));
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
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    if let Some(t) = read_agy_annotation_title(&agy_dir, sid) {
        return Some(t);
    }
    let db_path = agy_dir.join("conversation_summaries.db");
    if !db_path.is_file() {
        return None;
    }
    let sql = format!(
        "SELECT title, preview FROM conversation_summaries WHERE conversation_id = '{}' LIMIT 1;",
        sql_escape(sid)
    );
    let rows = run_sqlite_json(&db_path, &sql)?;
    let row = rows.first()?;
    let db_title = row.get("title").and_then(|v| v.as_str());
    let preview_title = row.get("preview").and_then(|v| v.as_str());
    let summaries: Vec<&str> = db_title.into_iter().collect();
    pick_preferred_native_title(None, &summaries, preview_title)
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
        let (title_opt, cwd_opt) = parse_claude_session_meta(&path);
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
        });
    }

    sessions.sort_by(|a, b| b.sort_ts.cmp(&a.sort_ts));
    if !full {
        sessions.truncate(160);
    }
    sessions
}

fn parse_claude_session_meta(path: &Path) -> (Option<String>, Option<PathBuf>) {
    let Ok(file) = fs::File::open(path) else {
        return (None, None);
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
            && let Some(txt) = extract_message_text(content)
        {
            first_user = Some(txt);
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
    let title = pick_preferred_native_title(
        custom_title.as_deref(),
        &summaries,
        first_user.as_deref(),
    );
    (title, cwd_opt)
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
    let p = find_claude_session_file(home, sid, cwd)?;
    parse_claude_session_meta(&p).0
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
            let custom_name = row.get("name").and_then(|v| v.as_str());
            let db_title = row.get("title").and_then(|v| v.as_str());
            let first_user = row.get("first_user_message").and_then(|v| v.as_str());
            let mut summaries: Vec<&str> = Vec::new();
            if let Some(idx_t) = index_titles.get(sid) {
                summaries.push(idx_t.as_str());
            }
            if let Some(dt) = db_title {
                summaries.push(dt);
            }
            let title = pick_preferred_native_title(custom_name, &summaries, first_user)
                .unwrap_or_else(|| short_id_fallback(sid));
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
        let mut title = None;

        for line in reader.lines().take(35).flatten() {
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
            } else if title.is_none()
                && kind == "response_item"
                && let Some(payload) = val.get("payload")
                && payload.get("role").and_then(|v| v.as_str()) == Some("user")
                && let Some(content) = payload.get("content")
                && let Some(txt) = extract_message_text(content)
            {
                title = Some(txt);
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
        let title = pick_preferred_native_title(None, &summaries, title.as_deref())
            .unwrap_or_else(|| short_id_fallback(&sid));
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
    let codex_dir = home.join(".codex");
    let index_titles = load_codex_index_titles(&codex_dir.join("session_index.jsonl"));
    let index_title = index_titles.get(sid).map(String::as_str);

    let db_path = codex_dir.join("state_5.sqlite");
    if db_path.is_file()
        && let Some(rows) = run_sqlite_json(
            &db_path,
            &format!(
                "SELECT name, title, first_user_message \
                 FROM threads WHERE id = '{}' LIMIT 1;",
                sql_escape(sid)
            ),
        )
        && let Some(row) = rows.first()
    {
        let custom_name = row.get("name").and_then(|v| v.as_str());
        let db_title = row.get("title").and_then(|v| v.as_str());
        let first_user = row.get("first_user_message").and_then(|v| v.as_str());
        let mut summaries: Vec<&str> = Vec::new();
        if let Some(it) = index_title {
            summaries.push(it);
        }
        if let Some(dt) = db_title {
            summaries.push(dt);
        }
        return pick_preferred_native_title(custom_name, &summaries, first_user);
    }

    let summaries: Vec<&str> = index_title.into_iter().collect();
    pick_preferred_native_title(None, &summaries, None)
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
        let step_count = row.get("step_count").and_then(|v| v.as_i64()).unwrap_or(0);
        if !parent.is_empty() || killed != 0 || step_count <= 0 {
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

pub(crate) fn run_sqlite_json(db_path: &Path, sql: &str) -> Option<Vec<Value>> {
    let bin = find_sqlite3_bin()?;
    let out = Command::new(bin)
        .arg("-readonly")
        .arg("-cmd")
        .arg(".timeout 1500")
        .arg("-json")
        .arg(db_path)
        .arg(sql)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    let trimmed = txt.trim();
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    serde_json::from_str::<Vec<Value>>(trimmed).ok()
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

fn strip_system_injection_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("[Arbiter 协同身份:") {
        if let Some(end) = rest.find(']') {
            return rest[end + 1..].trim();
        }
        return "";
    }
    trimmed
}

fn clean_native_title_candidate(raw: &str) -> Option<String> {
    for raw_line in raw.lines() {
        let stripped = strip_system_injection_prefix(raw_line);
        if stripped.is_empty()
            || stripped.starts_with('<')
            || stripped.starts_with("常用命令:")
            || stripped.starts_with("[工作区固定提示词]")
            || is_meaningless_title_placeholder(stripped)
        {
            continue;
        }
        let cleaned = clean_title_line(stripped);
        if !cleaned.is_empty() && !is_meaningless_title_placeholder(&cleaned) {
            return Some(cleaned);
        }
    }
    None
}

/// 零额外 LLM 调用的原生会话中文优先标题择优：
/// 清洗无意义英文占位与 `[Arbiter 协同身份:...]` 系统前缀；
/// 按「显式 `custom` > 含 CJK 的 `summaries` > 含 CJK 的 `first_user` > 其余非空候选」择优
pub fn pick_preferred_native_title(
    custom: Option<&str>,
    summaries: &[&str],
    first_user: Option<&str>,
) -> Option<String> {
    if let Some(c) = custom.and_then(clean_native_title_candidate) {
        return Some(c);
    }
    let cleaned_summaries: Vec<String> = summaries
        .iter()
        .filter_map(|s| clean_native_title_candidate(s))
        .collect();
    if let Some(cjk_summary) = cleaned_summaries.iter().find(|s| contains_cjk(s)) {
        return Some(cjk_summary.clone());
    }
    let cleaned_first_user = first_user.and_then(clean_native_title_candidate);
    if let Some(ref cjk_user) = cleaned_first_user
        && contains_cjk(cjk_user)
    {
        return Some(cjk_user.clone());
    }
    if let Some(first_summary) = cleaned_summaries.into_iter().next() {
        return Some(first_summary);
    }
    cleaned_first_user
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

fn extract_message_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return clean_native_title_candidate(s);
    }
    if let Some(arr) = content.as_array() {
        for item in arr {
            if let Some(text) = item.get("text").and_then(|v| v.as_str())
                && let Some(cleaned) = clean_native_title_candidate(text)
            {
                return Some(cleaned);
            }
        }
    }
    None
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
    if let Some(n) = val.as_u64() {
        return normalize_unix_ts(n);
    }
    if let Some(n) = val.as_i64() {
        return normalize_unix_ts(n.max(0) as u64);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if let Ok(n) = trimmed.parse::<u64>() {
            return normalize_unix_ts(n);
        }
        if let Some(ts) = parse_rfc3339_unix(trimmed) {
            return ts;
        }
    }
    0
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
    }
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

fn read_grok_summary_meta(dir: &Path) -> (Option<String>, Option<PathBuf>, u64) {
    let summary_path = dir.join("summary.json");
    let group_cwd = dir.parent().and_then(read_grok_group_cwd);
    let mut ts = file_mtime_secs(&summary_path).max(file_mtime_secs(&dir.join("updates.jsonl")));
    let mut title = None;
    let mut cwd = group_cwd;

    if let Ok(raw) = fs::read_to_string(&summary_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let summaries: Vec<&str> = ["title", "summary", "last_turn_summary"]
            .into_iter()
            .filter_map(|k| val.get(k).and_then(|v| v.as_str()))
            .collect();
        let first_user = val.get("first_user_message").and_then(|v| v.as_str());
        title = pick_preferred_native_title(None, &summaries, first_user);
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
    (title, cwd, ts)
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
            let (title_opt, cwd, sort_ts) = read_grok_summary_meta(&sp);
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
            let (_, _, ts) = read_grok_summary_meta(&sp);
            if ts >= min_ts && best.as_ref().is_none_or(|(b_ts, _)| ts > *b_ts) {
                best = Some((ts, sid.to_string()));
            }
        }
    }
    best.map(|(_, sid)| sid)
}

fn query_grok_title(home: &Path, sid: &str) -> Option<String> {
    let dir = find_grok_session_dir(home, sid)?;
    read_grok_summary_meta(&dir).0
}

fn read_cursor_chat_meta(dir: &Path) -> Option<(Option<String>, Option<PathBuf>, u64, bool)> {
    let meta_path = dir.join("meta.json");
    let raw = fs::read_to_string(&meta_path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let has_conv = val
        .get("hasConversation")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cwd = val
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let custom = val.get("name").and_then(|v| v.as_str());
    let summaries: Vec<&str> = ["title", "summary"]
        .into_iter()
        .filter_map(|k| val.get(k).and_then(|v| v.as_str()))
        .collect();
    let first_user = val.get("firstUserMessage").and_then(|v| v.as_str());
    let title = pick_preferred_native_title(custom, &summaries, first_user);
    let ts = json_ts_secs(
        val.get("updatedAtMs")
            .or_else(|| val.get("createdAtMs"))
            .or_else(|| val.get("updated_at")),
    );
    let sort_ts = if ts > 0 {
        ts
    } else {
        file_mtime_secs(&meta_path)
    };
    Some((title, cwd, sort_ts, has_conv))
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
            let Some((title_opt, cwd, sort_ts, has_conv)) = read_cursor_chat_meta(&sp) else {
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
            let Some((_, cwd, ts, _)) = read_cursor_chat_meta(&sp) else {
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
    let dir = find_cursor_session_dir(home, sid)?;
    read_cursor_chat_meta(&dir).and_then(|(t, _, _, _)| t)
}

fn read_gemini_session_meta(
    path: &Path,
    proj_cwd: Option<PathBuf>,
) -> Option<(String, Option<String>, Option<PathBuf>, u64)> {
    let raw = fs::read_to_string(path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let stem = path.file_stem()?.to_str()?;
    let sid = val
        .get("sessionId")
        .or_else(|| val.get("session_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(stem)
        .to_string();
    let summary = val.get("title").and_then(|v| v.as_str());
    let first_user = val.get("messages").and_then(|v| v.as_array()).and_then(|arr| {
        arr.iter().find_map(|msg| {
            if msg.get("type").and_then(|v| v.as_str()) == Some("user") {
                msg.get("content").and_then(extract_message_text)
            } else {
                None
            }
        })
    });
    let summaries: Vec<&str> = summary.into_iter().collect();
    let title = pick_preferred_native_title(None, &summaries, first_user.as_deref());
    let mut ts = json_ts_secs(
        val.get("lastUpdated")
            .or_else(|| val.get("last_updated"))
            .or_else(|| val.get("startTime")),
    );
    if ts == 0 {
        ts = file_mtime_secs(path);
    }
    Some((sid, title, proj_cwd, ts))
}

pub(crate) fn read_gemini_proj_cwd(proj_dir: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(proj_dir.join(".project_root")).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

fn find_gemini_session_file(home: &Path, sid: &str) -> Option<PathBuf> {
    let tmp_root = home.join(".gemini").join("tmp");
    for proj in fs::read_dir(&tmp_root).ok()?.flatten() {
        let chats_dir = proj.path().join("chats");
        if !chats_dir.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&chats_dir) else {
            continue;
        };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Some((parsed_sid, _, _, _)) = read_gemini_session_meta(&fp, None)
                && parsed_sid == sid
            {
                return Some(fp);
            }
        }
    }
    None
}

fn scan_gemini_sessions(
    home: &Path,
    workspace_cwd: &Path,
    mounted_repos: &[PathBuf],
    root_dir: &Path,
) -> Vec<NativeCliSession> {
    let mut out = Vec::new();
    let Ok(projects) = fs::read_dir(home.join(".gemini").join("tmp")) else {
        return out;
    };
    for proj in projects.flatten() {
        let pp = proj.path();
        if !pp.is_dir() {
            continue;
        }
        let proj_cwd = read_gemini_proj_cwd(&pp);
        let chats_dir = pp.join("chats");
        let Ok(files) = fs::read_dir(&chats_dir) else {
            continue;
        };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Some((sid, title_opt, cwd, sort_ts)) =
                read_gemini_session_meta(&fp, proj_cwd.clone())
            {
                let title = title_opt.unwrap_or_else(|| short_id_fallback(&sid));
                out.push(build_scanned_session(
                    "gemini",
                    "Gemini CLI",
                    sid,
                    title,
                    cwd,
                    sort_ts,
                    workspace_cwd,
                    mounted_repos,
                    root_dir,
                ));
            }
        }
    }
    out
}

fn detect_gemini_session(
    home: &Path,
    term_cwd: &Path,
    spawned_unix: u64,
    exclude_ids: &HashSet<String>,
) -> Option<String> {
    let term_clean = normalize_clean_path(term_cwd);
    let min_ts = spawned_unix.saturating_sub(5);
    let mut best: Option<(u64, String)> = None;
    for proj in fs::read_dir(home.join(".gemini").join("tmp")).ok()?.flatten() {
        let pp = proj.path();
        if !pp.is_dir() {
            continue;
        }
        let Some(proj_cwd) = read_gemini_proj_cwd(&pp) else {
            continue;
        };
        if normalize_clean_path(&proj_cwd) != term_clean {
            continue;
        }
        let Ok(files) = fs::read_dir(pp.join("chats")) else {
            continue;
        };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Some((sid, _, _, ts)) = read_gemini_session_meta(&fp, Some(proj_cwd.clone()))
                && !exclude_ids.contains(&sid)
                && ts >= min_ts
                && best.as_ref().is_none_or(|(b_ts, _)| ts > *b_ts)
            {
                best = Some((ts, sid));
            }
        }
    }
    best.map(|(_, sid)| sid)
}

fn query_gemini_title(home: &Path, sid: &str) -> Option<String> {
    let file = find_gemini_session_file(home, sid)?;
    read_gemini_session_meta(&file, None).and_then(|(_, t, _, _)| t)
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
        let title = pick_preferred_native_title(None, &summaries, None)
            .unwrap_or_else(|| short_id_fallback(sid));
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
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        return None;
    }
    let rows = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT title FROM session WHERE id = '{}' LIMIT 1;",
            sql_escape(sid)
        ),
    )?;
    let raw_title = rows
        .first()
        .and_then(|r| r.get("title"))
        .and_then(|v| v.as_str());
    let summaries: Vec<&str> = raw_title.into_iter().collect();
    pick_preferred_native_title(None, &summaries, None)
}

fn opencode_session_exists(home: &Path, sid: &str) -> bool {
    let db_path = opencode_db_path(home);
    if !db_path.is_file() {
        return false;
    }
    run_sqlite_json(
        &db_path,
        &format!("SELECT id FROM session WHERE id = '{}' LIMIT 1;", sql_escape(sid)),
    )
    .is_some_and(|rows| !rows.is_empty())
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
    if !db_path.is_file() || !opencode_session_exists(home, sid) {
        bail!("未找到对应 OpenCode 会话记录");
    }
    run_sqlite_exec(
        &db_path,
        &format!(
            "PRAGMA foreign_keys = ON;\nDELETE FROM session WHERE id = '{}';",
            sql_escape(sid)
        ),
    )
}
