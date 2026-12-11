use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use arbiter_workspace::gateway_credentials::Credentials;
use hyper::StatusCode;
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::config::{
    GatewayConfig, OAuthAdapters, ProviderAuthConfig, QuotaWindow, RoutingStrategy,
    load_credentials, safe_label,
};
use crate::inspector::{FailureReason, SelectionReason, SkipReason, millis};
use crate::response_state::Origin;
use crate::runtime::now;
use crate::upstream::{AttemptOutcome, ModelInfo, UpstreamAuth, UpstreamNode};
use crate::{Protocol, RouteError, TokenPrincipal};

const AFFINITY_TTL: Duration = Duration::from_secs(1800);
const MAX_AFFINITIES: usize = 8192;
const USAGE_WINDOW: u64 = 86_400;

struct Group {
    strategy: RoutingStrategy,
    members: Vec<usize>,
    explicit: bool,
    weights: BTreeMap<String, u32>,
}

pub(crate) struct ProviderPool {
    config: GatewayConfig,
    credentials: Credentials,
    nodes: Vec<Option<UpstreamNode>>,
    groups: HashMap<String, Group>,
    state: Mutex<State>,
    affinity_salt: Uuid,
}

#[derive(Default)]
struct State {
    nodes: Vec<NodeState>,
    cursors: HashMap<String, usize>,
    sticky: HashMap<[u8; 32], (usize, Instant)>,
}

#[derive(Default)]
struct NodeState {
    // Epoch prevents an older in-flight success from clearing a newer failure.
    epoch: u64,
    consecutive_transient_failures: u32,
    cooldown: Option<(Instant, FailureReason)>,
    probe: bool,
    usage: (u64, u64), // period start, observed tokens
}

impl ProviderPool {
    pub fn load(home: &Path, adapters: &OAuthAdapters) -> Result<Self> {
        let config = GatewayConfig::load(home)?;
        config.validate()?;
        let credentials = load_credentials(home)?;
        let mut nodes = Vec::with_capacity(config.nodes.len());
        let mut groups = HashMap::new();
        let mut indexes = HashMap::new();
        for (i, spec) in config.nodes.iter().enumerate() {
            indexes.insert(&spec.id, i);
            groups
                .entry(spec.model.clone())
                .or_insert_with(|| Group {
                    strategy: RoutingStrategy::Order,
                    members: vec![],
                    explicit: false,
                    weights: BTreeMap::new(),
                })
                .members
                .push(i);
            let api_root = Url::parse(&spec.api_root)
                .with_context(|| format!("invalid API root at node index {i}"))?;
            crate::config::validate_target(&api_root, spec.protocol, &spec.model)?;
            ensure!(
                !spec.can_resume_responses || spec.protocol == Protocol::Responses,
                "only Responses nodes can opt into native continuation (index {i})"
            );
            let auth = match &spec.auth {
                ProviderAuthConfig::Local => UpstreamAuth::None,
                ProviderAuthConfig::ApiKey { credential_id } => {
                    ensure!(
                        safe_label(credential_id),
                        "invalid credential ID at node index {i}"
                    );
                    if !spec.enabled {
                        nodes.push(None);
                        continue;
                    }
                    let key = credentials
                        .api_keys
                        .get(credential_id)
                        .filter(|key| crate::config::valid_key(key))
                        .with_context(|| format!("missing or invalid API key at node index {i}"))?
                        .clone();
                    match spec.protocol {
                        Protocol::Messages => UpstreamAuth::AnthropicKey(key),
                        Protocol::Gemini => UpstreamAuth::GeminiKey(key),
                        _ => UpstreamAuth::Bearer(key),
                    }
                }
                ProviderAuthConfig::OAuth { adapter, account } => {
                    ensure!(
                        safe_label(adapter) && safe_label(account),
                        "invalid OAuth reference at node index {i}"
                    );
                    let Some(adapter) = adapters.get(adapter) else {
                        nodes.push(None);
                        continue;
                    };
                    UpstreamAuth::OAuth {
                        adapter: Arc::clone(adapter),
                        account: account.clone(),
                    }
                }
            };
            nodes.push(spec.enabled.then(|| UpstreamNode {
                provider_id: spec.provider_id.clone(),
                node_id: spec.id.clone(),
                account_namespace: spec.account_namespace.clone(),
                protocol: spec.protocol,
                model: spec.model.clone(),
                api_root,
                auth,
                can_resume_responses: spec.can_resume_responses,
                pricing: spec.pricing.clone(),
            }));
        }
        for group in &config.groups {
            groups.insert(
                group.id.clone(),
                Group {
                    strategy: group.strategy,
                    explicit: true,
                    weights: group.weights.clone(),
                    members: group.nodes.iter().map(|id| indexes[id]).collect(),
                },
            );
        }
        let state = Mutex::new(State {
            nodes: (0..nodes.len()).map(|_| NodeState::default()).collect(),
            ..State::default()
        });
        Ok(Self {
            config,
            credentials,
            nodes,
            groups,
            state,
            affinity_salt: Uuid::new_v4(),
        })
    }

