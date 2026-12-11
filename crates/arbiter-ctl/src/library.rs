use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use arbiter_gateway::{GatewayControl, Scope, TokenPrincipal, call_memory_tool, memory_tools};
use arbiter_library::assets::{InstructionKind, LibraryAssets, SkillDeployment};
use arbiter_library::mcp::{McpMode, McpProbeResult, McpRouterConfig, McpServer, McpStore};
use arbiter_library::memory::{DistillStore, MemoryStore, project_key};
use arbiter_library::rtk::RtkStore;
use arbiter_library::skills::SkillStore;
use arbiter_library::{
    AppliedManifest, AppliedScope, LibraryLayout, PathCtx, SyncAction, SyncReport, SyncScope,
};
use serde::Serialize;
use serde_json::{Value, json};

const HELP: &str = "arbiter-ctl library
  status
  <instructions|skill|mcp|rtk|memory> <status|preview|apply|rollback> [--project <目录>] [--agent <ID>]
  <instructions|rules> list [项目目录]
  rules <status|preview> [--project <目录>] [--agent <ID>]
  instructions import <Markdown> <Agent IDs，以逗号分隔> [项目目录]
  instructions remove <UUID>
  skill list | show <名称> | create <SKILL.md> | edit <名称> <SKILL.md>
  skill import <目录> | import-git <地址> [子目录] | import-skills-sh <来源> | remove <名称>
  <preview|apply> <global|项目目录> [技能名=Agent1,Agent2 ...]
  mcp <list|import <JSON>|remove <ID>>
  mcp probe [--id <服务 ID> | --stdin-json]
  rtk list | doctor | gain | enable <Agent> | disable <Agent>
  memory list | search <关键词> | save <JSON> | forget <UUID> | digest [--project <目录>] [--agent <ID>]
  memory <search|save|forget|context|digest> [JSON 参数] [--project <目录>] [--agent <ID>]";

pub(super) fn print_help() {
    println!("{HELP}");
}

