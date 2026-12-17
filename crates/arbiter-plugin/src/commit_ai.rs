use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::provider::resolve_executable_in_env;

const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";
#[cfg(target_os = "macos")]
const CODESIGN_PATH: &str = "/usr/bin/codesign";

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const EXEC_TIMEOUT_SECS: u64 = 30;
const EXEC_TIMEOUT: Duration = Duration::from_secs(EXEC_TIMEOUT_SECS);

const CODEX_EXPECTED_IDENTIFIER: &str = "codex";
const CODEX_EXPECTED_TEAM_ID: &str = "2DC432GLL2";
const CODEX_EXPECTED_AUTHORITY_PREFIX: &str = "Developer ID Application: OpenAI OpCo, LLC";

const REQUIRED_EXEC_HELP_FLAGS: &[&str] = &[
    "--ephemeral",
    "--skip-git-repo-check",
    "--ignore-user-config",
    "--ignore-rules",
    "--sandbox",
    "--disable",
    "--config",
    "--cd",
    "--output-last-message",
];

const REQUIRED_DISABLED_FEATURES: &[&str] = &[
    "hooks",
    "plugins",
    "apps",
    "shell_tool",
    "unified_exec",
];

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

/// AI 提交说明生成请求上下文
#[derive(Debug, Clone, Default)]
pub struct CommitAiRequest {
    pub repo_dir: PathBuf,
    pub repo_name: String,
    pub branch_name: String,
    pub commit_template: Option<String>,
    pub stat_summary: String,
    pub diff_excerpt: String,
    /// 可选候选 Provider ID 列表（兼容旧字段；为空时默认按 `claude` → `codex` → `grok` 自动选择合格 CLI）
    pub candidate_providers: Vec<String>,
    /// 配置目标 Provider（如 `claude`/`codex`/`grok`；空串表示在候选合格 CLI 中自动选择）
    pub provider: String,
    /// 配置目标模型（空串表示使用 CLI 默认模型）
    pub model: String,
    /// 当前设计/开发阶段中文标题
    pub stage_title: String,
    /// 当前 OpenSpec 变更中文标题
    pub change_title: String,
    /// 近期已完成任务摘要
    pub completed_tasks_summary: String,
    /// 已修复缺陷摘要
    pub fixed_bugs_summary: String,
}

/// 通过隔离无头生成或本地兜底产出的提交说明
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAiOutput {
    pub message: String,
    pub provider_id: String,
    pub canonical_bin: PathBuf,
    /// 无可用 CLI、超时或执行失败后降级为本地中文业务域兜底说明时为 true
    pub degraded: bool,
    /// 降级原因或执行状态提示（成功时为空串）
    pub status_message: String,
}

/// 四重门禁探测通过结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAiProbeResult {
    pub provider_id: String,
    pub canonical_bin: PathBuf,
    pub sandbox_exec_path: PathBuf,
    pub disabled_features: Vec<String>,
}

/// AI 提交说明门禁与执行错误
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitAiError {
    UnsupportedPlatform,
    ProviderRejected { provider_id: String, reason: String },
    NoEligibleProvider { reasons: Vec<String> },
    BinaryNotFound(String),
    NotMachOBinary { path: PathBuf, reason: String },
    CodesignVerificationFailed { path: PathBuf, detail: String },
    ManagedPolicyPresent { path: PathBuf },
    SandboxExecUnavailable(String),
    CapabilityProbeFailed { detail: String },
    IsolatedEnvFailed(String),
    Timeout { timeout_secs: u64 },
    ExecutionFailed { detail: String },
    InvalidOutput { raw_excerpt: String },
}

impl fmt::Display for CommitAiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                write!(f, "当前系统不支持 macOS Seatbelt 强隔离门禁")
            }
            Self::ProviderRejected {
                provider_id,
                reason,
            } => write!(f, "Provider `{provider_id}` 未通过安全准入: {reason}"),
            Self::NoEligibleProvider { reasons } => {
                if reasons.is_empty() {
                    write!(f, "未检测到满足四重强隔离门禁的官方签名 CLI")
                } else {
                    write!(
                        f,
                        "未检测到满足四重强隔离门禁的 CLI: {}",
                        reasons.join("; ")
                    )
                }
            }
            Self::BinaryNotFound(bin) => write!(f, "未找到可执行文件: {bin}"),
            Self::NotMachOBinary { path, reason } => {
                write!(f, "可执行文件 `{}` 非原生 Mach-O 二进制: {reason}", path.display())
            }
            Self::CodesignVerificationFailed { path, detail } => {
                write!(f, "官方签名校验失败 (`{}`): {detail}", path.display())
            }
            Self::ManagedPolicyPresent { path } => {
                write!(f, "检测到托管策略或系统 Hook 路径 `{}`，拒绝传入源码 Diff", path.display())
            }
            Self::SandboxExecUnavailable(detail) => {
                write!(f, "Seatbelt 沙箱不可用: {detail}")
            }
            Self::CapabilityProbeFailed { detail } => {
                write!(f, "沙箱内能力探测失败: {detail}")
            }
            Self::IsolatedEnvFailed(detail) => {
                write!(f, "隔离执行环境初始化失败: {detail}")
            }
            Self::Timeout { timeout_secs } => {
                write!(f, "AI 生成提交说明超时（>{timeout_secs}s）")
            }
            Self::ExecutionFailed { detail } => {
                write!(f, "隔离 CLI 执行失败: {detail}")
            }
            Self::InvalidOutput { raw_excerpt } => {
                write!(f, "AI 输出不符合 Conventional 提交说明格式: {raw_excerpt}")
            }
        }
    }
}

impl std::error::Error for CommitAiError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    provider_id: String,
    canonical_bin_path: PathBuf,
    mtime_nanos: u128,
    file_len: u64,
    managed_policy_state: String,
}

static PROBE_CACHE: OnceLock<Mutex<HashMap<ProbeCacheKey, Result<CommitAiProbeResult, CommitAiError>>>> =
    OnceLock::new();

fn probe_cache() -> &'static Mutex<HashMap<ProbeCacheKey, Result<CommitAiProbeResult, CommitAiError>>> {
    PROBE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// RAII 临时隔离执行环境（Drop 时无条件清理 `<isolated_root>`）
