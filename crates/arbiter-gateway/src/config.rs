use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use arbiter_workspace::gateway_credentials;
use arbiter_workspace::gateway_credentials::{Credentials, MAX_PLAINTEXT_BYTES};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroizing;

use crate::fs::{check_dir, is_not_found, read_private};

const FILE_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Chat,
    Responses,
    Messages,
    Gemini,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenPricing {
    pub input_per_million_usd: f64,
    pub cached_per_million_usd: f64,
    pub cache_write_per_million_usd: f64,
    pub output_per_million_usd: f64,
}

impl TokenPricing {
    pub(crate) fn is_valid(&self) -> bool {
        [
            self.input_per_million_usd,
            self.cached_per_million_usd,
            self.cache_write_per_million_usd,
            self.output_per_million_usd,
        ]
        .into_iter()
        .all(|value| value.is_finite() && value >= 0.0)
    }
}

pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 8192 && key.bytes().all(|b| b.is_ascii_graphic())
}

fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("localhost")
            || h.trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(crate) fn validate_target(url: &Url, protocol: Protocol, model: &str) -> Result<()> {
    ensure!(
        url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid configured upstream API root"
    );
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && is_loopback(url)),
        "upstream must use HTTPS or loopback HTTP"
    );
    if protocol == Protocol::Gemini {
        let model = model.strip_prefix("models/").unwrap_or(model);
        ensure!(
            valid_model_segment(model),
            "invalid configured Gemini model"
        );
    }
    Ok(())
}

