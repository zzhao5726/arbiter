use std::io::Read;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use arbiter_swarm::{
    AgentRole, AgentState, IpcRequest, IpcRequestEnvelope, RepoScopeSuggestionKind, ReviewFinding,
    SwarmTaskStatus, send_ipc_request_with_discovery,
};
use uuid::Uuid;

mod library;

fn main() {
    if let Err(err) = run() {
        eprintln!("错误: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return Ok(());
    }
    if matches!(args[0].as_str(), "-V" | "--version") {
        println!("arbiter-ctl {}", arbiter_workspace::CURRENT_VERSION);
        return Ok(());
    }
    if args[0] == "library" && args.get(1).is_none_or(|arg| matches!(arg.as_str(), "--help" | "-h" | "help")) {
        library::print_help();
        return Ok(());
    }

    arbiter_workspace::check_startup_schema_guard(false)?;

    match args[0].as_str() {
        "library" => return library::run(&args[1..]),
        "memory-mcp" => return library::serve_memory(&args[1..]),
        "gateway" => return run_gateway(&args[1..]),
        _ => {}
    }

    if args[0] == "hook" {
        run_hook(args.get(1).map(String::as_str).unwrap_or(""));
        return Ok(());
    }

    let arbiter_home = arbiter_workspace::arbiter_home();
    let fallback_ep = std::env::var("ARBITER_IPC_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let ws_str = std::env::var("ARBITER_WORKSPACE_ID").context("未检测到 ARBITER_WORKSPACE_ID")?;
    let workspace_id = Uuid::parse_str(&ws_str)
        .with_context(|| format!("ARBITER_WORKSPACE_ID 格式无效: {ws_str}"))?;
    let from_agent = std::env::var("ARBITER_AGENT_NAME").unwrap_or_else(|_| "unknown".to_string());
    let fallback_tok = std::env::var("ARBITER_IPC_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let request = match args[0].as_str() {
        "peers" => IpcRequest::Peers,
        "board" => IpcRequest::Board,
        "goal" => {
            let goal = args[1..].join(" ").trim().to_string();
            if goal.is_empty() {
                bail!("用法: arbiter-ctl goal \"协同总目标\"");
            }
            IpcRequest::SetGoal { goal }
        }
        "task" => parse_task(&args[1..])?,
        "spec" => parse_spec(&args[1..])?,
        "discovery" => parse_discovery(&args[1..])?,
        "send" => parse_send(&args[1..])?,
        "broadcast" => parse_broadcast(&args[1..])?,
        "notify-state" => {
            let state_raw = args
                .get(1)
                .context("缺少状态参数: idle | busy | waiting-approval")?;
            let state = AgentState::from_str_lossy(state_raw)
                .with_context(|| format!("未知状态: {state_raw}"))?;
            IpcRequest::NotifyState {
                state,
                silent: false,
            }
        }
        "repo" => parse_repo(&args[1..])?,
        other => bail!("未知子命令: {other}（执行 arbiter-ctl --help 查看用法）"),
    };

    let is_repo_add = matches!(request, IpcRequest::RepoAdd { .. });
    let is_peers = matches!(request, IpcRequest::Peers);
    let is_spec_status = matches!(request, IpcRequest::SpecStatus);
    let is_bug_list = matches!(request, IpcRequest::SpecBugList);

    let client_flavor =
        arbiter_workspace::app_flavor_id(arbiter_workspace::current_app_flavor()).to_string();
    let resp = match send_ipc_request_with_discovery(
        &arbiter_home,
        fallback_ep.as_deref(),
        fallback_tok.as_deref(),
        |token| IpcRequestEnvelope {
            workspace_id,
            from_agent: from_agent.clone(),
            auth_token: token,
            caller_token: std::env::var("ARBITER_TERMINAL_TOKEN").unwrap_or_default(),
            client_flavor: Some(client_flavor.clone()),
            request: request.clone(),
        },
        Duration::from_secs(5),
    ) {
        Ok(resp) => resp,
        Err(err) => {
            // 跨风味冲突属于确定性拒绝，直接原样透出，禁止附加“桌面端可能尚未启动”兜底提示
            if err.chain().any(|cause| {
                cause
                    .downcast_ref::<arbiter_swarm::ipc_server::IpcFlavorMismatchError>()
                    .is_some()
            }) || format!("{err:#}").contains("[flavor_mismatch]")
            {
                return Err(err);
            }
            let ctx = if fallback_ep.is_none() {
                format!(
                    "无法连接 Arbiter IPC（未检测到有效 {} 且未设置 ARBITER_IPC_ENDPOINT），请确认 Arbiter 已启动",
                    arbiter_home.join("run").join("ipc-active.json").display()
                )
            } else {
                "连接 Arbiter IPC 失败，请确认 Arbiter 正在运行".to_string()
            };
            return Err(err.context(ctx));
        }
    };

    // 含 IPC_ERR_FLAVOR_MISMATCH 在内的服务端业务拒绝均直接原样输出 resp.message
    if !resp.ok {
        bail!("{}", resp.message);
    }

    println!("{}", resp.message);
    if let Some(data) = resp.data {
        if is_repo_add && let Some(obj) = data.as_object() {
            print_repo_add_summary(obj);
        } else if is_peers && let Some(arr) = data.as_array() {
            print_peers_summary(arr);
        } else if is_spec_status && let Some(obj) = data.as_object() {
            print_spec_status_summary(obj);
        } else if is_bug_list
            && let Some(bugs) = data.get("bugs").and_then(|v| v.as_array())
        {
            println!("  缺陷 ({} 个):", bugs.len());
            for b in bugs {
                let f = |k: &str| b.get(k).map(|v| v.to_string()).unwrap_or_default();
                let fs = |k: &str| {
                    b.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("-")
                        .to_string()
                };
                println!(
                    "    - #{} [{}] {} (stage={}, task={})",
                    f("id"),
                    fs("severity"),
                    fs("title"),
                    fs("stage"),
                    fs("related_task")
                );
            }
        }
        println!("{}", serde_json::to_string_pretty(&data)?);
    }
    Ok(())
}

fn run_gateway(args: &[String]) -> Result<()> {
    use arbiter_gateway::{AppFlavor, Gateway, GatewayOptions};
    use std::process::{Command, Stdio};

    if args.first().is_none_or(|action| action != "serve") {
        bail!(
            "用法: arbiter-ctl gateway serve [--daemon] [--home <目录>] [--flavor standard|test]"
        );
    }
    let mut options = GatewayOptions::default();
    let mut args = args[1..].iter();
    let mut daemon = false;
    let mut override_flavor = false;
    let mut override_home = false;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--daemon" => daemon = true,
            "--home" => {
                options.home = std::path::absolute(args.next().context("--home 缺少目录")?)?;
                override_home = true;
            }
            "--flavor" => {
                options.flavor = match args.next().map(String::as_str) {
                    Some("standard") => AppFlavor::Standard,
                    Some("test") => AppFlavor::Test,
                    _ => bail!("--flavor 必须是 standard 或 test"),
                };
                override_flavor = true;
            }
            _ => bail!("未知网关参数 {flag}"),
        }
    }
    if override_flavor && !override_home {
        bail!("指定 --flavor 时必须同时指定 --home");
    }
    if daemon {
        if arbiter_gateway::GatewayControl::attach(&options.home)?.is_some() {
            return Ok(());
        }
        let mut child = Command::new(std::env::current_exe()?);
        child
            .args(["gateway", "serve", "--home"])
            .arg(&options.home)
            .args([
                "--flavor",
                if options.flavor == AppFlavor::Test {
                    "test"
                } else {
                    "standard"
                },
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            child.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            child.creation_flags(0x0000_0008 | 0x0000_0200);
        }
        let mut child = child.spawn()?;
        let mut exit = None;
        for _ in 0..30 {
            if let Ok(Some(_)) = arbiter_gateway::GatewayControl::attach(&options.home) {
                return Ok(());
            }
            if exit.is_none() {
                exit = child.try_wait()?;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some(status) = exit {
            bail!("网关宿主启动退出 {status}");
        }
        bail!("网关宿主启动后未通过健康检查");
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            Gateway::bind(options)
                .await?
                .serve(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await
        })
}

fn parse_task(args: &[String]) -> Result<IpcRequest> {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => Ok(IpcRequest::Board),
        "add" => {
            let mut title_parts = Vec::new();
            let mut assignee = None;
            let mut reviewer = None;
            let mut bug_id = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bug" => {
                        let raw = args.get(i + 1).context("--bug 缺少 <id>")?;
                        bug_id = Some(
                            raw.trim_start_matches('#')
                                .parse::<u32>()
                                .with_context(|| format!("--bug id 无效: {raw}"))?,
                        );
                        i += 2;
                    }
                    "--to" => {
                        assignee = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--reviewer" => {
                        reviewer = args.get(i + 1).cloned();
                        i += 2;
                    }
                    _ => {
                        title_parts.push(args[i].clone());
                        i += 1;
                    }
                }
            }
            let title = title_parts.join(" ").trim().to_string();
            if title.is_empty() {
                bail!("用法: arbiter-ctl task add \"子任务标题\" [--to @队友] [--reviewer @审查] [--bug <id>]");
            }
            Ok(IpcRequest::TaskAdd {
                title,
                assignee,
                reviewer,
                bug_id,
            })
        }
        "update" => {
            let mut id_opt: Option<u32> = None;
            let mut status_opt: Option<String> = None;
            let mut note_parts: Vec<String> = Vec::new();
            let mut review_dispatch_id: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--status" | "-s" => {
                        if let Some(v) = args.get(i + 1) {
                            status_opt = Some(v.clone());
                        }
                        i += 2;
                    }
                    "--note" | "-m" => {
                        if let Some(v) = args.get(i + 1) {
                            note_parts.push(v.clone());
                        }
                        i += 2;
                    }
                    _ => {
                        if let Some(raw) = take_review_dispatch_id_flag(args, &mut i)? {
                            review_dispatch_id = Some(raw);
                        } else {
                            let tok = args[i].as_str();
                            if id_opt.is_none()
                                && let Ok(parsed) = tok.trim_start_matches('#').parse::<u32>()
                            {
                                id_opt = Some(parsed);
                            } else if status_opt.is_none() {
                                status_opt = Some(tok.to_string());
                            } else {
                                note_parts.push(tok.to_string());
                            }
                            i += 1;
                        }
                    }
                }
            }
            let id = id_opt.context(
                "用法: arbiter-ctl task update <id> <todo|doing|review|done> [\"说明\"]",
            )?;
            let status_raw = status_opt.context("缺少状态: todo | doing | review | done")?;
            let status = SwarmTaskStatus::from_str_lossy(&status_raw)
                .with_context(|| format!("未知任务状态: {status_raw}"))?;
            let note = if note_parts.is_empty() {
                None
            } else {
                Some(note_parts.join(" "))
            };
            Ok(IpcRequest::TaskUpdate {
                id,
                status,
                note,
                review_dispatch_id,
            })
        }
        other => bail!("未知 task 子命令: {other}"),
    }
}