#[derive(Debug)]
pub struct CommitAiIsolatedEnv {
    root: PathBuf,
    cwd: PathBuf,
    codex_home: PathBuf,
    tmp_dir: PathBuf,
    seatbelt_profile: PathBuf,
    output_file: PathBuf,
}

impl CommitAiIsolatedEnv {
    /// 创建独立强隔离执行环境并生成 Seatbelt 策略文件
    pub fn create(
        canonical_codex_bin: &Path,
        repo_dir: &Path,
    ) -> std::result::Result<Self, CommitAiError> {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let raw_root = std::env::temp_dir().join(format!(
            "arbiter-commit-ai-{}-{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&raw_root)
            .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("创建临时根目录失败: {e}")))?;
        let root = fs::canonicalize(&raw_root).unwrap_or(raw_root);

        let cwd = root.join("cwd");
        let codex_home = root.join("codex_home");
        let tmp_dir = root.join("tmp");
        if let Err(e) = fs::create_dir_all(&cwd)
            .and_then(|_| fs::create_dir_all(&codex_home))
            .and_then(|_| fs::create_dir_all(&tmp_dir))
        {
            let _ = fs::remove_dir_all(&root);
            return Err(CommitAiError::IsolatedEnvFailed(format!(
                "创建隔离目录失败: {e}"
            )));
        }

        if let Err(e) = copy_codex_auth_only(&codex_home) {
            let _ = fs::remove_dir_all(&root);
            return Err(e);
        }
        if let Err(e) = write_isolated_codex_config(&codex_home) {
            let _ = fs::remove_dir_all(&root);
            return Err(e);
        }

        let seatbelt_profile = root.join("seatbelt.sb");
        let output_file = root.join("last_msg.txt");
        let profile_text = build_exec_seatbelt_profile(&root, canonical_codex_bin, repo_dir);
        if let Err(e) = fs::write(&seatbelt_profile, profile_text) {
            let _ = fs::remove_dir_all(&root);
            return Err(CommitAiError::IsolatedEnvFailed(format!(
                "写入 Seatbelt 策略文件失败: {e}"
            )));
        }

        Ok(Self {
            root,
            cwd,
            codex_home,
            tmp_dir,
            seatbelt_profile,
            output_file,
        })
    }

    /// 创建通用隔离目录（供 claude/grok 等无需 Seatbelt/codex 凭据的无头只读调用）
    pub fn create_simple() -> std::result::Result<Self, CommitAiError> {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let raw_root = std::env::temp_dir().join(format!(
            "arbiter-commit-ai-{}-{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&raw_root)
            .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("创建临时根目录失败: {e}")))?;
        let root = fs::canonicalize(&raw_root).unwrap_or(raw_root);
        let cwd = root.join("cwd");
        let codex_home = root.join("codex_home");
        let tmp_dir = root.join("tmp");
        if let Err(e) = fs::create_dir_all(&cwd)
            .and_then(|_| fs::create_dir_all(&codex_home))
            .and_then(|_| fs::create_dir_all(&tmp_dir))
        {
            let _ = fs::remove_dir_all(&root);
            return Err(CommitAiError::IsolatedEnvFailed(format!(
                "创建隔离目录失败: {e}"
            )));
        }
        Ok(Self {
            root: root.clone(),
            cwd,
            codex_home,
            tmp_dir,
            seatbelt_profile: root.join("seatbelt.sb"),
            output_file: root.join("last_msg.txt"),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn codex_home(&self) -> &Path {
        &self.codex_home
    }

    pub fn tmp_dir(&self) -> &Path {
        &self.tmp_dir
    }

    pub fn seatbelt_profile(&self) -> &Path {
        &self.seatbelt_profile
    }

    pub fn output_file(&self) -> &Path {
        &self.output_file
    }
}

impl Drop for CommitAiIsolatedEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const ADMITTED_COMMIT_AI_PROVIDERS: &[&str] = &["claude", "codex", "grok"];

fn probe_simple_headless_provider(
    provider_id: &str,
    bin_name: &str,
) -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    let raw_bin = resolve_executable_in_env(bin_name)
        .ok_or_else(|| CommitAiError::BinaryNotFound(bin_name.to_string()))?;
    let canonical_bin = fs::canonicalize(&raw_bin).map_err(|e| CommitAiError::NotMachOBinary {
        path: raw_bin.clone(),
        reason: format!("解析真实路径失败: {e}"),
    })?;
    if !is_executable_file(&canonical_bin) {
        return Err(CommitAiError::BinaryNotFound(format!(
            "{bin_name} (`{}`) 非可执行文件",
            canonical_bin.display()
        )));
    }
    Ok(CommitAiProbeResult {
        provider_id: provider_id.to_string(),
        canonical_bin,
        sandbox_exec_path: PathBuf::new(),
        disabled_features: Vec::new(),
    })
}

fn probe_commit_ai_provider_by_id(
    raw_id: &str,
) -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    let normalized = raw_id.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "claude" => probe_simple_headless_provider("claude", "claude"),
        "codex" => {
            #[cfg(target_os = "macos")]
            {
                probe_codex_four_gates()
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(CommitAiError::UnsupportedPlatform)
            }
        }
        "grok" => probe_simple_headless_provider("grok", "grok"),
        _ => Err(CommitAiError::ProviderRejected {
            provider_id: raw_id.to_string(),
            reason: "仅支持 claude/codex/grok 无头只读隔离 CLI".to_string(),
        }),
    }
}

