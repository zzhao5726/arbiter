//! 原生会话标题的隔离无头提炼与三元组缓存。
//! 只接收原标题和首句，不碰 Diff、会话全文或仓库代码。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CACHE_FILE: &str = "session-title-ai-cache.json";
const TIMEOUT: Duration = Duration::from_secs(15);
const SNIPPET_CHARS: usize = 400;
/// 提炼标题长度下限（字符数，含英文专名与数字）。
const TITLE_MIN_CHARS: usize = 2;
/// 提炼标题长度上限（字符数，含英文专名与数字）。
const TITLE_MAX_CHARS: usize = 10;
/// 提炼规则版本号；低版本失败退避记录自动失效并归零失败计数。
const TITLE_AI_RULE_VERSION: u32 = 2;
/// 自动选择与设置页合格列表的固定顺序。hermes、opencode、agy、cursor-agent、shell 及其他 id 不在此列。
const ADMITTED: &[&str] = &["claude", "codex", "grok"];
const ZERO_MCP_TOML: &[u8] = b"mcp_servers = {}\n";

/// 标题提炼开关。`provider_id` 为空时取 [`eligible_title_ai_providers`] 的第一个。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeTitleAiConfig {
    pub enabled: bool,
    pub provider_id: String,
    pub model: String,
}

/// 提炼输入。只有原标题和首句，首句在入口截断到 400 字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTitleAiRequest {
    pub raw_title: String,
    pub first_user_snippet: String,
}

/// 提炼结果。没有可用短标题时 `refined_title` 为空，调用方保留本地标题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTitleAiResult {
    pub refined_title: Option<String>,
    pub provider_used: String,
    pub model_used: String,
    pub updated_at_unix: Option<u64>,
    pub from_cache: bool,
}

impl NativeTitleAiResult {
    fn skipped() -> Self {
        Self {
            refined_title: None,
            provider_used: String::new(),
            model_used: String::new(),
            updated_at_unix: None,
            from_cache: false,
        }
    }
}

/// `<arbiter_home>/session-title-ai-cache.json` 的文档。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeTitleAiCache {
    #[serde(default)]
    pub entries: Vec<NativeTitleAiCacheEntry>,
}

/// 三元组 `(provider_id, session_id, source_fingerprint)` 对应的一条缓存。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeTitleAiCacheEntry {
    pub provider_id: String,
    pub session_id: String,
    pub source_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refined_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_unix: Option<u64>,
    #[serde(default)]
    pub failure_count: u32,
    #[serde(default)]
    pub next_retry_after_unix: u64,
    /// 规则版本号（当前写入 `TITLE_AI_RULE_VERSION`；存量缺失时反序列化为 `0`）。
    #[serde(default)]
    pub rule_version: u32,
}

/// 已安装且能按该提供方的隔离契约启动时返回 true。不启动子进程。
pub fn supports_isolated_headless_title_ai(provider_id: &str) -> bool {
    let id = provider_id.trim();
    if admitted_executable(id).is_none() {
        return false;
    }
    match id {
        "claude" => true,
        "codex" => CodexRun::prepare().is_ok(),
        "grok" => GrokRun::prepare().is_ok(),
        _ => false,
    }
}

/// 已安装且通过准入的非 shell 提供方，顺序固定为 claude、codex、grok。
pub fn eligible_title_ai_providers() -> Vec<String> {
    ADMITTED
        .iter()
        .filter(|id| supports_isolated_headless_title_ai(id))
        .map(|id| (*id).to_string())
        .collect()
}

