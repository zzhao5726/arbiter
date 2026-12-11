#[cfg(feature = "server")]
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
#[cfg(feature = "server")]
use futures_util::stream;
#[cfg(feature = "server")]
use hyper::Response;
use serde::{Deserialize, Serialize};
#[cfg(feature = "server")]
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::RoutingStrategy;
#[cfg(feature = "server")]
use crate::{GatewayBody, SseEvent, sse_response};

pub const INSPECTOR_EVENTS_PATH: &str = "/_arbiter/inspector/events";

/// Version 1 payload of the Admin-only `route` SSE event; contains no request content or headers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InspectorEvent {
    pub ts: DateTime<Utc>,
    pub request_id: String,
    pub agent_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_instance_id: Option<Uuid>,
    pub route_group: Option<String>,
    #[serde(flatten)]
    pub detail: InspectorDetail,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InspectorDetail {
    RouteStarted {
        strategy: Option<RoutingStrategy>,
    },
    IntentRouted {
        light: bool,
    },
    NodeSkipped {
        node_id: String,
        reason: SkipReason,
        retry_in_ms: Option<u64>,
    },
    NodeSelected {
        node_id: String,
        provider_id: String,
        model: String,
        reason: SelectionReason,
        attempt: usize,
    },
    AttemptFailed {
        node_id: String,
        reason: FailureReason,
        upstream_status: Option<u16>,
        committed: bool,
    },
    Cooldown {
        node_id: String,
        reason: FailureReason,
        retry_in_ms: u64,
    },
    Failover {
        from_node_id: String,
        to_node_id: String,
        failover_chain: Vec<String>,
    },
    Finished {
        status: u16,
        latency_ms: u64,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
        failover_chain: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Disabled,
    AdapterUnavailable,
    CoolingDown,
    AuthFailed,
    ProbeInFlight,
    StrategyRank,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    Strategy,
    StickyHit,
    ResponsesContinuation,
    HalfOpenProbe,
    CustomRouter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    RateLimited,
    QuotaExhausted,
    AuthFailed,
    ServerError,
    Timeout,
    TransportError,
    InvalidResponse,
    Configuration,
    Conversion,
    RequestRejected,
}

#[cfg(feature = "server")]
#[derive(Clone)]
pub(crate) struct Inspector(broadcast::Sender<InspectorEvent>);

#[cfg(feature = "server")]
impl Inspector {
    pub fn new() -> Self {
        Self(broadcast::channel(256).0)
    }

    pub fn publish(&self, mut event: InspectorEvent) {
        event.ts = SystemTime::now().into();
        let _ = self.0.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<InspectorEvent> {
        self.0.subscribe()
    }

    pub fn response(&self) -> Response<GatewayBody> {
        sse_response(stream::unfold(
            self.subscribe(),
            |mut receiver| async move {
                let event =
                    match tokio::time::timeout(Duration::from_secs(15), receiver.recv()).await {
                        Ok(Ok(event)) => SseEvent::json(Some("route"), &event),
                        Ok(Err(broadcast::error::RecvError::Lagged(count))) => {
                            SseEvent::json(Some("lagged"), &serde_json::json!({"dropped": count}))
                        }
                        Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                        Err(_) => Ok(SseEvent::keep_alive()),
                    };
                Some((event, receiver))
            },
        ))
    }
}

#[cfg(feature = "server")]
pub(crate) fn millis(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}
