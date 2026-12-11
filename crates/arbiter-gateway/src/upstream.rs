use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioTimer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::{OAuthAdapter, OAuthError, Protocol, TokenPrincipal};

#[derive(Clone)]
pub enum UpstreamAuth {
    None,
    Bearer(String),
    AnthropicKey(String),
    GeminiKey(String),
    OAuth {
        adapter: std::sync::Arc<dyn OAuthAdapter>,
        account: String,
    },
}

/// Trusted, already eligible candidate. Never construct these from client parameters or headers.
#[derive(Clone)]
pub struct UpstreamNode {
    pub provider_id: String,
    pub node_id: String,
    /// Non-secret stable ID for the upstream account + endpoint namespace. Change on account or
    /// endpoint replacement (even when reusing a node ID). Not the API key or its plaintext hash.
    pub account_namespace: String,
    pub protocol: Protocol,
    pub model: String,
    /// Provider API root including any path prefix/version, e.g. `https://api.openai.com/v1`.
    pub api_root: Url,
    pub auth: UpstreamAuth,
    pub can_resume_responses: bool,
    pub pricing: Option<TokenPricing>,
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

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    /// Provider ID for a provider model, or a trusted namespace for a route-group alias.
    pub owned_by: String,
}

/// Optional host-provided routing. With this override, the host owns eligibility and health;
/// the default gateway instead uses the on-disk provider pool and its scheduler.
pub trait ModelRouter: Send + Sync + 'static {
    /// Union of visible route groups and enabled provider models for this authenticated principal.
    fn models(&self, principal: &TokenPrincipal) -> Vec<ModelInfo>;
    fn route(&self, request: RouteRequest<'_>) -> Result<RoutePlan, RouteError>;
}

pub struct RouteRequest<'a> {
    pub principal: &'a TokenPrincipal,
    pub protocol: Protocol,
    pub model: &'a str,
    /// A hint from an owned continuation; the host must still apply eligibility/health policy.
    pub preferred: Option<StickyHint<'a>>,
}

pub struct StickyHint<'a> {
    pub provider_id: &'a str,
    pub node_id: &'a str,
}

pub struct RoutePlan {
    pub group: String,
    pub candidates: Vec<UpstreamNode>,
}

pub enum RouteError {
    UnknownModel,
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
pub enum AttemptOutcome {
    Timeout,
    TransportError,
    InvalidResponse,
    Quota {
        status: StatusCode,
        retry_after: Option<Duration>,
    },
    Http {
        status: StatusCode,
        retry_after: Option<Duration>,
    },
}

pub type AttemptObserver = dyn Fn(&UpstreamNode, AttemptOutcome) + Send + Sync;

#[derive(Debug)]
pub(crate) struct UpstreamSignal(pub AttemptOutcome);

impl std::fmt::Display for UpstreamSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("upstream failure")
    }
}

impl std::error::Error for UpstreamSignal {}

pub(crate) fn error_payload(
    value: &Value,
    status: StatusCode,
    retry_after: Option<Duration>,
) -> Option<AttemptOutcome> {
    let error = if value["error"].is_object() {
        &value["error"]
    } else {
        &value["response"]["error"]
    };
    ["code", "type", "status"]
        .into_iter()
        .filter_map(|key| error[key].as_str())
        .find_map(|code| {
            if [
                "insufficient_quota",
                "quota_exceeded",
                "resource_exhausted",
                "billing_hard_limit_reached",
                "usage_limit_reached",
                "rate_limit_error",
                "rate_limit_exceeded",
            ]
            .iter()
            .any(|v| code.eq_ignore_ascii_case(v))
            {
                Some(AttemptOutcome::Quota {
                    status: if status.is_success() {
                        StatusCode::TOO_MANY_REQUESTS
                    } else {
                        status
                    },
                    retry_after,
                })
            } else if code == "overloaded_error" && status.is_success() {
                Some(AttemptOutcome::Http {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    retry_after: None,
                })
            } else {
                None
            }
        })
}

