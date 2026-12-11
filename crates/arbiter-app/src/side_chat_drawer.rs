use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, ensure};
use arbiter_gateway::{GatewayConfig, GatewayControl, Scope, TokenPrincipal};
use arbiter_swarm::terminal::{ManagedTerminal, SideChatDelivery};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::settings_view::SideChatEndpoint;
use crate::state::ArbiterApp;

#[derive(Default)]
pub(crate) struct SideChatDrawer {
    pub visible: bool,
    session: Option<SideChatSession>,
}

struct SideChatSession {
    id: Uuid,
    target: Option<Arc<ManagedTerminal>>,
    selection: String,
    context: String,
    workspace: Option<Uuid>,
    project: Option<std::path::PathBuf>,
    input: Entity<InputState>,
    messages: Vec<Message>,
    independent: bool,
    pending: bool,
    uncertain: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SideChatAction {
    Ask,
    Independent,
    Return,
}

enum SideChatResult {
    Native(SideChatDelivery),
    Independent(Result<String>, Option<String>),
}

#[derive(Clone, Serialize)]
struct Message {
    role: &'static str,
    content: String,
}

impl ArbiterApp {
    pub(crate) fn open_side_chat(
        &mut self,
        target: Option<Arc<ManagedTerminal>>,
        selection: String,
        context: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if selection.trim().is_empty() {
            return;
        }
        if self
            .side_chat
            .session
            .as_ref()
            .is_some_and(|session| session.pending)
        {
            self.side_chat.visible = true;
            self.set_notice(true, "当前旁聊仍在处理", cx);
            return;
        }
        let workspace = target
            .as_ref()
            .map(|term| term.workspace_id())
            .or(self.active_workspace_id);
        let project = workspace
            .and_then(|id| self.workspace_by_id(id))
            .and_then(|ws| self.project_by_id(ws.project_id))
            .map(|p| p.root_path);
        self.close_all_modals();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("询问选中的内容"));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.side_chat = SideChatDrawer {
            visible: true,
            session: Some(SideChatSession {
                id: Uuid::new_v4(),
                target,
                selection,
                context,
                workspace,
                project,
                input,
                messages: Vec::new(),
                independent: false,
                pending: false,
                uncertain: false,
                error: None,
            }),
        };
        cx.notify();
    }

    pub(crate) fn active_side_chat_target(&self) -> Option<Arc<ManagedTerminal>> {
        let workspace = self.active_workspace_id?;
        let agent = self.active_terminal.as_deref()?;
        self.hub
            .workspace_terminals(workspace)
            .into_iter()
            .find(|term| term.agent_name == agent)
    }

