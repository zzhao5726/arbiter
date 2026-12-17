use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use arbiter_swarm::flow::BugSeverity;
use arbiter_swarm::protocol::HookLifecycleKind;
use arbiter_swarm::{
    AgentState, IpcRequest, IpcRequestEnvelope, RepoScopeSuggestionKind, ReviewFinding,
    SpecReviewBatchRejectItem, SwarmTaskStatus, send_ipc_request_with_discovery,
};
use arbiter_workspace::{ProjectStore, Workspace, WorkspaceKind, WorkspaceRegistry};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Debug, Default, Clone)]
struct GlobalCtlOptions {
    context_file: Option<PathBuf>,
    workspace: Option<Uuid>,
    allow_cwd_mismatch: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct CtlContextFileData {
    #[serde(default)]
    #[allow(dead_code)]
    version: u32,
    arbiter_home: String,
    flavor: String,
    workspace_id: String,
    #[serde(default)]
    agent_name: String,
    #[serde(default)]
    caller_token: String,
    #[serde(default)]
    #[allow(dead_code)]
    workspace_cwd: String,
    #[serde(default)]
    #[allow(dead_code)]
    mounted_repos: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextSource {
    ContextFile,
    PathDiscovery,
    Env,
}

#[derive(Debug, Clone)]
struct ResolvedCtlContext {
    source: ContextSource,
    context_file_path: Option<PathBuf>,
    arbiter_home: PathBuf,
    workspace_id: Uuid,
    agent_name: String,
    caller_token: String,
    fallback_endpoint: Option<String>,
    fallback_token: Option<String>,
    explicit_workspace_override: bool,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("错误: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (global_opts, args) = parse_global_options(&raw_args)?;
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return Ok(());
    }
    if matches!(args[0].as_str(), "-V" | "--version") {
        println!("arbiter-ctl {}", arbiter_workspace::CURRENT_VERSION);
        return Ok(());
    }

    if args[0] == "hook" {
        let hook_home = global_opts
            .context_file
            .as_deref()
            .and_then(|p| read_context_home_for_hook(p).ok())
            .unwrap_or_else(arbiter_workspace::arbiter_home);
        arbiter_workspace::check_startup_schema_guard_in_home(&hook_home, false)?;
        run_hook(args.get(1).map(String::as_str).unwrap_or(""));
        return Ok(());
    }

    let ctx = resolve_ctl_context(&global_opts)?;
    arbiter_workspace::check_startup_schema_guard_in_home(&ctx.arbiter_home, false)?;
    validate_cwd_workspace_consistency(&ctx, &global_opts)?;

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
                conversation_id: None,
                new_turn: false,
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
        &ctx.arbiter_home,
        ctx.fallback_endpoint.as_deref(),
        ctx.fallback_token.as_deref(),
        |token| IpcRequestEnvelope {
            workspace_id: ctx.workspace_id,
            from_agent: ctx.agent_name.clone(),
            auth_token: token,
            caller_token: ctx.caller_token.clone(),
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
            let ctx_msg = if ctx.fallback_endpoint.is_none() {
                format!(
                    "无法连接 Arbiter IPC（未检测到有效 {} 且未设置 ARBITER_IPC_ENDPOINT），请确认 Arbiter 已启动",
                    ctx.arbiter_home.join("run").join("ipc-active.json").display()
                )
            } else {
                "连接 Arbiter IPC 失败，请确认 Arbiter 正在运行".to_string()
            };
            return Err(err.context(ctx_msg));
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
        "done" => {
            let usage = "用法: arbiter-ctl spec done <task-key> [\"完成摘要\"] [--files <p1,p2,...>] [--commits <sha1,sha2,...>]";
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
            Ok(IpcRequest::SpecDone {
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
                .context("用法: arbiter-ctl spec approve <task-key> [\"审查通过结论\"] [--review-dispatch-id <id>] [--review-batch-id <id>]")?;
            let mut note_parts = Vec::new();
            let mut review_dispatch_id: Option<String> = None;
            let mut review_batch_id: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if let Some(raw) = take_review_dispatch_id_flag(args, &mut i)? {
                    review_dispatch_id = Some(raw);
                } else if let Some(raw) = take_review_batch_id_flag(args, &mut i)? {
                    review_batch_id = Some(raw);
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
                review_batch_id,
            })
        }
        "reject" => {
            let key = args
                .get(1)
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .context("用法: arbiter-ctl spec reject <task-key> \"具体修改意见\" [--finding file:line:msg] [--review-dispatch-id <id>] [--review-batch-id <id>]")?;
            let mut note_parts = Vec::new();
            let mut findings = Vec::new();
            let mut review_dispatch_id: Option<String> = None;
            let mut review_batch_id: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--finding" || args[i] == "-f" {
                    if let Some(raw) = args.get(i + 1) {
                        findings.push(parse_cli_finding(raw, findings.len() + 1));
                    }
                    i += 2;
                } else if let Some(raw) = take_review_dispatch_id_flag(args, &mut i)? {
                    review_dispatch_id = Some(raw);
                } else if let Some(raw) = take_review_batch_id_flag(args, &mut i)? {
                    review_batch_id = Some(raw);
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
                review_batch_id,
            })
        }
        "review-batch" => parse_spec_review_batch(&args[1..]),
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
        "consolidate" => {
            let usage = "用法: arbiter-ctl spec consolidate [--to @agent] [--include-proposal]";
            let mut include_proposal = false;
            let mut target_agent = None;
            let mut i = 1;
            while i < args.len() {
                if let Some(raw) =
                    take_flag_value(args, &mut i, "--to").with_context(|| usage.to_string())?
                {
                    let clean = raw.trim().trim_start_matches('@').to_string();
                    if clean.is_empty() {
                        bail!("{usage}");
                    }
                    target_agent = Some(clean);
                } else if args[i] == "--include-proposal" {
                    include_proposal = true;
                    i += 1;
                } else {
                    bail!("{usage}");
                }
            }
            Ok(IpcRequest::SpecConsolidate {
                include_proposal,
                target_agent,
            })
        }
        other => bail!(
            "未知 spec 子命令: {other}（支持: status|add|claim|done|submit|approve|reject|review-batch|critic|bug|amend|reopen|decision|handoff|check|validate|sync-design|consolidate|promote；执行 arbiter-ctl --help 查看用法）"
        ),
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

fn take_any_flag_value<'a>(
    args: &'a [String],
    i: &mut usize,
    flags: &[&str],
) -> Result<Option<&'a str>> {
    for flag in flags {
        if let Some(raw) = take_flag_value(args, i, flag)? {
            return Ok(Some(raw));
        }
    }
    Ok(None)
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

/// 解析合并代码审查批次令牌 `--review-batch-id <id>`（支持 `--review-batch-id=<id>` 形式）
fn take_review_batch_id_flag(args: &[String], i: &mut usize) -> Result<Option<String>> {
    if let Some(raw) = take_flag_value(args, i, "--review-batch-id")? {
        let id = raw.trim().to_string();
        if id.is_empty() {
            bail!("--review-batch-id 不能为空");
        }
        return Ok(Some(id));
    }
    Ok(None)
}

fn parse_spec_review_batch(args: &[String]) -> Result<IpcRequest> {
    let usage = "用法: arbiter-ctl spec review-batch [--batch|--review-batch-id|--dispatch-id <review_batch_id>] [--approve-all | --approve <k1,k2>] [--reject <k3=\"原因\">] [--finding <task-key:file:line:msg>] [--note \"<整体说明>\"] [--reviewer <@agent>] [--change <change_key>]";
    let mut review_batch_id: Option<String> = None;
    let mut approve_all = false;
    let mut approves: Vec<String> = Vec::new();
    let mut rejects: Vec<SpecReviewBatchRejectItem> = Vec::new();
    let mut pending_findings: Vec<(Option<usize>, String)> = Vec::new();
    let mut last_reject_idx: Option<usize> = None;
    let mut note: Option<String> = None;
    let mut reviewer: Option<String> = None;
    let mut change_key: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        if let Some(raw) =
            take_any_flag_value(args, &mut i, &["--batch", "--review-batch-id", "--dispatch-id"])?
        {
            let id = raw.trim().to_string();
            if id.is_empty() {
                bail!("--batch / --review-batch-id / --dispatch-id 不能为空\n{usage}");
            }
            review_batch_id = Some(id);
            last_reject_idx = None;
        } else if args[i] == "--approve-all" {
            approve_all = true;
            last_reject_idx = None;
            i += 1;
        } else if let Some(raw) = take_flag_value(args, &mut i, "--approve")? {
            let before = approves.len();
            approves.extend(
                raw.split(|c: char| c == ',' || c.is_whitespace())
                    .map(|s| s.trim().trim_start_matches('#').trim().to_string())
                    .filter(|s| !s.is_empty()),
            );
            if approves.len() == before {
                bail!("--approve 缺少任务编号\n{usage}");
            }
            last_reject_idx = None;
        } else if let Some(raw) = take_flag_value(args, &mut i, "--reject")? {
            let Some((raw_key, raw_reason)) = raw.split_once('=') else {
                bail!("--reject 格式须为 <task-key>=<原因>，收到: {raw}\n{usage}");
            };
            let key = raw_key.trim().trim_start_matches('#').trim().to_string();
            let reason = raw_reason.trim().to_string();
            if key.is_empty() {
                bail!("--reject 任务编号不能为空: {raw}\n{usage}");
            }
            if reason.is_empty() {
                bail!("--reject 原因不能为空（任务 #{key}）\n{usage}");
            }
            rejects.push(SpecReviewBatchRejectItem {
                key,
                reason,
                findings: Vec::new(),
            });
            last_reject_idx = Some(rejects.len() - 1);
        } else if let Some(raw) = take_any_flag_value(args, &mut i, &["--finding", "-f"])? {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                bail!("--finding 不能为空\n{usage}");
            }
            pending_findings.push((last_reject_idx, trimmed.to_string()));
        } else if let Some(raw) = take_any_flag_value(args, &mut i, &["--note", "-m"])? {
            let val = raw.trim();
            if !val.is_empty() {
                note = Some(val.to_string());
            }
            last_reject_idx = None;
        } else if let Some(raw) = take_flag_value(args, &mut i, "--reviewer")? {
            let val = raw.trim().trim_start_matches('@').trim().to_string();
            if val.is_empty() {
                bail!("--reviewer 不能为空\n{usage}");
            }
            reviewer = Some(val);
            last_reject_idx = None;
        } else if let Some(raw) = take_flag_value(args, &mut i, "--change")? {
            let val = raw.trim().to_string();
            if val.is_empty() {
                bail!("--change 不能为空\n{usage}");
            }
            change_key = Some(val);
            last_reject_idx = None;
        } else {
            bail!("未知或无效参数: {}\n{usage}", args[i]);
        }
    }

