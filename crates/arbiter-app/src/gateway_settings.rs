use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail, ensure};
use arbiter_gateway::{
    GatewayConfig, GatewayControl, IntentRoutingConfig, Protocol, ProviderAuthConfig,
    ProviderNodeConfig, RoutingGroupConfig, RoutingStrategy, Scope, TakeoverChange,
    TakeoverWarning, TokenPrincipal, apply_takeover, default_port, force_stop_gateway,
    restore_takeover,
};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde::Deserialize;
use serde_json::json;

use crate::{gateway_inspector_view::start_gateway, state::ArbiterApp};

#[derive(Default)]
pub(crate) struct GatewaySettings {
    config: Option<GatewayConfig>,
    port: Option<Entity<InputState>>,
    running_port: Option<u16>,
    checking: bool,
    node: Option<NodeForm>,
    group: Option<GroupForm>,
    intent: Option<IntentRoutingConfig>,
    intent_timeout: Option<Entity<InputState>>,
    scripts: Vec<PathBuf>,
    busy: bool,
    pub(crate) status: Option<String>,
}

impl GatewaySettings {
    pub(crate) fn release(&mut self) {
        self.config = None;
        self.port = None;
        self.node = None;
        self.group = None;
        self.intent = None;
        self.intent_timeout = None;
        self.scripts.clear();
    }