    pub fn port(&self) -> Option<u16> {
        self.config.port
    }

    pub fn probe_node(&self, id: &str) -> Option<UpstreamNode> {
        self.nodes
            .iter()
            .flatten()
            .find(|node| node.node_id == id)
            .cloned()
    }

    pub fn same_routes(&self, other: &Self) -> bool {
        self.config.nodes == other.config.nodes
            && self.config.groups == other.config.groups
            && self.credentials == other.credentials
    }

    pub fn models(&self) -> Vec<ModelInfo> {
        let mut result: Vec<_> = self
            .groups
            .iter()
            .filter_map(|(id, group)| {
                let first = group.members.iter().find_map(|&i| self.nodes[i].as_ref())?;
                Some(ModelInfo {
                    id: id.clone(),
                    owned_by: if group.explicit {
                        "arbiter".into()
                    } else {
                        first.provider_id.clone()
                    },
                })
            })
            .collect();
        result.sort_by(|a, b| a.id.cmp(&b.id));
        result
    }

    /// Resolve only to a configured alias/model. 8.5 may supply a selected model before this call.
    pub fn route(
        self: &Arc<Self>,
        model: &str,
        principal: &TokenPrincipal,
        affinity: Option<&str>,
        preferred: Option<Origin>,
    ) -> Result<PoolRoute, RouteError> {
        let group = if self.groups.contains_key(model) {
            model
        } else if let Some(short) = model.strip_prefix("models/") {
            if self.groups.contains_key(short) {
                short
            } else {
                return Err(RouteError::UnknownModel);
            }
        } else {
            return Err(RouteError::UnknownModel);
        };
        let key = affinity.map(|affinity| {
            let mut hasher = Sha256::new();
            hasher.update(self.affinity_salt.as_bytes());
            for part in [
                Some(principal.principal_id.as_str()),
                principal.bound_agent.as_deref(),
                principal.bound_project.as_deref(),
                Some(group),
                Some(affinity),
            ] {
                if let Some(s) = part {
                    hasher.update([1]);
                    hasher.update(s.len().to_be_bytes());
                    hasher.update(s.as_bytes());
                } else {
                    hasher.update([0]);
                }
            }
            <[u8; 32]>::from(hasher.finalize())
        });
        Ok(PoolRoute {
            pool: Arc::clone(self),
            group: group.to_owned(),
            tried: vec![],
            reported: HashSet::new(),
            key,
            forward_key: key
                .map(|key| format!("arb_{:x}", sha2::digest::Output::<Sha256>::from(key))),
            preferred,
        })
    }
}

pub(crate) struct PoolRoute {
    pool: Arc<ProviderPool>,
    pub group: String,
    tried: Vec<usize>, // last chosen position in the configured group
    reported: HashSet<(usize, SkipReason)>,
    key: Option<[u8; 32]>,
    forward_key: Option<String>,
    preferred: Option<Origin>,
}