/// 探测候选列表中满足无头只读隔离准入的 CLI（claude/grok 独立临时目录；codex 保留 macOS 四重门禁与 Seatbelt）
pub fn probe_eligible_commit_ai_provider(
    candidate_providers: &[String],
) -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    let candidates: Vec<&str> = if candidate_providers.is_empty() {
        ADMITTED_COMMIT_AI_PROVIDERS.to_vec()
    } else {
        candidate_providers
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect()
    };
    if candidates.is_empty() {
        return Err(CommitAiError::NoEligibleProvider {
            reasons: vec!["候选 Provider 列表为空".to_string()],
        });
    }

    let mut reasons = Vec::new();
    let mut last_err: Option<CommitAiError> = None;
    let mut seen = Vec::new();
    for raw_id in candidates {
        let normalized = raw_id.to_ascii_lowercase();
        if seen.iter().any(|s| s == &normalized) {
            continue;
        }
        seen.push(normalized);
        if !ADMITTED_COMMIT_AI_PROVIDERS.contains(&raw_id.to_ascii_lowercase().as_str()) {
            reasons.push(format!(
                "{raw_id}: 未通过无头只读隔离准入（仅支持 claude/codex/grok）"
            ));
            continue;
        }
        match probe_commit_ai_provider_by_id(raw_id) {
            Ok(res) => return Ok(res),
            Err(err) => {
                reasons.push(format!("{raw_id}: {err}"));
                last_err = Some(err);
            }
        }
    }

    if let Some(err) = last_err
        && reasons.len() == 1
    {
        return Err(err);
    }
    Err(CommitAiError::NoEligibleProvider { reasons })
}

/// 解析本次调用应尝试的 Provider 顺序：显式配置优先；否则按候选列表或默认 claude/codex/grok 自动选择
fn resolve_commit_ai_candidates(req: &CommitAiRequest) -> Vec<String> {
    let configured = req.provider.trim();
    let raw: Vec<String> = if !configured.is_empty() {
        vec![configured.to_string()]
    } else if req
        .candidate_providers
        .iter()
        .any(|s| !s.trim().is_empty())
    {
        req.candidate_providers
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        ADMITTED_COMMIT_AI_PROVIDERS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    };
    let mut out = Vec::new();
    for id in raw {
        let norm = id.trim().to_ascii_lowercase();
        if norm.is_empty() || out.iter().any(|x: &String| x == &norm) {
            continue;
        }
        out.push(norm);
    }
    out
}

fn command_failure_detail(output: &std::process::Output) -> String {
    let stderr_txt = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout_txt = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !stderr_txt.is_empty() {
        stderr_txt
    } else if !stdout_txt.is_empty() {
        stdout_txt
    } else {
        format!("退出码 {:?}", output.status.code())
    }
}

