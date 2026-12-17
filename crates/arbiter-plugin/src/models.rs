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
    is_hermes_provider, resolve_executable_in_env,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_provider: Option<String>,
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
            && *stored_env_fp != provider_env_fingerprint(provider_id, None)
        {
            return true;
        }
        let now = current_unix_secs();
        now.saturating_sub(entry.updated_at_unix) >= ttl_secs.max(0)
    }

    /// 结合完整 Provider 配置（含 `ANTHROPIC_BASE_URL`、自定义模型与来源模式）判断缓存是否失效
    pub fn is_stale_for_provider(&self, provider: &CliProvider, ttl_secs: i64) -> bool {
        let Some(entry) = self.entries.get(&provider.id) else {
            return true;
        };
        if entry.updated_at_unix <= 0 {
            return true;
        }
        if let Some(stored_env_fp) = self.env_fingerprints.get(&provider.id)
            && *stored_env_fp != provider_env_fingerprint(&provider.id, Some(provider))
        {
            return true;
        }
        let now = current_unix_secs();
        if now.saturating_sub(entry.updated_at_unix) >= ttl_secs.max(0) {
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
            .insert(provider.id.clone(), provider_env_fingerprint(&provider.id, Some(provider)));
    }
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn sha256_hex_str(raw: &str) -> String {
    sha256_hex_bytes(raw.as_bytes())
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

fn feed_provider_gateway_env(
    hasher: &mut Sha256,
    provider_id: &str,
    provider: Option<&CliProvider>,
) {
    let shell_env = collect_shell_env();
    let is_hermes =
        provider.is_some_and(is_hermes_provider) || provider_id.eq_ignore_ascii_case("hermes");
    let keys: &[&str] = if provider_id == "claude" {
        &[
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ]
    } else if provider_id == "codex" {
        &["OPENAI_BASE_URL", "OPENAI_API_KEY", "CODEX_HOME"]
    } else if is_hermes {
        &["HERMES_HOME"]
    } else {
        &[]
    };
    for &k in keys {
        if let Ok(v) = std::env::var(k) {
            feed_env_kv(hasher, "proc_env", k, v.trim());
        } else if let Some(v) = shell_env.get(k) {
            feed_env_kv(hasher, "shell_env", k, v.trim());
        }
    }

    if is_hermes {
        let home = provider
            .map(hermes_home_path_for_provider)
            .unwrap_or_else(hermes_home_path);
        feed_env_kv(hasher, "hermes_home", "path", &home.to_string_lossy());
        for relative in [
            "config.yaml",
            "provider_models_cache.json",
            "cache/model_catalog.json",
            "cache/reasoning_caps.json",
        ] {
            let fingerprint = fs::read(home.join(relative))
                .map(|bytes| sha256_hex_bytes(&bytes))
                .unwrap_or_else(|_| "missing".to_string());
            feed_env_kv(hasher, "hermes_file", relative, &fingerprint);
        }
        feed_env_kv(hasher, "hermes_probe_schema", "v", "2");
        return;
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

pub(crate) fn hermes_home_path() -> PathBuf {
    std::env::var_os("HERMES_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| user_home_dir().unwrap_or_default().join(".hermes"))
}

pub fn hermes_home_path_for_provider(provider: &CliProvider) -> PathBuf {
    if let Some(home) = provider
        .env
        .get("HERMES_HOME")
        .map(|path| path.trim())
        .filter(|path| !path.is_empty())
    {
        return PathBuf::from(home);
    }
    hermes_home_path()
}

pub(crate) fn parse_hermes_yaml(raw: &str) -> Result<Value> {
    let mut opts = serde_saphyr::Options::default();
    opts.emit_comments = false;
    opts.duplicate_keys = serde_saphyr::DuplicateKeyPolicy::LastWins;
    serde_saphyr::from_str_with_options(raw, opts).map_err(anyhow::Error::from)
}

fn provider_env_fingerprint(provider_id: &str, provider: Option<&CliProvider>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(provider_id.as_bytes());
    hasher.update(b"\n");
    feed_provider_gateway_env(&mut hasher, provider_id, provider);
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
    feed_provider_gateway_env(&mut hasher, &provider.id, Some(provider));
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
            if merged.is_empty() && provider.id != "hermes" && bin_stem(&provider.bin) != "hermes" {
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
            if !user_models.is_empty() && provider.id != "hermes" && bin_stem(&provider.bin) != "hermes" {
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
                inference_provider: None,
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
            match probed_by_id.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    if entry.get().inference_provider.is_none() {
                        entry.get_mut().inference_provider = pm.inference_provider.clone();
                    }
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(pm.clone());
                }
            }
        }
    }

    let mut out_index: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<DiscoveredModel> =
        Vec::with_capacity(user_models.len() + probed_models.len());
    for mut um in user_models {
        let key = um.id.trim().to_string();
        if key.is_empty() {
            continue;
        }
        if let Some(&idx) = out_index.get(&key) {
            if out[idx].inference_provider.is_none() {
                out[idx].inference_provider = um.inference_provider;
            }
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
            if um.inference_provider.is_none() {
                um.inference_provider = pm.inference_provider.clone();
            }
        }
        out_index.insert(key, out.len());
        out.push(um);
    }

    for mut pm in probed_models {
        let key = pm.id.trim().to_string();
        if key.is_empty() {
            continue;
        }
        if let Some(&idx) = out_index.get(&key) {
            let existing = &mut out[idx];
            if existing.name.is_none() {
                existing.name = pm.name;
            }
            if existing.description.is_none() {
                existing.description = pm.description;
            }
            if existing.efforts.is_empty() && !pm.efforts.is_empty() {
                existing.efforts = pm.efforts;
            }
            if existing.default_effort.is_none() {
                existing.default_effort = pm.default_effort;
            }
            if existing.inference_provider.is_none() {
                existing.inference_provider = pm.inference_provider;
            }
            continue;
        }
        pm.id = key.clone();
        out_index.insert(key, out.len());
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

fn extract_hermes_efforts_array(val: &Value) -> Vec<String> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

#[derive(Default)]
struct HermesReasoningCaps {
    exact: HashMap<String, Vec<String>>,
    short: HashMap<String, Vec<String>>,
}

impl HermesReasoningCaps {
    fn from_value(root: &Value) -> Result<Self> {
        let Some(object) = root.as_object() else {
            bail!("Hermes reasoning_caps.json 顶层必须是映射对象");
        };
        let mut canonical_entries: Vec<(&str, Vec<String>)> = Vec::new();
        let mut alias_entries: Vec<(&str, Vec<String>)> = Vec::new();

        for (key, value) in object {
            if key == "caps" {
                if !value.is_null() {
                    let caps = value
                        .as_object()
                        .context("Hermes reasoning_caps.json 的 caps 必须是映射对象")?;
                    collect_reasoning_caps_map(caps, &mut canonical_entries, &mut alias_entries);
                }
                continue;
            }
            let Some(entry_obj) = value.as_object() else {
                continue;
            };
            if let Some(caps_val) = entry_obj.get("caps") {
                if !caps_val.is_null() {
                    let caps = caps_val
                        .as_object()
                        .context("Hermes reasoning_caps.json 的 caps 必须是映射对象")?;
                    collect_reasoning_caps_map(caps, &mut canonical_entries, &mut alias_entries);
                }
            } else if entry_obj.contains_key("supported_efforts")
                || entry_obj.contains_key("supports_reasoning")
            {
                push_reasoning_cap_entry(key, entry_obj, &mut canonical_entries, &mut alias_entries);
            }
        }

        let mut table = Self::default();
        for (raw_id, efforts) in canonical_entries {
            table.insert(raw_id, efforts);
        }
        for (raw_id, efforts) in alias_entries {
            table.insert(raw_id, efforts);
        }
        Ok(table)
    }

    fn insert(&mut self, raw_id: &str, efforts: Vec<String>) {
        if efforts.is_empty() {
            return;
        }
        let cleaned = raw_id.trim().trim_start_matches('~').trim();
        if cleaned.is_empty() {
            return;
        }
        let exact_key = cleaned.to_ascii_lowercase();
        self.exact.entry(exact_key).or_insert_with(|| efforts.clone());

        if let Some((_, short)) = cleaned.rsplit_once('/') {
            let short_key = short.trim().to_ascii_lowercase();
            if !short_key.is_empty() {
                self.short.entry(short_key).or_insert(efforts);
            }
        }
    }

    fn lookup(&self, model_id: &str) -> Option<&[String]> {
        let cleaned = model_id.trim();
        if cleaned.is_empty() {
            return None;
        }
        let exact_key = cleaned.to_ascii_lowercase();
        if let Some(efforts) = self.exact.get(&exact_key) {
            return Some(efforts.as_slice());
        }
        let short_key = cleaned
            .rsplit_once('/')
            .map(|(_, s)| s.trim())
            .unwrap_or(cleaned)
            .to_ascii_lowercase();
        if let Some(efforts) = self.exact.get(&short_key) {
            return Some(efforts.as_slice());
        }
        self.short.get(&short_key).map(Vec::as_slice)
    }
}

fn push_reasoning_cap_entry<'a>(
    raw_id: &'a str,
    cap_obj: &serde_json::Map<String, Value>,
    canonical: &mut Vec<(&'a str, Vec<String>)>,
    aliases: &mut Vec<(&'a str, Vec<String>)>,
) {
    if cap_obj.get("supports_reasoning").and_then(Value::as_bool) == Some(false) {
        return;
    }
    let Some(efforts_val) = cap_obj.get("supported_efforts") else {
        return;
    };
    let efforts = extract_hermes_efforts_array(efforts_val);
    if efforts.is_empty() {
        return;
    }
    if raw_id.trim_start().starts_with('~') {
        aliases.push((raw_id, efforts));
    } else {
        canonical.push((raw_id, efforts));
    }
}

fn collect_reasoning_caps_map<'a>(
    caps: &'a serde_json::Map<String, Value>,
    canonical: &mut Vec<(&'a str, Vec<String>)>,
    aliases: &mut Vec<(&'a str, Vec<String>)>,
) {
    for (model_id, detail) in caps {
        if let Some(cap_obj) = detail.as_object() {
            push_reasoning_cap_entry(model_id, cap_obj, canonical, aliases);
        }
    }
}

fn push_hermes_model_with_options(
    value: &Value,
    fallback_id: Option<&str>,
    allow_name_as_id: bool,
    out: &mut Vec<DiscoveredModel>,
) {
    let id = value
        .as_str()
        .map(str::trim)
        .filter(|id| is_valid_cli_model_id(id))
        .or_else(|| {
            ["id", "model_id", "model"].iter().find_map(|key| {
                value
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| is_valid_cli_model_id(id))
            })
        })
        .or_else(|| {
            if allow_name_as_id {
                value
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| is_valid_cli_model_id(id))
            } else {
                None
            }
        })
        .or_else(|| {
            fallback_id
                .map(str::trim)
                .filter(|id| is_valid_cli_model_id(id))
        });
    if let Some(id) = id {
        let efforts = value
            .get("supported_efforts")
            .or_else(|| value.get("efforts"))
            .map(extract_hermes_efforts_array)
            .unwrap_or_default();
        let default_effort = value
            .get("default_effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(DiscoveredModel {
            id: id.to_string(),
            name: value
                .get("name")
                .or_else(|| value.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            efforts,
            default_effort,
            inference_provider: None,
        });
    }
}

fn push_hermes_model(value: &Value, fallback_id: Option<&str>, out: &mut Vec<DiscoveredModel>) {
    push_hermes_model_with_options(value, fallback_id, false, out);
}

fn collect_hermes_model_entries(value: &Value, out: &mut Vec<DiscoveredModel>) {
    match value {
        Value::Array(items) => {
            for item in items {
                push_hermes_model(item, None, out);
            }
        }
        Value::Object(object) => {
            for (id, detail) in object {
                if matches!(id.as_str(), "updated_at" | "metadata" | "providers" | "models") {
                    continue;
                }
                push_hermes_model(detail, Some(id), out);
            }
        }
        _ => {}
    }
}

fn collect_hermes_provider_config_model_entries(value: &Value, out: &mut Vec<DiscoveredModel>) {
    match value {
        Value::Array(items) => {
            for item in items {
                push_hermes_model_with_options(item, None, true, out);
            }
        }
        Value::Object(object) => {
            for (id, detail) in object {
                if matches!(id.as_str(), "updated_at" | "metadata" | "providers" | "models") {
                    continue;
                }
                push_hermes_model(detail, Some(id), out);
            }
        }
        _ => {}
    }
}

fn hermes_custom_provider_slug(raw: &str) -> String {
    let normalized = raw.trim().to_lowercase().replace(' ', "-");
    if normalized.starts_with("custom:") {
        normalized
    } else {
        format!("custom:{normalized}")
    }
}

fn hermes_config_provider_key_matches(config_key: &str, active_provider: &str) -> bool {
    let key = config_key.trim();
    let active = active_provider.trim();
    if key.is_empty() || active.is_empty() {
        return false;
    }
    let key_lower = key.to_lowercase();
    let active_lower = active.to_lowercase();
    if key_lower == active_lower {
        return true;
    }
    if active_lower.starts_with("custom:") {
        let active_slug = hermes_custom_provider_slug(active);
        return hermes_custom_provider_slug(key) == active_slug;
    }
    if key_lower.starts_with("custom:") {
        return hermes_custom_provider_slug(key) == hermes_custom_provider_slug(active);
    }
    false
}

fn hermes_provider_alias(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 判断模型 ID 是否为 Hermes 原生路由形式（`provider:model` 限定串或 `moa:` 预设）
///
/// 仅当冒号位于模型路径之前且前缀是提供方标识时视为原生路由；
/// `vendor/demo:free` 这类 `:标签` 后缀仍应走缓存归属解析。
pub fn hermes_model_uses_native_routing(model_id: &str) -> bool {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.to_ascii_lowercase().starts_with("moa:") {
        return true;
    }
    let Some(colon) = trimmed.find(':') else {
        return false;
    };
    let prefix = &trimmed[..colon];
    let rest = &trimmed[colon + 1..];
    if prefix.is_empty() || rest.is_empty() || prefix.contains('/') {
        return false;
    }
    if let Some(slash) = trimmed.find('/')
        && slash < colon
    {
        return false;
    }
    prefix
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn normalize_provider_url(raw: &str) -> Option<String> {
    let normalized = raw.trim().trim_end_matches('/').to_ascii_lowercase();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn register_provider_url_fields(
    entry: &Value,
    alias: &str,
    url_provider_map: &mut HashMap<String, String>,
) {
    let Some(obj) = entry.as_object() else {
        return;
    };
    for key in ["api", "url", "base_url"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str)
            && let Some(normalized) = normalize_provider_url(raw)
        {
            url_provider_map
                .entry(normalized)
                .or_insert_with(|| alias.to_string());
        }
    }
}

fn lookup_provider_url_in_entry(
    entry: &serde_json::Map<String, Value>,
    url_provider_map: &HashMap<String, String>,
) -> Option<String> {
    for key in ["base_url", "api", "url"] {
        if let Some(raw) = entry.get(key).and_then(Value::as_str)
            && let Some(normalized) = normalize_provider_url(raw)
            && let Some(alias) = url_provider_map.get(&normalized)
        {
            return Some(alias.clone());
        }
    }
    None
}

fn assign_missing_inference_provider(models: &mut [DiscoveredModel], provider: Option<&str>) {
    let Some(provider) = provider.map(str::trim).filter(|p| !p.is_empty()) else {
        return;
    };
    for model in models {
        if model.inference_provider.is_none() {
            model.inference_provider = Some(provider.to_string());
        }
    }
}

fn collect_hermes_catalog_models(
    value: &Value,
    active_provider: Option<&str>,
    disabled_aliases: &HermesDisabledAliases,
    out: &mut Vec<DiscoveredModel>,
) {
    if value.is_array() {
        let mut collected = Vec::new();
        collect_hermes_model_entries(value, &mut collected);
        assign_missing_inference_provider(&mut collected, None);
        out.extend(collected);
        return;
    }
    let Some(object) = value.as_object() else {
        return;
    };
    let top_level_provider = active_provider
        .map(str::trim)
        .filter(|p| {
            (p.eq_ignore_ascii_case("openrouter") || p.eq_ignore_ascii_case("nous"))
                && !disabled_aliases.is_alias_disabled(p)
        })
        .map(str::to_string);
    if let Some(models) = object.get("models") {
        let mut collected = Vec::new();
        collect_hermes_model_entries(models, &mut collected);
        assign_missing_inference_provider(&mut collected, top_level_provider.as_deref());
        out.extend(collected);
    }
    if let Some(providers) = object.get("providers").and_then(Value::as_object) {
        if let Some(active) = active_provider {
            for (key, provider) in providers {
                if disabled_aliases.is_alias_disabled(key) {
                    continue;
                }
                if hermes_config_provider_key_matches(key, active)
                    && let Some(models) = provider.get("models")
                {
                    let mut collected = Vec::new();
                    collect_hermes_model_entries(models, &mut collected);
                    let alias = hermes_provider_alias(key);
                    assign_missing_inference_provider(&mut collected, alias.as_deref());
                    out.extend(collected);
                }
            }
        }
        for (key, provider) in providers {
            if disabled_aliases.is_alias_disabled(key)
                || active_provider
                    .is_some_and(|active| hermes_config_provider_key_matches(key, active))
            {
                continue;
            }
            if let Some(models) = provider.get("models") {
                let mut collected = Vec::new();
                collect_hermes_model_entries(models, &mut collected);
                let alias = hermes_provider_alias(key);
                assign_missing_inference_provider(&mut collected, alias.as_deref());
                out.extend(collected);
            }
        }
    }
}

fn collect_hermes_provider_config_entry_models(value: &Value, out: &mut Vec<DiscoveredModel>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_hermes_provider_config_entry_models(item, out);
            }
        }
        Value::Object(object) => {
            // 单条提供方配置只读取模型字段，绝不把 api_key/元数据等标量字段当模型 ID
            for key in ["default", "model", "default_model"] {
                if let Some(model) = object.get(key) {
                    push_hermes_model(model, None, out);
                }
            }
            if let Some(models) = object.get("models") {
                collect_hermes_provider_config_model_entries(models, out);
            }
        }
        _ => {}
    }
}

fn hermes_custom_provider_alias(map_key: Option<&str>, entry: &Value) -> Option<String> {
    entry
        .as_object()
        .and_then(|obj| {
            ["provider_key", "name", "id", "provider"]
                .iter()
                .find_map(|key| {
                    obj.get(*key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                })
        })
        .or_else(|| {
            map_key
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_string)
        })
}

fn hermes_flag_is_false(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => !*flag,
        Value::Number(num) => num.as_i64() == Some(0),
        Value::String(raw) => matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no" | "off" | "disabled" | "inactive"
        ),
        _ => false,
    }
}

fn hermes_flag_is_true(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(num) => num.as_i64() == Some(1),
        Value::String(raw) => matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on" | "disabled" | "inactive"
        ),
        _ => false,
    }
}

