use std::collections::BTreeMap;
use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use arbiter_library::mcp::{McpServer, McpTransport};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use url::Url;

#[cfg(windows)]
mod windows_job;

const MAX_MESSAGE: usize = 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const STDIO_GRACE: Duration = Duration::from_millis(300);

pub(super) struct Session {
    server: McpServer,
    transport: Transport,
    id: u64,
    protocol_version: String,
}

impl Session {
    pub(super) async fn connect(server: &McpServer, client: reqwest::Client) -> Result<Self> {
        Self::connect_until(server, client, std::future::pending()).await
    }

    pub(super) async fn connect_until(
        server: &McpServer,
        client: reqwest::Client,
        cancelled: impl Future<Output = ()>,
    ) -> Result<Self> {
        let mut session = None;
        let handshake = tokio::time::timeout(CONNECT_TIMEOUT, async {
            let transport = Transport::connect(&server.transport, client).await?;
            let client = session.insert(Self {
                server: server.clone(),
                transport,
                id: 0,
                protocol_version: String::new(),
            });
            let response = client
                .request(
                    "initialize",
                    json!({
                        "protocolVersion":super::PROTOCOL,"capabilities":{},
                        "clientInfo":{"name":"arbiter","version":env!("CARGO_PKG_VERSION")}
                    }),
                )
                .await?;
            let protocol = response["protocolVersion"]
                .as_str()
                .context("下游 MCP 未协商协议版本")?;
            ensure!(
                matches!(
                    protocol,
                    "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                ),
                "下游 MCP 协议版本不受支持"
            );
            if let Transport::Http(http) = &mut client.transport {
                http.protocol = Some(HeaderValue::from_str(protocol)?);
            }
            client.protocol_version = protocol.to_owned();
            client
                .transport
                .exchange(
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                    None,
                )
                .await?;
            Ok(())
        });
        let result = tokio::select! {
            biased;
            _ = cancelled => Err(anyhow::anyhow!("MCP 探测已取消")),
            result = handshake => result.context("连接或初始化下游 MCP 超时").and_then(|result| result),
        };
        if let Err(error) = result {
            if let Some(session) = session {
                session
                    .close()
                    .await
                    .with_context(|| format!("{error:#}"))?;
            }
            return Err(error);
        }
        Ok(session.expect("successful handshake has a session"))
    }

    pub(super) fn matches(&self, server: &McpServer) -> bool {
        &self.server == server
    }

    pub(super) fn protocol_version(&self) -> &str {
        &self.protocol_version
    }

    pub(super) async fn list_tools(&mut self) -> Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut params = json!({});
        for _ in 0..10 {
            let response = self.request("tools/list", params).await?;
            tools.extend(
                response["tools"]
                    .as_array()
                    .context("下游 MCP 工具目录无效")?
                    .iter()
                    .cloned(),
            );
            match response.get("nextCursor") {
                None | Some(Value::Null) => return Ok(tools),
                Some(Value::String(cursor)) if !cursor.is_empty() => {
                    params = json!({"cursor":cursor})
                }
                _ => bail!("下游 MCP 工具目录返回无效分页游标"),
            }
        }
        bail!("下游 MCP 工具目录超过 10 页")
    }

    pub(super) async fn close(self) -> Result<()> {
        if let Transport::Stdio(StdioTransport {
            mut child,
            input,
            output,
            #[cfg(windows)]
            job,
        }) = self.transport
        {
            #[cfg(unix)]
            let process_group = child.id();
            drop(input);
            // 在等待进程响应 stdin EOF 时继续读 stdout，避免子进程因管道写满而无法退出。
            let mut output = output;
            let mut sink = tokio::io::sink();
            let wait = async {
                tokio::select! {
                    status = child.wait() => status,
                    _ = tokio::io::copy(&mut output, &mut sink) => child.wait().await,
                }
            };
            let timed_out = match tokio::time::timeout(STDIO_GRACE, wait).await {
                Ok(status) => {
                    status.context("回收下游 MCP 进程失败")?;
                    false
                }
                Err(_) => true,
            };
            #[cfg(windows)]
            drop(job);
            #[cfg(unix)]
            if let Some(pid) = process_group {
                // npx 等启动器可能在退出前派生同组进程。
                if unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) } != 0 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::ESRCH) {
                        child.kill().await.context("终止下游 MCP 进程失败")?;
                        return Err(error).context("终止下游 MCP 进程组失败");
                    }
                }
            }
            if timed_out {
                #[cfg(windows)]
                child.wait().await.context("回收下游 MCP 进程失败")?;
                #[cfg(not(windows))]
                child.kill().await.context("终止并回收下游 MCP 进程失败")?;
            }
        }
        Ok(())
    }

    pub(super) async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let request = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        let response = tokio::time::timeout(
            Duration::from_secs(10),
            self.transport.exchange(request, Some(self.id)),
        )
        .await
        .context("下游 MCP 调用超时")??
        .context("下游 MCP 响应缺失")?;
        if let Some(error) = response.get("error") {
            bail!("下游 MCP 返回 JSON-RPC 错误: {error}");
        }
        response
            .get("result")
            .cloned()
            .context("下游 MCP 响应缺少 result")
    }
}