    for (hint_reject_idx, raw_finding) in pending_findings {
        if rejects.is_empty() {
            bail!("--finding 需要配合 --reject 使用\n{usage}");
        }
        let mut matched_idx = None;
        let mut finding_body = raw_finding.as_str();
        if let Some((prefix, rest)) = raw_finding.split_once(':') {
            let prefix_key = prefix.trim().trim_start_matches('#').trim();
            if let Some(pos) = rejects.iter().position(|r| r.key == prefix_key) {
                matched_idx = Some(pos);
                finding_body = rest.trim();
            }
        }
        if finding_body.is_empty() {
            bail!("--finding 内容不能为空: {raw_finding}\n{usage}");
        }
        let target_idx = matched_idx
            .or(hint_reject_idx)
            .or_else(|| (rejects.len() == 1).then_some(0))
            .with_context(|| {
                format!(
                    "--finding 无法确定归属任务: {raw_finding}（多个 --reject 时请使用 <task-key>:file:line:msg 或紧跟对应 --reject）"
                )
            })?;
        let finding_idx = rejects[target_idx].findings.len() + 1;
        rejects[target_idx]
            .findings
            .push(parse_cli_finding(finding_body, finding_idx));
    }

    if approve_all && (!approves.is_empty() || !rejects.is_empty()) {
        bail!("--approve-all 不能与 --approve 或 --reject 同时使用\n{usage}");
    }
    if approve_all && review_batch_id.is_none() {
        bail!("--approve-all 必须同时指定 --batch / --review-batch-id / --dispatch-id\n{usage}");
    }
    if !approve_all && approves.is_empty() && rejects.is_empty() {
        bail!("review-batch 至少需要指定 --approve-all 或 --approve / --reject 项\n{usage}");
    }

