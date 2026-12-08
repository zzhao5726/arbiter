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
    /// 可选候选 Provider ID 列表（为空时默认仅检验 `codex`；非 `codex` 一律 Fail-Closed 拒入）
    pub candidate_providers: Vec<String>,
}

/// 通过四重门禁与隔离生成产出的提交说明
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAiOutput {
    pub message: String,
    pub provider_id: String,
    pub canonical_bin: PathBuf,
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

/// 探测候选列表中满足四重 Fail-Closed 强隔离门禁的 CLI（当前仅准入 macOS 官方签名 `codex`）
pub fn probe_eligible_commit_ai_provider(
    candidate_providers: &[String],
) -> std::result::Result<CommitAiProbeResult, CommitAiError> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = candidate_providers;
        return Err(CommitAiError::UnsupportedPlatform);
    }

    #[cfg(target_os = "macos")]
    {
        let candidates: Vec<&str> = if candidate_providers.is_empty() {
            vec!["codex"]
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
        let mut last_codex_err: Option<CommitAiError> = None;

        for raw_id in candidates {
            let normalized = raw_id.to_ascii_lowercase();
            if normalized != "codex" {
                reasons.push(format!(
                    "{raw_id}: 未通过四重强隔离门禁（仅准入 macOS 官方签名 codex）"
                ));
                continue;
            }
            match probe_codex_four_gates() {
                Ok(res) => return Ok(res),
                Err(err) => {
                    reasons.push(format!("codex: {err}"));
                    last_codex_err = Some(err);
                }
            }
        }

        if let Some(err) = last_codex_err
            && reasons.len() == 1
        {
            return Err(err);
        }
        Err(CommitAiError::NoEligibleProvider { reasons })
    }
}

/// 在四重 Fail-Closed 门禁与 Seatbelt 强隔离沙箱下按需生成提交说明
pub fn generate_commit_message_with_ai(
    req: &CommitAiRequest,
) -> std::result::Result<CommitAiOutput, CommitAiError> {
    // 门禁前置：在构造 Prompt 或传递任何源码 Diff 之前先完成四重 Fail-Closed 准入探测
    let probe = probe_eligible_commit_ai_provider(&req.candidate_providers)?;

    // 二次 live 校验托管策略（防探测缓存与执行之间新增托管策略）
    check_codex_managed_policies()?;

    let env = CommitAiIsolatedEnv::create(&probe.canonical_bin, &req.repo_dir)?;
    let prompt = build_commit_ai_prompt(req);

    let mut cmd = Command::new(&probe.sandbox_exec_path);
    cmd.arg("-f")
        .arg(env.seatbelt_profile())
        .arg(&probe.canonical_bin)
        .arg("exec")
        .arg("--ephemeral")
        .arg("--skip-git-repo-check")
        .arg("--ignore-user-config")
        .arg("--ignore-rules")
        .arg("-s")
        .arg("read-only")
        .arg("-C")
        .arg(env.cwd());

    for feat in &probe.disabled_features {
        cmd.arg("--disable").arg(feat);
    }

    cmd.arg("-c")
        .arg("mcp_servers={}")
        .arg("-c")
        .arg("approval_policy=\"never\"")
        .arg("-o")
        .arg(env.output_file())
        .arg("-");

    cmd.current_dir(env.cwd());
    clear_arbiter_env(&mut cmd);
    cmd.env("CODEX_HOME", env.codex_home());
    cmd.env("TMPDIR", env.tmp_dir());

    let output = run_command_with_timeout(cmd, Some(prompt.as_bytes()), EXEC_TIMEOUT)?;
    if !output.status.success() {
        let stderr_txt = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout_txt = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr_txt.is_empty() {
            stderr_txt
        } else if !stdout_txt.is_empty() {
            stdout_txt
        } else {
            format!("退出码 {:?}", output.status.code())
        };
        return Err(CommitAiError::ExecutionFailed { detail });
    }

    let raw_msg = fs::read_to_string(env.output_file())
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| String::from_utf8_lossy(&output.stdout).into_owned());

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
    })
}

/// 构造提交说明生成提示词（包含仓库名、分支名、可选模板、统计摘要与截断 Diff）
pub fn build_commit_ai_prompt(req: &CommitAiRequest) -> String {
    let mut out = String::from(
        "请仅根据以下 Git 变更信息生成一条中文 Git 提交说明，严格遵守：\n\
         1. 首行格式：<type>(<中文范围>): <中文简洁描述>（例如 feat(交付): 接入按需提交说明生成）；\n\
         2. 仅允许标准 Conventional 英文前缀：feat、fix、refactor、perf、docs、style、test、build、ci、chore、revert；\n\
         3. 范围与描述必须使用简洁准确的中文，首行不超过 72 个字符；\n\
         4. 如变更较多可在首行空一行后附 1~3 条 `- ` 开头的中文要点；\n\
         5. 只输出最终提交说明正文，禁止输出 Markdown 代码块围栏、前后解释或寒暄。\n",
    );

    if !req.repo_name.trim().is_empty() {
        out.push_str(&format!("\n仓库: {}", req.repo_name.trim()));
    }
    if !req.branch_name.trim().is_empty() {
        out.push_str(&format!("\n分支: {}", req.branch_name.trim()));
    }
    if let Some(tpl) = req
        .commit_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\n提交模板参考:\n{tpl}"));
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
