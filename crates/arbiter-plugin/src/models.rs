use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::{
    CliProvider, collect_search_paths, collect_shell_env, resolve_executable_in_env,
};
use crate::sessions::user_home_dir;

/// 模型缓存默认过期时间（秒）
pub const DEFAULT_MODEL_CACHE_TTL_SECS: i64 = 600;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
static MODEL_CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDiscoveryResult {
    pub provider_id: String,
    pub models: Vec<DiscoveredModel>,
    pub updated_at_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelCacheEntry {
    #[serde(default)]
    pub models: Vec<DiscoveredModel>,
    #[serde(default)]
    pub updated_at_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelCache {
    #[serde(default)]
    pub entries: HashMap<String, ModelCacheEntry>,
}

impl ModelCache {
    /// 判断指定 Provider 的缓存是否缺失或已超过 TTL
    pub fn is_stale(&self, provider_id: &str, ttl_secs: i64) -> bool {
        let Some(entry) = self.entries.get(provider_id) else {
            return true;
        };
        if entry.updated_at_unix <= 0 {
            return true;
        }
        let now = current_unix_secs();
        now.saturating_sub(entry.updated_at_unix) >= ttl_secs.max(0)
    }
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn model_cache_path() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("ARBITER_HOME")
        && !custom.is_empty()
    {
        return Some(PathBuf::from(custom).join("model-cache.json"));
    }
    user_home_dir().map(|home| home.join(".arbiter").join("model-cache.json"))
}

/// 从 ~/.arbiter/model-cache.json 加载模型探测缓存
pub fn load_model_cache() -> ModelCache {
    let Some(path) = model_cache_path() else {
        return ModelCache::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return ModelCache::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// 将模型探测缓存持久化至 ~/.arbiter/model-cache.json
pub fn save_model_cache(cache: &ModelCache) -> Result<()> {
    let path = model_cache_path().context("无法定位 ~/.arbiter/model-cache.json 路径")?;
    let parent = path.parent().context("无法定位模型缓存父目录")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("创建缓存目录失败: {}", parent.display()))?;
    let raw = serde_json::to_string_pretty(cache).context("序列化模型缓存失败")?;
    let seq = MODEL_CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        "model-cache.json.tmp.{}.{}",
        std::process::id(),
        seq
    ));
    if let Err(err) = fs::write(&tmp, raw) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("写入临时缓存文件失败: {}", tmp.display()));
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("替换模型缓存文件失败: {}", path.display()));
    }
    Ok(())
}

/// 实时探测指定 CLI Provider 的可用模型列表（直连 stdio 管道，10s 超时并回收子进程）
pub fn discover_provider_models(provider: &CliProvider) -> Result<ModelDiscoveryResult> {
    if provider.id == "shell" {
        bail!("终端 Shell 不支持模型探测");
    }

    match run_live_model_probe(provider) {
        Some(Ok(models)) if !models.is_empty() => Ok(ModelDiscoveryResult {
            provider_id: provider.id.clone(),
            models,
            updated_at_unix: current_unix_secs(),
        }),
        Some(Ok(_)) => bail!("Provider {} 实时探测返回空模型列表", provider.id),
        Some(Err(err)) => Err(err),
        None => {
            let static_models = models_from_static(&provider.models);
            if !static_models.is_empty() {
                Ok(ModelDiscoveryResult {
                    provider_id: provider.id.clone(),
                    models: static_models,
                    updated_at_unix: current_unix_secs(),
                })
            } else {
                bail!(
                    "Provider {} 未配置模型探测命令且无静态兜底模型",
                    provider.id
                )
            }
        }
    }
}

fn models_from_static(raw: &[String]) -> Vec<DiscoveredModel> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let id = item.trim();
        if !id.is_empty() && seen.insert(id.to_string()) {
            out.push(DiscoveredModel {
                id: id.to_string(),
                name: None,
                description: None,
            });
        }
    }
    out
}

