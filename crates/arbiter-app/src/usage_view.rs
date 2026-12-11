use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use arbiter_library::rtk::{self, RtkGainSummary};
use arbiter_plugin::usage::{
    UsageModalTab, UsageRange, UsageSnapshot, collect_local_token_usage, format_tokens_human,
    format_usage_day,
};
use gpui_kit::base::{Disableable as _, Selectable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;

use crate::state::{
    ArbiterApp, ModelPricingConfig, ModelPricingEntry, load_model_pricing, save_model_pricing,
};

#[derive(Default)]
pub(crate) struct UsageCenter {
    tab: UsageModalTab,
    range: UsageRange,
    current_only: bool,
    loading: bool,
    scan_generation: u64,
    snapshot: Option<UsageSnapshot>,
    pricing: ModelPricingConfig,
    pricing_error: Option<String>,
    show_prices: bool,
    edit: Option<PriceEdit>,
    supplemental: Option<Result<SupplementalUsage, String>>,
    rtk: Option<Result<RtkGainSummary, String>>,
    rtk_loading: bool,
}

struct SupplementalUsage {
    requests: usize,
    cached_tokens: u64,
    cost_usd: f64,
    savings_usd: f64,
}

struct PriceEdit {
    row: Option<usize>,
    inputs: [Entity<InputState>; 4],
    error: Option<String>,
}

impl UsageCenter {
    pub(crate) fn cancel_edit(&mut self) {
        self.edit = None;
    }

    pub(crate) fn release_snapshot(&mut self) {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        self.loading = false;
        self.snapshot = None;
        self.supplemental = None;
        self.rtk = None;
        self.rtk_loading = false;
        self.cancel_edit();
    }
}

impl ArbiterApp {
    pub(crate) fn open_usage_center(&mut self, cx: &mut Context<Self>) {
        // Only build local card skeletons here. Quota RPC is owned exclusively by the card button.
        self.sync_agent_quota_cards();
        self.usage_center.release_snapshot();
        self.refresh_rtk_usage(cx);
        match load_model_pricing() {
            Ok(pricing) => {
                self.usage_center.pricing = pricing;
                self.usage_center.pricing_error = None;
            }
            Err(e) => {
                self.usage_center.pricing = ModelPricingConfig::default();
                self.usage_center.pricing_error =
                    Some(format!("无法读取 model-pricing.json：{e:#}"));
            }
        }
        if self.usage_center.tab == UsageModalTab::LocalTokens {
            self.scan_usage_center(cx);
        }
    }

    fn scan_usage_center(&mut self, cx: &mut Context<Self>) {
        if self.usage_center.loading {
            return;
        }
        self.usage_center.snapshot = None;
        self.usage_center.supplemental = None;
        let ws = if self.usage_center.current_only {
            let Some(ws) = self.active_workspace_ctx_paths() else {
                cx.notify();
                return;
            };
            Some(ws)
        } else {
            None
        };
        self.usage_center.loading = true;
        let range = self.usage_center.range;
        let workspace = self
            .usage_center
            .current_only
            .then_some(self.active_workspace_id)
            .flatten();
        let generation = self.usage_center.scan_generation;
        cx.spawn(async move |this, cx| {
            let (snapshot, supplemental) = cx
                .background_executor()
                .spawn(async move {
                    let filter = ws.as_ref().map(|(cwd, mounted, root)| {
                        (cwd.as_path(), mounted.as_slice(), root.as_path())
                    });
                    (
                        collect_local_token_usage(range, filter, None),
                        supplemental_usage(range, workspace).map_err(|error| format!("{error:#}")),
                    )
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.usage_center.scan_generation != generation {
                    return;
                }
                app.usage_center.loading = false;
                app.usage_center.snapshot = Some(snapshot);
                app.usage_center.supplemental = Some(supplemental);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_rtk_usage(&mut self, cx: &mut Context<Self>) {
        if self.usage_center.rtk_loading {
            return;
        }
        self.usage_center.rtk_loading = true;
        let generation = self.usage_center.scan_generation;
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let status = rtk::detect();
                    status
                        .executable
                        .is_some()
                        .then(|| status.gain_summary().map_err(|error| error.to_string()))
                })
                .await;
            let _ = app.update(cx, |app, cx| {
                if app.usage_center.scan_generation == generation {
                    app.usage_center.rtk_loading = false;
                    app.usage_center.rtk = result;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_price_edit(
        &mut self,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let values = row
            .and_then(|i| self.usage_center.pricing.entries.get(i))
            .map(|p| {
                [
                    p.model.clone(),
                    p.input_usd_per_1m.to_string(),
                    p.cache_usd_per_1m.to_string(),
                    p.output_usd_per_1m.to_string(),
                ]
            })
            .unwrap_or_default();
        let inputs = values.map(|value| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(&value, window, cx);
                input
            })
        });
        inputs[0].update(cx, |i, cx| i.focus(window, cx));
        self.usage_center.edit = Some(PriceEdit {
            row,
            inputs,
            error: None,
        });
        cx.notify();
    }

    fn save_price_edit(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.usage_center.edit else {
            return;
        };
        let result = (|| -> anyhow::Result<ModelPricingConfig> {
            let mut pricing = self.usage_center.pricing.clone();
            if remove {
                if let Some(i) = edit.row {
                    pricing.entries.remove(i);
                }
            } else {
                let model = edit.inputs[0].read(cx).value().trim().to_owned();
                anyhow::ensure!(!model.is_empty(), "模型 ID 不能为空");
                anyhow::ensure!(
                    !pricing
                        .entries
                        .iter()
                        .enumerate()
                        .any(|(i, p)| Some(i) != edit.row && p.model == model),
                    "模型 ID 已存在"
                );
                let price = |i: usize| -> anyhow::Result<f64> {
                    let raw = edit.inputs[i].read(cx).value();
                    let value = raw
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1_000_000.0);
                    value.ok_or_else(|| anyhow::anyhow!("单价须为 0–1,000,000 之间的数值"))
                };
                let entry = ModelPricingEntry {
                    model,
                    input_usd_per_1m: price(1)?,
                    cache_usd_per_1m: price(2)?,
                    output_usd_per_1m: price(3)?,
                };
                if let Some(i) = edit.row {
                    pricing.entries[i] = entry;
                } else {
                    pricing.entries.push(entry);
                }
            }
            save_model_pricing(&pricing)?;
            Ok(pricing)
        })();
        match result {
            Ok(pricing) => {
                self.usage_center.pricing = pricing;
                self.usage_center.cancel_edit();
                self.global_canvas_focus.focus(window, cx);
            }
            Err(e) => {
                if let Some(edit) = &mut self.usage_center.edit {
                    edit.error = Some(format!("保存失败：{e:#}"));
                }
            }
        }
        cx.notify();
    }
}

fn supplemental_usage(
    range: UsageRange,
    workspace: Option<uuid::Uuid>,
) -> anyhow::Result<SupplementalUsage> {
    use chrono::{NaiveDate, Utc};
    let home = arbiter_workspace::arbiter_home();
    let ledger = arbiter_gateway::Ledger::new(&home);
    let now = Utc::now().timestamp().max(0) as u64;
    let cutoff = range.cutoff_unix(now);
    let mut result = SupplementalUsage {
        requests: 0,
        cached_tokens: 0,
        cost_usd: 0.,
        savings_usd: 0.,
    };
    match std::fs::read_dir(home.join("gateway/ledger")) {
        Ok(days) => {
            let workspace = workspace.map(|id| id.to_string());
            for day in days {
                let date = day?.file_name();
                let Some(date) = date
                    .to_str()
                    .and_then(|name| name.strip_suffix(".jsonl"))
                    .and_then(|name| NaiveDate::parse_from_str(name, "%Y-%m-%d").ok())
                else {
                    continue;
                };
                if (date
                    .succ_opt()
                    .unwrap_or(date)
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp() as u64)
                    < cutoff
                {
                    continue;
                }
                for entry in ledger.read_day(date)? {
                    if entry.ts.timestamp() < cutoff as i64
                        || workspace
                            .as_ref()
                            .is_some_and(|id| entry.workspace_id.as_ref() != Some(id))
                    {
                        continue;
                    }
                    result.requests += 1;
                    result.cached_tokens += entry.cached_tokens;
                    result.cost_usd += entry.cost_usd;
                    result.savings_usd += entry.cached_savings_usd;
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(result)
}

pub(crate) fn render(
    app: &ArbiterApp,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let state = &app.usage_center;
    let theme = cx.theme().clone();
    let mut content = v_flex()
        .id("usage-center-content")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_3()
        .child(render_rtk_summary(
            state.rtk.as_ref(),
            state.rtk_loading,
            cx,
        ));
    match state.tab {
        UsageModalTab::AgentQuotas => {
            content = content.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("仅点击对应卡片的查询按钮时读取套餐余量。"),
            );
            let mut cards = v_flex().gap_2();
            for (idx, card) in app.agent_quota_cards.iter().enumerate() {
                let agent_id = card.agent_id.clone();
                let agent_name = card.agent_name.clone();
                let busy = app.usage_refreshing_agents.contains(&agent_id);
                let labels = [
                    &card.route_label,
                    &card.user_label,
                    &card.plan_label,
                    &card.balance_label,
                ]
                .into_iter()
                .flatten()
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
                cards = cards.child(
                    v_flex()
                        .p_3()
                        .gap_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(agent_name.clone()),
                                )
                                .child(
                                    Button::new(("usage-query-one", idx))
                                        .secondary()
                                        .with_size(Size::Small)
                                        .disabled(busy)
                                        .label(if busy {
                                            "查询中…"
                                        } else if card.queried {
                                            "刷新余量"
                                        } else {
                                            "查询余量"
                                        })
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.refresh_single_quota_card(
                                                agent_id.clone(),
                                                agent_name.clone(),
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .children((!labels.is_empty()).then(|| div().text_sm().child(labels)))
                        .children(card.windows.iter().map(|w| {
                            div().text_sm().child(format!(
                                "{} · {}{}",
                                w.name,
                                w.display
                                    .clone()
                                    .unwrap_or_else(|| format!("剩余 {:.0}%", w.remaining_percent)),
                                w.resets_at_label
                                    .as_ref()
                                    .map_or_else(String::new, |s| format!(" · {s}"))
                            ))
                        }))
                        .children(
                            card.note
                                .clone()
                                .or_else(|| (!card.queried).then(|| "待查询".to_owned()))
                                .map(|s| {
                                    div().text_sm().text_color(theme.muted_foreground).child(s)
                                }),
                        ),
                );
            }
            content = content.child(cards);
        }
        UsageModalTab::LocalTokens => {
            content = content.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(UsageRange::ALL.into_iter().enumerate().map(|(i, range)| {
                        Button::new(("usage-range", i))
                            .ghost()
                            .selected(state.range == range)
                            .disabled(state.loading)
                            .label(range.label())
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.usage_center.range = range;
                                app.scan_usage_center(cx);
                            }))
                    }))
                    .child(
                        Button::new("usage-scope")
                            .ghost()
                            .disabled(state.loading)
                            .label(if state.current_only {
                                "范围：当前工作区"
                            } else {
                                "范围：全部项目"
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.usage_center.current_only = !app.usage_center.current_only;
                                app.scan_usage_center(cx);
                            })),
                    )
                    .child(
                        Button::new("usage-rescan")
                            .secondary()
                            .disabled(state.loading)
                            .label("扫描本地账本")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.refresh_rtk_usage(cx);
                                app.scan_usage_center(cx);
                            })),
                    )
                    .child(
                        Button::new("usage-prices")
                            .secondary()
                            .label(if state.show_prices {
                                "收起模型单价"
                            } else {
                                "编辑模型单价"
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.usage_center.show_prices = !app.usage_center.show_prices;
                                app.usage_center.cancel_edit();
                                cx.notify();
                            })),
                    ),
            );
            if let Some(result) = &state.supplemental {
                let mut summary = v_flex()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border);
                match result {
                    Ok(usage) => {
                        summary = summary.child(div().text_sm().child(format!(
                            "网关 · {} 请求 · 费用 ${:.6} · 缓存 {} tokens · 节省 ${:.6}",
                            usage.requests,
                            usage.cost_usd,
                            format_tokens_human(usage.cached_tokens),
                            usage.savings_usd
                        )));
                    }
                    Err(error) => summary = summary.child(div().text_sm().child(error.clone())),
                }
                content = content.child(summary);
            }
            if state.show_prices {
                content = content.child(render_prices(state, cx));
            }
            content = if state.loading {
                content.child("正在读取本地账本…")
            } else if let Some(snapshot) = &state.snapshot {
                content.child(render_stats(snapshot, app, cx))
            } else if state.current_only {
                content.child("当前没有可统计的工作区。")
            } else {
                content
            };
        }
    }
    v_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_2()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child("用量中心"),
        )
        .child(
            h_flex().gap_2().children(
                [
                    (UsageModalTab::AgentQuotas, "套餐余量"),
                    (UsageModalTab::LocalTokens, "本地统计"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (tab, label))| {
                    Button::new(("usage-tab", i))
                        .ghost()
                        .selected(state.tab == tab)
                        .label(label)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.usage_center.tab = tab;
                            if tab == UsageModalTab::LocalTokens
                                && app.usage_center.snapshot.is_none()
                            {
                                app.scan_usage_center(cx);
                            }
                            cx.notify();
                        }))
                }),
            ),
        )
        .child(content)
        .into_any_element()
}

