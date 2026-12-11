//! 本地 HTTP/SSE 模型协议网关（Wave 4）。
//!
//! 服务宿主启用 `server` 特性并提供 Tokio 运行时。默认从当前 Home 的
//! [`GatewayConfig`] 加载模型池，也支持由宿主提供自定义路由。
//!
//! `local-token` 仅由可信控制面读取，不应交给 Agent。Unix 下凭据以 `0o600` 创建；
//! Windows 上使用 Arbiter Home 继承的访问权限，自定义 Home 必须为当前用户私有目录。

mod auth;
mod config;
mod control;
mod fs;
mod inspector;
mod ledger;
#[cfg(feature = "server")]
mod luau;
#[cfg(feature = "server")]
pub mod mcp;
#[cfg(feature = "server")]
mod memory;
#[cfg(feature = "server")]
mod middleware;
#[cfg(feature = "server")]
mod model;
#[cfg(feature = "server")]
mod pool;
#[cfg(feature = "server")]
mod protocol;
#[cfg(feature = "server")]
mod response_state;
mod runtime;
#[cfg(feature = "server")]
mod server;
#[cfg(feature = "server")]
mod sse;
#[cfg(feature = "server")]
mod streaming;
mod takeover;
#[cfg(feature = "server")]
mod upstream;

pub use arbiter_workspace as workspace;
pub use arbiter_workspace::AppFlavor;

pub use auth::{
    Scope, SecretToken, TokenPrincipal, issue_scoped_token, read_admin_token, revoke_scoped_token,
};
pub use config::{
    GatewayConfig, IntentRoutingConfig, OAuthAdapter, OAuthAdapters, OAuthError, Protocol,
    ProviderAuthConfig, ProviderNodeConfig, QuotaWindow, RoutingGroupConfig, RoutingStrategy,
    TokenPricing,
};
pub use control::{GatewayControl, GatewayProbeOutcome};
pub use inspector::{
    FailureReason, INSPECTOR_EVENTS_PATH, InspectorDetail, InspectorEvent, SelectionReason,
    SkipReason,
};
pub use ledger::{Ledger, LedgerEntry};
#[cfg(feature = "server")]
pub use memory::{call_memory_tool, memory_tools};
pub use runtime::{Health, PROTOCOL_VERSION, RuntimeMetadata, default_port};
#[cfg(feature = "server")]
pub use server::{Gateway, GatewayOptions};
#[cfg(feature = "server")]
pub use sse::{GatewayBody, SseEvent, sse_response};
pub use takeover::{
    TakeoverChange, TakeoverRecovery, TakeoverWarning, apply_takeover, force_stop_gateway,
    probe_lease_gateway, recover_takeover, restore_takeover, stop_gateway,
};
#[cfg(feature = "server")]
pub use upstream::{
    AttemptObserver, AttemptOutcome, ModelInfo, ModelRouter, RouteError, RoutePlan, RouteRequest,
    StickyHint, UpstreamAuth, UpstreamNode,
};