pub(super) fn run(args: &[String]) -> Result<()> {
    let layout = LibraryLayout::discover();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["status"] => print_json(&AppliedManifest::load(&layout.applied_file())?),
        [
            domain @ ("instructions" | "rules" | "skill" | "mcp" | "rtk" | "memory"),
            operation @ ("status" | "preview" | "apply" | "rollback"),
            switches @ ..,
        ] => domain_operation(&layout, domain, operation, switches),
        [kind @ ("instructions" | "rules"), action, rest @ ..] => {
            let assets = LibraryAssets::new(layout);
            let kind = if *kind == "rules" {
                InstructionKind::Rule
            } else {
                InstructionKind::Instruction
            };
            match (*action, rest) {
                ("list", [] | [_]) => {
                    let project = rest
                        .first()
                        .map(|path| canonical_project(path))
                        .transpose()?;
                    let items: Vec<_> = assets
                        .list_instructions(project.as_deref())?
                        .into_iter()
                        .filter(|item| item.kind == kind)
                        .map(|item| json!({"metadata": item.metadata, "content": item.content}))
                        .collect();
                    print_json(&items)
                }
                ("import", [source, targets] | [source, targets, _])
                    if kind == InstructionKind::Instruction =>
                {
                    let project = rest
                        .get(2)
                        .map(|path| canonical_project(path))
                        .transpose()?;
                    let item = assets.import_instruction(
                        kind,
                        Path::new(source),
                        project,
                        targets.split(',').map(str::to_owned).collect(),
                        0,
                    )?;
                    print_json(&item.metadata)
                }
                ("remove", [id]) if kind == InstructionKind::Instruction => {
                    assets.remove_instruction(kind, id.parse()?)?;
                    print_json(&json!({"id": id, "removed": true}))
                }
                (_, _) => bail!("{HELP}"),
            }
        }
        ["skill", action, rest @ ..] => {
            let skills = SkillStore::new(layout);
            match (*action, rest) {
                ("list", []) => print_json(&skills.list()?),
                ("show", [name]) => {
                    print_json(&json!({"name": name, "markdown": skills.get(name)?.markdown()}))
                }
                ("create", [file]) => print_json(&skills.create(&std::fs::read_to_string(file)?)?),
                ("edit", [name, file]) => {
                    skills.edit(name, &std::fs::read_to_string(file)?)?;
                    print_json(&json!({"name": name, "updated": true}))
                }
                ("import", [dir]) => print_json(&skills.import_local(Path::new(dir))?),
                ("import-git", [remote] | [remote, _]) => {
                    print_json(&skills.import_git(remote, rest.get(1).copied())?)
                }
                ("import-skills-sh", [source]) => print_json(&skills.import_skills_sh(source)?),
                ("remove", [name]) => {
                    skills.remove(name)?;
                    print_json(&json!({"name": name, "removed": true}))
                }
                (_, _) => bail!("{HELP}"),
            }
        }
        [operation @ ("preview" | "apply"), scope, skills @ ..] => {
            let (scope, root, key) = if *scope == "global" {
                (SyncScope::Global, std::env::current_dir()?, None)
            } else {
                let key = canonical_project(scope)?;
                (
                    SyncScope::Project,
                    std::path::absolute(scope)?.canonicalize()?,
                    Some(key),
                )
            };
            let deployments = skills
                .iter()
                .map(|item| {
                    let (name, targets) = item
                        .split_once('=')
                        .context("技能作用域必须为 技能名=Agent1,Agent2")?;
                    Ok(SkillDeployment {
                        name: name.to_owned(),
                        targets: targets.split(',').map(str::to_owned).collect(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let assets = LibraryAssets::new(layout);
            let ctx = PathCtx::new(root);
            let deployments = if skills.is_empty() {
                assets.saved_skill_deployments(&ctx, scope, key.as_deref())?
            } else {
                deployments
            };
            let report = if *operation == "preview" {
                assets.preview(&ctx, scope, key.as_deref(), &deployments, &[])?
            } else {
                let report = assets.reconcile(&ctx, scope, key.as_deref(), &deployments, &[])?;
                if !skills.is_empty() {
                    assets.save_skill_deployments(scope, key.as_deref(), &deployments)?;
                }
                report
            };
            print_json(&json!({
                "changed_paths": report.changed_paths,
                "scope_conflicts": report.scope_conflicts.iter().map(|conflict| format!("{conflict:?}")).collect::<Vec<_>>(),
                "name_conflicts": report.name_conflicts.iter().map(|conflict| format!("{conflict:?}")).collect::<Vec<_>>(),
            }))
        }
        [
            "memory",
            action @ ("list" | "search" | "save" | "forget" | "context" | "digest"),
            rest @ ..,
        ] => {
            let (params, switches) = rest.split_at(
                rest.iter()
                    .position(|arg| matches!(*arg, "--project" | "--agent"))
                    .unwrap_or(rest.len()),
            );
            let tool = match *action {
                "list" => "search",
                "digest" => "context",
                action => action,
            };
            let params = match params {
                [] => json!({}),
                [raw] if raw.trim_start().starts_with('{') => serde_json::from_str(raw)?,
                terms if tool == "search" => json!({"query": terms.join(" ")}),
                [id] if tool == "forget" => json!({"id": id.parse::<uuid::Uuid>()?}),
                _ => bail!("{HELP}"),
            };
            let principal = memory_principal(switches, true)?;
            print_json(&call_memory_tool(
                &arbiter_workspace::arbiter_home(),
                &principal,
                &format!("memory_{tool}"),
                params,
            )?)
        }
        ["rtk", "list"] => print_json(&RtkStore::new(layout).settings()?),
        ["rtk", "doctor"] => {
            let status = arbiter_library::rtk::detect();
            let enabled = RtkStore::new(layout).settings()?;
            print_json(&json!({
                "executable": status.executable,
                "on_path": status.on_path,
                "supported_hooks": arbiter_library::rtk::HOOK_AGENTS,
                "enabled": enabled.agents,
            }))
        }
        ["rtk", "gain"] => print_json(&arbiter_library::rtk::gain()?),
        ["rtk", action @ ("enable" | "disable"), agent] => {
            let store = RtkStore::new(layout);
            store.set_enabled(agent, *action == "enable")?;
            let report = store.reconcile(&PathCtx::new(std::env::current_dir()?), &[])?;
            print_json(&json!({
                "settings": store.settings()?,
                "changed_paths": report.changed_paths,
                "conflicts": report.name_conflicts.iter().map(|conflict| format!("{conflict:?}")).collect::<Vec<_>>(),
            }))
        }
        ["mcp", action, rest @ ..] => {
            let store = McpStore::new(layout);
            match (*action, rest) {
                ("list", []) => print_json(&store.list()?),
                ("import", [file]) => {
                    let server = serde_json::from_slice(&std::fs::read(file)?)?;
                    store.save(&server)?;
                    print_json(&server)
                }
                ("remove", [id]) => print_json(&json!({"id": id, "removed": store.remove(id)?})),
                ("probe", _) => probe_mcp(&store, rest),
                (_, _) => bail!("{HELP}"),
            }
        }
        _ => bail!("{HELP}"),
    }
}

fn probe_mcp(store: &McpStore, args: &[&str]) -> Result<()> {
    let result = (|| match args {
        ["--id", id] => {
            let server = store
                .list()?
                .into_iter()
                .find(|server| server.id == *id)
                .with_context(|| format!("资源库中没有 MCP 服务 {id}"))?;
            connect_mcp(&server, false)
        }
        ["--stdin-json"] => {
            const LIMIT: u64 = 1024 * 1024;
            let cancel_on_eof = std::env::var_os("ARBITER_MCP_PROBE_CANCEL_ON_EOF")
                .is_some_and(|enabled| enabled == "1");
            let mut input = Vec::new();
            let mut stdin = io::stdin().lock().take(LIMIT + 1);
            if cancel_on_eof {
                stdin.read_until(b'\n', &mut input)?;
            } else {
                stdin.read_to_end(&mut input)?;
            }
            drop(stdin);
            anyhow::ensure!(input.len() as u64 <= LIMIT, "MCP 探测配置超过 1 MiB");
            let server: McpServer =
                serde_json::from_slice(&input).context("MCP 探测配置 JSON 无效")?;
            server.validate()?;
            connect_mcp(&server, cancel_on_eof)
        }
        _ => bail!("{HELP}"),
    })();
    match result {
        Ok(result) => print_json(&result),
        Err(error) => {
            let result = McpProbeResult {
                ok: false,
                protocol_version: None,
                tools: Vec::new(),
                error: Some(format!("{error:#}")),
            };
            print_json(&result).with_context(|| format!("{error:#}"))?;
            Err(error)
        }
    }
}

fn connect_mcp(server: &McpServer, cancel_on_eof: bool) -> Result<McpProbeResult> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        #[cfg(unix)]
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut eof = None;
        if cancel_on_eof {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            std::thread::Builder::new().spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                let _ = sender.send(());
            })?;
            eof = Some(receiver);
        }
        let stdin_closed = async move {
            if let Some(receiver) = eof {
                let _ = receiver.await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let cancelled = async {
            #[cfg(unix)]
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
                _ = stdin_closed => {}
            }
            #[cfg(not(unix))]
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = stdin_closed => {}
            }
        };
        arbiter_gateway::mcp::probe_mcp_server(server, cancelled).await
    })
}

