mod transport;

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use arbiter_library::{
    LibraryLayout,
    mcp::{McpDiscoveredTool, McpProbeResult, McpServer, McpStore},
};
use futures_util::stream;
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use mlua::{LuaSerdeExt, Value as LuaValue};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};

use crate::auth::{self, TokenIndex};
use crate::memory::{call_memory_tool, memory_tools};
use crate::server::{bearer, json_response};
use crate::{GatewayBody, Scope, SseEvent, TokenPrincipal, sse_response};
use transport::{STDIO_GRACE, Session};

const MAX_BODY: usize = 1024 * 1024;
const PUBLIC_AGENT: &str = "public-sandbox";
const PROTOCOL: &str = "2025-03-26";
const CODE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CODE_CALLS: usize = 16;

/// 临时连接用户选定的 MCP 服务并读取工具目录，不安装配置或调用工具。
pub async fn probe_mcp_server(
    server: &McpServer,
    cancelled: impl Future<Output = ()>,
) -> Result<McpProbeResult> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut cancelled = std::pin::pin!(cancelled);
    let mut session = Session::connect_until(server, mcp_client()?, cancelled.as_mut()).await?;
    let protocol_version = session.protocol_version().to_owned();
    let result = tokio::select! {
        biased;
        _ = cancelled.as_mut() => Err(anyhow::anyhow!("MCP 探测已取消")),
        result = tokio::time::timeout_at(deadline - STDIO_GRACE, session.list_tools()) => {
            result.context("MCP 探测超过 15 秒总时限").and_then(|result| result)
        }
    };
    let closed = session.close().await;
    let tools = match result {
        Ok(tools) => {
            closed?;
            tools
        }
        Err(error) => {
            closed.with_context(|| format!("{error:#}"))?;
            return Err(error);
        }
    };
    let tools = tools
        .into_iter()
        .map(serde_json::from_value::<McpDiscoveredTool>)
        .collect::<serde_json::Result<_>>()
        .context("下游 MCP 返回无效的工具信息")?;
    Ok(McpProbeResult {
        ok: true,
        protocol_version: Some(protocol_version),
        tools,
        error: None,
    })
}

fn mcp_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .build()?)
}

#[derive(Clone)]
pub(crate) struct McpService {
    home: PathBuf,
    client: reqwest::Client,
    pool: Arc<Mutex<HashMap<String, Arc<Mutex<Option<Session>>>>>>,
}