fn parse_spec(args: &[String]) -> Result<IpcRequest> {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    match sub {
        "status" => Ok(IpcRequest::SpecStatus),
        "validate" => Ok(IpcRequest::SpecValidate),
        "sync-design" => Ok(IpcRequest::SpecSyncDesign),
        "promote" | "new" => parse_spec_promote(&args[1..]),
        "add" => {
            let mut title_parts = Vec::new();
            let mut group = None;
            let mut assignee = None;
            let mut reviewer = None;
            let mut depends_on = Vec::new();
            let mut bug_id = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--bug" => {
                        let raw = args.get(i + 1).context("--bug 缺少 <id>")?;
                        bug_id = Some(
                            raw.trim_start_matches('#')
                                .parse::<u32>()
                                .with_context(|| format!("--bug id 无效: {raw}"))?,
                        );
                        i += 2;
                    }
                    "--group" | "-g" => {
                        group = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--to" => {
                        assignee = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--reviewer" => {
                        reviewer = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--depends" | "-d" => {
                        if let Some(raw) = args.get(i + 1) {
                            depends_on.extend(
                                raw.split(',')
                                    .map(|s| s.trim().trim_start_matches('#').to_string())
                                    .filter(|s| !s.is_empty()),
                            );
                        }
                        i += 2;
                    }
                    _ => {
                        title_parts.push(args[i].clone());
                        i += 1;
                    }
                }
            }
            let title = title_parts.join(" ").trim().to_string();
            if title.is_empty() {
                bail!(
                    "用法: arbiter-ctl spec add \"任务内容\" [--group \"分组\"] [--to @实现] [--reviewer @审查] [--depends 1.1,1.2]"
                );
            }
            Ok(IpcRequest::SpecAdd {
                group,
                title,
                assignee,
                reviewer,
                depends_on,
                bug_id,
            })
        }
        "critic" => {
            let usage = "用法: arbiter-ctl spec critic pass|block \"<结论>\" [--dispatch-id <id>] [--change <key>] [--proposal-version <u32>] [--design-revision <u32>]";
            let verdict = args.get(1).map(String::as_str).unwrap_or("");
            if !matches!(verdict, "pass" | "block") {
                bail!("{usage}");
            }
            let mut summary_parts = Vec::new();
            let mut expected_change_key: Option<String> = None;
            let mut expected_proposal_version: Option<u32> = None;
            let mut expected_design_revision: Option<u32> = None;
            let mut dispatch_id: Option<u64> = None;
            let mut i = 2;
            while i < args.len() {
                if let Some(raw) = take_flag_value(args, &mut i, "--change")? {
                    let val = raw.trim();
                    if val.is_empty() {
                        bail!("--change 不能为空");
                    }
                    expected_change_key = Some(val.to_string());
                } else if let Some(raw) = take_flag_value(args, &mut i, "--proposal-version")? {
                    expected_proposal_version = Some(
                        raw.trim()
                            .parse::<u32>()
                            .with_context(|| format!("--proposal-version 无效: {raw}"))?,
                    );
                } else if let Some(raw) = take_flag_value(args, &mut i, "--design-revision")? {
                    expected_design_revision = Some(
                        raw.trim()
                            .parse::<u32>()
                            .with_context(|| format!("--design-revision 无效: {raw}"))?,
                    );
                } else if let Some(raw) = take_flag_value(args, &mut i, "--dispatch-id")? {
                    dispatch_id = Some(
                        raw.trim()
                            .parse::<u64>()
                            .with_context(|| format!("--dispatch-id 无效: {raw}"))?,
                    );
                } else {
                    summary_parts.push(args[i].clone());
                    i += 1;
                }
            }
            Ok(IpcRequest::SpecCritic {
                verdict: verdict.to_string(),
                summary: summary_parts.join(" ").trim().to_string(),
                expected_change_key,
                expected_proposal_version,
                expected_design_revision,
                dispatch_id,
            })
        }
        "bug" => parse_spec_bug(&args[1..]),
        "claim" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec claim <task-key>")?;
            Ok(IpcRequest::SpecClaim { key })
        }
        "submit" => {
            let usage = "用法: arbiter-ctl spec submit <task-key> [\"改动与自测说明\"] [--files <p1,p2,...>] [--commits <sha1,sha2,...>]";
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context(usage)?;
            let mut note_parts = Vec::new();
            let mut files = Vec::new();
            let mut commits = Vec::new();
            let mut i = 2;
            while i < args.len() {
                if let Some(raw) = take_flag_value(args, &mut i, "--files")? {
                    push_csv_items(&mut files, raw);
                } else if let Some(raw) = take_flag_value(args, &mut i, "--commits")? {
                    push_csv_items(&mut commits, raw);
                } else if let Some(raw) = take_flag_value(args, &mut i, "--commit-range")? {
                    push_csv_items(&mut commits, raw);
                } else {
                    note_parts.push(args[i].clone());
                    i += 1;
                }
            }
            let note_raw = note_parts.join(" ").trim().to_string();
            let note = (!note_raw.is_empty()).then_some(note_raw);
            Ok(IpcRequest::SpecSubmit {
                key,
                note,
                files,
                commits,
            })
        }
        "approve" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec approve <task-key> [\"审查通过结论\"] [--review-dispatch-id <id>]")?;
            let mut note_parts = Vec::new();
            let mut review_dispatch_id: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if let Some(raw) = take_review_dispatch_id_flag(args, &mut i)? {
                    review_dispatch_id = Some(raw);
                } else {
                    note_parts.push(args[i].clone());
                    i += 1;
                }
            }
            let note_raw = note_parts.join(" ").trim().to_string();
            let note = (!note_raw.is_empty()).then_some(note_raw);
            Ok(IpcRequest::SpecApprove {
                key,
                note,
                review_dispatch_id,
            })
        }
        "reject" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec reject <task-key> \"具体修改意见\" [--finding file:line:msg] [--review-dispatch-id <id>]")?;
            let mut note_parts = Vec::new();
            let mut findings = Vec::new();
            let mut review_dispatch_id: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--finding" || args[i] == "-f" {
                    if let Some(raw) = args.get(i + 1) {
                        findings.push(parse_cli_finding(raw, findings.len() + 1));
                    }
                    i += 2;
                } else if let Some(raw) = take_review_dispatch_id_flag(args, &mut i)? {
                    review_dispatch_id = Some(raw);
                } else {
                    note_parts.push(args[i].clone());
                    i += 1;
                }
            }
            let note = note_parts.join(" ").trim().to_string();
            if note.is_empty() {
                bail!("用法: arbiter-ctl spec reject <task-key> \"具体修改意见\"（意见不能为空）");
            }
            Ok(IpcRequest::SpecReject {
                key,
                note,
                findings,
                review_dispatch_id,
            })
        }
        "amend" => {
            let reason = args[1..].join(" ").trim().to_string();
            if reason.is_empty() {
                bail!("用法: arbiter-ctl spec amend \"需求变更说明\"");
            }
            Ok(IpcRequest::SpecAmend { reason })
        }
        "reopen" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec reopen <task-key> [\"重开原因\"]")?;
            let reason_raw = args[2..].join(" ").trim().to_string();
            let reason = (!reason_raw.is_empty()).then_some(reason_raw);
            Ok(IpcRequest::SpecReopen { key, reason })
        }
        "decision" => {
            let content = args[1..].join(" ").trim().to_string();
            if content.is_empty() {
                bail!("用法: arbiter-ctl spec decision \"共享决策或契约变更说明\"");
            }
            Ok(IpcRequest::SpecDecision { content })
        }
        "handoff" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec handoff <task-key> --to @agent [\"交接说明\"]")?;
            let mut target = None;
            let mut note_parts = Vec::new();
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--to" {
                    target = args.get(i + 1).cloned();
                    i += 2;
                } else {
                    note_parts.push(args[i].clone());
                    i += 1;
                }
            }
            let target = target.context("缺少 --to @agent 参数")?;
            let note_raw = note_parts.join(" ").trim().to_string();
            let note = (!note_raw.is_empty()).then_some(note_raw);
            Ok(IpcRequest::SpecHandoff { key, target, note })
        }
        "check" => parse_spec_check(&args[1..]),
        other => bail!("未知 spec 子命令: {other}（执行 arbiter-ctl --help 查看用法）"),
    }
}