/// 查缓存、按准入隔离调用，并在成功或失败后原子更新缓存。
/// `session_provider_id` 是会话所属提供方，用来组成缓存主键，不是实际跑提炼的 CLI。
pub fn refine_native_session_title(
    config: &NativeTitleAiConfig,
    session_provider_id: &str,
    session_id: &str,
    request: &NativeTitleAiRequest,
) -> NativeTitleAiResult {
    if !config.enabled {
        return NativeTitleAiResult::skipped();
    }
    let session_provider_id = session_provider_id.trim();
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return NativeTitleAiResult::skipped();
    }
    let (raw_title, snippet) = usable_title_input(&request.raw_title, &request.first_user_snippet);
    if raw_title.is_empty() && snippet.is_empty() {
        return NativeTitleAiResult::skipped();
    }

    let Some(ai_provider) = select_ai_provider(config) else {
        return NativeTitleAiResult::skipped();
    };
    let Some(bin) = admitted_executable(&ai_provider) else {
        return NativeTitleAiResult::skipped();
    };

    let fingerprint = source_fingerprint(&raw_title, &snippet);
    match lookup_cache(session_provider_id, session_id, &fingerprint) {
        CacheHit::Fresh(hit) => return hit,
        CacheHit::Cooling => return NativeTitleAiResult::skipped(),
        CacheHit::Miss => {}
    }

    let model = config.model.trim();
    let prompt = build_prompt(&raw_title, &snippet);
    let ran = match ai_provider.as_str() {
        "claude" => run_claude(&bin, &prompt, model),
        "codex" => run_codex(&bin, &prompt, model),
        "grok" => run_grok(&bin, &prompt, model),
        _ => return NativeTitleAiResult::skipped(),
    };

    match ran {
        Err(RunError::Isolate) => NativeTitleAiResult::skipped(),
        Err(RunError::Cancelled) => NativeTitleAiResult::skipped(),
        Err(RunError::Failed) | Err(RunError::TimedOut) => {
            record_failure(session_provider_id, session_id, &fingerprint);
            NativeTitleAiResult::skipped()
        }
        Ok(raw_out) => match accept_title(&raw_out) {
            Some(title) => {
                let now = now_unix();
                record_success(
                    session_provider_id,
                    session_id,
                    &fingerprint,
                    &title,
                    &ai_provider,
                    model,
                    now,
                );
                NativeTitleAiResult {
                    refined_title: Some(title),
                    provider_used: ai_provider,
                    model_used: model.to_string(),
                    updated_at_unix: Some(now),
                    from_cache: false,
                }
            }
            None => {
                record_failure(session_provider_id, session_id, &fingerprint);
                NativeTitleAiResult::skipped()
            }
        },
    }
}

fn select_ai_provider(config: &NativeTitleAiConfig) -> Option<String> {
    let wanted = config.provider_id.trim();
    if wanted.is_empty() {
        return ADMITTED
            .iter()
            .find(|id| supports_isolated_headless_title_ai(id))
            .map(|id| (*id).to_string());
    }
    let wanted = wanted.to_ascii_lowercase();
    supports_isolated_headless_title_ai(&wanted).then_some(wanted)
}

fn admitted_executable(provider_id: &str) -> Option<PathBuf> {
    let id = provider_id.trim();
    if !ADMITTED.contains(&id) {
        return None;
    }
    let path = if let Some(provider) = load_cli_provider(id) {
        if !presents_as_cli(Path::new(&provider.bin), id) || names_foreign_cli(Path::new(&provider.bin), id) {
            return None;
        }
        crate::provider::check_provider_installed(&provider)?
    } else {
        crate::provider::resolve_executable_in_env(id)?
    };
    cli_identity_ok(&path, id).then_some(path)
}

fn load_cli_provider(id: &str) -> Option<crate::provider::CliProvider> {
    let dir = arbiter_workspace::arbiter_home().join("providers");
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("toml") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(provider) = toml::from_str::<crate::provider::CliProvider>(&raw) else {
            continue;
        };
        if provider.id == id {
            return Some(provider);
        }
    }
    None
}

fn ensure_cli(bin: &Path, id: &str) -> Result<(), RunError> {
    if cli_identity_ok(bin, id) {
        Ok(())
    } else {
        Err(RunError::Isolate)
    }
}

pub(crate) fn cli_identity_ok(path: &Path, id: &str) -> bool {
    if names_foreign_cli(path, id) {
        return false;
    }
    let Ok(canon) = fs::canonicalize(path) else {
        return false;
    };
    if names_foreign_cli(&canon, id) {
        return false;
    }
    presents_as_cli(path, id) || presents_as_cli(&canon, id)
}

fn presents_as_cli(path: &Path, id: &str) -> bool {
    let Some(name) = file_stem(path) else {
        return false;
    };
    if name == id || name.starts_with(&format!("{id}-")) || name.starts_with(&format!("{id}_")) {
        return true;
    }
    looks_like_version(name) && path.components().any(|component| component.as_os_str().to_str() == Some(id))
}

fn file_stem(path: &Path) -> Option<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.strip_suffix(".exe").unwrap_or(name))
}

fn looks_like_version(name: &str) -> bool {
    let mut digit = false;
    for ch in name.chars() {
        if ch.is_ascii_digit() {
            digit = true;
            continue;
        }
        if ch == '.' || ch == '-' || ch == '_' {
            continue;
        }
        return false;
    }
    digit
}