    Ok(IpcRequest::SpecReviewBatch {
        review_batch_id,
        approve_all,
        approves,
        rejects,
        note,
        reviewer,
        change_key,
    })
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
            .and_then(|s| {
                let trimmed = s.trim().trim_start_matches('#');
                let num_part = if trimmed.is_char_boundary(4)
                    && trimmed[..4].eq_ignore_ascii_case("bug-")
                {
                    &trimmed[4..]
                } else {
                    trimmed
                };
                num_part.parse::<u32>().ok()
            })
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
            let usage = "用法: arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid [--severity P0|P1|P2|P3] --reason \"<理由>\"";
            let id = parse_id(usage)?;
            let (mut kind, mut severity, mut reason) = (None, None, None);
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--kind" => kind = Some(args.get(i + 1).context(usage)?.clone()),
                    "--severity" => {
                        let raw = args.get(i + 1).context(usage)?;
                        let parsed = BugSeverity::from_str_lossy(raw).with_context(|| {
                            format!("--severity 取值 P0|P1|P2|P3，收到: {raw}")
                        })?;
                        severity = Some(parsed);
                    }
                    "--reason" => reason = Some(args.get(i + 1).context(usage)?.clone()),
                    other => bail!("未知或无效参数: {other}\n{usage}"),
                }
                i += 2;
            }
            let kind = kind.context(usage)?;
            if !matches!(kind.as_str(), "impl" | "design" | "requirement" | "invalid") {
                bail!("--kind 取值 impl|design|requirement|invalid，收到: {kind}");
            }
            let reason = reason.filter(|r| !r.trim().is_empty()).context(usage)?;
            Ok(IpcRequest::SpecBugTriage {
                id,
                kind,
                reason,
                severity,
            })
        }
        "severity" => {
            let usage = "用法: arbiter-ctl spec bug severity <BUG-N> <P0|P1|P2|P3>";
            let id = parse_id(usage)?;
            if args.len() > 3 {
                bail!("未知或无效参数: {}\n{usage}", args[3]);
            }
            let raw = args.get(2).context(usage)?;
            let severity = BugSeverity::from_str_lossy(raw).with_context(|| {
                format!("级别取值 P0|P1|P2|P3，收到: {raw}\n{usage}")
            })?;
            Ok(IpcRequest::SpecBugSeverity { id, severity })
        }
        "close" => {
            let usage = "用法: arbiter-ctl spec bug close <id> [--reason \"<理由>\"]";
            let id = parse_id(usage)?;
            let mut reason: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if let Some(raw) = take_flag_value(args, &mut i, "--reason")? {
                    if reason.is_some() {
                        bail!("重复参数 --reason\n{usage}");
                    }
                    let val = raw.trim().to_string();
                    if val.is_empty() {
                        bail!("--reason 不能为空\n{usage}");
                    }
                    reason = Some(val);
                } else {
                    bail!("未知或无效参数: {}\n{usage}", args[i]);
                }
            }
            Ok(IpcRequest::SpecBugClose { id, reason })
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
        other => bail!("未知 spec bug 子命令: {other}（add|triage|severity|close|escalate|link-req|list）"),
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
    let is_multi = obj
        .get("is_multi_repo")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| {
            obj.get("business_repos")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.len() >= 2)
        });
    if let Some(biz) = obj.get("business_repos").and_then(|v| v.as_array()) {
        let names: Vec<&str> = biz.iter().filter_map(|v| v.as_str()).collect();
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
    // 多有效业务仓且存在外部 spec_root 时统一输出 SpecHub 变更目录路径（无外部 spec_root 才回退主业务子仓）
    let overall_design_path = obj
        .get("overall_design_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            if !is_multi {
                return None;
            }
            let root = obj.get("spec_root").and_then(|v| v.as_str())?;
            let slug = obj.get("active_change").and_then(|v| v.as_str())?;
            Some(
                std::path::Path::new(root)
                    .join("openspec")
                    .join("changes")
                    .join(slug)
                    .join("overall-design.md")
                    .display()
                    .to_string(),
            )
        });
    if let Some(od) = overall_design_path {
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
            ("planning", "规划 (planning)"),
            ("review", "审查 (review)"),
            ("implement", "开发 (implement)"),
            ("merge", "冲突合并 (merge)"),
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

fn parse_hook_stdin_json(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(trimmed).ok()
}

fn extract_hook_str_field(payload: Option<&serde_json::Value>, keys: &[&str]) -> Option<String> {
    let obj = payload?.as_object()?;
    for key in keys {
        if let Some(val) = obj.get(*key).and_then(|v| v.as_str()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_hook_conversation_id(payload: Option<&serde_json::Value>) -> Option<String> {
    extract_hook_str_field(
        payload,
        &["conversationId", "conversation_id", "session_id", "sessionId"],
    )
}

fn extract_hook_subagent_id(payload: Option<&serde_json::Value>) -> Option<String> {
    extract_hook_str_field(
        payload,
        &[
            "agent_id",
            "agentId",
            "subagent_id",
            "subagentId",
            "task_id",
            "taskId",
            "session_id",
            "sessionId",
        ],
    )
}

fn extract_hook_event_name(payload: Option<&serde_json::Value>) -> Option<String> {
    extract_hook_str_field(payload, &["hook_event_name", "hookEventName", "event"])
}

fn is_subagent_hook_payload(payload: Option<&serde_json::Value>) -> bool {
    let Some(obj) = payload.and_then(|v| v.as_object()) else {
        return false;
    };
    if obj
        .get("isSubagent")
        .or_else(|| obj.get("is_subagent"))
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return true;
    }
    if extract_hook_str_field(
        payload,
        &[
            "parentConversationId",
            "parent_conversation_id",
            "parentSessionId",
            "parent_session_id",
        ],
    )
    .is_some()
    {
        return true;
    }
    if let Some(agent_type) = extract_hook_str_field(payload, &["agentType", "agent_type"]) {
        let lower = agent_type.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "subagent" | "sub_agent" | "sub-agent" | "background" | "background_agent" | "background-agent"
        ) {
            return true;
        }
    }
    false
}

fn is_main_turn_incomplete_payload(payload: Option<&serde_json::Value>) -> bool {
    let Some(obj) = payload.and_then(|v| v.as_object()) else {
        return false;
    };
    if obj
        .get("fullyIdle")
        .or_else(|| obj.get("fully_idle"))
        .and_then(|v| v.as_bool())
        == Some(false)
    {
        return true;
    }
    if let Some(status) = extract_hook_str_field(payload, &["status"]) {
        let lower = status.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "running" | "in_progress" | "in-progress" | "waiting" | "pending"
        ) {
            return true;
        }
    }
    if obj
        .get("has_active_subagents")
        .or_else(|| obj.get("hasActiveSubagents"))
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return true;
    }
    if obj
        .get("background_tasks_running")
        .or_else(|| obj.get("backgroundTasksRunning"))
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return true;
    }
    if let Some(active_tasks) = obj.get("active_tasks").or_else(|| obj.get("activeTasks")) {
        if active_tasks.as_u64().is_some_and(|n| n > 0)
            || active_tasks.as_i64().is_some_and(|n| n > 0)
            || active_tasks.as_array().is_some_and(|arr| !arr.is_empty())
        {
            return true;
        }
    }
    false
}