fn take_flag_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<Option<&'a str>> {
    let arg = args[*i].as_str();
    if arg == flag {
        let raw = args
            .get(*i + 1)
            .with_context(|| format!("缺少 {flag} 参数值"))?;
        *i += 2;
        Ok(Some(raw.as_str()))
    } else if let Some(rest) = arg.strip_prefix(flag)
        && let Some(raw) = rest.strip_prefix('=')
    {
        *i += 1;
        Ok(Some(raw))
    } else {
        Ok(None)
    }
}

/// 解析审查轮次令牌 `--review-dispatch-id <id>`（兼容别名 `--dispatch-id` 与 `--flag=value` 形式）
fn take_review_dispatch_id_flag(args: &[String], i: &mut usize) -> Result<Option<String>> {
    for flag in ["--review-dispatch-id", "--dispatch-id"] {
        if let Some(raw) = take_flag_value(args, i, flag)? {
            let id = raw.trim().to_string();
            if id.is_empty() {
                bail!("{flag} 不能为空");
            }
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn push_csv_items(dst: &mut Vec<String>, raw: &str) {
    dst.extend(
        raw.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    );
}

fn parse_spec_bug(args: &[String]) -> Result<IpcRequest> {
    let parse_id = |usage: &str| -> Result<u32> {
        args.get(1)
            .and_then(|s| s.trim_start_matches('#').parse::<u32>().ok())
            .with_context(|| usage.to_string())
    };
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" => Ok(IpcRequest::SpecBugList),
        "add" => {
            let usage = "用法: arbiter-ctl spec bug add <标题...> [--severity P0..P3] [--task <key>] [--body <md> | --stdin] [--attach <path>...]";
            let mut title_parts = Vec::new();
            let (mut severity, mut related_task, mut body) = (None, None, None);
            let mut attachments = Vec::new();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--severity" => {
                        severity = Some(args.get(i + 1).context(usage)?.to_uppercase());
                        i += 2;
                    }
                    "--task" => {
                        related_task = Some(
                            args.get(i + 1)
                                .context(usage)?
                                .trim_start_matches('#')
                                .to_string(),
                        );
                        i += 2;
                    }
                    "--body" => {
                        body = Some(args.get(i + 1).context(usage)?.clone());
                        i += 2;
                    }
                    "--stdin" => {
                        let mut buf = String::new();
                        std::io::stdin().read_to_string(&mut buf)?;
                        body = Some(buf);
                        i += 1;
                    }
                    "--attach" => {
                        attachments.push(args.get(i + 1).context(usage)?.clone());
                        i += 2;
                    }
                    _ => {
                        title_parts.push(args[i].clone());
                        i += 1;
                    }
                }
            }
            let title = title_parts.join(" ").trim().to_string();
            if title.is_empty() {
                bail!("{usage}");
            }
            if let Some(sev) = &severity
                && !matches!(sev.as_str(), "P0" | "P1" | "P2" | "P3")
            {
                bail!("--severity 取值 P0|P1|P2|P3，收到: {sev}");
            }
            Ok(IpcRequest::SpecBugAdd {
                title,
                severity,
                related_task,
                body,
                attachments,
            })
        }
        "triage" => {
            let usage = "用法: arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid --reason \"<理由>\"";
            let id = parse_id(usage)?;
            let (mut kind, mut reason) = (None, None);
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--kind" => kind = args.get(i + 1).cloned(),
                    "--reason" => reason = args.get(i + 1).cloned(),
                    _ => bail!("{usage}"),
                }
                i += 2;
            }
            let kind = kind.context(usage)?;
            if !matches!(kind.as_str(), "impl" | "design" | "requirement" | "invalid") {
                bail!("--kind 取值 impl|design|requirement|invalid，收到: {kind}");
            }
            let reason = reason.filter(|r| !r.trim().is_empty()).context(usage)?;
            Ok(IpcRequest::SpecBugTriage { id, kind, reason })
        }
        "escalate" => {
            let usage = "用法: arbiter-ctl spec bug escalate <id> --reason \"<理由>\"";
            let id = parse_id(usage)?;
            let reason = (args.get(2).map(String::as_str) == Some("--reason"))
                .then(|| args.get(3).cloned())
                .flatten()
                .filter(|r| !r.trim().is_empty())
                .context(usage)?;
            Ok(IpcRequest::SpecBugEscalate { id, reason })
        }
        "link-req" => {
            let usage = "用法: arbiter-ctl spec bug link-req <id> [--external \"<备注>\"] [--sync] [--absorbed \"<原因>\"]";
            let id = parse_id(usage)?;
            let mut external_note: Option<String> = None;
            let mut sync = false;
            let mut absorbed_reason: Option<String> = None;
            let set_non_empty = |flag: &str, slot: &mut Option<String>, raw: &str| -> Result<()> {
                if slot.is_some() {
                    bail!("重复参数 {flag}\n{usage}");
                }
                let val = raw.trim().to_string();
                if val.is_empty() {
                    bail!("{flag} 内容不能为空\n{usage}");
                }
                *slot = Some(val);
                Ok(())
            };
            let mut i = 2;
            while i < args.len() {
                let arg = args[i].as_str();
                if arg == "--sync" {
                    if sync {
                        bail!("重复参数 --sync\n{usage}");
                    }
                    sync = true;
                    i += 1;
                } else if arg == "--external" {
                    let raw = args.get(i + 1).context(usage)?;
                    set_non_empty("--external", &mut external_note, raw)?;
                    i += 2;
                } else if let Some(raw) = arg.strip_prefix("--external=") {
                    set_non_empty("--external", &mut external_note, raw)?;
                    i += 1;
                } else if arg == "--absorbed" {
                    let raw = args.get(i + 1).context(usage)?;
                    set_non_empty("--absorbed", &mut absorbed_reason, raw)?;
                    i += 2;
                } else if let Some(raw) = arg.strip_prefix("--absorbed=") {
                    set_non_empty("--absorbed", &mut absorbed_reason, raw)?;
                    i += 1;
                } else {
                    bail!("未知或无效参数: {arg}\n{usage}");
                }
            }
            let mode_count = usize::from(external_note.is_some())
                + usize::from(sync)
                + usize::from(absorbed_reason.is_some());
            if mode_count == 0 {
                bail!("必须指定 --external、--sync 或 --absorbed 之一\n{usage}");
            }
            if mode_count > 1 {
                bail!("--external、--sync 与 --absorbed 互斥，仅能指定其中之一\n{usage}");
            }
            Ok(IpcRequest::SpecBugLinkProposal {
                id,
                external_note,
                sync,
                absorbed_reason,
            })
        }
        other => bail!("未知 spec bug 子命令: {other}（add|triage|escalate|link-req|list）"),
    }
}