fn names_foreign_cli(path: &Path, id: &str) -> bool {
    let mut names = Vec::new();
    if let Some(name) = file_stem(path) {
        names.push(name.to_string());
    }
    for component in path.components() {
        if let Some(name) = component.as_os_str().to_str() {
            names.push(name.to_string());
        }
    }
    names.into_iter().any(|name| foreign_cli_name(&name, id))
}

fn foreign_cli_name(name: &str, id: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name == id || name.starts_with(&format!("{id}-")) || name.starts_with(&format!("{id}_")) {
        return false;
    }
    for other in ["hermes", "opencode", "agy", "cursor-agent", "claude", "codex", "grok"] {
        if other == id {
            continue;
        }
        if name == other || name.starts_with(&format!("{other}-")) || name.starts_with(&format!("{other}_")) {
            return true;
        }
    }
    false
}

fn build_prompt(raw_title: &str, snippet: &str) -> String {
    format!(
        "只输出一行简体中文会话标题。长度必须是 4 到 10 个字（包含英文专名与数字；总字符数严禁超过 10 字），至少包含 2 个汉字。\
可以保留 Cursor、OpenSpec、Java VM、OpenAI Hook 这类专名。不要解释，不要 Markdown，不要代码，不要首尾引号或标点。\n\
原标题：{raw_title}\n\
用户首句：{snippet}\n"
    )
}

fn run_claude(bin: &Path, prompt: &str, model: &str) -> Result<String, RunError> {
    ensure_cli(bin, "claude")?;
    let root = TempRoot::create("claude").map_err(|_| RunError::Isolate)?;
    let cwd = root.path.join("cwd");
    fs::create_dir_all(&cwd).map_err(|_| RunError::Isolate)?;

    let mut cmd = Command::new(bin);
    cmd.current_dir(&cwd)
        .arg("--bare")
        .arg("-p")
        .arg("--no-session-persistence")
        .arg("--tools")
        .arg("")
        .arg("--output-format")
        .arg("text");
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    cmd.arg(prompt);
    let output = run_timed(cmd, None, TIMEOUT, None)?;
    if !output.status.success() {
        return Err(RunError::Failed);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_codex(bin: &Path, prompt: &str, model: &str) -> Result<String, RunError> {
    ensure_cli(bin, "codex")?;
    let env = CodexRun::prepare().map_err(|_| RunError::Isolate)?;
    let mut cmd = Command::new(bin);
    cmd.current_dir(&env.cwd)
        .env("CODEX_HOME", &env.codex_home)
        .arg("exec")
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
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }
    cmd.arg("-");
    let output = run_timed(cmd, Some(prompt.as_bytes().to_vec()), TIMEOUT, None)?;
    if !output.status.success() {
        return Err(RunError::Failed);
    }
    let from_file = fs::read_to_string(&env.output_file).unwrap_or_default();
    if !from_file.trim().is_empty() {
        return Ok(from_file);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_grok(bin: &Path, prompt: &str, model: &str) -> Result<String, RunError> {
    ensure_cli(bin, "grok")?;
    let env = GrokRun::prepare().map_err(|_| RunError::Isolate)?;
    let mut cmd = Command::new(bin);
    cmd.current_dir(&env.cwd)
        .env("GROK_HOME", &env.grok_home)
        .env("HOME", &env.home)
        .arg("-p")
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
    if !model.is_empty() {
        cmd.arg("-m").arg(model);
    }
    let output = run_timed(cmd, None, TIMEOUT, None)?;
    if !output.status.success() {
        return Err(RunError::Failed);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) enum RunError {
    Isolate,
    Failed,
    Cancelled,
    TimedOut,
}

pub(crate) fn run_timed(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<std::process::Output, RunError> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|_| RunError::Failed)?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let stdout_rx = child.stdout.take().map(spawn_pipe_reader);
    let stderr_rx = child.stderr.take().map(spawn_pipe_reader);
    let deadline = Instant::now() + timeout;
    let mut out_buf = None;
    let mut err_buf = None;
    let mut status = None;
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            kill_child(&mut child);
            reap_child(&mut child);
            return Err(RunError::Cancelled);
        }
        if Instant::now() >= deadline {
            kill_child(&mut child);
            reap_child(&mut child);
            return Err(RunError::TimedOut);
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(next)) => status = Some(next),
                Ok(None) => {}
                Err(_) => {
                    kill_child(&mut child);
                    reap_child(&mut child);
                    return Err(RunError::Failed);
                }
            }
        }
        if out_buf.is_none() {
            out_buf = recv_pipe(stdout_rx.as_ref());
        }
        if err_buf.is_none() {
            err_buf = recv_pipe(stderr_rx.as_ref());
        }
        if status.is_some() && out_buf.is_some() && err_buf.is_some() {
            return Ok(std::process::Output {
                status: status.take().expect("status"),
                stdout: out_buf.unwrap_or_default(),
                stderr: err_buf.unwrap_or_default(),
            });
        }
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            continue;
        }
        let pause = remain.as_millis().clamp(1, 25) as u64;
        std::thread::sleep(Duration::from_millis(pause));
    }
}