pub(crate) fn valid_model_segment(model: &str) -> bool {
    !model.is_empty()
        && model != "."
        && model != ".."
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Non-secret configuration in `<home>/gateway/config.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayConfig {
    /// Startup only; `GatewayOptions::port` takes precedence.
    pub port: Option<u16>,
    pub nodes: Vec<ProviderNodeConfig>,
    pub groups: Vec<RoutingGroupConfig>,
    pub resident: bool,
    pub takeover: bool,
    pub intent_routing: Option<IntentRoutingConfig>,
    pub middleware: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentRoutingConfig {
    pub enabled: bool,
    pub classifier_model: String,
    pub light_model: String,
    pub primary_model: String,
    pub timeout_ms: u64,
}

impl GatewayConfig {
    pub fn path(home: &Path) -> PathBuf {
        home.join(gateway_credentials::CONFIG_PATH)
    }

    pub fn credentials_path(home: &Path) -> PathBuf {
        home.join(gateway_credentials::RELATIVE_PATH)
    }

    /// A missing configuration is an empty pool. Invalid or non-private files are rejected.
    pub fn load(home: &Path) -> Result<Self> {
        if let Err(error) = check_dir(&home.join("gateway"), true) {
            if is_not_found(&error) {
                return Ok(Self::default());
            }
            return Err(error);
        }
        load_json(&Self::path(home), "invalid gateway config.json")
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        self.validate()?;
        self.write_config(home)
    }

    pub fn save_with_api_key(&self, home: &Path, key: Option<(&str, &str)>) -> Result<()> {
        self.validate()?;
        let credentials = load_credentials(home)?;
        for node in &self.nodes {
            let root = Url::parse(&node.api_root)
                .with_context(|| format!("节点 {} 的 API Root 无效", node.id))?;
            validate_target(&root, node.protocol, &node.model)
                .with_context(|| format!("节点 {} 的连接设置无效", node.id))?;
            match &node.auth {
                ProviderAuthConfig::ApiKey { credential_id } => {
                    ensure!(safe_label(credential_id), "节点 {} 的凭据 ID 无效", node.id);
                    ensure!(
                        !node.enabled
                            || key.is_some_and(
                                |(id, secret)| id == credential_id && valid_key(secret)
                            )
                            || credentials
                                .api_keys
                                .get(credential_id)
                                .is_some_and(|secret| valid_key(secret)),
                        "节点 {} 缺少 API Key",
                        node.id,
                    );
                }
                ProviderAuthConfig::OAuth { adapter, account } => {
                    ensure!(
                        safe_label(adapter) && safe_label(account),
                        "节点 {} 的 OAuth 适配器或账号无效",
                        node.id
                    );
                }
                ProviderAuthConfig::Local => {}
            }
        }
        if let Some((id, key)) = key {
            Self::set_api_key(home, id, Some(key))?;
        }
        self.write_config(home)
    }

    fn write_config(&self, home: &Path) -> Result<()> {
        gateway_credentials::ensure_directory(home)?;
        arbiter_workspace::atomic_write_bytes(
            &Self::path(home),
            &serde_json::to_vec_pretty(self)?,
            true,
        )
    }

    pub fn set_api_key(home: &Path, credential_id: &str, key: Option<&str>) -> Result<()> {
        ensure!(safe_label(credential_id), "网关凭据标识无效");
        let lock = gateway_credentials::lock(home)?;
        let mut credentials = load_credentials(home)?;
        if let Some(key) = key {
            ensure!(valid_key(key), "网关 API Key 格式无效");
            credentials
                .api_keys
                .insert(credential_id.into(), key.into());
        } else {
            credentials.api_keys.remove(credential_id);
        }
        let plaintext = Zeroizing::new(serde_json::to_vec(&credentials)?);
        ensure!(
            plaintext.len() <= MAX_PLAINTEXT_BYTES,
            "网关凭据超过大小限制"
        );
        let sealed = lock.seal(&plaintext)?;
        arbiter_workspace::atomic_write_bytes(&Self::credentials_path(home), &sealed, true)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderNodeConfig {
    pub id: String,
    pub provider_id: String,
    /// Non-secret upstream account/endpoint identity; change on account or endpoint replacement.
    pub account_namespace: String,
    pub protocol: Protocol,
    pub model: String,
    pub api_root: String,
    pub auth: ProviderAuthConfig,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub forward_session_affinity: bool,
    #[serde(default)]
    pub can_resume_responses: bool,
    #[serde(default)]
    pub pricing: Option<TokenPricing>,
    #[serde(default)]
    pub quota: Option<QuotaWindow>,
    #[serde(default)]
    pub score: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderAuthConfig {
    ApiKey { credential_id: String },
    Local,
    OAuth { adapter: String, account: String },
}

/// Repeating token window. `used_tokens` seeds only the first configured window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaWindow {
    pub starts_at_unix: u64,
    pub window_seconds: u64,
    pub limit_tokens: u64,
    #[serde(default)]
    pub used_tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingGroupConfig {
    /// Model alias addressed by the client, e.g. `group/daily-coding`.
    pub id: String,
    pub strategy: RoutingStrategy,
    pub nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub weights: BTreeMap<String, u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutingStrategy {
    Smart,
    Order,
    Rotate,
    Usage,
    Pace,
}

/// Trusted host plugin. Returns only an access token, never an endpoint or caller identity.
/// The adapter owns token storage/refresh; the gateway bounds the wait and never logs the token.
pub trait OAuthAdapter: Send + Sync + 'static {
    fn access_token<'a>(
        &'a self,
        account: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, OAuthError>> + Send + 'a>>;
}

#[derive(Clone, Copy, Debug)]
pub enum OAuthError {
    Rejected,
    Unavailable,
}

pub type OAuthAdapters = HashMap<String, Arc<dyn OAuthAdapter>>;

pub(crate) fn load_credentials(home: &Path) -> Result<Credentials> {
    let bytes = match read_private(
        &GatewayConfig::credentials_path(home),
        MAX_PLAINTEXT_BYTES as u64 * 2,
    ) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(error) if is_not_found(&error) => return Ok(Credentials::default()),
        Err(error) => return Err(error),
    };
    let plaintext = gateway_credentials::open(home, &bytes)?;
    ensure!(
        plaintext.len() <= MAX_PLAINTEXT_BYTES,
        "网关凭据超过大小限制"
    );
    serde_json::from_slice(&plaintext).map_err(|error| {
        anyhow::anyhow!(
            "invalid gateway credentials.json (line {}, column {})",
            error.line(),
            error.column()
        )
    })
}

fn load_json<T: Default + serde::de::DeserializeOwned>(path: &Path, msg: &str) -> Result<T> {
    match read_private(path, FILE_LIMIT) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            // serde may quote the input, so only retain its location.
            anyhow::anyhow!("{msg} (line {}, column {})", e.line(), e.column())
        }),
        Err(error) if is_not_found(&error) => Ok(T::default()),
        Err(error) => Err(error),
    }
}

const fn enabled() -> bool {
    true
}

pub(crate) fn safe_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && !s.contains("://")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b':'))
}

impl GatewayConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.nodes.len() <= 256 && self.groups.len() <= 256,
            "gateway pool too large"
        );
        let mut nodes = HashSet::new();
        let mut models = HashSet::new();
        for (i, node) in self.nodes.iter().enumerate() {
            ensure!(
                nodes.insert(node.id.as_str())
                    && [
                        &node.id,
                        &node.provider_id,
                        &node.account_namespace,
                        &node.model
                    ]
                    .into_iter()
                    .all(|s| safe_label(s)),
                "invalid or duplicate gateway node at index {i}"
            );
            ensure!(
                node.score.is_finite()
                    && node.pricing.as_ref().is_none_or(TokenPricing::is_valid)
                    && node
                        .quota
                        .as_ref()
                        .is_none_or(|q| q.window_seconds > 0 && q.limit_tokens > 0),
                "invalid pricing, score or quota at gateway node index {i}"
            );
            models.insert(node.model.as_str());
        }
        let mut groups = HashSet::new();
        for (i, group) in self.groups.iter().enumerate() {
            let mut members = HashSet::new();
            ensure!(
                safe_label(&group.id)
                    && !models.contains(group.id.as_str())
                    && groups.insert(&group.id)
                    && !group.nodes.is_empty()
                    && group
                        .nodes
                        .iter()
                        .all(|id| nodes.contains(id.as_str()) && members.insert(id))
                    && group.weights.keys().all(|id| members.contains(id)),
                "invalid gateway group or members at index {i}"
            );
        }
        if let Some(intent) = self.intent_routing.as_ref().filter(|config| config.enabled) {
            ensure!(
                (1..=5000).contains(&intent.timeout_ms)
                    && [
                        &intent.classifier_model,
                        &intent.light_model,
                        &intent.primary_model
                    ]
                    .into_iter()
                    .all(|model| models.contains(model.as_str()) || groups.contains(model))
                    && intent.light_model != intent.primary_model,
                "意图路由需要有效的分类、轻量和主力模型及超时设置"
            );
        }
        ensure!(self.middleware.len() <= 8, "最多配置 8 个中间件脚本");
        Ok(())
    }
}