struct StdioTransport {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    #[cfg(windows)]
    job: windows_job::Job,
}

struct HttpTransport {
    client: reqwest::Client,
    headers: HeaderMap,
    endpoint: Url,
    stream: Option<HttpSse>,
    session_id: Option<HeaderValue>,
    protocol: Option<HeaderValue>,
}

enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
}

impl Transport {
    async fn connect(config: &McpTransport, client: reqwest::Client) -> Result<Self> {
        match config {
            McpTransport::Stdio { command, args, env } => {
                let mut command = Command::new(command);
                command.args(args).env_clear();
                #[cfg(unix)]
                command.process_group(0);
                #[cfg(windows)]
                let job = {
                    command.creation_flags(windows_job::CREATE_SUSPENDED);
                    windows_job::Job::new()?
                };
                for key in [
                    "PATH",
                    "HOME",
                    "USERPROFILE",
                    "LANG",
                    "LC_CTYPE",
                    "TMPDIR",
                    "SYSTEMROOT",
                ] {
                    if let Some(value) = std::env::var_os(key) {
                        command.env(key, value);
                    }
                }
                let mut child = command
                    .envs(env)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()?;
                #[cfg(windows)]
                if let Err(error) = job.attach_and_resume(&child) {
                    child
                        .kill()
                        .await
                        .context("回收未能启动的下游 MCP 进程失败")?;
                    return Err(error);
                }
                let input = child.stdin.take().context("下游 MCP 未创建 stdin")?;
                let output = BufReader::new(child.stdout.take().context("下游 MCP 未创建 stdout")?);
                Ok(Self::Stdio(StdioTransport {
                    child,
                    input,
                    output,
                    #[cfg(windows)]
                    job,
                }))
            }
            McpTransport::StreamableHttp { url, headers } => Ok(Self::Http(HttpTransport {
                client,
                headers: parse_headers(headers)?,
                endpoint: endpoint(url)?,
                stream: None,
                session_id: None,
                protocol: None,
            })),
            McpTransport::Sse { url, headers } => {
                let mut endpoint = endpoint(url)?;
                let headers = parse_headers(headers)?;
                let response = client
                    .get(endpoint.clone())
                    .headers(headers.clone())
                    .header(reqwest::header::ACCEPT, "text/event-stream")
                    .send()
                    .await?
                    .error_for_status()?;
                ensure!(
                    response.status().is_success(),
                    "下游 MCP SSE HTTP {}",
                    response.status()
                );
                ensure!(is_sse(&response), "下游 MCP SSE 响应类型无效");
                let mut stream = HttpSse::new(response);
                loop {
                    let (kind, data) = stream.event().await?;
                    if kind.as_deref() == Some("endpoint") {
                        let target = endpoint.join(&data)?;
                        ensure!(
                            target.origin() == endpoint.origin()
                                && target.username().is_empty()
                                && target.password().is_none()
                                && target.fragment().is_none(),
                            "下游 SSE 声明了不受信任的消息地址"
                        );
                        endpoint = target;
                        break;
                    }
                }
                Ok(Self::Http(HttpTransport {
                    client,
                    headers,
                    endpoint,
                    stream: Some(stream),
                    session_id: None,
                    protocol: None,
                }))
            }
        }
    }