impl McpService {
    pub fn new(home: PathBuf) -> Result<Self> {
        Ok(Self {
            home,
            client: mcp_client()?,
            pool: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub async fn handle(
        &self,
        request: Request<Incoming>,
        tokens: &RwLock<TokenIndex>,
    ) -> Response<GatewayBody> {
        let path = request.uri().path();
        let memory = path == "/mcp/arbiter/memory";
        let agent = path
            .strip_prefix("/mcp/arbiter/hub/")
            .unwrap_or(PUBLIC_AGENT)
            .to_owned();
        let authenticated = bearer(request.headers()).ok().and_then(auth::bearer_digest);
        let principal = match authenticated {
            Some(digest) => {
                let tokens = tokens.read().await;
                if tokens.is_admin(&digest) {
                    Err(StatusCode::FORBIDDEN)
                } else {
                    tokens
                        .principal(&digest)
                        .cloned()
                        .ok_or(StatusCode::UNAUTHORIZED)
                }
            }
            None => Err(StatusCode::UNAUTHORIZED),
        };
        let allowed = principal.and_then(|principal| {
            let compatible_memory_headers = [
                ("x-arbiter-project", principal.bound_project.as_deref()),
                ("x-arbiter-agent", principal.bound_agent.as_deref()),
            ]
            .into_iter()
            .all(|(header, bound)| {
                request
                    .headers()
                    .get_all(header)
                    .iter()
                    .all(|value| value.to_str().is_ok_and(|value| Some(value) == bound))
            });
            if (memory && principal.scopes.contains(&Scope::Memory) && compatible_memory_headers)
                || (!memory
                    && principal.scopes.contains(&Scope::McpHub)
                    && principal.bound_agent.as_deref() == Some(agent.as_str()))
            {
                Ok(principal)
            } else {
                Err(StatusCode::FORBIDDEN)
            }
        });
        if request.method() == Method::GET {
            return match allowed {
                Ok(_) => sse_response(stream::unfold((), |_| async {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    Some((Ok::<_, anyhow::Error>(SseEvent::keep_alive()), ()))
                })),
                Err(status) => RpcError::authorization(status).response(Value::Null),
            };
        }
        if request.method() != Method::POST {
            return crate::server::method_not_allowed("POST, GET");
        }
        let json = tokio::time::timeout(
            Duration::from_secs(5),
            Limited::new(request.into_body(), MAX_BODY).collect(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|body| serde_json::from_slice::<Value>(&body.to_bytes()).ok());
        let id = json
            .as_ref()
            .and_then(|body| body.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let principal = match allowed {
            Ok(principal) => principal,
            Err(status) => return RpcError::authorization(status).response(id),
        };
        let Some(body) = json else {
            return RpcError::parse().response(id);
        };
        let Some(method) = body
            .get("method")
            .and_then(Value::as_str)
            .filter(|_| body["jsonrpc"] == "2.0")
        else {
            return RpcError::invalid("无效的 JSON-RPC 请求").response(id);
        };
        if body.get("id").is_none() {
            return Response::builder()
                .status(StatusCode::ACCEPTED)
                .body(crate::sse::full_body(Vec::new()))
                .expect("valid MCP notification response");
        }
        let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
        let outcome = tokio::time::timeout(
            Duration::from_secs(20),
            self.dispatch(memory, &principal, method, &params),
        )
        .await;
        match outcome {
            Ok(Ok(result)) => json_response(
                StatusCode::OK,
                &json!({"jsonrpc":"2.0","id":id,"result":result}),
            ),
            Ok(Err(err)) => err.response(id),
            Err(_) => RpcError::unavailable("MCP 请求超时").response(id),
        }
    }

    async fn dispatch(
        &self,
        memory: bool,
        principal: &TokenPrincipal,
        method: &str,
        params: &Value,
    ) -> RpcResult<Value> {
        match method {
            "initialize" => {
                let version = params["protocolVersion"]
                    .as_str()
                    .filter(|version| matches!(*version, "2025-11-25" | "2025-06-18" | PROTOCOL))
                    .unwrap_or(PROTOCOL);
                return Ok(json!({
                    "protocolVersion":version,"serverInfo":{"name":"arbiter","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"tools":{}}
                }));
            }
            "ping" => return Ok(json!({})),
            "tools/list" if memory => return Ok(json!({"tools":memory_tools()})),
            "tools/call" if memory => {
                let name = string(params, "name")?.to_owned();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let home = self.home.clone();
                let principal = principal.clone();
                let result = tokio::task::spawn_blocking(move || {
                    call_memory_tool(&home, &principal, &name, args)
                })
                .await
                .map_err(|_| RpcError::unavailable("记忆处理失败"))?
                .map_err(|error| match error.kind() {
                    io::ErrorKind::PermissionDenied => RpcError::denied(),
                    io::ErrorKind::InvalidInput => RpcError::invalid(error.to_string()),
                    _ => RpcError::unavailable("记忆存储不可用"),
                })?;
                return Ok(tool_result(result));
            }
            "tools/list" => {
                let mut tools = router_tools();
                for (server, list) in self.visible_tools(principal).await? {
                    for mut tool in list {
                        let Some(name) = tool["name"].as_str() else {
                            continue;
                        };
                        if server.always_load || server.always_load_tools.contains(name) {
                            let Some(qualified) = qualified_name(&server.id, name) else {
                                continue;
                            };
                            tool["name"] = json!(qualified);
                            if !tool["_meta"].is_object() {
                                tool["_meta"] = json!({});
                            }
                            tool["_meta"]["alwaysLoad"] = json!(true);
                            tools.push(tool);
                        }
                    }
                }
                return Ok(json!({"tools":tools}));
            }
            "tools/call" => {}
            _ => return Err(RpcError::unknown_method()),
        }
        let name = string(params, "name")?;
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match name {
            "find_tools" => {
                let query = args["query"].as_str().unwrap_or_default().to_lowercase();
                let mut tools = Vec::new();
                for (server, list) in self.visible_tools(principal).await? {
                    for tool in list {
                        if tool.to_string().to_lowercase().contains(&query) {
                            tools.push(json!({"server":server.id,"tool":tool}));
                        }
                    }
                }
                Ok(tool_result(json!({"items":tools})))
            }
            "call_tool" => {
                let server = string(&args, "server")?;
                let tool = string(&args, "tool")?;
                self.call(
                    principal,
                    server,
                    tool,
                    args.get("arguments").cloned().unwrap_or_else(|| json!({})),
                )
                .await
            }
            "run_code" => self.run_code(principal, string(&args, "code")?).await,
            _ => {
                let (server, tool) = split_qualified(name).ok_or_else(RpcError::denied)?;
                self.call(principal, &server, &tool, args).await
            }
        }
    }

    async fn allowed_servers(&self, principal: &TokenPrincipal) -> RpcResult<Vec<McpServer>> {
        let Some(agent) = principal.bound_agent.as_deref() else {
            return Err(RpcError::denied());
        };
        let layout = LibraryLayout::new(self.home.join("library"));
        let servers = tokio::task::spawn_blocking(move || McpStore::new(layout).list())
            .await
            .map_err(|_| RpcError::unavailable("无法读取 MCP 资源库"))?
            .map_err(|_| RpcError::unavailable("MCP 资源库不可用"))?;
        Ok(servers
            .into_iter()
            .filter(|server| {
                server.targets.contains(agent) && principal.allowed_mcp_servers.contains(&server.id)
            })
            .collect())
    }

    async fn authorize_mcp_tool(
        &self,
        principal: &TokenPrincipal,
        server: &str,
        tool: &str,
    ) -> RpcResult<McpServer> {
        if tool.is_empty() || tool.len() > 256 || tool.chars().any(char::is_control) {
            return Err(RpcError::denied());
        }
        self.allowed_servers(principal)
            .await?
            .into_iter()
            .find(|entry| entry.id == server)
            .ok_or_else(RpcError::denied)
    }

    async fn visible_tools(
        &self,
        principal: &TokenPrincipal,
    ) -> RpcResult<Vec<(McpServer, Vec<Value>)>> {
        let mut entries = Vec::new();
        for server in self.allowed_servers(principal).await? {
            if let Ok(tools) = self.tools(&server).await {
                entries.push((server, tools));
            }
        }
        Ok(entries)
    }

    async fn call(
        &self,
        principal: &TokenPrincipal,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> RpcResult<Value> {
        // mcp.call()、call_tool、直接暴露工具共用授权路径；只调用下游明确公布的工具。
        let server = self.authorize_mcp_tool(principal, server, tool).await?;
        if !self
            .tools(&server)
            .await?
            .iter()
            .any(|entry| entry["name"] == tool)
        {
            return Err(RpcError::denied());
        }
        self.request(
            &server,
            "tools/call",
            json!({"name":tool,"arguments":arguments}),
        )
        .await
    }

    async fn tools(&self, server: &McpServer) -> RpcResult<Vec<Value>> {
        let response = self.request(server, "tools/list", json!({})).await?;
        response["tools"]
            .as_array()
            .cloned()
            .ok_or_else(|| RpcError::unavailable("下游工具目录无效"))
    }

    async fn request(&self, server: &McpServer, method: &str, params: Value) -> RpcResult<Value> {
        let slot = {
            let mut pool = self.pool.lock().await;
            pool.entry(server.id.clone()).or_default().clone()
        };
        let mut slot = slot.lock().await;
        if slot.as_ref().is_none_or(|session| !session.matches(server)) {
            *slot = None;
            *slot = Some(
                Session::connect(server, self.client.clone())
                    .await
                    .map_err(|_| RpcError::unavailable("下游 MCP 服务无法连接"))?,
            );
        }
        let session = slot.as_mut().expect("session initialized");
        let result = if method == "tools/list" {
            session
                .list_tools()
                .await
                .map(|tools| json!({"tools": tools}))
        } else {
            session.request(method, params).await
        };
        if result.is_err() {
            // 无法确认已发送的下游调用时关闭连接，由后续独立请求重连，不重发。
            *slot = None;
        }
        result.map_err(|_| RpcError::unavailable("下游 MCP 请求失败"))
    }

    async fn run_code(&self, principal: &TokenPrincipal, code: &str) -> RpcResult<Value> {
        if code.len() > 32 * 1024 {
            return Err(RpcError::invalid("Luau 脚本超过 32 KiB"));
        }
        let deadline = Instant::now() + CODE_TIMEOUT;
        let lua = crate::luau::new_sandbox(deadline, 16 * 1024 * 1024)
            .map_err(|_| RpcError::unavailable("无法创建 Luau 沙箱"))?;
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let forbidden = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let denied = Arc::clone(&forbidden);
        let service = self.clone();
        let principal = principal.clone();
        let call = lua
            .create_async_function(
                move |lua, (server, tool, args): (String, String, LuaValue)| {
                    let allowed = counter.fetch_add(1, Ordering::Relaxed) < MAX_CODE_CALLS;
                    let denied = Arc::clone(&denied);
                    let service = service.clone();
                    let principal = principal.clone();
                    async move {
                        if !allowed {
                            return Err(mlua::Error::runtime("工具调用次数超限"));
                        }
                        let args = lua.from_value(args)?;
                        let result = service
                            .call(&principal, &server, &tool, args)
                            .await
                            .map_err(|error| {
                                if error.status == StatusCode::FORBIDDEN {
                                    denied.store(true, Ordering::Relaxed);
                                }
                                mlua::Error::runtime(error.message)
                            })?;
                        lua.to_value(&result)
                    }
                },
            )
            .map_err(|_| RpcError::unavailable("无法绑定 MCP 工具接口"))?;
        let mcp = lua.create_table().map_err(RpcError::lua)?;
        mcp.set("call", call).map_err(RpcError::lua)?;
        mcp.set_readonly(true);
        lua.globals().set("mcp", mcp).map_err(RpcError::lua)?;
        let result =
            tokio::time::timeout_at(deadline.into(), lua.load(code).eval_async::<LuaValue>()).await;
        if forbidden.load(Ordering::Relaxed) {
            return Err(RpcError::denied());
        }
        if calls.load(Ordering::Relaxed) > MAX_CODE_CALLS {
            return Err(RpcError::unavailable("Luau 工具调用次数超限"));
        }
        let value = result
            .map_err(|_| RpcError::unavailable("Luau 执行超时"))?
            .map_err(RpcError::lua)?;
        let value = lua.from_value::<Value>(value).map_err(RpcError::lua)?;
        Ok(tool_result(value))
    }
}

fn qualified_name(server: &str, tool: &str) -> Option<String> {
    // Tool names stay within the portable MCP identifier alphabet, and encode boundaries unambiguously.
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(server, tool)).ok()?);
    (encoded.len() <= 120).then(|| format!("mcp_{encoded}"))
}

fn split_qualified(name: &str) -> Option<(String, String)> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let bytes = URL_SAFE_NO_PAD.decode(name.strip_prefix("mcp_")?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn router_tools() -> Vec<Value> {
    vec![
        json!({"name":"find_tools","description":"在已授权服务上发现工具","inputSchema":{"type":"object","properties":{"query":{"type":"string"}}}}),
        json!({"name":"call_tool","description":"调用已授权服务上的工具","inputSchema":{"type":"object","properties":{"server":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}},"required":["server","tool"]}}),
        json!({"name":"run_code","description":"在受限 Luau 沙箱中运行已授权工具","inputSchema":{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}}),
    ]
}

fn tool_result(value: Value) -> Value {
    json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value})
}

fn string<'a>(value: &'a Value, key: &str) -> RpcResult<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| RpcError::invalid(format!("缺少有效参数 {key}")))
}

type RpcResult<T> = std::result::Result<T, RpcError>;

struct RpcError {
    status: StatusCode,
    code: i32,
    message: String,
}

impl RpcError {
    fn response(self, id: Value) -> Response<GatewayBody> {
        json_response(
            self.status,
            &json!({
                "jsonrpc":"2.0","id":id,"error":{"code":self.code,"message":self.message}
            }),
        )
    }

    fn authorization(status: StatusCode) -> Self {
        if status == StatusCode::FORBIDDEN {
            Self::denied()
        } else {
            Self {
                status,
                code: -32001,
                message: "无效或缺失令牌".into(),
            }
        }
    }

    fn denied() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: -32003,
            message: "工具或目标未授权".into(),
        }
    }

    fn parse() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: -32700,
            message: "无法解析请求".into(),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: -32602,
            message: message.into(),
        }
    }

    fn unknown_method() -> Self {
        Self {
            status: StatusCode::OK,
            code: -32601,
            message: "未知方法".into(),
        }
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::OK,
            code: -32000,
            message: message.into(),
        }
    }

    fn lua(_error: mlua::Error) -> Self {
        Self::unavailable("Luau 执行失败")
    }
}