fn run_claude_commit_ai(
    req: &CommitAiRequest,
    probe: &CommitAiProbeResult,
    prompt: &str,
) -> std::result::Result<String, CommitAiError> {
    let env = CommitAiIsolatedEnv::create_simple()?;
    let mut cmd = Command::new(&probe.canonical_bin);
    cmd.arg("--bare")
        .arg("-p")
        .arg("--no-session-persistence")
        .arg("--tools")
        .arg("")
        .arg("--output-format")
        .arg("text");
    let model = req.model.trim();
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    cmd.arg(prompt);
    cmd.current_dir(env.cwd());
    clear_arbiter_env(&mut cmd);
    cmd.env("TMPDIR", env.tmp_dir());
    let output = run_command_with_timeout(cmd, None, EXEC_TIMEOUT)?;
    if !output.status.success() {
        return Err(CommitAiError::ExecutionFailed {
            detail: command_failure_detail(&output),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_grok_commit_ai(
    req: &CommitAiRequest,
    probe: &CommitAiProbeResult,
    prompt: &str,
) -> std::result::Result<String, CommitAiError> {
    let env = CommitAiIsolatedEnv::create_simple()?;
    let grok_home = env.root().join("grok_home");
    let home_dir = env.root().join("home");
    fs::create_dir_all(&grok_home)
        .and_then(|_| fs::create_dir_all(&home_dir))
        .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("创建 grok 隔离目录失败: {e}")))?;
    fs::write(grok_home.join("config.toml"), b"mcp_servers = {}\n")
        .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("写入 grok 隔离配置失败: {e}")))?;

    let mut cmd = Command::new(&probe.canonical_bin);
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
    let model = req.model.trim();
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }
    cmd.current_dir(env.cwd());
    clear_arbiter_env(&mut cmd);
    cmd.env("GROK_HOME", &grok_home);
    cmd.env("HOME", &home_dir);
    cmd.env("TMPDIR", env.tmp_dir());
    let output = run_command_with_timeout(cmd, None, EXEC_TIMEOUT)?;
    if !output.status.success() {
        return Err(CommitAiError::ExecutionFailed {
            detail: command_failure_detail(&output),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_codex_commit_ai(
    req: &CommitAiRequest,
    probe: &CommitAiProbeResult,
    prompt: &str,
) -> std::result::Result<String, CommitAiError> {
    // 二次 live 校验托管策略（防探测缓存与执行之间新增托管策略）
    check_codex_managed_policies()?;
    let env = CommitAiIsolatedEnv::create(&probe.canonical_bin, &req.repo_dir)?;

    let mut cmd = Command::new(&probe.sandbox_exec_path);
    cmd.arg("-f")
        .arg(env.seatbelt_profile())
        .arg(&probe.canonical_bin)
        .arg("exec")
        .arg("--ephemeral")
        .arg("--skip-git-repo-check")
        .arg("--ignore-rules")
        .arg("--sandbox")
        .arg("read-only")
        .arg("--cd")
        .arg(env.cwd());

    for feat in &probe.disabled_features {
        cmd.arg("--disable").arg(feat);
    }
    let model = req.model.trim();
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }

    cmd.arg("-c")
        .arg("mcp_servers={}")
        .arg("-c")
        .arg("approval_policy=\"never\"")
        .arg("-c")
        .arg("model_reasoning_effort=\"low\"")
        .arg("-o")
        .arg(env.output_file())
        .arg("-");

    cmd.current_dir(env.cwd());
    clear_arbiter_env(&mut cmd);
    cmd.env("CODEX_HOME", env.codex_home());
    cmd.env("TMPDIR", env.tmp_dir());

    let output = run_command_with_timeout(cmd, Some(prompt.as_bytes()), EXEC_TIMEOUT)?;
    if !output.status.success() {
        return Err(CommitAiError::ExecutionFailed {
            detail: command_failure_detail(&output),
        });
    }
    let raw_msg = fs::read_to_string(env.output_file())
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| String::from_utf8_lossy(&output.stdout).into_owned());
    Ok(raw_msg)
}

fn contains_cjk(raw: &str) -> bool {
    raw.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    let mut out: String = trimmed.chars().take(max_chars).collect();
    if trimmed.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn first_cjk_phrase(raw: &str, max_chars: usize) -> Option<String> {
    for line in raw.lines() {
        let candidate = line
            .trim()
            .trim_start_matches(['-', '*', '•', '#', ' '])
            .trim();
        if candidate.is_empty() || !contains_cjk(candidate) {
            continue;
        }
        return Some(truncate_chars(candidate, max_chars));
    }
    let compact = raw.trim().chars().collect::<String>();
    if contains_cjk(&compact) {
        return Some(truncate_chars(&compact, max_chars));
    }
    None
}

fn fallback_chinese_scope(req: &CommitAiRequest) -> String {
    for src in [
        req.stage_title.as_str(),
        req.change_title.as_str(),
        req.repo_name.as_str(),
        req.branch_name.as_str(),
    ] {
        if let Some(phrase) = first_cjk_phrase(src, 14) {
            let cleaned: String = phrase
                .chars()
                .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c) || c.is_ascii_digit())
                .take(12)
                .collect();
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    "交付".to_string()
}

/// 无可用 CLI / 超时 / 执行失败时生成中文化业务域兜底提交说明（不把英文 slug 原样当提交域）
fn build_degraded_commit_output(req: &CommitAiRequest, reason: &str) -> CommitAiOutput {
    let scope = fallback_chinese_scope(req);
    let (ty, desc) = if let Some(bug) = first_cjk_phrase(&req.fixed_bugs_summary, 32) {
        let cleaned = bug
            .trim_start_matches("修复")
            .trim_start_matches("已修复")
            .trim_start_matches('：')
            .trim_start_matches(':')
            .trim()
            .to_string();
        (
            "fix",
            if cleaned.is_empty() {
                format!("修复{}相关问题", scope)
            } else {
                format!("修复{}", cleaned)
            },
        )
    } else if let Some(change) = first_cjk_phrase(&req.change_title, 36) {
        let ty = if req.completed_tasks_summary.trim().is_empty() {
            "chore"
        } else {
            "feat"
        };
        (ty, change)
    } else if let Some(stage) = first_cjk_phrase(&req.stage_title, 30) {
        ("feat", format!("完成{}相关更新", stage))
    } else if let Some(task) = first_cjk_phrase(&req.completed_tasks_summary, 36) {
        ("feat", task)
    } else {
        ("chore", "同步更新相关实现与文档".to_string())
    };
    let desc = truncate_chars(&desc, 40);
    let mut lines = vec![format!("{ty}({scope}): {desc}")];

    let mut details: Vec<String> = Vec::new();
    if let Some(stage) = first_cjk_phrase(&req.stage_title, 36) {
        details.push(format!("- 阶段：{stage}"));
    }
    if let Some(task) = first_cjk_phrase(&req.completed_tasks_summary, 60) {
        details.push(format!("- 已完成任务：{task}"));
    }
    if let Some(bug) = first_cjk_phrase(&req.fixed_bugs_summary, 60) {
        details.push(format!("- 已修复缺陷：{bug}"));
    }
    for detail in details.into_iter().take(3) {
        lines.push(detail);
    }
    let status = if reason.trim().is_empty() {
        "AI 生成不可用，已降级为本地中文业务域兜底提交说明".to_string()
    } else {
        format!("AI 生成不可用（{}），已降级为本地中文业务域兜底提交说明", truncate_chars(reason, 160))
    };
    CommitAiOutput {
        message: lines.join("\n"),
        provider_id: "local-fallback".to_string(),
        canonical_bin: PathBuf::new(),
        degraded: true,
        status_message: status,
    }
}

/// 以无头只读禁工具零 MCP 隔离方式按需生成提交说明；无可用 CLI/超时/失败时降级为中文兜底
pub fn generate_commit_message_with_ai(
    req: &CommitAiRequest,
) -> std::result::Result<CommitAiOutput, CommitAiError> {
    let candidates = resolve_commit_ai_candidates(req);
    let mut failures: Vec<String> = Vec::new();

    for provider_id in candidates {
        let attempt = (|| -> std::result::Result<CommitAiOutput, CommitAiError> {
            // 门禁前置：在构造 Prompt 或传递任何源码 Diff 之前先完成准入探测
            let probe = probe_commit_ai_provider_by_id(&provider_id)?;
            let prompt = build_commit_ai_prompt(req);
            let raw_msg = match probe.provider_id.as_str() {
                "claude" => run_claude_commit_ai(req, &probe, &prompt)?,
                "codex" => run_codex_commit_ai(req, &probe, &prompt)?,
                "grok" => run_grok_commit_ai(req, &probe, &prompt)?,
                other => {
                    return Err(CommitAiError::ProviderRejected {
                        provider_id: other.to_string(),
                        reason: "仅支持 claude/codex/grok 无头只读隔离 CLI".to_string(),
                    });
                }
            };
            let Some(cleaned) = sanitize_ai_commit_message(&raw_msg) else {
                let excerpt: String = raw_msg.trim().chars().take(160).collect();
                return Err(CommitAiError::InvalidOutput {
                    raw_excerpt: excerpt,
                });
            };
            Ok(CommitAiOutput {
                message: cleaned,
                provider_id: probe.provider_id,
                canonical_bin: probe.canonical_bin,
                degraded: false,
                status_message: String::new(),
            })
        })();
        match attempt {
            Ok(output) => return Ok(output),
            Err(err) => failures.push(format!("{provider_id}: {err}")),
        }
    }

    if failures.is_empty() {
        failures.push("未配置或未检测到可用的无头只读 CLI".to_string());
    }
    Ok(build_degraded_commit_output(req, &failures.join("；")))
}

fn sanitize_prompt_context(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    truncate_chars(trimmed, max_chars)
}

/// 构造提交说明生成提示词（包含仓库/分支、阶段与变更中文标题、任务/缺陷摘要、统计摘要与截断 Diff）
pub fn build_commit_ai_prompt(req: &CommitAiRequest) -> String {
    let mut out = String::from(
        "请仅根据以下 Git 变更信息生成一条中文 Git 提交说明，严格遵守：\n\
         1. 首行格式：<type>(<中文业务域范围>): <中文简洁描述>（例如 feat(交付): 接入按需提交说明生成）；\n\
         2. 仅允许标准 Conventional 英文前缀：feat、fix、refactor、perf、docs、style、test、build、ci、chore、revert；\n\
         3. 范围与描述必须使用简洁准确的中文业务域表达，严禁把英文变更 slug 原样当作提交域，首行不超过 72 个字符；\n\
         4. 如变更较多可在首行空一行后附 1~3 条 `- ` 开头的中文要点；\n\
         5. 只输出最终提交说明正文，禁止输出 Markdown 代码块围栏、前后解释或寒暄。\n",
    );

    if !req.repo_name.trim().is_empty() {
        out.push_str(&format!("\n仓库: {}", req.repo_name.trim()));
    }
    if !req.branch_name.trim().is_empty() {
        out.push_str(&format!("\n分支: {}", req.branch_name.trim()));
    }
    let stage_title = sanitize_prompt_context(&req.stage_title, 300);
    if !stage_title.is_empty() {
        out.push_str(&format!("\n当前阶段: {stage_title}"));
    }
    let change_title = sanitize_prompt_context(&req.change_title, 300);
    if !change_title.is_empty() {
        out.push_str(&format!("\n变更中文标题: {change_title}"));
    }
    let completed = sanitize_prompt_context(&req.completed_tasks_summary, 1200);
    if !completed.is_empty() {
        out.push_str(&format!("\n\n近期已完成任务摘要:\n{completed}"));
    }
    let fixed_bugs = sanitize_prompt_context(&req.fixed_bugs_summary, 1200);
    if !fixed_bugs.is_empty() {
        out.push_str(&format!("\n\n已修复缺陷摘要:\n{fixed_bugs}"));
    }
    if let Some(tpl) = req
        .commit_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\n\n提交模板参考:\n{tpl}"));
    }
    if !req.stat_summary.trim().is_empty() {
        out.push_str(&format!("\n\n变更统计:\n{}", req.stat_summary.trim()));
    }
    if !req.diff_excerpt.trim().is_empty() {
        out.push_str(&format!("\n\nDiff 摘要:\n{}", req.diff_excerpt.trim()));
    }
    out
}

/// 剥离 Markdown 围栏与前导废话并校验首行 Conventional 格式
pub fn sanitize_ai_commit_message(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let unfenced = extract_fenced_block_or_strip(trimmed);
    let raw_lines: Vec<&str> = unfenced.lines().collect();

    let mut header_idx = None;
    let mut cleaned_header = String::new();
    for (idx, line) in raw_lines.iter().enumerate() {
        let candidate = line
            .trim()
            .trim_matches('`')
            .trim_matches('"')
            .trim();
        if is_valid_conventional_header(candidate) {
            header_idx = Some(idx);
            cleaned_header = candidate.to_string();
            break;
        }
    }

    let start = header_idx?;
    let mut lines_out = vec![cleaned_header];
    for line in raw_lines.iter().skip(start + 1) {
        let t = line.trim_end();
        if t.trim().starts_with("```") {
            break;
        }
        lines_out.push(t.to_string());
    }

    while lines_out.last().is_some_and(|l| l.trim().is_empty()) {
        lines_out.pop();
    }
    let result = lines_out.join("\n");
    (!result.trim().is_empty()).then_some(result)
}

/// 检查 `codex` 已知系统与 MDM 托管配置路径是否清零（任一存在或不可核验即 Fail-Closed 拒入）
pub fn check_codex_managed_policies() -> std::result::Result<(), CommitAiError> {
    for path in codex_managed_policy_fixed_paths() {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(_) | Err(_) => return Err(CommitAiError::ManagedPolicyPresent { path }),
        }
    }

    for dir in codex_user_managed_pref_dirs() {
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(CommitAiError::ManagedPolicyPresent { path: dir }),
            Ok(_) => {}
        }
        let entries = fs::read_dir(&dir)
            .map_err(|_| CommitAiError::ManagedPolicyPresent { path: dir.clone() })?;
        for entry in entries {
            let entry = entry.map_err(|_| CommitAiError::ManagedPolicyPresent {
                path: dir.clone(),
            })?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("codex") || name.contains("openai") {
                return Err(CommitAiError::ManagedPolicyPresent { path: entry.path() });
            }
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn probe_codex_four_gates() -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    // 门禁 1a：解析并规范化二进制路径，验证真实 Mach-O 与元数据
    let raw_bin = resolve_executable_in_env("codex")
        .ok_or_else(|| CommitAiError::BinaryNotFound("codex".to_string()))?;
    let canonical_bin = fs::canonicalize(&raw_bin).map_err(|e| CommitAiError::NotMachOBinary {
        path: raw_bin.clone(),
        reason: format!("解析真实路径失败: {e}"),
    })?;
    let meta = fs::metadata(&canonical_bin).map_err(|e| CommitAiError::NotMachOBinary {
        path: canonical_bin.clone(),
        reason: format!("读取文件元数据失败: {e}"),
    })?;
    if !meta.is_file() {
        return Err(CommitAiError::NotMachOBinary {
            path: canonical_bin,
            reason: "目标非普通文件".to_string(),
        });
    }
    verify_macho_header(&canonical_bin)?;

    // 门禁 2：托管策略与系统 Hook 路径前置清零核验
    check_codex_managed_policies()?;

    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let cache_key = ProbeCacheKey {
        provider_id: "codex".to_string(),
        canonical_bin_path: canonical_bin.clone(),
        mtime_nanos,
        file_len: meta.len(),
        managed_policy_state: compute_managed_policy_state(),
    };

    if let Ok(guard) = probe_cache().lock()
        && let Some(cached) = guard.get(&cache_key)
    {
        return cached.clone();
    }

    let result = (|| {
        // 门禁 1b：官方 codesign 严格验签
        verify_codex_codesign(&canonical_bin)?;
        // 门禁 3：Seatbelt 只读禁子进程沙箱内全量能力探测
        probe_codex_in_seatbelt(&canonical_bin)
    })();

    let should_cache = !matches!(result, Err(CommitAiError::Timeout { .. }));
    if should_cache && let Ok(mut guard) = probe_cache().lock() {
        guard.insert(cache_key, result.clone());
    }
    result
}

#[cfg(target_os = "macos")]
fn verify_macho_header(path: &Path) -> std::result::Result<(), CommitAiError> {
    let mut file = fs::File::open(path).map_err(|e| CommitAiError::NotMachOBinary {
        path: path.to_path_buf(),
        reason: format!("无法打开二进制: {e}"),
    })?;
    let mut buf = [0u8; 8];
    let n = file.read(&mut buf).map_err(|e| CommitAiError::NotMachOBinary {
        path: path.to_path_buf(),
        reason: format!("读取文件头失败: {e}"),
    })?;
    if n >= 2 && &buf[..2] == b"#!" {
        return Err(CommitAiError::NotMachOBinary {
            path: path.to_path_buf(),
            reason: "拒绝 #! 脚本包装器".to_string(),
        });
    }
    if n < 4 {
        return Err(CommitAiError::NotMachOBinary {
            path: path.to_path_buf(),
            reason: "文件长度不足以包含 Mach-O 魔数".to_string(),
        });
    }
    let magic = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let is_thin_macho = matches!(
        magic,
        0xFEED_FACE | 0xCEFA_EDFE | 0xFEED_FACF | 0xCFFA_EDFE | 0xBEBA_FECA | 0xBFBA_FECA | 0xCAFE_BABF
    );
    let is_fat_macho = if magic == 0xCAFE_BABE && n >= 8 {
        let nfat = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        (1..=32).contains(&nfat)
    } else {
        false
    };
    if !is_thin_macho && !is_fat_macho {
        return Err(CommitAiError::NotMachOBinary {
            path: path.to_path_buf(),
            reason: format!("魔数 0x{magic:08X} 非原生 Mach-O"),
        });
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_codex_codesign(canonical_bin: &Path) -> std::result::Result<(), CommitAiError> {
    let mut verify_cmd = Command::new(CODESIGN_PATH);
    verify_cmd.args(["--verify", "--strict"]).arg(canonical_bin);
    let verify_out = run_command_with_timeout(verify_cmd, None, PROBE_TIMEOUT).map_err(|e| {
        CommitAiError::CodesignVerificationFailed {
            path: canonical_bin.to_path_buf(),
            detail: e.to_string(),
        }
    })?;
    if !verify_out.status.success() {
        let detail = String::from_utf8_lossy(&verify_out.stderr).trim().to_string();
        return Err(CommitAiError::CodesignVerificationFailed {
            path: canonical_bin.to_path_buf(),
            detail: if detail.is_empty() {
                "codesign --verify --strict 失败".to_string()
            } else {
                detail
            },
        });
    }

    let mut info_cmd = Command::new(CODESIGN_PATH);
    info_cmd.arg("-dvv").arg(canonical_bin);
    let info_out = run_command_with_timeout(info_cmd, None, PROBE_TIMEOUT).map_err(|e| {
        CommitAiError::CodesignVerificationFailed {
            path: canonical_bin.to_path_buf(),
            detail: e.to_string(),
        }
    })?;
    if !info_out.status.success() {
        let detail = String::from_utf8_lossy(&info_out.stderr).trim().to_string();
        return Err(CommitAiError::CodesignVerificationFailed {
            path: canonical_bin.to_path_buf(),
            detail: if detail.is_empty() {
                "codesign -dvv 失败".to_string()
            } else {
                detail
            },
        });
    }

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&info_out.stdout),
        String::from_utf8_lossy(&info_out.stderr)
    );
    let mut has_identifier = false;
    let mut has_team_id = false;
    let mut has_authority = false;

    for line in combined.lines().map(str::trim) {
        if line == format!("Identifier={CODEX_EXPECTED_IDENTIFIER}") {
            has_identifier = true;
        } else if line == format!("TeamIdentifier={CODEX_EXPECTED_TEAM_ID}") {
            has_team_id = true;
        } else if let Some(auth) = line.strip_prefix("Authority=")
            && auth.starts_with(CODEX_EXPECTED_AUTHORITY_PREFIX)
        {
            has_authority = true;
        } else if line == "Signature=adhoc" {
            return Err(CommitAiError::CodesignVerificationFailed {
                path: canonical_bin.to_path_buf(),
                detail: "拒绝 ad-hoc 自签名二进制".to_string(),
            });
        }
    }

    if !has_identifier || !has_team_id || !has_authority {
        return Err(CommitAiError::CodesignVerificationFailed {
            path: canonical_bin.to_path_buf(),
            detail: format!(
                "签名身份不匹配 (identifier={has_identifier}, team={has_team_id}, authority={has_authority})"
            ),
        });
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn probe_codex_in_seatbelt(
    canonical_bin: &Path,
) -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    let sandbox_exec = PathBuf::from(SANDBOX_EXEC_PATH);
    if !is_executable_file(&sandbox_exec) {
        return Err(CommitAiError::SandboxExecUnavailable(format!(
            "{SANDBOX_EXEC_PATH} 不存在或不可执行"
        )));
    }

    let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_probe_dir = std::env::temp_dir().join(format!(
        "arbiter-commit-ai-probe-{}-{}",
        std::process::id(),
        seq
    ));
    fs::create_dir_all(&raw_probe_dir).map_err(|e| CommitAiError::CapabilityProbeFailed {
        detail: format!("创建探测临时目录失败: {e}"),
    })?;
    let probe_dir = fs::canonicalize(&raw_probe_dir).unwrap_or(raw_probe_dir);
    let _cleanup = TempDirCleanup(probe_dir.clone());

    let probe_cwd = probe_dir.join("cwd");
    let probe_codex_home = probe_dir.join("codex_home");
    fs::create_dir_all(&probe_cwd)
        .and_then(|_| fs::create_dir_all(&probe_codex_home))
        .map_err(|e| CommitAiError::CapabilityProbeFailed {
            detail: format!("初始化探测空目录失败: {e}"),
        })?;

    let probe_sb = probe_dir.join("probe.sb");
    let sb_profile = build_probe_seatbelt_profile(canonical_bin);
    fs::write(&probe_sb, sb_profile).map_err(|e| CommitAiError::CapabilityProbeFailed {
        detail: format!("写入探测 Seatbelt 策略失败: {e}"),
    })?;

    // 1. 探测 `codex exec --help`
    let mut help_cmd = Command::new(&sandbox_exec);
    help_cmd
        .arg("-f")
        .arg(&probe_sb)
        .arg(canonical_bin)
        .args(["exec", "--help"])
        .current_dir(&probe_cwd);
    clear_arbiter_env(&mut help_cmd);
    help_cmd.env("CODEX_HOME", &probe_codex_home);

    let help_out = run_command_with_timeout(help_cmd, None, PROBE_TIMEOUT)?;
    if !help_out.status.success() {
        let err = String::from_utf8_lossy(&help_out.stderr).trim().to_string();
        return Err(CommitAiError::CapabilityProbeFailed {
            detail: format!("沙箱内 codex exec --help 失败: {err}"),
        });
    }
    let help_text = String::from_utf8_lossy(&help_out.stdout);
    for flag in REQUIRED_EXEC_HELP_FLAGS {
        if !help_text.contains(flag) {
            return Err(CommitAiError::CapabilityProbeFailed {
                detail: format!("codex exec --help 缺少必要参数 `{flag}`"),
            });
        }
    }

    // 2. 探测 `codex features list`
    let mut feat_cmd = Command::new(&sandbox_exec);
    feat_cmd
        .arg("-f")
        .arg(&probe_sb)
        .arg(canonical_bin)
        .args(["features", "list"])
        .current_dir(&probe_cwd);
    clear_arbiter_env(&mut feat_cmd);
    feat_cmd.env("CODEX_HOME", &probe_codex_home);

    let feat_out = run_command_with_timeout(feat_cmd, None, PROBE_TIMEOUT)?;
    if !feat_out.status.success() {
        let err = String::from_utf8_lossy(&feat_out.stderr).trim().to_string();
        return Err(CommitAiError::CapabilityProbeFailed {
            detail: format!("沙箱内 codex features list 失败: {err}"),
        });
    }
    let feat_text = String::from_utf8_lossy(&feat_out.stdout);
    let features = parse_codex_features_list(&feat_text);

    let mut disabled_features = Vec::new();
    for &req_feat in REQUIRED_DISABLED_FEATURES {
        let Some(is_active) = features.get(req_feat) else {
            return Err(CommitAiError::CapabilityProbeFailed {
                detail: format!("codex features list 未检出必要特性 `{req_feat}`"),
            });
        };
        if !*is_active {
            return Err(CommitAiError::CapabilityProbeFailed {
                detail: format!("codex 特性 `{req_feat}` 处于 removed 状态，无法确认安全禁用"),
            });
        }
        disabled_features.push(req_feat.to_string());
    }
    if features.get("remote_plugin").copied() == Some(true) {
        disabled_features.push("remote_plugin".to_string());
    }

    Ok(CommitAiProbeResult {
        provider_id: "codex".to_string(),
        canonical_bin: canonical_bin.to_path_buf(),
        sandbox_exec_path: sandbox_exec,
        disabled_features,
    })
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn parse_codex_features_list(raw: &str) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    for line in raw.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let name = tokens[0];
        let stage_tokens = &tokens[1..tokens.len() - 1];
        let is_removed = stage_tokens
            .iter()
            .any(|t| t.eq_ignore_ascii_case("removed"));
        map.insert(name.to_string(), !is_removed);
    }
    map
}

fn codex_managed_policy_fixed_paths() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/etc/codex"),
        PathBuf::from("/Library/Application Support/Codex"),
        PathBuf::from("/Library/Managed Preferences/com.openai.codex.plist"),
    ];
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        paths.push(
            PathBuf::from(home)
                .join("Library")
                .join("Managed Preferences")
                .join("com.openai.codex.plist"),
        );
    }
    if let Some(user) = std::env::var_os("USER")
        .or_else(|| std::env::var_os("LOGNAME"))
        .filter(|v| !v.is_empty())
    {
        paths.push(
            PathBuf::from("/Library/Managed Preferences")
                .join(user)
                .join("com.openai.codex.plist"),
        );
    }
    paths
}