fn spawn_pipe_reader(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn recv_pipe(rx: Option<&mpsc::Receiver<Vec<u8>>>) -> Option<Vec<u8>> {
    let Some(rx) = rx else {
        return Some(Vec::new());
    };
    match rx.try_recv() {
        Ok(buf) => Some(buf),
        Err(mpsc::TryRecvError::Disconnected) => Some(Vec::new()),
        Err(mpsc::TryRecvError::Empty) => None,
    }
}

pub(crate) fn reap_child(child: &mut std::process::Child) {
    let end = Instant::now() + Duration::from_millis(200);
    while Instant::now() < end {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn kill_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

pub(crate) struct TempRoot {
    pub(crate) path: PathBuf,
}

impl TempRoot {
    pub(crate) fn create(label: &str) -> Result<Self, ()> {
        use std::sync::atomic::AtomicU64;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        for _ in 0..16 {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "arbiter-title-ai-{label}-{}-{}-{seq}",
                std::process::id(),
                now_unix()
            ));
            if create_private_dir(&path) {
                return Ok(Self { path });
            }
        }
        Err(())
    }
}

fn create_private_dir(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        return builder.create(path).is_ok();
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path).is_ok()
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(crate) struct CodexRun {
    _root: TempRoot,
    pub(crate) codex_home: PathBuf,
    pub(crate) cwd: PathBuf,
    pub(crate) output_file: PathBuf,
}

impl CodexRun {
    pub(crate) fn prepare() -> Result<Self, ()> {
        let root = TempRoot::create("codex")?;
        let codex_home = root.path.join("codex_home");
        let cwd = root.path.join("cwd");
        fs::create_dir(&codex_home).map_err(|_| ())?;
        fs::create_dir(&cwd).map_err(|_| ())?;
        copy_codex_auth(&codex_home)?;
        let config = isolated_codex_config()?;
        write_private(&codex_home.join("config.toml"), config.as_bytes())?;
        let output_file = root.path.join("last_msg.txt");
        Ok(Self {
            _root: root,
            codex_home,
            cwd,
            output_file,
        })
    }
}

fn codex_source_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".codex"))
        })
}

/// 写入隔离 CODEX_HOME 的配置：清零 `mcp_servers`，仅按白名单保留原配置的
/// `model_provider` 与 `[model_providers.*]`，不复制其他配置键。
/// 原 config.toml 不存在时使用最小配置；存在但不可读或 TOML 解析失败则返回
/// `Err(())`，由 `CodexRun::prepare` 走隔离失败分支零启动并本地回退。
fn isolated_codex_config() -> Result<String, ()> {
    let mut doc = toml_edit::DocumentMut::new();
    doc["mcp_servers"] = toml_edit::Item::Value(toml_edit::Value::InlineTable(
        toml_edit::InlineTable::new(),
    ));
    if let Some(src_home) = codex_source_home() {
        let src_path = src_home.join("config.toml");
        match fs::read_to_string(&src_path) {
            Ok(src) => {
                let orig = src.parse::<toml_edit::DocumentMut>().map_err(|_| ())?;
                if let Some(mp) = orig.get("model_provider") {
                    doc["model_provider"] = mp.clone();
                }
                if let Some(providers) = orig.get("model_providers") {
                    doc["model_providers"] = providers.clone();
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(()),
        }
    }
    Ok(doc.to_string())
}

pub(crate) struct GrokRun {
    _root: TempRoot,
    pub(crate) grok_home: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) cwd: PathBuf,
}

impl GrokRun {
    pub(crate) fn prepare() -> Result<Self, ()> {
        let root = TempRoot::create("grok")?;
        let grok_home = root.path.join("grok_home");
        let home = root.path.join("home");
        let cwd = root.path.join("cwd");
        fs::create_dir(&grok_home).map_err(|_| ())?;
        fs::create_dir(&home).map_err(|_| ())?;
        fs::create_dir(&cwd).map_err(|_| ())?;
        fs::write(grok_home.join("config.toml"), ZERO_MCP_TOML).map_err(|_| ())?;
        Ok(Self {
            _root: root,
            grok_home,
            home,
            cwd,
        })
    }
}

fn copy_codex_auth(codex_home: &Path) -> Result<(), ()> {
    let Some(src_home) = codex_source_home() else {
        return Ok(());
    };
    let src = src_home.join("auth.json");
    if !src.is_file() {
        return Ok(());
    }
    let bytes = fs::read(&src).map_err(|_| ())?;
    write_private(&codex_home.join("auth.json"), &bytes)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), ()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| ())?;
        file.write_all(bytes).map_err(|_| ())?;
        return Ok(());
    }
    #[cfg(not(unix))]
    {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|_| ())
    }
}