fn parse_discovery(args: &[String]) -> Result<IpcRequest> {
    let sub = args.first().map(String::as_str).unwrap_or("sync");
    match sub {
        "sync" => {
            let mut discovery_id = None;
            let mut status = None;
            let mut final_title = None;
            let mut final_summary = None;
            let mut suggested_slug = None;
            let mut result_file = None;
            let mut promoted_change = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--id" => {
                        discovery_id = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--status" => {
                        status = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--title" => {
                        final_title = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--summary" => {
                        final_summary = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--slug" => {
                        suggested_slug = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--result" => {
                        result_file = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--promoted-change" => {
                        promoted_change = args.get(i + 1).cloned();
                        i += 2;
                    }
                    _ => {
                        if result_file.is_none() && (args[i].ends_with(".md") || args[i].contains('/')) {
                            result_file = Some(args[i].clone());
                        } else if final_summary.is_none() {
                            final_summary = Some(args[i].clone());
                        }
                        i += 1;
                    }
                }
            }
            Ok(IpcRequest::DiscoverySync {
                discovery_id,
                status,
                final_title,
                final_summary,
                suggested_slug,
                result_file,
                promoted_change,
            })
        }
        other => bail!("未知 discovery 子命令: {other}（用法: arbiter-ctl discovery sync [--id <id>] [--status ready] [--title ...] [--summary ...] [--slug ...] [--result result.md]）"),
    }
}