pub(crate) struct Skip {
    pub node_id: String,
    pub reason: SkipReason,
    pub retry_in_ms: Option<u64>,
}

impl PoolRoute {
    pub fn strategy(&self) -> RoutingStrategy {
        self.pool.groups[&self.group].strategy
    }

    pub fn next(&mut self) -> (Option<PoolAttempt>, Vec<Skip>) {
        let pool = &self.pool;
        let group = &pool.groups[&self.group];
        let instant = Instant::now();
        let unix = now();
        let mut state = pool.state.lock().expect("gateway routing state poisoned");
        let sticky = self
            .key
            .and_then(|key| state.sticky.get(&key))
            .filter(|(_, until)| *until > instant)
            .map(|(i, _)| *i);
        let mut skipped = vec![];
        let mut healthy = vec![];
        let mut skip = |i: usize, reason, retry_in_ms| {
            if self.reported.insert((i, reason)) {
                skipped.push(Skip {
                    node_id: pool.config.nodes[i].id.clone(),
                    reason,
                    retry_in_ms,
                });
            }
        };
        for (position, &i) in group.members.iter().enumerate() {
            if self.tried.contains(&position) {
                continue;
            }
            let runtime = &state.nodes[i];
            if !pool.config.nodes[i].enabled {
                skip(i, SkipReason::Disabled, None);
            } else if pool.nodes[i].is_none() {
                skip(i, SkipReason::AdapterUnavailable, None);
            } else if let Some((until, reason)) =
                runtime.cooldown.filter(|(until, _)| *until > instant)
            {
                skip(
                    i,
                    if reason == FailureReason::AuthFailed {
                        SkipReason::AuthFailed
                    } else {
                        SkipReason::CoolingDown
                    },
                    Some(millis(until - instant)),
                );
            } else if runtime.probe {
                skip(i, SkipReason::ProbeInFlight, None);
            } else {
                healthy.push((position, i));
            }
        }
        if healthy.is_empty() {
            return (None, skipped);
        }
        let (mut reason, (position, i)) =
            if let Some(candidate) = healthy.iter().copied().find(|&(_, i)| Some(i) == sticky) {
                (SelectionReason::StickyHit, candidate)
            } else if let Some(candidate) = healthy.iter().copied().find(|&(_, i)| {
                let node = pool.nodes[i].as_ref().expect("eligible node");
                self.preferred.as_ref().is_some_and(|origin| {
                    node.can_resume_responses && *origin == Origin::from(node)
                })
            }) {
                (SelectionReason::ResponsesContinuation, candidate)
            } else {
                let metrics = |i: usize| {
                    let node = &pool.config.nodes[i];
                    let period = Period::at(unix, node.quota.as_ref());
                    let usage = period.used(&state.nodes[i]);
                    let score = group
                        .weights
                        .get(&node.id)
                        .map_or(node.score, |weight| f64::from(*weight));
                    (period, usage, score)
                };
                let candidate = match group.strategy {
                    RoutingStrategy::Order => healthy[0],
                    RoutingStrategy::Rotate => {
                        if let Some(&last) = self.tried.last() {
                            healthy
                                .iter()
                                .copied()
                                .find(|&(pos, _)| pos > last)
                                .unwrap_or(healthy[0])
                        } else {
                            let cursor = state.cursors.entry(self.group.clone()).or_default();
                            let selected = healthy[*cursor % healthy.len()];
                            *cursor = cursor.wrapping_add(1);
                            selected
                        }
                    }
                    RoutingStrategy::Smart => *healthy
                        .iter()
                        .min_by(|&&(_, a), &&(_, b)| {
                            let (a, ua, sa) = metrics(a);
                            let (b, ub, sb) = metrics(b);
                            b.has_headroom(ub)
                                .cmp(&a.has_headroom(ua))
                                .then_with(|| {
                                    a.reset_at
                                        .unwrap_or(u64::MAX)
                                        .cmp(&b.reset_at.unwrap_or(u64::MAX))
                                })
                                .then_with(|| sb.total_cmp(&sa))
                        })
                        .expect("healthy node"),
                    RoutingStrategy::Usage => *healthy
                        .iter()
                        .min_by_key(|&&(_, i)| metrics(i).1)
                        .expect("healthy node"),
                    RoutingStrategy::Pace => *healthy
                        .iter()
                        .min_by(|&&(_, a), &&(_, b)| {
                            let (a, ua, _) = metrics(a);
                            let (b, ub, _) = metrics(b);
                            match (a.pace(ua), b.pace(ub)) {
                                (Some(a), Some(b)) => a.total_cmp(&b),
                                (Some(_), None) => std::cmp::Ordering::Less,
                                (None, Some(_)) => std::cmp::Ordering::Greater,
                                (None, None) => ua.cmp(&ub),
                            }
                        })
                        .expect("healthy node"),
                };
                (SelectionReason::Strategy, candidate)
            };
        for (_, other) in healthy {
            if other != i {
                skip(other, SkipReason::StrategyRank, None);
            }
        }
        self.tried.push(position);
        let runtime = &mut state.nodes[i];
        if runtime.cooldown.is_some() {
            runtime.probe = true;
            reason = SelectionReason::HalfOpenProbe;
        }
        let lease = Lease {
            pool: Arc::clone(pool),
            i,
            epoch: runtime.epoch,
            probe: runtime.probe,
            reported: false,
            key: self.key,
        };
        (
            Some(PoolAttempt {
                node: pool.nodes[i].as_ref().expect("eligible node").clone(),
                lease,
                reason,
                affinity: self
                    .forward_key
                    .as_ref()
                    .filter(|_| pool.config.nodes[i].forward_session_affinity)
                    .cloned(),
            }),
            skipped,
        )
    }
}