fn accept_title(raw: &str) -> Option<String> {
    if has_error_marker(raw) {
        return None;
    }
    let body = unwrap_allowed(raw);
    if has_error_marker(&body) {
        return None;
    }
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() != 1 {
        return None;
    }
    let cleaned = clean_title_line(lines[0]);
    is_valid_refined_title(&cleaned).then_some(cleaned)
}

/// 校验提炼短标题是否合法：2..=10 字且至少 2 个汉字，且无换行/错误标记。
/// 超限一律判败走退避逻辑，绝不做截断。
pub fn is_valid_refined_title(title: &str) -> bool {
    if title.contains('\n') || title.contains('\r') {
        return false;
    }
    let trimmed = title.trim();
    if trimmed.is_empty() || has_error_marker(trimmed) {
        return false;
    }
    let len = trimmed.chars().count();
    if !(TITLE_MIN_CHARS..=TITLE_MAX_CHARS).contains(&len) {
        return false;
    }
    let han = trimmed.chars().filter(|c| is_han(*c)).count();
    han >= 2
}

fn unwrap_allowed(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed.to_string();
    };
    let rest = rest
        .strip_prefix("text")
        .or_else(|| rest.strip_prefix("markdown"))
        .unwrap_or(rest);
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    match rest.rsplit_once("```") {
        Some((body, tail)) if tail.trim().is_empty() => body.trim().to_string(),
        _ => rest.trim().to_string(),
    }
}

pub fn title_source_fingerprint(raw_title: &str, snippet: &str) -> String {
    let (title, snippet) = usable_title_input(raw_title, snippet);
    source_fingerprint(&title, &snippet)
}

pub fn cached_refined_title(
    session_provider_id: &str,
    session_id: &str,
    raw_title: &str,
    snippet: &str,
) -> Option<String> {
    let (title, snippet) = usable_title_input(raw_title, snippet);
    if title.is_empty() && snippet.is_empty() {
        return None;
    }
    let fingerprint = source_fingerprint(&title, &snippet);
    match lookup_cache(session_provider_id.trim(), session_id.trim(), &fingerprint) {
        CacheHit::Fresh(hit) => hit.refined_title.filter(|title| !title.is_empty()),
        _ => None,
    }
}

/// 已配置提炼缓存的重试判断入口：仅当缓存返回 `Cooling` 退避时返回 false。
pub fn title_ai_cache_retry_open(
    session_provider_id: &str,
    session_id: &str,
    raw_title: &str,
    snippet: &str,
) -> bool {
    let (title, snippet) = usable_title_input(raw_title, snippet);
    if title.is_empty() && snippet.is_empty() {
        return true;
    }
    let fingerprint = source_fingerprint(&title, &snippet);
    !matches!(
        lookup_cache(session_provider_id.trim(), session_id.trim(), &fingerprint),
        CacheHit::Cooling
    )
}

fn usable_title_input(raw_title: &str, snippet: &str) -> (String, String) {
    (sanitize_title(raw_title), sanitize_snippet(snippet))
}

fn sanitize_title(raw: &str) -> String {
    strip_patches_and_fences(raw)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

fn sanitize_snippet(raw: &str) -> String {
    let kept = strip_patches_and_fences(raw);
    let sentence = first_sentence(kept.trim());
    cap_chars(&sentence, SNIPPET_CHARS).trim().to_string()
}

fn strip_patches_and_fences(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let mut kept = String::new();
    let mut index = 0;
    let mut in_fence = false;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            index += 1;
            continue;
        }
        if in_fence {
            index += 1;
            continue;
        }
        if patch_starts(&lines, index) {
            index = skip_patch(&lines, index);
            continue;
        }
        if !trimmed.is_empty() {
            if !kept.is_empty() {
                kept.push('\n');
            }
            kept.push_str(trimmed);
        }
        index += 1;
    }
    kept
}

