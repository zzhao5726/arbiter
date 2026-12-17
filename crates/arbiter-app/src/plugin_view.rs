use arbiter_plugin::{BadgeVariant, UiNode};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;

use crate::state::ArbiterApp;
use crate::ui_tokens;

/// 纯 GPUI 原生声明式 UiNode 插件面板渲染器（零 WebView，直接映射原生控件与协同宿主联动）
pub fn render_plugin_panel_view(
    app: &mut ArbiterApp,
    panel_id: &str,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let panels = app.plugin_host.panels();
    let meta = panels.into_iter().find(|p| p.panel_id == panel_id);

    let mut root = v_flex()
        .id(SharedString::from(format!("plugin-panel-{panel_id}")))
        .flex_1()
        .h_full()
        .overflow_y_scroll()
        .p_4()
        .gap_3()
        .bg(theme.background);

    if let Some(m) = &meta {
        root = root.child(
            h_flex()
                .justify_between()
                .items_center()
                .pb_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(m.title.clone()),
                ),
        );
    }

    if let Some(notice) = &app.plugin_notice {
        root = root.child(
            div()
                .px_3()
                .py_1p5()
                .rounded_md()
                .bg(theme.primary.opacity(0.15))
                .border_1()
                .border_color(theme.primary)
                .text_xs()
                .text_color(theme.foreground)
                .child(notice.clone()),
        );
    }

    match app.render_plugin_ui(panel_id) {
        Ok(node) => {
            sync_plugin_inputs(app, &node, window, cx);
            let mut counter = 0usize;
            let el = render_ui_node(app, panel_id, &node, &mut counter, &theme, cx);
            root = root.child(el);
        }
        Err(e) => {
            let danger = ui_tokens::semantic_danger(&theme);
            root = root.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(ui_tokens::banner_danger_bg(&theme))
                    .border_1()
                    .border_color(danger.opacity(0.3))
                    .text_xs()
                    .text_color(danger)
                    .child(format!("插件面板渲染异常: {e:#}")),
            );
        }
    }

    root
}

fn sync_plugin_inputs(
    app: &mut ArbiterApp,
    node: &UiNode,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) {
    match node {
        UiNode::VStack { children, .. }
        | UiNode::HStack { children, .. }
        | UiNode::Card { children, .. } => {
            for ch in children {
                sync_plugin_inputs(app, ch, window, cx);
            }
        }
        UiNode::Split { left, right } => {
            sync_plugin_inputs(app, left, window, cx);
            sync_plugin_inputs(app, right, window, cx);
        }
        UiNode::Input {
            key,
            placeholder,
            value,
            ..
        } => {
            if !app.plugin_inputs.contains_key(key) {
                let ph = placeholder.clone();
                let init_val = app
                    .plugin_form_state
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| value.clone());
                app.plugin_form_state
                    .entry(key.clone())
                    .or_insert_with(|| init_val.clone());
                let entity = cx.new(|cx| {
                    let mut s = InputState::new(window, cx).placeholder(ph);
                    s.set_value(init_val, window, cx);
                    s
                });
                app.plugin_inputs.insert(key.clone(), entity);
            }
        }
        UiNode::Select { key, value, .. } => {
            app.plugin_form_state
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
        UiNode::Switch { key, checked, .. } => {
            app.plugin_form_state
                .entry(key.clone())
                .or_insert_with(|| checked.to_string());
        }
        _ => {}
    }
}

