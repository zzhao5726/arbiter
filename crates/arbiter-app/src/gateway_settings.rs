use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use arbiter_gateway::{
    GatewayConfig, GatewayControl, Scope, TakeoverChange, TakeoverWarning, TokenPrincipal,
    apply_takeover, force_stop_gateway, restore_takeover,
};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{gateway_inspector_view::start_gateway, state::ArbiterApp};

#[derive(Default)]
pub(crate) struct GatewaySettings {
    editor: Option<Entity<TextareaState>>,
    targets: Option<Entity<TextareaState>>,
    key_id: Option<Entity<InputState>>,
    secret: Option<Entity<InputState>>,
    busy: bool,
    pub(crate) status: Option<String>,
    resident: bool,
    pub(crate) takeover: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExternalEndpoint {
    agent: String,
    path: PathBuf,
    endpoint_key: String,
    credential_key: String,
    #[serde(default)]
    endpoint_suffix: String,
}

enum Operation {
    Save(String, String),
    Start,
    Stop,
    Probe(Option<String>),
    Credential(String, Option<String>),
    SetResident(bool),
    SetTakeover(bool),
}

fn targets_path(home: &Path) -> PathBuf {
    home.join("gateway/takeover-targets.json")
}

fn load_targets(home: &Path) -> Result<Vec<ExternalEndpoint>> {
    match std::fs::read(targets_path(home)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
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
                        "已复制带作用域令牌的 MCP 客户端配置".into()
                    }
                    Err(error) => format!("无法签发 MCP 客户端配置：{error:#}"),
                });
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(crate) fn open_gateway_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gateway_settings.busy {
            return;
        }
        let home = arbiter_workspace::arbiter_home();
        let fields = GatewayConfig::load(&home).and_then(|config| {
            let value = serde_json::to_value(&config)?;
            let mut value = value.as_object().context("无效网关设置")?.clone();
            value.remove("resident");
            value.remove("takeover");
            Ok((
                serde_json::to_string_pretty(&value)?,
                serde_json::to_string_pretty(&load_targets(&home)?)?,
                config,
            ))
        });
        let (config, targets, lifecycle) = match fields {
            Ok(fields) => fields,
            Err(error) => {
                self.gateway_settings.status = Some(format!("读取网关设置失败：{error:#}"));
                return;
            }
        };
        self.gateway_settings = GatewaySettings {
            editor: Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(15)
                    .default_value(config)
            })),
            targets: Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(5)
                    .default_value(targets)
            })),
            key_id: Some(cx.new(|cx| InputState::new(window, cx).placeholder("凭据 ID"))),
            secret: Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("API Key")
            })),
            resident: lifecycle.resident,
            takeover: lifecycle.takeover,
            status: self.gateway_settings.status.take(),
            ..Default::default()
        };
    }

    fn run_gateway_operation(&mut self, operation: Operation, cx: &mut Context<Self>) {
        if self.gateway_settings.busy {
            return;
        }
        self.gateway_settings.busy = true;
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (message, warnings) = run(operation)?;
                    let config = GatewayConfig::load(&arbiter_workspace::arbiter_home())?;
                    Ok::<_, anyhow::Error>((message, warnings, config.resident, config.takeover))
                })
                .await;
            let _ = app.update(cx, |app, cx| {
                app.gateway_settings.busy = false;
                app.gateway_settings.status = Some(match result {
                    Ok((message, warnings, resident, takeover)) => {
                        app.gateway_settings.resident = resident;
                        app.gateway_settings.takeover = takeover;
                        app.gateway_warnings(warnings, cx);
                        message
                    }
                    Err(error) => format!("{error:#}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn run(operation: Operation) -> Result<(String, Vec<TakeoverWarning>)> {
    let home = arbiter_workspace::arbiter_home();
    let mut warnings = Vec::new();
    let message = match operation {
        Operation::Save(raw, external) => {
            let mut config: GatewayConfig = serde_json::from_str(&raw)?;
            let targets: Vec<ExternalEndpoint> = serde_json::from_str(&external)?;
            let previous = GatewayConfig::load(&home)?;
            config.resident = previous.resident;
            config.takeover = previous.takeover;
            config.save(&home)?;
            arbiter_workspace::atomic_write_bytes(
                &targets_path(&home),
                &serde_json::to_vec_pretty(&targets)?,
                true,
            )?;
            if let Some(control) = GatewayControl::attach(&home)? {
                control.reload()?;
            }
            if config.port != previous.port {
                "配置已保存，重启网关后切换端口"
            } else {
                "配置已保存"
            }
            .to_owned()
        }
        Operation::Start => {
            let control = start_gateway(&home)?;
            format!("网关已连接到 127.0.0.1:{}", control.metadata().port)
        }
        Operation::Stop => {
            warnings = force_stop_gateway(&home)?;
            let mut config = GatewayConfig::load(&home)?;
            config.takeover = false;
            config.save(&home)?;
            "网关已停止，已处理外部配置还原".into()
        }
        Operation::Probe(None) => {
            let control = GatewayControl::attach(&home)?.context("网关未运行")?;
            format!("网关健康 · 127.0.0.1:{}", control.metadata().port)
        }
        Operation::Probe(Some(model)) => {
            let control = GatewayControl::attach(&home)?.context("网关未运行")?;
            let key = control.scoped_token(model_principal("settings-probe", None))?;
            let client = reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let response = client.post(format!("http://127.0.0.1:{}/v1/chat/completions", control.metadata().port))
                .bearer_auth(key.expose_secret())
                .json(&json!({"model": model, "messages":[{"role":"user","content":"OK"}], "max_tokens":1}))
                .send()?.error_for_status()?;
            format!(
                "网关路由 {model} 连通 · HTTP {}",
                response.status().as_u16()
            )
        }
        Operation::Credential(id, key) => {
            GatewayConfig::set_api_key(&home, id.trim(), key.as_deref())?;
            if let Some(control) = GatewayControl::attach(&home)? {
                control.reload()?;
            }
            "凭据已更新".into()
        }
        Operation::SetResident(enabled) => {
            let mut config = GatewayConfig::load(&home)?;
            config.resident = enabled;
            config.save(&home)?;
            if enabled {
                "已开启关闭应用后常驻"
            } else {
                "已关闭常驻"
            }
            .into()
        }
        Operation::SetTakeover(enabled) => {
            let mut config = GatewayConfig::load(&home)?;
            if enabled {
                let targets = load_targets(&home)?;
                if targets.is_empty() {
                    bail!("请先保存外部 CLI 接管目标");
                }
                if config.nodes.is_empty() {
                    bail!("请先配置至少一个网关供应商");
                }
                let control = start_gateway(&home)?;
                let mut changes = Vec::new();
                for target in targets {
                    let key = control
                        .scoped_token(model_principal("external-takeover", Some(target.agent)))?;
                    let endpoint = format!(
                        "http://127.0.0.1:{}{}",
                        control.metadata().port,
                        target.endpoint_suffix
                    );
                    let path =
                        arbiter_workspace::normalize_user_path(&target.path.to_string_lossy());
                    changes.push(TakeoverChange {
                        target_path: path.clone(),
                        key_path: target.endpoint_key,
                        value: json!(endpoint),
                    });
                    changes.push(TakeoverChange {
                        target_path: path,
                        key_path: target.credential_key,
                        value: json!(key.expose_secret()),
                    });
                }
                apply_takeover(&control, changes)?;
            } else {
                warnings = restore_takeover(&home)?;
            }
            config.takeover = enabled;
            config.save(&home)?;
            if enabled {
                "已接管配置的外部 CLI 端点"
            } else {
                "已处理外部配置还原"
            }
            .into()
        }
    };
    Ok((message, warnings))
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

pub(crate) fn render(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Div {
    let prefs = &app.gateway_settings;
    let theme = cx.theme().clone();
    let config = prefs.editor.as_ref().zip(prefs.targets.as_ref());
    let status = prefs.status.clone();
    let mut panel = v_flex().p_3().gap_2().border_1().rounded_md().border_color(theme.border)
        .child(div().font_weight(FontWeight::SEMIBOLD).child("本地路由网关"))
        .child(h_flex().gap_2().flex_wrap()
            .child(action("gateway-start", "启动或连接", Operation::Start, prefs.busy, cx))
            .child(action("gateway-probe", "探活", Operation::Probe(None), prefs.busy, cx))
            .child(action("gateway-stop", "停止并还原", Operation::Stop, prefs.busy, cx))
            .child(Button::new("gateway-inspector").secondary().with_size(Size::Small).label("实时路由透视器")
                .on_click(cx.listener(|app, _, _, cx| { app.gateway_inspector.visible = true; cx.notify(); }))))
        .child(h_flex().gap_2().flex_wrap()
            .child(Button::new("gateway-copy-public-mcp").ghost().with_size(Size::Small)
                .label("复制公共沙箱 MCP 配置").disabled(prefs.busy)
                .on_click(cx.listener(|app, _, _, cx| app.copy_gateway_mcp(false, cx))))
            .child(Button::new("gateway-copy-memory-mcp").ghost().with_size(Size::Small)
                .label("复制当前 Agent 的记忆 MCP 配置").disabled(prefs.busy || app.active_workspace_id.is_none())
                .on_click(cx.listener(|app, _, _, cx| app.copy_gateway_mcp(true, cx)))))
        .children(status.map(|message| div().text_sm().child(message)))
        .child(div().text_xs().text_color(theme.muted_foreground).child(
            "供应商支持 API Key、本地模型及 OAuth 适配器。路由组 ID 即模型别名，策略可选 Smart、Order、Rotate、Usage、Pace。"
        ));
    if let Some((editor, targets)) = config {
        panel = panel
            .child(Textarea::new(editor))
            .child(div().text_sm().child("全局接管目标"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "每项填写 agent、配置文件 path、endpoint_key、credential_key 以及可选 endpoint_suffix。键用 JSON Pointer 表示。"
            ))
            .child(Textarea::new(targets))
            .child(h_flex().gap_2().flex_wrap()
                .child(Button::new("gateway-save").primary().with_size(Size::Small).label("保存网关配置").disabled(prefs.busy)
                    .on_click(cx.listener(|app, _, _, cx| {
                        let (Some(config), Some(targets)) = (&app.gateway_settings.editor, &app.gateway_settings.targets) else { return };
                        app.run_gateway_operation(Operation::Save(config.read(cx).value().to_string(), targets.read(cx).value().to_string()), cx);
                    })))
                .child(action("gateway-resident", if prefs.resident { "关闭常驻" } else { "开启常驻" }, Operation::SetResident(!prefs.resident), prefs.busy, cx))
                .child(action("gateway-takeover", if prefs.takeover { "还原外部 CLI" } else { "接管外部 CLI" }, Operation::SetTakeover(!prefs.takeover), prefs.busy, cx)));
        if let Ok(config) = serde_json::from_str::<GatewayConfig>(&editor.read(cx).value()) {
            let enabled = config
                .nodes
                .iter()
                .filter(|node| node.enabled)
                .collect::<Vec<_>>();
            let mut models: BTreeSet<_> = enabled.iter().map(|node| node.model.clone()).collect();
            models.extend(
                config
                    .groups
                    .into_iter()
                    .filter(|group| enabled.iter().any(|node| group.nodes.contains(&node.id)))
                    .map(|group| group.id),
            );
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(models.into_iter().map(|model| {
                        Button::new(SharedString::from(format!("gateway-probe-model-{model}")))
                            .ghost()
                            .with_size(Size::Small)
                            .disabled(prefs.busy)
                            .label(format!("探测路由 {model}"))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.run_gateway_operation(Operation::Probe(Some(model.clone())), cx)
                            }))
                    })),
            );
        }
    }
    if let (Some(id), Some(secret)) = (&prefs.key_id, &prefs.secret) {
        panel = panel.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(Input::new(id))
                .child(Input::new(secret))
                .child(
                    Button::new("gateway-key-save")
                        .secondary()
                        .with_size(Size::Small)
                        .label("保存 API Key")
                        .disabled(prefs.busy)
                        .on_click(cx.listener(|app, _, window, cx| {
                            let (Some(id), Some(secret)) =
                                (&app.gateway_settings.key_id, &app.gateway_settings.secret)
                            else {
                                return;
                            };
                            let key = secret.read(cx).value().to_string();
                            if key.is_empty() {
                                return;
                            }
                            let id = id.read(cx).value().to_string();
                            secret.update(cx, |input, cx| input.set_value("", window, cx));
                            app.run_gateway_operation(Operation::Credential(id, Some(key)), cx);
                        })),
                )
                .child(
                    Button::new("gateway-key-delete")
                        .ghost()
                        .with_size(Size::Small)
                        .label("删除该凭据")
                        .disabled(prefs.busy)
                        .on_click(cx.listener(|app, _, _, cx| {
                            let Some(id) = &app.gateway_settings.key_id else {
                                return;
                            };
                            app.run_gateway_operation(
                                Operation::Credential(id.read(cx).value().to_string(), None),
                                cx,
                            );
                        })),
                ),
        );
    }
    panel
}

fn action(
    id: &'static str,
    label: &'static str,
    operation: Operation,
    busy: bool,
    cx: &mut Context<ArbiterApp>,
) -> Button {
    let operation = std::cell::Cell::new(Some(operation));
    Button::new(id)
        .secondary()
        .with_size(Size::Small)
        .label(label)
        .disabled(busy)
        .on_click(cx.listener(move |app, _, _, cx| {
            if let Some(operation) = operation.take() {
                app.run_gateway_operation(operation, cx);
            }
        }))
}