fn is_diff_header(trimmed: &str) -> bool {
    trimmed.contains("diff --git")
        || trimmed.starts_with("diff --cc ")
        || trimmed.starts_with("diff --combined ")
}

fn starts_with_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn is_binary_patch_size(trimmed: &str) -> bool {
    trimmed
        .strip_prefix("literal ")
        .or_else(|| trimmed.strip_prefix("delta "))
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn patch_starts(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim();
    if is_diff_header(line)
        || line == "GIT binary patch"
        || (line.starts_with("Binary files ") && line.ends_with(" differ"))
    {
        return true;
    }
    // 首句被截成单行时没有下一行 +++。无 a/、b/ 的路径（含无扩展名 tab 时间戳、引号含空格路径、空格时间戳）也整行丢掉。
    if let Some(rest) = line.strip_prefix("--- ").or_else(|| line.strip_prefix("+++ ")) {
        let rest = rest.trim_start();
        let mut tokens = rest.split_whitespace();
        let first = tokens.next().unwrap_or("").trim_matches('"');
        if first.starts_with("a/") || first.starts_with("b/") || first == "/dev/null" {
            return true;
        }
        if let Some((path, ts)) = rest.split_once('\t') {
            if !path.trim().trim_matches('"').is_empty() && !ts.trim().is_empty() {
                return true;
            }
        }
        if let Some((quoted, after)) = rest.strip_prefix('"').and_then(|s| s.split_once('"')) {
            let quoted = quoted.trim();
            let after_trimmed = after.trim_start();
            if !quoted.is_empty()
                && (after_trimmed.is_empty()
                    || quoted.contains('/')
                    || quoted.contains('.')
                    || (after.starts_with('\t') && !after_trimmed.is_empty())
                    || starts_with_iso_date(after_trimmed))
            {
                return true;
            }
        }
        if !first.is_empty() && tokens.next().is_some_and(starts_with_iso_date) {
            return true;
        }
        let path = rest
            .split_once('\t')
            .map(|(p, _)| p)
            .unwrap_or(rest)
            .trim()
            .trim_matches('"');
        if !path.is_empty()
            && path.split_whitespace().nth(1).is_none()
            && !path.ends_with('!')
            && !path.ends_with('?')
        {
            return true;
        }
    }
    if let Some(rest) = line.strip_prefix("@@ ") {
        if let Some((range, _)) = rest.split_once("@@") {
            let mut parts = range.split_whitespace();
            let old = parts.next().unwrap_or("");
            let new = parts.next().unwrap_or("");
            if parts.next().is_none()
                && old.starts_with('-')
                && old.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
                && new.starts_with('+')
                && new.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
            {
                return true;
            }
        }
    }
    line.starts_with("--- ")
        && lines
            .get(index + 1)
            .is_some_and(|next| next.trim().starts_with("+++ "))
}

fn git_extended_header(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "old mode ",
        "new mode ",
        "old file mode ",
        "new file mode ",
        "deleted file mode ",
        "index ",
        "similarity index ",
        "dissimilarity index ",
        "rename from ",
        "rename to ",
        "copy from ",
        "copy to ",
    ];
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
        || (trimmed.starts_with("Binary files ") && trimmed.ends_with(" differ"))
        || trimmed == "GIT binary patch"
}

fn skip_patch(lines: &[&str], mut index: usize) -> usize {
    let mut in_binary = false;
    let mut in_binary_hunk = false;
    while index < lines.len() {
        let raw = lines[index];
        let trimmed = raw.trim();
        // new file mode 等扩展头在 ---/+++ 之前，不能在这里停。
        if is_diff_header(trimmed)
            || trimmed.starts_with("--- ")
            || trimmed.starts_with("+++ ")
            || trimmed.starts_with("@@")
            || trimmed.starts_with('\\')
        {
            in_binary = false;
            in_binary_hunk = false;
            index += 1;
            continue;
        }
        if trimmed == "GIT binary patch" {
            in_binary = true;
            in_binary_hunk = false;
            index += 1;
            continue;
        }
        if git_extended_header(trimmed) {
            index += 1;
            continue;
        }
        if in_binary {
            if is_binary_patch_size(trimmed) {
                in_binary_hunk = true;
                index += 1;
                continue;
            }
            let bytes = trimmed.as_bytes();
            if in_binary_hunk
                && (bytes.len() >= 6 || (index + 1 == lines.len() && bytes.len() >= 2))
                && bytes[0].is_ascii_alphabetic()
                && bytes[1..].iter().all(|b| {
                    b.is_ascii_alphanumeric() || b"!#$%&()*+-;<=>?@^_`{|}~".contains(b)
                })
            {
                index += 1;
                continue;
            }
            if trimmed.is_empty() {
                in_binary_hunk = false;
                let next = lines.get(index + 1).map(|line| line.trim()).unwrap_or("");
                if is_binary_patch_size(next) || is_diff_header(next) {
                    index += 1;
                    continue;
                }
            }
            break;
        }
        if raw.starts_with('+') || raw.starts_with('-') || raw.starts_with(' ') || raw.starts_with('\t') {
            index += 1;
            continue;
        }
        if trimmed.is_empty() {
            let next = lines.get(index + 1).map(|line| line.trim()).unwrap_or("");
            if next.starts_with("@@")
                || is_diff_header(next)
                || next.starts_with('+')
                || next.starts_with('-')
                || next.starts_with('\\')
            {
                index += 1;
                continue;
            }
        }
        break;
    }
    index
}