fn run_hook(kind: &str) {
    let mut stdin_buf = String::new();
    let _ = std::io::stdin().read_to_string(&mut stdin_buf);

    let ws_id = std::env::var("ARBITER_WORKSPACE_ID").unwrap_or_default();
    if ws_id.trim().is_empty() {
        println!("{{}}");
        return;
    }

    let payload = parse_hook_stdin_json(&stdin_buf);

    match kind {
        "agy-session-start" => {
            if !is_subagent_hook_payload(payload.as_ref())
                && let Some(conversation_id) = extract_hook_conversation_id(payload.as_ref())
            {
                // 仅登记主会话 ID，严禁触发 mark_session_start_ready
                send_hook_event(
                    &ws_id,
                    HookLifecycleKind::RegisterMainConversation,
                    Some(conversation_id),
                    None,
                );
            }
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
        "user-prompt-submit"
        | "user_prompt_submit"
        | "agy-pre-invocation"
        | "cursor-before-submit"
        | "pre-invocation" => {
            let is_subagent = is_subagent_hook_payload(payload.as_ref());
            let conversation_id = if is_subagent {
                None
            } else {
                extract_hook_conversation_id(payload.as_ref())
            };
            send_hook_state(&ws_id, AgentState::Busy, false, conversation_id, !is_subagent);
            println!("{{}}");
        }
        "busy" => {
            let is_subagent = is_subagent_hook_payload(payload.as_ref());
            let is_user_prompt_submit = extract_hook_event_name(payload.as_ref()).is_some_and(|ev| {
                ev.eq_ignore_ascii_case("UserPromptSubmit")
                    || ev.eq_ignore_ascii_case("user_prompt_submit")
            });
            let new_turn = !is_subagent && is_user_prompt_submit;
            let conversation_id = if is_subagent {
                None
            } else {
                extract_hook_conversation_id(payload.as_ref())
            };
            send_hook_state(&ws_id, AgentState::Busy, false, conversation_id, new_turn);
            println!("{{}}");
        }
        "agy-stop" | "cursor-stop" | "gemini-stop" | "stop" | "idle" => {
            if is_subagent_hook_payload(payload.as_ref()) {
                println!("{{}}");
                return;
            }
            let conversation_id = extract_hook_conversation_id(payload.as_ref());
            if is_main_turn_incomplete_payload(payload.as_ref()) {
                send_hook_event(
                    &ws_id,
                    HookLifecycleKind::MainTurnIncomplete,
                    conversation_id,
                    None,
                );
            } else {
                send_hook_state(&ws_id, AgentState::Idle, false, conversation_id, false);
            }
            println!("{{}}");
        }
        "subagent-start" | "claude-subagent-start" => {
            let conversation_id = extract_hook_conversation_id(payload.as_ref());
            let subagent_id = extract_hook_subagent_id(payload.as_ref());
            send_hook_event(
                &ws_id,
                HookLifecycleKind::SubagentStart,
                conversation_id,
                subagent_id,
            );
            println!("{{}}");
        }
        "subagent-stop" | "claude-subagent-stop" => {
            let conversation_id = extract_hook_conversation_id(payload.as_ref());
            let subagent_id = extract_hook_subagent_id(payload.as_ref());
            send_hook_event(
                &ws_id,
                HookLifecycleKind::SubagentStop,
                conversation_id,
                subagent_id,
            );
            println!("{{}}");
        }
        // Claude SessionStart 静音就绪：不得触发「任务完成」通知；子会话忽略避免清空主会话追踪态
        "ready" | "session-start" | "claude-session-start" => {
            if !is_subagent_hook_payload(payload.as_ref()) {
                let conversation_id = extract_hook_conversation_id(payload.as_ref());
                send_hook_state(&ws_id, AgentState::Idle, true, conversation_id, false);
            }
            println!("{{}}");
        }
        "agy-notification" | "notification" => {
            send_hook_state(&ws_id, AgentState::WaitingApproval, false, None, false);
            println!("{{}}");
        }
        _ => println!("{{}}"),
    }
}

fn send_hook_state(
    ws_id_raw: &str,
    state: AgentState,
    silent: bool,
    conversation_id: Option<String>,
    new_turn: bool,
) {
    send_hook_ipc(
        ws_id_raw,
        IpcRequest::NotifyState {
            state,
            silent,
            conversation_id,
            new_turn,
        },
    );
}

fn send_hook_event(
    ws_id_raw: &str,
    kind: HookLifecycleKind,
    conversation_id: Option<String>,
    subagent_id: Option<String>,
) {
    send_hook_ipc(
        ws_id_raw,
        IpcRequest::NotifyHookEvent {
            kind,
            conversation_id,
            subagent_id,
        },
    );
}

fn send_hook_ipc(ws_id_raw: &str, request: IpcRequest) {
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
            request: request.clone(),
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
    let spec_role = std::env::var("ARBITER_SPEC_ROLE")
        .ok()
        .map(|role| role.trim().to_string())
        .filter(|role| !role.is_empty());
    let project_name = std::env::var("ARBITER_PROJECT_NAME").unwrap_or_default();
    let workspace_name = std::env::var("ARBITER_WORKSPACE_NAME").unwrap_or_default();
    let root_dir = std::env::var("ARBITER_ROOT_PROJECT_DIR").unwrap_or_default();

    let mut prompt = if let Some(role) = spec_role {
        format!(
            "你当前在 Arbiter Multi-Agent 协同工作区运行，你的身份是 @{agent_name}（Spec 阶段角色：{role}）。\n\
             请按当前阶段职责处理需求，并使用终端命令 `arbiter-ctl spec` 与其他终端 Agent 协同（`status` / `claim` / `submit` / `approve` / `reject` / `amend` / `reopen` / `sync-design` / `promote`）。"
        )
    } else {
        format!("你当前在 Arbiter 工作区运行，你的身份是 @{agent_name}。")
    };
    prompt.push_str(&format!(
        "\n\n[当前工作区上下文]\n- 所属项目: {project_name}\n- 当前工作区: {workspace_name}"
    ));
    if !root_dir.is_empty() {
        prompt.push_str(&format!("\n- 根项目目录: {root_dir}"));
    }
    Some(prompt)
}

fn parse_global_options(raw_args: &[String]) -> Result<(GlobalCtlOptions, Vec<String>)> {
    let mut opts = GlobalCtlOptions::default();
    let mut idx = 0;
    while idx < raw_args.len() {
        let arg = raw_args[idx].as_str();
        if arg == "--context-file" {
            let Some(val) = raw_args.get(idx + 1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                bail!("--context-file 缺少路径参数");
            };
            opts.context_file = Some(PathBuf::from(val));
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--context-file=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                bail!("--context-file 缺少路径参数");
            }
            opts.context_file = Some(PathBuf::from(trimmed));
            idx += 1;
        } else if arg == "--workspace" {
            let Some(val) = raw_args.get(idx + 1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                bail!("--workspace 缺少 <uuid> 参数");
            };
            let ws_id = Uuid::parse_str(val)
                .with_context(|| format!("--workspace UUID 格式无效: {val}"))?;
            opts.workspace = Some(ws_id);
            idx += 2;
        } else if let Some(val) = arg.strip_prefix("--workspace=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                bail!("--workspace 缺少 <uuid> 参数");
            }
            let ws_id = Uuid::parse_str(trimmed)
                .with_context(|| format!("--workspace UUID 格式无效: {trimmed}"))?;
            opts.workspace = Some(ws_id);
            idx += 1;
        } else if arg == "--allow-cwd-mismatch" {
            opts.allow_cwd_mismatch = true;
            idx += 1;
        } else {
            break;
        }
    }
    Ok((opts, raw_args[idx..].to_vec()))
}

