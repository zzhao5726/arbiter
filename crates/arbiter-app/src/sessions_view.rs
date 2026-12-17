use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::sessions::{
    NativeCliSession, delete_native_session, discover_session_catalog, is_safe_native_session_id,
    supports_native_session_delete, supports_native_session_rename, workspace_session_match_score,
};
use gpui_kit::base::{Disableable as _, Selectable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;
use uuid::Uuid;

use crate::state::{ArbiterApp, RailSessionEntry, RenameTarget};

type SessionKey = (String, String);
const PAGE_SIZE: usize = 40;
const AGE_FILTERS: [(u64, &str); 4] = [
    (0, "不限时间"),
    (1, "近 24 小时"),
    (7, "近 7 天"),
    (30, "近 30 天"),
];

#[derive(Default)]
pub(crate) struct SessionsCenter {
    search: Option<Entity<InputState>>,
    provider: Option<String>,
    age: u64,
    current_only: bool,
    page: usize,
    pub(crate) native: Vec<NativeCliSession>,
    duplicate_ids: HashSet<SessionKey>,
    loading: bool,
    selected: HashSet<SessionKey>,
    confirm: Vec<NativeCliSession>,
    deleting: HashSet<SessionKey>,
}

fn key(s: &NativeCliSession) -> SessionKey {
    (s.provider_id.clone(), s.session_id.clone())
}

impl SessionsCenter {
    pub(crate) fn release_snapshot(&mut self) {
        self.cancel_selection();
        self.native = Vec::new();
        self.duplicate_ids = HashSet::new();
        self.page = 0;
    }

    pub(crate) fn cancel_selection(&mut self) {
        self.selected.clear();
        self.confirm.clear();
    }

    pub(crate) fn is_deleting(&self, provider: &str, id: &str) -> bool {
        self.deleting
            .contains(&(provider.to_owned(), id.to_owned()))
    }

    pub(crate) fn update_title(&mut self, provider: &str, id: &str, title: &str) {
        for session in &mut self.native {
            if session.provider_id == provider && session.session_id == id {
                session.title = title.to_owned();
            }
        }
    }
}

impl ArbiterApp {
    pub(crate) fn open_sessions_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sessions_center.search.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("标题、会话 ID、项目或路径"));
            cx.observe(&input, |app, _, cx| {
                app.sessions_center.page = 0;
                cx.notify();
            })
            .detach();
            self.sessions_center.search = Some(input);
        }
        self.refresh_sessions_center(cx);
    }

    fn refresh_sessions_center(&mut self, cx: &mut Context<Self>) {
        if self.sessions_center.loading || !self.sessions_center.deleting.is_empty() {
            return;
        }
        self.sessions_center.cancel_selection();
        self.sessions_center.loading = true;
        let scan_gen = self.reserve_center_title_scan();
        cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async { discover_session_catalog() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.sessions_center.loading = false;
                if !app.sessions_visible() {
                    return;
                }
                let mut seen = HashSet::new();
                app.sessions_center.duplicate_ids = sessions
                    .iter()
                    .map(key)
                    .filter(|k| !seen.insert(k.clone()))
                    .collect();
                app.adopt_session_center_scan(scan_gen, sessions, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn protected_session(&self, session: &NativeCliSession, workspaces: &[Uuid]) -> bool {
        workspaces.iter().any(|&ws| {
            self.hub.workspace_terminals(ws).iter().any(|term| {
                term.is_alive()
                    && term.provider_id == session.provider_id
                    && term.session_id().is_none_or(|id| id == session.session_id)
            })
        })
    }

    fn delete_center_sessions(&mut self, cx: &mut Context<Self>) {
        let targets = std::mem::take(&mut self.sessions_center.confirm);
        let workspaces = self.all_workspace_ids();
        if targets.is_empty() || !self.sessions_center.deleting.is_empty() {
            return;
        }
        let total = targets.len();
        let mut errors = Vec::new();
        let targets: Vec<_> = targets
            .into_iter()
            .filter(|s| {
                let allowed = supports_native_session_delete(&s.provider_id)
                    && is_safe_native_session_id(&s.session_id)
                    && !self.sessions_center.duplicate_ids.contains(&key(s))
                    && !self.protected_session(s, &workspaces);
                if !allowed {
                    errors.push(format!(
                        "{}：正在使用、会话 ID 无效或不支持原生删除",
                        s.title
                    ));
                }
                allowed
            })
            .collect();
        self.sessions_center.cancel_selection();
        if targets.is_empty() {
            self.set_notice(true, errors.join("；"), cx);
            return;
        }
        for s in &targets {
            self.cancel_deleting_session_title_ai(&s.provider_id, &s.session_id);
        }
        self.sessions_center
            .deleting
            .extend(targets.iter().map(key));
        cx.spawn(async move |this, cx| {
            let (removed, errors) = cx
                .background_executor()
                .spawn(async move {
                    let mut removed = HashSet::new();
                    for s in targets {
                        match delete_native_session(&s.provider_id, &s.session_id) {
                            Ok(true) => {
                                removed.insert(key(&s));
                            }
                            Ok(false) => errors.push(format!("{}：不支持原生删除", s.title)),
                            Err(e) => errors.push(format!("{}：{e:#}", s.title)),
                        }
                    }
                    (removed, errors)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.sessions_center.deleting.clear();
                let ws_ids = app.all_workspace_ids();
                for (provider, id) in &removed {
                    app.hub
                        .remove_workspace_session_everywhere(&ws_ids, provider, id);
                    app.forget_deleted_session_title_ai(provider, id);
                }
                app.sessions_center
                    .native
                    .retain(|s| !removed.contains(&key(s)));
                app.discovered_sessions
                    .retain(|s| !removed.contains(&key(s)));
                app.rail_sessions_cache_hash = 0;
                app.refresh_rail_native_sessions(cx);
                if app.sessions_visible() {
                    app.refresh_sessions_center(cx);
                }
                app.set_notice(
                    !errors.is_empty(),
                    format!(
                        "已删除 {}/{total} 个原生会话。{}",
                        removed.len(),
                        errors.join("；")
                    ),
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }
}

pub(crate) fn render(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let projects = app.projects();
    app.ensure_rail_sessions_cached(&projects);
    let mut slots = Vec::new();
    let mut claims = HashMap::new();
    for project in &projects {
        for ws in app.workspaces_for_project(project.id) {
            let (cwd, mounted) = ArbiterApp::workspace_effective_paths(project, &ws);
            for entry in app.cached_rail_sessions_for_workspace(ws.id) {
                if let Some(id) = &entry.session_id {
                    let claim = claims
                        .entry((entry.provider_id.clone(), id.clone()))
                        .or_insert(entry);
                    if entry.live_agent_name.is_some() && claim.live_agent_name.is_none() {
                        *claim = entry;
                    }
                }
            }
            slots.push((project, ws, cwd, mounted));
        }
    }
    let workspaces: Vec<_> = slots.iter().map(|(_, w, ..)| w.id).collect();
    let available: HashMap<_, _> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let state = &app.sessions_center;
    let busy = state.loading || !state.deleting.is_empty();
    let confirming = !state.confirm.is_empty();
    let search = state
        .search
        .as_ref()
        .map(|i| i.read(cx).value().to_lowercase())
        .unwrap_or_default();
    let cutoff = if state.age == 0 {
        0
    } else {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(state.age * 86_400)
    };
    let providers: BTreeMap<_, _> = state
        .native
        .iter()
        .map(|s| (s.provider_id.clone(), s.provider_name.clone()))
        .collect();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for s in &state.native {
        let k = key(s);
        if !seen.insert(k.clone())
            || s.sort_ts < cutoff
            || state
                .provider
                .as_ref()
                .is_some_and(|id| *id != s.provider_id)
        {
            continue;
        }
        let claim = claims.get(&k).copied();
        let slot = if let Some(c) = claim {
            slots.iter().find(|(_, w, ..)| w.id == c.ws_id)
        } else {
            slots
                .iter()
                .filter_map(|slot @ (p, w, cwd, mounted)| {
                    if !w.is_default_virtual() && cwd == &p.root_path && mounted.is_empty() {
                        return None;
                    }
                    workspace_session_match_score(
                        s,
                        w.effective_dir(p),
                        cwd,
                        mounted,
                        &p.root_path,
                        &[],
                    )
                    .map(|score| (score, slot))
                })
                .max_by_key(|(score, _)| *score)
                .map(|(_, slot)| slot)
        };
        if state.current_only
            && !slot.is_some_and(|(_, w, ..)| Some(w.id) == app.active_workspace_id)
        {
            continue;
        }
        let label = slot
            .map(|(p, w, ..)| format!("{} / {}", p.name, w.name))
            .unwrap_or_else(|| "未关联工作区".to_owned());
        let title = claim
            .filter(|e| e.has_custom_title)
            .map_or(&s.title, |e| &e.title);
        let path = s
            .cwd
            .as_deref()
            .or_else(|| s.workspace_paths.first().map(|p| p.as_path()));
        let path_label = path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未知路径".to_owned());
        let matches_search = search.split_whitespace().all(|word| {
            [
                title.as_str(),
                &s.session_id,
                &s.provider_name,
                &label,
                &path_label,
            ]
            .iter()
            .any(|v| v.to_lowercase().contains(word))
        });
        if !matches_search {
            continue;
        }
        let entry = claim.cloned().or_else(|| {
            slot.map(|(p, w, cwd, _)| RailSessionEntry {
                project_id: p.id,
                ws_id: w.id,
                provider_id: s.provider_id.clone(),
                provider_name: s.provider_name.clone(),
                session_id: Some(s.session_id.clone()),
                live_agent_name: None,
                live_state: None,
                progress: None,
                has_custom_title: false,
                title: title.clone(),
                title_detail: None,
                model: None,
                phase_tag: None,
                cwd: path.unwrap_or(cwd).to_path_buf(),
                sort_ts: s.sort_ts,
            })
        });
        rows.push((s, k, entry, label, title, path_label));
    }

    let total = rows.len();
    let page = state.page.min(total.saturating_sub(1) / PAGE_SIZE);
    let can_delete = |s: &NativeCliSession| {
        supports_native_session_delete(&s.provider_id)
            && is_safe_native_session_id(&s.session_id)
            && !state.duplicate_ids.contains(&key(s))
            && !app.protected_session(s, &workspaces)
    };
    let selected: Vec<_> = rows
        .iter()
        .filter(|(s, k, ..)| state.selected.contains(k) && can_delete(s))
        .map(|(s, ..)| (*s).clone())
        .collect();
    let count = selected.len();
    let mut list = v_flex()
        .id("sessions-center-list")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_2();
    if confirming {
        list = list
            .child(div().text_color(theme.danger).child(format!(
                "永久删除以下 {} 条原生会话？此操作不可撤销。",
                state.confirm.len()
            )))
            .children(state.confirm.iter().map(|s| {
                div().text_sm().child(format!(
                    "{} · {} · {}",
                    s.provider_name, s.title, s.session_id
                ))
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("sessions-cancel-delete")
                            .secondary()
                            .label("取消")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.sessions_center.confirm.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-confirm-delete")
                            .danger()
                            .label("确认永久删除")
                            .on_click(cx.listener(|app, _, _, cx| app.delete_center_sessions(cx))),
                    ),
            );
    } else if total == 0 {
        list = list.child(if state.loading {
            "正在扫描本地会话…"
        } else {
            "没有符合条件的本地会话"
        });
    } else {
        for (idx, (s, k, entry, label, title, path)) in rows
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .enumerate()
        {
            let active = entry.as_ref().is_some_and(|e| {
                e.live_agent_name.is_some()
                    && e.live_state != Some(arbiter_swarm::AgentState::Exited)
            });
            let resumable = available
                .get(&s.provider_id)
                .is_some_and(|p| p.supports_resume_by_id());
            let open = entry.clone();
            let copy_sid = s.session_id.clone();
            let native_rename = supports_native_session_rename(&s.provider_id);
            let rename = RenameTarget::NativeSession {
                provider_id: s.provider_id.clone(),
                session_id: s.session_id.clone(),
                cwd: s.cwd.clone(),
                current_title: title.clone(),
                reopen_sessions_modal: false,
            };
            let picked = state.selected.contains(&k);
            let deletes = can_delete(s);
            let unique = !state.duplicate_ids.contains(&k);
            let safe_id = is_safe_native_session_id(&s.session_id) && unique;
            let claimed = claims.contains_key(&k);
            let status = if !unique {
                " · ID 重复，操作已禁用"
            } else if active {
                " · 运行中"
            } else if entry.is_none() {
                " · 请先登记所属工作区再恢复"
            } else if !resumable {
                " · Provider 未可用或不支持按 ID 恢复"
            } else {
                ""
            };
            list = list.child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .child(div().text_sm().child(format!(
                        "{} · {label} · {}{status}",
                        s.provider_name, s.updated_label
                    )))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!("{path} · {}", s.session_id)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new(("sessions-pick", idx))
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label(if picked {
                                        "取消勾选"
                                    } else {
                                        "勾选删除"
                                    })
                                    .disabled(busy || !deletes)
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        if !app.sessions_center.selected.remove(&k) {
                                            app.sessions_center.selected.insert(k.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("sessions-resume", idx))
                                    .secondary()
                                    .with_size(Size::Small)
                                    .label(if active {
                                        "定位终端"
                                    } else {
                                        "恢复打开"
                                    })
                                    .disabled(
                                        busy || !safe_id
                                            || open.is_none()
                                            || (!active && !resumable),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(entry) = &open {
                                            app.open_or_focus_rail_session(entry, window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("sessions-rename", idx))
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label(if native_rename {
                                        "原生重命名"
                                    } else {
                                        "本地重命名"
                                    })
                                    .disabled(busy || !safe_id || (!native_rename && !claimed))
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.open_rename_modal(rename.clone(), window, cx)
                                    })),
                            )
                            .child(
                                Button::new(("sessions-copy-id", idx))
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label("复制会话 ID")
                                    .disabled(!is_safe_native_session_id(&s.session_id))
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        let short: String = copy_sid.chars().take(8).collect();
                                        app.copy_text_to_clipboard(
                                            copy_sid.clone(),
                                            &format!("会话 ID ({short})"),
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            );
        }
    }
    let mut view = v_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_2()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child("会话中心"),
        )
        .children(
            (!state.deleting.is_empty())
                .then(|| div().text_sm().child("正在删除已确认的原生会话…")),
        );
    if !confirming {
        let mut filters = h_flex().gap_1().flex_wrap().child(
            Button::new("sessions-provider-all")
                .ghost()
                .selected(state.provider.is_none())
                .label("全部 Agent")
                .on_click(cx.listener(|app, _, _, cx| {
                    app.sessions_center.provider = None;
                    app.sessions_center.page = 0;
                    cx.notify();
                })),
        );
        for (idx, (id, name)) in providers.into_iter().enumerate() {
            filters = filters.child(
                Button::new(("sessions-provider", idx))
                    .ghost()
                    .selected(state.provider.as_ref() == Some(&id))
                    .label(name)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.sessions_center.provider = Some(id.clone());
                        app.sessions_center.page = 0;
                        cx.notify();
                    })),
            );
        }
        view = view
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("sessions-scope-all")
                            .ghost()
                            .selected(!state.current_only)
                            .label("全部项目")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.sessions_center.current_only = false;
                                app.sessions_center.page = 0;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-scope-current")
                            .ghost()
                            .selected(state.current_only)
                            .label("当前工作区")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.sessions_center.current_only = true;
                                app.sessions_center.page = 0;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-refresh")
                            .secondary()
                            .disabled(busy)
                            .label("重新扫描")
                            .on_click(cx.listener(|app, _, _, cx| app.refresh_sessions_center(cx))),
                    )
                    .children(
                        state
                            .search
                            .as_ref()
                            .map(|i| div().w(px(240.)).child(Input::new(i))),
                    ),
            )
            .child(filters)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(AGE_FILTERS.into_iter().map(|(days, label)| {
                        Button::new(("sessions-age", days as usize))
                            .ghost()
                            .selected(state.age == days)
                            .label(label)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.sessions_center.age = days;
                                app.sessions_center.page = 0;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .text_sm()
                            .child(format!("{total} 条 · 此筛选下勾选 {count} 条")),
                    )
                    .child(
                        Button::new("sessions-delete-selected")
                            .danger()
                            .with_size(Size::Small)
                            .disabled(busy || count == 0)
                            .label("删除所选…")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.sessions_center.confirm = selected.clone();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-clear-selected")
                            .ghost()
                            .with_size(Size::Small)
                            .disabled(state.selected.is_empty())
                            .label("清空勾选")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.sessions_center.cancel_selection();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-prev")
                            .ghost()
                            .with_size(Size::Small)
                            .disabled(page == 0)
                            .label("上一页")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.sessions_center.page = page.saturating_sub(1);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("sessions-next")
                            .ghost()
                            .with_size(Size::Small)
                            .disabled((page + 1) * PAGE_SIZE >= total)
                            .label("下一页")
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.sessions_center.page = page + 1;
                                cx.notify();
                            })),
                    ),
            );
    }
    view.child(list).into_any_element()
}
