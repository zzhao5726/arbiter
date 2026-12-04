use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use arbiter_git::collect_workspace_diffs;
use arbiter_index::{WorkspaceIndexView, WorktreeOverlayIndex};
use arbiter_plugin::{
    PluginHost, PluginRenderContext, UiNode, WorkspacePromptContext, build_launch_command,
    build_terminal_resume_shell_cmd, extract_clean_version, init_unqueried_agent_cards,
    is_remote_version_newer,
};
use arbiter_swarm::{IpcServer, SwarmHub};
use arbiter_workspace::{ProjectStore, WorkspaceKind};
use serde::Serialize;

#[derive(Serialize)]
struct SelfCheckReport {
    project_dir: String,
    project_name: String,
    discovered_repos: Vec<String>,
    workspaces_count: usize,
    worktrees: Vec<String>,
    active_workspace: String,
    ast_base_files: usize,
    ast_overlay_files: usize,
    ast_sample_query: String,
    ast_search_files_count: usize,
    ast_search_defs_count: usize,
    ast_sample_symbol: Option<String>,
    ast_defs_count: usize,
    ast_exact_refs: usize,
    ast_candidate_refs: usize,
    git_diff_groups: usize,
    git_changed_files: usize,
    ipc_endpoint: String,
    ctl_peers_exit_ok: bool,
    ctl_peers_output: serde_json::Value,
    ctl_spec_status_exit_ok: bool,
    ctl_spec_status_output: serde_json::Value,
    providers_loaded: Vec<String>,
    plugin_panels: Vec<String>,
    plugin_ui_root_kind: &'static str,
    plugin_action_notice: Option<String>,
}

/// 将同目录下的 arbiter-ctl 可执行文件同步到 <arbiter_home>/bin/
pub fn sync_arbiter_ctl_binary(home: &Path) -> Result<PathBuf> {
    let bin_dir = home.join("bin");
    fs::create_dir_all(&bin_dir)
        .with_context(|| format!("创建 bin 目录失败: {}", bin_dir.display()))?;

    let ctl_name = if cfg!(target_os = "windows") {
        "arbiter-ctl.exe"
    } else {
        "arbiter-ctl"
    };
    let dest = bin_dir.join(ctl_name);

    let exe = std::env::current_exe().context("无法获取当前可执行文件路径")?;
    let exe_dir = exe.parent().context("当前可执行文件缺少父目录")?;
    let source = exe_dir.join(ctl_name);

    if source.exists() {
        let should_copy = match (fs::metadata(&source), fs::metadata(&dest)) {
            (Ok(s), Ok(d)) => s.len() != d.len() || s.modified().ok() > d.modified().ok(),
            _ => true,
        };
        if should_copy {
            fs::copy(&source, &dest)
                .with_context(|| format!("复制 {} 到 {} 失败", source.display(), dest.display()))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&dest)?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&dest, perms)?;
        }
    }

    Ok(bin_dir)
}