fn first_sentence(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut end = text.len();
    for (idx, ch) in text.char_indices() {
        if matches!(ch, '。' | '！' | '？' | '\n' | '!' | '?') {
            end = idx + ch.len_utf8();
            break;
        }
        if ch == '.' {
            let next = text[idx + 1..].chars().next();
            if next.is_none_or(|c| c.is_whitespace()) {
                end = idx + 1;
                break;
            }
        }
    }
    text[..end].trim().to_string()
}

fn clean_title_line(line: &str) -> String {
    let mut current = line.trim().to_string();
    loop {
        let edged = trim_edge(&current);
        let mut next = edged;
        while let Some(rest) = strip_one_prefix(next.trim()) {
            next = rest.trim().to_string();
        }
        next = trim_edge(&next);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

fn strip_one_prefix(input: &str) -> Option<&str> {
    const PREFIXES: &[&str] = &[
        "会话标题：",
        "会话标题:",
        "标题：",
        "标题:",
        "题目：",
        "题目:",
        "Title:",
        "title:",
        "输出：",
        "输出:",
    ];
    for prefix in PREFIXES {
        if let Some(rest) = input.strip_prefix(prefix) {
            return Some(rest);
        }
        if prefix.is_ascii() {
            let head: String = input.chars().take(prefix.chars().count()).collect();
            if head.eq_ignore_ascii_case(prefix) {
                return Some(&input[head.len()..]);
            }
        }
    }
    strip_list_marker(input)
}

fn strip_list_marker(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx > 2 {
        return None;
    }
    let rest = &input[idx..];
    for prefix in ["、", ". ", ") ", "）"] {
        if let Some(stripped) = rest.strip_prefix(prefix) {
            return Some(stripped);
        }
    }
    None
}

fn trim_edge(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut lo = 0;
    let mut hi = chars.len();
    while lo < hi && is_edge_noise(chars[lo]) {
        lo += 1;
    }
    while hi > lo && is_edge_noise(chars[hi - 1]) {
        hi -= 1;
    }
    chars[lo..hi].iter().collect()
}

fn is_edge_noise(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | '「'
                | '」'
                | '『'
                | '』'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '。'
                | '，'
                | '、'
                | '！'
                | '？'
                | '；'
                | '：'
                | ','
                | '.'
                | '!'
                | '?'
                | ';'
                | ':'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | '<'
                | '>'
                | '《'
                | '》'
                | '·'
                | '…'
                | '—'
                | '–'
                | '-'
                | '~'
                | '～'
                | '*'
                | '#'
        )
}

fn is_han(c: char) -> bool {
    ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{20000}'..='\u{2A6DF}').contains(&c)
}

fn has_error_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "traceback",
        "stack trace",
        "stacktrace",
        "stack backtrace",
        "panicked",
        "panic at",
        "thread '",
        "command not found",
        "fatal error",
        "segmentation fault",
        "error:",
        "exception:",
        "exception in",
        "报错",
        "堆栈",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

fn cap_chars(input: &str, max_chars: usize) -> &str {
    if input.chars().count() <= max_chars {
        return input;
    }
    let mut end = input.len();
    for (idx, (byte_idx, _)) in input.char_indices().enumerate() {
        if idx == max_chars {
            end = byte_idx;
            break;
        }
    }
    &input[..end]
}

fn source_fingerprint(raw_title: &str, snippet: &str) -> String {
    let mut hasher = Sha256::new();
    feed_len_prefixed(&mut hasher, raw_title);
    feed_len_prefixed(&mut hasher, snippet);
    format!("{:x}", hasher.finalize())
}

fn feed_len_prefixed(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_be_bytes());
    hasher.update(text.as_bytes());
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    arbiter_workspace::arbiter_home().join(CACHE_FILE)
}

