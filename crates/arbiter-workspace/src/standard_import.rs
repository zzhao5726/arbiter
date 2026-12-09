//! 测试版从正式版目录只读扫描与增量幂等导入模块

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::model::{Workspace, WorkspaceKind, WorkspaceRegistry};
use crate::store::ProjectStore;

/// 正式版可导入项目只读预览条目
#[derive(Debug, Clone)]
pub struct StandardImportProjectPreview {
    pub project_id: Uuid,
    pub name: String,
    pub root_path: PathBuf,
    pub workspace_count: usize,
    pub session_count: usize,
    pub already_imported: bool,
}

/// 正式版只读扫描结果
#[derive(Debug, Clone)]
pub struct StandardImportScanResult {
    pub source_home: PathBuf,
    pub projects: Vec<StandardImportProjectPreview>,
}

/// 正式版增量导入执行报告
#[derive(Debug, Clone, Default)]
pub struct StandardImportReport {
    pub imported_projects: usize,
    pub merged_projects: usize,
    pub imported_workspaces: usize,
    pub merged_workspaces: usize,
    pub imported_sessions: usize,
    pub skipped_duplicate_sessions: usize,
    pub copied_spec_files: usize,
    pub first_imported_default_workspace_id: Option<Uuid>,
    pub affected_workspace_ids: Vec<Uuid>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SourceSavedTerminalEntry {
    provider_id: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    session_title: Option<String>,
    #[serde(default)]
    custom_title: Option<String>,
    #[serde(default)]
    auto_titled: bool,
    #[serde(default)]
    created_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionRecordCompat {
    provider_id: String,
    session_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    custom_title: Option<String>,
    #[serde(default)]
    auto_titled: bool,
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default)]
    updated_at: u64,
}