pub(crate) fn render_rtk_summary(
    result: Option<&Result<RtkGainSummary, String>>,
    loading: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let panel = v_flex()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("RTK 累计节省"),
        );
    let data = match (loading, result) {
        (true, _) => return panel.child("正在读取 RTK 统计…"),
        (_, Some(Ok(data))) => data,
        (_, Some(Err(error))) => return panel.child(div().text_sm().child(error.clone())),
        _ => return panel.child(div().text_sm().child("本机未检测到 RTK")),
    };
    let cards = [
        ("处理命令", data.total_commands.to_string()),
        ("节省 Token", format_tokens_human(data.total_saved)),
        ("平均节省", format!("{:.1}%", data.avg_savings_pct)),
        (
            "累计耗时",
            format!("{:.1} 秒", data.total_time_ms as f64 / 1000.0),
        ),
    ];
    let max = data.total_input.max(data.total_output).max(1) as f64;
    panel
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(cards.map(|(label, value)| {
                    v_flex()
                        .flex_1()
                        .min_w(px(100.))
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(value))
                })),
        )
        .children(
            [
                ("输入", data.total_input, theme.muted_foreground),
                ("输出", data.total_output, theme.primary),
            ]
            .map(|(label, count, color)| {
                h_flex()
                    .gap_2()
                    .child(div().w(px(35.)).text_xs().child(label))
                    .child(
                        div()
                            .flex_1()
                            .h(px(6.))
                            .rounded_full()
                            .bg(theme.muted)
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(color)
                                    .w(relative((count as f64 / max) as f32)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(54.))
                            .text_right()
                            .text_xs()
                            .child(format_tokens_human(count)),
                    )
            }),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("每条命令平均 {:.0} 毫秒", data.avg_time_ms)),
        )
}