fn cache_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

fn load_cache() -> NativeTitleAiCache {
    let Ok(raw) = fs::read(cache_path()) else {
        return NativeTitleAiCache::default();
    };
    serde_json::from_slice(&raw).unwrap_or_default()
}

fn save_cache(cache: &NativeTitleAiCache) {
    let Ok(raw) = serde_json::to_vec_pretty(cache) else {
        return;
    };
    let mut bytes = raw;
    bytes.push(b'\n');
    let _ = arbiter_workspace::atomic_write_bytes(&cache_path(), &bytes, false);
}

enum CacheHit {
    Fresh(NativeTitleAiResult),
    Cooling,
    Miss,
}

fn lookup_cache(provider_id: &str, session_id: &str, fingerprint: &str) -> CacheHit {
    let _guard = cache_lock().lock().unwrap_or_else(|err| err.into_inner());
    let cache = load_cache();
    let Some(entry) = cache.entries.iter().find(|entry| {
        entry.provider_id == provider_id
            && entry.session_id == session_id
            && entry.source_fingerprint == fingerprint
    }) else {
        return CacheHit::Miss;
    };
    if let Some(title) = entry.refined_title.as_ref().filter(|s| !s.is_empty()) {
        if !is_valid_refined_title(title) {
            return CacheHit::Miss;
        }
        return CacheHit::Fresh(NativeTitleAiResult {
            refined_title: Some(title.clone()),
            provider_used: entry.provider_used.clone().unwrap_or_default(),
            model_used: entry.model_used.clone().unwrap_or_default(),
            updated_at_unix: entry.updated_at_unix,
            from_cache: true,
        });
    }
    if entry.rule_version < TITLE_AI_RULE_VERSION {
        return CacheHit::Miss;
    }
    if entry.next_retry_after_unix > now_unix() {
        return CacheHit::Cooling;
    }
    CacheHit::Miss
}

fn record_success(
    provider_id: &str,
    session_id: &str,
    fingerprint: &str,
    title: &str,
    ai_provider: &str,
    model: &str,
    now: u64,
) {
    write_entry(NativeTitleAiCacheEntry {
        provider_id: provider_id.to_string(),
        session_id: session_id.to_string(),
        source_fingerprint: fingerprint.to_string(),
        refined_title: Some(title.to_string()),
        provider_used: Some(ai_provider.to_string()),
        model_used: Some(model.to_string()),
        updated_at_unix: Some(now),
        failure_count: 0,
        next_retry_after_unix: 0,
        rule_version: TITLE_AI_RULE_VERSION,
    });
}

fn record_failure(provider_id: &str, session_id: &str, fingerprint: &str) {
    let _guard = cache_lock().lock().unwrap_or_else(|err| err.into_inner());
    let mut cache = load_cache();
    let prev = cache
        .entries
        .iter()
        .find(|entry| {
            entry.provider_id == provider_id
                && entry.session_id == session_id
                && entry.source_fingerprint == fingerprint
        })
        .map(|entry| {
            if entry.rule_version < TITLE_AI_RULE_VERSION {
                0
            } else {
                entry.failure_count
            }
        })
        .unwrap_or(0);
    let failure_count = prev.saturating_add(1);
    let delay = match failure_count {
        1 => 60,
        2 => 300,
        _ => 1800,
    };
    cache.entries.retain(|entry| {
        !(entry.provider_id == provider_id && entry.session_id == session_id)
    });
    cache.entries.push(NativeTitleAiCacheEntry {
        provider_id: provider_id.to_string(),
        session_id: session_id.to_string(),
        source_fingerprint: fingerprint.to_string(),
        refined_title: None,
        provider_used: None,
        model_used: None,
        updated_at_unix: None,
        failure_count,
        next_retry_after_unix: now_unix().saturating_add(delay),
        rule_version: TITLE_AI_RULE_VERSION,
    });
    save_cache(&cache);
}

fn write_entry(entry: NativeTitleAiCacheEntry) {
    let _guard = cache_lock().lock().unwrap_or_else(|err| err.into_inner());
    let mut cache = load_cache();
    cache.entries.retain(|existing| {
        !(existing.provider_id == entry.provider_id && existing.session_id == entry.session_id)
    });
    cache.entries.push(entry);
    save_cache(&cache);
}

