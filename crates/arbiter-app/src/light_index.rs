use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arbiter_index::{LspLangId, ProjectBaseIndex, WorktreeOverlayIndex};
use arbiter_workspace::{ProjectId, WorkspaceId};
use gpui_kit::*;

use crate::state::{ArbiterApp, MainTab, OpenFileKind};

const LSP_READY_UNLOAD_QUIET_SECS: u64 = 30;
const MIN_IDLE_TIMEOUT_SECS: u64 = 30;

impl ArbiterApp {
    /// 记录本地轻索引最近一次实际使用时间，用于空闲与 LSP 接管自动卸载判定。
    pub fn touch_light_index(&mut self) {
        self.light_index_last_used_at = Some(Instant::now());
    }

    /// 判断当前活跃上下文是否需要加载或保留本地轻索引。
    pub fn needs_light_index_for_active_context(&self) -> bool {
        if self.inline_peek.is_some() || self.symbol_search.is_some() || self.usages_loading {
            return true;
        }

        let roots = self.all_workspace_roots_for_lsp();
        let current_file_has_ready_lsp = self.current_file.as_deref().is_some_and(|cf| {
            LspLangId::from_path(cf).is_some()
                && self.lsp.ready_client_for_file(cf, &roots).is_some()
        });

        if self.show_global_search
            && (self.lsp.ready_clients().is_empty() || !current_file_has_ready_lsp)
        {
            return true;
        }

        if !matches!(self.active_tab, MainTab::Code) {
            return false;
        }

        if self.current_file.is_none() || self.current_virtual_uri.is_some() {
            return false;
        }

        !current_file_has_ready_lsp
    }

    /// 仅在当前上下文确实需要轻索引兜底时才按需触发加载。
    pub fn ensure_active_index_loaded_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.needs_light_index_for_active_context() {
            self.ensure_active_index_loaded(cx);
        }
    }

    /// 驱逐非活跃项目/工作区索引缓存，并按需加载当前活跃项。
    pub fn ensure_active_index_loaded(&mut self, cx: &mut Context<Self>) {
        let pid = self.active_project_id;
        let wid = self.active_workspace_id;
        self.base_indexes.retain(|&k, _| Some(k) == pid);
        self.overlay_indexes.retain(|&k, _| Some(k) == wid);
        self.touch_light_index();
        if let Some(p) = pid {
            self.ensure_project_indexed(p, cx);
        }
        if let Some(w) = wid {
            self.rebuild_overlay_for_workspace(w, cx);
        }
    }

    /// 在外部 LSP 已接管或轻索引长期闲置时释放内存缓存（保留磁盘持久化缓存）。
    pub fn maybe_unload_light_indexes(&mut self, cx: &mut Context<Self>) {
        if self.base_indexes.is_empty() && self.overlay_indexes.is_empty() {
            return;
        }
        if !self.indexing_projects.is_empty()
            || self.show_global_search
            || self.symbol_search.is_some()
        {
            return;
        }

        let unload_when_lsp_ready = self
            .multi_lsp_config
            .global
            .unload_light_index_when_lsp_ready;
        let idle_timeout_secs = self
            .multi_lsp_config
            .global
            .light_index_idle_timeout_secs
            .max(MIN_IDLE_TIMEOUT_SECS);

        let unload_for_idle = self
            .light_index_last_used_at
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(idle_timeout_secs));

        let unload_for_lsp_ready = if !unload_for_idle
            && unload_when_lsp_ready
            && self
                .light_index_last_used_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(LSP_READY_UNLOAD_QUIET_SECS))
        {
            let roots = self.all_workspace_roots_for_lsp();
            let mut has_local_source_tab = false;
            let mut all_ready = true;
            for tab in &self.open_files {
                if tab.kind == OpenFileKind::Text
                    && tab.virtual_uri.is_none()
                    && LspLangId::from_path(&tab.path).is_some()
                {
                    has_local_source_tab = true;
                    if self.lsp.ready_client_for_file(&tab.path, &roots).is_none() {
                        all_ready = false;
                        break;
                    }
                }
            }
            has_local_source_tab && all_ready
        } else {
            false
        };

        if unload_for_lsp_ready || unload_for_idle {
            self.base_indexes.clear();
            self.overlay_indexes.clear();
            self.indexing_projects.clear();
            self.light_index_gen = self.light_index_gen.wrapping_add(1);
            self.light_index_last_used_at = None;
            cx.notify();
        }
    }

    /// 保存文件后通知 LSP `didSave`，并在轻索引已加载时非阻塞地于后台增量更新索引。
    pub fn incremental_update_indexed_file(
        &mut self,
        path: &Path,
        content: &str,
        cx: &mut Context<Self>,
    ) {
        if self.current_virtual_uri.is_some() && self.current_file.as_deref() == Some(path) {
            return;
        }

        let roots = self.all_workspace_roots_for_lsp();
        if let Some(client) = self.lsp.active_client_for_file(path, &roots) {
            let _ = client.did_save(path, Some(content));
        }

        let (Some(pid), Some(wid)) = (self.active_project_id, self.active_workspace_id) else {
            return;
        };

        enum LightIndexUpdateTarget {
            Overlay(WorkspaceId, Arc<WorktreeOverlayIndex>),
            Base(ProjectId, Arc<ProjectBaseIndex>),
        }

        let is_wt = self.active_workspace().is_some_and(|w| w.is_worktree());
        let target = if is_wt {
            let Some(existing) = self.overlay_indexes.get(&wid).cloned() else {
                return;
            };
            LightIndexUpdateTarget::Overlay(wid, existing)
        } else {
            let Some(existing) = self.base_indexes.get(&pid).cloned() else {
                return;
            };
            LightIndexUpdateTarget::Base(pid, existing)
        };

        let index_gen = self.light_index_gen;
        let abs_path = path.to_path_buf();
        let (repo_id, rel_str) = self.workspace_relative_path(path);
        let rel_path = PathBuf::from(&rel_str);
        let owned_content = content.to_string();

        cx.spawn(async move |this, cx| {
            let bg_abs_path = abs_path.clone();
            let updated = cx
                .background_executor()
                .spawn(async move {
                    match target {
                        LightIndexUpdateTarget::Overlay(wid, existing) => {
                            let mut next = (*existing).clone();
                            next.update_file(&bg_abs_path, &rel_path, &repo_id, &owned_content);
                            LightIndexUpdateTarget::Overlay(wid, Arc::new(next))
                        }
                        LightIndexUpdateTarget::Base(pid, existing) => {
                            let mut next = (*existing).clone();
                            next.update_file(&bg_abs_path, &rel_path, &repo_id, &owned_content);
                            LightIndexUpdateTarget::Base(pid, Arc::new(next))
                        }
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.light_index_gen != index_gen {
                    return;
                }
                let replaced = match updated {
                    LightIndexUpdateTarget::Overlay(wid, next_arc) => {
                        if app.overlay_indexes.contains_key(&wid) {
                            app.overlay_indexes.insert(wid, next_arc);
                            true
                        } else {
                            false
                        }
                    }
                    LightIndexUpdateTarget::Base(pid, next_arc) => {
                        if app.base_indexes.contains_key(&pid) {
                            app.base_indexes.insert(pid, next_arc);
                            true
                        } else {
                            false
                        }
                    }
                };
                if !replaced {
                    return;
                }
                app.touch_light_index();
                if app.current_file.as_deref() == Some(abs_path.as_path()) {
                    app.refresh_active_file_hierarchy_marks(cx);
                }
                if app.show_global_search {
                    app.run_global_search(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
