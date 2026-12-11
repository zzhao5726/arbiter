use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::fs::{check_dir, ensure_dir, is_not_found, open_private, read_private};
use crate::{Protocol, TokenPricing};

const FILE_LIMIT: u64 = 1024 * 1024;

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
        home.join("gateway/config.json")
    }

    pub fn credentials_path(home: &Path) -> PathBuf {
        home.join("gateway/credentials.json")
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
        ensure_dir(&home.join("gateway"), true)?;
        arbiter_workspace::atomic_write_bytes(
            &Self::path(home),
            &serde_json::to_vec_pretty(self)?,
            true,
        )
    }

    pub fn set_api_key(home: &Path, credential_id: &str, key: Option<&str>) -> Result<()> {
        ensure!(safe_label(credential_id), "网关凭据标识无效");
        let dir = home.join("gateway");
        ensure_dir(&dir, true)?;
        let lock = open_private(
            &dir.join("credentials.lock"),
            OpenOptions::new().write(true).create(true),
        )?;
        lock.lock()?;
        let mut credentials = Credentials::load(home)?;
        if let Some(key) = key {
            ensure!(crate::upstream::valid_key(key), "网关 API Key 格式无效");
            credentials
                .api_keys
                .insert(credential_id.into(), key.into());
        } else {
            credentials.api_keys.remove(credential_id);
        }
        arbiter_workspace::atomic_write_bytes(
            &Self::credentials_path(home),
            &serde_json::to_vec_pretty(&credentials)?,
            true,
        )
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

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Credentials {
    pub api_keys: HashMap<String, String>,
}

impl Credentials {
    pub fn load(home: &Path) -> Result<Self> {
        load_json(
            &GatewayConfig::credentials_path(home),
            "invalid gateway credentials.json",
        )
    }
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
                        .all(|id| nodes.contains(id.as_str()) && members.insert(id)),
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