fn bin_stem(bin: &str) -> String {
    let trimmed = bin.trim();
    let basename = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    Path::new(basename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(basename)
        .to_ascii_lowercase()
}

fn resolve_cmd_bin_and_args<'a>(
    provider: &'a CliProvider,
    cmd_spec: &'a [String],
) -> Result<(PathBuf, &'a [String])> {
    let first = cmd_spec
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .context("models_cmd 为空")?;

    if first.starts_with('-') {
        let exe = resolve_executable_in_env(&provider.bin)
            .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;
        return Ok((exe, cmd_spec));
    }

    if first.contains('/') || first.contains('\\') {
        let exe = resolve_executable_in_env(first)
            .with_context(|| format!("未找到可执行文件: {first}"))?;
        return Ok((exe, &cmd_spec[1..]));
    }

    let matches_provider_bin =
        first == provider.bin.trim() || bin_stem(first) == bin_stem(&provider.bin);
    if matches_provider_bin {
        let exe = resolve_executable_in_env(first)
            .or_else(|| resolve_executable_in_env(&provider.bin))
            .with_context(|| format!("未找到可执行文件: {first}"))?;
        return Ok((exe, &cmd_spec[1..]));
    }

    if let Some(exe) = resolve_executable_in_env(first) {
        return Ok((exe, &cmd_spec[1..]));
    }

    let exe = resolve_executable_in_env(&provider.bin)
        .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;
    Ok((exe, cmd_spec))
}

fn run_live_model_probe(provider: &CliProvider) -> Option<Result<Vec<DiscoveredModel>>> {
    let probe_kind = provider
        .models_probe
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    let custom_cmd = provider
        .models_cmd
        .as_deref()
        .filter(|c| !c.is_empty());

    if let Some(kind) = probe_kind.as_deref() {
        return Some((|| -> Result<Vec<DiscoveredModel>> {
            match kind {
                "codex" | "codex_app_server" | "app-server" => {
                    let (exe, extra) = if let Some(cmd) = custom_cmd {
                        let (b, a) = resolve_cmd_bin_and_args(provider, cmd)?;
                        (b, Some(a))
                    } else {
                        let b = resolve_executable_in_env(&provider.bin)
                            .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;
                        (b, None)
                    };
                    probe_codex_models(&exe, provider, extra)
                }
                "claude" | "claude_stream_json" | "stream-json" => {
                    let (exe, extra) = if let Some(cmd) = custom_cmd {
                        let (b, a) = resolve_cmd_bin_and_args(provider, cmd)?;
                        (b, Some(a))
                    } else {
                        let b = resolve_executable_in_env(&provider.bin)
                            .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;
                        (b, None)
                    };
                    probe_claude_models(&exe, provider, extra)
                }
                "agy" | "cursor-agent" | "cursor" | "grok" | "opencode" | "aider" => {
                    let default_args: Vec<String> = match kind {
                        "cursor-agent" | "cursor" => vec!["--list-models".to_string()],
                        "aider" => vec!["--list-models".to_string(), String::new()],
                        _ => vec!["models".to_string()],
                    };
                    let (exe, args) = if let Some(cmd) = custom_cmd {
                        let (b, a) = resolve_cmd_bin_and_args(provider, cmd)?;
                        (b, a.to_vec())
                    } else {
                        let b = resolve_executable_in_env(&provider.bin)
                            .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;
                        (b, default_args)
                    };
                    let mut cmd = build_probe_command(&exe, provider, false);
                    cmd.args(&args);
                    let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                    Ok(match kind {
                        "agy" => parse_agy_models_output(&out),
                        "cursor-agent" | "cursor" => parse_cursor_models_output(&out),
                        "grok" => parse_grok_models_output(&out),
                        "opencode" => parse_opencode_models_output(&out),
                        "aider" => parse_aider_models_output(&out),
                        _ => Vec::new(),
                    })
                }
                "json" => {
                    let cmd_spec = custom_cmd.context("models_probe=json 需要配合 models_cmd")?;
                    let (exe, args) = resolve_cmd_bin_and_args(provider, cmd_spec)?;
                    let mut cmd = build_probe_command(&exe, provider, false);
                    cmd.args(args);
                    let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                    parse_generic_json_models(&out)
                }
                "text" | "lines" | "auto" => {
                    let cmd_spec = custom_cmd.context("自定义 models_probe 需要配合 models_cmd")?;
                    let (exe, args) = resolve_cmd_bin_and_args(provider, cmd_spec)?;
                    let mut cmd = build_probe_command(&exe, provider, false);
                    cmd.args(args);
                    let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                    if kind == "auto" {
                        parse_generic_models_output(&out)
                    } else {
                        Ok(parse_generic_line_models(&out))
                    }
                }
                other => bail!("不支持的 models_probe 类型: {other}"),
            }
        })());
    }

    if let Some(cmd_spec) = custom_cmd {
        return Some((|| -> Result<Vec<DiscoveredModel>> {
            let (exe, args) = resolve_cmd_bin_and_args(provider, cmd_spec)?;
            let mut cmd = build_probe_command(&exe, provider, false);
            cmd.args(args);
            let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
            parse_generic_models_output(&out)
        })());
    }

    let stem = bin_stem(&provider.bin);
    let effective_kind = match provider.id.as_str() {
        "codex" | "claude" | "agy" | "cursor-agent" | "grok" | "opencode" | "aider" => {
            provider.id.as_str()
        }
        _ => match stem.as_str() {
            "codex" => "codex",
            "claude" => "claude",
            "agy" => "agy",
            "cursor-agent" | "agent" => "cursor-agent",
            "grok" => "grok",
            "opencode" => "opencode",
            "aider" => "aider",
            _ => return None,
        },
    };

    Some((|| -> Result<Vec<DiscoveredModel>> {
        let exe = resolve_executable_in_env(&provider.bin)
            .with_context(|| format!("未找到可执行文件: {}", provider.bin))?;

        match effective_kind {
            "codex" => probe_codex_models(&exe, provider, None),
            "claude" => probe_claude_models(&exe, provider, None),
            "agy" => {
                let mut cmd = build_probe_command(&exe, provider, false);
                cmd.arg("models");
                let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                Ok(parse_agy_models_output(&out))
            }
            "cursor-agent" => {
                let mut cmd = build_probe_command(&exe, provider, false);
                cmd.arg("--list-models");
                let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                Ok(parse_cursor_models_output(&out))
            }
            "grok" => {
                let mut cmd = build_probe_command(&exe, provider, false);
                cmd.arg("models");
                let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                Ok(parse_grok_models_output(&out))
            }
            "opencode" => {
                let mut cmd = build_probe_command(&exe, provider, false);
                cmd.arg("models");
                let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                Ok(parse_opencode_models_output(&out))
            }
            "aider" => {
                let mut cmd = build_probe_command(&exe, provider, false);
                cmd.args(["--list-models", ""]);
                let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
                Ok(parse_aider_models_output(&out))
            }
            _ => bail!("Provider {} 未配置模型探测命令", provider.id),
        }
    })())
}

