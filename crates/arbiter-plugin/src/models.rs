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
use sha2::{Digest, Sha256};

use crate::provider::{
    CliProvider, ModelSourceMode, ProviderModelEntry, collect_search_paths, collect_shell_env,
    resolve_executable_in_env,
};
use crate::sessions::user_home_dir;

/// 模型缓存默认过期时间（秒）
pub const DEFAULT_MODEL_CACHE_TTL_SECS: i64 = 600;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
static MODEL_CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 校验字符串是否为合法可注入 `--model` 的真实 CLI 模型 ID（拦截展示名、告警词与带括号描述）
pub fn is_valid_cli_model_id(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 256 || s.contains("://") {
        return false;
    }
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    if !s.chars().last().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@'))
    {
        return false;
    }
    let low = s.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "error"
            | "err"
            | "warn"
            | "warning"
            | "info"
            | "note"
            | "tip"
            | "hint"
            | "usage"
            | "model"
            | "models"
            | "available"
            | "fetching"
            | "loading"
            | "default"
            | "none"
            | "null"
            | "nil"
            | "undefined"
            | "unknown"
            | "deprecated"
            | "failed"
            | "failure"
            | "timeout"
            | "retry"
            | "true"
            | "false"
            | "ok"
            | "id"
            | "name"
            | "description"
            | "status"
            | "version"
            | "help"
    ) {
        return false;
    }
    for prefix in [
        "error:",
        "warn:",
        "warning:",
        "info:",
        "note:",
        "tip:",
        "hint:",
        "usage:",
        "error-",
        "warn-",
        "warning-",
    ] {
        if low.starts_with(prefix) {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDiscoveryResult {
    pub provider_id: String,
    pub models: Vec<DiscoveredModel>,
    pub updated_at_unix: i64,
    #[serde(default)]
    pub config_fingerprint: String,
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
    #[serde(default)]
    pub config_fingerprints: HashMap<String, String>,
    #[serde(default)]
    pub env_fingerprints: HashMap<String, String>,
}

impl ModelCache {
    /// 判断指定 Provider 的缓存是否缺失、已超过 TTL 或本机环境网关已变更
    pub fn is_stale(&self, provider_id: &str, ttl_secs: i64) -> bool {
        let Some(entry) = self.entries.get(provider_id) else {
            return true;
        };
        if entry.updated_at_unix <= 0 {
            return true;
        }
        if let Some(stored_env_fp) = self.env_fingerprints.get(provider_id)
            && *stored_env_fp != provider_env_fingerprint(provider_id)
        {
            return true;
        }
        let now = current_unix_secs();
        now.saturating_sub(entry.updated_at_unix) >= ttl_secs.max(0)
    }

    /// 结合完整 Provider 配置（含 `ANTHROPIC_BASE_URL`、自定义模型与来源模式）判断缓存是否失效
    pub fn is_stale_for_provider(&self, provider: &CliProvider, ttl_secs: i64) -> bool {
        if self.is_stale(&provider.id, ttl_secs) {
            return true;
        }
        let expected = provider_model_config_fingerprint(provider);
        self.config_fingerprints.get(&provider.id) != Some(&expected)
    }

    /// 将探测结果与配置摘要指纹写入缓存
    pub fn upsert_discovery(&mut self, provider: &CliProvider, discovery: ModelDiscoveryResult) {
        let fp = if discovery.config_fingerprint.is_empty() {
            provider_model_config_fingerprint(provider)
        } else {
            discovery.config_fingerprint
        };
        self.entries.insert(
            provider.id.clone(),
            ModelCacheEntry {
                models: discovery.models,
                updated_at_unix: discovery.updated_at_unix,
            },
        );
        self.config_fingerprints.insert(provider.id.clone(), fp);
        self.env_fingerprints
            .insert(provider.id.clone(), provider_env_fingerprint(&provider.id));
    }
}

fn sha256_hex_str(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.contains("TOKEN")
        || upper.contains("KEY")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
}

fn feed_env_kv(hasher: &mut Sha256, scope: &str, key: &str, val: &str) {
    hasher.update(scope.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    hasher.update(b"=");
    if is_sensitive_env_key(key) {
        hasher.update(sha256_hex_str(val).as_bytes());
    } else {
        hasher.update(val.as_bytes());
    }
    hasher.update(b"\n");
}

fn feed_provider_gateway_env(hasher: &mut Sha256, provider_id: &str) {
    let shell_env = collect_shell_env();
    let keys: &[&str] = match provider_id {
        "claude" => &[
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ],
        "codex" => &["OPENAI_BASE_URL", "OPENAI_API_KEY", "CODEX_HOME"],
        "gemini" => &["GOOGLE_GEMINI_BASE_URL", "GEMINI_API_KEY", "GEMINI_MODEL"],
        _ => &[],
    };
    for &k in keys {
        if let Ok(v) = std::env::var(k) {
            feed_env_kv(hasher, "proc_env", k, v.trim());
        } else if let Some(v) = shell_env.get(k) {
            feed_env_kv(hasher, "shell_env", k, v.trim());
        }
    }

    let Some(home) = user_home_dir() else {
        return;
    };
    match provider_id {
        "claude" => {
            if let Ok(raw) = fs::read_to_string(home.join(".claude").join("settings.json"))
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
            {
                if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                    feed_env_kv(hasher, "claude_settings", "model", m.trim());
                }
                if let Some(env_obj) = val.get("env").and_then(|v| v.as_object()) {
                    let mut pairs: Vec<_> = env_obj.iter().collect();
                    pairs.sort_by(|a, b| a.0.cmp(b.0));
                    for (k, v) in pairs {
                        if let Some(s) = v.as_str() {
                            feed_env_kv(hasher, "claude_settings_env", k, s.trim());
                        }
                    }
                }
            }
        }
        "codex" => {
            if let Ok(raw) = fs::read_to_string(home.join(".codex").join("config.toml"))
                && let Ok(val) = toml::from_str::<toml::Value>(&raw)
            {
                for k in ["model", "model_provider", "openai_base_url"] {
                    if let Some(s) = val.get(k).and_then(|v| v.as_str()) {
                        feed_env_kv(hasher, "codex_config", k, s.trim());
                    }
                }
            }
        }
        "gemini" => {
            if let Ok(raw) = fs::read_to_string(home.join(".gemini").join("settings.json")) {
                feed_env_kv(hasher, "gemini_settings", "sha256", &sha256_hex_str(&raw));
            }
        }
        "agy" => {
            if let Ok(raw) = fs::read_to_string(
                home.join(".gemini")
                    .join("antigravity-cli")
                    .join("settings.json"),
            ) {
                feed_env_kv(hasher, "agy_settings", "sha256", &sha256_hex_str(&raw));
            }
        }
        _ => {}
    }
}

fn provider_env_fingerprint(provider_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(provider_id.as_bytes());
    hasher.update(b"\n");
    feed_provider_gateway_env(&mut hasher, provider_id);
    format!("{:x}", hasher.finalize())
}

/// 计算单 Provider 的模型来源配置与网关摘要指纹（用于立即失效网关切换后的旧缓存）
pub fn provider_model_config_fingerprint(provider: &CliProvider) -> String {
    let mut hasher = Sha256::new();
    hasher.update(provider.id.as_bytes());
    hasher.update(b"|");
    hasher.update(provider.bin.as_bytes());
    hasher.update(b"|");
    hasher.update(match provider.model_source_mode {
        ModelSourceMode::UserFirstWithProbe => b"user_first_with_probe".as_slice(),
        ModelSourceMode::UserOnly => b"user_only".as_slice(),
    });
    hasher.update(b"|");
    if let Some(probe) = &provider.models_probe {
        hasher.update(probe.as_bytes());
    }
    hasher.update(b"|");
    if let Some(cmd) = &provider.models_cmd {
        for arg in cmd {
            hasher.update(arg.as_bytes());
            hasher.update(b"\0");
        }
    }
    hasher.update(b"|models:");
    for m in &provider.models {
        hasher.update(m.id.as_bytes());
        hasher.update(b":");
        if let Some(l) = &m.label {
            hasher.update(l.as_bytes());
        }
        hasher.update(b":");
        for e in &m.efforts {
            hasher.update(e.as_bytes());
            hasher.update(b",");
        }
        hasher.update(b":");
        if let Some(de) = &m.default_effort {
            hasher.update(de.as_bytes());
        }
        hasher.update(b";");
    }
    let mut env_pairs: Vec<_> = provider.env.iter().collect();
    env_pairs.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in env_pairs {
        feed_env_kv(&mut hasher, "provider_env", k, v.trim());
    }
    feed_provider_gateway_env(&mut hasher, &provider.id);
    format!("{:x}", hasher.finalize())
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn model_cache_path() -> PathBuf {
    arbiter_workspace::arbiter_home().join("model-cache.json")
}

/// 从模型缓存文件加载模型探测缓存
pub fn load_model_cache() -> ModelCache {
    let path = model_cache_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return ModelCache::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// 将模型探测缓存持久化至模型缓存文件
pub fn save_model_cache(cache: &ModelCache) -> Result<()> {
    let path = model_cache_path();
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

/// 实时探测指定 CLI Provider 的可用模型列表（遵循单 Provider 来源优先级，直连 stdio 管道，10s 超时并回收子进程）
pub fn discover_provider_models(provider: &CliProvider) -> Result<ModelDiscoveryResult> {
    if provider.id == "shell" {
        bail!("终端 Shell 不支持模型探测");
    }

    let config_fingerprint = provider_model_config_fingerprint(provider);
    let user_models = models_from_provider_entries(&provider.models);

    if provider.model_source_mode == ModelSourceMode::UserOnly {
        return Ok(ModelDiscoveryResult {
            provider_id: provider.id.clone(),
            models: user_models,
            updated_at_unix: current_unix_secs(),
            config_fingerprint,
        });
    }

    match run_live_model_probe(provider) {
        Some(Ok(probed)) => {
            let merged = merge_user_first_models(user_models, probed);
            if merged.is_empty() {
                bail!("Provider {} 实时探测返回空模型列表", provider.id);
            }
            Ok(ModelDiscoveryResult {
                provider_id: provider.id.clone(),
                models: merged,
                updated_at_unix: current_unix_secs(),
                config_fingerprint,
            })
        }
        Some(Err(err)) => {
            if !user_models.is_empty() {
                Ok(ModelDiscoveryResult {
                    provider_id: provider.id.clone(),
                    models: user_models,
                    updated_at_unix: current_unix_secs(),
                    config_fingerprint,
                })
            } else {
                Err(err)
            }
        }
        None => {
            if !user_models.is_empty() {
                Ok(ModelDiscoveryResult {
                    provider_id: provider.id.clone(),
                    models: user_models,
                    updated_at_unix: current_unix_secs(),
                    config_fingerprint,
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

/// 将用户配置的结构化模型条目转换为去重后的 `DiscoveredModel` 列表
pub fn models_from_provider_entries(entries: &[ProviderModelEntry]) -> Vec<DiscoveredModel> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let id = entry.id.trim();
        if !id.is_empty() && seen.insert(id.to_string()) {
            let label = entry
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let efforts: Vec<String> = entry
                .efforts
                .iter()
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
                .collect();
            let default_effort = entry
                .default_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            out.push(DiscoveredModel {
                id: id.to_string(),
                name: label,
                description: None,
                efforts,
                default_effort,
            });
        }
    }
    out
}

/// 用户配置条目置前，自动探测条目按规范化真实 `id` 去重追加（保留用户自定义展示名与推理强度配置）
pub fn merge_user_first_models(
    user_models: Vec<DiscoveredModel>,
    probed_models: Vec<DiscoveredModel>,
) -> Vec<DiscoveredModel> {
    let mut probed_by_id: HashMap<String, DiscoveredModel> = HashMap::new();
    for pm in &probed_models {
        let key = pm.id.trim().to_string();
        if !key.is_empty() {
            probed_by_id.entry(key).or_insert_with(|| pm.clone());
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(user_models.len() + probed_models.len());
    for mut um in user_models {
        let key = um.id.trim().to_string();
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        um.id = key.clone();
        if let Some(pm) = probed_by_id.get(&key) {
            if um.name.is_none() {
                um.name = pm.name.clone();
            }
            if um.description.is_none() {
                um.description = pm.description.clone();
            }
            if um.efforts.is_empty() && !pm.efforts.is_empty() {
                um.efforts = pm.efforts.clone();
            }
            if um.default_effort.is_none() {
                um.default_effort = pm.default_effort.clone();
            }
        }
        out.push(um);
    }

    for mut pm in probed_models {
        let key = pm.id.trim().to_string();
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        pm.id = key;
        out.push(pm);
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
                "gemini" => {
                    let exe = resolve_executable_in_env(&provider.bin);
                    probe_gemini_models(exe.as_deref(), provider, custom_cmd)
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
        "codex" | "claude" | "agy" | "gemini" | "cursor-agent" | "grok" | "opencode" | "aider" => {
            provider.id.as_str()
        }
        _ => match stem.as_str() {
            "codex" => "codex",
            "claude" => "claude",
            "agy" => "agy",
            "gemini" => "gemini",
            "cursor-agent" | "agent" => "cursor-agent",
            "grok" => "grok",
            "opencode" => "opencode",
            "aider" => "aider",
            _ => return None,
        },
    };

    Some((|| -> Result<Vec<DiscoveredModel>> {
        if effective_kind == "gemini" {
            let exe = resolve_executable_in_env(&provider.bin);
            return probe_gemini_models(exe.as_deref(), provider, None);
        }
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

    let init_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "arbiter",
                    "version": arbiter_workspace::CURRENT_VERSION,
                }
            }
        })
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

fn push_unique_model_ex(
    out: &mut Vec<DiscoveredModel>,
    seen: &mut HashSet<String>,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
    efforts: Vec<String>,
    default_effort: Option<&str>,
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
    let clean_efforts: Vec<String> = efforts
        .into_iter()
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
        .collect();
    let clean_default_effort = default_effort
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    out.push(DiscoveredModel {
        id: clean_id.to_string(),
        name: clean_name,
        description: clean_desc,
        efforts: clean_efforts,
        default_effort: clean_default_effort,
    });
}

fn push_unique_model(
    out: &mut Vec<DiscoveredModel>,
    seen: &mut HashSet<String>,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
) {
    push_unique_model_ex(out, seen, id, name, description, Vec::new(), None);
}

fn read_active_codex_model_provider() -> Option<String> {
    let home = user_home_dir()?;
    let raw = fs::read_to_string(home.join(".codex").join("config.toml")).ok()?;
    let val = toml::from_str::<toml::Value>(&raw).ok()?;
    val.get("model_provider")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_via_proxy_provider(
    item: &Value,
    name: Option<&str>,
    desc: Option<&str>,
) -> Option<String> {
    if let Some(mp) = item
        .get("modelProvider")
        .or_else(|| item.get("model_provider"))
        .or_else(|| item.get("provider"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !mp.eq_ignore_ascii_case("openai")
        && !mp.eq_ignore_ascii_case("chatgpt")
    {
        return Some(mp.to_string());
    }
    for text in [name, desc].into_iter().flatten() {
        let lower = text.to_ascii_lowercase();
        if let Some(pos) = lower.find("via ") {
            let tail = text[pos + 4..].trim();
            let tok = tail
                .split(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | ',' | ';'))
                .next()
                .unwrap_or("")
                .trim();
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        }
    }
    None
}

fn parse_codex_models_result(result: &Value) -> Vec<DiscoveredModel> {
    let active_provider = read_active_codex_model_provider();
    parse_codex_models_result_with_provider(result, active_provider.as_deref())
}

fn parse_codex_models_result_with_provider(
    result: &Value,
    active_model_provider: Option<&str>,
) -> Vec<DiscoveredModel> {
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
            .get("model")
            .or_else(|| item.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| is_valid_cli_model_id(s))
        else {
            continue;
        };
        let name = item
            .get("displayName")
            .or_else(|| item.get("display_name"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str());
        let desc = item.get("description").and_then(|v| v.as_str());

        if let Some(via_provider) = extract_via_proxy_provider(item, name, desc)
            && !active_model_provider.is_some_and(|p| p.eq_ignore_ascii_case(&via_provider))
        {
            continue;
        }

        let efforts: Vec<String> = item
            .get("supportedReasoningEfforts")
            .or_else(|| item.get("efforts"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        e.as_str().or_else(|| {
                            e.get("reasoningEffort")
                                .or_else(|| e.get("effort"))
                                .and_then(|v| v.as_str())
                        })
                    })
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let default_effort = item
            .get("defaultReasoningEffort")
            .or_else(|| item.get("default_effort"))
            .and_then(|v| v.as_str());

        push_unique_model_ex(&mut out, &mut seen, id, name, desc, efforts, default_effort);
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
        let alias = item
            .get("value")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if alias.is_some_and(|a| a.eq_ignore_ascii_case("default")) {
            continue;
        }
        let resolved = item
            .get("resolvedModel")
            .or_else(|| item.get("resolved_model"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(val) = resolved
            .or_else(|| item.get("id").and_then(|v| v.as_str()).map(str::trim))
            .or_else(|| item.get("model").and_then(|v| v.as_str()).map(str::trim))
            .or(alias)
        else {
            continue;
        };
        if !is_valid_cli_model_id(val) {
            continue;
        }
        let name = item
            .get("displayName")
            .or_else(|| item.get("display_name"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str());
        let base_desc = item.get("description").and_then(|v| v.as_str());
        let desc_owned: Option<String> = match (alias, base_desc) {
            (Some(a), Some(d)) if !a.eq_ignore_ascii_case("default") && a != val && !d.contains(a) => {
                Some(format!("{d} · 别名: {a}"))
            }
            (Some(a), None) if !a.eq_ignore_ascii_case("default") && a != val => {
                Some(format!("别名: {a}"))
            }
            (_, Some(d)) => Some(d.to_string()),
            _ => None,
        };
        push_unique_model(&mut out, &mut seen, val, name, desc_owned.as_deref());
    }
    out
}

fn looks_like_model_id_token(id: &str) -> bool {
    id.contains('-')
        || id.contains('_')
        || id.contains('.')
        || id.contains('/')
        || id.contains(':')
        || id.chars().any(|c| c.is_ascii_digit())
}

fn parse_agy_models_output(raw: &str) -> Vec<DiscoveredModel> {
    let clean = strip_ansi_and_zw(raw);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in clean.lines() {
        let seg = line.rsplit('\r').next().unwrap_or(line).trim();
        let low = seg.to_ascii_lowercase();
        if seg.is_empty()
            || low.contains("fetching available models")
            || low.starts_with("available models")
            || seg.starts_with("---")
            || seg.starts_with("===")
        {
            continue;
        }
        let trimmed = seg
            .trim_start_matches(['*', '-', '•', '│', '|'])
            .trim();
        let (id, name, has_explicit_sep) = if let Some((l, r)) = trimmed.split_once(" - ") {
            (l.trim(), Some(r.trim()).filter(|s| !s.is_empty()), true)
        } else {
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let id = parts.next().unwrap_or("").trim();
            let rest = parts.next().map(str::trim).filter(|s| !s.is_empty());
            let explicit = trimmed.contains("  ") || trimmed.contains('\t');
            (id, rest, explicit)
        };
        if !is_valid_cli_model_id(id) {
            continue;
        }
        if let Some(n) = name
            && n.starts_with('(')
            && !has_explicit_sep
            && !looks_like_model_id_token(id)
        {
            continue;
        }
        if name.is_some() && !has_explicit_sep && !looks_like_model_id_token(id) {
            continue;
        }
        push_unique_model(&mut out, &mut seen, id, name, None);
    }
    out
}

fn gemini_preset_models() -> Vec<DiscoveredModel> {
    [
        ("gemini-2.5-pro", "Gemini 2.5 Pro"),
        ("gemini-2.5-flash", "Gemini 2.5 Flash"),
        ("gemini-2.5-flash-lite", "Gemini 2.5 Flash Lite"),
        ("gemini-2.0-flash", "Gemini 2.0 Flash"),
    ]
    .into_iter()
    .map(|(id, label)| DiscoveredModel {
        id: id.to_string(),
        name: Some(label.to_string()),
        description: None,
        efforts: Vec::new(),
        default_effort: None,
    })
    .collect()
}

fn read_native_gemini_model_for_probe() -> Option<String> {
    let home = user_home_dir()?;
    let raw = fs::read_to_string(home.join(".gemini").join("settings.json")).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let model = val
        .get("model")
        .and_then(|m| m.get("name").or(Some(m)))
        .and_then(|v| v.as_str())
        .map(str::trim)?;
    is_valid_cli_model_id(model).then(|| model.to_string())
}

fn probe_gemini_models(
    bin_path: Option<&Path>,
    provider: &CliProvider,
    custom_cmd: Option<&[String]>,
) -> Result<Vec<DiscoveredModel>> {
    if let Some(cmd_spec) = custom_cmd {
        let (exe, args) = resolve_cmd_bin_and_args(provider, cmd_spec)?;
        let mut cmd = build_probe_command(&exe, provider, false);
        cmd.args(args);
        let out = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)?;
        return parse_generic_models_output(&out);
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(native_model) = read_native_gemini_model_for_probe() {
        push_unique_model(&mut out, &mut seen, &native_model, None, None);
    }

    if let Some(exe) = bin_path {
        let mut help_cmd = build_probe_command(exe, provider, false);
        help_cmd.arg("--help");
        if let Ok(help_out) = run_oneshot_stdout(&mut help_cmd, Duration::from_secs(3)) {
            let probe_args: Option<&[&str]> = if help_out.contains("--list-models") {
                Some(&["--list-models"])
            } else if help_out
                .lines()
                .any(|l| l.trim_start().starts_with("models "))
            {
                Some(&["models"])
            } else {
                None
            };
            if let Some(args) = probe_args {
                let mut cmd = build_probe_command(exe, provider, false);
                cmd.args(args);
                if let Ok(raw) = run_oneshot_stdout(&mut cmd, PROBE_TIMEOUT)
                    && let Ok(parsed) = parse_generic_models_output(&raw)
                {
                    for m in parsed {
                        if is_valid_cli_model_id(&m.id) {
                            push_unique_model_ex(
                                &mut out,
                                &mut seen,
                                &m.id,
                                m.name.as_deref(),
                                m.description.as_deref(),
                                m.efforts,
                                m.default_effort.as_deref(),
                            );
                        }
                    }
                }
            }
        }
    }

    for preset in gemini_preset_models() {
        push_unique_model(
            &mut out,
            &mut seen,
            &preset.id,
            preset.name.as_deref(),
            preset.description.as_deref(),
        );
    }
    Ok(out)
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
        if seg.is_empty() || seg.starts_with("---") || seg.starts_with("===") || seg.ends_with(':') {
            continue;
        }
        let low = seg.to_ascii_lowercase();
        if low.starts_with("available ")
            || low.starts_with("no models")
            || low.starts_with("fetching")
            || low.starts_with("loading")
            || low.starts_with("tip:")
            || low.starts_with("usage:")
            || low.starts_with("warning")
            || low.starts_with("error")
        {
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
            if is_valid_cli_model_id(clean_id) {
                push_unique_model(&mut out, &mut seen, clean_id, Some(name), None);
            }
        } else {
            let mut parts = item.splitn(2, char::is_whitespace);
            let id = parts.next().unwrap_or("").trim();
            let name = parts.next().map(str::trim).filter(|s| !s.is_empty());
            let has_explicit_sep = item.contains("  ") || item.contains('\t');
            if is_valid_cli_model_id(id)
                && (name.is_none() || has_explicit_sep || looks_like_model_id_token(id))
            {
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
