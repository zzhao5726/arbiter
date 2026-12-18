use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use arbiter_git::collect_workspace_diffs;
use arbiter_plugin::provider::build_self_check_resume_commands;
use arbiter_plugin::{
    PluginHost, PluginRenderContext, UiNode, WorkspacePromptContext, build_launch_command,
    ensure_and_load_providers, extract_clean_version, init_unqueried_agent_cards,
    is_remote_version_newer,
};
use arbiter_pty_host::{
    CreateTerminalRequest, HostEndpointRecord, HostTerminalMeta, PTY_HOST_PROTOCOL_VERSION,
    PtyHostClient, TerminalStreamEvent, endpoint_record_path,
};
use arbiter_swarm::{ActiveIpcRecord, IpcServer, SwarmHub};
use arbiter_workspace::{
    CURRENT_VERSION, ProjectStore, WorkspaceKind, canonicalize_clean,
    strip_windows_verbatim_prefix,
};
use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct SelfCheckReport {
    project_dir: String,
    project_name: String,
    discovered_repos: Vec<String>,
    workspaces_count: usize,
    worktrees: Vec<String>,
    active_workspace: String,
    git_diff_groups: usize,
    git_changed_files: usize,
    ipc_endpoint: String,
    ipc_active_discovery_ok: bool,
    ctl_peers_exit_ok: bool,
    ctl_peers_output: serde_json::Value,
    ctl_spec_status_exit_ok: bool,
    ctl_spec_status_output: serde_json::Value,
    pty_host_roundtrip_ok: bool,
    pty_host_endpoint_cleaned: bool,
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
            (Ok(s), Ok(d)) => s.len() != d.len() || s.modified().ok() != d.modified().ok(),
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

/// 将同目录下的 arbiter-pty-host 可执行文件同步到 <arbiter_home>/runtime/ 版本化副本，并精确回收陈旧副本
pub fn sync_pty_host_binary(home: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("无法获取当前可执行文件路径")?;
    let exe_dir = exe.parent().context("当前可执行文件缺少父目录")?;
    let bin_name = if cfg!(target_os = "windows") {
        "arbiter-pty-host.exe"
    } else {
        "arbiter-pty-host"
    };
    let source = exe_dir.join(bin_name);
    if !source.exists() {
        anyhow::bail!(
            "未找到同目录 arbiter-pty-host 可执行文件: {}",
            source.display()
        );
    }

    let runtime_dir = home.join("runtime");
    fs::create_dir_all(&runtime_dir)
        .with_context(|| format!("创建 runtime 目录失败: {}", runtime_dir.display()))?;

    let base_name = format!("arbiter-pty-host-v{CURRENT_VERSION}-p{PTY_HOST_PROTOCOL_VERSION}");
    let target_name = if cfg!(target_os = "windows") {
        format!("{base_name}.exe")
    } else {
        base_name.clone()
    };
    let dest = runtime_dir.join(&target_name);

    let should_copy = match (fs::metadata(&source), fs::metadata(&dest)) {
        (Ok(s), Ok(d)) => s.len() != d.len() || s.modified().ok() != d.modified().ok(),
        _ => true,
    };

    let selected_path = if should_copy {
        match fs::copy(&source, &dest) {
            Ok(_) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perms = fs::metadata(&dest)?.permissions();
                    perms.set_mode(0o755);
                    fs::set_permissions(&dest, perms)?;
                }
                dest
            }
            Err(copy_err) => {
                // Windows 上正在运行的旧 Host 可能锁定目标副本，优先尝试连接同协议存活实例并复用其路径
                if let Ok(Some(client)) = PtyHostClient::connect_existing(home) {
                    client.close();
                    let record_path = endpoint_record_path(home, PTY_HOST_PROTOCOL_VERSION);
                    fs::read_to_string(&record_path)
                        .ok()
                        .and_then(|raw| serde_json::from_str::<HostEndpointRecord>(&raw).ok())
                        .map(|rec| rec.executable_path)
                        .filter(|p| !p.is_empty())
                        .map(PathBuf::from)
                        .filter(|p| p.exists())
                        .unwrap_or(dest)
                } else {
                    let fallback_name = if cfg!(target_os = "windows") {
                        format!("{base_name}-{}.exe", std::process::id())
                    } else {
                        format!("{base_name}-{}", std::process::id())
                    };
                    let fallback_dest = runtime_dir.join(fallback_name);
                    fs::copy(&source, &fallback_dest).with_context(|| {
                        format!(
                            "复制 {} 到 {} 失败（原目标 {} 错误: {copy_err}）",
                            source.display(),
                            fallback_dest.display(),
                            dest.display()
                        )
                    })?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mut perms = fs::metadata(&fallback_dest)?.permissions();
                        perms.set_mode(0o755);
                        fs::set_permissions(&fallback_dest, perms)?;
                    }
                    fallback_dest
                }
            }
        }
    } else {
        dest
    };

    // 收集受保护路径白名单：本次选中的版本化副本及仍在运行中的各协议版本 Host 副本
    let mut protected_paths = HashSet::new();
    protected_paths.insert(
        canonicalize_clean(&selected_path).unwrap_or_else(|_| selected_path.clone()),
    );

    let run_dir = home.join("run");
    if let Ok(entries) = fs::read_dir(&run_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("pty-host-v") || !name.ends_with(".json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path)
                && let Ok(record) = serde_json::from_str::<HostEndpointRecord>(&raw)
                && !record.executable_path.is_empty()
            {
                let exe_path = PathBuf::from(&record.executable_path);
                protected_paths.insert(canonicalize_clean(&exe_path).unwrap_or(exe_path));
            }
        }
    }

    let selected_file_name = selected_path.file_name().map(|n| n.to_os_string());
    if let Ok(entries) = fs::read_dir(&runtime_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                continue;
            }
            let Some(file_name) = path.file_name() else {
                continue;
            };
            if !file_name.to_string_lossy().starts_with("arbiter-pty-host-") {
                continue;
            }
            if selected_file_name.as_deref() == Some(file_name) {
                continue;
            }
            let canon = canonicalize_clean(&path).unwrap_or_else(|_| path.clone());
            if !protected_paths.contains(&canon) {
                let _ = fs::remove_file(&path);
            }
        }
    }

    Ok(selected_path)
}