fn parse_spec_promote(args: &[String]) -> Result<IpcRequest> {
    let mut slug: Option<String> = None;
    let mut title: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut discovery_id: Option<String> = None;
    let mut result_file: Option<String> = None;
    let mut quick = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--slug" => {
                slug = args.get(i + 1).cloned();
                i += 2;
            }
            "--title" => {
                title = args.get(i + 1).cloned();
                i += 2;
            }
            "--summary" => {
                summary = args.get(i + 1).cloned();
                i += 2;
            }
            "--discovery-id" => {
                discovery_id = args.get(i + 1).cloned();
                i += 2;
            }
            "--result" => {
                result_file = args.get(i + 1).cloned();
                i += 2;
            }
            "--quick" => {
                quick = true;
                i += 1;
            }
            other => {
                if slug.is_none() {
                    slug = Some(other.to_string());
                } else if title.is_none() {
                    title = Some(other.to_string());
                }
                i += 1;
            }
        }
    }
    let slug = slug
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .context("用法: arbiter-ctl spec promote <slug> [--title \"标题\"] [--summary \"简介\"] [--discovery-id <id>] [--result <path>] [--quick]")?;
    Ok(IpcRequest::SpecPromote {
        slug,
        title,
        summary,
        discovery_id,
        result_file,
        quick,
    })
}

fn parse_cli_finding(raw: &str, idx: usize) -> ReviewFinding {
    let parts: Vec<&str> = raw.splitn(4, ':').collect();
    let (repo, file, line, comment) = match parts.as_slice() {
        [r, f, ln, msg] if ln.trim().parse::<u32>().is_ok() => (
            r.trim().to_string(),
            f.trim().to_string(),
            ln.trim().parse::<u32>().unwrap_or(1),
            msg.trim().to_string(),
        ),
        [f, ln, msg] if ln.trim().parse::<u32>().is_ok() => (
            String::new(),
            f.trim().to_string(),
            ln.trim().parse::<u32>().unwrap_or(1),
            msg.trim().to_string(),
        ),
        [f, msg] => (
            String::new(),
            f.trim().to_string(),
            1,
            msg.trim().to_string(),
        ),
        _ => (String::new(), String::new(), 1, raw.trim().to_string()),
    };
    ReviewFinding {
        id: format!("F-{idx}"),
        severity: "major".to_string(),
        repo,
        file,
        line,
        comment,
        author: std::env::var("ARBITER_AGENT_NAME").unwrap_or_else(|_| "reviewer".to_string()),
        resolved: false,
    }
}

fn parse_spec_check(args: &[String]) -> Result<IpcRequest> {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => Ok(IpcRequest::SpecCheckList),
        "add" => {
            let mut name_parts = Vec::new();
            let mut cmd = String::new();
            let mut repo = None;
            let mut kind = "command".to_string();
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--cmd" => {
                        cmd = args.get(i + 1).cloned().unwrap_or_default();
                        i += 2;
                    }
                    "--repo" => {
                        repo = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--gate" => {
                        kind = "gate".to_string();
                        i += 1;
                    }
                    "--manual" => {
                        kind = "manual".to_string();
                        i += 1;
                    }
                    _ => {
                        name_parts.push(args[i].clone());
                        i += 1;
                    }
                }
            }
            let name = name_parts.join(" ").trim().to_string();
            if name.is_empty() {
                bail!("用法: arbiter-ctl spec check add \"检查项名称\" [--cmd \"命令\"] [--repo \"仓名\"] [--gate]");
            }
            Ok(IpcRequest::SpecCheckAdd {
                name,
                kind,
                repo,
                command: cmd,
            })
        }
        "pass" | "fail" => {
            let id = args
                .get(1)
                .cloned()
                .context("用法: arbiter-ctl spec check <pass|fail> <check-id> [\"输出\"]")?;
            let output_raw = args[2..].join(" ").trim().to_string();
            let output = (!output_raw.is_empty()).then_some(output_raw);
            Ok(IpcRequest::SpecCheckPass {
                id,
                passed: sub == "pass",
                output,
            })
        }
        other => bail!("未知 check 子命令: {other}"),
    }
}

fn parse_send(args: &[String]) -> Result<IpcRequest> {
    let target = args
        .first()
        .context("用法: arbiter-ctl send @<目标角色> \"消息内容\" | --stdin")?
        .clone();
    let use_stdin = args.iter().any(|a| a == "--stdin");
    let message = if use_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        args[1..]
            .iter()
            .filter(|a| *a != "--stdin")
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if message.trim().is_empty() {
        bail!("发送消息内容不能为空");
    }
    Ok(IpcRequest::Send { target, message })
}

fn parse_broadcast(args: &[String]) -> Result<IpcRequest> {
    let use_stdin = args.iter().any(|a| a == "--stdin");
    let message = if use_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        args.iter()
            .filter(|a| *a != "--stdin")
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    };
    if message.trim().is_empty() {
        bail!("广播消息内容不能为空");
    }
    Ok(IpcRequest::Broadcast { message })
}

fn print_repo_add_summary(obj: &serde_json::Map<String, serde_json::Value>) {
    if let Some(added_arr) = obj.get("added").and_then(|v| v.as_array()) {
        for item in added_arr {
            let name = item.get("repo_name").and_then(|v| v.as_str()).unwrap_or("-");
            let branch = item.get("branch").and_then(|v| v.as_str()).unwrap_or("-");
            let wt = item
                .get("worktree_path")
                .and_then(|v| v.as_str())
                .unwrap_or("-");
            println!("  + {name} (branch: {branch}) -> {wt}");
        }
    }
    if let Some(biz) = obj.get("business_repos").and_then(|v| v.as_array()) {
        let names: Vec<&str> = biz.iter().filter_map(|v| v.as_str()).collect();
        let is_multi = obj
            .get("is_multi_repo")
            .and_then(|v| v.as_bool())
            .unwrap_or(names.len() >= 2);
        let primary = obj
            .get("primary_repo")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        println!(
            "  业务子仓 ({} 个, {}): {} | 主仓: {}",
            names.len(),
            if is_multi { "多仓模式" } else { "单仓模式" },
            if names.is_empty() {
                "-".to_string()
            } else {
                names.join(", ")
            },
            primary
        );
    }
    if let Some(od) = obj.get("overall_design_path").and_then(|v| v.as_str()) {
        println!("  全局方案路径 (overall-design.md): {od}");
    }
    if let Some(synced) = obj.get("proposal_synced_paths").and_then(|v| v.as_array())
        && !synced.is_empty()
    {
        println!("  已同步 proposal.md ({} 个):", synced.len());
        for p in synced {
            if let Some(s) = p.as_str() {
                println!("    - {s}");
            }
        }
    }
}