    pub(crate) fn set_takeover(&mut self, enabled: bool) {
        if let Some(config) = &mut self.config {
            config.takeover = enabled;
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalEndpoint {
    agent: String,
    path: PathBuf,
    endpoint_key: String,
    credential_key: String,
    #[serde(default)]
    endpoint_suffix: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Auth {
    ApiKey,
    Local,
    OAuth,
}

struct NodeForm {
    original_id: Option<String>,
    node: ProviderNodeConfig,
    id: Entity<InputState>,
    provider: Entity<InputState>,
    namespace: Entity<InputState>,
    model: Entity<InputState>,
    root: Entity<InputState>,
    auth: Auth,
    credential_id: Entity<InputState>,
    secret: Entity<InputState>,
    adapter: Entity<InputState>,
    account: Entity<InputState>,
}

struct GroupForm {
    original_id: Option<String>,
    id: Entity<InputState>,
    strategy: RoutingStrategy,
    nodes: Vec<String>,
    weights: BTreeMap<String, Entity<InputState>>,
}

struct Preset {
    name: &'static str,
    id: &'static str,
    protocol: Protocol,
    root: &'static str,
    auth: Auth,
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "Anthropic",
        id: "anthropic",
        protocol: Protocol::Messages,
        root: "https://api.anthropic.com/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "OpenAI",
        id: "openai",
        protocol: Protocol::Responses,
        root: "https://api.openai.com/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "DeepSeek",
        id: "deepseek",
        protocol: Protocol::Chat,
        root: "https://api.deepseek.com/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "OpenRouter",
        id: "openrouter",
        protocol: Protocol::Chat,
        root: "https://openrouter.ai/api/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "GLM",
        id: "glm",
        protocol: Protocol::Chat,
        root: "https://open.bigmodel.cn/api/paas/v4",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "Kimi",
        id: "kimi",
        protocol: Protocol::Chat,
        root: "https://api.moonshot.cn/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "Grok",
        id: "grok",
        protocol: Protocol::Chat,
        root: "https://api.x.ai/v1",
        auth: Auth::ApiKey,
    },
    Preset {
        name: "Ollama",
        id: "ollama",
        protocol: Protocol::Chat,
        root: "http://127.0.0.1:11434/v1",
        auth: Auth::Local,
    },
    Preset {
        name: "自定义",
        id: "",
        protocol: Protocol::Chat,
        root: "",
        auth: Auth::ApiKey,
    },
];

#[derive(Clone, Copy)]
enum SavedForm {
    Node,
    Group,
    Intent,
}

enum Operation {
    Save(GatewayConfig, Option<(String, String)>, Option<SavedForm>),
    Start,
    Stop,
    TestNode(String),
    SetResident(bool),
    EnableTakeover(&'static str),
    RestoreTakeover,
}

fn input(
    value: impl Into<SharedString>,
    placeholder: &'static str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value)
            .placeholder(placeholder)
            .masked(masked)
    })
}

fn value(field: &Entity<InputState>, cx: &App) -> String {
    field.read(cx).value().trim().to_owned()
}

impl NodeForm {
    fn new(
        node: ProviderNodeConfig,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<ArbiterApp>,
    ) -> Self {
        let (auth, credential_id, adapter, account) = match &node.auth {
            ProviderAuthConfig::ApiKey { credential_id } => {
                (Auth::ApiKey, credential_id.as_str(), "", "")
            }
            ProviderAuthConfig::Local => (Auth::Local, "", "", ""),
            ProviderAuthConfig::OAuth { adapter, account } => {
                (Auth::OAuth, "", adapter.as_str(), account.as_str())
            }
        };
        Self {
            original_id: edit.then(|| node.id.clone()),
            id: input(node.id.clone(), "节点 ID", false, window, cx),
            provider: input(node.provider_id.clone(), "供应商 ID", false, window, cx),
            namespace: input(
                node.account_namespace.clone(),
                "账号标识（选填）",
                false,
                window,
                cx,
            ),
            model: input(node.model.clone(), "上游模型 ID", false, window, cx),
            root: input(node.api_root.clone(), "API Root", false, window, cx),
            auth,
            credential_id: input(
                credential_id.to_owned(),
                "凭据 ID（默认取节点 ID）",
                false,
                window,
                cx,
            ),
            secret: input("", "API Key（留空保留已保存的凭据）", true, window, cx),
            adapter: input(adapter.to_owned(), "OAuth 适配器", false, window, cx),
            account: input(account.to_owned(), "OAuth 账号", false, window, cx),
            node,
        }
    }
}

impl ArbiterApp {
    fn copy_gateway_mcp(&mut self, memory: bool, cx: &mut Context<Self>) {
        if self.gateway_settings.busy {
            return;
        }
        let binding = if memory {
            let Some(workspace) = self.active_workspace() else {
                return;
            };
            let Some(project) = self.project_by_id(workspace.project_id) else {
                return;
            };
            let Some(terminal) =
                self.hub
                    .workspace_terminals(workspace.id)
                    .into_iter()
                    .find(|term| {
                        self.active_terminal.as_deref() == Some(term.agent_name.as_str())
                            && term.provider_id != "shell"
                            && term.is_alive()
                    })
            else {
                self.gateway_settings.status =
                    Some("请先在当前工作区选中一个运行中的 Agent 终端".into());
                cx.notify();
                return;
            };
            Some((
                workspace.id,
                project.root_path,
                terminal.provider_id.clone(),
            ))
        } else {
            None
        };
        self.gateway_settings.busy = true;
        cx.spawn(async move |app, cx| {
            let result = cx.background_executor().spawn(async move {
                let home = arbiter_workspace::arbiter_home();
                let (name, path, agent, project, workspace, scope, allowed_mcp_servers) = match binding {
                    Some((workspace, root, agent)) => (
                        "arbiter-memory", "/mcp/arbiter/memory", agent,
                        Some(arbiter_library::memory::project_key(&root)?), Some(workspace.to_string()),
                        Scope::Memory, Vec::new(),
                    ),
                    None => {
                        let agent = "public-sandbox";
                        let store = arbiter_library::mcp::McpStore::new(arbiter_library::LibraryLayout::new(home.join("library")));
                        let servers: Vec<_> = store.list()?.into_iter()
                            .filter(|server| server.targets.contains(agent)).map(|server| server.id).collect();
                        if servers.is_empty() {
                            bail!("资源库中暂无授权给 public-sandbox 的 MCP 服务");
                        }
                        ("arbiter-hub", "/mcp/arbiter/hub", agent.to_owned(), None, None, Scope::McpHub, servers)
                    }
                };
                let control = start_gateway(&home)?;
                let id = format!("mcp-client-{agent}-{}", workspace.as_deref().unwrap_or("public"));
                let token = control.scoped_token(TokenPrincipal {
                    principal_id: id, scopes: vec![scope], bound_agent: Some(agent), bound_project: project,
                    workspace_id: workspace, terminal_instance_id: None, allowed_mcp_servers, allow_memory_global_write: false,
                })?;
                Ok::<_, anyhow::Error>(serde_json::to_string_pretty(&json!({
                    "mcpServers": { (name): {
                        "type":"http", "url":format!("http://127.0.0.1:{}{path}",control.metadata().port),
                        "headers":{"Authorization":format!("Bearer {}",token.expose_secret())}
                    } }
                }))?)
            }).await;
            let _ = app.update(cx, |app, cx| {
                app.gateway_settings.busy = false;
                app.gateway_settings.status = Some(match result {
                    Ok(config) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(config));
                        app.start_gateway_inspector(cx);
                        "已复制带作用域令牌的 MCP 客户端配置".into()
                    }
                    Err(error) => format!("无法签发 MCP 客户端配置：{error:#}"),
                });
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(crate) fn prepare_gateway_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gateway_settings.config.is_none() {
            let home = arbiter_workspace::arbiter_home();
            match GatewayConfig::load(&home) {
                Ok(config) => {
                    self.gateway_settings.port = Some(input(
                        config.port.map(|port| port.to_string()).unwrap_or_default(),
                        "留空使用默认端口，0 自动分配",
                        false,
                        window,
                        cx,
                    ));
                    self.gateway_settings.scripts =
                        std::fs::read_dir(home.join("gateway/middlewares"))
                            .into_iter()
                            .flatten()
                            .filter_map(std::result::Result::ok)
                            .map(|entry| PathBuf::from(entry.file_name()))
                            .filter(|path| path.extension().is_some_and(|ext| ext == "luau"))
                            .collect();
                    self.gateway_settings.scripts.sort();
                    self.gateway_settings.config = Some(config);
                }
                Err(error) => {
                    self.gateway_settings.status = Some(format!("读取网关配置失败：{error:#}"))
                }
            }
        }
        self.refresh_gateway_status(cx);
        self.start_gateway_inspector(cx);
    }

    pub(crate) fn refresh_gateway_status(&mut self, cx: &mut Context<Self>) {
        if self.gateway_settings.checking || self.gateway_settings.busy {
            return;
        }
        self.gateway_settings.checking = true;
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    GatewayControl::attach(&arbiter_workspace::arbiter_home())
                        .map(|control| control.map(|control| control.metadata().port))
                })
                .await;
            let _ = app.update(cx, |app, cx| {
                app.gateway_settings.checking = false;
                match result {
                    Ok(port) => app.gateway_settings.running_port = port,
                    Err(error) => {
                        app.gateway_settings.running_port = None;
                        app.gateway_settings.status = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_gateway_operation(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.gateway_settings.busy || self.gateway_settings.checking {
            return;
        }
        let saved_form = match &operation {
            Operation::Save(_, _, form) => *form,
            _ => None,
        };
        self.gateway_settings.busy = true;
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { run(operation) })
                .await;
            let _ = app.update(cx, |app, cx| {
                app.gateway_settings.busy = false;
                app.gateway_settings.status = Some(match result {
                    Ok((message, warnings, config)) => {
                        if app.gateway_settings.config.is_some() {
                            app.gateway_settings.config = Some(config);
                        }
                        match saved_form {
                            Some(SavedForm::Node) => app.gateway_settings.node = None,
                            Some(SavedForm::Group) => app.gateway_settings.group = None,
                            Some(SavedForm::Intent) => {
                                app.gateway_settings.intent = None;
                                app.gateway_settings.intent_timeout = None;
                            }
                            None => {}
                        }
                        app.gateway_warnings(warnings, cx);
                        message
                    }
                    Err(error) => format!("{error:#}"),
                });
                if app.current_library_tab() == Some(crate::state::LibraryTab::ProvidersAndGateway)
                    || app.gateway_inspector.visible
                {
                    app.refresh_gateway_status(cx);
                    app.start_gateway_inspector(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save_node(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.gateway_settings;
        let (Some(form), Some(mut config)) = (&prefs.node, prefs.config.clone()) else {
            return;
        };
        let mut node = form.node.clone();
        node.id = form
            .original_id
            .clone()
            .unwrap_or_else(|| value(&form.id, cx));
        node.provider_id = value(&form.provider, cx);
        node.model = value(&form.model, cx);
        node.api_root = value(&form.root, cx);
        let namespace = value(&form.namespace, cx);
        node.account_namespace = if namespace.is_empty() {
            node.id.clone()
        } else {
            namespace
        };
        let mut key = None;
        node.auth = match form.auth {
            Auth::ApiKey => {
                let id = value(&form.credential_id, cx);
                let id = if id.is_empty() { node.id.clone() } else { id };
                let secret = value(&form.secret, cx);
                if !secret.is_empty() {
                    key = Some((id.clone(), secret));
                }
                ProviderAuthConfig::ApiKey { credential_id: id }
            }
            Auth::Local => ProviderAuthConfig::Local,
            Auth::OAuth => ProviderAuthConfig::OAuth {
                adapter: value(&form.adapter, cx),
                account: value(&form.account, cx),
            },
        };
        if let Some(original) = &form.original_id {
            if let Some(target) = config.nodes.iter_mut().find(|node| &node.id == original) {
                *target = node;
            }
        } else {
            config.nodes.push(node);
        }
        self.run_gateway_operation(Operation::Save(config, key, Some(SavedForm::Node)), cx);
    }

    fn save_group(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.gateway_settings;
        let (Some(form), Some(mut config)) = (&prefs.group, prefs.config.clone()) else {
            return;
        };
        let mut weights = BTreeMap::new();
        for node in &form.nodes {
            let Some(field) = form.weights.get(node) else {
                continue;
            };
            let raw = value(field, cx);
            if !raw.is_empty() {
                match raw.parse::<u32>() {
                    Ok(weight) => {
                        weights.insert(node.clone(), weight);
                    }
                    Err(error) => {
                        prefs.status = Some(format!("节点 {node} 的权重无效：{error}"));
                        cx.notify();
                        return;
                    }
                }
            }
        }
        let group = RoutingGroupConfig {
            id: value(&form.id, cx),
            strategy: form.strategy,
            nodes: form.nodes.clone(),
            weights,
        };
        if let Some(original) = &form.original_id {
            if let Some(target) = config.groups.iter_mut().find(|group| &group.id == original) {
                *target = group;
            }
        } else {
            config.groups.push(group);
        }
        self.run_gateway_operation(Operation::Save(config, None, Some(SavedForm::Group)), cx);
    }
}

fn model_principal(prefix: &str, agent: Option<String>) -> TokenPrincipal {
    TokenPrincipal {
        principal_id: format!("{prefix}-{}", agent.as_deref().unwrap_or("local")),
        scopes: vec![Scope::ModelInvoke],
        bound_agent: agent,
        bound_project: None,
        workspace_id: None,
        terminal_instance_id: None,
        allowed_mcp_servers: Vec::new(),
        allow_memory_global_write: false,
    }
}

fn run(operation: Operation) -> Result<(String, Vec<TakeoverWarning>, GatewayConfig)> {
    let home = arbiter_workspace::arbiter_home();
    let mut config = GatewayConfig::load(&home)?;
    let mut warnings = Vec::new();
    let message = match operation {
        Operation::Save(mut candidate, key, _) => {
            candidate.resident = config.resident;
            candidate.takeover = config.takeover;
            candidate.save_with_api_key(
                &home,
                key.as_ref().map(|(id, key)| (id.as_str(), key.as_str())),
            )?;
            let port_changed = candidate.port != config.port;
            config = candidate;
            let reload = GatewayControl::attach(&home)
                .and_then(|control| control.map_or(Ok(()), |control| control.reload()));
            if let Err(error) = reload {
                format!("配置已保存，网关热重载失败（{error:#}）")
            } else if port_changed {
                "配置已保存，重启网关后切换端口".to_owned()
            } else {
                "网关配置已保存".to_owned()
            }
        }
        Operation::Start => {
            let control = start_gateway(&home)?;
            format!("网关已连接到 127.0.0.1:{}", control.metadata().port)
        }
        Operation::Stop => {
            warnings = force_stop_gateway(&home)?;
            config.takeover = false;
            config.save(&home)?;
            "网关已停止，外部 CLI 配置已还原".into()
        }
        Operation::TestNode(node) => {
            let control = GatewayControl::attach(&home)?.context("请先启动网关")?;
            control.test_node(&node)?;
            format!("节点 {node} 连通测试通过")
        }
        Operation::SetResident(enabled) => {
            config.resident = enabled;
            config.save(&home)?;
            if enabled {
                "已开启关闭应用后常驻"
            } else {
                "已关闭常驻"
            }
            .into()
        }
        Operation::EnableTakeover(agent) => {
            let control = start_gateway(&home)?;
            let changes = match agent {
                "legacy" => {
                    let targets: Vec<ExternalEndpoint> = serde_json::from_slice(&std::fs::read(
                        home.join("gateway/takeover-targets.json"),
                    )?)?;
                    let mut changes = Vec::new();
                    for target in targets {
                        let token = control.scoped_token(model_principal(
                            "external-takeover",
                            Some(target.agent),
                        ))?;
                        let path =
                            arbiter_workspace::normalize_user_path(&target.path.to_string_lossy());
                        let endpoint = format!(
                            "http://127.0.0.1:{}{}",
                            control.metadata().port,
                            target.endpoint_suffix
                        );
                        changes.extend([
                            TakeoverChange {
                                target_path: path.clone(),
                                key_path: target.endpoint_key,
                                value: json!(endpoint),
                            },
                            TakeoverChange {
                                target_path: path,
                                key_path: target.credential_key,
                                value: json!(token.expose_secret()),
                            },
                        ]);
                    }
                    changes
                }
                _ => preset_takeover(&control, &config, agent)?,
            };
            ensure!(!changes.is_empty(), "没有可接管的外部 CLI 配置");
            apply_takeover(&control, changes)?;
            config.takeover = true;
            config.save(&home)?;
            "已接管外部 CLI · 新会话使用本地网关".into()
        }
        Operation::RestoreTakeover => {
            warnings = restore_takeover(&home)?;
            config.takeover = false;
            config.save(&home)?;
            "已处理外部 CLI 配置还原".into()
        }
    };
    Ok((message, warnings, config))
}

fn preset_takeover(
    control: &GatewayControl,
    config: &GatewayConfig,
    agent: &str,
) -> Result<Vec<TakeoverChange>> {
    let model = config
        .groups
        .iter()
        .find(|group| {
            config
                .nodes
                .iter()
                .any(|node| node.enabled && group.nodes.contains(&node.id))
        })
        .map(|group| group.id.as_str())
        .or_else(|| {
            config
                .nodes
                .iter()
                .find(|node| node.enabled)
                .map(|node| node.model.as_str())
        })
        .context("请先保存至少一个启用的网关节点")?;
    let token =
        control.scoped_token(model_principal("external-takeover", Some(agent.to_owned())))?;
    let endpoint = format!("http://127.0.0.1:{}", control.metadata().port);
    let (path, settings) = match agent {
        "claude" => (
            arbiter_workspace::normalize_user_path("~/.claude/settings.json"),
            vec![
                ("/env/ANTHROPIC_BASE_URL", json!(endpoint)),
                ("/env/ANTHROPIC_AUTH_TOKEN", json!(token.expose_secret())),
                ("/env/ANTHROPIC_MODEL", json!(model)),
                ("/env/ANTHROPIC_DEFAULT_HAIKU_MODEL", json!(model)),
                ("/env/ANTHROPIC_DEFAULT_SONNET_MODEL", json!(model)),
                ("/env/ANTHROPIC_DEFAULT_OPUS_MODEL", json!(model)),
            ],
        ),
        "codex" => (
            std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| arbiter_workspace::normalize_user_path("~/.codex"))
                .join("config.toml"),
            vec![
                ("/model", json!(model)),
                ("/model_provider", json!("arbiter_gateway")),
                (
                    "/model_providers/arbiter_gateway/name",
                    json!("Arbiter Gateway"),
                ),
                (
                    "/model_providers/arbiter_gateway/base_url",
                    json!(format!("{endpoint}/v1")),
                ),
                (
                    "/model_providers/arbiter_gateway/wire_api",
                    json!("responses"),
                ),
                (
                    "/model_providers/arbiter_gateway/experimental_bearer_token",
                    json!(token.expose_secret()),
                ),
            ],
        ),
        "opencode" => {
            let dir = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| arbiter_workspace::normalize_user_path("~/.config"))
                .join("opencode");
            let jsonc = dir.join("opencode.jsonc");
            let path = if jsonc.is_file() {
                jsonc
            } else {
                dir.join("opencode.json")
            };
            (
                path,
                vec![
                    ("/model", json!(format!("arbiter_gateway/{model}"))),
                    (
                        "/provider/arbiter_gateway",
                        json!({
                            "name":"Arbiter Gateway",
                            "npm":"@ai-sdk/openai-compatible",
                            "options":{"baseURL":format!("{endpoint}/v1"), "apiKey":token.expose_secret()},
                            "models":{(model):{"name":model}}
                        }),
                    ),
                ],
            )
        }
        _ => bail!("未知的接管预设 {agent}"),
    };
    Ok(settings
        .into_iter()
        .map(|(key, value)| TakeoverChange {
            target_path: path.clone(),
            key_path: key.into(),
            value,
        })
        .collect())
}

fn control(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    action: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> Button {
    Button::new(id)
        .secondary()
        .with_size(Size::Small)
        .label(label)
        .disabled(!enabled)
        .on_click(cx.listener(move |app, _, window, cx| action(app, window, cx)))
}

fn section(title: &'static str, theme: &Theme) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .border_1()
        .rounded_md()
        .border_color(theme.border)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

fn field(label: &'static str, state: &Entity<InputState>) -> Div {
    v_flex()
        .gap_1()
        .min_w(px(145.))
        .flex_1()
        .child(div().text_xs().child(label))
        .child(Input::new(state))
}

fn choice(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    action: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> Button {
    let button = control(id, label, enabled, action, cx);
    if selected { button.primary() } else { button }
}

pub(crate) fn render(app: &ArbiterApp, _: &mut Window, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let prefs = &app.gateway_settings;
    let theme = cx.theme().clone();
    let ready = !prefs.busy && !prefs.checking;
    let running = prefs.running_port.is_some();
    let service = section("本地路由网关", &theme)
        .child(div().text_sm().child(if prefs.checking {
            "正在检查网关状态…".to_owned()
        } else if let Some(port) = prefs.running_port {
            format!("运行中 · 127.0.0.1:{port}")
        } else {
            match prefs.config.as_ref().and_then(|config| config.port) {
                Some(0) => "未连接 · 启动时自动分配端口".into(),
                Some(port) => format!("未连接 · 配置端口 {port}"),
                None => format!(
                    "未连接 · 默认端口 {}",
                    default_port(arbiter_workspace::current_app_flavor())
                ),
            }
        }))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(control(
                    "gateway-start",
                    "启动或连接",
                    ready && !running,
                    |app, _, cx| app.run_gateway_operation(Operation::Start, cx),
                    cx,
                ))
                .child(control(
                    "gateway-refresh",
                    "刷新状态",
                    ready,
                    |app, _, cx| {
                        app.refresh_gateway_status(cx);
                        app.start_gateway_inspector(cx);
                    },
                    cx,
                ))
                .child(control(
                    "gateway-stop",
                    "停止并还原",
                    ready,
                    |app, _, cx| app.run_gateway_operation(Operation::Stop, cx),
                    cx,
                ))
                .child(control(
                    "gateway-inspector",
                    "实时路由透视器",
                    true,
                    |app, _, cx| {
                        app.gateway_inspector.visible = true;
                        app.start_gateway_inspector(cx);
                        cx.notify();
                    },
                    cx,
                )),
        )
        .children(
            prefs
                .status
                .as_ref()
                .map(|status| div().text_sm().child(status.clone())),
        );
    let Some(config) = &prefs.config else {
        return service.into_any_element();
    };
    let resident = config.resident;
    let takeover = config.takeover;
    let service = service
        .child(
            h_flex()
                .gap_2()
                .items_end()
                .flex_wrap()
                .children(prefs.port.as_ref().map(|port| field("监听端口", port)))
                .child(control(
                    "gateway-save-port",
                    "保存端口",
                    ready,
                    |app, _, cx| {
                        let prefs = &mut app.gateway_settings;
                        let (Some(mut config), Some(port)) = (prefs.config.clone(), &prefs.port)
                        else {
                            return;
                        };
                        let raw = value(port, cx);
                        config.port = if raw.is_empty() {
                            None
                        } else {
                            match raw.parse::<u16>() {
                                Ok(port) => Some(port),
                                Err(error) => {
                                    prefs.status = Some(format!("监听端口无效：{error}"));
                                    cx.notify();
                                    return;
                                }
                            }
                        };
                        app.run_gateway_operation(Operation::Save(config, None, None), cx);
                    },
                    cx,
                ))
                .child(choice(
                    "gateway-resident",
                    if resident {
                        "关闭应用后常驻 ✓"
                    } else {
                        "关闭应用后常驻"
                    },
                    resident,
                    ready,
                    move |app, _, cx| {
                        app.run_gateway_operation(Operation::SetResident(!resident), cx)
                    },
                    cx,
                )),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(control(
                    "gateway-copy-public-mcp",
                    "复制公共沙箱 MCP 配置",
                    ready,
                    |app, _, cx| app.copy_gateway_mcp(false, cx),
                    cx,
                ))
                .child(control(
                    "gateway-copy-memory-mcp",
                    "复制当前 Agent 的记忆 MCP 配置",
                    ready && app.active_workspace_id.is_some(),
                    |app, _, cx| app.copy_gateway_mcp(true, cx),
                    cx,
                )),
        );
    let mut agents = section("外部 Agent 接管", &theme).child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("预设使用首个可用路由组或模型，新启动的 Agent 会话生效。"),
    );
    if takeover {
        agents = agents.child(control(
            "gateway-restore",
            "已接管 · 还原外部 CLI",
            ready,
            |app, _, cx| app.run_gateway_operation(Operation::RestoreTakeover, cx),
            cx,
        ));
    } else {
        let mut presets = h_flex().gap_2().flex_wrap();
        for (id, label) in [
            ("claude", "接管 Claude Code"),
            ("codex", "接管 Codex"),
            ("opencode", "接管 OpenCode"),
        ] {
            presets = presets.child(control(
                SharedString::from(format!("gateway-takeover-{id}")),
                label,
                ready,
                move |app, _, cx| app.run_gateway_operation(Operation::EnableTakeover(id), cx),
                cx,
            ));
        }
        if arbiter_workspace::arbiter_home()
            .join("gateway/takeover-targets.json")
            .is_file()
        {
            presets = presets.child(control(
                "gateway-takeover-legacy",
                "启用已有接管配置",
                ready,
                |app, _, cx| app.run_gateway_operation(Operation::EnableTakeover("legacy"), cx),
                cx,
            ));
        }
        agents = agents.child(presets);
    }
    div()
        .id("gateway-settings-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .child(
            v_flex()
                .gap_3()
                .p_3()
                .child(service)
                .child(render_nodes(prefs, config, ready, running, &theme, cx))
                .child(render_groups(prefs, config, ready, &theme, cx))
                .child(render_extensions(prefs, config, ready, &theme, cx))
                .child(agents)
                .child(crate::settings_view::render_direct_endpoint(app, cx)),
        )
        .into_any_element()
}

fn render_nodes(
    prefs: &GatewaySettings,
    config: &GatewayConfig,
    ready: bool,
    running: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let mut templates = h_flex().gap_2().flex_wrap();
    for (index, preset) in PRESETS.iter().enumerate() {
        templates = templates.child(control(
            ("gateway-template", index),
            preset.name,
            ready,
            move |app, window, cx| {
                let node = ProviderNodeConfig {
                    id: String::new(),
                    provider_id: preset.id.to_owned(),
                    account_namespace: String::new(),
                    protocol: preset.protocol,
                    model: String::new(),
                    api_root: preset.root.to_owned(),
                    auth: if preset.auth == Auth::Local {
                        ProviderAuthConfig::Local
                    } else {
                        ProviderAuthConfig::ApiKey {
                            credential_id: String::new(),
                        }
                    },
                    enabled: true,
                    forward_session_affinity: false,
                    can_resume_responses: false,
                    pricing: None,
                    quota: None,
                    score: 0.0,
                };
                app.gateway_settings.node = Some(NodeForm::new(node, false, window, cx));
                cx.notify();
            },
            cx,
        ));
    }
    let mut panel = section("供应商与节点", theme)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("从模板添加节点"),
        )
        .child(templates);
    for (index, node) in config.nodes.iter().enumerate() {
        let id = node.id.clone();
        let title = format!("{} · {}", node.id, node.model);
        let summary = format!(
            "{} · {} · {}",
            node.provider_id,
            protocol_label(node.protocol),
            node.api_root
        );
        let enabled = node.enabled;
        let row = h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(180.))
                    .gap_1()
                    .child(div().text_sm().child(title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    ),
            )
            .child(choice(
                ("gateway-enable-node", index),
                if enabled { "已启用" } else { "已停用" },
                enabled,
                ready,
                move |app, _, cx| {
                    if let Some(mut config) = app.gateway_settings.config.clone() {
                        config.nodes[index].enabled = !enabled;
                        app.run_gateway_operation(Operation::Save(config, None, None), cx);
                    }
                },
                cx,
            ))
            .child(control(
                ("gateway-test-node", index),
                "连通测试",
                ready && running && enabled,
                move |app, _, cx| {
                    app.run_gateway_operation(Operation::TestNode(id.clone()), cx);
                },
                cx,
            ))
            .child(control(
                ("gateway-edit-node", index),
                "编辑",
                ready,
                move |app, window, cx| {
                    if let Some(config) = &app.gateway_settings.config {
                        app.gateway_settings.node =
                            Some(NodeForm::new(config.nodes[index].clone(), true, window, cx));
                        cx.notify();
                    }
                },
                cx,
            ))
            .child(control(
                ("gateway-remove-node", index),
                "删除",
                ready,
                move |app, _, cx| {
                    if let Some(mut config) = app.gateway_settings.config.clone() {
                        config.nodes.remove(index);
                        app.run_gateway_operation(Operation::Save(config, None, None), cx);
                    }
                },
                cx,
            ));
        panel = panel.child(row);
    }

    let Some(form) = &prefs.node else {
        return panel;
    };
    let mut protocols = h_flex()
        .gap_2()
        .flex_wrap()
        .child(div().text_sm().child("协议"));
    for (index, protocol) in [
        Protocol::Chat,
        Protocol::Responses,
        Protocol::Messages,
        Protocol::Gemini,
    ]
    .into_iter()
    .enumerate()
    {
        protocols = protocols.child(choice(
            ("gateway-node-protocol", index),
            protocol_label(protocol),
            form.node.protocol == protocol,
            ready,
            move |app, _, cx| {
                if let Some(form) = &mut app.gateway_settings.node {
                    form.node.protocol = protocol;
                    if protocol != Protocol::Responses {
                        form.node.can_resume_responses = false;
                    }
                    cx.notify();
                }
            },
            cx,
        ));
    }
    let mut auth = h_flex()
        .gap_2()
        .flex_wrap()
        .child(div().text_sm().child("认证"));
    for (index, (mode, label)) in [
        (Auth::ApiKey, "API Key"),
        (Auth::Local, "本地免认证"),
        (Auth::OAuth, "OAuth"),
    ]
    .into_iter()
    .enumerate()
    {
        auth = auth.child(choice(
            ("gateway-node-auth", index),
            label,
            form.auth == mode,
            ready,
            move |app, _, cx| {
                if let Some(form) = &mut app.gateway_settings.node {
                    form.auth = mode;
                    cx.notify();
                }
            },
            cx,
        ));
    }
    let mut editor = v_flex()
        .gap_2()
        .child(
            h_flex()
                .items_end()
                .gap_2()
                .flex_wrap()
                .children(
                    form.original_id
                        .is_none()
                        .then(|| field("节点 ID", &form.id)),
                )
                .child(field("供应商 ID", &form.provider))
                .child(field("账号标识", &form.namespace)),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(field("上游模型", &form.model))
                .child(field("API Root", &form.root)),
        )
        .child(protocols)
        .child(auth);
    editor = match form.auth {
        Auth::ApiKey => editor.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(field("凭据 ID", &form.credential_id))
                .child(field("API Key", &form.secret)),
        ),
        Auth::Local => editor,
        Auth::OAuth => editor.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(field("适配器 ID", &form.adapter))
                .child(field("账号", &form.account)),
        ),
    };
    panel.child(
        editor.child(
            h_flex()
                .gap_2()
                .child(control(
                    "gateway-save-node",
                    "保存节点",
                    ready,
                    |app, _, cx| app.save_node(cx),
                    cx,
                ))
                .child(control(
                    "gateway-cancel-node",
                    "取消",
                    ready,
                    |app, _, cx| {
                        app.gateway_settings.node = None;
                        cx.notify();
                    },
                    cx,
                )),
        ),
    )
}

fn protocol_label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Chat => "Chat Completions",
        Protocol::Responses => "Responses",
        Protocol::Messages => "Messages",
        Protocol::Gemini => "Gemini",
    }
}

fn group_form(
    group: Option<&RoutingGroupConfig>,
    config: &GatewayConfig,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> GroupForm {
    let weights = config
        .nodes
        .iter()
        .map(|node| {
            let weight = group.and_then(|group| group.weights.get(&node.id));
            (
                node.id.clone(),
                input(
                    weight.map(u32::to_string).unwrap_or_default(),
                    "Smart 权重",
                    false,
                    window,
                    cx,
                ),
            )
        })
        .collect();
    GroupForm {
        original_id: group.map(|group| group.id.clone()),
        id: input(
            group.map(|group| group.id.clone()).unwrap_or_default(),
            "如 group/daily-coding",
            false,
            window,
            cx,
        ),
        strategy: group.map_or(RoutingStrategy::Smart, |group| group.strategy),
        nodes: group.map_or_else(Vec::new, |group| group.nodes.clone()),
        weights,
    }
}

fn render_groups(
    prefs: &GatewaySettings,
    config: &GatewayConfig,
    ready: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let mut panel = section("路由组", theme).child(control(
        "gateway-add-group",
        "添加路由组",
        ready && !config.nodes.is_empty(),
        |app, window, cx| {
            if let Some(config) = &app.gateway_settings.config {
                app.gateway_settings.group = Some(group_form(None, config, window, cx));
                cx.notify();
            }
        },
        cx,
    ));
    for (index, group) in config.groups.iter().enumerate() {
        panel = panel.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().text_sm().flex_1().child(format!(
                    "{} · {:?} · {}",
                    group.id,
                    group.strategy,
                    group.nodes.join(" → ")
                )))
                .child(control(
                    ("gateway-edit-group", index),
                    "编辑",
                    ready,
                    move |app, window, cx| {
                        if let Some(config) = &app.gateway_settings.config {
                            app.gateway_settings.group =
                                Some(group_form(Some(&config.groups[index]), config, window, cx));
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .child(control(
                    ("gateway-remove-group", index),
                    "删除",
                    ready,
                    move |app, _, cx| {
                        if let Some(mut config) = app.gateway_settings.config.clone() {
                            config.groups.remove(index);
                            app.run_gateway_operation(Operation::Save(config, None, None), cx);
                        }
                    },
                    cx,
                )),
        );
    }
    let Some(form) = &prefs.group else {
        return panel;
    };
    let mut strategies = h_flex().gap_2().flex_wrap();
    for (index, strategy) in [
        RoutingStrategy::Smart,
        RoutingStrategy::Order,
        RoutingStrategy::Rotate,
        RoutingStrategy::Usage,
        RoutingStrategy::Pace,
    ]
    .into_iter()
    .enumerate()
    {
        strategies = strategies.child(choice(
            ("gateway-strategy", index),
            format!("{strategy:?}"),
            form.strategy == strategy,
            ready,
            move |app, _, cx| {
                if let Some(form) = &mut app.gateway_settings.group {
                    form.strategy = strategy;
                    cx.notify();
                }
            },
            cx,
        ));
    }
    let mut members = h_flex().gap_2().flex_wrap();
    for (index, node) in config.nodes.iter().enumerate() {
        let id = node.id.clone();
        members = members.child(choice(
            ("gateway-group-choose", index),
            id.clone(),
            form.nodes.contains(&id),
            ready,
            move |app, _, cx| {
                if let Some(form) = &mut app.gateway_settings.group {
                    if form.nodes.contains(&id) {
                        form.nodes.retain(|node| node != &id);
                    } else {
                        form.nodes.push(id.clone());
                    }
                    cx.notify();
                }
            },
            cx,
        ));
    }
    let mut order = v_flex().gap_1();
    for (index, id) in form.nodes.iter().enumerate() {
        order = order.child(
            h_flex()
                .gap_2()
                .child(div().text_sm().flex_1().child(id.clone()))
                .children(
                    (form.strategy == RoutingStrategy::Smart)
                        .then(|| form.weights.get(id))
                        .flatten()
                        .map(Input::new),
                )
                .child(control(
                    ("gateway-group-up", index),
                    "上移",
                    ready && index > 0,
                    move |app, _, cx| {
                        if let Some(form) = &mut app.gateway_settings.group {
                            form.nodes.swap(index, index - 1);
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .child(control(
                    ("gateway-group-down", index),
                    "下移",
                    ready && index + 1 < form.nodes.len(),
                    move |app, _, cx| {
                        if let Some(form) = &mut app.gateway_settings.group {
                            form.nodes.swap(index, index + 1);
                            cx.notify();
                        }
                    },
                    cx,
                )),
        );
    }
    panel
        .child(field("模型别名", &form.id))
        .child(strategies)
        .child(members)
        .child(order)
        .child(
            h_flex()
                .gap_2()
                .child(control(
                    "gateway-save-group",
                    "保存路由组",
                    ready && !form.nodes.is_empty(),
                    |app, _, cx| app.save_group(cx),
                    cx,
                ))
                .child(control(
                    "gateway-cancel-group",
                    "取消",
                    ready,
                    |app, _, cx| {
                        app.gateway_settings.group = None;
                        cx.notify();
                    },
                    cx,
                )),
        )
}

fn render_extensions(
    prefs: &GatewaySettings,
    config: &GatewayConfig,
    ready: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let mut panel = section("意图路由与 Luau 中间件", theme);
    let mut models = BTreeSet::new();
    models.extend(config.groups.iter().map(|group| group.id.clone()));
    models.extend(
        config
            .nodes
            .iter()
            .filter(|node| node.enabled)
            .map(|node| node.model.clone()),
    );
    let enabled = config
        .intent_routing
        .as_ref()
        .is_some_and(|route| route.enabled);
    panel = panel.child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(control(
                "gateway-edit-intent",
                if enabled {
                    "编辑意图路由"
                } else {
                    "配置意图路由"
                },
                ready && models.len() >= 2,
                |app, window, cx| {
                    let prefs = &mut app.gateway_settings;
                    let Some(config) = &prefs.config else { return };
                    let route = config
                        .intent_routing
                        .clone()
                        .unwrap_or(IntentRoutingConfig {
                            enabled: true,
                            classifier_model: String::new(),
                            light_model: String::new(),
                            primary_model: String::new(),
                            timeout_ms: 500,
                        });
                    prefs.intent_timeout = Some(input(
                        route.timeout_ms.to_string(),
                        "分类超时（毫秒）",
                        false,
                        window,
                        cx,
                    ));
                    prefs.intent = Some(route);
                    cx.notify();
                },
                cx,
            ))
            .children(enabled.then(|| {
                control(
                    "gateway-disable-intent",
                    "停用意图路由",
                    ready,
                    |app, _, cx| {
                        if let Some(mut config) = app.gateway_settings.config.clone() {
                            if let Some(route) = &mut config.intent_routing {
                                route.enabled = false;
                            }
                            app.run_gateway_operation(Operation::Save(config, None, None), cx);
                        }
                    },
                    cx,
                )
            })),
    );
    if let (Some(route), Some(timeout)) = (&prefs.intent, &prefs.intent_timeout) {
        for (index, (label, selected)) in [
            ("分类模型", &route.classifier_model),
            ("轻量模型", &route.light_model),
            ("主力模型", &route.primary_model),
        ]
        .into_iter()
        .enumerate()
        {
            let mut row = h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().text_sm().child(label));
            for (i, model) in models.iter().enumerate() {
                let model = model.clone();
                let chosen = selected == &model;
                row = row.child(choice(
                    ("gateway-intent-model", index * 1024 + i),
                    model.clone(),
                    chosen,
                    ready,
                    move |app, _, cx| {
                        let Some(route) = &mut app.gateway_settings.intent else {
                            return;
                        };
                        match index {
                            0 => route.classifier_model = model.clone(),
                            1 => route.light_model = model.clone(),
                            _ => route.primary_model = model.clone(),
                        }
                        cx.notify();
                    },
                    cx,
                ));
            }
            panel = panel.child(row);
        }
        panel = panel.child(field("分类超时（毫秒）", timeout)).child(
            h_flex()
                .gap_2()
                .child(control(
                    "gateway-save-intent",
                    "启用并保存意图路由",
                    ready,
                    |app, _, cx| {
                        let prefs = &mut app.gateway_settings;
                        let (Some(mut config), Some(mut route), Some(timeout)) = (
                            prefs.config.clone(),
                            prefs.intent.clone(),
                            &prefs.intent_timeout,
                        ) else {
                            return;
                        };
                        match value(timeout, cx).parse::<u64>() {
                            Ok(timeout) => route.timeout_ms = timeout,
                            Err(error) => {
                                prefs.status = Some(format!("分类超时无效：{error}"));
                                cx.notify();
                                return;
                            }
                        }
                        route.enabled = true;
                        config.intent_routing = Some(route);
                        app.run_gateway_operation(
                            Operation::Save(config, None, Some(SavedForm::Intent)),
                            cx,
                        );
                    },
                    cx,
                ))
                .child(control(
                    "gateway-cancel-intent",
                    "取消",
                    ready,
                    |app, _, cx| {
                        app.gateway_settings.intent = None;
                        app.gateway_settings.intent_timeout = None;
                        cx.notify();
                    },
                    cx,
                )),
        );
    }
    let mut scripts = config.middleware.clone();
    scripts.extend(
        prefs
            .scripts
            .iter()
            .filter(|file| !config.middleware.contains(file))
            .cloned(),
    );
    let mut middleware = h_flex().gap_2().flex_wrap();
    for (index, path) in scripts.into_iter().enumerate() {
        let enabled = config.middleware.contains(&path);
        let label = path.display().to_string();
        middleware = middleware.child(choice(
            ("gateway-middleware", index),
            label,
            enabled,
            ready,
            move |app, _, cx| {
                if let Some(mut config) = app.gateway_settings.config.clone() {
                    if config.middleware.contains(&path) {
                        config.middleware.retain(|script| script != &path);
                    } else {
                        config.middleware.push(path.clone());
                    }
                    app.run_gateway_operation(Operation::Save(config, None, None), cx);
                }
            },
            cx,
        ));
    }
    panel
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("从 gateway/middlewares 选择 Luau 脚本，按启用顺序执行"),
        )
        .child(middleware)
}