/// 判断对象是单条提供方配置（含提供方名/端点/模型等字段），而非别名映射
fn hermes_object_is_single_provider_config(obj: &serde_json::Map<String, Value>) -> bool {
    const SCALAR_CONFIG_KEYS: &[&str] = &[
        "provider_key",
        "name",
        "id",
        "provider",
        "api_key",
        "api",
        "url",
        "base_url",
        "default",
        "default_model",
        "model",
        "enabled",
        "enable",
        "disabled",
        "disable",
        "active",
        "status",
    ];
    if SCALAR_CONFIG_KEYS.iter().any(|key| {
        obj.get(*key)
            .is_some_and(|value| value.is_string() || value.is_number() || value.is_boolean())
    }) {
        return true;
    }
    obj.get("models")
        .is_some_and(|value| value.is_array() || value.is_object())
}

fn hermes_provider_entry_disabled(entry: &Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    if obj.get("enabled").is_some_and(hermes_flag_is_false)
        || obj.get("enable").is_some_and(hermes_flag_is_false)
        || obj.get("disabled").is_some_and(hermes_flag_is_true)
        || obj.get("disable").is_some_and(hermes_flag_is_true)
        || obj.get("active").is_some_and(hermes_flag_is_false)
    {
        return true;
    }
    obj.get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| {
            matches!(
                status.trim().to_ascii_lowercase().as_str(),
                "disabled" | "inactive" | "off"
            )
        })
}

