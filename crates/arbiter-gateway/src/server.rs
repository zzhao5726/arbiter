use std::convert::Infallible;
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock as SyncRwLock};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use arbiter_workspace::{AppFlavor, arbiter_home, atomic_write_bytes, current_app_flavor};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock, watch};
use tokio::task::{JoinSet, spawn_blocking};
use uuid::Uuid;

use crate::auth::{self, TokenIndex};
use crate::config::{GatewayConfig, OAuthAdapters};
use crate::fs::{check_dir, ensure_dir, open_private};
use crate::inspector::{INSPECTOR_EVENTS_PATH, Inspector, InspectorEvent};
use crate::model::{Endpoint, ModelExtensions, ModelService, Routing};
use crate::pool::ProviderPool;
use crate::sse::{GatewayBody, full_body};
use crate::upstream::{AttemptObserver, ModelRouter};

pub const PROTOCOL_VERSION: u32 = 1;
const RUNTIME_FILE: &str = "gateway-v1.json";
const MAX_CONNECTIONS: usize = 128;

pub const fn default_port(flavor: AppFlavor) -> u16 {
    match flavor {
        AppFlavor::Standard => 13425,
        AppFlavor::Test => 13426,
    }
}

#[derive(Debug, Clone)]
pub struct GatewayOptions {
    pub flavor: AppFlavor,
    /// 显式覆盖风味时，调用者须同时选择对应的独立 Home。
    pub home: PathBuf,
    /// `None` 使用风味默认端口；显式 `0` 由操作系统选空闲端口。
    pub port: Option<u16>,
}

