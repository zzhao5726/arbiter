//! 选区旁聊的隔离无头只读引擎。
//! 统一校验提供方启用开关、隔离进程必需环境、CLI 身份与隔离构造前提，
//! 并通过进程组强杀与取消令牌保证有界超时与关闭安全。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::provider::{CliProvider, collect_shell_env, resolve_executable_in_env};
use crate::session_title_ai::{CodexRun, GrokRun, RunError, TempRoot, cli_identity_ok, run_timed};

/// 固定允许执行无头只读旁聊的 CLI 白名单与兜底顺位。
const ADMITTED: &[&str] = &["claude", "codex", "grok"];
const SIDE_CHAT_TIMEOUT: Duration = Duration::from_secs(60);
const SELECTION_MAX_CHARS: usize = 4000;
const CONTEXT_MAX_CHARS: usize = 6000;
const HISTORY_MAX_TURNS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatHistoryTurn {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatHeadlessTarget {
    pub provider_id: String,
    pub model: String,
    pub bin_path: PathBuf,
    pub resolved_env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SideChatAiRequest {
    pub selection: String,
    pub context: String,
    pub history: Vec<SideChatHistoryTurn>,
    pub question: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideChatAiOutcome {
    Answered(String),
    Empty,
    Cancelled,
    TimedOut,
    Failed(String),
}

/// 按既定顺位解析合格的无头只读旁聊目标：
/// `target_provider_id`（model 留空）-> `commit_provider`（带 model）->
/// `title_provider`（带 model）-> 固定兜底 `claude` / `codex` / `grok`。
pub fn resolve_side_chat_headless_target(
    providers: &[CliProvider],
    target_provider_id: Option<&str>,
    commit_provider: &str,
    commit_model: &str,
    title_provider: &str,
    title_model: &str,
) -> Option<SideChatHeadlessTarget> {
    let mut candidates: Vec<(&str, &str)> = Vec::new();
    if let Some(id) = target_provider_id {
        candidates.push((id, ""));
    }
    candidates.push((commit_provider, commit_model));
    candidates.push((title_provider, title_model));
    for id in ADMITTED {
        candidates.push((id, ""));
    }
    for (id, model) in candidates {
        if let Some(target) = qualify_candidate(providers, id, model) {
            return Some(target);
        }
    }
    None
}

/// 在隔离环境中执行一次无头只读旁聊问答。
pub fn run_side_chat_headless(
    target: &SideChatHeadlessTarget,
    request: &SideChatAiRequest,
    cancel: Option<&AtomicBool>,
) -> SideChatAiOutcome {
    if cancel_hit(cancel) {
        return SideChatAiOutcome::Cancelled;
    }
    let id = target.provider_id.trim().to_ascii_lowercase();
    if !ADMITTED.contains(&id.as_str()) {
        return SideChatAiOutcome::Failed("不支持的旁聊提供方".to_string());
    }
    if !cli_identity_ok(&target.bin_path, &id) {
        return SideChatAiOutcome::Failed("CLI 身份校验失败".to_string());
    }
    let prompt = build_side_chat_prompt(request);
    let ran = match id.as_str() {
        "claude" => run_claude_side_chat(target, &prompt, cancel),
        "codex" => run_codex_side_chat(target, &prompt, cancel),
        "grok" => run_grok_side_chat(target, &prompt, cancel),
        _ => return SideChatAiOutcome::Failed("不支持的旁聊提供方".to_string()),
    };
    match ran {
        Ok(raw) => {
            if cancel_hit(cancel) {
                return SideChatAiOutcome::Cancelled;
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                SideChatAiOutcome::Empty
            } else {
                SideChatAiOutcome::Answered(trimmed.to_string())
            }
        }
        Err(EngineError::Cancelled) => SideChatAiOutcome::Cancelled,
        Err(EngineError::TimedOut) => SideChatAiOutcome::TimedOut,
        Err(EngineError::Failed(reason)) => SideChatAiOutcome::Failed(reason),
    }
}

fn qualify_candidate(
    providers: &[CliProvider],
    raw_id: &str,
    raw_model: &str,
) -> Option<SideChatHeadlessTarget> {
    let id = raw_id.trim().to_ascii_lowercase();
    if id.is_empty() || !ADMITTED.contains(&id.as_str()) {
        return None;
    }
    let provider = providers
        .iter()
        .find(|provider| provider.id.eq_ignore_ascii_case(&id))?;
    if !provider.enabled {
        return None;
    }

    let reserved = reserved_env_keys(&id);
    let shell_env = collect_shell_env();
    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in &provider.env {
        if reserved.contains(&key.as_str()) {
            continue;
        }
        resolved.insert(key.clone(), value.clone());
    }
    for raw_key in &provider.required_env {
        let key = raw_key.trim();
        if key.is_empty() || reserved.contains(&key) {
            continue;
        }
        let value = resolve_required_env(key, provider, &shell_env)?;
        resolved.insert(key.to_string(), value);
    }

    let bin_path = resolve_executable_in_env(provider.bin.trim())?;
    if !cli_identity_ok(&bin_path, &id) {
        return None;
    }
    if !isolation_ready(&id) {
        return None;
    }

    Some(SideChatHeadlessTarget {
        provider_id: id,
        model: raw_model.trim().to_string(),
        bin_path,
        resolved_env: resolved.into_iter().collect(),
    })
}

fn reserved_env_keys(id: &str) -> &'static [&'static str] {
    match id {
        "codex" => &["CODEX_HOME"],
        "grok" => &["GROK_HOME", "HOME"],
        _ => &[],
    }
}

fn resolve_required_env(
    key: &str,
    provider: &CliProvider,
    shell_env: &HashMap<String, String>,
) -> Option<String> {
    if let Some(value) = provider
        .env
        .get(key)
        .filter(|value| !value.trim().is_empty())
    {
        return Some(value.clone());
    }
    if let Some(value) = std::env::var_os(key).filter(|value| !value.is_empty()) {
        return Some(value.to_string_lossy().into_owned());
    }
    shell_env
        .get(key)
        .filter(|value| !value.trim().is_empty())
        .cloned()
}

fn isolation_ready(id: &str) -> bool {
    match id {
        "claude" => prepare_claude_isolated().is_ok(),
        "codex" => CodexRun::prepare().is_ok(),
        "grok" => GrokRun::prepare().is_ok(),
        _ => false,
    }
}

fn prepare_claude_isolated() -> Result<(TempRoot, PathBuf), ()> {
    let root = TempRoot::create("claude")?;
    let cwd = root.path.join("cwd");
    fs::create_dir_all(&cwd).map_err(|_| ())?;
    Ok((root, cwd))
}

enum EngineError {
    Cancelled,
    TimedOut,
    Failed(String),
}

fn map_run_error(error: RunError) -> EngineError {
    match error {
        RunError::Cancelled => EngineError::Cancelled,
        RunError::TimedOut => EngineError::TimedOut,
        RunError::Isolate => EngineError::Failed("隔离准备失败".to_string()),
        RunError::Failed => EngineError::Failed("CLI 启动或执行失败".to_string()),
    }
}

fn cancel_hit(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn apply_resolved_env(cmd: &mut Command, resolved_env: &[(String, String)]) {
    for (key, value) in resolved_env {
        cmd.env(key, value);
    }
}

fn non_zero_exit(status: std::process::ExitStatus) -> EngineError {
    EngineError::Failed(format!("CLI 非零退出: {status}"))
}

fn run_claude_side_chat(
    target: &SideChatHeadlessTarget,
    prompt: &str,
    cancel: Option<&AtomicBool>,
) -> Result<String, EngineError> {
    let (_root, cwd) =
        prepare_claude_isolated().map_err(|_| EngineError::Failed("隔离准备失败".to_string()))?;
    let mut cmd = Command::new(&target.bin_path);
    cmd.current_dir(&cwd);
    apply_resolved_env(&mut cmd, &target.resolved_env);
    cmd.arg("--bare")
        .arg("-p")
        .arg("--no-session-persistence")
        .arg("--tools")
        .arg("")
        .arg("--output-format")
        .arg("text");
    let model = target.model.trim();
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    cmd.arg(prompt);
    let output = run_timed(cmd, None, SIDE_CHAT_TIMEOUT, cancel).map_err(map_run_error)?;
    if !output.status.success() {
        return Err(non_zero_exit(output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_codex_side_chat(
    target: &SideChatHeadlessTarget,
    prompt: &str,
    cancel: Option<&AtomicBool>,
) -> Result<String, EngineError> {
    let env = CodexRun::prepare().map_err(|_| EngineError::Failed("隔离准备失败".to_string()))?;
    let mut cmd = Command::new(&target.bin_path);
    cmd.current_dir(&env.cwd);
    apply_resolved_env(&mut cmd, &target.resolved_env);
    // 隔离目录环境变量必须最后写入，覆盖 resolved_env。
    cmd.env("CODEX_HOME", &env.codex_home);
    cmd.arg("exec")
        .arg("--ephemeral")
        .arg("--skip-git-repo-check")
        .arg("--sandbox")
        .arg("read-only");
    for feature in ["hooks", "plugins", "apps", "shell_tool", "unified_exec"] {
        cmd.arg("--disable").arg(feature);
    }
    cmd.arg("-c").arg("model_reasoning_effort=\"low\"");
    cmd.arg("--cd")
        .arg(&env.cwd)
        .arg("-o")
        .arg(&env.output_file);
    let model = target.model.trim();
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }
    cmd.arg("-");
    let output = run_timed(
        cmd,
        Some(prompt.as_bytes().to_vec()),
        SIDE_CHAT_TIMEOUT,
        cancel,
    )
    .map_err(map_run_error)?;
    if !output.status.success() {
        return Err(non_zero_exit(output.status));
    }
    let from_file = fs::read_to_string(&env.output_file).unwrap_or_default();
    if !from_file.trim().is_empty() {
        return Ok(from_file);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_grok_side_chat(
    target: &SideChatHeadlessTarget,
    prompt: &str,
    cancel: Option<&AtomicBool>,
) -> Result<String, EngineError> {
    let env = GrokRun::prepare().map_err(|_| EngineError::Failed("隔离准备失败".to_string()))?;
    let mut cmd = Command::new(&target.bin_path);
    cmd.current_dir(&env.cwd);
    apply_resolved_env(&mut cmd, &target.resolved_env);
    // 隔离目录环境变量必须最后写入，覆盖 resolved_env。
    cmd.env("GROK_HOME", &env.grok_home);
    cmd.env("HOME", &env.home);
    cmd.arg("-p")
        .arg(prompt)
        .arg("--output-format")
        .arg("text")
        .arg("--max-turns")
        .arg("1")
        .arg("--tools")
        .arg("")
        .arg("--disable-web-search")
        .arg("--no-memory")
        .arg("--no-plan")
        .arg("--no-subagents")
        .arg("--minimal");
    let model = target.model.trim();
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }
    let output = run_timed(cmd, None, SIDE_CHAT_TIMEOUT, cancel).map_err(map_run_error)?;
    if !output.status.success() {
        return Err(non_zero_exit(output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn build_side_chat_prompt(request: &SideChatAiRequest) -> String {
    let selection = truncate_chars(&request.selection, SELECTION_MAX_CHARS);
    let context = truncate_chars(&request.context, CONTEXT_MAX_CHARS);
    let history = recent_history(&request.history);

    let mut prompt = String::new();
    prompt.push_str(
        "你是一个只读问答助手，请只依据下面提供的选区、上下文与历史问答内容回答本轮问题。\n",
    );
    prompt.push_str("严格遵守以下约束：\n");
    prompt.push_str("- 只依据给定内容作答，不得臆测或补全未提供的信息；信息不足时请直接说明。\n");
    prompt.push_str("- 不得修改、创建或删除任何文件。\n");
    prompt.push_str("- 不要执行任何命令或调用任何工具。\n");
    prompt.push_str("- 使用简体中文直接作答，不要输出无关内容。\n\n");

    prompt.push_str("[选区]\n");
    push_block(&mut prompt, &selection);
    prompt.push_str("\n[上下文]\n");
    push_block(&mut prompt, &context);
    prompt.push_str("\n[历史问答]\n");
    if history.is_empty() {
        prompt.push_str("（无）\n");
    } else {
        for turn in history {
            let role = turn.role.trim();
            let label = if role.eq_ignore_ascii_case("user") {
                "用户"
            } else {
                "助手"
            };
            prompt.push_str(label);
            prompt.push('：');
            prompt.push_str(turn.content.trim());
            prompt.push('\n');
        }
    }
    prompt.push_str("\n[本轮问题]\n");
    push_block(&mut prompt, request.question.trim());
    prompt
}

fn push_block(out: &mut String, text: &str) {
    if text.trim().is_empty() {
        out.push_str("（空）\n");
        return;
    }
    out.push_str(text);
    if !text.ends_with('\n') {
        out.push('\n');
    }
}

fn recent_history(history: &[SideChatHistoryTurn]) -> Vec<&SideChatHistoryTurn> {
    // 仅取真实已结算的 user->assistant 配对，跳过未结（只有提问）或孤立消息，按整对截取最近 6 轮。
    let mut pairs: Vec<(&SideChatHistoryTurn, &SideChatHistoryTurn)> = Vec::new();
    let mut pending_user: Option<&SideChatHistoryTurn> = None;
    for turn in history {
        let role = turn.role.trim();
        if role.eq_ignore_ascii_case("user") {
            if !turn.content.trim().is_empty() {
                pending_user = Some(turn);
            }
        } else if role.eq_ignore_ascii_case("assistant")
            && let Some(user) = pending_user.take()
            && !turn.content.trim().is_empty()
        {
            pairs.push((user, turn));
        }
    }
    let start = pairs.len().saturating_sub(HISTORY_MAX_TURNS);
    let mut out = Vec::with_capacity((pairs.len() - start) * 2);
    for (user, assistant) in &pairs[start..] {
        out.push(*user);
        out.push(*assistant);
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    input.chars().take(max_chars).collect()
}