fn domain_operation(
    layout: &LibraryLayout,
    domain: &str,
    operation: &str,
    switches: &[&str],
) -> Result<()> {
    if domain == "rules" && matches!(operation, "apply" | "rollback") {
        bail!("历史规则只支持查看和预览");
    }
    let mut project = None;
    let mut agent = None;
    let mut switches = switches.chunks_exact(2);
    for pair in &mut switches {
        match pair {
            ["--project", path] if project.is_none() => {
                project = Some(std::path::absolute(path)?.canonicalize()?)
            }
            ["--agent", id] if agent.is_none() && !id.is_empty() => agent = Some(*id),
            _ => bail!("未知或重复的资源库选项 {}", pair[0]),
        }
    }
    if !switches.remainder().is_empty() {
        bail!("资源库选项缺少参数");
    }
    let key = project.as_deref().map(project_key).transpose()?;
    let scope = if project.is_some() {
        SyncScope::Project
    } else {
        SyncScope::Global
    };
    if domain == "memory" {
        let memory = MemoryStore::new(layout.clone());
        let enabled = memory.session_context_enabled(key.as_deref(), agent)?;
        return match operation {
            "status" => print_json(&json!({
                "enabled": enabled, "mode": "bm25", "distill": DistillStore::new(layout.clone()).config()?,
            })),
            "preview" => {
                let audience = arbiter_library::memory::MemoryAudience {
                    project_key: key.as_deref(),
                    agent_id: agent,
                };
                let digest = memory.compile_memory_digest(
                    audience,
                    arbiter_library::memory::DEFAULT_DIGEST_BUDGET,
                )?;
                print_json(
                    &json!({"enabled": enabled, "digest": digest.digest, "included_ids": digest.included_ids}),
                )
            }
            "apply" | "rollback" => {
                let enabled = operation == "apply";
                memory.set_session_context_enabled(key.as_deref(), agent, enabled)?;
                print_json(&json!({"enabled": enabled, "project": key, "agent": agent}))
            }
            _ => unreachable!(),
        };
    }
    if operation == "status" {
        if domain == "rtk" && project.is_none() && agent.is_none() {
            return print_json(&arbiter_library::rtk::detect());
        }
        let prefix = match domain {
            "instructions" => "library-asset/instructions/",
            "rules" => "library-asset/rules/",
            "skill" => "library-asset/skills/",
            "mcp" => "library-mcp/",
            "rtk" => "library-rtk/",
            _ => unreachable!(),
        };
        let manifest = AppliedManifest::load(&layout.applied_file())?;
        let mut items = Vec::new();
        for (path, entry) in manifest.entries {
            if project
                .as_ref()
                .is_some_and(|root| entry.scope != AppliedScope::Project(root.clone()))
            {
                continue;
            }
            for (id, item) in entry.items {
                if id.starts_with(prefix) && agent.is_none_or(|agent| item.owners.contains(agent)) {
                    items.push(json!({"path": path, "id": id, "scope": entry.scope, "item": item}));
                }
            }
        }
        return print_json(&items);
    }
    let action = match operation {
        "preview" => SyncAction::Preview,
        "apply" => SyncAction::Apply,
        "rollback" => SyncAction::Rollback,
        _ => unreachable!(),
    };
    let root = project.map(Ok).unwrap_or_else(std::env::current_dir)?;
    let ctx = PathCtx::new(root);
    let assets = LibraryAssets::new(layout.clone());
    let report = match domain {
        "instructions" | "rules" => {
            let kind = if domain == "instructions" {
                InstructionKind::Instruction
            } else {
                InstructionKind::Rule
            };
            assets.sync_instruction_kind(&ctx, scope, key.as_deref(), kind, agent, action)?
        }
        "skill" => assets.sync_skills(&ctx, scope, key.as_deref(), agent, action)?,
        "mcp" => {
            let store = McpStore::new(layout.clone());
            let router = cli_router_config(&store, agent, action)?;
            store.sync_for_agent(&ctx, scope, router.as_ref(), &[], agent, action)?
        }
        "rtk" => {
            if scope == SyncScope::Project {
                bail!("RTK 的启停作用于本机 Agent 配置");
            }
            RtkStore::new(layout.clone()).sync_for_agent(&ctx, &[], agent, action)?
        }
        _ => unreachable!(),
    };
    print_sync_report(&report)
}

