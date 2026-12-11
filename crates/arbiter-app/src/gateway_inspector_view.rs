use std::collections::{BTreeMap, VecDeque};
use std::io::BufRead;
use std::path::Path;
use std::sync::mpsc::{Receiver, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use arbiter_gateway::{
    GatewayConfig, GatewayControl, InspectorDetail, InspectorEvent, TakeoverRecovery,
    TakeoverWarning, recover_takeover, stop_gateway,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;

use crate::{orca_overlays::OrcaSourceEvent, state::ArbiterApp};

const MAX_ROWS: usize = 160;

#[derive(Default)]
pub(crate) struct GatewayInspector {
    rows: VecDeque<RequestRow>,
    receiver: Option<Receiver<InspectorEvent>>,
    pub visible: bool,
    notified_cooldowns: BTreeMap<(String, String), Instant>,
}

struct RequestRow {
    id: String,
    timestamp: String,
    agent: String,
    group: String,
    strategy: Option<String>,
    intent: Option<&'static str>,
    selection: Vec<String>,
    failover: Option<String>,
    cooldown: Option<(String, String, u64)>,
    skipped: BTreeMap<String, String>,
    result: String,
}

impl ArbiterApp {
    pub(crate) fn prepare_gateway(&mut self, cx: &mut Context<Self>) {
        self.start_gateway_inspector();
        let home = arbiter_workspace::arbiter_home();
        cx.spawn(async move |app, cx| {
            let recovered = cx
                .background_executor()
                .spawn(async move {
                    let recovery = recover_takeover(&home)?;
                    let takeover = matches!(
                        recovery,
                        TakeoverRecovery::Attached | TakeoverRecovery::Unverified
                    );
                    let mut config = GatewayConfig::load(&home)?;
                    if config.takeover != takeover {
                        config.takeover = takeover;
                        config.save(&home)?;
                    }
                    Ok::<_, anyhow::Error>((recovery, takeover))
                })
                .await;
            let _ = app.update(cx, |app, cx| match recovered {
                Ok((recovery, takeover)) => {
                    app.gateway_settings.takeover = takeover;
                    match recovery {
                        TakeoverRecovery::Unverified => {
                            let message = "网关守护进程无响应，外部接管已保留";
                            app.gateway_settings.status = Some(message.into());
                            app.gateway_notice(message, cx);
                        }
                        TakeoverRecovery::Restored(warnings) => {
                            app.gateway_notice("已恢复本机外部 CLI 的原始配置", cx);
                            app.gateway_warnings(warnings, cx);
                        }
                        _ => {}
                    }
                    cx.notify();
                }
                Err(error) => app.gateway_notice(&format!("网关启动恢复失败：{error:#}"), cx),
            });
        })
        .detach();
    }

    fn start_gateway_inspector(&mut self) {
        if self.gateway_inspector.receiver.is_some() {
            return;
        }
        let (send, receive) = sync_channel(512);
        let home = arbiter_workspace::arbiter_home();
        self.gateway_inspector.receiver = Some(receive);
        std::thread::spawn(move || {
            loop {
                if let Ok(Some(control)) = GatewayControl::attach(&home)
                    && let Ok(stream) = control.inspector_stream()
                {
                    for line in stream.lines().map_while(std::result::Result::ok) {
                        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                            continue;
                        };
                        if let Ok(event) = serde_json::from_str::<InspectorEvent>(data)
                            && matches!(send.try_send(event), Err(TrySendError::Disconnected(_)))
                        {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    pub(crate) fn refresh_gateway_inspector(&mut self, cx: &mut Context<Self>) {
        let Some(receiver) = self.gateway_inspector.receiver.as_ref() else {
            return;
        };
        let events: Vec<_> = receiver.try_iter().take(512).collect();
        if events.is_empty() {
            return;
        }
        for event in events {
            let mut notice = None;
            let rows = &mut self.gateway_inspector.rows;
            let index = rows
                .iter()
                .position(|row| row.id == event.request_id)
                .unwrap_or_else(|| {
                    rows.push_front(RequestRow {
                        id: event.request_id.clone(),
                        timestamp: event
                            .ts
                            .with_timezone(&chrono::Local)
                            .format("%H:%M:%S")
                            .to_string(),
                        agent: event.agent_id.clone().unwrap_or_default(),
                        group: event.route_group.clone().unwrap_or_default(),
                        strategy: None,
                        intent: None,
                        selection: Vec::new(),
                        failover: None,
                        cooldown: None,
                        skipped: BTreeMap::new(),
                        result: "处理中".into(),
                    });
                    rows.truncate(MAX_ROWS);
                    0
                });
            let row = &mut rows[index];
            use InspectorDetail::*;
            let finished = matches!(&event.detail, Finished { .. });
            match event.detail {
                RouteStarted { strategy } => {
                    row.strategy = strategy.map(|strategy| format!("{strategy:?}"));
                }
                IntentRouted { light } => {
                    row.intent = Some(if light {
                        "意图分流至轻量模型"
                    } else {
                        "使用主力模型"
                    });
                }
                Failover {
                    from_node_id,
                    to_node_id,
                    failover_chain,
                } => {
                    let chain = failover_chain.join(" → ");
                    let reason = row.cooldown.take().map_or_else(
                        || format!("从 {from_node_id} 切换到 {to_node_id}"),
                        |(_, reason, _)| {
                            format!("从 {from_node_id} 切换到 {to_node_id} · {reason}")
                        },
                    );
                    notice = Some((format!("{} · {chain}", row.group), reason));
                    row.failover = Some(chain);
                }
                Cooldown {
                    node_id,
                    reason,
                    retry_in_ms,
                } => {
                    row.cooldown = Some((node_id, format!("{reason:?}"), retry_in_ms));
                }
                NodeSelected {
                    node_id,
                    provider_id,
                    model,
                    reason,
                    ..
                } => {
                    row.selection
                        .push(format!("{node_id} · {provider_id}/{model} · {reason:?}"));
                }
                NodeSkipped {
                    node_id,
                    reason,
                    retry_in_ms,
                } => {
                    row.skipped.insert(
                        node_id,
                        format!(
                            "{reason:?}{}",
                            retry_in_ms.map_or(String::new(), |ms| format!("（{ms} ms）"))
                        ),
                    );
                }
                AttemptFailed {
                    node_id,
                    reason,
                    upstream_status,
                    ..
                } => {
                    row.skipped.insert(
                        node_id,
                        format!(
                            "{reason:?}{}",
                            upstream_status
                                .map_or(String::new(), |status| format!("（HTTP {status}）"))
                        ),
                    );
                }
                Finished {
                    status,
                    latency_ms,
                    cached_tokens,
                    cost_usd,
                    ..
                } => {
                    row.result = format!(
                        "HTTP {status} · {latency_ms} ms · 缓存 {cached_tokens} tokens · ${cost_usd:.6}"
                    );
                }
            }
            let pending_cooldown = if finished {
                row.cooldown
                    .take()
                    .map(|cooldown| (row.group.clone(), cooldown))
            } else {
                None
            };
            if let Some((group, (node, reason, duration))) = pending_cooldown {
                let now = Instant::now();
                let dedupe = &mut self.gateway_inspector.notified_cooldowns;
                dedupe.retain(|_, until| *until > now);
                let key = (node.clone(), reason.clone());
                if let std::collections::btree_map::Entry::Vacant(entry) = dedupe.entry(key) {
                    entry.insert(now + Duration::from_millis(duration.clamp(1000, 600_000)));
                    let group = if group.is_empty() {
                        "默认路由".to_owned()
                    } else {
                        group
                    };
                    notice = Some((
                        format!("{group} / {node}"),
                        format!("{reason} · {duration} 毫秒后重试"),
                    ));
                }
            }
            if let Some((route, reason)) = notice {
                let workspace_id = event
                    .workspace_id
                    .as_deref()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok());
                let _ = self
                    .orca_event_sender()
                    .try_send(OrcaSourceEvent::GatewayFailover {
                        workspace_id,
                        terminal_instance_id: event.terminal_instance_id,
                        agent_name: event.agent_id.clone(),
                        route,
                        reason,
                    });
            }
        }
        if self.gateway_inspector.visible {
            cx.notify();
        }
    }

    pub(crate) fn gateway_notice(&mut self, message: &str, cx: &mut Context<Self>) {
        let _ = self
            .orca_event_sender()
            .try_send(OrcaSourceEvent::GatewayFailover {
                workspace_id: None,
                terminal_instance_id: None,
                agent_name: None,
                route: "网关宿主".into(),
                reason: message.to_owned(),
            });
        self.set_notice(true, message.to_owned(), cx);
    }

    pub(crate) fn gateway_warnings(
        &mut self,
        warnings: Vec<TakeoverWarning>,
        cx: &mut Context<Self>,
    ) {
        for warning in warnings {
            self.gateway_notice(
                &format!(
                    "{} {} · {}",
                    warning.target_path.display(),
                    warning.key_path,
                    warning.reason
                ),
                cx,
            );
        }
    }

    pub(crate) fn stop_gateway_for_exit(&mut self, cx: &mut Context<Self>) -> bool {
        let home = arbiter_workspace::arbiter_home();
        let result = GatewayConfig::load(&home).and_then(|mut cfg| {
            if cfg.resident {
                return Ok(Vec::new());
            }
            let warnings = stop_gateway(&home)?;
            if cfg.takeover {
                cfg.takeover = false;
                cfg.save(&home)?;
            }
            Ok(warnings)
        });
        match result {
            Ok(warnings) => self.gateway_warnings(warnings, cx),
            Err(error) => {
                self.gateway_notice(&format!("网关停机或外部配置还原失败：{error:#}"), cx);
                return false;
            }
        }
        true
    }
}

pub(crate) fn start_gateway(home: &Path) -> Result<GatewayControl> {
    GatewayControl::start_local(home)
}

pub(crate) fn render(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Option<AnyElement> {
    if !app.gateway_inspector.visible {
        return None;
    }
    let theme = cx.theme().clone();
    let rows = v_flex()
        .id("gateway-inspector-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_2()
        .children(
            app.gateway_inspector
                .rows
                .is_empty()
                .then(|| div().text_sm().child("等待网关请求")),
        )
        .children(app.gateway_inspector.rows.iter().map(|row| {
            v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_sm()
                        .child(format!("{} · {} · {}", row.timestamp, row.agent, row.group)),
                )
                .children(
                    row.strategy
                        .as_ref()
                        .map(|strategy| div().text_xs().child(format!("调度 {strategy}"))),
                )
                .children(row.intent.map(|intent| div().text_xs().child(intent)))
                .children(
                    row.failover
                        .as_ref()
                        .map(|chain| div().text_xs().child(format!("切换 {chain}"))),
                )
                .children(
                    row.selection
                        .iter()
                        .map(|selection| div().text_xs().child(format!("选中 {selection}"))),
                )
                .children(row.skipped.iter().map(|(node, reason)| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("跳过 {node} · {reason}"))
                }))
                .child(div().text_xs().child(row.result.clone()))
        }));
    Some(
        deferred(
            div()
                .absolute()
                .top(px(crate::ui_tokens::TITLE_BAR_H))
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .flex()
                .justify_end()
                .child(
                    v_flex()
                        .w(px(535.))
                        .max_w_full()
                        .h_full()
                        .min_h(px(0.))
                        .p_3()
                        .gap_3()
                        .bg(theme.sidebar)
                        .border_l_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(div().text_sm().child("实时路由透视器"))
                                .child(
                                    Button::new("gateway-inspector-close")
                                        .ghost()
                                        .with_size(Size::Small)
                                        .label("关闭")
                                        .on_click(cx.listener(|app, _, _, cx| {
                                            app.gateway_inspector.visible = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(rows),
                ),
        )
        .with_priority(8)
        .into_any_element(),
    )
}
