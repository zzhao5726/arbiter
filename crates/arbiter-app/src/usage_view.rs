use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{
    QuotaWindowItem, detect_native_default_model, format_reset_unix_cst,
    provider_supports_native_quota,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{ArbiterApp, UsageDisplayMode};
use crate::ui_tokens::{self, provider_icon_and_color, segmented_bar, segmented_item};

pub(crate) struct WindowPace {
    elapsed_fraction: f64,
    delta_percent: f64,
}

pub(crate) fn compute_window_pace(window: &QuotaWindowItem, now_secs: u64) -> Option<WindowPace> {
    let dur = window.window_duration_secs.filter(|dur| *dur > 0)?;
    let resets_at = window.resets_at_unix.filter(|ts| *ts > dur)?;
    let start_secs = resets_at - dur;
    if !(start_secs < now_secs && now_secs < resets_at) {
        return None;
    }
    let elapsed_fraction = ((now_secs - start_secs) as f64 / dur as f64).clamp(0.0, 1.0);
    let elapsed_percent = elapsed_fraction * 100.0;
    Some(WindowPace {
        elapsed_fraction,
        delta_percent: window.used_percent - elapsed_percent,
    })
}

pub(crate) fn render_agent_usage_modal(
    app: &mut ArbiterApp,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let Some((agent_id, agent_name)) = app.usage_modal_agent.clone() else {
        return div().into_any_element();
    };
    let theme = cx.theme().clone();
    let native = provider_supports_native_quota(&agent_id);
    let mode = app.usage_display_mode;
    let refreshing = app.usage_refreshing_agents.contains(&agent_id);
    let card = app
        .agent_quota_cards
        .iter()
        .find(|c| c.agent_id == agent_id)
        .cloned();
    let version = app
        .cli_version_statuses
        .get(&agent_id)
        .map(|status| status.current_clean.clone())
        .or_else(|| app.cli_versions.get(&agent_id).cloned())
        .filter(|ver| !ver.is_empty());
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (icon, brand) = provider_icon_and_color(&agent_id, &theme);
    let user_label = card.as_ref().and_then(|c| c.user_label.clone());
    let route_label = card.as_ref().and_then(|c| c.route_label.clone());
    let plan_label = card.as_ref().and_then(|c| c.plan_label.clone());
    let balance = card.as_ref().and_then(|c| c.balance_label.clone());
    let reset_cards = card.as_ref().and_then(|c| c.reset_cards);
    let windows = card
        .as_ref()
        .map(|c| c.windows.clone())
        .unwrap_or_default();
    let is_error = card.as_ref().is_some_and(|c| c.is_error);
    let queried = card.as_ref().is_some_and(|c| c.queried);
    let status_note = card
        .as_ref()
        .filter(|c| c.queried)
        .and_then(|c| c.note.clone())
        .filter(|note| {
            note != "点击卡片按需查询账号与配额余量"
                && (native || is_error || note != "该 Agent 暂无公开实时余量查询接口")
        });
    let updated = card.as_ref().filter(|_| queried).and_then(|c| c.queried_at_unix).map(|ts| {
        let age = now_secs.saturating_sub(ts);
        if age < 60 {
            "刚刚更新".to_string()
        } else if age < 3_600 {
            format!("{} 分钟前更新", age / 60)
        } else {
            format!("{} 小时前更新", age / 3_600)
        }
    });
    let show_loading = native && refreshing && card.as_ref().is_none_or(|c| !c.queried);
    let subtitle = [user_label.as_deref(), route_label.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let model = if native {
        route_label.clone()
    } else {
        route_label
            .clone()
            .or_else(|| detect_native_default_model(&agent_id))
    };

    let used_mode = mode == UsageDisplayMode::Used;
    let multi = windows.len() > 1;
    let mut window_cards: Vec<AnyElement> = Vec::new();
    for window in &windows {
        let pct = if used_mode {
            window.used_percent
        } else {
            window.remaining_percent
        }
        .clamp(0.0, 100.0);
        let detail = if used_mode {
            window
                .used_display
                .as_deref()
                .or(window.display.as_deref())
        } else {
            window
                .remaining_display
                .as_deref()
                .or(window.display.as_deref())
        };
        let reset = window.resets_at_unix.map(|ts| format_reset_unix_cst(ts, now_secs)).or_else(|| {
            window.resets_at_label.clone()
        });
        let pace = compute_window_pace(window, now_secs);
        let marker = pace.as_ref().map(|pace| {
            if used_mode {
                pace.elapsed_fraction
            } else {
                1.0 - pace.elapsed_fraction
            }
        });
        let pace_label = pace.as_ref().map(|pace| {
            if pace.delta_percent > 5.0 {
                let mut text = format!("超速 +{:.0}%", pace.delta_percent);
                if pace.elapsed_fraction >= 0.05
                    && (window.used_percent / pace.elapsed_fraction) > 100.0
                {
                    text.push_str(" · 预计提前耗尽");
                }
                (text, ui_tokens::semantic_warning(&theme))
            } else if pace.delta_percent < -5.0 {
                (
                    "余量充足".to_string(),
                    ui_tokens::semantic_success(&theme),
                )
            } else {
                ("节奏平稳".to_string(), theme.muted_foreground)
            }
        });
        let bar_color = if window.used_percent >= 90.0 {
            ui_tokens::semantic_danger(&theme)
        } else if window.used_percent >= 70.0 {
            ui_tokens::semantic_warning(&theme)
        } else {
            ui_tokens::semantic_success(&theme)
        };
        let mut card_el = v_flex()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background);
        if multi {
            card_el = card_el.flex_1().min_w(px(240.));
        } else {
            card_el = card_el.w_full();
        }
        window_cards.push(
            card_el
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(window.name.clone()),
                        )
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_family("Menlo")
                                .child(format!("{pct:.0}%")),
                        ),
                )
                .children(detail.map(|text| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text.to_string())
                }))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(8.))
                        .rounded_full()
                        .bg(theme.secondary)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative((pct as f32 / 100.0).clamp(0.0, 1.0)))
                                .rounded_full()
                                .bg(bar_color),
                        )
                        .when_some(marker, |el, left| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(px(0.))
                                    .h_full()
                                    .left(gpui::relative((left as f32).clamp(0.0, 1.0)))
                                    .w(px(2.))
                                    .bg(theme.foreground),
                            )
                        }),
                )
                .children((reset.is_some() || pace_label.is_some()).then(|| {
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .children(reset.map(|text| {
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(text)
                        }))
                        .children(pace_label.map(|(text, color)| {
                            div().text_xs().text_color(color).child(text)
                        }))
                }))
                .into_any_element(),
        );
    }

    let balance_row = balance.map(|text| {
        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(theme.primary.opacity(0.08))
            .child(div().text_sm().child("可用余额 / 额度"))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_family("Menlo")
                    .child(text),
            )
    });
    let reset_badge = reset_cards.map(|count| {
        div()
            .px_2()
            .py_1()
            .rounded_full()
            .bg(theme.secondary)
            .text_xs()
            .child(format!("重置卡 {count}"))
    });

    let body = if !native {
        let version_text = version.map(|ver| {
            if ver.starts_with('v') {
                format!("当前版本 {ver}")
            } else {
                format!("当前版本 v{ver}")
            }
        });
        v_flex()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(provider_icon_and_color(&agent_id, &theme).0.size(px(16.)).text_color(brand))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(agent_name.clone()),
                    ),
            )
            .children(model.map(|text| div().text_sm().child(format!("默认模型 {text}"))))
            .children(version_text.map(|text| div().text_sm().child(text)))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("该 Agent 暂无公开实时余量查询接口"),
            )
            .into_any_element()
    } else if windows.is_empty() {
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .when(show_loading, |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("正在查询…"),
                        )
                    })
                    .children(user_label.map(|text| div().text_sm().child(format!("账号 {text}"))))
                    .children(model.map(|text| div().text_sm().child(format!("模型 {text}"))))
                    .children(plan_label.clone().map(|text| {
                        div().text_sm().child(format!("档位 {text}"))
                    })),
            )
            .children(balance_row)
            .children(reset_badge)
            .into_any_element()
    } else {
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .items_start()
                    .children(window_cards),
            )
            .children(balance_row)
            .children(reset_badge)
            .into_any_element()
    };

    let note_color = if is_error {
        ui_tokens::semantic_danger(&theme)
    } else {
        theme.muted_foreground
    };
    let refresh_id = agent_id.clone();
    let refresh_name = agent_name.clone();

    v_flex()
        .id("agent-usage-modal")
        .occlude()
        .w(px(760.))
        .max_w(gpui::relative(0.92))
        .max_h(gpui::relative(0.86))
        .p_4()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .w(px(32.))
                                .h(px(32.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .bg(brand.opacity(0.14))
                                .border_1()
                                .border_color(brand.opacity(0.28))
                                .child(icon.size(px(16.)).text_color(brand)),
                        )
                        .child(
                            v_flex()
                                .min_w(px(0.))
                                .gap_0p5()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(agent_name),
                                )
                                .children((!subtitle.is_empty()).then(|| {
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(subtitle)
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .children(plan_label.map(|plan| {
                            div()
                                .px_2()
                                .py_1()
                                .rounded_full()
                                .bg(brand.opacity(0.14))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(brand)
                                .child(plan)
                        }))
                        .child(
                            segmented_bar(&theme)
                                .child(
                                    segmented_item(
                                        "usage-mode-used",
                                        "已用",
                                        used_mode,
                                        &theme,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.usage_display_mode = UsageDisplayMode::Used;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    segmented_item(
                                        "usage-mode-remaining",
                                        "剩余",
                                        !used_mode,
                                        &theme,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.usage_display_mode = UsageDisplayMode::Remaining;
                                        cx.notify();
                                    })),
                                ),
                        )
                        .children(native.then(|| {
                            let refresh_id = refresh_id.clone();
                            let refresh_name = refresh_name.clone();
                            Button::new("usage-modal-refresh")
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(refreshing)
                                .icon(LucideIcon::RefreshCw)
                                .label(if refreshing { "刷新中…" } else { "刷新" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_single_quota_card(
                                        refresh_id.clone(),
                                        refresh_name.clone(),
                                        cx,
                                    );
                                }))
                        }))
                        .child(
                            Button::new("usage-modal-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.usage_modal_agent = None;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .id("agent-usage-modal-body")
                .w_full()
                .max_h(px(520.))
                .overflow_y_scroll()
                .child(body),
        )
        .children((updated.is_some() || status_note.is_some()).then(|| {
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .children(updated.map(|text| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text)
                }))
                .children(status_note.map(|text| {
                    div().text_xs().text_color(note_color).child(text)
                }))
        }))
        .into_any_element()
}