fn render_prices(state: &UsageCenter, cx: &mut Context<ArbiterApp>) -> Div {
    let theme = cx.theme().clone();
    let mut panel = v_flex()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("模型单价 · USD / 百万 Token"),
        )
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("按账本中的完整模型 ID 匹配，缓存读写按同一缓存单价估算。"),
        );
    if let Some(error) = &state.pricing_error {
        return panel.child(div().child(error.clone()));
    }
    if let Some(edit) = &state.edit {
        return panel
            .children(
                ["模型 ID", "非缓存输入", "缓存 Token", "输出"]
                    .into_iter()
                    .zip(&edit.inputs)
                    .map(|(label, input)| {
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().child(label))
                            .child(Input::new(input))
                    }),
            )
            .children(edit.error.clone())
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("price-save")
                            .primary()
                            .label("保存单价")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.save_price_edit(false, window, cx)
                            })),
                    )
                    .child(
                        Button::new("price-cancel")
                            .ghost()
                            .label("取消")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.usage_center.cancel_edit();
                                app.global_canvas_focus.focus(window, cx);
                                cx.notify();
                            })),
                    )
                    .children(edit.row.map(|_| {
                        Button::new("price-remove")
                            .danger()
                            .label("移除此单价")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.save_price_edit(true, window, cx)
                            }))
                    })),
            );
    }
    for (i, p) in state.pricing.entries.iter().enumerate() {
        panel = panel.child(
            h_flex()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(div().text_sm().child(format!(
                    "{} · 输入 ${} · 缓存 ${} · 输出 ${}",
                    p.model, p.input_usd_per_1m, p.cache_usd_per_1m, p.output_usd_per_1m
                )))
                .child(
                    Button::new(("price-edit", i))
                        .ghost()
                        .with_size(Size::Small)
                        .label("编辑")
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.start_price_edit(Some(i), window, cx)
                        })),
                ),
        );
    }
    panel.child(
        h_flex().child(
            Button::new("price-add")
                .secondary()
                .label("新增模型单价")
                .on_click(cx.listener(|app, _, window, cx| app.start_price_edit(None, window, cx))),
        ),
    )
}