impl Default for GatewayOptions {
    fn default() -> Self {
        Self {
            flavor: current_app_flavor(),
            home: arbiter_home(),
            port: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeMetadata {
    pub pid: u32,
    /// OS 进程启动时间，Unix 秒，与 `sysinfo` 的探活口径相同。
    pub process_start_time: u64,
    pub instance_id: Uuid,
    /// `Standard` / `Test`。
    pub flavor: String,
    /// 规范化的 `arbiter_home`。验证方比较前也应规范化。
    pub home: PathBuf,
    pub port: u16,
    pub admin_token_sha256: String,
    pub protocol_version: u32,
}

impl RuntimeMetadata {
    pub fn path(home: &Path) -> PathBuf {
        home.join("run").join(RUNTIME_FILE)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub instance_id: Uuid,
    pub flavor: String,
    pub home: PathBuf,
    pub port: u16,
    pub pid: u32,
}

impl From<&RuntimeMetadata> for Health {
    fn from(meta: &RuntimeMetadata) -> Self {
        Self {
            ok: true,
            instance_id: meta.instance_id,
            flavor: meta.flavor.clone(),
            home: meta.home.clone(),
            port: meta.port,
            pid: meta.pid,
        }
    }
}

struct RuntimeRecord {
    path: PathBuf,
    // 从发布直至移除元数据，整个实例生命周期持有同 home 的独占锁。
    _lock: File,
}

impl Drop for RuntimeRecord {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct State {
    metadata: RuntimeMetadata,
    credential_dir: PathBuf,
    tokens: RwLock<TokenIndex>,
    reload_lock: Mutex<()>,
    models: ModelService,
    pool_adapters: Option<OAuthAdapters>,
    inspector: Inspector,
    stopping: watch::Sender<bool>,
    mcp: crate::mcp::McpService,
}

/// 一个已绑定 Loopback、已发布运行元数据的 HTTP/1.1 网关实例。
pub struct Gateway {
    listener: TcpListener,
    state: Arc<State>,
    _runtime_record: RuntimeRecord,
}

impl Gateway {
    /// 本机宿主显式调用；仅加载 crate 不会监听端口或写入文件。
    pub async fn bind(options: GatewayOptions) -> Result<Self> {
        Self::bind_with_adapters(options, OAuthAdapters::new()).await
    }

    /// Loads the per-home pool and registers optional trusted OAuth adapters for this instance.
    pub async fn bind_with_adapters(
        options: GatewayOptions,
        adapters: OAuthAdapters,
    ) -> Result<Self> {
        Self::bind_inner(options, Ok(adapters), None).await
    }

    /// 启用模型端点。宿主提供已通过策略与健康筛选的候选和可见模型目录。
    pub async fn bind_with_router(
        options: GatewayOptions,
        router: Arc<dyn ModelRouter>,
        observer: Option<Arc<AttemptObserver>>,
    ) -> Result<Self> {
        Self::bind_inner(options, Err(router), observer).await
    }

    async fn bind_inner(
        options: GatewayOptions,
        routing: Result<OAuthAdapters, Arc<dyn ModelRouter>>,
        observer: Option<Arc<AttemptObserver>>,
    ) -> Result<Self> {
        let (listener, state, record) =
            spawn_blocking(move || prepare(options, routing, observer)).await??;
        Ok(Self {
            listener: TcpListener::from_std(listener)?,
            state: Arc::new(state),
            _runtime_record: record,
        })
    }

    pub fn metadata(&self) -> &RuntimeMetadata {
        &self.state.metadata
    }

    /// In-process control-plane equivalent of the Admin-only Inspector SSE endpoint.
    pub fn subscribe_inspector(&self) -> tokio::sync::broadcast::Receiver<InspectorEvent> {
        self.state.inspector.subscribe()
    }

    /// 由宿主管理退出信号；完成时关闭连接并清理此实例的运行元数据。
    pub async fn serve(self, shutdown: impl Future<Output = ()>) -> Result<()> {
        let mut connections = JoinSet::new();
        let mut stopping = self.state.stopping.subscribe();
        tokio::pin!(shutdown);
        let result = loop {
            tokio::select! {
                _ = &mut shutdown => break Ok(()),
                _ = stopping.wait_for(|stopping| *stopping) => break Ok(()),
                _ = connections.join_next(), if !connections.is_empty() => {},
                accepted = self.listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    let (stream, peer) = match accepted {
                        Ok(connection) => connection,
                        Err(err) => break Err(err).context("接受回环网关连接失败"),
                    };
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let state = Arc::clone(&self.state);
                    let mut stopping = self.state.stopping.subscribe();
                    connections.spawn(async move {
                        let service = service_fn(move |request| {
                            let state = Arc::clone(&state);
                            async move { Ok::<_, Infallible>(handle(request, &state).await) }
                        });
                        let connection = http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(5))
                            .max_buf_size(32 * 1024)
                            .serve_connection(TokioIo::new(stream), service);
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = &mut connection => {},
                            _ = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => {
                                connection.as_mut().graceful_shutdown();
                                let _ = connection.await;
                            }
                        };
                    });
                }
            }
        };
        self.state.stopping.send_replace(true);
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while connections.join_next().await.is_some() {}
        })
        .await;
        connections.shutdown().await;
        result
    }
}