fn normalize_compare_path(path: &Path) -> PathBuf {
    if let Ok(canon) = crate::canonicalize_clean(path) {
        return canon;
    }
    let stripped = crate::strip_windows_verbatim_prefix(path.to_path_buf());
    let mut out = PathBuf::new();
    for comp in stripped.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            _ => out.push(comp),
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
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

fn ensure_distinct_homes(source_home: &Path, target_home: &Path) -> Result<()> {
    if same_path(source_home, target_home) {
        bail!("当前目录与正式版目录相同，拒绝自导入");
    }
    Ok(())
}

fn is_regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn is_dir_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

/// 对导入的 `spec_flow.json` 执行结构化 JSON 脱敏（保留所有未知及业务配置字段）
pub fn sanitize_imported_spec_flow_json(raw: &[u8]) -> Result<Vec<u8>> {
    let mut val: Value =
        serde_json::from_slice(raw).context("解析 spec_flow.json 失败")?;
    let obj = val
        .as_object_mut()
        .context("spec_flow.json 根节点必须为 JSON Object")?;

    obj.insert(
        "role_bindings".to_string(),
        serde_json::json!({
            "planner": null,
            "implementers": [],
            "reviewer": null
        }),
    );
    obj.insert(
        "critic_dispatch_counts_by_agent".to_string(),
        Value::Object(Map::new()),
    );
    obj.insert("external_code_review".to_string(), Value::Bool(false));
    obj.insert("auto_critic_replan".to_string(), Value::Bool(false));

    serde_json::to_vec_pretty(&val).context("序列化脱敏 spec_flow.json 失败")
}

/// 对导入的 `flows/<skey>.json` 执行结构化 JSON 脱敏（保留挑刺裁决、任务历史与版本指纹）
pub fn sanitize_imported_flow_overlay_json(raw: &[u8]) -> Result<Vec<u8>> {
    let mut val: Value =
        serde_json::from_slice(raw).context("解析 flow overlay JSON 失败")?;
    sanitize_flow_overlay_value(&mut val, false)?;
    serde_json::to_vec_pretty(&val).context("序列化脱敏 flow overlay JSON 失败")
}

fn sanitize_flow_overlay_value(val: &mut Value, clear_proposal_baseline: bool) -> Result<()> {
    let obj = val
        .as_object_mut()
        .context("flow overlay 根节点必须为 JSON Object")?;

    for key in [
        "design_critic_dispatched_version",
        "design_critic_dispatched_design_rev",
        "design_critic_dispatched_agent",
        "active_critic_dispatch",
        "pending_auto_critic_key",
        "auto_critic_last_key",
    ] {
        obj.insert(key.to_string(), Value::Null);
    }

    if let Some(slot) = obj.get_mut("design_sync_in_progress") {
        *slot = Value::Bool(false);
    }

    if let Some(verdict) = obj
        .get_mut("design_critic_verdict")
        .and_then(Value::as_object_mut)
        && verdict.get("outcome").and_then(Value::as_str) == Some("block")
    {
        verdict.insert("suppress_auto_replan".to_string(), Value::Bool(true));
    }

    if let Some(tasks) = obj.get_mut("tasks").and_then(Value::as_array_mut) {
        for task in tasks {
            if let Some(task_obj) = task.as_object_mut() {
                task_obj.insert("assignee".to_string(), Value::Null);
                task_obj.insert("reviewer".to_string(), Value::Null);
                task_obj.insert("review_delivered".to_string(), Value::Bool(false));
            }
        }
    }

    if clear_proposal_baseline {
        obj.insert("proposal_baseline".to_string(), Value::Null);
    }

    Ok(())
}

fn normalize_session_record(mut rec: SessionRecordCompat) -> Option<SessionRecordCompat> {
    let provider_id = rec.provider_id.trim();
    let session_id = rec.session_id.trim();
    if provider_id.is_empty() || provider_id == "shell" || session_id.is_empty() {
        return None;
    }
    rec.provider_id = provider_id.to_string();
    rec.session_id = session_id.to_string();
    Some(rec)
}

fn merge_session_record(
    records: &mut Vec<SessionRecordCompat>,
    index_by_key: &mut HashMap<(String, String), usize>,
    incoming: SessionRecordCompat,
) -> (bool, bool) {
    let key = (incoming.provider_id.clone(), incoming.session_id.clone());
    if let Some(&idx) = index_by_key.get(&key) {
        let existing = &mut records[idx];
        let mut changed = false;
        if existing.custom_title.is_none()
            && let Some(ct) = incoming.custom_title.filter(|s| !s.trim().is_empty())
        {
            existing.custom_title = Some(ct);
            changed = true;
        }
        if incoming.updated_at > existing.updated_at {
            existing.updated_at = incoming.updated_at;
            changed = true;
        }
        if existing.title.trim().is_empty() && !incoming.title.trim().is_empty() {
            existing.title = incoming.title;
            changed = true;
        }
        if !existing.auto_titled && incoming.auto_titled {
            existing.auto_titled = true;
            changed = true;
        }
        if existing.cwd.is_none() && incoming.cwd.is_some() {
            existing.cwd = incoming.cwd;
            changed = true;
        }
        (false, changed)
    } else {
        let idx = records.len();
        records.push(incoming);
        index_by_key.insert(key, idx);
        (true, true)
    }
}

fn collect_source_workspace_sessions(
    src_ws_dir: &Path,
    warnings: Option<&mut Vec<String>>,
) -> Vec<SessionRecordCompat> {
    let mut records = Vec::new();
    let mut index_by_key = HashMap::new();
    let mut warn_messages = Vec::new();

    let sessions_path = src_ws_dir.join("sessions.json");
    if is_regular_non_symlink(&sessions_path) {
        match fs::read_to_string(&sessions_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<SessionRecordCompat>>(&raw).ok())
        {
            Some(list) => {
                for item in list {
                    if let Some(clean) = normalize_session_record(item) {
                        merge_session_record(&mut records, &mut index_by_key, clean);
                    }
                }
            }
            None => {
                warn_messages.push(format!(
                    "读取或解析源会话记录失败，已忽略: {}",
                    sessions_path.display()
                ));
            }
        }
    }

    let terminals_path = src_ws_dir.join("terminals.json");
    if is_regular_non_symlink(&terminals_path) {
        match fs::read_to_string(&terminals_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<SourceSavedTerminalEntry>>(&raw).ok())
        {
            Some(entries) => {
                for entry in entries {
                    let Some(session_id) = entry
                        .session_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                    else {
                        continue;
                    };
                    let rec = SessionRecordCompat {
                        provider_id: entry.provider_id,
                        session_id,
                        title: entry.session_title.unwrap_or_default(),
                        custom_title: entry.custom_title,
                        auto_titled: entry.auto_titled,
                        cwd: None,
                        updated_at: entry.created_at_unix,
                    };
                    if let Some(clean) = normalize_session_record(rec) {
                        merge_session_record(&mut records, &mut index_by_key, clean);
                    }
                }
            }
            None => {
                warn_messages.push(format!(
                    "读取或解析源终端记录失败，已忽略: {}",
                    terminals_path.display()
                ));
            }
        }
    }

    if let Some(out) = warnings {
        out.extend(warn_messages);
    }
    records
}

/// 纯只读扫描正式版目录，生成可供勾选导入的项目与会话预览
pub fn scan_standard_flavor_for_import(
    source_home: &Path,
    target_home: &Path,
    target_registry: &WorkspaceRegistry,
) -> Result<StandardImportScanResult> {
    ensure_distinct_homes(source_home, target_home)?;

    let Some(src_registry) = ProjectStore::load_registry_readonly(source_home)? else {
        return Ok(StandardImportScanResult {
            source_home: source_home.to_path_buf(),
            projects: Vec::new(),
        });
    };

    let mut workspaces_by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for ws in &src_registry.workspaces {
        workspaces_by_project
            .entry(ws.project_id)
            .or_default()
            .push(ws.id);
    }

    let mut previews = Vec::with_capacity(src_registry.projects.len());
    for proj in &src_registry.projects {
        let ws_ids = workspaces_by_project
            .get(&proj.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut unique_sessions: HashSet<(String, String)> = HashSet::new();
        for ws_id in ws_ids {
            let src_ws_dir = source_home.join("workspaces").join(ws_id.to_string());
            for rec in collect_source_workspace_sessions(&src_ws_dir, None) {
                unique_sessions.insert((rec.provider_id, rec.session_id));
            }
        }
        let already_imported = target_registry
            .projects
            .iter()
            .any(|dst| same_path(&dst.root_path, &proj.root_path));

        previews.push(StandardImportProjectPreview {
            project_id: proj.id,
            name: proj.name.clone(),
            root_path: proj.root_path.clone(),
            workspace_count: ws_ids.len(),
            session_count: unique_sessions.len(),
            already_imported,
        });
    }

    Ok(StandardImportScanResult {
        source_home: source_home.to_path_buf(),
        projects: previews,
    })
}

fn alloc_non_conflicting_ws_id(preferred: Uuid, workspaces: &[Workspace]) -> Uuid {
    if !workspaces.iter().any(|w| w.id == preferred) {
        preferred
    } else {
        Uuid::new_v4()
    }
}

fn is_valid_baseline_rel_path(skey: &str, rel_path: &str) -> bool {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return false;
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    clean == Path::new("flows").join(format!("{skey}-proposal-baseline.md"))
}

fn import_workspace_spec_files(
    src_ws_dir: &Path,
    dst_ws_dir: &Path,
    report: &mut StandardImportReport,
) {
    let src_spec = src_ws_dir.join("spec_flow.json");
    let dst_spec = dst_ws_dir.join("spec_flow.json");
    if is_regular_non_symlink(&src_spec) && fs::symlink_metadata(&dst_spec).is_err() {
        match fs::read(&src_spec)
            .with_context(|| format!("读取源 spec_flow.json 失败: {}", src_spec.display()))
            .and_then(|raw| sanitize_imported_spec_flow_json(&raw))
            .and_then(|sanitized| crate::atomic_write_bytes(&dst_spec, &sanitized, false))
        {
            Ok(()) => report.copied_spec_files += 1,
            Err(err) => report.warnings.push(format!(
                "导入 spec_flow.json 失败 ({}): {err}",
                src_spec.display()
            )),
        }
    }

    let src_flows_dir = src_ws_dir.join("flows");
    if !is_dir_non_symlink(&src_flows_dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(&src_flows_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let src_flow_path = entry.path();
        if !is_regular_non_symlink(&src_flow_path) {
            continue;
        }
        let Some(file_name) = src_flow_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_name == "_scratch.json" || !file_name.ends_with(".json") {
            continue;
        }
        let Some(skey) = file_name.strip_suffix(".json") else {
            continue;
        };
        if skey.is_empty() {
            continue;
        }

        let dst_flow_path = dst_ws_dir.join("flows").join(file_name);
        if fs::symlink_metadata(&dst_flow_path).is_ok() {
            continue;
        }

        let raw = match fs::read(&src_flow_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                report.warnings.push(format!(
                    "读取源 flow overlay 失败 ({}): {err}",
                    src_flow_path.display()
                ));
                continue;
            }
        };
        let mut val: Value = match serde_json::from_slice(&raw) {
            Ok(v) => v,
            Err(err) => {
                report.warnings.push(format!(
                    "解析源 flow overlay 失败 ({}): {err}",
                    src_flow_path.display()
                ));
                continue;
            }
        };

        let mut clear_proposal_baseline = false;
        if let Some(baseline_val) = val.get("proposal_baseline")
            && !baseline_val.is_null()
        {
            let rel_opt = baseline_val
                .as_object()
                .and_then(|b| b.get("snapshot_rel_path"))
                .and_then(Value::as_str)
                .map(ToString::to_string);

            let md_file_name = format!("{skey}-proposal-baseline.md");
            let dst_md_path = dst_ws_dir.join("flows").join(&md_file_name);
            match fs::symlink_metadata(&dst_md_path) {
                Ok(meta) if meta.file_type().is_file() => {}
                Ok(_) => {
                    clear_proposal_baseline = true;
                    report.warnings.push(format!(
                        "目标基线快照路径非常规文件，已置空 proposal_baseline: {}",
                        dst_md_path.display()
                    ));
                }
                Err(_) => {
                    let is_valid_rel = rel_opt
                        .as_deref()
                        .is_some_and(|rel| is_valid_baseline_rel_path(skey, rel));
                    let src_md_path = src_ws_dir.join("flows").join(&md_file_name);
                    if is_valid_rel && is_regular_non_symlink(&src_md_path) {
                        match fs::read(&src_md_path).and_then(|bytes| {
                            crate::atomic_write_bytes(&dst_md_path, &bytes, false)
                                .map_err(std::io::Error::other)
                        }) {
                            Ok(()) => report.copied_spec_files += 1,
                            Err(err) => {
                                clear_proposal_baseline = true;
                                report.warnings.push(format!(
                                    "复制基线快照失败，已置空 proposal_baseline ({}): {err}",
                                    src_md_path.display()
                                ));
                            }
                        }
                    } else {
                        clear_proposal_baseline = true;
                        report.warnings.push(format!(
                            "源基线快照缺失或路径非法，已置空 proposal_baseline: {}",
                            src_flow_path.display()
                        ));
                    }
                }
            }
        }

        if let Err(err) = sanitize_flow_overlay_value(&mut val, clear_proposal_baseline)
            .and_then(|()| {
                serde_json::to_vec_pretty(&val).context("序列化脱敏 flow overlay 失败")
            })
            .and_then(|bytes| crate::atomic_write_bytes(&dst_flow_path, &bytes, false))
        {
            report.warnings.push(format!(
                "写入目标 flow overlay 失败 ({}): {err}",
                dst_flow_path.display()
            ));
            continue;
        }
        report.copied_spec_files += 1;
    }
}

fn import_workspace_sessions(
    src_ws_dir: &Path,
    dst_ws_dir: &Path,
    report: &mut StandardImportReport,
) {
    let src_sessions = collect_source_workspace_sessions(src_ws_dir, Some(&mut report.warnings));
    if src_sessions.is_empty() {
        return;
    }

    let dst_sessions_path = dst_ws_dir.join("sessions.json");
    let dst_exists = fs::symlink_metadata(&dst_sessions_path).is_ok();
    let mut dst_records: Vec<SessionRecordCompat> = if dst_exists {
        if !is_regular_non_symlink(&dst_sessions_path) {
            report.warnings.push(format!(
                "目标 sessions.json 不是常规文件，跳过会话合并: {}",
                dst_sessions_path.display()
            ));
            return;
        }
        match fs::read_to_string(&dst_sessions_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<SessionRecordCompat>>(&raw).ok())
        {
            Some(list) => list,
            None => {
                report.warnings.push(format!(
                    "目标 sessions.json 解析失败，跳过会话合并以避免覆盖: {}",
                    dst_sessions_path.display()
                ));
                return;
            }
        }
    } else {
        Vec::new()
    };

    let mut dst_index_by_key: HashMap<(String, String), usize> = HashMap::new();
    for (idx, rec) in dst_records.iter().enumerate() {
        dst_index_by_key.insert((rec.provider_id.clone(), rec.session_id.clone()), idx);
    }

    let mut dirty = false;
    for incoming in src_sessions {
        let (inserted, changed) =
            merge_session_record(&mut dst_records, &mut dst_index_by_key, incoming);
        if inserted {
            report.imported_sessions += 1;
        } else {
            report.skipped_duplicate_sessions += 1;
        }
        if changed {
            dirty = true;
        }
    }

    if dirty || (!dst_exists && !dst_records.is_empty()) {
        match serde_json::to_vec_pretty(&dst_records)
            .context("序列化目标 sessions.json 失败")
            .and_then(|bytes| crate::atomic_write_bytes(&dst_sessions_path, &bytes, false))
        {
            Ok(()) => {}
            Err(err) => report.warnings.push(format!(
                "写入目标 sessions.json 失败 ({}): {err}",
                dst_sessions_path.display()
            )),
        }
    }
}

/// 从正式版目录按勾选项目只读增量合并入当前唯一 `ProjectStore` 实例并落盘保存
pub fn import_selected_from_standard(
    source_home: &Path,
    target_home: &Path,
    dst_store: &mut ProjectStore,
    selected_project_ids: &HashSet<Uuid>,
) -> Result<StandardImportReport> {
    ensure_distinct_homes(source_home, target_home)?;
    let mut report = StandardImportReport::default();
    if selected_project_ids.is_empty() {
        return Ok(report);
    }

    let Some(src_registry) = ProjectStore::load_registry_readonly(source_home)? else {
        return Ok(report);
    };

    let mut affected_set: HashSet<Uuid> = HashSet::new();
    let mut ws_id_pairs: Vec<(Uuid, Uuid)> = Vec::new();

    for src_proj in &src_registry.projects {
        if !selected_project_ids.contains(&src_proj.id) {
            continue;
        }

        let dst_pid = if let Some(dst_proj) = dst_store
            .registry
            .projects
            .iter_mut()
            .find(|p| same_path(&p.root_path, &src_proj.root_path))
        {
            if dst_proj.spec_hub.is_none() {
                dst_proj.spec_hub = src_proj.spec_hub.clone();
            }
            if dst_proj.discovered_repos.is_empty() && !src_proj.discovered_repos.is_empty() {
                dst_proj.discovered_repos = src_proj.discovered_repos.clone();
            }
            for (k, v) in &src_proj.repo_base_branches {
                dst_proj
                    .repo_base_branches
                    .entry(k.clone())
                    .or_insert_with(|| v.clone());
            }
            if dst_proj.commit_template.is_none() {
                dst_proj.commit_template = src_proj.commit_template.clone();
            }
            report.merged_projects += 1;
            dst_proj.id
        } else {
            let pid = if dst_store
                .registry
                .projects
                .iter()
                .any(|p| p.id == src_proj.id)
            {
                Uuid::new_v4()
            } else {
                src_proj.id
            };
            let mut cloned = src_proj.clone();
            cloned.id = pid;
            dst_store.registry.projects.push(cloned);
            report.imported_projects += 1;
            pid
        };

        dst_store.ensure_default_workspaces();
        let dst_default_ws_id = dst_store
            .registry
            .workspaces
            .iter()
            .find(|w| w.project_id == dst_pid && w.is_default_virtual())
            .map(|w| w.id)
            .context("未能初始化目标项目默认虚拟工作空间")?;

        for src_ws in src_registry
            .workspaces
            .iter()
            .filter(|w| w.project_id == src_proj.id)
        {
            let dst_ws_id = if src_ws.is_default_virtual() {
                if report.first_imported_default_workspace_id.is_none() {
                    report.first_imported_default_workspace_id = Some(dst_default_ws_id);
                }
                report.merged_workspaces += 1;
                dst_default_ws_id
            } else {
                match &src_ws.kind {
                    WorkspaceKind::Physical {
                        path: src_path,
                        worktree_spec: src_spec,
                    } => {
                        if let Some(existing) = dst_store.registry.workspaces.iter_mut().find(|w| {
                            w.project_id == dst_pid
                                && matches!(
                                    &w.kind,
                                    WorkspaceKind::Physical { path, .. } if same_path(path, src_path)
                                )
                        }) {
                            if let (
                                WorkspaceKind::Physical {
                                    worktree_spec: Some(dst_spec),
                                    ..
                                },
                                Some(src_wt),
                            ) = (&mut existing.kind, src_spec)
                            {
                                for dst_repo in &mut dst_spec.mounted_repos {
                                    if dst_repo.base_branch.is_none()
                                        && let Some(src_repo) = src_wt
                                            .mounted_repos
                                            .iter()
                                            .find(|r| r.repo_name == dst_repo.repo_name)
                                    {
                                        dst_repo.base_branch = src_repo.base_branch.clone();
                                        dst_repo.base_origin = src_repo.base_origin.clone();
                                    }
                                }
                            }
                            report.merged_workspaces += 1;
                            existing.id
                        } else {
                            let ws_id = alloc_non_conflicting_ws_id(
                                src_ws.id,
                                &dst_store.registry.workspaces,
                            );
                            let mut cloned = src_ws.clone();
                            cloned.id = ws_id;
                            cloned.project_id = dst_pid;
                            cloned.is_default = false;
                            dst_store.registry.workspaces.push(cloned);
                            report.imported_workspaces += 1;
                            ws_id
                        }
                    }
                    WorkspaceKind::Virtual => {
                        if let Some(existing) = dst_store.registry.workspaces.iter().find(|w| {
                            w.project_id == dst_pid
                                && matches!(w.kind, WorkspaceKind::Virtual)
                                && !w.is_default
                                && w.name == src_ws.name
                        }) {
                            report.merged_workspaces += 1;
                            existing.id
                        } else {
                            let ws_id = alloc_non_conflicting_ws_id(
                                src_ws.id,
                                &dst_store.registry.workspaces,
                            );
                            let mut cloned = src_ws.clone();
                            cloned.id = ws_id;
                            cloned.project_id = dst_pid;
                            cloned.is_default = false;
                            dst_store.registry.workspaces.push(cloned);
                            report.imported_workspaces += 1;
                            ws_id
                        }
                    }
                }
            };

            ws_id_pairs.push((src_ws.id, dst_ws_id));
            if affected_set.insert(dst_ws_id) {
                report.affected_workspace_ids.push(dst_ws_id);
            }
        }
    }

    for (src_ws_id, dst_ws_id) in ws_id_pairs {
        let src_ws_dir = source_home.join("workspaces").join(src_ws_id.to_string());
        let dst_ws_dir = target_home.join("workspaces").join(dst_ws_id.to_string());
        import_workspace_spec_files(&src_ws_dir, &dst_ws_dir, &mut report);
        import_workspace_sessions(&src_ws_dir, &dst_ws_dir, &mut report);
    }

    dst_store.save()?;
    Ok(report)
}