struct TempCleanup(Option<PathBuf>);

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn env_var_non_empty(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.to_string_lossy().trim().is_empty())
}

fn create_self_check_temp_home() -> Result<(PathBuf, TempCleanup)> {
    let tmp = std::env::temp_dir().join(format!(
        "arbiter-self-check-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)
        .with_context(|| format!("创建自检临时目录失败: {}", tmp.display()))?;
    Ok((tmp.clone(), TempCleanup(Some(tmp))))
}

/// 解析 `--self-check` 专用数据目录，命中默认目录、托管终端或在线宿主运行态时强制隔离至唯一临时目录
fn resolve_self_check_home() -> Result<(PathBuf, TempCleanup)> {
    if !env_var_non_empty("ARBITER_HOME") {
        return create_self_check_temp_home();
    }

    let Some(custom_path) = arbiter_workspace::sanitize_custom_arbiter_home_env() else {
        let (tmp, guard) = create_self_check_temp_home()?;
        eprintln!(
            "[arbiter-self-check] ARBITER_HOME 命中跨风味默认目录，已强制隔离至临时目录: {}",
            tmp.display()
        );
        return Ok((tmp, guard));
    };

    let in_managed_terminal = [
        "ARBITER_TERMINAL_TOKEN",
        "ARBITER_IPC_ENDPOINT",
        "ARBITER_IPC_TOKEN",
        "ARBITER_WORKSPACE_ID",
    ]
    .into_iter()
    .any(env_var_non_empty);

    let has_live_host_runtime = custom_path.join("run").join("ipc-active.json").exists()
        || endpoint_record_path(&custom_path, PTY_HOST_PROTOCOL_VERSION).exists()
        || custom_path.join("run").join("pty-host-v1.sock").exists();

    let isolation_reason = if arbiter_workspace::is_any_flavor_default_home(&custom_path) {
        Some("ARBITER_HOME 指向默认数据目录")
    } else if in_managed_terminal {
        Some("当前处于 Arbiter 托管终端环境")
    } else if has_live_host_runtime {
        Some("目标目录存在在线宿主运行态文件")
    } else {
        None
    };

    if let Some(reason) = isolation_reason {
        let (tmp, guard) = create_self_check_temp_home()?;
        eprintln!(
            "[arbiter-self-check] 检测到{reason} ({})，已强制隔离至临时目录: {}",
            custom_path.display(),
            tmp.display()
        );
        return Ok((tmp, guard));
    }

    Ok((custom_path, TempCleanup(None)))
}

/// 非 GUI 端到端自检：校验工作区发现、多仓 Worktree、AST Base+Overlay、Git Diff、IPC 鉴权与 Luau+UiNode 插件渲染
pub fn run_self_check(project_dir: &Path) -> Result<()> {
    let (home, _temp_guard) = resolve_self_check_home()?;
    arbiter_workspace::check_startup_schema_guard_in_home(&home, true)?;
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

    let diffs = collect_workspace_diffs(&project, &active_ws).unwrap_or_default();
    let git_changed_files: usize = diffs.iter().map(|g| g.files.len()).sum();

    let hub = SwarmHub::new(home.clone(), ctl_bin_dir.clone());
    let ipc_server = IpcServer::start(&home, hub.clone())?;
    let ipc_endpoint = ipc_server.endpoint.clone();

    let output = Command::new(&ctl_exe)
        .arg("peers")
        .env_remove("ARBITER_TERMINAL_TOKEN")
        .env_remove("ARBITER_CTL")
        .env("ARBITER_HOME", &home)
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
        .env_remove("ARBITER_TERMINAL_TOKEN")
        .env_remove("ARBITER_CTL")
        .env("ARBITER_HOME", &home)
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

    // 校验 ipc-active.json 已写入且 arbiter-ctl 在未注入端点/令牌环境变量时可通过动态发现执行
    let active_ipc_path = home.join("run").join("ipc-active.json");
    let active_ipc_raw = fs::read(&active_ipc_path)
        .with_context(|| format!("读取动态 IPC 发现文件失败: {}", active_ipc_path.display()))?;
    let active_ipc_record: ActiveIpcRecord = serde_json::from_slice(&active_ipc_raw)
        .with_context(|| format!("解析动态 IPC 发现文件失败: {}", active_ipc_path.display()))?;
    if active_ipc_record.endpoint != ipc_endpoint || active_ipc_record.auth_token != hub.ipc_token()
    {
        anyhow::bail!(
            "ipc-active.json 记录与当前 IPC 服务不一致: endpoint={}, pid={}",
            active_ipc_record.endpoint,
            active_ipc_record.pid
        );
    }

    let discovery_out = Command::new(&ctl_exe)
        .arg("peers")
        .env_remove("ARBITER_IPC_ENDPOINT")
        .env_remove("ARBITER_IPC_TOKEN")
        .env_remove("ARBITER_TERMINAL_TOKEN")
        .env_remove("ARBITER_CTL")
        .env("ARBITER_HOME", &home)
        .env("ARBITER_WORKSPACE_ID", active_ws.id.to_string())
        .env("ARBITER_AGENT_NAME", "self-check")
        .output()
        .with_context(|| format!("执行 {} peers（动态 IPC 发现）失败", ctl_exe.display()))?;
    if !discovery_out.status.success() {
        let err = String::from_utf8_lossy(&discovery_out.stderr);
        anyhow::bail!("arbiter-ctl peers（动态 IPC 发现）退出失败: {err}");
    }
    let discovery_stdout = String::from_utf8_lossy(&discovery_out.stdout);
    let discovery_json = discovery_stdout
        .find('[')
        .and_then(|pos| serde_json::from_str::<serde_json::Value>(&discovery_stdout[pos..]).ok())
        .with_context(|| {
            format!("arbiter-ctl peers（动态 IPC 发现）输出非合法 JSON: {discovery_stdout}")
        })?;
    if !discovery_json.is_array() {
        anyhow::bail!("arbiter-ctl peers（动态 IPC 发现）输出非 JSON 数组: {discovery_stdout}");
    }
    let ipc_active_discovery_ok = true;

    drop(ipc_server);
    hub.shutdown_all();

    // 独立验证 arbiter-pty-host 端到端闭环：同步副本 -> 拉起托管终端 -> 实时输出 -> Detach -> 重连 Attach 回放 -> 清理退出
    let host_bin = sync_pty_host_binary(&home)?;
    let client1 = PtyHostClient::connect_or_start(&home, &host_bin)?;
    let pty_cwd = strip_windows_verbatim_prefix(project.root_path.clone())
        .display()
        .to_string();
    #[cfg(unix)]
    let (pty_bin, pty_args) = (
        "/bin/sh".to_string(),
        vec![
            "-c".to_string(),
            "echo __ARBITER_SELF_CHECK_PTY__; sleep 1".to_string(),
        ],
    );
    #[cfg(not(unix))]
    let (pty_bin, pty_args) = (
        "cmd.exe".to_string(),
        vec![
            "/C".to_string(),
            "echo __ARBITER_SELF_CHECK_PTY__ & ping -n 4 127.0.0.1 >nul".to_string(),
        ],
    );
    let created = client1.create_terminal(CreateTerminalRequest {
        meta: HostTerminalMeta {
            terminal_id: Uuid::nil(),
            workspace_id: active_ws.id,
            agent_name: "self-check-pty".to_string(),
            role: "coder".to_string(),
            provider_id: "shell".to_string(),
            provider_name: "Shell".to_string(),
            cli_version_at_spawn: None,
            cwd: pty_cwd.clone(),
            model: None,
            phase_tag: None,
            session_id: None,
            session_title: None,
            custom_title: None,
            auto_titled: false,
            use_first_message_hint: false,
            first_message_hint: String::new(),
            first_message_sent: false,
            approval_patterns: Vec::new(),
            created_at_unix: 0,
            spawned_unix: 0,
            spawned_unix_ms: 0,
            resumed_from_existing: false,
            resumed_by_explicit_id: false,
            initial_ready_confirmed: Some(true),
        },
        bin: pty_bin,
        args: pty_args,
        cwd: pty_cwd,
        env: HashMap::new(),
        cols: 80,
        rows: 24,
    })?;
    let term_id = created.terminal_id;

    const SELF_CHECK_PTY_MARKER: &[u8] = b"__ARBITER_SELF_CHECK_PTY__";
    let mut live_buf = Vec::new();
    let mut live_matched = false;
    let mut replied_dsr = false;
    let live_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let now = Instant::now();
        if now >= live_deadline {
            break;
        }
        match created.events.recv_timeout(live_deadline - now) {
            Ok(TerminalStreamEvent::LiveData(bytes)) => {
                live_buf.extend_from_slice(&bytes);
                // Windows ConPTY 启用了 CURSOR_INHERIT，启动时会查询光标位置 (\x1b[6n)，需及时应答防止阻塞输出
                if !replied_dsr && live_buf.windows(4).any(|w| w == b"\x1b[6n") {
                    replied_dsr = true;
                    let _ = client1.write_pty_data(term_id, b"\x1b[1;1R");
                }
                if contains_pty_marker(&live_buf, SELF_CHECK_PTY_MARKER) {
                    live_matched = true;
                    break;
                }
            }
            Ok(TerminalStreamEvent::Exited { exit_code }) => {
                if !live_matched {
                    anyhow::bail!(
                        "PTY Host 自检终端在输出预期标记前退出 (exit_code={exit_code:?}, output={})",
                        String::from_utf8_lossy(&live_buf)
                    );
                }
                break;
            }
            Ok(TerminalStreamEvent::Disconnected { reason }) => {
                anyhow::bail!("PTY Host 自检终端接收输出期间连接断开: {reason}");
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("PTY Host 自检终端事件通道意外关闭");
            }
        }
    }
    if !live_matched {
        anyhow::bail!(
            "PTY Host 自检终端未在超时内输出预期标记: {}",
            String::from_utf8_lossy(&live_buf)
        );
    }

    client1.detach(term_id)?;
    client1.detach_all(Duration::from_secs(2))?;
    client1.close();
    drop(created);

    let client2 = PtyHostClient::connect_existing(&home)?
        .context("PTY Host 在 detach 后重连失败：未检测到存活同协议实例")?;
    let attached = client2.attach(term_id)?;
    let mut seen_begin = false;
    let mut seen_ready = false;
    let mut replay_buf = Vec::new();
    let attach_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = Instant::now();
        if now >= attach_deadline {
            break;
        }
        match attached.events.recv_timeout(attach_deadline - now) {
            Ok(TerminalStreamEvent::AttachBegin { .. }) => {
                seen_begin = true;
            }
            Ok(TerminalStreamEvent::ReplayData { data, .. }) => {
                replay_buf.extend_from_slice(&data);
            }
            Ok(TerminalStreamEvent::AttachReady { .. }) => {
                seen_ready = true;
                break;
            }
            Ok(TerminalStreamEvent::Disconnected { reason }) => {
                anyhow::bail!("PTY Host 二次附着回放期间连接断开: {reason}");
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("PTY Host 二次附着事件通道意外关闭");
            }
        }
    }
    if !seen_begin || !seen_ready {
        anyhow::bail!(
            "PTY Host 二次附着未完成完整握手回放 (seen_begin={seen_begin}, seen_ready={seen_ready})"
        );
    }
    if !contains_pty_marker(&replay_buf, SELF_CHECK_PTY_MARKER) {
        anyhow::bail!(
            "PTY Host 回放数据未包含预期标记: {}",
            String::from_utf8_lossy(&replay_buf)
        );
    }
    let pty_host_roundtrip_ok = true;

    client2.kill_terminal(term_id, Duration::from_secs(5))?;
    client2.shutdown_if_empty()?;
    client2.close();
    drop(attached);

    let endpoint_path = endpoint_record_path(&home, PTY_HOST_PROTOCOL_VERSION);
    let cleanup_deadline = Instant::now() + Duration::from_secs(5);
    let mut pty_host_endpoint_cleaned = false;
    loop {
        if !endpoint_path.exists() {
            pty_host_endpoint_cleaned = true;
            break;
        }
        if Instant::now() >= cleanup_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !pty_host_endpoint_cleaned {
        anyhow::bail!(
            "PTY Host 空闲退出后未在 2 秒内清理端点文件: {}",
            endpoint_path.display()
        );
    }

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
        cwd: project.root_path.display().to_string(),
        root_dir: project.root_path.display().to_string(),
        role_label: "编码".to_string(),
        role_duty: "完成当前编码任务".to_string(),
        custom_prompt: "工作区 \"自检\" 规则\n第二行".to_string(),
        commit_template: None,
        ..Default::default()
    };
    let worktree_ctx = WorkspacePromptContext {
        cwd: project
            .root_path
            .join(".worktrees/self-check")
            .display()
            .to_string(),
        ..sample_ws_ctx.clone()
    };
    // 从全新模板检查，避免误判用户在 default_args 中主动设置的权限。
    let tmp_session_dir = home.join(format!("self-check-session-{}", Uuid::new_v4()));
    let _session_guard = TempCleanup(Some(tmp_session_dir.clone()));
    let builtins = ensure_and_load_providers(&tmp_session_dir.join("providers"))?;
    anyhow::ensure!(
        builtins.len() == 15 && builtins.iter().all(|p| !p.approval_patterns.is_empty()),
        "内置 Provider 数量或审批匹配规则异常"
    );
    let mut agy_prompt_file = None;
    for p in builtins {
        let check_args = |args: &[&str]| -> Result<()> {
            for (i, arg) in args.iter().enumerate() {
                // Grok 新建、OpenCode 恢复时的 -s 指定会话 ID。
                if *arg == "-s"
                    && matches!(
                        (p.id.as_str(), args.get(i + 1).copied()),
                        ("grok", Some("self-check-new-sid")) | ("opencode", Some("test-sid-123"))
                    )
                {
                    continue;
                }
                let flag = arg.split('=').next().unwrap();
                anyhow::ensure!(
                    !matches!(
                        flag,
                        "--add-dir"
                            | "--dangerously-skip-permissions"
                            | "--permission-mode"
                            | "--dangerously-bypass-approvals-and-sandbox"
                            | "--ask-for-approval"
                            | "--sandbox"
                            | "--always-approve"
                            | "--yolo"
                            | "--trust"
                            | "--full-auto"
                            | "--approve-for-me"
                            | "--not-so-yolo"
                    ) && !flag.starts_with("-a")
                        && !flag.starts_with("-s"),
                    "{} 启动或恢复时注入了权限参数 {arg}",
                    p.id
                );
            }
            Ok(())
        };
        let new_sid = p.has_new_session_id_args().then_some("self-check-new-sid");
        if p.id == "pi" {
            anyhow::ensure!(new_sid.is_some(), "pi 未启用会话 ID 预分配");
        }
        for (ctx, pi_dir) in [
            (&sample_ws_ctx, None),
            (&worktree_ctx, Some("self-check-dir")),
        ] {
            let (cmd, resumed) = build_self_check_resume_commands(
                &p,
                "self-check-agent",
                &tmp_session_dir,
                ctx,
                "test-sid-123",
                pi_dir,
            )?;
            let (_, command) = cmd.rsplit_once(" && ").context("恢复命令缺少工作目录")?;
            for args in [
                command.split_whitespace().collect::<Vec<_>>(),
                resumed.args.iter().map(String::as_str).collect::<Vec<_>>(),
            ] {
                check_args(&args)?;
                if p.id == "pi" {
                    let dir = args
                        .windows(2)
                        .find(|w| w[0] == "--session-dir")
                        .map(|w| w[1]);
                    anyhow::ensure!(
                        args.windows(2).any(|w| w == ["--session", "test-sid-123"])
                            && dir == pi_dir,
                        "pi 恢复参数异常: {args:?}"
                    );
                }
            }
            if p.id == "codex" && !command.contains("codex resume test-sid-123")
                || p.id == "claude" && !command.contains("claude -r test-sid-123")
            {
                anyhow::bail!("{} 一键恢复命令格式异常: {cmd}", p.id);
            }
            let launch = build_launch_command(
                &p,
                "self-check-agent",
                &tmp_session_dir,
                false,
                None,
                new_sid,
                ctx,
            )?;
            check_args(&launch.args.iter().map(String::as_str).collect::<Vec<_>>())?;
            if p.id == "agy" {
                agy_prompt_file = launch.env.get("ARBITER_PROMPT_FILE").cloned();
            }
            if matches!(p.id.as_str(), "claude" | "pi")
                && !launch
                    .args
                    .windows(2)
                    .any(|w| w == ["--session-id", "self-check-new-sid"])
            {
                anyhow::bail!("{} 启动命令缺少 --session-id 注入: {:?}", p.id, launch.args);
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
        }
    }
    if let Some(pf) = agy_prompt_file {
        for hook_kind in ["agy-session-start"] {
            let out = Command::new(&ctl_exe)
                .args(["hook", hook_kind])
                .stdin(std::process::Stdio::null())
                .env_remove("ARBITER_IPC_ENDPOINT")
                .env_remove("ARBITER_IPC_TOKEN")
                .env_remove("ARBITER_TERMINAL_TOKEN")
                .env_remove("ARBITER_CTL")
                .env("ARBITER_HOME", &home)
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
        git_diff_groups: diffs.len(),
        git_changed_files,
        ipc_endpoint,
        ipc_active_discovery_ok,
        ctl_peers_exit_ok,
        ctl_peers_output,
        ctl_spec_status_exit_ok,
        ctl_spec_status_output,
        pty_host_roundtrip_ok,
        pty_host_endpoint_cleaned,
        providers_loaded,
        plugin_panels: panel_ids,
        plugin_ui_root_kind,
        plugin_action_notice: action_res.notice,
    };

    let json = serde_json::to_string_pretty(&report)?;
    println!("{json}");
    Ok(())
}

fn contains_pty_marker(buf: &[u8], marker: &[u8]) -> bool {
    if buf.windows(marker.len()).any(|w| w == marker) {
        return true;
    }
    let mut stripped = Vec::with_capacity(buf.len());
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x1b && i + 1 < buf.len() && buf[i + 1] == b'[' {
            i += 2;
            while i < buf.len() && !(0x40..=0x7e).contains(&buf[i]) {
                i += 1;
            }
            if i < buf.len() {
                i += 1;
            }
            continue;
        }
        stripped.push(buf[i]);
        i += 1;
    }
    stripped.windows(marker.len()).any(|w| w == marker)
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