fn print_peers_summary(arr: &[serde_json::Value]) {
    if arr.is_empty() {
        println!("  (当前工作区暂无在线终端)");
        return;
    }
    for item in arr {
        let agent = item
            .get("agent_name")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let title = item
            .get("display_title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(agent);
        let provider_name = item
            .get("provider_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| item.get("provider_id").and_then(|v| v.as_str()))
            .unwrap_or("-");
        let model = item
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let phase_tag = item
            .get("phase_tag")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("-");
        let state = item.get("state").and_then(|v| v.as_str()).unwrap_or("-");
        let queued = item
            .get("queued_messages")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let provider_model = match model {
            Some(m) => format!("{provider_name}/{m}"),
            None => provider_name.to_string(),
        };
        if queued > 0 {
            println!(
                "  - {title} (@{agent}) | {provider_model} | phase_tag: {phase_tag} | {state} | queued: {queued}"
            );
        } else {
            println!(
                "  - {title} (@{agent}) | {provider_model} | phase_tag: {phase_tag} | {state}"
            );
        }
    }
}

fn print_spec_status_summary(obj: &serde_json::Map<String, serde_json::Value>) {
    if let Some(routes) = obj.get("stage_agent_routes").and_then(|v| v.as_object()) {
        println!("  阶段路由 (stage_agent_routes):");
        for (slot, label) in [
            ("planning", "方案规划 (planning)"),
            ("critic", "方案评审 (critic)"),
            ("implement", "编码实施 (implement)"),
        ] {
            if let Some(cfg) = routes.get(slot).and_then(|v| v.as_object()) {
                let provider_id = cfg
                    .get("provider_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("-");
                let model = cfg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default");
                let policy = cfg
                    .get("session_policy")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-");
                println!("    - {label}: provider={provider_id}, model={model}, session_policy={policy}");
            }
        }
    }
    if let Some(peers) = obj.get("peers").and_then(|v| v.as_array()) {
        println!("  工作区终端 ({} 个):", peers.len());
        print_peers_summary(peers);
    }
}

fn parse_cli_suggestion_kind(raw: &str) -> Result<RepoScopeSuggestionKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "missing" => Ok(RepoScopeSuggestionKind::Missing),
        "auto-mounted" => Ok(RepoScopeSuggestionKind::AutoMounted),
        "reference" => Ok(RepoScopeSuggestionKind::Reference),
        "redundant" => Ok(RepoScopeSuggestionKind::Redundant),
        _ => bail!(
            "无效的 --kind 参数: {raw}（仅允许 missing | auto-mounted | redundant）"
        ),
    }
}

fn parse_repo(args: &[String]) -> Result<IpcRequest> {
    let sub = args
        .first()
        .context("用法: arbiter-ctl repo <list|add|remove|suggest> ...")?;
    match sub.as_str() {
        "list" => Ok(IpcRequest::RepoList),
        "add" => {
            let mut repos = Vec::new();
            let mut base = None;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--base" {
                    base = args.get(i + 1).cloned();
                    i += 2;
                } else {
                    repos.push(args[i].clone());
                    i += 1;
                }
            }
            if repos.is_empty() {
                bail!("用法: arbiter-ctl repo add <repo...> [--base <branch>]");
            }
            Ok(IpcRequest::RepoAdd { repos, base })
        }
        "remove" => {
            let force = args.iter().any(|a| a == "--force");
            let repo = args[1..]
                .iter()
                .find(|a| *a != "--force")
                .cloned()
                .context("用法: arbiter-ctl repo remove <repo> [--force]")?;
            Ok(IpcRequest::RepoRemove { repo, force })
        }
        "suggest" => {
            if args.get(1).map(String::as_str) == Some("list") {
                if args.len() > 2 {
                    bail!("用法: arbiter-ctl repo suggest list");
                }
                return Ok(IpcRequest::RepoSuggestList);
            }
            let mut repo: Option<String> = None;
            let mut kind_raw: Option<String> = None;
            let mut reason: Option<String> = None;
            let mut paused_planning = false;
            let mut i = 1;
            while i < args.len() {
                let arg = args[i].as_str();
                if arg == "--pause" {
                    paused_planning = true;
                    i += 1;
                } else if arg == "--kind" {
                    let val = args.get(i + 1).context("缺少 --kind 参数值")?;
                    kind_raw = Some(val.clone());
                    i += 2;
                } else if let Some(val) = arg.strip_prefix("--kind=") {
                    kind_raw = Some(val.to_string());
                    i += 1;
                } else if arg == "--reason" {
                    let val = args.get(i + 1).context("缺少 --reason 参数值")?;
                    reason = Some(val.clone());
                    i += 2;
                } else if let Some(val) = arg.strip_prefix("--reason=") {
                    reason = Some(val.to_string());
                    i += 1;
                } else if arg.starts_with('-') {
                    bail!(
                        "未知参数: {arg}（用法: arbiter-ctl repo suggest <repo> --kind <missing|auto-mounted|redundant> --reason \"<原因>\" [--pause]）"
                    );
                } else if repo.is_none() {
                    repo = Some(arg.to_string());
                    i += 1;
                } else {
                    bail!(
                        "多余的位置参数: {arg}（用法: arbiter-ctl repo suggest <repo> --kind <missing|auto-mounted|redundant> --reason \"<原因>\" [--pause]）"
                    );
                }
            }
            let repo = repo
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl repo suggest <repo> --kind <missing|auto-mounted|redundant> --reason \"<原因>\" [--pause]")?;
            let kind_str =
                kind_raw.context("缺少 --kind <missing|auto-mounted|redundant> 参数")?;
            let kind = parse_cli_suggestion_kind(&kind_str)?;
            let reason = reason
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .context("缺少 --reason \"<原因>\" 参数或原因不能为空")?;
            Ok(IpcRequest::RepoSuggest {
                repo,
                kind,
                reason,
                paused_planning,
            })
        }
        other => bail!("未知 repo 子命令: {other}（支持: list | add | remove | suggest）"),
    }
}

fn run_hook(kind: &str) {
    let mut stdin_buf = String::new();
    let _ = std::io::stdin().read_to_string(&mut stdin_buf);

    let ws_id = std::env::var("ARBITER_WORKSPACE_ID").unwrap_or_default();
    if ws_id.trim().is_empty() {
        println!("{{}}");
        return;
    }

    match kind {
        "agy-session-start" => {
            if let Some(prompt) = load_hook_prompt() {
                let payload = serde_json::json!({
                    "injectSteps": [{
                        "systemMessage": {
                            "systemMessage": prompt
                        }
                    }]
                });
                println!("{payload}");
            } else {
                println!("{{}}");
            }
        }
        "gemini-session-start" => {
            if let Some(prompt) = load_hook_prompt() {
                let payload = serde_json::json!({
                    "hookSpecificOutput": {
                        "hookEventName": "SessionStart",
                        "additionalContext": prompt
                    }
                });
                println!("{payload}");
            } else {
                println!("{{}}");
            }
        }
        "agy-pre-invocation" | "cursor-before-submit" | "pre-invocation" | "busy" => {
            send_hook_state(&ws_id, AgentState::Busy, false);
            println!("{{}}");
        }
        "agy-stop" | "cursor-stop" | "gemini-stop" | "stop" | "idle" => {
            send_hook_state(&ws_id, AgentState::Idle, false);
            println!("{{}}");
        }
        // Claude SessionStart 静音就绪：不得触发「任务完成」通知
        "ready" | "session-start" | "claude-session-start" => {
            send_hook_state(&ws_id, AgentState::Idle, true);
            println!("{{}}");
        }
        "agy-notification" | "notification" => {
            send_hook_state(&ws_id, AgentState::WaitingApproval, false);
            println!("{{}}");
        }
        _ => println!("{{}}"),
    }
}