fn cli_router_config(
    store: &McpStore,
    selected: Option<&str>,
    action: SyncAction,
) -> Result<Option<McpRouterConfig>> {
    if action == SyncAction::Rollback || store.mode()? != McpMode::Router {
        return Ok(None);
    }
    let mut allowed = BTreeMap::<String, Vec<String>>::new();
    for server in store.list()? {
        for agent in server.targets.into_iter().filter(|agent| {
            agent != "public-sandbox" && selected.is_none_or(|selected| selected == agent)
        }) {
            allowed.entry(agent).or_default().push(server.id.clone());
        }
    }
    if allowed.is_empty() {
        return Ok(None);
    }
    let home = arbiter_workspace::arbiter_home();
    let control =
        GatewayControl::attach(&home)?.context("Router 模式需要当前风味网关处于运行状态")?;
    let mut tokens = BTreeMap::new();
    for (agent, allowed_mcp_servers) in allowed {
        let token = if action == SyncAction::Preview {
            "arbiter-preview".to_owned()
        } else {
            control
                .scoped_token(TokenPrincipal {
                    principal_id: format!("library-mcp/{agent}"),
                    scopes: vec![Scope::McpHub],
                    bound_agent: Some(agent.clone()),
                    bound_project: None,
                    workspace_id: None,
                    terminal_instance_id: None,
                    allowed_mcp_servers,
                    allow_memory_global_write: false,
                })?
                .expose_secret()
                .to_owned()
        };
        tokens.insert(agent, token);
    }
    Ok(Some(McpRouterConfig {
        port: control.metadata().port,
        tokens,
    }))
}

