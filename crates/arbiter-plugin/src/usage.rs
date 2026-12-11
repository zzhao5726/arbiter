use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::models::{is_valid_cli_model_id, load_model_cache};
use crate::provider::{collect_search_paths, resolve_executable_in_env};
use crate::sessions::{
    encode_claude_dir, filter_most_specific_paths, is_uuid_like, matches_strict_workspace,
    run_sqlite_json, sql_escape, user_home_dir,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageModalTab {
    #[default]
    AgentQuotas,
    LocalTokens,
}

#[derive(Debug, Clone, Default)]
pub struct QuotaWindowItem {
    pub name: String,
    pub used_percent: f64,
    pub remaining_percent: f64,
    pub display: Option<String>,
    pub resets_at_label: Option<String>,
    pub is_aside: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AgentQuotaCard {
    pub agent_id: String,
    pub agent_name: String,
    pub is_installed_agent: bool,
    pub queried: bool,
    pub route_label: Option<String>,
    pub user_label: Option<String>,
    pub plan_label: Option<String>,
    pub balance_label: Option<String>,
    pub reset_cards: Option<u32>,
    pub windows: Vec<QuotaWindowItem>,
    pub note: Option<String>,
    pub is_error: bool,
    pub refresh_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageRange {
    Today,
    #[default]
    Days7,
    Days30,
    All,
}

impl UsageRange {
    pub const ALL: [UsageRange; 4] = [
        UsageRange::Today,
        UsageRange::Days7,
        UsageRange::Days30,
        UsageRange::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UsageRange::Today => "今日",
            UsageRange::Days7 => "近 7 天",
            UsageRange::Days30 => "近 30 天",
            UsageRange::All => "全部",
        }
    }

    pub fn cutoff_unix(self, now_secs: u64) -> u64 {
        match self {
            UsageRange::Today => {
                // 按本地东八区自然日零点近似对齐（或减去 86400 兜底）
                let tz_offset = 8 * 3600;
                let local_secs = now_secs + tz_offset;
                let local_midnight = local_secs - (local_secs % 86_400);
                local_midnight.saturating_sub(tz_offset)
            }
            UsageRange::Days7 => now_secs.saturating_sub(7 * 86_400),
            UsageRange::Days30 => now_secs.saturating_sub(30 * 86_400),
            UsageRange::All => 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProviderUsageRow {
    pub provider_id: String,
    pub provider_name: String,
    pub sessions: usize,
    pub steps: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ModelUsageRow {
    pub model: String,
    pub provider_name: String,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub calls: u64,
}

#[derive(Debug, Clone, Default)]
pub struct UsageSnapshot {
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub total_sessions: usize,
    pub total_steps: u64,
    pub by_provider: Vec<ProviderUsageRow>,
    pub by_model: Vec<ModelUsageRow>,
    pub agent_quotas: Vec<AgentQuotaCard>,
    pub scanned_at_label: String,
}

pub fn format_tokens_human(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// 仅统计本地公开 CLI 会话 Token 消耗（不触发外部 Agent 余量查询；若传入 enabled_agents 则仅统计已启用 Agent）
pub fn collect_local_token_usage(
    range: UsageRange,
    ws_filter: Option<(&Path, &[PathBuf], &Path)>,
    enabled_agents: Option<&HashSet<String>>,
) -> UsageSnapshot {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cutoff = range.cutoff_unix(now_secs);

    let Some(home) = user_home_dir() else {
        return UsageSnapshot::default();
    };

    let is_enabled = |id: &str| enabled_agents.is_none_or(|set| set.contains(id));
    let mut providers: Vec<ProviderUsageRow> = Vec::new();
    let mut model_map: HashMap<(String, String), ModelUsageRow> = HashMap::new();

    if is_enabled("agy")
        && let Some(agy_row) = collect_agy_usage(&home, cutoff, ws_filter, &mut model_map)
    {
        providers.push(agy_row);
    }
    if is_enabled("claude")
        && let Some(claude_row) = collect_claude_usage(&home, cutoff, ws_filter, &mut model_map)
    {
        providers.push(claude_row);
    }
    if is_enabled("codex")
        && let Some(codex_row) = collect_codex_usage(&home, cutoff, ws_filter, &mut model_map)
    {
        providers.push(codex_row);
    }
    if is_enabled("cursor-agent")
        && ws_filter.is_none()
        && let Some(cursor_row) = collect_cursor_usage(&home, cutoff, &mut model_map)
    {
        providers.push(cursor_row);
    }

    providers.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.sessions.cmp(&a.sessions))
    });
    let mut by_model: Vec<ModelUsageRow> = model_map.into_values().collect();
    by_model.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.calls.cmp(&a.calls))
    });
    by_model.truncate(30);

    let total_tokens = providers.iter().map(|p| p.total_tokens).sum();
    let input_tokens = providers.iter().map(|p| p.input_tokens).sum();
    let cached_tokens = providers.iter().map(|p| p.cached_tokens).sum();
    let output_tokens = providers.iter().map(|p| p.output_tokens).sum();
    let total_sessions = providers.iter().map(|p| p.sessions).sum();
    let total_steps = providers.iter().map(|p| p.steps).sum();

    UsageSnapshot {
        total_tokens,
        input_tokens,
        cached_tokens,
        output_tokens,
        total_sessions,
        total_steps,
        by_provider: providers,
        by_model,
        agent_quotas: Vec::new(),
        scanned_at_label: "刚刚更新".to_string(),
    }
}

/// 兼容入口：采集本地 Token 用量并初始化未查询的已启用 Agent 余量卡片
pub fn collect_usage_snapshot(
    range: UsageRange,
    ws_filter: Option<(&Path, &[PathBuf], &Path)>,
    active_agents: &[(String, String)],
) -> UsageSnapshot {
    let enabled_set: HashSet<String> = active_agents.iter().map(|(id, _)| id.clone()).collect();
    let mut snap = collect_local_token_usage(range, ws_filter, Some(&enabled_set));
    snap.agent_quotas = init_unqueried_agent_cards(active_agents);
    snap
}

fn collect_agy_usage(
    home: &Path,
    cutoff: u64,
    ws_filter: Option<(&Path, &[PathBuf], &Path)>,
    model_map: &mut HashMap<(String, String), ModelUsageRow>,
) -> Option<ProviderUsageRow> {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    if !agy_dir.is_dir() {
        return None;
    }

    let db_path = agy_dir.join("conversation_summaries.db");
    let mut killed_ids: HashSet<String> = HashSet::new();
    let mut subagent_ids: HashSet<String> = HashSet::new();
    let mut parent_map: HashMap<String, String> = HashMap::new();
    let mut matched_ids: HashSet<String> = HashSet::new();

    if db_path.is_file() {
        let sql = "SELECT conversation_id, workspace_uris, parent_conversation_id, killed FROM conversation_summaries;";
        if let Some(rows) = run_sqlite_json(&db_path, sql) {
            for row in rows {
                let Some(sid) = row
                    .get("conversation_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let is_killed = row
                    .get("killed")
                    .and_then(|v| v.as_i64())
                    .is_some_and(|n| n != 0)
                    || row.get("killed").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_killed {
                    killed_ids.insert(sid.to_string());
                    continue;
                }
                if let Some(pid) = row
                    .get("parent_conversation_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    subagent_ids.insert(sid.to_string());
                    parent_map.insert(sid.to_string(), pid.to_string());
                }
                if let Some((ws_cwd, mounted, root_dir)) = ws_filter {
                    let uris = row
                        .get("workspace_uris")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let raw_paths: Vec<PathBuf> = serde_json::from_str::<Vec<String>>(uris)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|u| u.strip_prefix("file://").map(PathBuf::from))
                        .collect();
                    let specific = filter_most_specific_paths(&raw_paths);
                    let candidates = if specific.is_empty() {
                        &raw_paths
                    } else {
                        &specific
                    };
                    if candidates
                        .iter()
                        .any(|p| matches_strict_workspace(p, ws_cwd, mounted, root_dir))
                    {
                        matched_ids.insert(sid.to_string());
                    }
                }
            }
        }
    }

    let allowed_ids: Option<HashSet<String>> = ws_filter.map(|_| {
        let mut set = matched_ids;
        loop {
            let before = set.len();
            for (child, parent) in &parent_map {
                if set.contains(parent) {
                    set.insert(child.clone());
                }
            }
            if set.len() == before {
                break;
            }
        }
        set
    });

    let mut row_out = ProviderUsageRow {
        provider_id: "agy".to_string(),
        provider_name: "Antigravity CLI".to_string(),
        ..Default::default()
    };

    let brain_dir = agy_dir.join("brain");
    if let Ok(entries) = fs::read_dir(&brain_dir) {
        let mut transcripts: Vec<(u64, String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let sid = entry.file_name().to_string_lossy().to_string();
            if killed_ids.contains(&sid) {
                continue;
            }
            if let Some(allowed) = &allowed_ids
                && !allowed.contains(&sid)
            {
                continue;
            }
            let log_path = entry
                .path()
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            if !log_path.is_file() {
                continue;
            }
            let mtime = file_mtime(&log_path);
            if cutoff > 0 && mtime < cutoff {
                continue;
            }
            transcripts.push((mtime, sid, log_path));
        }
        transcripts.sort_by(|a, b| b.0.cmp(&a.0));

        for (_, sid, path) in transcripts {
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let mut hit_in_file = false;
            for line in BufReader::new(file).lines().flatten() {
                if !line.contains("input_tokens") && !line.contains("output_tokens") {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if cutoff > 0
                    && let Some(ts_str) = val.get("created_at").and_then(|v| v.as_str())
                    && let Some(ts) = parse_rfc3339_unix(ts_str)
                    && ts < cutoff
                {
                    continue;
                }
                let inp = val
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cached = val
                    .get("cache_read_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let outp = val
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if inp == 0 && cached == 0 && outp == 0 {
                    continue;
                }
                hit_in_file = true;
                let model = val
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("antigravity")
                    .to_string();
                let tot = inp + cached + outp;
                row_out.input_tokens += inp;
                row_out.cached_tokens += cached;
                row_out.output_tokens += outp;
                row_out.total_tokens += tot;
                row_out.steps += 1;
                accumulate_model(model_map, model, "Antigravity CLI", inp, cached, outp, tot);
            }
            if hit_in_file && !subagent_ids.contains(&sid) {
                row_out.sessions += 1;
            }
        }
        if row_out.sessions == 0 && row_out.steps > 0 {
            row_out.sessions = 1;
        }
    }

    if row_out.sessions == 0 && row_out.total_tokens == 0 {
        None
    } else {
        Some(row_out)
    }
}

fn collect_claude_usage(
    home: &Path,
    cutoff: u64,
    ws_filter: Option<(&Path, &[PathBuf], &Path)>,
    model_map: &mut HashMap<(String, String), ModelUsageRow>,
) -> Option<ProviderUsageRow> {
    let proj_root = home.join(".claude").join("projects");
    let entries = fs::read_dir(&proj_root).ok()?;

    let mut row_out = ProviderUsageRow {
        provider_id: "claude".to_string(),
        provider_name: "Claude Code".to_string(),
        ..Default::default()
    };

    for dir_entry in entries.flatten() {
        let dir_path = dir_entry.path();
        if !dir_path.is_dir() {
            continue;
        }
        if let Some((ws_cwd, mounted, root_dir)) = ws_filter {
            let enc = dir_entry.file_name().to_string_lossy().to_string();
            let is_wt = !ws_cwd.as_os_str().is_empty() && ws_cwd != root_dir;
            let mut matched = false;
            if is_wt {
                if enc == encode_claude_dir(ws_cwd)
                    || mounted.iter().any(|m| enc == encode_claude_dir(m))
                {
                    matched = true;
                }
            } else if !root_dir.as_os_str().is_empty() {
                let wt_enc = encode_claude_dir(&root_dir.join(".worktrees"));
                let root_enc = encode_claude_dir(root_dir);
                matched =
                    (enc == root_enc || enc.starts_with(&root_enc)) && !enc.starts_with(&wt_enc);
            }
            if !matched {
                continue;
            }
        }

        let Ok(files) = fs::read_dir(&dir_path) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_uuid_like(stem) {
                continue;
            }
            if cutoff > 0 && file_mtime(&path) < cutoff {
                continue;
            }
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let mut counted_session = false;
            for line in BufReader::new(file).lines().flatten() {
                if !line.contains("\"usage\"") {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if cutoff > 0
                    && let Some(ts_str) = val.get("timestamp").and_then(|v| v.as_str())
                    && let Some(ts) = parse_rfc3339_unix(ts_str)
                    && ts < cutoff
                {
                    continue;
                }
                let Some(msg) = val.get("message") else {
                    continue;
                };
                let Some(usage) = msg.get("usage") else {
                    continue;
                };
                let inp = usage
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cache_create = usage
                    .get("cache_creation_input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cache_read = usage
                    .get("cache_read_input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let outp = usage
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cached = cache_create + cache_read;
                let tot = inp + cached + outp;
                if tot == 0 {
                    continue;
                }
                if !counted_session {
                    row_out.sessions += 1;
                    counted_session = true;
                }
                row_out.steps += 1;
                row_out.input_tokens += inp;
                row_out.cached_tokens += cached;
                row_out.output_tokens += outp;
                row_out.total_tokens += tot;
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("claude")
                    .to_string();
                accumulate_model(model_map, model, "Claude Code", inp, cached, outp, tot);
            }
        }
    }

    if row_out.sessions == 0 && row_out.total_tokens == 0 {
        None
    } else {
        Some(row_out)
    }
}

fn collect_codex_usage(
    home: &Path,
    cutoff: u64,
    ws_filter: Option<(&Path, &[PathBuf], &Path)>,
    model_map: &mut HashMap<(String, String), ModelUsageRow>,
) -> Option<ProviderUsageRow> {
    let db_path = home.join(".codex").join("state_5.sqlite");
    if !db_path.is_file() {
        return None;
    }
    let rows = run_sqlite_json(
        &db_path,
        &format!(
            "SELECT cwd, rollout_path, COALESCE(NULLIF(model, ''), 'codex') AS model, tokens_used \
             FROM threads WHERE archived = 0 AND updated_at >= {cutoff};"
        ),
    )?;

    let mut row_out = ProviderUsageRow {
        provider_id: "codex".to_string(),
        provider_name: "OpenAI Codex CLI".to_string(),
        ..Default::default()
    };

    for row in rows {
        if let Some((ws_cwd, mounted, root_dir)) = ws_filter {
            let cwd = row.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
            if !matches_strict_workspace(Path::new(cwd), ws_cwd, mounted, root_dir) {
                continue;
            }
        }
        let tokens = row.get("tokens_used").and_then(|v| v.as_u64()).unwrap_or(0);
        let model = row
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("codex")
            .to_string();
        let mut detail_opt: Option<(u64, u64, u64, u64)> = None;
        if let Some(rollout) = row.get("rollout_path").and_then(|v| v.as_str())
            && !rollout.is_empty()
            && let Ok(mut f) = File::open(rollout)
        {
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            let start = size.saturating_sub(512 * 1024);
            if f.seek(SeekFrom::Start(start)).is_ok() {
                let mut buf = Vec::new();
                if f.read_to_end(&mut buf).is_ok() {
                    let text = String::from_utf8_lossy(&buf);
                    for line in text.lines().rev() {
                        if !line.contains("\"total_token_usage\"") {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(line)
                            && let Some(u) = val
                                .get("payload")
                                .and_then(|p| p.get("info"))
                                .and_then(|i| i.get("total_token_usage"))
                        {
                            let raw_inp =
                                u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                            let cached = u
                                .get("cached_input_tokens")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0)
                                + u.get("cache_write_input_tokens")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                            // OpenAI 口径的 input_tokens 包含缓存命中的 token，减去 cached 与 agy/claude 口径对齐
                            let inp = raw_inp.saturating_sub(cached);
                            let outp = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                            let tot = u
                                .get("total_tokens")
                                .and_then(|v| v.as_u64())
                                .filter(|&t| t > 0)
                                .unwrap_or(inp + cached + outp);
                            detail_opt = Some((inp, cached, outp, tot));
                            break;
                        }
                    }
                }
            }
        }
        let (inp, cached, outp, tot) = detail_opt.unwrap_or((0, 0, 0, tokens));
        row_out.sessions += 1;
        row_out.steps += 1;
        row_out.input_tokens += inp;
        row_out.cached_tokens += cached;
        row_out.output_tokens += outp;
        row_out.total_tokens += tot;
        accumulate_model(model_map, model, "OpenAI Codex CLI", inp, cached, outp, tot);
    }

    let _ = sql_escape;
    if row_out.sessions == 0 && row_out.total_tokens == 0 {
        None
    } else {
        Some(row_out)
    }
}

fn collect_cursor_usage(
    home: &Path,
    cutoff: u64,
    model_map: &mut HashMap<(String, String), ModelUsageRow>,
) -> Option<ProviderUsageRow> {
    let db_path = home
        .join(".cursor")
        .join("ai-tracking")
        .join("ai-code-tracking.db");
    if !db_path.is_file() {
        return None;
    }

    let cutoff_ms = cutoff.saturating_mul(1000);
    let sess_sql = format!(
        "SELECT COUNT(*) AS cnt FROM conversation_summaries \
         WHERE (CASE WHEN updatedAt > 10000000000 THEN updatedAt ELSE updatedAt * 1000 END) >= {cutoff_ms};"
    );
    let sessions = run_sqlite_json(&db_path, &sess_sql)
        .and_then(|rows| {
            rows.first()
                .and_then(|r| r.get("cnt"))
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0) as usize;

    let steps_sql = format!(
        "SELECT COALESCE(NULLIF(model, ''), 'cursor-auto') AS model, COUNT(*) AS cnt \
         FROM ai_code_hashes \
         WHERE (CASE WHEN createdAt > 10000000000 THEN createdAt ELSE createdAt * 1000 END) >= {cutoff_ms} \
         GROUP BY COALESCE(NULLIF(model, ''), 'cursor-auto');"
    );
    let mut steps = 0u64;
    if let Some(rows) = run_sqlite_json(&db_path, &steps_sql) {
        for r in rows {
            let cnt = r.get("cnt").and_then(|v| v.as_u64()).unwrap_or(0);
            if cnt == 0 {
                continue;
            }
            let model = r
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("cursor-auto")
                .to_string();
            steps += cnt;
            let entry = model_map
                .entry(("Cursor Agent".to_string(), model.clone()))
                .or_insert_with(|| ModelUsageRow {
                    model,
                    provider_name: "Cursor Agent".to_string(),
                    ..Default::default()
                });
            entry.calls += cnt;
        }
    }

    if sessions == 0 && steps == 0 {
        None
    } else {
        Some(ProviderUsageRow {
            provider_id: "cursor-agent".to_string(),
            provider_name: "Cursor Agent".to_string(),
            sessions: sessions.max(usize::from(steps > 0)),
            steps,
            ..Default::default()
        })
    }
}

fn accumulate_model(
    map: &mut HashMap<(String, String), ModelUsageRow>,
    model: String,
    provider_name: &str,
    inp: u64,
    cached: u64,
    outp: u64,
    tot: u64,
) {
    let entry = map
        .entry((provider_name.to_string(), model.clone()))
        .or_insert_with(|| ModelUsageRow {
            model,
            provider_name: provider_name.to_string(),
            ..Default::default()
        });
    entry.input_tokens += inp;
    entry.cached_tokens += cached;
    entry.output_tokens += outp;
    entry.total_tokens += tot;
    entry.calls += 1;
}

fn file_mtime(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 将常见 RFC3339 时间戳（YYYY-MM-DDTHH:MM:SSZ）转换为 UNIX 秒
pub(crate) fn parse_rfc3339_unix(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;

    // Howard Hinnant civil-from-days inverse
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    (secs >= 0).then_some(secs as u64)
}

fn base64_decode_standard(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let decode_val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.chunks_exact(4) {
        let a = decode_val(chunk[0])?;
        let b = decode_val(chunk[1])?;
        let c = if chunk[2] == b'=' {
            0
        } else {
            decode_val(chunk[2])?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            decode_val(chunk[3])?
        };
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
    }
    Some(out)
}

#[cfg(target_os = "macos")]
fn read_macos_keychain_password(service: &str, account: Option<&str>) -> Option<String> {
    let mut cmd = Command::new("security");
    cmd.arg("find-generic-password").arg("-s").arg(service);
    if let Some(acct) = account {
        cmd.arg("-a").arg(acct);
    }
    cmd.arg("-w")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!val.is_empty()).then_some(val)
}

#[cfg(not(target_os = "macos"))]
fn read_macos_keychain_password(_service: &str, _account: Option<&str>) -> Option<String> {
    None
}

fn find_magpie_bin_opt() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mac_app = PathBuf::from("/Applications/magpie.app/Contents/MacOS/magpie");
        if mac_app.is_file() {
            return Some(mac_app);
        }
    }
    resolve_executable_in_env("magpie")
}

fn format_reset_unix_cst(resets_at_secs: u64, now_secs: u64) -> String {
    let cst_secs = (resets_at_secs + 8 * 3600) as i64;
    let total_days = cst_secs.div_euclid(86_400);
    let rem_secs = cst_secs.rem_euclid(86_400);
    let hh = rem_secs / 3600;
    let mm = (rem_secs % 3600) / 60;

    // Howard Hinnant civil_from_days
    let z = total_days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };

    let base = format!("{m:02}-{d:02} {hh:02}:{mm:02} 重置");
    if resets_at_secs > now_secs {
        let diff = resets_at_secs - now_secs;
        if diff >= 86_400 {
            format!(
                "{base} (剩余 {}天{}小时)",
                diff / 86_400,
                (diff % 86_400) / 3600
            )
        } else if diff >= 3600 {
            format!("{base} (剩余 {}小时{}分)", diff / 3600, (diff % 3600) / 60)
        } else {
            format!("{base} (剩余 {}分钟)", (diff / 60).max(1))
        }
    } else {
        base
    }
}

fn format_balance_string(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((num_part, rest)) = trimmed.split_once(' ')
        && let Ok(f) = num_part.parse::<f64>()
    {
        return if (f.fract()).abs() < 1e-6 {
            format!("{} {rest}", f as i64)
        } else {
            format!("{f:.2} {rest}")
        };
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        return if (f.fract()).abs() < 1e-6 {
            format!("{} credits", f as i64)
        } else {
            format!("{f:.2} credits")
        };
    }
    trimmed.to_string()
}

/// 通过官方 `codex app-server` JSON-RPC 获取实时额度与账号套餐（带 4 秒超时）
fn query_codex_app_server_quota(now_secs: u64) -> Option<AgentQuotaCard> {
    let bin = resolve_executable_in_env("codex")?;
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().flatten() {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });

    let init_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "arbiter",
                    "version": arbiter_workspace::CURRENT_VERSION,
                }
            }
        })
    );
    if stdin.write_all(init_req.as_bytes()).is_err() || stdin.flush().is_err() {
        let _ = child.kill();
        return None;
    }

    let start = Instant::now();
    let timeout = Duration::from_secs(4);
    let mut init_ok = false;
    while start.elapsed() < timeout {
        if let Ok(v) = rx.recv_timeout(Duration::from_millis(120))
            && v.get("id").and_then(|x| x.as_i64()) == Some(1)
        {
            init_ok = true;
            break;
        }
    }
    if !init_ok {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    let query_reqs = concat!(
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/read\",\"params\":{\"refreshToken\":false}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"account/rateLimits/read\",\"params\":null}\n"
    );
    let _ = stdin.write_all(query_reqs.as_bytes());
    let _ = stdin.flush();

    let mut acct_res: Option<Value> = None;
    let mut rate_res: Option<Value> = None;
    while start.elapsed() < timeout && (acct_res.is_none() || rate_res.is_none()) {
        if let Ok(v) = rx.recv_timeout(Duration::from_millis(120)) {
            match v.get("id").and_then(|x| x.as_i64()) {
                Some(2) => acct_res = v.get("result").cloned(),
                Some(3) => rate_res = v.get("result").cloned(),
                _ => {}
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    let rate = rate_res?;
    let mut card = AgentQuotaCard {
        agent_id: "codex".to_string(),
        agent_name: "OpenAI Codex CLI".to_string(),
        is_installed_agent: true,
        refresh_key: Some("codex".to_string()),
        ..Default::default()
    };

    if let Some(acct) = acct_res.as_ref().and_then(|r| r.get("account")) {
        card.user_label = acct
            .get("email")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        card.plan_label = acct
            .get("planType")
            .and_then(|v| v.as_str())
            .map(str::to_string);
    }

    if let Some(rl) = rate.get("rateLimits") {
        if card.plan_label.is_none() {
            card.plan_label = rl
                .get("planType")
                .and_then(|v| v.as_str())
                .map(str::to_string);
        }
        parse_codex_rl_windows(rl, &mut card, now_secs);
    }
    if let Some(cnt) = rate
        .get("rateLimitResetCredits")
        .and_then(|r| r.get("availableCount"))
        .and_then(|v| v.as_u64())
    {
        card.reset_cards = Some(cnt as u32);
    }
    Some(card)
}

fn parse_codex_rl_windows(rl: &Value, card: &mut AgentQuotaCard, now_secs: u64) {
    for (field, default_name, is_aside) in [
        ("primary", "主限额窗口", false),
        ("secondary", "辅助限额窗口", true),
    ] {
        let Some(win) = rl.get(field).filter(|v| v.is_object()) else {
            continue;
        };
        let used = win
            .get("usedPercent")
            .or_else(|| win.get("used_percent"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let remaining = (100.0 - used).clamp(0.0, 100.0);
        let mins = win
            .get("windowDurationMins")
            .or_else(|| win.get("window_minutes"))
            .and_then(|v| v.as_u64());
        let name = match mins {
            Some(10080) => "7 天限额".to_string(),
            Some(300) => "5 小时限额".to_string(),
            Some(m) if m >= 1440 => format!("{} 天限额", m / 1440),
            Some(m) if m >= 60 => format!("{} 小时限额", m / 60),
            _ => default_name.to_string(),
        };
        let resets_at_label = win
            .get("resetsAt")
            .or_else(|| win.get("resets_at"))
            .and_then(|v| v.as_u64())
            .map(|ts| format_reset_unix_cst(ts, now_secs));
        card.windows.push(QuotaWindowItem {
            name,
            used_percent: used,
            remaining_percent: remaining,
            display: None,
            resets_at_label,
            is_aside,
        });
    }
    if let Some(credits) = rl.get("credits").filter(|v| v.is_object())
        && let Some(bal) = credits.get("balance").and_then(|v| v.as_str())
    {
        card.balance_label = Some(format_balance_string(bal));
    }
}

/// 从最近 Codex rollout JSONL 回退读取 rate_limits 快照
fn collect_codex_rollout_quota_fallback(home: &Path, now_secs: u64) -> Option<AgentQuotaCard> {
    let sessions_dir = home.join(".codex").join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let mut jsonls: Vec<(u64, PathBuf)> = Vec::new();
    collect_recent_jsonl_files(&sessions_dir, &mut jsonls, 0);
    jsonls.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in jsonls.into_iter().take(3) {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        for line in raw.lines().rev() {
            if !line.contains("rate_limits") {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(line)
                && let Some(rl) = val.get("payload").and_then(|p| p.get("rate_limits"))
                && rl.is_object()
            {
                let mut card = AgentQuotaCard {
                    agent_id: "codex".to_string(),
                    agent_name: "OpenAI Codex CLI".to_string(),
                    is_installed_agent: true,
                    plan_label: rl
                        .get("plan_type")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    note: Some("来自最近本地会话速率快照".to_string()),
                    refresh_key: Some("codex".to_string()),
                    ..Default::default()
                };
                parse_codex_rl_windows(rl, &mut card, now_secs);
                if !card.windows.is_empty() || card.balance_label.is_some() {
                    return Some(card);
                }
            }
        }
    }
    None
}

fn collect_recent_jsonl_files(dir: &Path, out: &mut Vec<(u64, PathBuf)>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_recent_jsonl_files(&p, out, depth + 1);
        } else if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            out.push((file_mtime(&p), p));
        }
    }
}

fn non_empty_trimmed(val: Option<&Value>) -> Option<&str> {
    val.and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn read_native_claude_model(home: &Path) -> Option<String> {
    let raw = fs::read_to_string(home.join(".claude").join("settings.json")).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    non_empty_trimmed(val.get("model"))
        .or_else(|| non_empty_trimmed(val.get("env").and_then(|e| e.get("ANTHROPIC_MODEL"))))
        .map(str::to_string)
}

fn read_native_claude_meta(home: &Path) -> (Option<String>, Option<String>) {
    let mut route = None;
    if let Ok(raw) = fs::read_to_string(home.join(".claude").join("settings.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let model = non_empty_trimmed(val.get("model"));
        let base_host = val
            .get("env")
            .and_then(|e| e.get("ANTHROPIC_BASE_URL"))
            .and_then(|v| v.as_str())
            .and_then(|u| u.split("//").nth(1))
            .and_then(|s| s.split('/').next());
        route = match (model, base_host) {
            (Some(m), Some(h)) => Some(format!("{m} · {h}")),
            (Some(m), None) => Some(m.to_string()),
            (None, Some(h)) => Some(format!("自定义端点 · {h}")),
            _ => None,
        };
    }

    let mut plan = None;
    let creds_json = fs::read_to_string(home.join(".claude").join(".credentials.json"))
        .ok()
        .or_else(|| read_macos_keychain_password("Claude Code-credentials", None));
    if let Some(raw) = creds_json
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(oauth) = val.get("claudeAiOauth")
    {
        plan = non_empty_trimmed(oauth.get("subscriptionType")).map(str::to_string);
    }
    (route, plan)
}

fn read_native_agy_raw_model(home: &Path) -> Option<String> {
    let raw = fs::read_to_string(
        home.join(".gemini")
            .join("antigravity-cli")
            .join("settings.json"),
    )
    .ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    non_empty_trimmed(val.get("model"))
        .or_else(|| {
            val.get("model").and_then(|m| {
                non_empty_trimmed(m.get("id"))
                    .or_else(|| non_empty_trimmed(m.get("model")))
                    .or_else(|| non_empty_trimmed(m.get("name")))
            })
        })
        .map(str::to_string)
}

fn resolve_agy_display_name_to_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_valid_cli_model_id(trimmed) {
        return Some(trimmed.to_string());
    }
    let cache = load_model_cache();
    if let Some(entry) = cache.entries.get("agy")
        && let Some(matched) = entry.models.iter().find(|m| {
            m.name
                .as_deref()
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(trimmed))
                && is_valid_cli_model_id(&m.id)
        })
    {
        return Some(matched.id.clone());
    }
    let known_id = match trimmed.to_ascii_lowercase().as_str() {
        "orchestrator (neon)" => Some("gemini-pro-orchestrator-neon"),
        "orchestrator (carbon)" => Some("gemini-pro-orchestrator"),
        "orchestrator (argon)" => Some("gemini-pro-orchestrator-argon"),
        _ => None,
    };
    known_id
        .filter(|id| is_valid_cli_model_id(id))
        .map(str::to_string)
}

fn read_native_agy_route(home: &Path) -> Option<String> {
    read_native_agy_raw_model(home).and_then(|raw| resolve_agy_display_name_to_model_id(&raw))
}

fn read_native_codex_model(home: &Path) -> Option<String> {
    let raw = fs::read_to_string(home.join(".codex").join("config.toml")).ok()?;
    let val: toml::Value = toml::from_str(&raw).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn read_native_agy_meta(home: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let agy_dir = home.join(".gemini").join("antigravity-cli");
    let route = read_native_agy_route(home).or_else(|| read_native_agy_raw_model(home));
    let mut user = None;
    let mut plan = None;

    if let Some(raw) = read_macos_keychain_password("gemini", Some("antigravity"))
        .or_else(|| read_macos_keychain_password("gemini", None))
    {
        let json_str = if let Some(b64) = raw.strip_prefix("go-keyring-base64:") {
            base64_decode_standard(b64).and_then(|bytes| String::from_utf8(bytes).ok())
        } else {
            Some(raw)
        };
        if let Some(s) = json_str
            && let Ok(val) = serde_json::from_str::<Value>(&s)
        {
            user = val
                .get("id_token_email")
                .or_else(|| val.get("email"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string);
        }
    }

    if user.is_none()
        && let Ok(raw) = fs::read_to_string(agy_dir.join("oauth_creds.json"))
            .or_else(|_| fs::read_to_string(home.join(".gemini").join("oauth_creds.json")))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        user = val
            .get("email")
            .or_else(|| val.get("account_email"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    if user.is_none()
        && let Ok(raw) = fs::read_to_string(home.join(".gemini").join("google_accounts.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        user = val
            .get("active")
            .and_then(|v| v.as_str())
            .or_else(|| {
                val.get("old")
                    .and_then(|a| a.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|v| v.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    if let Some(magpie) = find_magpie_bin_opt()
        && let Ok(out) = Command::new(magpie)
            .args(["accounts", "agy-cli", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(first) = val.as_array().and_then(|a| a.first())
    {
        if user.is_none() {
            user = first
                .get("user")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        plan = first
            .get("plan")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    if plan.is_none() && (user.is_some() || agy_dir.join("oauth_creds.json").is_file()) {
        plan = Some("Google AI / Antigravity".to_string());
    }
    (route, user, plan)
}

fn extract_gemini_model(val: &Value) -> Option<String> {
    non_empty_trimmed(val.get("model").and_then(|m| m.get("name").or(Some(m)))).map(str::to_string)
}

fn read_native_gemini_model(home: &Path) -> Option<String> {
    let raw = fs::read_to_string(home.join(".gemini").join("settings.json")).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    extract_gemini_model(&val)
}

fn read_native_gemini_meta(home: &Path) -> (Option<String>, Option<String>) {
    let mut route = None;
    let mut plan = None;
    if let Ok(raw) = fs::read_to_string(home.join(".gemini").join("settings.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        route = extract_gemini_model(&val);
        plan = non_empty_trimmed(
            val.get("security")
                .and_then(|s| s.get("auth"))
                .and_then(|a| a.get("selectedType")),
        )
        .map(str::to_string);
    }
    (route, plan)
}

fn extract_first_nonempty_str(obj: &Value, keys: &[&str]) -> Option<String> {
    for &k in keys {
        if let Some(s) = obj
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn read_native_grok_token(home: &Path) -> Option<String> {
    let auth_path = home.join(".grok").join("auth.json");
    if let Ok(raw) = fs::read_to_string(&auth_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let keys = ["key", "accessToken", "access_token", "token", "apiKey"];
        if let Some(tok) = extract_first_nonempty_str(&val, &keys) {
            return Some(tok);
        }
        if let Some(map) = val.as_object() {
            for sub in map.values() {
                if sub.is_object()
                    && let Some(tok) = extract_first_nonempty_str(sub, &keys)
                {
                    return Some(tok);
                }
            }
        }
    }
    std::env::var("XAI_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_native_grok_meta(home: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let auth_path = home.join(".grok").join("auth.json");
    let mut user = None;
    let mut plan = None;
    if let Ok(raw) = fs::read_to_string(&auth_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        user = extract_first_nonempty_str(&val, &["email", "username", "handle"]);
        plan = extract_first_nonempty_str(&val, &["plan", "tier"]);
        let mut has_nested_account = false;
        if let Some(map) = val.as_object() {
            for sub in map.values() {
                if !sub.is_object() {
                    continue;
                }
                has_nested_account = true;
                if user.is_none() {
                    user = extract_first_nonempty_str(sub, &["email", "username", "handle"]);
                }
                if plan.is_none() {
                    plan = extract_first_nonempty_str(sub, &["plan", "tier"]);
                }
            }
        }
        if plan.is_none() && (user.is_some() || has_nested_account) {
            plan = Some("SuperGrok / X Auth".to_string());
        }
    }
    let route = if std::env::var_os("XAI_API_KEY").is_some_and(|v| !v.is_empty()) {
        Some("XAI_API_KEY".to_string())
    } else {
        None
    };
    (route, user, plan)
}

fn read_native_cursor_model(home: &Path) -> Option<String> {
    let raw = fs::read_to_string(home.join(".cursor").join("cli-config.json")).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    non_empty_trimmed(
        val.get("model")
            .and_then(|m| m.get("modelId").or_else(|| m.get("displayName")).or(Some(m)))
            .or_else(|| val.get("selectedModel").and_then(|m| m.get("modelId"))),
    )
    .filter(|s| *s != "default")
    .map(str::to_string)
}

const NATIVE_MODEL_CACHE_TTL: Duration = Duration::from_secs(30);

type NativeModelCacheMap = HashMap<String, (Instant, Option<String>)>;

static NATIVE_MODEL_CACHE: OnceLock<RwLock<NativeModelCacheMap>> = OnceLock::new();

fn native_model_cache_store() -> &'static RwLock<NativeModelCacheMap> {
    NATIVE_MODEL_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn detect_native_default_model_in_home(provider_id: &str, home: &Path) -> Option<String> {
    let candidate = match provider_id.trim() {
        "claude" => read_native_claude_model(home),
        "agy" => read_native_agy_route(home),
        "codex" => read_native_codex_model(home),
        "gemini" => read_native_gemini_model(home),
        "cursor-agent" => read_native_cursor_model(home),
        _ => None,
    };
    candidate.filter(|id| is_valid_cli_model_id(id))
}

fn detect_native_default_model_cached_with(
    cache: &RwLock<NativeModelCacheMap>,
    provider_id: &str,
    resolve_home: impl FnOnce() -> Option<PathBuf>,
    now: Instant,
    ttl: Duration,
) -> Option<String> {
    let key = provider_id.trim();
    if key.is_empty() {
        return None;
    }
    if let Ok(guard) = cache.read()
        && let Some((cached_at, model)) = guard.get(key)
        && now.saturating_duration_since(*cached_at) < ttl
    {
        return model.clone();
    }
    let detected = resolve_home().and_then(|home| detect_native_default_model_in_home(key, &home));
    if let Ok(mut guard) = cache.write() {
        guard.insert(key.to_string(), (now, detected.clone()));
    }
    detected
}

/// 只读探测指定 CLI Provider 在本机原生配置文件中的默认模型名（纯模型名，含 30 秒 TTL 内存缓存）
pub fn detect_native_default_model(provider_id: &str) -> Option<String> {
    detect_native_default_model_cached_with(
        native_model_cache_store(),
        provider_id,
        user_home_dir,
        Instant::now(),
        NATIVE_MODEL_CACHE_TTL,
    )
}

fn read_native_cursor_meta(home: &Path) -> (Option<String>, Option<String>) {
    let mut route = None;
    let mut user = None;
    if let Ok(raw) = fs::read_to_string(home.join(".cursor").join("cli-config.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        route = val
            .get("model")
            .and_then(|m| {
                m.get("displayName")
                    .or_else(|| m.get("modelId"))
                    .or(Some(m))
            })
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "default")
            .map(str::to_string)
            .or_else(|| {
                val.get("selectedModel")
                    .and_then(|m| m.get("modelId"))
                    .and_then(|v| v.as_str())
                    .map(|s| if s == "default" { "Auto" } else { s })
                    .map(str::to_string)
            });
        user = val
            .get("authInfo")
            .and_then(|a| a.get("email"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    (route, user)
}

fn cursor_vscdb_path(home: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        return Some(
            home.join("Library")
                .join("Application Support")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    #[cfg(target_os = "linux")]
    {
        return Some(
            home.join(".config")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return Some(
                PathBuf::from(appdata)
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            );
        }
        return None;
    }
    #[allow(unreachable_code)]
    None
}

fn read_cursor_access_token(home: &Path) -> Option<String> {
    read_macos_keychain_password("cursor-access-token", None).or_else(|| {
        let db = cursor_vscdb_path(home)?;
        if !db.is_file() {
            return None;
        }
        let rows = run_sqlite_json(
            &db,
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken' LIMIT 1;",
        )?;
        rows.first()
            .and_then(|r| r.get("value"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

fn parse_cursor_millis_ts(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    let ms = v
        .as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))?;
    Some(if ms > 10_000_000_000 { ms / 1000 } else { ms })
}

fn run_curl_json(
    url: &str,
    method: &str,
    headers: &[(&str, String)],
    body: Option<&str>,
    timeout_secs: u64,
) -> Option<(u16, Value)> {
    let curl_bin = resolve_executable_in_env("curl").unwrap_or_else(|| PathBuf::from("curl"));
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-sS",
        "-X",
        method,
        "--max-time",
        &timeout_secs.to_string(),
        "-w",
        "\n%{http_code}",
    ]);
    for (k, v) in headers {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    if let Some(b) = body {
        cmd.arg("-d").arg(b);
    }
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let (json_part, code_str) = raw.rsplit_once('\n')?;
    let status = code_str.trim().parse::<u16>().ok()?;
    let val = serde_json::from_str::<Value>(json_part.trim()).unwrap_or(Value::Null);
    Some((status, val))
}

/// 参考 magpie 实现：按需请求 Cursor 账单接口获取套餐与周期用量
fn query_cursor_live_quota(card: &mut AgentQuotaCard, token: &str, now_secs: u64) -> Result<(), u16> {
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("Connect-Protocol-Version", "1".to_string()),
        ("Content-Type", "application/json".to_string()),
    ];

    if let Some((200, plan_resp)) = run_curl_json(
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetPlanInfo",
        "POST",
        &headers,
        Some("{}"),
        6,
    ) && let Some(info) = plan_resp.get("planInfo")
    {
        let pname = info.get("planName").and_then(|v| v.as_str()).map(str::trim);
        let price = info.get("price").and_then(|v| v.as_str()).map(str::trim);
        card.plan_label = match (pname, price) {
            (Some(n), Some(p)) if !n.is_empty() && !p.is_empty() => Some(format!("{n} ({p})")),
            (Some(n), _) if !n.is_empty() => Some(n.to_string()),
            _ => card.plan_label.clone(),
        };
    }

    let Some((status, usage)) = run_curl_json(
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        "POST",
        &headers,
        Some("{}"),
        6,
    ) else {
        return Err(0);
    };
    if status != 200 {
        return Err(status);
    }

    let resets_at_label = parse_cursor_millis_ts(usage.get("billingCycleEnd"))
        .map(|ts| format_reset_unix_cst(ts, now_secs));

    if let Some(pu) = usage.get("planUsage") {
        let remaining_cents = pu.get("remaining").and_then(|v| v.as_f64());
        let limit_cents = pu.get("limit").and_then(|v| v.as_f64());
        let tot_used = pu
            .get("totalPercentUsed")
            .and_then(|v| v.as_f64())
            .or_else(|| match (remaining_cents, limit_cents) {
                (Some(rem), Some(lim)) if lim > 0.0 => Some(((lim - rem) / lim) * 100.0),
                _ => None,
            });
        if let Some(raw_used) = tot_used {
            let used = raw_used.clamp(0.0, 100.0);
            let display = match (remaining_cents, limit_cents) {
                (Some(rem), Some(lim)) if lim > 0.0 => {
                    Some(format!("余 ${:.2} / ${:.2}", (rem / 100.0).max(0.0), lim / 100.0))
                }
                _ => None,
            };
            card.windows.push(QuotaWindowItem {
                name: "套餐总用量 (Total)".to_string(),
                used_percent: used,
                remaining_percent: (100.0 - used).clamp(0.0, 100.0),
                display,
                resets_at_label: resets_at_label.clone(),
                is_aside: false,
            });
        }
        if let Some(auto_used) = pu.get("autoPercentUsed").and_then(|v| v.as_f64()) {
            let used = auto_used.clamp(0.0, 100.0);
            card.windows.push(QuotaWindowItem {
                name: "Cursor Auto 模型".to_string(),
                used_percent: used,
                remaining_percent: (100.0 - used).clamp(0.0, 100.0),
                display: None,
                resets_at_label: resets_at_label.clone(),
                is_aside: false,
            });
        }
        if let Some(api_used) = pu.get("apiPercentUsed").and_then(|v| v.as_f64()) {
            let used = api_used.clamp(0.0, 100.0);
            card.windows.push(QuotaWindowItem {
                name: "API / 其他模型".to_string(),
                used_percent: used,
                remaining_percent: (100.0 - used).clamp(0.0, 100.0),
                display: None,
                resets_at_label: resets_at_label.clone(),
                is_aside: true,
            });
        }
        if let Some(bonus_cents) = pu.get("bonusSpend").and_then(|v| v.as_u64())
            && bonus_cents > 0
        {
            card.balance_label = Some(format!("赠送额度 +${:.2}", bonus_cents as f64 / 100.0));
        }
    }

    if let Some(sl) = usage.get("spendLimitUsage")
        && let (Some(rem), Some(lim)) = (
            sl.get("individualRemaining").and_then(|v| v.as_f64()),
            sl.get("individualLimit").and_then(|v| v.as_f64()),
        )
        && lim > 0.0
    {
        let used = (((lim - rem) / lim) * 100.0).clamp(0.0, 100.0);
        card.windows.push(QuotaWindowItem {
            name: "个人消费上限 (Spend Limit)".to_string(),
            used_percent: used,
            remaining_percent: (100.0 - used).clamp(0.0, 100.0),
            display: Some(format!("余 ${:.2} / ${:.2}", (rem / 100.0).max(0.0), lim / 100.0)),
            resets_at_label,
            is_aside: true,
        });
    }

    if let Some(msg) = usage
        .get("displayMessage")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        card.note = Some(format!("{msg}（仅点击刷新按需查询）"));
    } else {
        card.note = Some("已通过 Cursor 账单接口获取当前周期用量（仅点击刷新按需查询）".to_string());
    }
    Ok(())
}

/// 参考 magpie 实现：按需请求 Grok 官方 `cli-chat-proxy` 账单接口
fn query_grok_live_quota(card: &mut AgentQuotaCard, token: &str, now_secs: u64) -> Result<(), u16> {
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("Accept", "application/json".to_string()),
        ("x-grok-client-version", "1.0.98".to_string()),
    ];
    let Some((status, resp)) = run_curl_json(
        "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
        "GET",
        &headers,
        None,
        6,
    ) else {
        return Err(0);
    };
    if status != 200 {
        return Err(status);
    }

    let cfg = resp.get("config").unwrap_or(&resp);
    if let Some(tier) = extract_first_nonempty_str(cfg, &["subscription_tier", "subscriptionTier"]) {
        card.plan_label = Some(tier);
    }

    let period_obj = cfg.get("currentPeriod");
    let period_type = period_obj
        .and_then(|p| p.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let period_name = match period_type {
        "USAGE_PERIOD_TYPE_WEEKLY" => "当前周额度",
        "USAGE_PERIOD_TYPE_MONTHLY" => "当前月额度",
        "USAGE_PERIOD_TYPE_DAILY" => "当前日额度",
        _ => "当前周期额度",
    };

    let end_iso = period_obj
        .and_then(|p| p.get("end"))
        .and_then(|v| v.as_str())
        .or_else(|| cfg.get("billingPeriodEnd").and_then(|v| v.as_str()));
    let resets_at_label = end_iso
        .and_then(parse_rfc3339_unix)
        .filter(|&ts| ts > 86_400)
        .map(|ts| format_reset_unix_cst(ts, now_secs));

    let credit_used_opt = cfg
        .get("creditUsagePercent")
        .and_then(|v| v.as_f64())
        .or_else(|| {
            cfg.get("isUnifiedBillingUser")
                .and_then(|v| v.as_bool())
                .filter(|&b| b)
                .map(|_| 0.0)
        });
    if let Some(raw_used) = credit_used_opt {
        let used = raw_used.clamp(0.0, 100.0);
        card.windows.push(QuotaWindowItem {
            name: period_name.to_string(),
            used_percent: used,
            remaining_percent: (100.0 - used).clamp(0.0, 100.0),
            display: None,
            resets_at_label: resets_at_label.clone(),
            is_aside: false,
        });
    }

    let od_cap = cfg
        .get("onDemandCap")
        .and_then(|o| o.get("val"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let od_used = cfg
        .get("onDemandUsed")
        .and_then(|o| o.get("val"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if od_cap > 0.0 {
        let used = ((od_used / od_cap) * 100.0).clamp(0.0, 100.0);
        card.windows.push(QuotaWindowItem {
            name: "按需额度 (On-Demand)".to_string(),
            used_percent: used,
            remaining_percent: (100.0 - used).clamp(0.0, 100.0),
            display: Some(format!("{od_used:.0} / {od_cap:.0}")),
            resets_at_label,
            is_aside: true,
        });
    }

    if let Some(prepaid) = cfg
        .get("prepaidBalance")
        .and_then(|o| o.get("val"))
        .and_then(|v| v.as_f64())
        && prepaid > 0.0
    {
        card.balance_label = Some(format!("预付余额 {prepaid:.2}"));
    }

    if card.windows.is_empty() {
        return Err(0);
    }
    card.note = Some("已通过 Grok 官方账单接口获取当前周期用量（仅点击刷新按需查询）".to_string());
    Ok(())
}

/// 0ms 生成当前已启用 Agent 的未查询初始卡片（不触发外部工具或网络调用）
pub fn init_unqueried_agent_cards(active_agents: &[(String, String)]) -> Vec<AgentQuotaCard> {
    active_agents
        .iter()
        .map(|(agent_id, agent_name)| AgentQuotaCard {
            agent_id: agent_id.clone(),
            agent_name: agent_name.clone(),
            is_installed_agent: true,
            queried: false,
            refresh_key: Some(agent_id.clone()),
            note: Some("点击卡片按需查询账号与配额余量".to_string()),
            ..Default::default()
        })
        .collect()
}

/// 执行 CLI 子命令并带超时读取标准输出文本
fn run_cli_stdout_with_timeout(bin: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let Ok(bytes) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let status = child.wait().ok()?;
    if !status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&bytes).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// 通过官方 `cursor-agent about` 读取当前模型、订阅档位与账号邮箱
fn query_cursor_cli_about_meta(
    timeout: Duration,
) -> (Option<String>, Option<String>, Option<String>) {
    let Some(bin) = resolve_executable_in_env("cursor-agent") else {
        return (None, None, None);
    };
    let Some(text) = run_cli_stdout_with_timeout(&bin, &["about"], timeout) else {
        return (None, None, None);
    };
    let mut route = None;
    let mut user = None;
    let mut plan = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Model")
            && rest.starts_with(char::is_whitespace)
        {
            let v = rest.trim();
            if !v.is_empty() {
                route = Some(v.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Subscription Tier")
            && rest.starts_with(char::is_whitespace)
        {
            let v = rest.trim();
            if !v.is_empty() {
                plan = Some(v.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("User Email")
            && rest.starts_with(char::is_whitespace)
        {
            let v = rest.trim();
            if !v.is_empty() {
                user = Some(v.to_string());
            }
        }
    }
    (route, user, plan)
}

/// 执行官方 `agy usage --json`（或回退 `-p /usage --output-format json`）并带超时解析 JSON
fn run_agy_usage_json_cmd(bin: &Path, args: &[&str], timeout: Duration) -> Option<Value> {
    let text = run_cli_stdout_with_timeout(bin, args, timeout)?;
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Some(v);
    }
    for line in trimmed.lines().rev() {
        let l = line.trim();
        if l.starts_with('{')
            && let Ok(v) = serde_json::from_str::<Value>(l)
        {
            return Some(v);
        }
    }
    None
}

fn parse_agy_usage_windows(val: &Value, now_secs: u64) -> Option<Vec<QuotaWindowItem>> {
    let groups = val.pointer("/command/data/groups")?.as_array()?;
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Antigravity");
        let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) else {
            continue;
        };

        let mut group_items: Vec<(u8, QuotaWindowItem)> = Vec::new();
        for bucket in buckets {
            let Some(frac) = bucket.get("remaining_fraction").and_then(|v| v.as_f64()) else {
                continue;
            };
            let remaining_percent = (frac * 100.0).clamp(0.0, 100.0);
            let used_percent = (100.0 - remaining_percent).clamp(0.0, 100.0);
            let win_kind = bucket.get("window").and_then(|v| v.as_str()).unwrap_or("");
            let bucket_name = bucket
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("配额");
            let (order, label) = match win_kind {
                "5h" => (0u8, format!("{group_name} · 5 小时限额")),
                "weekly" => (1u8, format!("{group_name} · 7 天限额")),
                _ => (2u8, format!("{group_name} · {bucket_name}")),
            };
            let resets_at_label = bucket
                .get("reset_time")
                .and_then(|v| v.as_str())
                .and_then(parse_rfc3339_unix)
                .filter(|&ts| ts > 86_400)
                .map(|ts| format_reset_unix_cst(ts, now_secs));
            group_items.push((
                order,
                QuotaWindowItem {
                    name: label,
                    used_percent,
                    remaining_percent,
                    display: None,
                    resets_at_label,
                    is_aside: false,
                },
            ));
        }
        group_items.sort_by_key(|(order, _)| *order);
        windows.extend(group_items.into_iter().map(|(_, item)| item));
    }
    (!windows.is_empty()).then_some(windows)
}

/// 通过官方 `agy usage --json`（回退 `agy -p /usage --output-format json`）获取实时配额窗口
fn query_agy_cli_quota_windows(now_secs: u64) -> Option<Vec<QuotaWindowItem>> {
    let bin = resolve_executable_in_env("agy")?;
    let timeout = Duration::from_secs(12);
    if let Some(val) = run_agy_usage_json_cmd(&bin, &["usage", "--json"], timeout)
        && let Some(windows) = parse_agy_usage_windows(&val, now_secs)
    {
        return Some(windows);
    }
    if let Some(val) =
        run_agy_usage_json_cmd(&bin, &["-p", "/usage", "--output-format", "json"], timeout)
        && let Some(windows) = parse_agy_usage_windows(&val, now_secs)
    {
        return Some(windows);
    }
    None
}

/// 仅按单个 Agent 原生配置文件 / 官方协议按需读取（严格规避非官方直连外部私有接口带来的风控风险）
pub fn query_single_agent_native_quota(agent_id: &str, agent_name: &str) -> AgentQuotaCard {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let home = user_home_dir();

    let mut card = AgentQuotaCard {
        agent_id: agent_id.to_string(),
        agent_name: agent_name.to_string(),
        is_installed_agent: true,
        queried: true,
        refresh_key: Some(agent_id.to_string()),
        ..Default::default()
    };

    match agent_id {
        "codex" => {
            let route_model = home.as_deref().and_then(read_native_codex_model);
            let native = query_codex_app_server_quota(now_secs).or_else(|| {
                home.as_deref()
                    .and_then(|h| collect_codex_rollout_quota_fallback(h, now_secs))
            });
            if let Some(mut nat) = native {
                nat.agent_name = agent_name.to_string();
                nat.queried = true;
                nat.route_label = route_model;
                return nat;
            }
            card.route_label = route_model;
            card.is_error = true;
            card.note =
                Some("未读取到 Codex 登录态或额度信息，请确认已执行 `codex login`".to_string());
        }
        "claude" => {
            if let Some(h) = home.as_deref() {
                let (route, plan) = read_native_claude_meta(h);
                card.route_label = route;
                card.plan_label = plan;
            }
            card.note = Some(
                "已采用零风控本地只读模式读取原生配置（详细用量可查看「本地 Token 消耗」）"
                    .to_string(),
            );
        }
        "agy" => {
            if let Some(h) = home.as_deref() {
                let (route, user, plan) = read_native_agy_meta(h);
                card.route_label = route;
                card.user_label = user;
                card.plan_label = plan;
            }
            if let Some(windows) = query_agy_cli_quota_windows(now_secs) {
                card.windows = windows;
                card.note = Some(
                    "已通过官方 `agy usage --json` 获取实时配额窗口（零外部私有接口）".to_string(),
                );
            } else {
                card.note = Some(
                    "未能通过 `agy usage --json` 获取实时配额，请确认 `agy` 已登录并升级至最新版本"
                        .to_string(),
                );
            }
        }
        "gemini" => {
            if let Some(h) = home.as_deref() {
                let (route, plan) = read_native_gemini_meta(h);
                card.route_label = route;
                card.plan_label = plan;
            }
            card.note = Some(
                "已读取 ~/.gemini/settings.json 原生配置（详细用量可查看「本地 Token 消耗」）"
                    .to_string(),
            );
        }
        "grok" => {
            if let Some(h) = home.as_deref() {
                let (route, user, plan) = read_native_grok_meta(h);
                card.route_label = route;
                card.user_label = user;
                card.plan_label = plan;
                if let Some(tok) = read_native_grok_token(h) {
                    match query_grok_live_quota(&mut card, &tok, now_secs) {
                        Ok(()) => {}
                        Err(401 | 403) => {
                            card.is_error = true;
                            card.note = Some(
                                "Grok 登录令牌已过期或无权限，请在终端执行 `grok login` 刷新登录态"
                                    .to_string(),
                            );
                        }
                        Err(_) => {
                            card.note = Some(
                                "已读取 Grok 本地登录态，但暂未拉取到实时账单配额（请检查网络或确认账号已开通套餐）"
                                    .to_string(),
                            );
                        }
                    }
                } else {
                    card.note = Some(
                        "尚未检测到 ~/.grok/auth.json 或 XAI_API_KEY，请在终端运行 `grok login` 登录"
                            .to_string(),
                    );
                }
            }
        }
        "cursor-agent" => {
            if let Some(h) = home.as_deref() {
                let (route, user) = read_native_cursor_meta(h);
                card.route_label = route;
                card.user_label = user;
            }
            let (cli_route, cli_user, cli_plan) =
                query_cursor_cli_about_meta(Duration::from_secs(5));
            if cli_route.is_some() {
                card.route_label = cli_route;
            }
            if cli_user.is_some() {
                card.user_label = cli_user;
            }
            if cli_plan.is_some() {
                card.plan_label = cli_plan;
            }
            if let Some(tok) = home.as_deref().and_then(read_cursor_access_token) {
                match query_cursor_live_quota(&mut card, &tok, now_secs) {
                    Ok(()) => {}
                    Err(401 | 403) => {
                        card.is_error = true;
                        card.note = Some(
                            "Cursor 登录凭据已过期，请执行 `cursor-agent login` 或重新登录 Cursor 客户端"
                                .to_string(),
                        );
                    }
                    Err(_) => {
                        card.note = Some(
                            "已读取 `cursor-agent about` 订阅档位，实时账单接口暂不可达（可查看「本地 Token 消耗」）"
                                .to_string(),
                        );
                    }
                }
            } else {
                card.note = Some(
                    "已读取 `cursor-agent about` 订阅档位；未检测到 Keychain / Cursor 客户端访问令牌"
                        .to_string(),
                );
            }
        }
        _ => {
            card.note = Some(
                "该 Agent 暂无公开实时余量查询接口，可切换至「本地 Token 消耗」查看历史明细"
                    .to_string(),
            );
        }
    }

    card
}

/// 兼容旧调用：按已启用列表返回未查询初始卡片（如需实时余量需由用户逐卡片点击触发）
pub fn collect_agent_quotas(active_agents: &[(String, String)]) -> Vec<AgentQuotaCard> {
    init_unqueried_agent_cards(active_agents)
}

/// 兼容旧调用：单个 Agent 原生按需查询
pub fn refresh_single_agent_quota(
    agent_id: &str,
    agent_name: &str,
    _refresh_key: &str,
) -> Option<AgentQuotaCard> {
    Some(query_single_agent_native_quota(agent_id, agent_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "arbiter-usage-test-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp home");
            Self(dir)
        }

        fn write_file(&self, rel: &str, content: &str) {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(path, content).expect("write test config");
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detect_claude_model_strips_base_url_while_meta_preserves_route() {
        let home = TempHome::new("claude");
        home.write_file(
            ".claude/settings.json",
            r#"{
  "model": " claude-sonnet-4-20250514 ",
  "env": {
    "ANTHROPIC_BASE_URL": "https://relay.example.com/v1"
  }
}"#,
        );

        assert_eq!(
            detect_native_default_model_in_home("claude", &home.0).as_deref(),
            Some("claude-sonnet-4-20250514")
        );
        let (route, _) = read_native_claude_meta(&home.0);
        assert_eq!(
            route.as_deref(),
            Some("claude-sonnet-4-20250514 · relay.example.com")
        );

        // 仅配置自定义端点而无模型字段时，纯模型探测返回 None，meta 仍展示自定义端点
        home.write_file(
            ".claude/settings.json",
            r#"{
  "env": {
    "ANTHROPIC_BASE_URL": "https://relay.example.com/v1"
  }
}"#,
        );
        assert_eq!(detect_native_default_model_in_home("claude", &home.0), None);
        let (route_only_endpoint, _) = read_native_claude_meta(&home.0);
        assert_eq!(
            route_only_endpoint.as_deref(),
            Some("自定义端点 · relay.example.com")
        );
    }

    #[test]
    fn detect_other_providers_pure_model_names() {
        let home = TempHome::new("others");
        home.write_file(
            ".codex/config.toml",
            "model = \"gpt-5-codex\"\napproval_policy = \"on-request\"\n",
        );
        home.write_file(
            ".gemini/settings.json",
            r#"{"model": {"name": "gemini-2.5-pro"}}"#,
        );
        home.write_file(
            ".gemini/antigravity-cli/settings.json",
            r#"{"model": "gemini-2.5-flash"}"#,
        );
        home.write_file(
            ".cursor/cli-config.json",
            r#"{"model": {"modelId": "claude-4-sonnet", "displayName": "Claude 4 Sonnet"}}"#,
        );

        assert_eq!(
            detect_native_default_model_in_home("codex", &home.0).as_deref(),
            Some("gpt-5-codex")
        );
        assert_eq!(
            detect_native_default_model_in_home("gemini", &home.0).as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            detect_native_default_model_in_home("agy", &home.0).as_deref(),
            Some("gemini-2.5-flash")
        );
        assert_eq!(
            detect_native_default_model_in_home("cursor-agent", &home.0).as_deref(),
            Some("claude-4-sonnet")
        );
        assert_eq!(detect_native_default_model_in_home("aider", &home.0), None);
    }

    #[test]
    fn detect_native_default_model_ttl_cache_hits_expires_and_isolates_keys() {
        let home = TempHome::new("cache");
        home.write_file(".codex/config.toml", "model = \"gpt-5-codex\"\n");
        home.write_file(".claude/settings.json", r#"{"model": "claude-opus-4-1"}"#);

        let cache = RwLock::new(HashMap::new());
        let t0 = Instant::now();

        // 首次探测写缓存
        assert_eq!(
            detect_native_default_model_cached_with(
                &cache,
                "codex",
                || Some(home.0.clone()),
                t0,
                NATIVE_MODEL_CACHE_TTL,
            )
            .as_deref(),
            Some("gpt-5-codex")
        );

        // 修改磁盘文件，29 秒内命中缓存不会重复读盘
        home.write_file(".codex/config.toml", "model = \"o4-mini\"\n");
        assert_eq!(
            detect_native_default_model_cached_with(
                &cache,
                "codex",
                || panic!("cache hit should not resolve home or read disk"),
                t0 + Duration::from_secs(29),
                NATIVE_MODEL_CACHE_TTL,
            )
            .as_deref(),
            Some("gpt-5-codex")
        );

        // 不同 key 独立探测与缓存
        assert_eq!(
            detect_native_default_model_cached_with(
                &cache,
                "claude",
                || Some(home.0.clone()),
                t0 + Duration::from_secs(29),
                NATIVE_MODEL_CACHE_TTL,
            )
            .as_deref(),
            Some("claude-opus-4-1")
        );

        // 满 30 秒 TTL 过期后重新读盘刷新
        assert_eq!(
            detect_native_default_model_cached_with(
                &cache,
                "codex",
                || Some(home.0.clone()),
                t0 + Duration::from_secs(30),
                NATIVE_MODEL_CACHE_TTL,
            )
            .as_deref(),
            Some("o4-mini")
        );
    }
}