fn reap_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn build_probe_command(
    bin_path: &Path,
    provider: &CliProvider,
    remove_claudecode: bool,
) -> Command {
    let mut cmd = Command::new(bin_path);
    for (k, v) in collect_shell_env() {
        if std::env::var_os(&k).is_none() {
            cmd.env(k, v);
        }
    }
    if let Ok(joined) = std::env::join_paths(collect_search_paths()) {
        cmd.env("PATH", joined);
    }
    cmd.env("AGY_SHIM", "1");
    cmd.env("NO_COLOR", "1");
    for (k, v) in &provider.env {
        cmd.env(k, v);
    }
    if remove_claudecode {
        cmd.env_remove("CLAUDECODE");
    }
    cmd
}

fn run_oneshot_stdout(cmd: &mut Command, timeout: Duration) -> Result<String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().context("启动模型探测子进程失败")?;
    let mut stdout = child.stdout.take().context("无法获取子进程 stdout")?;
    let mut stderr = child.stderr.take();

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = stdout.read_to_end(&mut buf).map(|_| buf);
        let _ = tx.send(res);
    });
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut se) = stderr.take() {
            let _ = se.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });

    let out_bytes = match rx.recv_timeout(timeout) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            reap_child(&mut child);
            bail!("读取模型探测输出失败: {e}");
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            reap_child(&mut child);
            bail!("模型探测超时 ({}s)", timeout.as_secs());
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            reap_child(&mut child);
            bail!("模型探测输出通道异常断开");
        }
    };

    let status = match child.try_wait() {
        Ok(Some(st)) => st,
        _ => {
            let wait_deadline = Instant::now() + Duration::from_millis(500);
            loop {
                if let Ok(Some(st)) = child.try_wait() {
                    break st;
                }
                if Instant::now() >= wait_deadline {
                    reap_child(&mut child);
                    bail!("模型探测子进程未正常退出");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };

    let text = String::from_utf8_lossy(&out_bytes).into_owned();
    if !status.success() {
        let err_bytes = err_rx
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_default();
        let err_text = String::from_utf8_lossy(&err_bytes);
        let detail = if err_text.trim().is_empty() {
            text.trim()
        } else {
            err_text.trim()
        };
        bail!("模型探测命令退出码 {:?}: {detail}", status.code());
    }
    Ok(text)
}

fn probe_codex_models(
    bin_path: &Path,
    provider: &CliProvider,
    extra_args: Option<&[String]>,
) -> Result<Vec<DiscoveredModel>> {
    let mut cmd = build_probe_command(bin_path, provider, false);
    if let Some(args) = extra_args {
        cmd.args(args);
    } else {
        cmd.args(["app-server", "--listen", "stdio://"]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().context("启动 codex app-server 失败")?;
    let mut stdin = child.stdin.take().context("无法获取 codex stdin")?;
    let stdout = child.stdout.take().context("无法获取 codex stdout")?;

    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().flatten() {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });

    let init_req = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"arbiter\",\"version\":\"",
        env!("CARGO_PKG_VERSION"),
        "\"}}}\n"
    );
    if let Err(e) = stdin
        .write_all(init_req.as_bytes())
        .and_then(|_| stdin.flush())
    {
        drop(stdin);
        reap_child(&mut child);
        bail!("发送 codex initialize 失败: {e}");
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut init_ok = false;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem.min(Duration::from_millis(200))) {
            Ok(v) if v.get("id").and_then(|x| x.as_i64()) == Some(1) => {
                if let Some(err) = v.get("error") {
                    drop(stdin);
                    reap_child(&mut child);
                    bail!("codex initialize 返回错误: {err}");
                }
                init_ok = true;
                break;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !init_ok {
        drop(stdin);
        reap_child(&mut child);
        bail!("codex initialize 超时或连接提前断开");
    }

    let list_reqs = concat!(
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"model/list\",\"params\":{}}\n"
    );
    if let Err(e) = stdin
        .write_all(list_reqs.as_bytes())
        .and_then(|_| stdin.flush())
    {
        drop(stdin);
        reap_child(&mut child);
        bail!("发送 codex model/list 失败: {e}");
    }

    let mut list_res: Option<Value> = None;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem.min(Duration::from_millis(200))) {
            Ok(v) if v.get("id").and_then(|x| x.as_i64()) == Some(2) => {
                if let Some(err) = v.get("error") {
                    drop(stdin);
                    reap_child(&mut child);
                    bail!("codex model/list 返回错误: {err}");
                }
                list_res = v.get("result").cloned();
                break;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    reap_child(&mut child);

    let result = list_res.context("codex model/list 超时或未返回结果")?;
    Ok(parse_codex_models_result(&result))
}

fn probe_claude_models(
    bin_path: &Path,
    provider: &CliProvider,
    extra_args: Option<&[String]>,
) -> Result<Vec<DiscoveredModel>> {
    let mut cmd = build_probe_command(bin_path, provider, true);
    if let Some(args) = extra_args {
        cmd.args(args);
    } else {
        cmd.args([
            "--print",
            "--verbose",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--no-session-persistence",
        ]);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().context("启动 claude 模型探测进程失败")?;
    let mut stdin = child.stdin.take().context("无法获取 claude stdin")?;
    let stdout = child.stdout.take().context("无法获取 claude stdout")?;

    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().flatten() {
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });

    let init_req = "{\"type\":\"control_request\",\"request_id\":\"init-1\",\"request\":{\"subtype\":\"initialize\"}}\n";
    if let Err(e) = stdin
        .write_all(init_req.as_bytes())
        .and_then(|_| stdin.flush())
    {
        drop(stdin);
        reap_child(&mut child);
        bail!("发送 claude initialize 请求失败: {e}");
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut ctrl_resp: Option<Value> = None;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(rem.min(Duration::from_millis(200))) {
            Ok(v) if v.get("type").and_then(|t| t.as_str()) == Some("control_response") => {
                let req_id = v
                    .pointer("/response/request_id")
                    .or_else(|| v.get("request_id"))
                    .and_then(|s| s.as_str());
                if req_id.is_none() || req_id == Some("init-1") {
                    ctrl_resp = Some(v);
                    break;
                }
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    reap_child(&mut child);

    let resp = ctrl_resp.context("claude initialize 超时或未返回 control_response")?;
    if resp.pointer("/response/subtype").and_then(|s| s.as_str()) == Some("error") {
        bail!("claude initialize 返回错误: {resp}");
    }
    Ok(parse_claude_models_response(&resp))
}

fn strip_ansi_and_zw(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for nc in chars.by_ref() {
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}') {
            continue;
        }
        out.push(c);
    }
    out
}

fn push_unique_model(
    out: &mut Vec<DiscoveredModel>,
    seen: &mut HashSet<String>,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
) {
    let clean_id = id.trim();
    if clean_id.is_empty() || !seen.insert(clean_id.to_string()) {
        return;
    }
    let clean_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let clean_desc = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    out.push(DiscoveredModel {
        id: clean_id.to_string(),
        name: clean_name,
        description: clean_desc,
    });
}

fn parse_codex_models_result(result: &Value) -> Vec<DiscoveredModel> {
    let Some(items) = result
        .get("data")
        .or_else(|| result.get("models"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        if item.get("hidden").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("model"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let name = item
            .get("displayName")
            .or_else(|| item.get("display_name"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str());
        let desc = item.get("description").and_then(|v| v.as_str());
        push_unique_model(&mut out, &mut seen, id, name, desc);
    }
    out
}

fn parse_claude_models_response(resp: &Value) -> Vec<DiscoveredModel> {
    let Some(items) = resp
        .pointer("/response/response/models")
        .or_else(|| resp.pointer("/response/models"))
        .or_else(|| resp.get("models"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        let Some(val) = item
            .get("value")
            .or_else(|| item.get("id"))
            .or_else(|| item.get("model"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let trimmed = val.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            continue;
        }
        let name = item
            .get("displayName")
            .or_else(|| item.get("display_name"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str());
        let desc = item.get("description").and_then(|v| v.as_str());
        push_unique_model(&mut out, &mut seen, trimmed, name, desc);
    }
    out
}

fn parse_agy_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let seg = line.rsplit('\r').next().unwrap_or(line).trim();
        if seg.is_empty()
            || seg.contains("Fetching available models")
            || seg.eq_ignore_ascii_case("Available models")
            || seg.starts_with("---")
        {
            continue;
        }
        let mut parts = seg.splitn(2, char::is_whitespace);
        let id = parts.next().unwrap_or("").trim();
        let name = parts.next().map(str::trim).filter(|s| !s.is_empty());
        if id.is_empty()
            || id.starts_with(|c: char| !c.is_ascii_alphanumeric())
            || id.eq_ignore_ascii_case("model")
        {
            continue;
        }
        push_unique_model(&mut out, &mut seen, id, name, None);
    }
    out
}

fn parse_cursor_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let seg = line.rsplit('\r').next().unwrap_or(line).trim();
        if seg.is_empty()
            || seg.eq_ignore_ascii_case("Available models")
            || seg.starts_with("Tip:")
            || seg.starts_with("No models")
            || seg.starts_with("---")
        {
            continue;
        }
        if let Some((id, name)) = seg.split_once(" - ") {
            let clean_id = id.trim();
            if !clean_id.is_empty() && !clean_id.contains(char::is_whitespace) {
                push_unique_model(&mut out, &mut seen, clean_id, Some(name), None);
            }
        } else if !seg.contains(char::is_whitespace) {
            push_unique_model(&mut out, &mut seen, seg, None, None);
        }
    }
    out
}

fn parse_grok_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let has_section = clean.lines().any(|l| l.trim() == "Available models:");
    let mut in_section = !has_section;
    let mut default_model: Option<String> = None;

    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Default model:") {
            let candidate = rest.trim();
            if !candidate.is_empty() && !candidate.contains(char::is_whitespace) {
                default_model = Some(candidate.to_string());
            }
            continue;
        }
        if trimmed == "Available models:" {
            in_section = true;
            continue;
        }
        if !in_section {
            continue;
        }
        let item = trimmed
            .trim_start_matches('*')
            .trim_start_matches('-')
            .trim_start_matches('•')
            .trim();
        if item.is_empty() {
            continue;
        }
        let mut parts = item.splitn(2, char::is_whitespace);
        let id = parts.next().unwrap_or("").trim();
        let tail = parts
            .next()
            .map(|s| s.trim().trim_start_matches('-').trim())
            .filter(|s| !s.is_empty());
        if !id.is_empty() && !id.ends_with(':') {
            let desc = tail.map(|t| t.trim_matches(|c| c == '(' || c == ')'));
            push_unique_model(&mut out, &mut seen, id, None, desc);
        }
    }

    if out.is_empty()
        && let Some(def) = default_model
    {
        push_unique_model(&mut out, &mut seen, &def, None, Some("default"));
    }
    out
}

fn parse_opencode_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let trimmed = clean.trim_start();
    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && let Ok(parsed) = parse_generic_json_models(&clean)
        && !parsed.is_empty()
    {
        return parsed;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let seg = line.rsplit('\r').next().unwrap_or(line).trim();
        if seg.is_empty() || seg.starts_with("---") || seg.ends_with(':') {
            continue;
        }
        let low = seg.to_ascii_lowercase();
        if low.starts_with("available ")
            || low.starts_with("no models")
            || low.starts_with("fetching")
            || low.starts_with("loading")
            || low.starts_with("tip:")
            || low.starts_with("usage:")
        {
            continue;
        }
        let cleaned = seg
            .trim_start_matches('*')
            .trim_start_matches('-')
            .trim();
        if let Some((id, name)) = cleaned.split_once(" - ") {
            let clean_id = id.trim();
            if !clean_id.is_empty() && !clean_id.contains(char::is_whitespace) {
                push_unique_model(&mut out, &mut seen, clean_id, Some(name), None);
            }
            continue;
        }
        let mut parts = cleaned.splitn(2, char::is_whitespace);
        let id = parts.next().unwrap_or("").trim();
        let rest = parts.next().map(str::trim).filter(|s| !s.is_empty());
        if !id.is_empty() && (id.contains('/') || rest.is_none() || seg.contains("  ")) {
            push_unique_model(&mut out, &mut seen, id, rest, None);
        }
    }
    out
}

fn parse_aider_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.ends_with(':')
            || trimmed.starts_with("Models which match")
            || trimmed.starts_with("---")
        {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let item = rest.trim();
            let mut parts = item.splitn(2, char::is_whitespace);
            let id = parts.next().unwrap_or("").trim();
            let desc = parts.next().map(str::trim).filter(|s| !s.is_empty());
            push_unique_model(&mut out, &mut seen, id, None, desc);
        } else if !trimmed.contains(char::is_whitespace) {
            push_unique_model(&mut out, &mut seen, trimmed, None, None);
        }
    }
    out
}

fn parse_generic_json_models(raw: &str) -> Result<Vec<DiscoveredModel>> {
    let val: Value = serde_json::from_str(raw.trim()).context("解析模型 JSON 输出失败")?;
    let arr = if let Some(a) = val.as_array() {
        a
    } else if let Some(a) = val
        .get("models")
        .or_else(|| val.get("data"))
        .or_else(|| val.pointer("/result/data"))
        .or_else(|| val.pointer("/result/models"))
        .and_then(|v| v.as_array())
    {
        a
    } else {
        bail!("JSON 输出中未找到模型数组");
    };

    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            push_unique_model(&mut out, &mut seen, s, None, None);
        } else if item.is_object() {
            if item.get("hidden").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            let Some(id) = item
                .get("id")
                .or_else(|| item.get("value"))
                .or_else(|| item.get("model"))
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            let name = item
                .get("displayName")
                .or_else(|| item.get("display_name"))
                .or_else(|| item.get("title"))
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .filter(|n| *n != id);
            let desc = item.get("description").and_then(|v| v.as_str());
            push_unique_model(&mut out, &mut seen, id, name, desc);
        }
    }
    Ok(out)
}

fn parse_generic_line_models(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let seg = line.rsplit('\r').next().unwrap_or(line).trim();
        if seg.is_empty() || seg.starts_with("---") || seg.ends_with(':') {
            continue;
        }
        let item = seg
            .trim_start_matches('*')
            .trim_start_matches('-')
            .trim_start_matches('•')
            .trim();
        if item.is_empty() {
            continue;
        }
        if let Some((id, name)) = item.split_once(" - ") {
            let clean_id = id.trim();
            if !clean_id.is_empty() && !clean_id.contains(char::is_whitespace) {
                push_unique_model(&mut out, &mut seen, clean_id, Some(name), None);
            }
        } else {
            let mut parts = item.splitn(2, char::is_whitespace);
            let id = parts.next().unwrap_or("").trim();
            let name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            if !id.is_empty() {
                push_unique_model(&mut out, &mut seen, id, name, None);
            }
        }
    }
    out
}

fn parse_generic_models_output(raw: &str) -> Result<Vec<DiscoveredModel>> {
    let trimmed = raw.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return parse_generic_json_models(trimmed);
    }
    Ok(parse_generic_line_models(raw))
}