    async fn exchange(&mut self, body: Value, id: Option<u64>) -> Result<Option<Value>> {
        match self {
            Self::Stdio(transport) => {
                let mut bytes = serde_json::to_vec(&body)?;
                bytes.push(b'\n');
                transport.input.write_all(&bytes).await?;
                transport.input.flush().await?;
                let Some(id) = id else {
                    return Ok(None);
                };
                loop {
                    let mut line = Vec::new();
                    let read = (&mut transport.output)
                        .take(MAX_MESSAGE as u64 + 1)
                        .read_until(b'\n', &mut line)
                        .await?;
                    ensure!(
                        read > 0 && read <= MAX_MESSAGE,
                        "下游 MCP 行长度无效或连接已结束"
                    );
                    let message: Value = serde_json::from_slice(&line)?;
                    if message["id"] == id {
                        return Ok(Some(message));
                    }
                }
            }
            Self::Http(transport) => {
                let mut request = transport
                    .client
                    .post(transport.endpoint.clone())
                    .headers(transport.headers.clone())
                    .header(
                        reqwest::header::ACCEPT,
                        "application/json, text/event-stream",
                    )
                    .json(&body);
                if let Some(session_id) = &transport.session_id {
                    request = request.header("mcp-session-id", session_id);
                }
                if let Some(protocol) = &transport.protocol {
                    request = request.header("mcp-protocol-version", protocol);
                }
                let response = request.send().await?.error_for_status()?;
                ensure!(
                    response.status().is_success(),
                    "下游 MCP HTTP {}",
                    response.status()
                );
                if let Some(value) = response.headers().get("mcp-session-id") {
                    transport.session_id = Some(value.clone());
                }
                let Some(id) = id else {
                    return Ok(None);
                };
                if let Some(stream) = &mut transport.stream {
                    return stream.rpc_response(id).await.map(Some);
                }
                if is_sse(&response) {
                    return HttpSse::new(response).rpc_response(id).await.map(Some);
                }
                let bytes = read_http_body(response).await?;
                let message: Value = serde_json::from_slice(&bytes)?;
                ensure!(message["id"] == id, "下游 MCP 响应 ID 不匹配");
                Ok(Some(message))
            }
        }
    }
}

fn parse_headers(config: &BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (key, value) in config {
        let name = HeaderName::from_bytes(key.as_bytes())?;
        ensure!(
            !matches!(
                name.as_str(),
                "host"
                    | "accept"
                    | "connection"
                    | "content-length"
                    | "transfer-encoding"
                    | "content-type"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
            ),
            "MCP 服务端头名称保留给传输层"
        );
        headers.insert(name, HeaderValue::from_str(value)?);
    }
    Ok(headers)
}

fn endpoint(value: &str) -> Result<Url> {
    let url = Url::parse(value)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "下游 MCP 地址必须为 HTTP(S) URL"
    );
    Ok(url)
}

fn is_sse(response: &reqwest::Response) -> bool {
    response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

async fn read_http_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= MAX_MESSAGE,
            "下游 MCP 响应超过大小限制"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

struct HttpSse {
    response: reqwest::Response,
    buffer: Vec<u8>,
    offset: usize,
}

impl HttpSse {
    fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            buffer: Vec::new(),
            offset: 0,
        }
    }

    async fn rpc_response(&mut self, id: u64) -> Result<Value> {
        loop {
            let (_, data) = self.event().await?;
            let message: Value = serde_json::from_str(&data)?;
            if message["id"] == id {
                return Ok(message);
            }
        }
    }

    async fn event(&mut self) -> Result<(Option<String>, String)> {
        let mut event = None;
        let mut data = String::new();
        loop {
            let unconsumed = &self.buffer[self.offset..];
            if let Some(end) = unconsumed.iter().position(|byte| *byte == b'\n') {
                let line = std::str::from_utf8(&unconsumed[..end])?.trim_end_matches('\r');
                self.offset += end + 1;
                if line.is_empty() {
                    if !data.is_empty() {
                        data.pop();
                        return Ok((event, data));
                    }
                    event = None;
                } else if let Some((key, value)) = line.split_once(':') {
                    let value = value.strip_prefix(' ').unwrap_or(value);
                    match key {
                        "event" => event = Some(value.to_owned()),
                        "data" => {
                            data.push_str(value);
                            data.push('\n');
                            ensure!(data.len() <= MAX_MESSAGE, "下游 MCP SSE 事件超过大小限制");
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let Some(chunk) = self.response.chunk().await? else {
                bail!("下游 MCP SSE 连接已关闭");
            };
            ensure!(
                unconsumed.len() + chunk.len() <= MAX_MESSAGE,
                "下游 MCP SSE 帧超过大小限制"
            );
            self.buffer.drain(..self.offset);
            self.offset = 0;
            self.buffer.extend_from_slice(&chunk);
        }
    }
}