fn env_var_non_empty(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

fn is_hermes_cron_session() -> bool {
    std::env::var("HERMES_CRON_SESSION")
        .ok()
        .is_some_and(|v| v.trim() == "1")
}

fn is_hermes_tool_subproc_env() -> bool {
    env_var_non_empty("HERMES_TURN_LINEAGE")
        || env_var_non_empty("HERMES_SESSION_ID")
        || is_hermes_cron_session()
}

fn read_context_home_for_hook(path: &Path) -> Result<PathBuf> {
    let raw = std::fs::read_to_string(path)?;
    let data: CtlContextFileData = serde_json::from_str(&raw)?;
    let home = data.arbiter_home.trim();
    if home.is_empty() {
        bail!("empty arbiter_home");
    }
    Ok(PathBuf::from(home))
}

fn is_hermes_bin_terminal_dir(path: &Path) -> bool {
    let normals: Vec<&str> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => os.to_str(),
            _ => None,
        })
        .collect();
    let len = normals.len();
    len >= 3
        && normals[len - 3].eq_ignore_ascii_case("session-configs")
        && normals[len - 2].eq_ignore_ascii_case("hermes-bin")
        && !normals[len - 1].is_empty()
}

fn discover_hermes_context_in_path() -> Option<PathBuf> {
    let path_os = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path_os) {
        if !is_hermes_bin_terminal_dir(&entry) {
            continue;
        }
        let candidate = entry.join("context.json");
        if std::fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
            return Some(candidate);
        }
    }
    None
}