struct Period {
    start: u64,
    reset_at: Option<u64>,
    quota: Option<u64>,
    expected: f64,
    base: u64,
}

impl Period {
    fn at(now: u64, quota: Option<&QuotaWindow>) -> Self {
        if let Some(q) = quota.filter(|q| now >= q.starts_at_unix) {
            let elapsed = (now - q.starts_at_unix) % q.window_seconds;
            let start = now - elapsed;
            Self {
                start,
                reset_at: Some(start.saturating_add(q.window_seconds)),
                quota: Some(q.limit_tokens),
                expected: elapsed as f64 / q.window_seconds as f64,
                base: if start == q.starts_at_unix {
                    q.used_tokens
                } else {
                    0
                },
            }
        } else {
            Self {
                start: now - now % USAGE_WINDOW,
                reset_at: None,
                quota: None,
                expected: 0.0,
                base: 0,
            }
        }
    }

    fn used(&self, node: &NodeState) -> u64 {
        self.base.saturating_add(if node.usage.0 == self.start {
            node.usage.1
        } else {
            0
        })
    }

    fn has_headroom(&self, used: u64) -> bool {
        self.quota
            .is_some_and(|quota| quota.saturating_sub(used) as u128 * 20 > quota as u128)
    }

    fn pace(&self, used: u64) -> Option<f64> {
        self.quota
            .map(|quota| used as f64 / quota as f64 - self.expected)
    }
}

pub(crate) struct PoolAttempt {
    pub node: UpstreamNode,
    pub lease: Lease,
    pub reason: SelectionReason,
    pub affinity: Option<String>,
}

pub(crate) struct Lease {
    pool: Arc<ProviderPool>,
    i: usize,
    epoch: u64,
    probe: bool,
    reported: bool,
    key: Option<[u8; 32]>,
}