/// 非 GUI 端到端自检：校验工作区发现、多仓 Worktree、AST Base+Overlay、Git Diff、IPC 鉴权与 Luau+UiNode 插件渲染
pub fn run_self_check(project_dir: &Path) -> Result<()> {
    struct TempCleanup(Option<PathBuf>);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            if let Some(dir) = &self.0 {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
    let (home, _temp_guard) = match std::env::var_os("ARBITER_HOME").filter(|v| !v.is_empty()) {
        Some(custom) => (PathBuf::from(custom), TempCleanup(None)),
        None => {
            let tmp =
                std::env::temp_dir().join(format!("arbiter-self-check-{}", std::process::id()));
            let _ = fs::remove_dir_all(&tmp);
            fs::create_dir_all(&tmp)?;
            (tmp.clone(), TempCleanup(Some(tmp)))
        }
    };
    let ctl_bin_dir = sync_arbiter_ctl_binary(&home)?;
    let ctl_bin_name = if cfg!(target_os = "windows") {
        "arbiter-ctl.exe"
    } else {
        "arbiter-ctl"
    };
    let ctl_exe = ctl_bin_dir.join(ctl_bin_name);

    let mut store = ProjectStore::load_from_home(&home)?;
    let project_id = store.register_or_refresh_project(project_dir)?;
    let project = store
        .get_project(project_id)
        .cloned()
        .context("注册后未找到 RootProject")?;

    let project_workspaces: Vec<_> = store
        .registry
        .workspaces
        .iter()
        .filter(|w| w.project_id == project_id)
        .cloned()
        .collect();

    let active_ws = project_workspaces
        .iter()
        .find(|w| w.is_worktree())
        .or_else(|| project_workspaces.first())
        .cloned()
        .context("该项目下无可用工作区")?;

    let base_index = WorkspaceIndexView::from_project(&project);
    let overlay_index = WorktreeOverlayIndex::build_for_workspace(&active_ws);
    let view = WorkspaceIndexView {
        base: &base_index,
        overlay: Some(&overlay_index),
    };

    let sample_sym = overlay_index
        .overlay
        .defs_by_name
        .keys()
        .filter_map(|&id| {
            let s = overlay_index.overlay.pool.get(id);
            (!s.is_empty()).then(|| s.to_string())
        })
        .chain(base_index.defs_by_name.keys().filter_map(|&id| {
            let s = base_index.pool.get(id);
            (!s.is_empty()).then(|| s.to_string())
        }))
        .find(|k| k.len() >= 4);
    let sample_query = sample_sym
        .as_deref()
        .map(|s| s.chars().take(6).collect::<String>())
        .unwrap_or_else(|| "Service".to_string());
    let found_files = view.search_files(&sample_query, 20);
    let found_defs = view.search(&sample_query, 20);
    let (defs_count, exact_refs, candidate_refs) = if let Some(sym) = &sample_sym {
        let defs = view.find_definitions(sym);
        let refs = view.find_references(sym);
        let exact = refs
            .references
            .iter()
            .filter(|r| r.confidence >= arbiter_index::MatchConfidence::High)
            .count();
        (defs.len(), exact, refs.references.len())
    } else {
        (0, 0, 0)
    };

    let diffs = collect_workspace_diffs(&project, &active_ws).unwrap_or_default();
    let git_changed_files: usize = diffs.iter().map(|g| g.files.len()).sum();

    let hub = SwarmHub::new(home.clone(), ctl_bin_dir.clone());
    let ipc_server = IpcServer::start(&home, hub.clone())?;
    let ipc_endpoint = ipc_server.endpoint.clone();

    let output = Command::new(&ctl_exe)
        .arg("peers")
        .env("ARBITER_IPC_ENDPOINT", &ipc_endpoint)
        .env("ARBITER_IPC_TOKEN", hub.ipc_token())
        .env("ARBITER_WORKSPACE_ID", active_ws.id.to_string())
        .env("ARBITER_AGENT_NAME", "self-check")
        .output()
        .with_context(|| format!("执行 {} peers 失败", ctl_exe.display()))?;

    let ctl_peers_exit_ok = output.status.success();
    let ctl_stdout = String::from_utf8_lossy(&output.stdout);
    let ctl_peers_output: serde_json::Value = serde_json::from_str(ctl_stdout.trim())
        .unwrap_or_else(|_| serde_json::Value::String(ctl_stdout.trim().to_string()));
    if !ctl_peers_exit_ok {
        let err = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("arbiter-ctl peers 退出失败: {err}");
    }

    let spec_out = Command::new(&ctl_exe)
        .args(["spec", "status"])
        .env("ARBITER_IPC_ENDPOINT", &ipc_endpoint)
        .env("ARBITER_IPC_TOKEN", hub.ipc_token())
        .env("ARBITER_WORKSPACE_ID", active_ws.id.to_string())
        .env("ARBITER_AGENT_NAME", "self-check")
        .output()
        .with_context(|| format!("执行 {} spec status 失败", ctl_exe.display()))?;
    let ctl_spec_status_exit_ok = spec_out.status.success();
    let spec_stdout = String::from_utf8_lossy(&spec_out.stdout);
    let ctl_spec_status_output: serde_json::Value = spec_stdout
        .find('{')
        .and_then(|pos| serde_json::from_str(&spec_stdout[pos..]).ok())
        .unwrap_or_else(|| serde_json::Value::String(spec_stdout.trim().to_string()));
    if !ctl_spec_status_exit_ok || !ctl_spec_status_output.is_object() {
        let err = String::from_utf8_lossy(&spec_out.stderr);
        anyhow::bail!("arbiter-ctl spec status 自检失败: {err} / {spec_stdout}");
    }

    drop(ipc_server);
    hub.shutdown_all();

    let probe_dir = home.join("plugins").join("self-check-probe");
    if !probe_dir.join("init.luau").exists() {
        std::fs::create_dir_all(&probe_dir)?;
        std::fs::write(
            probe_dir.join("manifest.toml"),
            "id = \"self-check-probe\"\nname = \"Self Check Probe\"\nversion = \"0.1.0\"\n",
        )?;
        std::fs::write(
            probe_dir.join("init.luau"),
            r#"arbiter.register_panel("self-check-probe", {
    plugin_id = "self-check-probe",
    title = "自检探针",
    render = function(ctx)
        return { type = "v_stack", gap = 4, children = { { type = "label", text = ctx.workspace_name } } }
    end,
    on_action = function(req)
        local form = req.form_state or {}
        local target = form["target_agent"] or "backend"
        return { notice = "已通过插件向 @" .. target .. " 投递协同任务" }
    end
})
"#,
        )?;
    }

    let plugin_host = PluginHost::load_from_home(&home)?;
    let all_loaded_providers = plugin_host.providers();
    let providers_loaded: Vec<String> = all_loaded_providers.iter().map(|p| p.id.clone()).collect();
    if !providers_loaded.iter().any(|id| id == "grok") {
        anyhow::bail!("内置 Provider 缺少 grok (Grok Build): {providers_loaded:?}");
    }

    if let Some(codex_p) = all_loaded_providers.iter().find(|p| p.id == "codex") {
        let cmd = build_terminal_resume_shell_cmd(codex_p, &project.root_path, &[], "test-sid-123");
        if !cmd.contains("codex resume") || !cmd.contains("test-sid-123") {
            anyhow::bail!("codex 一键恢复命令格式异常: {cmd}");
        }
    }
    if let Some(claude_p) = all_loaded_providers.iter().find(|p| p.id == "claude") {
        let cmd =
            build_terminal_resume_shell_cmd(claude_p, &project.root_path, &[], "test-sid-123");
        if !cmd.contains("claude") || !cmd.contains("-r test-sid-123") {
            anyhow::bail!("claude 一键恢复命令格式异常: {cmd}");
        }
    }
    let init_cards = init_unqueried_agent_cards(&[
        ("codex".to_string(), "OpenAI Codex CLI".to_string()),
        ("grok".to_string(), "Grok Build".to_string()),
    ]);
    if init_cards.len() != 2 || init_cards.iter().any(|c| c.queried) {
        anyhow::bail!("init_unqueried_agent_cards 行为异常");
    }
    if extract_clean_version("codex-cli 0.172.0").as_deref() != Some("0.172.0")
        || !is_remote_version_newer("codex-cli 0.172.0", "0.173.0")
        || is_remote_version_newer("codex-cli 0.172.0", "0.172.0")
    {
        anyhow::bail!("CLI 版本比较断言失败");
    }

    // 校验各内置 CLI Provider 提示词静默注入装配与 arbiter-ctl hook 协议输出
    let sample_ws_ctx = WorkspacePromptContext {
        project_name: project.name.clone(),
        workspace_name: active_ws.name.clone(),
        is_virtual: matches!(active_ws.kind, WorkspaceKind::Virtual),
        cwd: active_ws.effective_dir(&project).display().to_string(),
        root_dir: project.root_path.display().to_string(),
        role_label: "编码".to_string(),
        role_duty: "完成当前编码任务".to_string(),
        custom_prompt: "工作区 \"自检\" 规则\n第二行".to_string(),
        ..Default::default()
    };
    let tmp_session_dir = home.join("self-check-session-configs");
    let mut agy_prompt_file = None;
    for p in plugin_host.providers() {
        let new_sid = (p.id != "shell" && p.has_new_session_id_args()).then_some("self-check-new-sid");
        let launch = build_launch_command(
            &p,
            "self-check-agent",
            &[],
            &tmp_session_dir,
            false,
            None,
            new_sid,
            &sample_ws_ctx,
        )?;
        if p.id == "agy" {
            agy_prompt_file = launch.env.get("ARBITER_PROMPT_FILE").cloned();
        }
        if p.id == "claude"
            && !launch
                .args
                .windows(2)
                .any(|w| w == ["--session-id", "self-check-new-sid"])
        {
            anyhow::bail!("claude 启动命令缺少 --session-id 注入: {:?}", launch.args);
        }
        if p.id == "grok" {
            if !launch.args.iter().any(|a| a == "--rules") {
                anyhow::bail!("grok 启动命令缺少 --rules 系统提示注入: {:?}", launch.args);
            }
            if !launch
                .args
                .windows(2)
                .any(|w| w == ["-s", "self-check-new-sid"])
            {
                anyhow::bail!("grok 启动命令缺少 -s 预分配会话 ID: {:?}", launch.args);
            }
        }
        if p.id == "gemini"
            && let Some(settings_path) = launch.env.get("GEMINI_CLI_SYSTEM_SETTINGS_PATH")
        {
            let raw = fs::read_to_string(settings_path)?;
            let _: serde_json::Value = serde_json::from_str(&raw)
                .with_context(|| format!("Gemini 会话配置 JSON 无效: {settings_path}"))?;
        }
    }
    if let Some(pf) = agy_prompt_file {
        for hook_kind in ["agy-session-start", "gemini-session-start"] {
            let out = Command::new(&ctl_exe)
                .args(["hook", hook_kind])
                .stdin(std::process::Stdio::null())
                .env("ARBITER_WORKSPACE_ID", active_ws.id.to_string())
                .env("ARBITER_PROMPT_FILE", &pf)
                .output()
                .with_context(|| format!("执行 arbiter-ctl hook {hook_kind} 失败"))?;
            if !out.status.success() {
                anyhow::bail!("arbiter-ctl hook {hook_kind} 退出非 0");
            }
            let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)
                .with_context(|| format!("arbiter-ctl hook {hook_kind} 输出非合法 JSON"))?;
            let text = parsed.to_string();
            if !text.contains("self-check-agent") || !text.contains("工作区") {
                anyhow::bail!("arbiter-ctl hook {hook_kind} 缺少预期上下文: {text}");
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp_session_dir);

    let panels = plugin_host.panels();
    let panel_ids: Vec<String> = panels.iter().map(|p| p.panel_id.clone()).collect();

    let render_ctx = PluginRenderContext {
        workspace_name: active_ws.name.clone(),
        workspace_kind: match &active_ws.kind {
            WorkspaceKind::Physical {
                worktree_spec: Some(_),
                ..
            } => "worktree".to_string(),
            WorkspaceKind::Physical { .. } => "physical".to_string(),
            WorkspaceKind::Virtual => "virtual".to_string(),
        },
        effective_dir: active_ws.effective_dir(&project).display().to_string(),
        mounted_repos: active_ws
            .worktree_spec()
            .map(|s| {
                s.mounted_repos
                    .iter()
                    .map(|r| r.repo_name.clone())
                    .collect()
            })
            .unwrap_or_default(),
        peers: vec!["self-check".to_string()],
        form_state: HashMap::new(),
    };

    let target_panel_id = panel_ids
        .first()
        .map(String::as_str)
        .unwrap_or("swarm-playbook");
    let ui_tree = plugin_host.render_panel(target_panel_id, &render_ctx)?;
    let plugin_ui_root_kind = ui_node_kind_name(&ui_tree);
    let action_res = plugin_host.dispatch_action(
        target_panel_id,
        "send_task",
        None,
        &HashMap::from([
            ("target_agent".to_string(), "backend".to_string()),
            ("task_prompt".to_string(), "self-check ping".to_string()),
        ]),
    )?;
    let _ = fs::remove_dir_all(&probe_dir);

    let report = SelfCheckReport {
        project_dir: project.root_path.display().to_string(),
        project_name: project.name,
        discovered_repos: project
            .discovered_repos
            .iter()
            .map(|r| format!("{} ({})", r.name, r.default_branch))
            .collect(),
        workspaces_count: project_workspaces.len(),
        worktrees: project_workspaces
            .iter()
            .filter(|w| w.is_worktree())
            .map(|w| w.name.clone())
            .collect(),
        active_workspace: active_ws.name,
        ast_base_files: base_index.files.len(),
        ast_overlay_files: overlay_index.overlay.files.len(),
        ast_sample_query: sample_query,
        ast_search_files_count: found_files.len(),
        ast_search_defs_count: found_defs.len(),
        ast_sample_symbol: sample_sym,
        ast_defs_count: defs_count,
        ast_exact_refs: exact_refs,
        ast_candidate_refs: candidate_refs,
        git_diff_groups: diffs.len(),
        git_changed_files,
        ipc_endpoint,
        ctl_peers_exit_ok,
        ctl_peers_output,
        ctl_spec_status_exit_ok,
        ctl_spec_status_output,
        providers_loaded,
        plugin_panels: panel_ids,
        plugin_ui_root_kind,
        plugin_action_notice: action_res.notice,
    };

    let json = serde_json::to_string_pretty(&report)?;
    println!("{json}");
    Ok(())
}

fn ui_node_kind_name(node: &UiNode) -> &'static str {
    match node {
        UiNode::VStack { .. } => "v_stack",
        UiNode::HStack { .. } => "h_stack",
        UiNode::Card { .. } => "card",
        UiNode::Split { .. } => "split",
        UiNode::Label { .. } => "label",
        UiNode::Badge { .. } => "badge",
        UiNode::Markdown { .. } => "markdown",
        UiNode::CodeBlock { .. } => "code_block",
        UiNode::Table { .. } => "table",
        UiNode::Button { .. } => "button",
        UiNode::Input { .. } => "input",
        UiNode::Select { .. } => "select",
        UiNode::Switch { .. } => "switch",
    }
}