fn load_and_validate_context_file(
    path: &Path,
    source: ContextSource,
    workspace_override: Option<Uuid>,
) -> Result<ResolvedCtlContext> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("读取上下文文件失败: {}", path.display()))?;
    let data: CtlContextFileData = serde_json::from_str(&raw)
        .with_context(|| format!("解析上下文文件失败: {}", path.display()))?;
    let home_str = data.arbiter_home.trim();
    if home_str.is_empty() {
        bail!("上下文文件缺少 arbiter_home: {}", path.display());
    }
    let ctx_home = PathBuf::from(home_str);

    let current_flavor = arbiter_workspace::current_app_flavor();
    let current_flavor_id = arbiter_workspace::app_flavor_id(current_flavor);
    let opposite_flavor = arbiter_workspace::opposite_app_flavor(current_flavor);
    let opposite_home = arbiter_workspace::arbiter_home_for_flavor(opposite_flavor);
    let file_flavor = data.flavor.trim();
    let home_hits_opposite = arbiter_workspace::paths_equal_normalized(&ctx_home, &opposite_home);
    if !file_flavor.eq_ignore_ascii_case(current_flavor_id) || home_hits_opposite {
        bail!(
            "[flavor_mismatch] 上下文文件 ({}) 属于 \"{}\" 风味 ({})，但当前 arbiter-ctl 二进制属于 \"{}\" 风味。请直接调用 `arbiter-ctl`（命中当前会话专属 Shim）或使用对应风味的 arbiter-ctl 二进制，禁止跨风味混用。",
            path.display(),
            if file_flavor.is_empty() {
                "unknown"
            } else {
                file_flavor
            },
            ctx_home.display(),
            current_flavor_id,
        );
    }

    let file_ws_id = Uuid::parse_str(data.workspace_id.trim())
        .with_context(|| format!("上下文文件 workspace_id 格式无效: {}", data.workspace_id))?;
    let (workspace_id, caller_token, explicit_workspace_override) = match workspace_override {
        Some(override_ws) => {
            let tok = if override_ws == file_ws_id {
                data.caller_token.trim().to_string()
            } else {
                String::new()
            };
            (override_ws, tok, true)
        }
        None => (file_ws_id, data.caller_token.trim().to_string(), false),
    };
    let agent_name = {
        let trimmed = data.agent_name.trim();
        if trimmed.is_empty() {
            "unknown".to_string()
        } else {
            trimmed.to_string()
        }
    };

    Ok(ResolvedCtlContext {
        source,
        context_file_path: Some(path.to_path_buf()),
        arbiter_home: ctx_home,
        workspace_id,
        agent_name,
        caller_token,
        fallback_endpoint: None,
        fallback_token: None,
        explicit_workspace_override,
    })
}

fn resolve_ctl_context(global_opts: &GlobalCtlOptions) -> Result<ResolvedCtlContext> {
    // 优先级 1：显式 --context-file <path>（Hermes 专属 Shim 注入，禁止回退环境变量）
    if let Some(ctx_path) = &global_opts.context_file {
        return load_and_validate_context_file(
            ctx_path,
            ContextSource::ContextFile,
            global_opts.workspace,
        );
    }

    // 优先级 2：PATH 自动发现本会话 hermes-bin/<id>/context.json（未传 --workspace 且非 Cron）
    if global_opts.workspace.is_none()
        && !is_hermes_cron_session()
        && let Some(discovered_path) = discover_hermes_context_in_path()
    {
        return load_and_validate_context_file(
            &discovered_path,
            ContextSource::PathDiscovery,
            None,
        );
    }

    // 优先级 3：传统 ARBITER_* 环境变量（常规终端或显式 --workspace 覆写）
    let arbiter_home = arbiter_workspace::arbiter_home();
    let env_ws_id = std::env::var("ARBITER_WORKSPACE_ID")
        .ok()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let (workspace_id, caller_token, explicit_workspace_override) = match global_opts.workspace {
        Some(override_ws) => {
            let tok = if env_ws_id == Some(override_ws) {
                std::env::var("ARBITER_TERMINAL_TOKEN").unwrap_or_default()
            } else {
                String::new()
            };
            (override_ws, tok, true)
        }
        None => {
            let ws_str =
                std::env::var("ARBITER_WORKSPACE_ID").context("未检测到 ARBITER_WORKSPACE_ID")?;
            let ws_id = Uuid::parse_str(ws_str.trim())
                .with_context(|| format!("ARBITER_WORKSPACE_ID 格式无效: {ws_str}"))?;
            (
                ws_id,
                std::env::var("ARBITER_TERMINAL_TOKEN").unwrap_or_default(),
                false,
            )
        }
    };
    let agent_name = std::env::var("ARBITER_AGENT_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let fallback_endpoint = std::env::var("ARBITER_IPC_ENDPOINT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let fallback_token = std::env::var("ARBITER_IPC_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(ResolvedCtlContext {
        source: ContextSource::Env,
        context_file_path: None,
        arbiter_home,
        workspace_id,
        agent_name,
        caller_token,
        fallback_endpoint,
        fallback_token,
        explicit_workspace_override,
    })
}

fn normalize_physical_or_lexical(path: &Path) -> PathBuf {
    let resolved = arbiter_workspace::physical_path(path)
        .unwrap_or_else(|_| arbiter_workspace::normalize_path(path));
    arbiter_workspace::strip_windows_verbatim_prefix(resolved)
}