fn register_hermes_config_providers_urls(
    providers: &serde_json::Map<String, Value>,
    url_provider_map: &mut HashMap<String, String>,
) {
    for (key, entry) in providers {
        if hermes_provider_entry_disabled(entry) {
            continue;
        }
        if let Some(alias) = hermes_provider_alias(key) {
            register_provider_url_fields(entry, &alias, url_provider_map);
        }
    }
}

fn register_hermes_custom_provider_url_entry(
    map_key: Option<&str>,
    entry: &Value,
    url_provider_map: &mut HashMap<String, String>,
) {
    if hermes_provider_entry_disabled(entry) {
        return;
    }
    if let Some(raw_name) = hermes_custom_provider_alias(map_key, entry) {
        let alias = hermes_custom_provider_slug(&raw_name);
        register_provider_url_fields(entry, &alias, url_provider_map);
    }
}

fn register_hermes_custom_provider_urls(
    value: &Value,
    url_provider_map: &mut HashMap<String, String>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                register_hermes_custom_provider_url_entry(None, item, url_provider_map);
            }
        }
        Value::Object(map) => {
            if hermes_object_is_single_provider_config(map) {
                register_hermes_custom_provider_url_entry(None, value, url_provider_map);
            } else {
                for (key, item) in map {
                    register_hermes_custom_provider_url_entry(Some(key), item, url_provider_map);
                }
            }
        }
        _ => {}
    }
}