fn codex_user_managed_pref_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        dirs.push(
            PathBuf::from(home)
                .join("Library")
                .join("Managed Preferences"),
        );
    }
    if let Some(user) = std::env::var_os("USER")
        .or_else(|| std::env::var_os("LOGNAME"))
        .filter(|v| !v.is_empty())
    {
        dirs.push(PathBuf::from("/Library/Managed Preferences").join(user));
    }
    dirs
}

fn compute_managed_policy_state() -> String {
    let mut hasher = Sha256::new();
    for path in codex_managed_policy_fixed_paths() {
        hasher.update(path.to_string_lossy().as_bytes());
        match fs::symlink_metadata(&path) {
            Ok(m) => {
                hasher.update(b":present:");
                hasher.update(m.len().to_le_bytes());
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                hasher.update(mtime.to_le_bytes());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                hasher.update(b":absent:");
            }
            Err(_) => {
                hasher.update(b":unreadable:");
            }
        }
    }
    for dir in codex_user_managed_pref_dirs() {
        hasher.update(dir.to_string_lossy().as_bytes());
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    let lower = n.to_ascii_lowercase();
                    lower.contains("codex") || lower.contains("openai")
                })
                .collect();
            names.sort();
            for n in names {
                hasher.update(b":hit:");
                hasher.update(n.as_bytes());
            }
        } else {
            hasher.update(b":no_dir:");
        }
    }
    format!("{:x}", hasher.finalize())
}