fn path_component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        match (a, b) {
            (Component::Prefix(pa), Component::Prefix(pb)) => pa
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&pb.as_os_str().to_string_lossy()),
            (Component::Normal(na), Component::Normal(nb)) => na
                .to_string_lossy()
                .eq_ignore_ascii_case(&nb.to_string_lossy()),
            _ => a == b,
        }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn path_starts_with_depth(child: &Path, parent: &Path) -> Option<usize> {
    let mut child_comps = child.components();
    let mut depth = 0usize;
    for p_comp in parent.components() {
        let c_comp = child_comps.next()?;
        if !path_component_eq(&c_comp, &p_comp) {
            return None;
        }
        depth += 1;
    }
    (depth > 0).then_some(depth)
}

fn workspace_candidate_paths(registry: &WorkspaceRegistry, ws: &Workspace) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let Some(proj) = registry.projects.iter().find(|p| p.id == ws.project_id) else {
        return paths;
    };
    paths.push(normalize_physical_or_lexical(ws.effective_dir(proj)));
    if let Some(spec) = ws.worktree_spec() {
        for repo in &spec.mounted_repos {
            paths.push(normalize_physical_or_lexical(&repo.worktree_path));
        }
    }
    paths
}

fn match_workspaces_by_longest_prefix<'a>(
    registry: &'a WorkspaceRegistry,
    cwd_norm: &Path,
) -> Vec<&'a Workspace> {
    let mut best_depth: usize = 0;
    let mut matched: Vec<&'a Workspace> = Vec::new();
    for ws in &registry.workspaces {
        let Some(ws_depth) = workspace_candidate_paths(registry, ws)
            .into_iter()
            .filter_map(|p| path_starts_with_depth(cwd_norm, &p))
            .max()
        else {
            continue;
        };
        if ws_depth > best_depth {
            best_depth = ws_depth;
            matched.clear();
            matched.push(ws);
        } else if ws_depth == best_depth {
            matched.push(ws);
        }
    }
    matched
}

fn format_workspace_label(
    registry: &WorkspaceRegistry,
    ws_id: Uuid,
    ws: Option<&Workspace>,
) -> String {
    let Some(ws) = ws else {
        return format!("工作区({ws_id})");
    };
    if let Some(proj) = registry.projects.iter().find(|p| p.id == ws.project_id) {
        format!("项目「{}」/工作区「{}」({})", proj.name, ws.name, ws.id)
    } else {
        format!("工作区「{}」({})", ws.name, ws.id)
    }
}

fn probe_opposite_flavor_cwd_hint(current_home: &Path, cwd_norm: &Path) -> String {
    let opposite_flavor =
        arbiter_workspace::opposite_app_flavor(arbiter_workspace::current_app_flavor());
    let opposite_home = arbiter_workspace::arbiter_home_for_flavor(opposite_flavor);
    if arbiter_workspace::paths_equal_normalized(current_home, &opposite_home) {
        return String::new();
    }
    let Ok(Some(opp_reg)) = ProjectStore::load_registry_readonly(&opposite_home) else {
        return String::new();
    };
    let opp_matched = match_workspaces_by_longest_prefix(&opp_reg, cwd_norm);
    if opp_matched.is_empty() {
        return String::new();
    }
    let labels = opp_matched
        .iter()
        .map(|ws| format_workspace_label(&opp_reg, ws.id, Some(ws)))
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "（探测到该目录归属对端 \"{}\" 风味: {}）",
        arbiter_workspace::app_flavor_id(opposite_flavor),
        labels
    )
}

fn validate_cwd_workspace_consistency(
    ctx: &ResolvedCtlContext,
    global_opts: &GlobalCtlOptions,
) -> Result<()> {
    if ctx.explicit_workspace_override || global_opts.allow_cwd_mismatch {
        return Ok(());
    }
    if is_hermes_cron_session()
        && matches!(
            ctx.source,
            ContextSource::ContextFile | ContextSource::PathDiscovery
        )
    {
        let src_desc = ctx
            .context_file_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "context.json".to_string());
        bail!(
            "[workspace_mismatch] 检测到 HERMES_CRON_SESSION=1 且命中人工终端上下文 ({src_desc}，目标工作区 {})，已拒绝串入人工终端上下文。若确需在定时任务中操作指定工作区，请显式传入 `--workspace <uuid>` 或 `--allow-cwd-mismatch`。",
            ctx.workspace_id,
        );
    }

    let raw_cwd = std::env::current_dir().map_err(|err| {
        anyhow::anyhow!(
            "[workspace_mismatch] 无法获取当前工作目录以校验目标工作区 ({}): {err}。为防跨工作区串台已拒绝执行；若确认继续操作，请显式传入 `--workspace {}` 或 `--allow-cwd-mismatch`。",
            ctx.workspace_id,
            ctx.workspace_id,
        )
    })?;
    let cwd_norm = normalize_physical_or_lexical(&raw_cwd);
    let registry = match ProjectStore::load_registry_readonly(&ctx.arbiter_home) {
        Ok(Some(reg)) => reg,
        Ok(None) => return Ok(()),
        Err(err) => {
            bail!(
                "[workspace_mismatch] 读取工作区注册表 ({}) 失败，无法完成 cwd 一致性防串台校验: {err:#}。请修复或检查注册表文件，或在确认目标工作区无误时显式传入 `--workspace {}` 或 `--allow-cwd-mismatch`。",
                ctx.arbiter_home.join("projects.json").display(),
                ctx.workspace_id,
            );
        }
    };

    let is_hermes_ctx = !matches!(ctx.source, ContextSource::Env) || is_hermes_tool_subproc_env();
    let matched = match_workspaces_by_longest_prefix(&registry, &cwd_norm);
    let target_ws = registry.workspaces.iter().find(|ws| ws.id == ctx.workspace_id);
    let target_label = format_workspace_label(&registry, ctx.workspace_id, target_ws);

    if !matched.is_empty() {
        if matched.iter().any(|ws| ws.id == ctx.workspace_id) {
            return Ok(());
        }
        let all_virtual = matched
            .iter()
            .all(|ws| matches!(ws.kind, WorkspaceKind::Virtual));
        let same_project = target_ws
            .is_some_and(|tws| matched.iter().all(|mws| mws.project_id == tws.project_id));
        if !is_hermes_ctx && all_virtual && same_project {
            return Ok(());
        }

        let actual_labels = matched
            .iter()
            .map(|ws| format_workspace_label(&registry, ws.id, Some(ws)))
            .collect::<Vec<_>>()
            .join("、");
        let suggested_ws = matched[0].id;
        bail!(
            "[workspace_mismatch] 目标工作区与当前目录不一致：当前请求指向 {}，但当前工作目录 ({}) 实际归属 {}。为防跨工作区串台已拒绝执行；请重启当前 Hermes 终端刷新专属上下文，或在确认跨目录操作时显式传入 `--workspace {}` 或 `--allow-cwd-mismatch`。",
            target_label,
            cwd_norm.display(),
            actual_labels,
            suggested_ws,
        );
    }

    if is_hermes_ctx && let Some(tws) = target_ws {
        let in_target_tree = workspace_candidate_paths(&registry, tws)
            .into_iter()
            .any(|p| path_starts_with_depth(&cwd_norm, &p).is_some())
            || registry
                .projects
                .iter()
                .find(|p| p.id == tws.project_id)
                .is_some_and(|proj| {
                    let root_norm = normalize_physical_or_lexical(&proj.root_path);
                    path_starts_with_depth(&cwd_norm, &root_norm).is_some()
                });
        if !in_target_tree {
            let opposite_hint = probe_opposite_flavor_cwd_hint(&ctx.arbiter_home, &cwd_norm);
            bail!(
                "[workspace_mismatch] 目标工作区与当前目录不一致：当前请求指向 {}，但当前工作目录 ({}) 不在该工作区及其根项目目录下{}。为防跨工作区/跨风味串台已拒绝执行；请重启当前 Hermes 终端刷新专属上下文，或显式传入 `--workspace <uuid>` / `--allow-cwd-mismatch`。",
                target_label,
                cwd_norm.display(),
                opposite_hint,
            );
        }
    }

    Ok(())
}