impl Lease {
    pub fn bind_affinity(&self) {
        let Some(key) = self.key else { return };
        let mut state = self
            .pool
            .state
            .lock()
            .expect("gateway routing state poisoned");
        if state.nodes[self.i].epoch != self.epoch {
            return;
        }
        let now = Instant::now();
        if state.sticky.len() >= MAX_AFFINITIES && !state.sticky.contains_key(&key) {
            state.sticky.retain(|_, (_, until)| *until > now);
            if let Some(oldest) = (state.sticky.len() >= MAX_AFFINITIES)
                .then(|| {
                    state
                        .sticky
                        .iter()
                        .min_by_key(|(_, (_, until))| *until)
                        .map(|(&key, _)| key)
                })
                .flatten()
            {
                state.sticky.remove(&oldest);
            }
        }
        state.sticky.insert(key, (self.i, now + AFFINITY_TTL));
    }

    pub fn finish(
        &mut self,
        outcome: Option<FailureReason>,
        retry_after: Option<Duration>,
        tokens: u64,
    ) -> Option<u64> {
        let mut state = self
            .pool
            .state
            .lock()
            .expect("gateway routing state poisoned");
        let runtime = &mut state.nodes[self.i];
        if tokens != 0 {
            let start = Period::at(now(), self.pool.config.nodes[self.i].quota.as_ref()).start;
            if runtime.usage.0 != start {
                runtime.usage = (start, 0);
            }
            runtime.usage.1 = runtime.usage.1.saturating_add(tokens);
        }
        self.reported = true;
        if runtime.epoch != self.epoch {
            return None;
        }
        if self.probe {
            runtime.probe = false;
        }
        let (reason, duration) = match outcome {
            None => {
                runtime.cooldown = None;
                runtime.consecutive_transient_failures = 0;
                return None;
            }
            Some(reason @ (FailureReason::RateLimited | FailureReason::QuotaExhausted)) => {
                (reason, retry_after.unwrap_or(Duration::from_secs(60)))
            }
            Some(reason @ FailureReason::AuthFailed) => (reason, Duration::from_secs(600)),
            Some(
                reason @ (FailureReason::ServerError
                | FailureReason::TransportError
                | FailureReason::Timeout
                | FailureReason::InvalidResponse),
            ) => {
                let delay = 15 << runtime.consecutive_transient_failures.min(3);
                runtime.consecutive_transient_failures =
                    runtime.consecutive_transient_failures.saturating_add(1);
                (reason, Duration::from_secs(delay))
            }
            Some(_) => return None,
        };
        let now = Instant::now();
        // Overflowing Retry-After values are not usable as absolute deadlines.
        let until = now
            .checked_add(duration)
            .unwrap_or(now + Duration::from_secs(60));
        runtime.cooldown = Some((until, reason));
        runtime.epoch = runtime.epoch.wrapping_add(1);
        Some(millis(until - now))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.probe && !self.reported {
            let mut state = self
                .pool
                .state
                .lock()
                .expect("gateway routing state poisoned");
            let runtime = &mut state.nodes[self.i];
            if runtime.epoch == self.epoch {
                runtime.probe = false;
            }
        }
    }
}

pub(crate) fn classify(
    outcome: AttemptOutcome,
) -> (FailureReason, Option<StatusCode>, Option<Duration>) {
    use FailureReason::*;
    match outcome {
        AttemptOutcome::Timeout => (Timeout, None, None),
        AttemptOutcome::TransportError => (TransportError, None, None),
        AttemptOutcome::InvalidResponse => (InvalidResponse, None, None),
        AttemptOutcome::Quota {
            status,
            retry_after,
        } => (QuotaExhausted, Some(status), retry_after),
        AttemptOutcome::Http {
            status,
            retry_after,
        } => (
            match status {
                StatusCode::TOO_MANY_REQUESTS => RateLimited,
                StatusCode::PAYMENT_REQUIRED => QuotaExhausted,
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
                    AuthFailed
                }
                StatusCode::REQUEST_TIMEOUT => Timeout,
                s if s.is_server_error() => ServerError,
                _ => RequestRejected,
            },
            Some(status),
            retry_after,
        ),
    }
}