/// 配置中已禁用（`enabled: false` / `disabled: true` 等）提供方别名集合及 URL 反查表
#[derive(Default)]
struct HermesDisabledAliases {
    aliases: HashSet<String>,
    url_aliases: HashMap<String, String>,
}

impl HermesDisabledAliases {
    fn insert_alias(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        self.aliases.insert(lower.clone());
        if lower.starts_with("custom:") {
            self.aliases.insert(hermes_custom_provider_slug(&lower));
            if let Some(rest) = lower.strip_prefix("custom:") {
                self.aliases.insert(rest.to_string());
            }
        }
    }

    fn insert_url_fields(&mut self, entry: &Value, alias: &str) {
        register_provider_url_fields(entry, alias, &mut self.url_aliases);
    }

    fn insert_url_fields_with_optional_alias(&mut self, entry: &Value, alias: Option<&str>) {
        register_provider_url_fields(entry, alias.unwrap_or(""), &mut self.url_aliases);
    }

    fn is_alias_disabled(&self, alias: &str) -> bool {
        let trimmed = alias.trim();
        trimmed.is_empty() || self.aliases.contains(&trimmed.to_ascii_lowercase())
    }

    fn is_cache_key_disabled(
        &self,
        provider_key: &str,
        url_provider_map: &HashMap<String, String>,
    ) -> bool {
        let key = provider_key.trim();
        if key.is_empty() {
            return false;
        }
        if let Some(rest) = key.strip_prefix("custom:")
            && (rest.contains("://") || rest.contains('#'))
        {
            let url_part = rest.split('#').next().unwrap_or(rest);
            let Some(normalized) = normalize_provider_url(url_part) else {
                return false;
            };
            if let Some(alias) = url_provider_map.get(&normalized) {
                return self.is_alias_disabled(alias);
            }
            return self.url_aliases.contains_key(&normalized);
        }
        self.is_alias_disabled(key)
    }
}

fn collect_disabled_custom_provider_entry(
    map_key: Option<&str>,
    entry: &Value,
    disabled: &mut HermesDisabledAliases,
) {
    if !hermes_provider_entry_disabled(entry) {
        return;
    }
    if let Some(key) = map_key {
        disabled.insert_alias(key);
    }
    if let Some(raw) = hermes_custom_provider_alias(map_key, entry) {
        let slug = hermes_custom_provider_slug(&raw);
        disabled.insert_alias(&raw);
        disabled.insert_alias(&slug);
        disabled.insert_url_fields(entry, &slug);
    }
    if let Some(obj) = entry.as_object() {
        for key in ["provider_key", "name", "id", "provider"] {
            if let Some(value) = obj.get(key).and_then(Value::as_str) {
                let trimmed = value.trim();
                if !trimmed.is_empty()
                    && !trimmed.eq_ignore_ascii_case("custom")
                    && !trimmed.eq_ignore_ascii_case("auto")
                {
                    disabled.insert_alias(trimmed);
                    disabled.insert_alias(&hermes_custom_provider_slug(trimmed));
                }
            }
        }
    }
}