fn print_help() {
    println!(
        r#"arbiter-ctl - Arbiter 多 Agent 协同与 Spec 编排命令行工具

通用选项:
  --context-file <path>                                  指定每终端上下文 JSON 文件（优先级最高，仅同风味有效）
  --workspace <uuid>                                     显式指定目标工作区 UUID（跳过 cwd 一致性拦截）
  --allow-cwd-mismatch                                   显式允许跨目录/跨工作区执行（跳过 cwd 一致性拦截）
  -V, --version                                          显示版本信息
  -h, --help                                             显示此帮助信息
推荐 Spec 协同命令:
  arbiter-ctl spec status                                查看当前变更、阶段与任务归属
  arbiter-ctl spec add "任务" [--group "组"] [--to @终端] [--reviewer @审查] [--depends 1.1] [--bug <id>]
  arbiter-ctl spec claim <task-key>                      认领任务（防多实现终端撞单）
  arbiter-ctl spec submit <task-key> ["改动说明"] [--files <p1,p2>] [--commits <sha1,sha2>]  提交审查（自动唤醒审查终端）
  arbiter-ctl spec done <task-key> ["摘要"] [--files <p1,p2>] [--commits <sha1,sha2>]  极速模式直接完成任务（严格互审模式拒绝并提示 spec submit）
  arbiter-ctl spec approve <task-key> ["通过结论"] [--review-dispatch-id <id>] [--review-batch-id <id>]  审查通过（自动勾选 tasks.md，须携带审查投递或批次令牌）
  arbiter-ctl spec reject <task-key> "意见" [--finding file:line:msg] [--review-dispatch-id <id>] [--review-batch-id <id>]  审查打回并记录结构化意见（须携带审查投递或批次令牌）
  arbiter-ctl spec review-batch --batch <id> [--approve-all | --approve <k1,k2>] [--reject <k3="原因">] [--finding <k3:file:line:msg>] [--note "<说明>"] [--reviewer <@agent>] [--change <key>]
                                                        合并代码审查批次混合裁决（兼容 --review-batch-id / --dispatch-id 别名）
  arbiter-ctl spec critic pass|block "<结论>" [--dispatch-id <id>] [--change <key>] [--proposal-version <v>] [--design-revision <rev>]  上报方案挑刺结论
  arbiter-ctl spec bug add <标题...> [--severity P0..P3] [--task <key>] [--body <md>|--stdin] [--attach <path>...]
                                                        登记测试缺陷
  arbiter-ctl spec bug triage <id> --kind impl|design|requirement|invalid [--severity P0|P1|P2|P3] --reason "<理由>"
                                                        缺陷归因与建议级别上报（待人工确认）
  arbiter-ctl spec bug severity <BUG-N> <P0|P1|P2|P3>  手动调整缺陷严重级别（已关闭缺陷只读）
  arbiter-ctl spec bug close <id> [--reason "<理由>"]   确认关闭为非缺陷（未传 --reason 时复用同类型既有理由）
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
  arbiter-ctl spec consolidate [--to @agent] [--include-proposal]  按需整编多轮修订 OpenSpec 文档为连贯终态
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
  arbiter-ctl board | goal | task add [--bug <id>] | task update      兼容旧协同看板（已并入 SpecFlow；`task update <id> todo` 已下线，请使用 `spec reopen` / `spec claim`）"#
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
            IpcRequest::SpecBugTriage {
                id,
                kind,
                reason,
                severity,
            } => {
                assert_eq!(id, 7);
                assert_eq!(kind, "requirement");
                assert_eq!(reason, "需求边界变化");
                assert_eq!(severity, None);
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