fn send_hook_state(ws_id_raw: &str, state: AgentState, silent: bool) {
    let Ok(workspace_id) = Uuid::parse_str(ws_id_raw.trim()) else {
        return;
    };
    let arbiter_home = arbiter_workspace::arbiter_home();
    let fallback_ep = std::env::var("ARBITER_IPC_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let from_agent = std::env::var("ARBITER_AGENT_NAME").unwrap_or_else(|_| "unknown".to_string());
    let fallback_tok = std::env::var("ARBITER_IPC_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let _ = send_ipc_request_with_discovery(
        &arbiter_home,
        fallback_ep.as_deref(),
        fallback_tok.as_deref(),
        |token| IpcRequestEnvelope {
            workspace_id,
            from_agent: from_agent.clone(),
            auth_token: token,
            caller_token: std::env::var("ARBITER_TERMINAL_TOKEN").unwrap_or_default(),
            client_flavor: Some(
                arbiter_workspace::app_flavor_id(arbiter_workspace::current_app_flavor())
                    .to_string(),
            ),
            request: IpcRequest::NotifyState { state, silent },
        },
        Duration::from_secs(3),
    );
}

fn load_hook_prompt() -> Option<String> {
    if let Ok(path) = std::env::var("ARBITER_PROMPT_FILE") {
        let trimmed_path = path.trim();
        if !trimmed_path.is_empty()
            && let Ok(content) = std::fs::read_to_string(trimmed_path)
            && !content.trim().is_empty()
        {
            return Some(content);
        }
    }

    let agent_name = std::env::var("ARBITER_AGENT_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let role_raw = std::env::var("ARBITER_AGENT_ROLE").unwrap_or_default();
    let role = AgentRole::from_str_lossy(&role_raw);
    let project_name = std::env::var("ARBITER_PROJECT_NAME").unwrap_or_default();
    let workspace_name = std::env::var("ARBITER_WORKSPACE_NAME").unwrap_or_default();
    let root_dir = std::env::var("ARBITER_ROOT_PROJECT_DIR").unwrap_or_default();

    let mut prompt = format!(
        "你当前在 Arbiter Multi-Agent 协同工作区运行，你的身份是 @{agent_name}（角色：{}）。\n\
         {}\n\
         你可以使用终端命令 `arbiter-ctl` 与其他终端 Agent 协同（`spec status` / `spec add` / `spec claim` / `spec submit` / `spec approve` / `spec reject` / `spec amend` / `spec reopen` / `spec sync-design` / `spec promote` / `discovery sync` / `peers` / `send` / `broadcast`）。",
        role.label(),
        role.duty_prompt()
    );
    if !project_name.is_empty() || !workspace_name.is_empty() {
        prompt.push_str(&format!(
            "\n\n[当前工作区上下文]\n- 所属项目: {project_name}\n- 当前工作区: {workspace_name}"
        ));
        if !root_dir.is_empty() {
            prompt.push_str(&format!("\n- 根项目目录: {root_dir}"));
        }
    }
    Some(prompt)
}

fn print_help() {
    println!(
        r#"arbiter-ctl - Arbiter 多 Agent 协同与 Spec 编排命令行工具

通用选项:
  -V, --version                                          显示版本信息
  -h, --help                                             显示此帮助信息
  library --help                                         查看资源库管理命令
  memory-mcp                                             通过标准输入输出提供记忆 MCP
  gateway serve [--daemon]                               启动本地路由网关

推荐 Spec 协同命令:
  arbiter-ctl spec status                                查看当前变更、阶段与任务归属
  arbiter-ctl spec add "任务" [--group "组"] [--to @终端] [--reviewer @审查] [--depends 1.1] [--bug <id>]
  arbiter-ctl spec claim <task-key>                      认领任务（防多实现终端撞单）
  arbiter-ctl spec submit <task-key> ["改动说明"] [--files <p1,p2>] [--commits <sha1,sha2>]  提交审查（自动唤醒审查终端）
  arbiter-ctl spec approve <task-key> ["通过结论"] [--review-dispatch-id <id>]  审查通过（自动勾选 tasks.md，须携带审查投递令牌）
  arbiter-ctl spec reject <task-key> "意见" [--finding file:line:msg] [--review-dispatch-id <id>]  审查打回并记录结构化意见（须携带审查投递令牌）
  arbiter-ctl spec critic pass|block "<结论>" [--dispatch-id <id>] [--change <key>] [--proposal-version <v>] [--design-revision <rev>]  上报方案挑刺结论
  arbiter-ctl spec bug add <标题...> [--severity P0..P3] [--task <key>] [--body <md>|--stdin] [--attach <path>...]
                                                        登记测试缺陷
  arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid --reason "<理由>"
                                                        缺陷归因建议
  arbiter-ctl spec bug escalate <id> --reason "<理由>"   [Bug] 修复任务升级回流
  arbiter-ctl spec bug link-req <id> [--external "<备注>"] [--sync] [--absorbed "<原因>"]
                                                        需求类 Bug 关联总仓提案 / 同步 / 吸收关闭
  arbiter-ctl spec bug list                             列出缺陷（含 stage）
  arbiter-ctl spec amend "需求变更说明"                  发起需求中途变更并唤醒规划增量调整
  arbiter-ctl spec reopen <task-key> ["重开原因"]        重开已完成任务回待办（同步取消勾选）
  arbiter-ctl spec decision "契约/决策说明"              记录共享决策并同步在线队友
  arbiter-ctl spec handoff <task-key> --to @agent        任务热转交接力（自动打包交接上下文）
  arbiter-ctl spec check <list|add|pass|fail>            查看或更新需求验证清单
  arbiter-ctl spec validate                              校验当前 OpenSpec 变更规范
  arbiter-ctl spec sync-design                           同步已更新的技术方案与需求基线（闭合漂移/stale）
  arbiter-ctl spec promote <slug> [--title ...]          直接创建/转正为正式 OpenSpec 变更并绑定当前工作区
  arbiter-ctl discovery sync [--id <id>] [--status ready] [--title ...] [--summary ...] [--slug ...] [--result result.md]  同步需求孵化结论回 Arbiter UI

通用终端与仓库命令:
  arbiter-ctl peers                                      查看当前工作区内所有终端及状态
  arbiter-ctl send @<目标> "消息" | --stdin              向指定终端发送消息（空闲立即唤醒，忙时入队）
  arbiter-ctl broadcast "消息" | --stdin                 广播通知当前工作区内其他终端
  arbiter-ctl notify-state <idle|busy|waiting-approval>  供 CLI Hook 上报当前运行状态
  arbiter-ctl hook <agy-session-start|gemini-session-start|agy-stop|cursor-stop>
  arbiter-ctl repo list                                  列出当前 Worktree 已挂载及可挂载子仓库
  arbiter-ctl repo add <repo...> [--base <branch>]       动态挂载子仓库
  arbiter-ctl repo remove <repo> [--force]               移除指定子仓库
  arbiter-ctl repo suggest <repo> --kind <missing|auto-mounted|redundant> --reason "<原因>" [--pause]  上报仓库范围调整建议
  arbiter-ctl repo suggest list                          查看当前仓库范围调整建议清单

兼容命令:
  arbiter-ctl board | goal | task add [--bug <id>] | task update      兼容旧协同看板（已并入 SpecFlow）"#
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_repo_suggest_variants_and_validation() {
        let req1 = parse_repo(&vec_args(&[
            "suggest",
            "./services/sub-b",
            "--kind",
            "missing",
            "--reason",
            "需要修改 DTO",
            "--pause",
        ]))
        .unwrap();
        match req1 {
            IpcRequest::RepoSuggest {
                repo,
                kind,
                reason,
                paused_planning,
            } => {
                assert_eq!(repo, "./services/sub-b");
                assert_eq!(kind, RepoScopeSuggestionKind::Missing);
                assert_eq!(reason, "需要修改 DTO");
                assert!(paused_planning);
            }
            other => panic!("unexpected req: {other:?}"),
        }

        let req2 = parse_repo(&vec_args(&[
            "suggest",
            "sub-b",
            "--kind=auto-mounted",
            "--reason=自动补充挂载",
        ]))
        .unwrap();
        match req2 {
            IpcRequest::RepoSuggest {
                kind,
                paused_planning,
                ..
            } => {
                assert_eq!(kind, RepoScopeSuggestionKind::AutoMounted);
                assert!(!paused_planning);
            }
            other => panic!("unexpected req: {other:?}"),
        }

        assert!(matches!(
            parse_repo(&vec_args(&["suggest", "list"])).unwrap(),
            IpcRequest::RepoSuggestList
        ));

        assert!(
            parse_repo(&vec_args(&[
                "suggest",
                "sub-b",
                "--kind",
                "invalid",
                "--reason",
                "x",
            ]))
            .is_err()
        );
        assert!(
            parse_repo(&vec_args(&[
                "suggest",
                "sub-b",
                "--kind",
                "reference",
                "--reason",
                "   ",
            ]))
            .is_err()
        );
    }

    #[test]
    fn parse_spec_bug_link_req_variants_and_validation() {
        match parse_spec(&vec_args(&[
            "bug",
            "link-req",
            "3",
            "--external",
            "产品已认领",
        ]))
        .unwrap()
        {
            IpcRequest::SpecBugLinkProposal {
                id,
                external_note,
                sync,
                absorbed_reason,
            } => {
                assert_eq!(id, 3);
                assert_eq!(external_note.as_deref(), Some("产品已认领"));
                assert!(!sync);
                assert_eq!(absorbed_reason, None);
            }
            other => panic!("unexpected req: {other:?}"),
        }

        match parse_spec(&vec_args(&["bug", "link-req", "#3", "--sync"])).unwrap() {
            IpcRequest::SpecBugLinkProposal {
                id,
                external_note,
                sync,
                absorbed_reason,
            } => {
                assert_eq!(id, 3);
                assert_eq!(external_note, None);
                assert!(sync);
                assert_eq!(absorbed_reason, None);
            }
            other => panic!("unexpected req: {other:?}"),
        }

        match parse_spec(&vec_args(&[
            "bug",
            "link-req",
            "3",
            "--absorbed",
            "新需求已覆盖",
        ]))
        .unwrap()
        {
            IpcRequest::SpecBugLinkProposal {
                id,
                external_note,
                sync,
                absorbed_reason,
            } => {
                assert_eq!(id, 3);
                assert_eq!(external_note, None);
                assert!(!sync);
                assert_eq!(absorbed_reason.as_deref(), Some("新需求已覆盖"));
            }
            other => panic!("unexpected req: {other:?}"),
        }

        // 冲突参数 / 无操作参数 / 无效选项 / 空值均应返回 Err
        assert!(
            parse_spec(&vec_args(&[
                "bug",
                "link-req",
                "3",
                "--external",
                "a",
                "--sync",
            ]))
            .is_err()
        );
        assert!(
            parse_spec(&vec_args(&[
                "bug",
                "link-req",
                "3",
                "--external",
                "a",
                "--absorbed",
                "b",
            ]))
            .is_err()
        );
        assert!(
            parse_spec(&vec_args(&[
                "bug",
                "link-req",
                "3",
                "--sync",
                "--absorbed",
                "b",
            ]))
            .is_err()
        );
        assert!(parse_spec(&vec_args(&["bug", "link-req", "3"])).is_err());
        assert!(parse_spec(&vec_args(&["bug", "link-req", "3", "--unknown"])).is_err());
        assert!(parse_spec(&vec_args(&["bug", "link-req", "3", "--external", "   "])).is_err());
        assert!(parse_spec(&vec_args(&["bug", "link-req", "abc", "--sync"])).is_err());
    }

    #[test]
    fn parse_spec_bug_and_status_regression() {
        assert!(matches!(
            parse_spec(&vec_args(&["status"])).unwrap(),
            IpcRequest::SpecStatus
        ));
        assert!(matches!(
            parse_spec(&vec_args(&["bug", "list"])).unwrap(),
            IpcRequest::SpecBugList
        ));

        match parse_spec(&vec_args(&[
            "bug",
            "add",
            "登录失败",
            "--severity",
            "p1",
            "--task",
            "#1.2",
            "--body",
            "复现步骤",
        ]))
        .unwrap()
        {
            IpcRequest::SpecBugAdd {
                title,
                severity,
                related_task,
                body,
                attachments,
            } => {
                assert_eq!(title, "登录失败");
                assert_eq!(severity.as_deref(), Some("P1"));
                assert_eq!(related_task.as_deref(), Some("1.2"));
                assert_eq!(body.as_deref(), Some("复现步骤"));
                assert!(attachments.is_empty());
            }
            other => panic!("unexpected req: {other:?}"),
        }

        match parse_spec(&vec_args(&[
            "bug",
            "triage",
            "#7",
            "--kind",
            "requirement",
            "--reason",
            "需求边界变化",
        ]))
        .unwrap()
        {
            IpcRequest::SpecBugTriage { id, kind, reason } => {
                assert_eq!(id, 7);
                assert_eq!(kind, "requirement");
                assert_eq!(reason, "需求边界变化");
            }
            other => panic!("unexpected req: {other:?}"),
        }

        match parse_spec(&vec_args(&[
            "bug",
            "escalate",
            "8",
            "--reason",
            "影响核心路径",
        ]))
        .unwrap()
        {
            IpcRequest::SpecBugEscalate { id, reason } => {
                assert_eq!(id, 8);
                assert_eq!(reason, "影响核心路径");
            }
            other => panic!("unexpected req: {other:?}"),
        }
    }
}