fn collect_disabled_custom_provider_aliases(value: &Value, disabled: &mut HermesDisabledAliases) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_disabled_custom_provider_entry(None, item, disabled);
            }
        }
        Value::Object(map) => {
            if hermes_object_is_single_provider_config(map) {
                collect_disabled_custom_provider_entry(None, value, disabled);
            } else {
                for (key, item) in map {
                    collect_disabled_custom_provider_entry(Some(key), item, disabled);
                }
            }
        }
        _ => {}
    }
}

fn collect_disabled_fallback_provider_entry(
    map_key: Option<&str>,
    entry: &Value,
    disabled: &mut HermesDisabledAliases,
) {
    if !hermes_provider_entry_disabled(entry) {
        return;
    }
    let mut alias: Option<String> = None;
    if let Some(obj) = entry.as_object()
        && let Some(raw_provider) = obj
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|provider| !provider.is_empty() && !provider.eq_ignore_ascii_case("auto"))
    {
        if raw_provider.eq_ignore_ascii_case("custom") {
            alias = map_key.and_then(hermes_provider_alias).or_else(|| {
                hermes_custom_provider_alias(None, entry)
                    .filter(|raw| !raw.eq_ignore_ascii_case("custom"))
                    .map(|raw| hermes_custom_provider_slug(&raw))
            });
        } else {
            alias = Some(raw_provider.to_string());
        }
    }
    if alias.is_none() {
        alias = map_key.and_then(hermes_provider_alias);
    }
    if let Some(alias) = alias.as_deref() {
        disabled.insert_alias(alias);
        if alias.to_ascii_lowercase().starts_with("custom:") {
            disabled.insert_alias(&hermes_custom_provider_slug(alias));
        }
    }
    disabled.insert_url_fields_with_optional_alias(entry, alias.as_deref());
}

fn collect_disabled_fallback_aliases(value: &Value, disabled: &mut HermesDisabledAliases) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_disabled_fallback_provider_entry(None, item, disabled);
            }
        }
        Value::Object(obj) => {
            if obj.contains_key("provider") || hermes_object_is_single_provider_config(obj) {
                collect_disabled_fallback_provider_entry(None, value, disabled);
            } else {
                for (key, entry) in obj {
                    collect_disabled_fallback_provider_entry(Some(key), entry, disabled);
                }
            }
        }
        _ => {}
    }
}

fn collect_disabled_hermes_config_aliases(
    config: &serde_json::Map<String, Value>,
) -> HermesDisabledAliases {
    let mut disabled = HermesDisabledAliases::default();
    if let Some(providers) = config.get("providers").and_then(Value::as_object) {
        for (key, entry) in providers {
            if !hermes_provider_entry_disabled(entry) {
                continue;
            }
            if let Some(alias) = hermes_provider_alias(key) {
                disabled.insert_alias(&alias);
                disabled.insert_url_fields(entry, &alias);
            }
        }
    }
    if let Some(custom) = config.get("custom_providers") {
        collect_disabled_custom_provider_aliases(custom, &mut disabled);
    }
    if let Some(fallbacks) = config.get("fallback_providers") {
        collect_disabled_fallback_aliases(fallbacks, &mut disabled);
    }
    disabled
}

fn collect_hermes_config_providers(
    providers: &serde_json::Map<String, Value>,
    active_provider: Option<&str>,
    active_out: &mut Vec<DiscoveredModel>,
    other_out: &mut Vec<DiscoveredModel>,
) {
    for (key, entry) in providers {
        if hermes_provider_entry_disabled(entry) {
            continue;
        }
        let alias = hermes_provider_alias(key);
        let mut collected = Vec::new();
        collect_hermes_provider_config_entry_models(entry, &mut collected);
        assign_missing_inference_provider(&mut collected, alias.as_deref());
        if active_provider
            .is_some_and(|active| hermes_config_provider_key_matches(key, active))
        {
            active_out.extend(collected);
        } else {
            other_out.extend(collected);
        }
    }
}

fn collect_hermes_custom_provider_entry(
    map_key: Option<&str>,
    entry: &Value,
    active_provider: Option<&str>,
    active_out: &mut Vec<DiscoveredModel>,
    other_out: &mut Vec<DiscoveredModel>,
) {
    if hermes_provider_entry_disabled(entry) {
        return;
    }
    let alias = hermes_custom_provider_alias(map_key, entry).map(|raw| hermes_custom_provider_slug(&raw));
    let mut collected = Vec::new();
    collect_hermes_provider_config_entry_models(entry, &mut collected);
    assign_missing_inference_provider(&mut collected, alias.as_deref());
    let is_active = active_provider.is_some_and(|active| {
        alias
            .as_deref()
            .is_some_and(|alias| hermes_config_provider_key_matches(alias, active))
    });
    if is_active {
        active_out.extend(collected);
    } else {
        other_out.extend(collected);
    }
}

fn collect_hermes_custom_providers(
    value: &Value,
    active_provider: Option<&str>,
    active_out: &mut Vec<DiscoveredModel>,
    other_out: &mut Vec<DiscoveredModel>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_hermes_custom_provider_entry(
                    None,
                    item,
                    active_provider,
                    active_out,
                    other_out,
                );
            }
        }
        Value::Object(map) => {
            if hermes_object_is_single_provider_config(map) {
                collect_hermes_custom_provider_entry(
                    None,
                    value,
                    active_provider,
                    active_out,
                    other_out,
                );
            } else {
                for (key, item) in map {
                    collect_hermes_custom_provider_entry(
                        Some(key),
                        item,
                        active_provider,
                        active_out,
                        other_out,
                    );
                }
            }
        }
        Value::String(name) => {
            let alias = hermes_custom_provider_slug(name);
            let mut collected = Vec::new();
            collect_hermes_provider_config_entry_models(value, &mut collected);
            assign_missing_inference_provider(&mut collected, Some(&alias));
            let is_active = active_provider.is_some_and(|active| {
                hermes_config_provider_key_matches(&alias, active)
            });
            if is_active {
                active_out.extend(collected);
            } else {
                other_out.extend(collected);
            }
        }
        _ => {}
    }
}

