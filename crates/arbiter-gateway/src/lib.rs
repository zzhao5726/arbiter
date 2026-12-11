//! 本地 HTTP/SSE 模型协议网关（Wave 4）。
//!
//! 宿主负责提供 Tokio 运行时并调用 [`Gateway::bind`] / [`Gateway::serve`]。
//! 默认从当前 Home 的 [`GatewayConfig`] 加载模型池；也可通过
//! [`Gateway::bind_with_router`] 传入宿主自定义 [`ModelRouter`]。
//!
//! `local-token` 仅由可信控制面读取，不应交给 Agent。Unix 下凭据以 `0o600` 创建；
//! Windows 上使用 Arbiter Home 继承的访问权限，自定义 Home 必须为当前用户私有目录。

mod auth;
mod config;
mod control;
mod fs;
mod inspector;
mod ledger;
mod luau;
mod mcp;
mod memory;
mod middleware;
mod model;
mod pool;
mod protocol;
mod response_state;
mod server;
mod sse;
mod streaming;
mod takeover;
mod upstream;

pub use arbiter_workspace as workspace;
pub use arbiter_workspace::AppFlavor;

pub use auth::{
    Scope, SecretToken, TokenPrincipal, issue_scoped_token, read_admin_token, revoke_scoped_token,
};
pub use config::{
    GatewayConfig, IntentRoutingConfig, OAuthAdapter, OAuthAdapters, OAuthError,
    ProviderAuthConfig, ProviderNodeConfig, QuotaWindow, RoutingGroupConfig, RoutingStrategy,
};
pub use control::{GatewayControl, GatewayProbeOutcome};
pub use inspector::{
    FailureReason, INSPECTOR_EVENTS_PATH, InspectorDetail, InspectorEvent, SelectionReason,
    SkipReason,
};
pub use ledger::{Ledger, LedgerEntry};
pub use memory::{call_memory_tool, memory_tools};
pub use protocol::Protocol;
pub use server::{
    Gateway, GatewayOptions, Health, PROTOCOL_VERSION, RuntimeMetadata, default_port,
};
pub use sse::{GatewayBody, SseEvent, sse_response};
pub use takeover::{
    TakeoverChange, TakeoverRecovery, TakeoverWarning, apply_takeover, force_stop_gateway,
    probe_lease_gateway, recover_takeover, restore_takeover, stop_gateway,
};
pub use upstream::{
    AttemptObserver, AttemptOutcome, ModelInfo, ModelRouter, RouteError, RoutePlan, RouteRequest,
    StickyHint, TokenPricing, UpstreamAuth, UpstreamNode,
};