fn prepare(
    options: GatewayOptions,
    routing: Result<OAuthAdapters, Arc<dyn ModelRouter>>,
    observer: Option<Arc<AttemptObserver>>,
) -> Result<(std::net::TcpListener, State, RuntimeRecord)> {
    // 路径允许沿用宿主的 ARBITER_HOME 覆写，以真实目录作为身份和锁的基准。
    let home = match options.home.canonicalize() {
        Ok(home) => home,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            ensure_dir(&options.home, false)?;
            options.home.canonicalize()?
        }
        Err(err) => return Err(err.into()),
    };
    check_dir(&home, false)?;
    let run_dir = home.join("run");
    ensure_dir(&run_dir, false)?;
    let lock = open_private(
        &run_dir.join("gateway-v1.lock"),
        OpenOptions::new().read(true).write(true).create(true),
    )?;
    lock.try_lock()
        .context("无法独占此 Arbiter Home 的网关运行记录")?;

    let (credential_dir, tokens) = auth::initialize(&home)?;
    let (routing, pool_adapters, configured_port) = match routing {
        Ok(adapters) => {
            let pool = ProviderPool::load(&home, &adapters)?;
            let port = pool.port();
            (
                Routing::Pool(SyncRwLock::new(Arc::new(pool))),
                Some(adapters),
                port,
            )
        }
        Err(router) => (Routing::Custom(router), None, None),
    };
    let port = options
        .port
        .or(configured_port)
        .unwrap_or_else(|| default_port(options.flavor));
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .with_context(|| format!("绑定网关 127.0.0.1:{port}"))?;
    listener.set_nonblocking(true)?;
    let inspector = Inspector::new();
    let extensions = ModelExtensions::load(&home, &GatewayConfig::load(&home)?)?;
    let models = ModelService::new(
        &home,
        &credential_dir,
        routing,
        observer,
        inspector.clone(),
        extensions,
    )?;
    let pid = std::process::id();
    let sys_pid = Pid::from_u32(pid);
    let mut system = System::new().context("初始化网关进程身份查询")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[sys_pid]),
        false,
        ProcessRefreshKind::nothing(),
    );
    let start = system
        .process(sys_pid)
        .context("无法核验网关宿主的进程身份")?
        .start_time();
    ensure!(start != 0, "无法取得网关宿主的进程启动时间");
    let metadata = RuntimeMetadata {
        pid,
        process_start_time: start,
        instance_id: Uuid::new_v4(),
        flavor: match options.flavor {
            AppFlavor::Standard => "Standard",
            AppFlavor::Test => "Test",
        }
        .into(),
        home,
        port: listener.local_addr()?.port(),
        admin_token_sha256: tokens.admin_token_sha256.clone(),
        protocol_version: PROTOCOL_VERSION,
    };
    let path = RuntimeMetadata::path(&metadata.home);
    atomic_write_bytes(&path, &serde_json::to_vec_pretty(&metadata)?, true)
        .context("发布网关运行元数据")?;
    let record = RuntimeRecord { path, _lock: lock };
    let mcp = crate::mcp::McpService::new(metadata.home.clone())?;
    let state = State {
        metadata,
        credential_dir,
        tokens: RwLock::new(tokens),
        reload_lock: Mutex::new(()),
        models,
        pool_adapters,
        inspector,
        stopping: watch::channel(false).0,
        mcp,
    };
    Ok((listener, state, record))
}