fn copy_codex_auth_only(isolated_codex_home: &Path) -> std::result::Result<(), CommitAiError> {
    let orig_codex_home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".codex"))
        });
    let Some(orig_home) = orig_codex_home else {
        return Ok(());
    };
    let src_auth = orig_home.join("auth.json");
    if !src_auth.is_file() {
        return Ok(());
    }
    let dst_auth = isolated_codex_home.join("auth.json");
    let bytes = fs::read(&src_auth)
        .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("读取 auth.json 失败: {e}")))?;
    fs::write(&dst_auth, bytes)
        .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("写入隔离 auth.json 失败: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dst_auth, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// 写入隔离 CODEX_HOME 的最小白名单配置：清零 mcp_servers，仅保留 model_provider 与 [model_providers.*]
fn write_isolated_codex_config(
    isolated_codex_home: &Path,
) -> std::result::Result<(), CommitAiError> {
    let mut doc = toml_edit::DocumentMut::new();
    doc["mcp_servers"] = toml_edit::Item::Value(toml_edit::Value::InlineTable(
        toml_edit::InlineTable::new(),
    ));
    let orig_codex_home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".codex"))
        });
    if let Some(orig_home) = orig_codex_home
        && let Ok(src) = fs::read_to_string(orig_home.join("config.toml"))
        && let Ok(orig) = src.parse::<toml_edit::DocumentMut>()
    {
        if let Some(mp) = orig.get("model_provider") {
            doc["model_provider"] = mp.clone();
        }
        if let Some(providers) = orig.get("model_providers") {
            doc["model_providers"] = providers.clone();
        }
    }
    let dst = isolated_codex_home.join("config.toml");
    fs::write(&dst, doc.to_string())
        .map_err(|e| CommitAiError::IsolatedEnvFailed(format!("写入隔离 codex config.toml 失败: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn build_probe_seatbelt_profile(canonical_bin: &Path) -> String {
    let bin_esc = escape_sb_string(&canonical_bin.to_string_lossy());
    let mut deny_reads = vec![
        "    (subpath \"/etc/codex\")".to_string(),
        "    (subpath \"/Library/Application Support/Codex\")".to_string(),
        "    (subpath \"/Library/Managed Preferences\")".to_string(),
    ];
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let user_mp = PathBuf::from(home)
            .join("Library")
            .join("Managed Preferences");
        let esc = escape_sb_string(&user_mp.to_string_lossy());
        deny_reads.push(format!("    (subpath \"{esc}\")"));
    }
    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-write*)\n\
         (allow file-write*\n\
             (literal \"/dev/null\"))\n\
         (deny process-exec*)\n\
         (allow process-exec\n\
             (literal \"{bin_esc}\"))\n\
         (deny file-read*\n\
         {})\n",
        deny_reads.join("\n")
    )
}

fn build_exec_seatbelt_profile(
    canonical_root: &Path,
    canonical_bin: &Path,
    repo_dir: &Path,
) -> String {
    let root_esc = escape_sb_string(&canonical_root.to_string_lossy());
    let bin_esc = escape_sb_string(&canonical_bin.to_string_lossy());

    let mut deny_reads = vec![
        "    (subpath \"/etc/codex\")".to_string(),
        "    (subpath \"/Library/Application Support/Codex\")".to_string(),
        "    (subpath \"/Library/Managed Preferences\")".to_string(),
    ];
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let user_mp = PathBuf::from(home)
            .join("Library")
            .join("Managed Preferences");
        let esc = escape_sb_string(&user_mp.to_string_lossy());
        deny_reads.push(format!("    (subpath \"{esc}\")"));
    }
    if !repo_dir.as_os_str().is_empty() {
        let canonical_repo = fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
        let repo_esc = escape_sb_string(&canonical_repo.to_string_lossy());
        deny_reads.push(format!("    (subpath \"{repo_esc}\")"));
        if canonical_repo != repo_dir && repo_dir.is_absolute() {
            let raw_esc = escape_sb_string(&repo_dir.to_string_lossy());
            deny_reads.push(format!("    (subpath \"{raw_esc}\")"));
        }
    }

    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-write*)\n\
         (allow file-write*\n\
             (subpath \"{root_esc}\")\n\
             (literal \"/dev/null\"))\n\
         (deny process-exec*)\n\
         (allow process-exec\n\
             (literal \"{bin_esc}\"))\n\
         (deny file-read*\n\
         {})\n",
        deny_reads.join("\n")
    )
}