fn render_ui_node(
    app: &ArbiterApp,
    panel_id: &str,
    node: &UiNode,
    counter: &mut usize,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let cur_id = *counter;
    *counter += 1;

    match node {
        UiNode::VStack { gap, children } => {
            let mut box_el = v_flex().gap(px(*gap));
            for ch in children {
                box_el = box_el.child(render_ui_node(app, panel_id, ch, counter, theme, cx));
            }
            box_el.into_any_element()
        }
        UiNode::HStack { gap, children } => {
            let mut box_el = h_flex().gap(px(*gap)).items_center();
            for ch in children {
                box_el = box_el.child(render_ui_node(app, panel_id, ch, counter, theme, cx));
            }
            box_el.into_any_element()
        }
        UiNode::Card {
            title,
            description,
            children,
        } => {
            let mut card = v_flex()
                .p_3()
                .gap_2()
                .rounded_lg()
                .bg(theme.sidebar)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title.clone()),
                );
            if let Some(desc) = description {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(desc.clone()),
                );
            }
            for ch in children {
                card = card.child(render_ui_node(app, panel_id, ch, counter, theme, cx));
            }
            card.into_any_element()
        }
        UiNode::Split { left, right } => {
            *counter += 1;
            let split_id = SharedString::from(format!("plugin-split-{panel_id}-{}", *counter));
            let left_el = render_ui_node(app, panel_id, left, counter, theme, cx);
            let right_el = render_ui_node(app, panel_id, right, counter, theme, cx);
            h_resizable(split_id)
                .child(
                    resizable_panel()
                        .size_range(px(140.)..Pixels::MAX)
                        .child(div().size_full().overflow_hidden().pr_2().child(left_el)),
                )
                .child(
                    resizable_panel()
                        .size_range(px(140.)..Pixels::MAX)
                        .child(div().size_full().overflow_hidden().pl_2().child(right_el)),
                )
                .into_any_element()
        }
        UiNode::Label { text, muted } => div()
            .text_xs()
            .text_color(if *muted {
                theme.muted_foreground
            } else {
                theme.foreground
            })
            .child(text.clone())
            .into_any_element(),
        UiNode::Badge { text, variant } => {
            let (bg, fg): (Hsla, Hsla) = match variant {
                BadgeVariant::Default => (theme.muted, theme.foreground),
                BadgeVariant::Success => {
                    let c = ui_tokens::semantic_success(theme);
                    (c.opacity(0.15), c)
                }
                BadgeVariant::Warning => {
                    let c = ui_tokens::semantic_warning(theme);
                    (c.opacity(0.15), c)
                }
                BadgeVariant::Danger => {
                    let c = ui_tokens::semantic_danger(theme);
                    (c.opacity(0.15), c)
                }
            };
            div()
                .px_2()
                .py_0p5()
                .rounded_full()
                .bg(bg)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(text.clone())
                .into_any_element()
        }
        UiNode::Markdown { content } => {
            let md_id = SharedString::from(format!("plugin-md-{panel_id}-{cur_id}"));
            TextView::markdown(md_id.clone(), content.clone())
                .plugin(crate::mermaid_plugin::MermaidPlugin::new_for_host(
                    theme.mode.is_dark(),
                    md_id,
                ))
                .into_any_element()
        }
        UiNode::CodeBlock { language, code } => {
            let term_pal = ui_tokens::UiTokens::from_theme(theme).terminal;
            v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded(px(ui_tokens::RADIUS_MD))
                .bg(term_pal.canvas_bg)
                .border_1()
                .border_color(term_pal.pane_border)
                .child(
                    div()
                        .text_xs()
                        .text_color(term_pal.fg_muted)
                        .child(language.clone()),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(term_pal.fg_primary)
                        .child(code.clone()),
                )
                .into_any_element()
        }
        UiNode::Table { headers, rows } => {
            let mut tbl = v_flex()
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(theme.border);
            let mut hdr_row = h_flex().bg(theme.secondary).px_2().py_1().gap_2();
            for h in headers {
                hdr_row = hdr_row.child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(h.clone()),
                );
            }
            tbl = tbl.child(hdr_row);
            for row in rows {
                let mut r_el = h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border);
                for cell in row {
                    r_el = r_el.child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(cell.clone()),
                    );
                }
                tbl = tbl.child(r_el);
            }
            tbl.into_any_element()
        }
        UiNode::Input { key, label, .. } => {
            let mut col = v_flex().gap_1().child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label.clone()),
            );
            if let Some(entity) = app.plugin_inputs.get(key) {
                col = col.child(Input::new(entity).small());
            }
            col.into_any_element()
        }
        UiNode::Select {
            key,
            label,
            options,
            value,
        } => {
            let cur_val = app
                .plugin_form_state
                .get(key)
                .cloned()
                .unwrap_or_else(|| value.clone());
            let mut row = h_flex().gap_1p5().items_center().child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{label}:")),
            );
            for opt in options {
                let is_sel = opt.value == cur_val;
                let k_click = key.clone();
                let v_click = opt.value.clone();
                let btn = Button::new(SharedString::from(format!(
                    "plugin-sel-{panel_id}-{key}-{}",
                    opt.value
                )))
                .with_size(Size::XSmall)
                .label(opt.label.clone());
                let btn = if is_sel {
                    btn.primary()
                } else {
                    btn.secondary()
                };
                row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                    this.plugin_form_state
                        .insert(k_click.clone(), v_click.clone());
                    cx.notify();
                })));
            }
            row.into_any_element()
        }
        UiNode::Switch {
            key,
            label,
            checked,
        } => {
            let cur_checked = app
                .plugin_form_state
                .get(key)
                .map(|s| s == "true")
                .unwrap_or(*checked);
            let k_click = key.clone();
            Switch::new(SharedString::from(format!("plugin-sw-{panel_id}-{key}")))
                .checked(cur_checked)
                .label(label.clone())
                .on_change(cx.listener(move |this, next: &bool, _, cx| {
                    this.plugin_form_state
                        .insert(k_click.clone(), next.to_string());
                    cx.notify();
                }))
                .into_any_element()
        }
        UiNode::Button {
            id,
            label,
            primary,
            action,
            payload,
        } => {
            let p_id = panel_id.to_string();
            let act = action.clone();
            let pay = payload.clone();
            let btn = Button::new(SharedString::from(format!(
                "plugin-btn-{panel_id}-{id}-{cur_id}"
            )))
            .with_size(Size::Small)
            .label(label.clone());
            let btn = if *primary {
                btn.primary()
            } else {
                btn.secondary()
            };
            btn.on_click(cx.listener(move |this, _, window, cx| {
                // 同步表单 InputState 的最新文本
                let keys: Vec<(String, Entity<InputState>)> = this
                    .plugin_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (k, ent) in keys {
                    let v = ent.read(cx).value().to_string();
                    this.plugin_form_state.insert(k, v);
                }

                match this.plugin_host.dispatch_action(
                    &p_id,
                    &act,
                    pay.as_deref(),
                    &this.plugin_form_state,
                ) {
                    Ok(res) => {
                        for (k, v) in res.form_patch {
                            if let Some(ent) = this.plugin_inputs.get(&k) {
                                ent.update(cx, |i, cx| i.set_value(v.clone(), window, cx));
                            }
                            this.plugin_form_state.insert(k, v);
                        }
                        if let Some((target, msg)) = res.send_to_terminal
                            && let Some(ws_id) = this.active_workspace_id
                        {
                            if let Err(e) = this.hub.dispatch_human_message(ws_id, &target, msg) {
                                this.plugin_notice = Some(format!("插件派单失败: {e:#}"));
                            }
                        }
                        if let Some(bcast) = res.broadcast
                            && let Some(ws_id) = this.active_workspace_id
                        {
                            for peer in this.hub.workspace_terminals(ws_id) {
                                let _ = this.hub.dispatch_human_message(
                                    ws_id,
                                    &peer.agent_name,
                                    bcast.clone(),
                                );
                            }
                        }
                        if let Some(n) = res.notice {
                            this.plugin_notice = Some(n);
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        this.plugin_notice = Some(format!("执行插件动作失败: {e:#}"));
                        cx.notify();
                    }
                }
            }))
            .into_any_element()
        }
    }
}