#[derive(Default)]
struct Estimate {
    usd: f64,
    priced: u64,
    unpriced: u64,
}

impl Estimate {
    fn add(&mut self, cost: Option<f64>, tokens: u64) {
        if let Some(cost) = cost {
            self.usd += cost;
            self.priced = self.priced.saturating_add(tokens);
        } else {
            self.unpriced = self.unpriced.saturating_add(tokens);
        }
    }

    fn label(&self) -> String {
        let cost = if self.priced == 0 {
            "—".to_owned()
        } else {
            format!("US${:.4}", self.usd)
        };
        if self.unpriced == 0 {
            cost
        } else {
            format!(
                "{cost} · {} Token 未计价",
                format_tokens_human(self.unpriced)
            )
        }
    }
}

fn render_stats(snapshot: &UsageSnapshot, app: &ArbiterApp, cx: &App) -> Div {
    if snapshot.by_provider.is_empty() {
        return div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("该范围内没有可解析的本地用量记录。");
    }
    let pricing: HashMap<_, _> = app
        .usage_center
        .pricing
        .entries
        .iter()
        .map(|p| (p.model.as_str(), p))
        .collect();
    let mut roots: Vec<(PathBuf, String)> = Vec::new();
    for p in app.projects() {
        let label = format!("{} · {}", p.name, p.root_path.display());
        roots.push((p.root_path.clone(), label.clone()));
        for w in app.workspaces_for_project(p.id) {
            let (cwd, mounted, _) = ArbiterApp::workspace_effective_paths(&p, &w);
            roots.push((cwd, label.clone()));
            roots.extend(mounted.into_iter().map(|path| (path, label.clone())));
        }
    }
    roots.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let find_project = |cwd: &Path| {
        roots
            .iter()
            .find(|(p, _)| cwd == p || (home.as_deref() != Some(p) && cwd.starts_with(p)))
    };
    let mut total = Estimate::default();
    let mut days = BTreeMap::<Option<u64>, Estimate>::new();
    let mut projects = BTreeMap::<String, Estimate>::new();
    for b in &snapshot.cost_buckets {
        let cost = pricing
            .get(b.model.as_str())
            .filter(|p| {
                b.has_token_breakdown
                    && [p.input_usd_per_1m, p.cache_usd_per_1m, p.output_usd_per_1m]
                        .iter()
                        .all(|v| (0.0..=1_000_000.0).contains(v))
            })
            .map(|p| {
                (b.input_tokens as f64 * p.input_usd_per_1m
                    + b.cached_tokens as f64 * p.cache_usd_per_1m
                    + b.output_tokens as f64 * p.output_usd_per_1m)
                    / 1_000_000.0
            });
        total.add(cost, b.total_tokens);
        days.entry(b.day).or_default().add(cost, b.total_tokens);
        let project = match b.cwd.as_deref() {
            Some(cwd) => find_project(cwd)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| format!("未登记 · {}", cwd.display())),
            None => "未知项目".to_owned(),
        };
        projects
            .entry(project)
            .or_default()
            .add(cost, b.total_tokens);
    }
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "{} 会话 · {} 条记录 · {} Token · 费用估算 {}",
                    snapshot.total_sessions,
                    snapshot.total_steps,
                    format_tokens_human(snapshot.total_tokens),
                    total.label()
                )),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("按日费用 · UTC+8"),
        )
        .children(days.into_iter().rev().map(|(day, e)| {
            div().text_sm().child(format!(
                "{} · {}",
                day.map(format_usage_day)
                    .unwrap_or_else(|| "未知日期".to_owned()),
                e.label()
            ))
        }))
        .child(div().font_weight(FontWeight::SEMIBOLD).child("按项目费用"))
        .children(
            projects
                .into_iter()
                .map(|(project, e)| div().text_sm().child(format!("{project} · {}", e.label()))),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("按 Agent 用量"),
        )
        .children(snapshot.by_provider.iter().map(|p| {
            div().text_sm().child(format!(
                "{} · {} 会话 · {} Token",
                p.provider_name,
                p.sessions,
                format_tokens_human(p.total_tokens)
            ))
        }))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("按模型用量（前 30）"),
        )
        .children(snapshot.by_model.iter().map(|m| {
            div().text_sm().child(format!(
                "{} · {} · 输入 {} / 缓存 {} / 输出 {} Token",
                m.provider_name,
                m.model,
                format_tokens_human(m.input_tokens),
                format_tokens_human(m.cached_tokens),
                format_tokens_human(m.output_tokens)
            ))
        }))
}