fn fallback_entry_hits_disabled_url(
    obj: &serde_json::Map<String, Value>,
    disabled_aliases: &HermesDisabledAliases,
) -> bool {
    for key in ["base_url", "api", "url"] {
        if let Some(raw) = obj.get(key).and_then(Value::as_str)
            && let Some(normalized) = normalize_provider_url(raw)
            && disabled_aliases.url_aliases.contains_key(&normalized)
        {
            return true;
        }
    }
    false
}

fn collect_hermes_fallback_provider_entry(
    map_key: Option<&str>,
    entry: &Value,
    url_provider_map: &HashMap<String, String>,
    disabled_aliases: &HermesDisabledAliases,
    out: &mut Vec<DiscoveredModel>,
) {
    if hermes_provider_entry_disabled(entry) {
        return;
    }
    let entry_obj = entry.as_object();
    let explicit_provider = entry_obj.and_then(|obj| {
        obj.get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|provider| !provider.is_empty() && !provider.eq_ignore_ascii_case("auto"))
    });
    let resolved_candidate = explicit_provider
        .map(str::to_string)
        .or_else(|| map_key.and_then(hermes_provider_alias));
    let mut custom_endpoint_lookup = false;
    let inference_provider: Option<String> = match resolved_candidate.as_deref() {
        Some(raw) if raw.eq_ignore_ascii_case("custom") => {
            custom_endpoint_lookup = true;
            entry_obj.and_then(|obj| lookup_provider_url_in_entry(obj, url_provider_map))
        }
        Some(raw) => Some(raw.to_string()),
        None => None,
    };
    if custom_endpoint_lookup
        && inference_provider.is_none()
        && entry_obj.is_some_and(|obj| fallback_entry_hits_disabled_url(obj, disabled_aliases))
    {
        return;
    }
    if inference_provider
        .as_deref()
        .is_some_and(|provider| disabled_aliases.is_alias_disabled(provider))
    {
        return;
    }
    let mut collected = Vec::new();
    collect_hermes_provider_config_entry_models(entry, &mut collected);
    assign_missing_inference_provider(&mut collected, inference_provider.as_deref());
    out.extend(collected);
}

fn collect_hermes_fallback_providers(
    value: &Value,
    url_provider_map: &HashMap<String, String>,
    disabled_aliases: &HermesDisabledAliases,
    out: &mut Vec<DiscoveredModel>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_hermes_fallback_provider_entry(
                    None,
                    item,
                    url_provider_map,
                    disabled_aliases,
                    out,
                );
            }
        }
        Value::Object(obj) => {
            if obj.contains_key("provider") || hermes_object_is_single_provider_config(obj) {
                collect_hermes_fallback_provider_entry(
                    None,
                    value,
                    url_provider_map,
                    disabled_aliases,
                    out,
                );
            } else {
                for (key, entry) in obj {
                    collect_hermes_fallback_provider_entry(
                        Some(key),
                        entry,
                        url_provider_map,
                        disabled_aliases,
                        out,
                    );
                }
            }
        }
        Value::String(_) => {
            let mut collected = Vec::new();
            collect_hermes_provider_config_entry_models(value, &mut collected);
            out.extend(collected);
        }
        _ => {}
    }
}

fn collect_hermes_provider_cache_entry(value: &Value, out: &mut Vec<DiscoveredModel>) {
    match value {
        Value::Array(_) => collect_hermes_model_entries(value, out),
        Value::Object(obj) => {
            if let Some(models) = obj.get("models") {
                collect_hermes_model_entries(models, out);
            } else if let Some(data) = obj.get("data") {
                collect_hermes_model_entries(data, out);
            }
        }
        _ => {}
    }
}

fn hermes_cache_key_inference_provider(
    provider_key: &str,
    url_provider_map: &HashMap<String, String>,
) -> Option<String> {
    let key = provider_key.trim();
    if key.is_empty() || key.eq_ignore_ascii_case("auto") {
        return None;
    }
    if let Some(rest) = key.strip_prefix("custom:")
        && (rest.contains("://") || rest.contains('#'))
    {
        let url_part = rest.split('#').next().unwrap_or(rest);
        let normalized = normalize_provider_url(url_part)?;
        return url_provider_map.get(&normalized).cloned();
    }
    Some(key.to_string())
}

fn collect_hermes_provider_cache_models(
    cache: &Value,
    active_provider: Option<&str>,
    url_provider_map: &HashMap<String, String>,
    disabled_aliases: &HermesDisabledAliases,
    active_out: &mut Vec<DiscoveredModel>,
    other_out: &mut Vec<DiscoveredModel>,
) -> Result<()> {
    let Some(root) = cache.as_object() else {
        bail!("Hermes provider_models_cache.json 顶层必须是映射对象");
    };
    let providers_map = match root.get("providers").and_then(Value::as_object) {
        Some(nested) if !nested.contains_key("models") => nested,
        _ => root,
    };
    for (provider_key, entry) in providers_map {
        let key = provider_key.trim();
        if matches!(
            key,
            "version" | "updated_at" | "metadata" | "ts" | "at" | "fp"
        ) || key.eq_ignore_ascii_case("auto")
        {
            continue;
        }
        if disabled_aliases.is_cache_key_disabled(provider_key, url_provider_map) {
            continue;
        }
        let inference_provider = hermes_cache_key_inference_provider(key, url_provider_map);
        if inference_provider
            .as_deref()
            .is_some_and(|provider| disabled_aliases.is_alias_disabled(provider))
        {
            continue;
        }
        let mut collected = Vec::new();
        collect_hermes_provider_cache_entry(entry, &mut collected);
        assign_missing_inference_provider(&mut collected, inference_provider.as_deref());
        let is_active = active_provider.is_some_and(|active| {
            hermes_config_provider_key_matches(provider_key, active)
                || inference_provider
                    .as_deref()
                    .is_some_and(|provider| hermes_config_provider_key_matches(provider, active))
        });
        if is_active {
            active_out.extend(collected);
        } else {
            other_out.extend(collected);
        }
    }
    Ok(())
}