fn escape_sb_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn clear_arbiter_env(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("ARBITER_") {
            cmd.env_remove(key);
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn run_command_with_timeout(
    mut cmd: Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> std::result::Result<std::process::Output, CommitAiError> {
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| CommitAiError::ExecutionFailed {
            detail: format!("启动子进程失败: {e}"),
        })?;

    let stdin_handle = if let Some(bytes) = stdin_bytes {
        let payload = bytes.to_vec();
        child.stdin.take().map(|mut stdin| {
            std::thread::spawn(move || {
                let _ = stdin.write_all(&payload);
                let _ = stdin.flush();
            })
        })
    } else {
        None
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdin_handle {
                        let _ = h.join();
                    }
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(CommitAiError::Timeout {
                        timeout_secs: timeout.as_secs().max(1),
                    });
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CommitAiError::ExecutionFailed {
                    detail: format!("等待子进程状态失败: {e}"),
                });
            }
        }
    };

    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn extract_fenced_block_or_strip(text: &str) -> String {
    if let Some(start) = text.find("```") {
        let after_open = &text[start + 3..];
        let body_start = after_open.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after_open[body_start..];
        if let Some(end) = body.find("```") {
            return body[..end].trim().to_string();
        }
        return body.trim().to_string();
    }
    text.to_string()
}

fn is_valid_conventional_header(line: &str) -> bool {
    const ALLOWED_TYPES: &[&str] = &[
        "feat", "fix", "refactor", "perf", "docs", "style", "test", "build", "ci", "chore",
        "revert",
    ];
    let Some((prefix, subject)) = line.split_once(':') else {
        return false;
    };
    if !subject.starts_with(' ') || subject.trim().is_empty() {
        return false;
    }
    let prefix = prefix.strip_suffix('!').unwrap_or(prefix);
    let ty = if let Some((ty_part, rest)) = prefix.split_once('(') {
        let Some(scope) = rest.strip_suffix(')') else {
            return false;
        };
        if scope.trim().is_empty() || scope.contains(['(', ')', '\n', '\r']) {
            return false;
        }
        ty_part
    } else {
        prefix
    };
    ALLOWED_TYPES.contains(&ty)
}