    fn send_side_chat(
        &mut self,
        action: SideChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.side_chat.session.as_mut() else {
            return;
        };
        if session.pending || (session.uncertain && action != SideChatAction::Independent) {
            return;
        }
        let returning = action == SideChatAction::Return;
        let question = if returning {
            session
                .messages
                .iter()
                .rev()
                .find(|m| m.role == "assistant")
                .map(|m| m.content.clone())
                .unwrap_or_default()
        } else {
            session.input.read(cx).value().trim().to_string()
        };
        if question.is_empty() {
            return;
        }

        let id = session.id;
        let target = session.target.clone();
        let provider = target
            .as_ref()
            .and_then(|term| self.plugin_host.find_provider(&term.provider_id));
        let try_native = returning || (action == SideChatAction::Ask && !session.independent);
        let context = format!(
            "选区：\n{}\n\n上下文：\n{}",
            session.selection, session.context
        );
        let payload = if returning {
            question.clone()
        } else {
            format!("{question}\n{context}")
        };
        let mut messages = vec![Message {
            role: "user",
            content: context,
        }];
        messages.extend(session.messages.iter().cloned());
        messages.push(Message {
            role: "user",
            content: question.clone(),
        });
        let source = target.as_ref().map(|term| term.agent_name.clone());
        let terminal_instance_id = target.as_ref().map(|term| term.terminal_instance_id());
        let project = session.project.clone();
        let workspace = session.workspace.map(|id| id.to_string());

        session.pending = true;
        session.error = None;
        let app = cx.weak_entity();
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let result = executor
                    .spawn(async move {
                        let mut fallback_reason = None;
                        if try_native {
                            let delivery = match (target, provider) {
                                (Some(term), Some(provider)) => {
                                    term.inject_side_chat_safe(&provider, &payload)
                                }
                                _ => SideChatDelivery::DrawerOnly(
                                    "当前选区没有可用的原生旁聊会话".into(),
                                ),
                            };
                            match delivery {
                                SideChatDelivery::DrawerOnly(reason) if !returning => {
                                    fallback_reason = Some(reason)
                                }
                                delivery => return SideChatResult::Native(delivery),
                            }
                        }
                        let project = project
                            .as_deref()
                            .and_then(|p| arbiter_library::memory::project_key(p).ok());
                        let result = query_model(
                            messages,
                            source,
                            project,
                            workspace,
                            terminal_instance_id,
                            &id.to_string(),
                        );
                        SideChatResult::Independent(result, fallback_reason)
                    })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = app.update(cx, |app, cx| {
                        let Some(session) = app
                            .side_chat
                            .session
                            .as_mut()
                            .filter(|session| session.id == id)
                        else {
                            return;
                        };
                        session.pending = false;
                        match result {
                            SideChatResult::Native(SideChatDelivery::Confirmed) => {
                                if !returning {
                                    app.side_chat.visible = false;
                                }
                                app.set_notice(false, "主终端已确认接收原生旁聊", cx);
                            }
                            SideChatResult::Native(SideChatDelivery::DrawerOnly(reason)) => {
                                session.error = Some(reason);
                            }
                            SideChatResult::Native(SideChatDelivery::DeliveryUncertain(reason)) => {
                                session.uncertain = true;
                                session.error =
                                    Some(format!("投递状态未知，请人工核查主终端输入框。{reason}"));
                                app.side_chat.visible = true;
                                app.set_notice(true, "旁聊投递状态未知，请核查主终端输入框", cx);
                            }
                            SideChatResult::Independent(Ok(answer), _) => {
                                session.independent = true;
                                if session.input.read(cx).value().trim() == question {
                                    session
                                        .input
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                                session.messages.push(Message {
                                    role: "user",
                                    content: question,
                                });
                                session.messages.push(Message {
                                    role: "assistant",
                                    content: answer,
                                });
                            }
                            SideChatResult::Independent(Err(error), fallback_reason) => {
                                session.independent = true;
                                session.error = Some(if let Some(reason) = fallback_reason {
                                    format!("{reason}。独立旁聊请求失败：{error:#}")
                                } else {
                                    format!("{error:#}")
                                });
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
        cx.notify();
    }
}

fn query_model(
    messages: Vec<Message>,
    source: Option<String>,
    project: Option<String>,
    workspace_id: Option<String>,
    terminal_instance_id: Option<Uuid>,
    nonce: &str,
) -> Result<String> {
    let home = arbiter_workspace::arbiter_home();
    let (client, url, model, key) = if let Some(control) = GatewayControl::attach(&home)? {
        let cfg = GatewayConfig::load(&home)?;
        let model = cfg
            .intent_routing
            .as_ref()
            .filter(|route| route.enabled)
            .map(|route| route.primary_model.clone())
            .or_else(|| cfg.groups.first().map(|route| route.id.clone()))
            .or_else(|| {
                cfg.nodes
                    .iter()
                    .find(|node| node.enabled)
                    .map(|node| node.model.clone())
            })
            .ok_or_else(|| anyhow!("网关尚未配置旁聊模型"))?;
        let principal = TokenPrincipal {
            principal_id: format!("side-chat-{}", source.as_deref().unwrap_or("local")),
            scopes: vec![Scope::ModelInvoke],
            bound_agent: source,
            bound_project: project,
            workspace_id,
            terminal_instance_id,
            allowed_mcp_servers: Vec::new(),
            allow_memory_global_write: false,
        };
        let token = control.scoped_token(principal)?;
        (
            GatewayControl::client()?,
            format!(
                "http://127.0.0.1:{}/v1/chat/completions",
                control.metadata().port
            ),
            model,
            Some(token.expose_secret().to_owned()),
        )
    } else {
        let endpoint = SideChatEndpoint::load().map_err(|error| anyhow!(error))?;
        ensure!(
            !endpoint.base_url.is_empty() && !endpoint.model.is_empty(),
            "请先在「供应商与网关」配置旁聊端点和模型"
        );
        let root = endpoint.base_url.trim_end_matches('/');
        let url = if root.ends_with("/chat/completions") {
            root.to_owned()
        } else {
            format!("{root}/chat/completions")
        };
        let key = if endpoint.api_key_env.is_empty() {
            None
        } else {
            Some(
                std::env::var(&endpoint.api_key_env)
                    .with_context(|| format!("未读取到环境变量 {}", endpoint.api_key_env))?,
            )
        };
        static CLIENT: OnceLock<Result<reqwest::blocking::Client, reqwest::Error>> =
            OnceLock::new();
        let client = CLIENT
            .get_or_init(|| {
                reqwest::blocking::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
            })
            .as_ref()
            .context("初始化旁聊直连 HTTP 客户端")?;
        (client, url, endpoint.model, key)
    };
    let mut request = client
        .post(url)
        .timeout(Duration::from_secs(90))
        .header("x-session-affinity", nonce)
        .json(&json!({"model": model, "messages": messages, "stream": false}));
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let payload: serde_json::Value = request.send()?.error_for_status()?.json()?;
    payload["choices"][0]["message"]["content"]
        .as_str()
        .filter(|answer| !answer.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("旁聊响应缺少消息正文"))
}

pub(crate) fn render(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let session = app
        .side_chat
        .session
        .as_ref()
        .filter(|_| app.side_chat.visible)?;
    let last_answer = session
        .messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .map(|message| message.content.clone());
    let summary = session.selection.chars().take(300).collect::<String>();
    let drawer = v_flex()
        .w(px(485.))
        .max_w_full()
        .h_full()
        .min_h(px(0.))
        .occlude()
        .bg(theme.sidebar)
        .border_l_1()
        .border_color(theme.border)
        .p_3()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(div().text_sm().child("选区旁聊"))
                .child(
                    Button::new("side-chat-close")
                        .ghost()
                        .label("关闭")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.side_chat.visible = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .id("side-chat-messages")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap_2()
                .child(div().text_xs().font_family("Menlo").child(summary))
                .children(session.messages.iter().map(|message| {
                    v_flex()
                        .gap_1()
                        .p_2()
                        .border_1()
                        .border_color(theme.border)
                        .rounded_md()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(
                            if message.role == "assistant" {
                                "旁聊"
                            } else {
                                "你"
                            },
                        ))
                        .child(div().text_sm().child(message.content.clone()))
                })),
        )
        .children(
            session
                .error
                .as_ref()
                .map(|error| div().text_sm().child(error.clone())),
        )
        .child(Input::new(&session.input).disabled(session.pending))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children((!session.uncertain).then(|| {
                    Button::new("side-chat-send")
                        .primary()
                        .with_size(Size::Small)
                        .label(if session.pending {
                            "处理中…"
                        } else {
                            "提问"
                        })
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.send_side_chat(SideChatAction::Ask, window, cx)
                        }))
                }))
                .child(
                    Button::new("side-chat-independent")
                        .secondary()
                        .with_size(Size::Small)
                        .label("独立旁聊")
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.send_side_chat(SideChatAction::Independent, window, cx)
                        })),
                )
                .children(last_answer.clone().map(|answer| {
                    Button::new("side-chat-copy")
                        .ghost()
                        .with_size(Size::Small)
                        .label("复制结论")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(answer.clone()))
                        })
                }))
                .children(
                    (last_answer.is_some() && session.target.is_some() && !session.uncertain).then(
                        || {
                            Button::new("side-chat-return")
                                .secondary()
                                .with_size(Size::Small)
                                .label("回流主会话")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.send_side_chat(SideChatAction::Return, window, cx)
                                }))
                        },
                    ),
                ),
        );
    Some(
        deferred(
            div()
                .absolute()
                .top(px(crate::ui_tokens::TITLE_BAR_H))
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .justify_end()
                .occlude()
                .child(drawer),
        )
        .with_priority(8)
        .into_any_element(),
    )
}