fn dedup_and_enrich_hermes_models(
    models: Vec<DiscoveredModel>,
    reasoning_caps: &HermesReasoningCaps,
) -> Vec<DiscoveredModel> {
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<DiscoveredModel> = Vec::with_capacity(models.len());

    for mut model in models {
        let key = model.id.trim().to_string();
        if key.is_empty() || !is_valid_cli_model_id(&key) {
            continue;
        }
        model.id = key.clone();
        if let Some(&idx) = index_by_id.get(&key) {
            let existing = &mut out[idx];
            if existing.name.is_none() {
                existing.name = model.name;
            }
            if existing.description.is_none() {
                existing.description = model.description;
            }
            if existing.efforts.is_empty() && !model.efforts.is_empty() {
                existing.efforts = model.efforts;
            }
            if existing.default_effort.is_none() {
                existing.default_effort = model.default_effort;
            }
            if existing.inference_provider.is_none() {
                existing.inference_provider = model.inference_provider;
            }
            continue;
        }
        index_by_id.insert(key, out.len());
        out.push(model);
    }

    for model in &mut out {
        if model.efforts.is_empty()
            && let Some(efforts) = reasoning_caps.lookup(&model.id)
        {
            model.efforts = efforts.to_vec();
        }
    }
    out
}

fn load_hermes_yaml_source(path: &Path, strict: bool) -> Result<Option<Value>> {
    if !path.is_file() {
        return Ok(None);
    }
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) => {
            if strict {
                return Err(err)
                    .with_context(|| format!("读取 Hermes 配置失败: {}", path.display()));
            }
            return Ok(None);
        }
    };
    match parse_hermes_yaml(&raw) {
        Ok(value) => Ok(Some(value)),
        Err(err) => {
            if strict {
                return Err(err)
                    .with_context(|| format!("解析 Hermes YAML 配置失败: {}", path.display()));
            }
            Ok(None)
        }
    }
}

fn load_hermes_json_source(path: &Path, strict: bool, label: &str) -> Result<Option<Value>> {
    if !path.is_file() {
        return Ok(None);
    }
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) => {
            if strict {
                return Err(err).with_context(|| {
                    format!("读取 Hermes {label}失败: {}", path.display())
                });
            }
            return Ok(None);
        }
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(value) => Ok(Some(value)),
        Err(err) => {
            if strict {
                return Err(err).with_context(|| {
                    format!("解析 Hermes {label} JSON 失败: {}", path.display())
                });
            }
            Ok(None)
        }
    }
}

fn collect_hermes_models_from_home(home: &Path, strict: bool) -> Result<Vec<DiscoveredModel>> {
    let config_path = home.join("config.yaml");
    let provider_cache_path = home.join("provider_models_cache.json");
    let catalog_path = home.join("cache/model_catalog.json");

    let mut default_models: Vec<DiscoveredModel> = Vec::new();
    let mut active_provider: Option<String> = None;
    let mut active_config_provider_models = Vec::new();
    let mut active_custom_provider_models = Vec::new();
    let mut other_config_models = Vec::new();
    let mut url_provider_map: HashMap<String, String> = HashMap::new();
    let mut disabled_aliases = HermesDisabledAliases::default();

    if let Some(config) = load_hermes_yaml_source(&config_path, strict)? {
        if let Some(object) = config.as_object() {
            disabled_aliases = collect_disabled_hermes_config_aliases(object);
            if let Some(model_val) = object.get("model").filter(|model| !model.is_null()) {
                if let Some(model) = model_val.as_object() {
                    let mut config_provider: Option<String> = None;
                    if let Some(provider_val) = model.get("provider") {
                        if !provider_val.is_string() && !provider_val.is_null() {
                            if strict {
                                bail!("Hermes config.yaml 的 model.provider 必须是字符串");
                            }
                        } else {
                            config_provider = provider_val
                                .as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                        }
                    }
                    active_provider = config_provider.clone();
                    if let Some(default_id) = ["default", "model"].iter().find_map(|key| {
                        model
                            .get(*key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|id| is_valid_cli_model_id(id))
                    }) {
                        let inference_provider = if hermes_model_uses_native_routing(default_id) {
                            None
                        } else {
                            config_provider
                                .as_deref()
                                .filter(|p| {
                                    !p.is_empty()
                                        && !p.eq_ignore_ascii_case("auto")
                                        && !disabled_aliases.is_alias_disabled(p)
                                })
                                .map(str::to_string)
                        };
                        default_models.push(DiscoveredModel {
                            id: default_id.to_string(),
                            inference_provider,
                            ..DiscoveredModel::default()
                        });
                    }
                    if let (Some(base_url), Some(provider)) = (
                        model.get("base_url").and_then(Value::as_str),
                        config_provider
                            .as_deref()
                            .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("auto")),
                    ) && let Some(normalized) = normalize_provider_url(base_url)
                    {
                        url_provider_map
                            .entry(normalized)
                            .or_insert_with(|| provider.to_string());
                    }
                } else if strict {
                    bail!("Hermes config.yaml 的 model 必须是映射对象");
                }
            }
            if let Some(fallbacks) = object.get("fallback_providers")
                && !fallbacks.is_null()
                && !fallbacks.is_array()
                && !fallbacks.is_object()
                && strict
            {
                bail!("Hermes config.yaml 的 fallback_providers 必须是列表或映射");
            }
            if let Some(custom) = object.get("custom_providers")
                && !custom.is_null()
                && !custom.is_array()
                && !custom.is_object()
                && strict
            {
                bail!("Hermes config.yaml 的 custom_providers 必须是列表或映射");
            }
            if let Some(providers) = object.get("providers")
                && !providers.is_null()
                && !providers.is_object()
                && strict
            {
                bail!("Hermes config.yaml 的 providers 必须是映射对象");
            }
            if let Some(providers) = object.get("providers").and_then(Value::as_object) {
                register_hermes_config_providers_urls(providers, &mut url_provider_map);
            }
            if let Some(custom) = object.get("custom_providers") {
                register_hermes_custom_provider_urls(custom, &mut url_provider_map);
            }
            for key in ["fallback_providers", "custom_providers"] {
                if let Some(providers) = object.get(key) {
                    if key == "fallback_providers" {
                        collect_hermes_fallback_providers(
                            providers,
                            &url_provider_map,
                            &disabled_aliases,
                            &mut other_config_models,
                        );
                    } else {
                        collect_hermes_custom_providers(
                            providers,
                            active_provider.as_deref(),
                            &mut active_custom_provider_models,
                            &mut other_config_models,
                        );
                    }
                }
            }
            if let Some(providers) = object.get("providers").and_then(Value::as_object) {
                collect_hermes_config_providers(
                    providers,
                    active_provider.as_deref(),
                    &mut active_config_provider_models,
                    &mut other_config_models,
                );
            }
        } else if !config.is_null() && strict {
            bail!("Hermes config.yaml 顶层必须是映射对象或 Null");
        }
    }

    let mut active_cached_models = Vec::new();
    let mut other_cached_models = Vec::new();
    if let Some(cache) =
        load_hermes_json_source(&provider_cache_path, strict, "Provider 模型缓存")?
    {
        if cache.as_object().is_none() {
            if strict {
                bail!("Hermes provider_models_cache.json 顶层必须是映射对象");
            }
        } else {
            collect_hermes_provider_cache_models(
                &cache,
                active_provider.as_deref(),
                &url_provider_map,
                &disabled_aliases,
                &mut active_cached_models,
                &mut other_cached_models,
            )?;
        }
    }

    let mut catalog_value = load_hermes_json_source(&catalog_path, strict, "模型目录")?;
    let catalog_invalid = catalog_value
        .as_ref()
        .is_some_and(|catalog| !catalog.is_array() && !catalog.is_object());
    if catalog_invalid {
        if strict {
            bail!("Hermes model_catalog.json 顶层必须是列表或映射");
        }
        catalog_value = None;
    }

    let has_direct_cache_models =
        !active_cached_models.is_empty() || !other_cached_models.is_empty();
    let is_catalog_provider = active_provider.as_deref().is_some_and(|p| {
        p.eq_ignore_ascii_case("openrouter")
            || p.eq_ignore_ascii_case("nous")
            || p.eq_ignore_ascii_case("auto")
    });

    let mut ordered = Vec::new();
    // 1) 优先置顶 config.yaml 的 model.default / model.model
    ordered.extend(default_models);
    // 2) 追加当前 model.provider 的直连缓存模型（或 providers[model.provider] 配置模型）
    ordered.extend(active_cached_models);
    ordered.extend(active_config_provider_models);
    // 3) 活跃 custom_providers 先于其他缓存，保证非默认重名模型归属自定义提供方
    ordered.extend(active_custom_provider_models);
    ordered.extend(other_cached_models);
    ordered.extend(other_config_models);
    // 4) 仅当 model.provider 为 openrouter/nous/auto 或第 2~3 步无直连缓存模型时追加 model_catalog.json
    if (is_catalog_provider || !has_direct_cache_models)
        && let Some(catalog) = catalog_value.as_ref()
    {
        collect_hermes_catalog_models(
            catalog,
            active_provider.as_deref(),
            &disabled_aliases,
            &mut ordered,
        );
    }

    Ok(ordered)
}

