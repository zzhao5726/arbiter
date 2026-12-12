//! 资源库声明与 MCP 原生配置对账。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AgentCapabilities, ConfigAsset, ConflictChoice, ConflictKind, DesiredItem, LibraryLayout,
    ManagedKind, NativeAdapter, PathCtx, SyncAction, SyncEngine, SyncReport, SyncRequest,
    SyncScope, WriteRoute, config_target, document,
};

mod local_scan;
pub use local_scan::{LocalConfigItem, LocalConfigKind, LocalConfigScan, scan_local_agent_configs};

const PREFIX: &str = "library-mcp/";
const ROUTER_NAME: &str = "arbiter-hub";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct McpProbeResult {
    pub ok: bool,
    pub protocol_version: Option<String>,
    pub tools: Vec<McpDiscoveredTool>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct McpDiscoveredTool {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Sse {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    StreamableHttp {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    pub id: String,
    #[serde(default)]
    pub targets: BTreeSet<String>,
    pub transport: McpTransport,
    #[serde(default, rename = "alwaysLoad", alias = "always_load")]
    pub always_load: bool,
    #[serde(default)]
    pub always_load_tools: BTreeSet<String>,
}

impl McpServer {
    pub fn tool_metadata(&self, tool: &str) -> Value {
        json!({"alwaysLoad": self.always_load || self.always_load_tools.contains(tool)})
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.id.is_empty()
            || self.id.len() > 128
            || self.id == ROUTER_NAME
            || !self
                .id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
            || self.targets.iter().any(|agent| {
                agent != "public-sandbox" && crate::agents::config_dir(agent).is_none()
            })
            || self
                .always_load_tools
                .iter()
                .any(|tool| tool.is_empty() || tool.chars().any(char::is_control))
        {
            return Err(document::invalid("invalid MCP server configuration"));
        }
        match &self.transport {
            McpTransport::Stdio { command, args, env } => {
                if command.trim().is_empty()
                    || command.chars().any(char::is_control)
                    || args.iter().any(|arg| arg.contains('\0'))
                    || env.iter().any(|(name, value)| {
                        name.is_empty() || name.contains(['\0', '=']) || value.contains('\0')
                    })
                {
                    return Err(document::invalid(
                        "invalid stdio MCP command or environment",
                    ));
                }
            }
            McpTransport::Sse { url, headers } | McpTransport::StreamableHttp { url, headers } => {
                let url = url::Url::parse(url).map_err(io::Error::other)?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.fragment().is_some()
                    || headers.iter().any(|(name, value)| {
                        name.is_empty()
                            || !name.bytes().all(|ch| {
                                ch.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&ch)
                            })
                            || value.chars().any(char::is_control)
                    })
                {
                    return Err(document::invalid("invalid HTTP MCP endpoint or headers"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpMode {
    #[default]
    Direct,
    Router,
}

pub struct McpRouterConfig {
    pub port: u16,
    /// 控制面签发的 Agent 级专用 Token，不持久化在资源库中。
    pub tokens: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    servers: BTreeMap<String, McpServer>,
    #[serde(default)]
    mode: McpMode,
}

pub struct McpStore {
    layout: LibraryLayout,
}

impl McpStore {
    pub fn new(layout: LibraryLayout) -> Self {
        Self { layout }
    }

    fn settings(&self) -> io::Result<Settings> {
        match fs::read(self.layout.root().join("mcp.json")) {
            Ok(data) => {
                let settings: Settings = serde_json::from_slice(&data).map_err(io::Error::other)?;
                for (id, server) in &settings.servers {
                    if id != &server.id {
                        return Err(document::invalid("MCP configuration ID does not match key"));
                    }
                    server.validate()?;
                }
                Ok(settings)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(error) => Err(error),
        }
    }

    fn update<T>(&self, edit: impl FnOnce(&mut Settings) -> (bool, T)) -> io::Result<T> {
        self.layout.ensure()?;
        let _lock = document::write_lock(self.layout.root(), ".mcp.lock")?;
        let mut settings = self.settings()?;
        let (changed, result) = edit(&mut settings);
        if changed {
            let data = serde_json::to_vec_pretty(&settings).map_err(io::Error::other)?;
            arbiter_workspace::atomic_write_bytes(
                &self.layout.root().join("mcp.json"),
                &data,
                true,
            )
            .map_err(io::Error::other)?;
        }
        Ok(result)
    }

    pub fn list(&self) -> io::Result<Vec<McpServer>> {
        Ok(self.settings()?.servers.into_values().collect())
    }

    pub fn save(&self, server: &McpServer) -> io::Result<()> {
        server.validate()?;
        self.update(|config| {
            let changed = config.servers.get(&server.id) != Some(server);
            if changed {
                config.servers.insert(server.id.clone(), server.clone());
            }
            (changed, ())
        })
    }

    pub fn remove(&self, id: &str) -> io::Result<bool> {
        self.update(|config| {
            let removed = config.servers.remove(id).is_some();
            (removed, removed)
        })
    }

    pub fn mode(&self) -> io::Result<McpMode> {
        Ok(self.settings()?.mode)
    }

    pub fn set_mode(&self, mode: McpMode) -> io::Result<()> {
        self.update(|config| {
            let changed = config.mode != mode;
            config.mode = mode;
            (changed, ())
        })
    }

    pub fn preview(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        router: Option<&McpRouterConfig>,
        choices: &[ConflictChoice],
    ) -> io::Result<SyncReport> {
        self.sync_for_agent(ctx, scope, router, choices, None, SyncAction::Preview)
    }

    pub fn reconcile(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        router: Option<&McpRouterConfig>,
        choices: &[ConflictChoice],
    ) -> io::Result<SyncReport> {
        self.sync_for_agent(ctx, scope, router, choices, None, SyncAction::Apply)
    }

    pub fn sync_for_agent(
        &self,
        ctx: &PathCtx,
        scope: SyncScope,
        router: Option<&McpRouterConfig>,
        choices: &[ConflictChoice],
        selected_agent: Option<&str>,
        action: SyncAction,
    ) -> io::Result<SyncReport> {
        let settings = if action == SyncAction::Rollback {
            Settings::default()
        } else {
            self.settings()?
        };
        let mut items = Vec::new();
        let caps = AgentCapabilities {
            hermes_mcp_json: crate::agents::hermes_home_path("mcp.json")
                .resolve(ctx)
                .is_file(),
            mimo_mcp_settings: !ctx.home.join(".mimo/mcp.json").is_file()
                && ctx.home.join(".mimo/settings.json").is_file(),
            ..AgentCapabilities::default()
        };
        match settings.mode {
            McpMode::Direct => {
                for server in settings.servers.values() {
                    let mut routes = Vec::new();
                    for agent in server.targets.iter().filter(|agent| {
                        selected_agent.is_none_or(|selected| selected == agent.as_str())
                    }) {
                        if let Some(target) =
                            config_target(agent, ctx, scope, ConfigAsset::Mcp, caps)?
                        {
                            routes.push(target.key_route(
                                agent,
                                &server.id,
                                native(agent, &server.transport)?,
                            ));
                        }
                    }
                    if !routes.is_empty() {
                        items.push(item(
                            format!("direct/{}", server.id),
                            &server.id,
                            server.targets.clone(),
                            routes,
                        ));
                    }
                }
            }
            McpMode::Router => {
                let agents: BTreeSet<&String> = settings
                    .servers
                    .values()
                    .flat_map(|server| &server.targets)
                    .collect();
                for agent in agents.into_iter().filter(|agent| {
                    selected_agent.is_none_or(|selected| selected == agent.as_str())
                }) {
                    let Some(target) = config_target(agent, ctx, scope, ConfigAsset::Mcp, caps)?
                    else {
                        continue;
                    };
                    let router = router.filter(|router| router.port != 0).ok_or_else(|| {
                        document::invalid(
                            "MCP Router needs an active loopback port and agent tokens",
                        )
                    })?;
                    let token = router
                        .tokens
                        .get(agent)
                        .filter(|token| {
                            !token.is_empty()
                                && !token
                                    .chars()
                                    .any(|ch| ch.is_control() || ch.is_whitespace())
                        })
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                format!("missing scoped MCP Router token for {agent}"),
                            )
                        })?;
                    let transport = McpTransport::StreamableHttp {
                        url: format!("http://127.0.0.1:{}/mcp/arbiter/hub/{agent}", router.port),
                        headers: BTreeMap::from([(
                            "Authorization".to_owned(),
                            format!("Bearer {token}"),
                        )]),
                    };
                    let route = target.key_route(agent, ROUTER_NAME, native(agent, &transport)?);
                    items.push(item(
                        format!("router/{agent}"),
                        ROUTER_NAME,
                        BTreeSet::from([agent.clone()]),
                        vec![route],
                    ));
                }
            }
        }
        let engine = SyncEngine::new(self.layout.clone(), NativeAdapter::for_context(ctx)?);
        let request = SyncRequest {
            ctx,
            scope,
            items: &items,
            conflict_choices: choices,
        };
        fn is_mcp(id: &str) -> bool {
            id.starts_with(PREFIX)
        }
        engine.sync_selected(&request, is_mcp, selected_agent, action)
    }
}

fn item(id: String, name: &str, targets: BTreeSet<String>, routes: Vec<WriteRoute>) -> DesiredItem {
    DesiredItem {
        id: format!("{PREFIX}{id}"),
        name: name.to_owned(),
        kind: ManagedKind::ConfigKey,
        conflict_kind: ConflictKind::McpServerKey,
        targets,
        routes,
        content: Vec::new(),
        skip_session_for: BTreeSet::new(),
    }
}

fn native(agent: &str, transport: &McpTransport) -> io::Result<Vec<u8>> {
    let value = match transport {
        McpTransport::Stdio { command, args, env } if agent == "opencode" => {
            let command: Vec<_> = std::iter::once(command).chain(args).collect();
            json!({"type": "local", "command": command, "environment": env, "enabled": true})
        }
        McpTransport::Stdio { command, args, env } => {
            json!({"command": command, "args": args, "env": env})
        }
        McpTransport::Sse { url, headers } | McpTransport::StreamableHttp { url, headers } => {
            let sse = matches!(transport, McpTransport::Sse { .. });
            match agent {
                "codex" if sse => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Codex requires Streamable HTTP or stdio; use the Router for an SSE upstream",
                    ));
                }
                "codex" => json!({"url": url, "http_headers": headers}),
                "agy" if sse => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Antigravity 需要 Streamable HTTP 或 stdio，SSE 上游请使用 Router",
                    ));
                }
                "agy" => json!({"serverUrl": url, "headers": headers}),
                "opencode" => {
                    json!({"type": "remote", "url": url, "headers": headers, "enabled": true})
                }
                "qwen" if !sse => json!({"httpUrl": url, "headers": headers}),
                "claude" => {
                    json!({"type": if sse { "sse" } else { "http" }, "url": url, "headers": headers})
                }
                _ => json!({"url": url, "headers": headers}),
            }
        }
    };
    serde_json::to_vec(&value).map_err(io::Error::other)
}
