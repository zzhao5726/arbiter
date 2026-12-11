use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use arbiter_sync::merge::{ConflictDecision, ConflictId, SyncConflictEntry};
use arbiter_sync::runner::{
    SyncCredentials, SyncRun, SyncSettings, SyncTarget, read_conflict_preview, run_sync,
};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::state::ArbiterApp;

#[derive(Default)]
pub(crate) struct SyncSettingsView {
    config: SyncSettings,
    editor: Option<Entity<TextareaState>>,
    password: Option<Entity<InputState>>,
    backend_secret: Option<Entity<InputState>>,
    session_token: Option<Entity<InputState>>,
    status: Option<String>,
    credentials: Option<Secrets>,
    conflicts: Vec<SyncConflictEntry>,
    busy: bool,
    next_run: Option<Instant>,
    apply_available: bool,
    preview: Option<(ConflictId, usize, String)>,
    preview_visit: u64,
}

impl SyncSettingsView {
    pub(crate) fn release_preview(&mut self) {
        self.preview = None;
        self.preview_visit = self.preview_visit.wrapping_add(1);
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct SecretData {
    password: String,
    backend_secret: String,
    #[serde(default)]
    session_token: String,
    #[serde(default)]
    target: Option<SyncTarget>,
}

impl zeroize::Zeroize for SecretData {
    fn zeroize(&mut self) {
        self.password.zeroize();
        self.backend_secret.zeroize();
        self.session_token.zeroize();
    }
}

type Secrets = Zeroizing<SecretData>;

#[derive(Clone, Copy)]
enum Choice {
    Local,
    Remote(usize),
    Copy(usize),
}

fn schedule(config: &SyncSettings) -> Option<Instant> {
    config
        .interval_minutes
        .filter(|minutes| *minutes > 0)
        .map(|minutes| Instant::now() + Duration::from_secs(minutes.min(525_600) * 60))
}

impl ArbiterApp {
    pub(crate) fn load_sync_schedule(&mut self) {
        match SyncSettings::load(&arbiter_workspace::arbiter_home()) {
            Ok(config) => {
                self.sync_settings.next_run = schedule(&config);
                self.sync_settings.config = config;
            }
            Err(error) => self.sync_settings.status = Some(format!("{error:#}")),
        }
    }

    pub(crate) fn open_sync_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = match serde_json::to_string_pretty(&self.sync_settings.config) {
            Ok(raw) => raw,
            Err(error) => {
                self.sync_settings.status = Some(format!("{error:#}"));
                return;
            }
        };
        self.sync_settings.editor =
            Some(cx.new(|cx| TextareaState::new(window, cx).rows(10).default_value(raw)));
        self.sync_settings.password = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("E2EE 主密码")
        }));
        self.sync_settings.backend_secret = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("WebDAV / S3 后端密钥")
        }));
        self.sync_settings.session_token = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("S3 会话令牌（可选）")
        }));
    }

    fn save_sync_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = &mut self.sync_settings;
        let (Some(editor), Some(password), Some(backend_secret), Some(session_token)) = (
            &view.editor,
            &view.password,
            &view.backend_secret,
            &view.session_token,
        ) else {
            return;
        };
        let raw = editor.read(cx).value();
        let home = arbiter_workspace::arbiter_home();
        let result = (|| -> Result<_> {
            let config: SyncSettings = serde_json::from_str(&raw)?;
            config.validate()?;
            let mut credentials = match view.credentials.clone() {
                Some(credentials) => credentials,
                None if view.config.remember_password && config.remember_password => {
                    load_secrets(&home)?
                }
                None => Secrets::default(),
            };
            if credentials.target != config.target {
                credentials.backend_secret.zeroize();
                credentials.session_token.zeroize();
                credentials.target = config.target.clone();
            }
            let pass = password.read(cx).value();
            let secret = backend_secret.read(cx).value();
            let token = session_token.read(cx).value();
            if !pass.is_empty() {
                credentials.password = pass.to_string();
            }
            if !secret.is_empty() {
                credentials.backend_secret = secret.to_string();
            }
            if !token.is_empty() {
                credentials.session_token = token.to_string();
            }
            if config.remember_password {
                ensure!(
                    !credentials.password.is_empty(),
                    "保存钥匙串凭据时需要主密码"
                );
                store_secrets(&home, &credentials)?;
            } else if view.config.remember_password {
                remove_secrets(&home)?;
            }
            config.save(&home)?;
            Ok((config, credentials))
        })();
        view.status = Some(match result {
            Ok((config, credentials)) => {
                password.update(cx, |input, cx| input.set_value("", window, cx));
                backend_secret.update(cx, |input, cx| input.set_value("", window, cx));
                session_token.update(cx, |input, cx| input.set_value("", window, cx));
                if view.config.target != config.target || view.config.mode != config.mode {
                    view.conflicts.clear();
                    view.apply_available = false;
                    view.preview = None;
                }
                view.credentials = (!credentials.password.is_empty()).then_some(credentials);
                view.next_run = schedule(&config);
                view.config = config;
                "同步设置已保存".into()
            }
            Err(error) => format!("{error:#}"),
        });
        cx.notify();
    }

    pub(crate) fn poll_sync_schedule(&mut self, cx: &mut Context<Self>) {
        if self
            .sync_settings
            .next_run
            .is_some_and(|run| Instant::now() >= run)
        {
            self.perform_sync(None, cx);
        }
    }

    fn perform_sync(&mut self, choice: Option<(ConflictId, Choice)>, cx: &mut Context<Self>) {
        let projects = self.sync_library_projects();
        let view = &mut self.sync_settings;
        if view.busy || view.config.target.is_none() {
            return;
        }
        view.busy = true;
        view.next_run = None;
        let config = view.config.clone();
        let in_memory = view.credentials.clone();
        cx.spawn(async move |app, cx| {
            let result = cx.background_executor().spawn(async move {
                let home = arbiter_workspace::arbiter_home();
                let credentials = match in_memory {
                    Some(value) => value,
                    None if config.remember_password => load_secrets(&home)?,
                    None => anyhow::bail!("请输入主密码后保存设置"),
                };
                let mut decisions = BTreeMap::new();
                if let Some((id, choice)) = choice {
                    let decision = match choice {
                        Choice::Local => ConflictDecision::KeepLocal,
                        Choice::Remote(index) => ConflictDecision::TakeRemote(index),
                        Choice::Copy(index) => ConflictDecision::KeepCopy { remote: index, copy_to: None },
                    };
                    decisions.insert(id, decision);
                }
                let run = run_sync(&home, &config, SyncCredentials {
                    password: &credentials.password,
                    backend_secret: (credentials.target == config.target && !credentials.backend_secret.is_empty()).then_some(credentials.backend_secret.as_str()),
                    session_token: (credentials.target == config.target && !credentials.session_token.is_empty()).then_some(credentials.session_token.as_str()),
                }, &decisions)?;
                let apply = config.auto_apply.then(|| crate::library_view::apply_after_sync(&projects));
                Ok::<_, anyhow::Error>((run, apply))
            }).await;
            let _ = app.update(cx, |app, cx| {
                let view = &mut app.sync_settings;
                view.busy = false;
                view.next_run = schedule(&view.config);
                view.status = Some(match result {
                    Ok((SyncRun { applied, conflicts, skipped_local, .. }, apply)) => {
                        view.conflicts = conflicts;
                        view.preview = None;
                        view.apply_available = !matches!(apply, Some(Ok(())));
                        let detail = match apply {
                            Some(Ok(())) => " · 资源库已应用".to_owned(),
                            Some(Err(error)) => format!(" · 资源库应用待处理：{error:#}"),
                            None => String::new(),
                        };
                        format!("已写入 {applied} 项本地变更 · {} 项冲突 · 跳过 {skipped_local} 项本机内容{detail}", view.conflicts.len())
                    }
                    Err(error) => format!("{error:#}"),
                });
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn preview_sync_conflict(
        &mut self,
        entry: SyncConflictEntry,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let settings = &mut self.sync_settings;
        if settings.busy {
            return;
        }
        settings.busy = true;
        let preview_visit = settings.preview_visit;
        let config = settings.config.clone();
        let in_memory = settings.credentials.clone();
        let id = entry.id;
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let home = arbiter_workspace::arbiter_home();
                    let credentials = match in_memory {
                        Some(secrets) => secrets,
                        None if config.remember_password => load_secrets(&home)?,
                        None => anyhow::bail!("请输入主密码后保存设置"),
                    };
                    let (local, remote) = read_conflict_preview(
                        &home,
                        &config,
                        SyncCredentials {
                            password: &credentials.password,
                            backend_secret: None,
                            session_token: None,
                        },
                        &entry,
                        index,
                    )?;
                    let diff = similar::TextDiff::from_lines(
                        local.as_deref().unwrap_or_default(),
                        remote.as_deref().unwrap_or_default(),
                    );
                    Ok::<_, anyhow::Error>(diff.unified_diff().header("本地", "远端").to_string())
                })
                .await;
            let _ = app.update(cx, |app, cx| {
                let view = &mut app.sync_settings;
                view.busy = false;
                if view.preview_visit == preview_visit {
                    match result {
                        Ok(diff) => view.preview = Some((id, index, diff)),
                        Err(error) => view.status = Some(format!("{error:#}")),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sync_library_projects(&self) -> Vec<std::path::PathBuf> {
        self.store
            .lock()
            .map(|store| {
                store
                    .registry
                    .projects
                    .iter()
                    .map(|project| project.root_path.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn apply_synced_library(&mut self, cx: &mut Context<Self>) {
        if self.sync_settings.busy {
            return;
        }
        self.sync_settings.busy = true;
        let projects = self.sync_library_projects();
        cx.spawn(async move |app, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::library_view::apply_after_sync(&projects) })
                .await;
            let _ = app.update(cx, |app, cx| {
                app.sync_settings.busy = false;
                app.sync_settings.apply_available = result.is_err();
                app.sync_settings.status = Some(
                    result.map_or_else(|error| format!("{error:#}"), |_| "资源库已应用".into()),
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(target_os = "macos")]
fn credential_account(home: &Path) -> String {
    home.to_string_lossy().into_owned()
}

#[cfg(target_os = "macos")]
const SERVICE: &str = "Arbiter Sync";

fn store_secrets(home: &Path, secrets: &SecretData) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let value = Zeroizing::new(serde_json::to_vec(secrets)?);
        security_framework::passwords::set_generic_password(
            SERVICE,
            &credential_account(home),
            &value,
        )
        .context("写入系统钥匙串失败")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (home, secrets);
        anyhow::bail!("当前平台未接入系统钥匙串")
    }
}

fn load_secrets(home: &Path) -> Result<Secrets> {
    #[cfg(target_os = "macos")]
    {
        let bytes = Zeroizing::new(
            security_framework::passwords::get_generic_password(SERVICE, &credential_account(home))
                .context("读取系统钥匙串失败")?,
        );
        Ok(Zeroizing::new(serde_json::from_slice(&bytes)?))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = home;
        anyhow::bail!("当前平台未接入系统钥匙串")
    }
}

fn remove_secrets(home: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        const ITEM_NOT_FOUND: i32 = -25300;
        match security_framework::passwords::delete_generic_password(
            SERVICE,
            &credential_account(home),
        ) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(()),
            Err(error) => Err(error).context("删除系统钥匙串凭据失败"),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = home;
        anyhow::bail!("当前平台未接入系统钥匙串")
    }
}

pub(crate) fn render(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Div {
    let view = &app.sync_settings;
    let theme = cx.theme().clone();
    let mut panel = v_flex().gap_3().child(
        div()
            .text_sm()
            .child("加密同步后端支持 Git、WebDAV、S3、本地归档。"),
    );
    if let Some(editor) = &view.editor {
        panel = panel
            .child(h_flex().gap_2().flex_wrap().children([
                ("本地归档", r#"{"type":"local_archive","path":"/path/to/archive.arbiter"}"#),
                ("Git", r#"{"type":"git","remote":"","branch":"arbiter-sync"}"#),
                ("WebDAV", r#"{"type":"web_dav","collection":"","username":null}"#),
                ("S3", r#"{"type":"s3","endpoint":"","bucket":"","prefix":"","region":"","access_key_id":""}"#),
            ].into_iter().enumerate().map(|(index, (label, raw))| {
                let editor = editor.clone();
                Button::new(("sync-backend", index)).ghost().with_size(Size::Small).label(label)
                    .on_click(cx.listener(move |app, _, window, cx| {
                        let mut config = app.sync_settings.config.clone();
                        match serde_json::from_str(raw) {
                            Ok(target) => {
                                config.target = Some(target);
                                if let Ok(value) = serde_json::to_string_pretty(&config) {
                                    editor.update(cx, |editor, cx| editor.set_value(value, window, cx));
                                }
                            }
                            Err(error) => app.set_notice(true, format!("{error:#}"), cx),
                        }
                    }))
            })))
            .child(Textarea::new(editor));
    }
    if let (Some(password), Some(secret), Some(token)) =
        (&view.password, &view.backend_secret, &view.session_token)
    {
        panel = panel.child(
            h_flex()
                .gap_2()
                .child(Input::new(password))
                .child(Input::new(secret))
                .child(Input::new(token)),
        );
    }
    panel = panel.child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new("sync-settings-save")
                    .secondary()
                    .with_size(Size::Small)
                    .label("保存设置与密码")
                    .disabled(view.busy)
                    .on_click(cx.listener(|app, _, window, cx| app.save_sync_settings(window, cx))),
            )
            .child(
                Button::new("sync-now")
                    .primary()
                    .with_size(Size::Small)
                    .label(if view.busy {
                        "同步中…"
                    } else {
                        "立即同步"
                    })
                    .disabled(view.busy || view.config.target.is_none())
                    .on_click(cx.listener(|app, _, _, cx| app.perform_sync(None, cx))),
            )
            .children(view.apply_available.then(|| {
                Button::new("sync-library")
                    .secondary()
                    .with_size(Size::Small)
                    .label("应用同步后的资源库")
                    .disabled(view.busy)
                    .on_click(cx.listener(|app, _, _, cx| app.apply_synced_library(cx)))
            })),
    );
    if let Some(status) = &view.status {
        panel = panel.child(div().text_sm().child(status.clone()));
    }
    for (i, conflict) in view.conflicts.iter().enumerate() {
        let id = conflict.id;
        let mut card = v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_sm()
                    .child(format!("{} · {:?}", conflict.key, conflict.reason)),
            )
            .child(
                Button::new(("sync-keep", i))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label("保留本地")
                    .disabled(view.busy)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.perform_sync(Some((id, Choice::Local)), cx)
                    })),
            );
        for (j, diff) in conflict.diffs.iter().enumerate() {
            let row_id = i * 4096 + j;
            let entry = conflict.clone();
            card = card.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(div().text_xs().child(format!(
                        "候选 {} · 本地 {} 行变更 · 远端 {} 行变更{}",
                        j + 1,
                        diff.local_changed_lines,
                        diff.remote_changed_lines,
                        if diff.remote_present {
                            ""
                        } else {
                            "（删除）"
                        }
                    )))
                    .child(
                        Button::new(("sync-view-diff", row_id))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("查看 Diff")
                            .disabled(view.busy)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.preview_sync_conflict(entry.clone(), j, cx)
                            })),
                    )
                    .child(
                        Button::new(("sync-use-remote", row_id))
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("采用远端")
                            .disabled(view.busy)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.perform_sync(Some((id, Choice::Remote(j))), cx)
                            })),
                    )
                    .children(conflict.allows_copy().then(|| {
                        Button::new(("sync-use-copy", row_id))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("保留加密副本")
                            .disabled(view.busy)
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.perform_sync(Some((id, Choice::Copy(j))), cx)
                            }))
                    })),
            );
            if let Some((preview_id, candidate, content)) = &view.preview
                && *preview_id == id
                && *candidate == j
            {
                card = card.child(
                    div()
                        .id(("sync-diff-content", row_id))
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .child(content.clone()),
                );
            }
        }
        panel = panel.child(card);
    }
    panel
}