fn load_hermes_reasoning_caps(home: &Path) -> Result<HermesReasoningCaps> {
    let path = home.join("cache/reasoning_caps.json");
    let Some(caps_val) = load_hermes_json_source(&path, true, "推理能力缓存")? else {
        return Ok(HermesReasoningCaps::default());
    };
    HermesReasoningCaps::from_value(&caps_val)
}

pub fn probe_hermes_models_in_home(home: &Path) -> Result<Vec<DiscoveredModel>> {
    let config_exists = home.join("config.yaml").is_file();
    let provider_cache_exists = home.join("provider_models_cache.json").is_file();
    let catalog_exists = home.join("cache/model_catalog.json").is_file();
    let reasoning_caps_exists = home.join("cache/reasoning_caps.json").is_file();
    if !config_exists && !provider_cache_exists && !catalog_exists && !reasoning_caps_exists {
        return Ok(Vec::new());
    }
    let ordered = collect_hermes_models_from_home(home, true)?;
    let reasoning_caps = load_hermes_reasoning_caps(home)?;
    Ok(dedup_and_enrich_hermes_models(ordered, &reasoning_caps))
}

/// 容错只读查询指定模型的 Hermes 推理提供方（跳过 reasoning_caps.json，单文件缺失/损坏不阻断启动）
pub fn resolve_hermes_inference_provider_for_model_in_home(
    home: &Path,
    model_id: &str,
) -> Option<String> {
    let target = model_id.trim();
    if target.is_empty() || hermes_model_uses_native_routing(target) {
        return None;
    }
    let models = collect_hermes_models_from_home(home, false).ok()?;
    let mut resolved: Option<String> = None;
    for model in models {
        if model.id.trim() != target {
            continue;
        }
        if resolved.is_none()
            && let Some(provider) = model
                .inference_provider
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
        {
            resolved = Some(provider);
        }
    }
    resolved
}

/// 容错只读查询指定模型的 Hermes 推理提供方（默认 `$HERMES_HOME` / `~/.hermes`）
pub fn resolve_hermes_inference_provider_for_model(model_id: &str) -> Option<String> {
    resolve_hermes_inference_provider_for_model_in_home(&hermes_home_path(), model_id)
}

fn run_live_model_probe(provider: &CliProvider) -> Option<Result<Vec<DiscoveredModel>>> {
    if provider.id == "hermes" || bin_stem(&provider.bin) == "hermes" {
        return Some(probe_hermes_models_in_home(
            &hermes_home_path_for_provider(provider),
        ));
    }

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
                "agy" | "cursor-agent" | "cursor" | "grok" | "opencode" => {
                    let default_args: Vec<String> = match kind {
                        "cursor-agent" | "cursor" => vec!["--list-models".to_string()],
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
        "codex" | "claude" | "agy" | "cursor-agent" | "grok" | "opencode" => {
            provider.id.as_str()
        }
        _ => match stem.as_str() {
            "codex" => "codex",
            "claude" => "claude",
            "agy" => "agy",
            "cursor-agent" | "agent" => "cursor-agent",
            "grok" => "grok",
            "opencode" => "opencode",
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
        inference_provider: None,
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