async fn handle(request: Request<Incoming>, state: &State) -> Response<GatewayBody> {
    // 只处理 origin-form，且以实际监听端口校验唯一 Host；不采信代理或身份声明头。
    if request.uri().scheme().is_some()
        || request.uri().authority().is_some()
        || !request.uri().path().starts_with('/')
        || !valid_host(request.headers(), state.metadata.port)
    {
        return error(StatusCode::FORBIDDEN, "invalid_host");
    }

    let path = request.uri().path();
    if path == "/mcp/arbiter/memory"
        || path == "/mcp/arbiter/hub"
        || path.starts_with("/mcp/arbiter/hub/")
    {
        return state.mcp.handle(request, &state.tokens).await;
    }
    if path != "/_arbiter" && !path.starts_with("/_arbiter/") {
        let Some(endpoint) = Endpoint::parse(path) else {
            return error(StatusCode::NOT_FOUND, "not_found");
        };
        let principal = match endpoint.authorize(&request, &*state.tokens.read().await) {
            Ok(principal) => principal,
            Err(response) => return response,
        };
        return endpoint.handle(request, principal, &state.models).await;
    }
    if let Err(status) = require_admin(request.headers(), &state.tokens).await {
        let code = if status == StatusCode::UNAUTHORIZED {
            "invalid_bearer"
        } else {
            "admin_required"
        };
        return error(status, code);
    }

    match (request.method(), path) {
        (&Method::GET, "/_arbiter/health") => {
            json_response(StatusCode::OK, &Health::from(&state.metadata))
        }
        (&Method::GET, "/_arbiter/tokens/loaded") => {
            let digest = request
                .headers()
                .get("x-arbiter-token-digest")
                .and_then(|value| value.to_str().ok());
            let tokens = state.tokens.read().await;
            let status = if digest.is_some_and(|key| tokens.principal(key).is_some()) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            };
            Response::builder()
                .status(status)
                .body(full_body(Vec::new()))
                .expect("valid empty response")
        }
        (&Method::POST, "/_arbiter/tokens/reload") => {
            let _guard = state.reload_lock.lock().await;
            let dir = state.credential_dir.clone();
            let digest = state.metadata.admin_token_sha256.clone();
            match spawn_blocking(move || auth::reload(&dir, &digest)).await {
                Ok(Ok(index)) => {
                    *state.tokens.write().await = index;
                    json_response(StatusCode::OK, &json!({"ok":true}))
                }
                _ => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "gateway_token_reload_failed",
                ),
            }
        }
        (&Method::POST, "/_arbiter/shutdown") => {
            let instance = state.metadata.instance_id.to_string();
            if request
                .headers()
                .get("x-arbiter-gateway-instance")
                .and_then(|value| value.to_str().ok())
                != Some(instance.as_str())
            {
                return error(StatusCode::CONFLICT, "gateway_instance_mismatch");
            }
            state.stopping.send_replace(true);
            json_response(StatusCode::ACCEPTED, &json!({"ok":true}))
        }
        (&Method::POST, "/_arbiter/reload") => {
            let _guard = state.reload_lock.lock().await;
            let dir = state.credential_dir.clone();
            let digest = state.metadata.admin_token_sha256.clone();
            let home = state.metadata.home.clone();
            let adapters = state.pool_adapters.clone();
            match spawn_blocking(move || {
                let tokens = auth::reload(&dir, &digest)?;
                let pool = adapters
                    .as_ref()
                    .map(|adapters| ProviderPool::load(&home, adapters))
                    .transpose()?;
                let extensions = ModelExtensions::load(&home, &GatewayConfig::load(&home)?)?;
                Ok::<_, anyhow::Error>((tokens, pool, extensions))
            })
            .await
            {
                Ok(Ok((tokens, pool, extensions))) => {
                    let mut index = state.tokens.write().await;
                    if let Some(pool) = pool {
                        state.models.replace_pool(pool);
                    }
                    state.models.replace_extensions(extensions);
                    *index = tokens;
                    json_response(StatusCode::OK, &json!({"ok": true}))
                }
                _ => error(StatusCode::INTERNAL_SERVER_ERROR, "gateway_reload_failed"),
            }
        }
        (&Method::GET, INSPECTOR_EVENTS_PATH) => state.inspector.response(),
        (_, "/_arbiter/health" | INSPECTOR_EVENTS_PATH) => method_not_allowed("GET"),
        (_, "/_arbiter/reload" | "/_arbiter/shutdown") => method_not_allowed("POST"),
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

fn valid_host(headers: &HeaderMap, port: u16) -> bool {
    let values = headers.get_all(header::HOST);
    let mut hosts = values.iter();
    let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some() {
        return false;
    }
    let host = match host.split_once(':') {
        Some((name, raw_port))
            if !raw_port.is_empty()
                && raw_port.bytes().all(|b| b.is_ascii_digit())
                && raw_port.parse::<u16>().ok() == Some(port) =>
        {
            name
        }
        Some(_) => return false,
        None => host,
    };
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<&str, StatusCode> {
    let values = headers.get_all(header::AUTHORIZATION);
    let mut auths = values.iter();
    let token = auths
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
        .map(|(_, token)| token.trim_start_matches(' '))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if auths.next().is_some() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(token)
}

async fn require_admin(headers: &HeaderMap, index: &RwLock<TokenIndex>) -> Result<(), StatusCode> {
    let digest = auth::bearer_digest(bearer(headers)?).ok_or(StatusCode::UNAUTHORIZED)?;
    let index = index.read().await;
    if index.is_admin(&digest) {
        Ok(())
    } else if index.principal(&digest).is_some() {
        Err(StatusCode::FORBIDDEN)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub(crate) fn json_response(status: StatusCode, data: &impl Serialize) -> Response<GatewayBody> {
    let (status, bytes) = match serde_json::to_vec(data) {
        Ok(bytes) => (status, bytes),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"error":{"code":"serialization_failed"}}"#.to_vec(),
        ),
    };
    let mut response = Response::new(full_body(bytes));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn error(status: StatusCode, code: &'static str) -> Response<GatewayBody> {
    let mut response = json_response(status, &json!({"error": {"code": code}}));
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
    }
    response
}

pub(crate) fn method_not_allowed(method: &'static str) -> Response<GatewayBody> {
    let mut response = error(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, header::HeaderValue::from_static(method));
    response
}