fn print_sync_report(report: &SyncReport) -> Result<()> {
    print_json(&json!({
        "changed_paths": report.changed_paths,
        "scope_conflicts": report.scope_conflicts.iter().map(|conflict| format!("{conflict:?}")).collect::<Vec<_>>(),
        "name_conflicts": report.name_conflicts.iter().map(|conflict| format!("{conflict:?}")).collect::<Vec<_>>(),
    }))
}

fn canonical_project(raw: &str) -> Result<String> {
    Ok(project_key(&std::path::absolute(raw)?)?)
}

fn memory_principal(args: &[&str], local_admin: bool) -> Result<TokenPrincipal> {
    let mut project = None;
    let mut agent = std::env::var("ARBITER_PROVIDER_ID")
        .ok()
        .filter(|id| !id.is_empty());
    let mut pairs = args.chunks_exact(2);
    for pair in &mut pairs {
        match pair[0] {
            "--project" => project = Some(canonical_project(pair[1])?),
            "--agent" => agent = Some(pair[1].to_owned()),
            flag => bail!("未知记忆参数 {flag}"),
        }
    }
    if !pairs.remainder().is_empty() {
        bail!("记忆选项缺少参数");
    }
    if project.is_none() {
        let root = std::env::var_os("ARBITER_PROJECT_ROOT")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)?;
        project = Some(project_key(&root)?);
    }
    Ok(TokenPrincipal {
        principal_id: "local-stdio".to_owned(),
        scopes: vec![Scope::Memory],
        bound_agent: agent,
        bound_project: project,
        workspace_id: std::env::var("ARBITER_WORKSPACE_ID").ok(),
        terminal_instance_id: None,
        allowed_mcp_servers: Vec::new(),
        allow_memory_global_write: local_admin
            || std::env::var_os("ARBITER_WORKSPACE_ID").is_none(),
    })
}

pub(super) fn serve_memory(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let principal = memory_principal(&args, false)?;
    let home = arbiter_workspace::arbiter_home();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = Vec::new();
    const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;
    loop {
        line.clear();
        if (&mut input)
            .take(MAX_MESSAGE_BYTES + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > MAX_MESSAGE_BYTES {
            bail!("记忆 MCP 请求超过 1 MiB");
        }
        let response = match serde_json::from_slice::<Value>(&line) {
            Err(error) => rpc_error(Value::Null, -32700, &error.to_string()),
            Ok(request) => {
                let id = request.get("id").cloned();
                let method = request.get("method").and_then(Value::as_str);
                if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none()
                {
                    rpc_error(id.unwrap_or(Value::Null), -32600, "无效 JSON-RPC 请求")
                } else if let Some(id) = id {
                    let params = &request["params"];
                    let result = match method {
                        Some("initialize") => Ok(json!({
                            "protocolVersion": match params["protocolVersion"].as_str() {
                                Some(version @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => version,
                                _ => "2025-11-25",
                            },
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "arbiter-memory", "version": arbiter_workspace::CURRENT_VERSION},
                        })),
                        Some("ping") => Ok(json!({})),
                        Some("tools/list") => Ok(json!({"tools": memory_tools()})),
                        Some("tools/call") => {
                            if let Some(name) = params["name"].as_str() {
                                let arguments = params
                                    .get("arguments")
                                    .cloned()
                                    .unwrap_or_else(|| json!({}));
                                call_memory_tool(&home, &principal, name, arguments)
                                    .map(|result| json!({
                                        "content": [{"type": "text", "text": result.to_string()}],
                                        "structuredContent": result,
                                    }))
                                    .map_err(|error| {
                                        let code = match error.kind() {
                                            io::ErrorKind::PermissionDenied => -32003,
                                            io::ErrorKind::InvalidInput => -32602,
                                            _ => -32603,
                                        };
                                        (code, error.to_string())
                                    })
                            } else {
                                Err((-32602, "缺少工具名称".to_owned()))
                            }
                        }
                        _ => Err((-32601, "未知 MCP 方法".to_owned())),
                    };
                    match result {
                        Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
                        Err((code, message)) => rpc_error(id, code, &message),
                    }
                } else {
                    continue;
                }
            }
        };
        serde_json::to_writer(&mut output, &response)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn print_json(value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(io::stdout().lock(), value)?;
    println!();
    Ok(())
}