pub(crate) type ClientType = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) fn client() -> Result<ClientType> {
    let https = HttpsConnectorBuilder::new()
        .with_provider_and_native_roots(rustls::crypto::ring::default_provider())?
        .https_or_http()
        .enable_http1()
        .build();
    Ok(Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .retry_canceled_requests(false)
        .build(https))
}

pub(crate) fn is_loopback(url: &Url) -> bool {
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

pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 8192 && key.bytes().all(|b| b.is_ascii_graphic())
}

pub(crate) async fn access_token(auth: &UpstreamAuth) -> Result<Option<String>, AttemptOutcome> {
    let UpstreamAuth::OAuth { adapter, account } = auth else {
        return Ok(None);
    };
    match tokio::time::timeout(Duration::from_secs(10), adapter.access_token(account)).await {
        Err(_) => Err(AttemptOutcome::Timeout),
        Ok(Ok(token)) if valid_key(&token) => Ok(Some(token)),
        Ok(Err(OAuthError::Unavailable)) => Err(AttemptOutcome::TransportError),
        _ => Err(AttemptOutcome::Http {
            status: StatusCode::UNAUTHORIZED,
            retry_after: None,
        }),
    }
}

pub(crate) fn build_request(
    node: &UpstreamNode,
    stream: bool,
    body: &Value,
    session_affinity: Option<&str>,
    oauth_token: Option<&str>,
) -> Result<Request<Full<Bytes>>> {
    let mut url = node.api_root.clone();
    validate_target(&url, node.protocol, &node.model)?;
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid API root path"))?;
        path.pop_if_empty();
        match node.protocol {
            Protocol::Chat => {
                path.extend(["chat", "completions"]);
            }
            Protocol::Responses => {
                path.push("responses");
            }
            Protocol::Messages => {
                path.push("messages");
            }
            Protocol::Gemini => {
                let model = node.model.strip_prefix("models/").unwrap_or(&node.model);
                let method = if stream {
                    "streamGenerateContent"
                } else {
                    "generateContent"
                };
                path.extend(["models", &format!("{model}:{method}")]);
            }
        }
    }
    if node.protocol == Protocol::Gemini && stream {
        url.query_pairs_mut().append_pair("alt", "sse");
    }
    let mut request = Request::post(url.as_str())
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::ACCEPT,
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        );
    if node.protocol == Protocol::Messages {
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(affinity) = session_affinity {
        let mut value = HeaderValue::from_str(affinity)?;
        value.set_sensitive(true);
        request = request.header("x-session-affinity", value);
    }
    let credential = match &node.auth {
        UpstreamAuth::None => None,
        UpstreamAuth::Bearer(key) => Some(("authorization", format!("Bearer {key}"))),
        UpstreamAuth::AnthropicKey(key) => Some(("x-api-key", key.clone())),
        UpstreamAuth::GeminiKey(key) => Some(("x-goog-api-key", key.clone())),
        UpstreamAuth::OAuth { .. } => Some((
            "authorization",
            format!(
                "Bearer {}",
                oauth_token.context("missing upstream access token")?
            ),
        )),
    };
    if let Some((name, value)) = credential {
        let mut value = HeaderValue::from_str(&value)
            .context("invalid configured upstream credential format")?;
        value.set_sensitive(true);
        request = request.header(name, value);
    }
    Ok(request.body(Full::new(Bytes::from(serde_json::to_vec(body)?)))?)
}

pub(crate) async fn send(
    client: &ClientType,
    request: Request<Full<Bytes>>,
) -> Result<Response<Incoming>, AttemptOutcome> {
    match tokio::time::timeout(IO_TIMEOUT, client.request(request)).await {
        Err(_) => Err(AttemptOutcome::Timeout),
        Ok(Err(_)) => Err(AttemptOutcome::TransportError),
        Ok(Ok(response)) => Ok(response),
    }
}
