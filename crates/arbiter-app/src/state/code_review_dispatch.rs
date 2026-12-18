use super::*;
use arbiter_swarm::flow::{persisted_review_authors, review_phase_tag_compatible};
use arbiter_swarm::{ReviewBatchTaskSnapshot, ReviewDispatchState};

const NO_AUTHOR_REVIEW_NOTE: &str =
    "缺少执行作者记录，无法自动校验防自审，请在看板人工指定审查终端或人工拍板";

/// 自动复用审查终端与生效路由目标（provider_id + 期望模型）及 Review 阶段标签的匹配判定。
fn review_terminal_matches_target(
    target: &(String, Option<String>),
    provider_id: &str,
    model: Option<&str>,
    phase_tag: Option<&str>,
    change_key: &str,
) -> bool {
    if provider_id.trim() != target.0 {
        return false;
    }
    let terminal_model = model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    terminal_model == target.1 && review_phase_tag_compatible(phase_tag, change_key)
}

pub(crate) fn is_reviewable_code_review_task(task: &FlowTask) -> bool {
    task.status == SwarmTaskStatus::Review && !is_manual_acceptance_task(task) && !task.escalated
}

pub(crate) fn is_undelivered_code_review_task(task: &FlowTask) -> bool {
    is_reviewable_code_review_task(task)
        && !task.review_delivered
        && matches!(
            task.review_dispatch_state,
            ReviewDispatchState::Idle | ReviewDispatchState::Failed
        )
}

fn is_batch_merge_eligible_task(task: &FlowTask) -> bool {
    is_reviewable_code_review_task(task)
        && !task.review_delivered
        && !matches!(
            task.review_dispatch_state,
            ReviewDispatchState::InFlight | ReviewDispatchState::Delivered
        )
}

fn normalized_batch_id(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn manual_dispatch_batch_key(task: &FlowTask) -> Option<String> {
    normalized_batch_id(task.active_batch_id.as_deref()).or_else(|| {
        (task.review_dispatch_state == ReviewDispatchState::Queued)
            .then(|| normalized_batch_id(task.review_batch_id.as_deref()))
            .flatten()
    })
}

fn review_batch_task_snapshot(task: &FlowTask) -> ReviewBatchTaskSnapshot {
    ReviewBatchTaskSnapshot {
        task_key: task.key.clone(),
        revision: task.revision,
        review_rounds: task.review_rounds,
        review_dispatch_state: task.review_dispatch_state,
        active_batch_id: task.active_batch_id.clone(),
        review_batch_id: task.review_batch_id.clone(),
    }
}

fn short_review_batch_id(batch_id: &str) -> &str {
    let trimmed = batch_id.trim();
    if trimmed.len() <= 8 {
        trimmed
    } else {
        &trimmed[..8]
    }
}

fn format_batch_flush_reason(reason: PendingReviewBatchFlushReason) -> &'static str {
    match reason {
        PendingReviewBatchFlushReason::BatchCompleted => "同批任务已全部收口",
        PendingReviewBatchFlushReason::AllImplementersIdleTimeout => "执行者全部空闲超限兜底",
        PendingReviewBatchFlushReason::MaxWaitTimeout => "批次总等待超时兜底",
    }
}

fn format_task_keys_label(keys: &[String]) -> String {
    keys.iter()
        .map(|k| format!("#{k}"))
        .collect::<Vec<_>>()
        .join("、")
}

fn build_code_review_dispatch_message(task: &FlowTask, config: &WorkspaceFlowConfig) -> String {
    let spec_hint = match (config.spec_root.as_ref(), config.active_change.as_deref()) {
        (Some(root), Some(change)) if config.mode != FlowMode::Scratch => format!(
            "\n参考规范: `{}`",
            root.join("openspec").join("changes").join(change).display()
        ),
        _ => String::new(),
    };
    let note = if task.note.trim().is_empty() {
        "已完成实现"
    } else {
        task.note.trim()
    };
    format!(
        "[Spec 任务待审查 · #{}] {}\n提交说明: {note}{spec_hint}\n请审阅改动：\n- 通过: `arbiter-ctl spec approve {} \"审查通过说明\"`\n- 打回: `arbiter-ctl spec reject {} \"具体修改意见\" [--finding file:line:msg]`\n（单任务独立审查；若处理合并批次审查包，请优先使用 `arbiter-ctl spec review-batch --batch <review_batch_id>` 统一裁决，或按需附带 `--review-batch-id` 逐条兼容处理）{CODE_REVIEW_SCOPE_GUARD}",
        task.key, task.title, task.key, task.key
    )
}

impl ArbiterApp {
    fn set_code_review_session_title(
        &mut self,
        ws_id: WorkspaceId,
        config: &WorkspaceFlowConfig,
        change_key: &str,
        agent: &str,
    ) {
        let title = self.resolve_change_display_title(
            config.spec_root.as_deref(),
            config.active_change.as_deref().unwrap_or(change_key),
        );
        self.dispatch_stage_auto_title(ws_id, agent, "代码审查", &title);
    }

    fn spawn_fresh_code_review_terminal_silent(
        &mut self,
        ws_id: WorkspaceId,
        change_key: &str,
        tasks: &[FlowTask],
        cx: &mut Context<Self>,
    ) -> Result<StageTerminalResolution, String> {
        let ws_routes = self.hub.workspace_flow_config(ws_id).stage_agent_routes;
        let active_slot = ws_routes
            .as_ref()
            .map(|r| r.slot(StageSlot::Review))
            .unwrap_or_else(|| self.global_stage_routes.slot(StageSlot::Review));
        let ai_providers: Vec<CliProvider> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        let provider_id = active_slot
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty() && ai_providers.iter().any(|p| p.id == *id))
            .or_else(|| {
                let sel = self.selected_provider_id.trim();
                (!sel.is_empty() && ai_providers.iter().any(|p| p.id == sel)).then_some(sel)
            })
            .or_else(|| ai_providers.first().map(|p| p.id.as_str()))
            .ok_or_else(|| "当前没有可用的 AI CLI Provider，请先在设置中配置".to_string())?
            .to_string();
        let override_new = StageDispatchOverride::TempProvider {
            provider_id,
            model: active_slot.model.clone(),
            effort: active_slot.effort.clone(),
        };
        let review_guard = self.review_author_guard_for_tasks(ws_id, tasks);
        self.resolve_stage_dispatch_terminal_inner(
            ws_id,
            StageSlot::Review,
            Some(&override_new),
            true,
            Some(code_review_phase_tag(change_key)),
            None,
            Some(&review_guard),
            None,
            cx,
        )
    }

    /// 解析 Review 阶段路由的生效目标（与 state.rs resolve_stage_dispatch_pure_excluding 口径一致）：
    /// `session_policy` 必须为 `ReusePhase`；`provider_id` 为空跟随首选 Agent（selected_provider_id，否则首个可用 AI CLI）；
    /// `model` 显式非空且 provider 支持 model flag 时取显式值，否则取本机默认模型。
    fn effective_review_route_target(
        &self,
        ws_id: WorkspaceId,
    ) -> Option<(String, Option<String>)> {
        let route = self
            .hub
            .effective_stage_agent_routes(ws_id)
            .slot(StageSlot::Review)
            .clone();
        if route.session_policy != StageSessionPolicy::ReusePhase {
            return None;
        }
        let ai_providers: Vec<CliProvider> = self
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        let provider = route
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|pid| ai_providers.iter().find(|p| p.id == pid).cloned())
            .or_else(|| {
                let sel = self.selected_provider_id.trim();
                ai_providers.iter().find(|p| p.id == sel).cloned()
            })
            .or_else(|| ai_providers.first().cloned())?;
        let explicit_model = if provider_supports_model_flag(&provider) {
            route
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        let expected_model = explicit_model.or_else(|| detect_native_default_model(&provider.id));
        Some((provider.id.clone(), expected_model))
    }

    /// 严格互审自动选人：仅以持久化双作者集合 `{assignee, review_submitter}` 为排除集，
    /// 从在线、带终端令牌、符合当前 Review 阶段路由（provider/model/session_policy/phase_tag）
    /// 的非 shell AI 终端中挑选最近活跃者；不得把待核验审批人放入排除集。
    fn select_non_author_review_agent(
        &self,
        ws_id: WorkspaceId,
        authors: &HashSet<String>,
        change_key: &str,
    ) -> Option<String> {
        let Some(route_target) = self.effective_review_route_target(ws_id) else {
            return None;
        };
        let terminals = self.hub.workspace_terminals(ws_id);
        terminals
            .iter()
            .enumerate()
            .filter(|(_, term)| {
                term.is_alive()
                    && term.provider_id != "shell"
                    && term.has_caller_token()
                    && !is_human_actor(&term.agent_name)
                    && !authors.contains(term.agent_name.trim().trim_start_matches('@'))
                    && review_terminal_matches_target(
                        &route_target,
                        &term.provider_id,
                        term.model.as_deref(),
                        term.phase_tag().as_deref(),
                        change_key,
                    )
            })
            .max_by_key(|(idx, term)| (term.last_output_at(), *idx))
            .map(|(_, term)| term.agent_name.trim().trim_start_matches('@').to_string())
    }

    fn count_compatible_review_tasks(agent_clean: &str, tasks: &[FlowTask]) -> usize {
        tasks
            .iter()
            .filter(|t| {
                let task_authors = persisted_review_authors(t);
                !task_authors.is_empty() && !task_authors.contains(agent_clean)
            })
            .count()
    }

    /// 整批无作者并集不冲突的在线终端时，挑选可覆盖最多非自审任务、且符合当前 Review
    /// 阶段路由（provider/model/session_policy/phase_tag）的在线 AI 终端执行按任务拆分投递
    fn select_best_partial_review_agent(
        &self,
        ws_id: WorkspaceId,
        tasks: &[FlowTask],
        change_key: &str,
    ) -> Option<String> {
        let Some(route_target) = self.effective_review_route_target(ws_id) else {
            return None;
        };
        let terminals = self.hub.workspace_terminals(ws_id);
        terminals
            .iter()
            .enumerate()
            .filter_map(|(idx, term)| {
                if !term.is_alive()
                    || term.provider_id == "shell"
                    || !term.has_caller_token()
                    || is_human_actor(&term.agent_name)
                    || !review_terminal_matches_target(
                        &route_target,
                        &term.provider_id,
                        term.model.as_deref(),
                        term.phase_tag().as_deref(),
                        change_key,
                    )
                {
                    return None;
                }
                let name = term.agent_name.trim().trim_start_matches('@').to_string();
                let compatible = Self::count_compatible_review_tasks(&name, tasks);
                (compatible > 0).then_some((compatible, term.last_output_at(), idx, name))
            })
            .max_by_key(|(compatible, last_out, idx, _)| (*compatible, *last_out, *idx))
            .map(|(_, _, _, name)| name)
    }

    /// 仅对仍处于发起时同一非 `InFlight`/`Delivered`/`Failed` 快照的任务落盘 `Failed`，
    /// 防止状态前移或在途派发被延迟错误覆盖。
    fn mark_review_tasks_undelivered_if_active(
        &self,
        ws_id: WorkspaceId,
        change_key: &str,
        tasks: &[FlowTask],
        reason: &str,
    ) -> bool {
        if tasks.is_empty() {
            return false;
        }
        let overlay = self.hub.flow_get_overlay(ws_id);
        let mut changed = false;
        for task in tasks {
            let Some(current) = overlay.tasks.iter().find(|t| t.key == task.key) else {
                continue;
            };
            if !is_reviewable_code_review_task(current)
                || current.review_delivered
                || matches!(
                    current.review_dispatch_state,
                    ReviewDispatchState::InFlight
                        | ReviewDispatchState::Delivered
                        | ReviewDispatchState::Failed
                )
                || current.revision != task.revision
                || current.review_rounds != task.review_rounds
                || current.review_dispatch_state != task.review_dispatch_state
                || current.active_review_dispatch_id != task.active_review_dispatch_id
                || current.review_batch_id != task.review_batch_id
                || current.active_batch_id != task.active_batch_id
            {
                continue;
            }
            if self
                .hub
                .flow_mark_review_undelivered_with_snapshot_for_change(
                    ws_id,
                    change_key,
                    &task.key,
                    task.revision,
                    task.review_rounds,
                    task.review_dispatch_state,
                    task.active_review_dispatch_id.as_deref(),
                    task.review_batch_id.as_deref(),
                    task.active_batch_id.as_deref(),
                    reason,
                )
            {
                changed = true;
            }
        }
        changed
    }

    pub(super) fn process_pending_code_reviews(&mut self, cx: &mut Context<Self>) {
        self.hub.reconcile_pending_review_commits();
        let mut failed_spawns: HashMap<(WorkspaceId, String), String> = HashMap::new();
        let mut any_changed = false;

        // 1. 全程从 FlowRuntimeOverlay 单一事实源按 active_batch_id 推导待汇聚审查批次
        //    （全员收口 0s 立即投递 / 全部执行者空闲 10s / 批次总等待 30s 兜底），
        //    兼容旧版仅写 review_batch_id 的存量 Queued 任务回退。
        let now_ms = arbiter_swarm::now_unix_ms();
        let mut scan_ws_ids = self.all_workspace_ids();
        if let Some(active_ws_id) = self.active_workspace_id
            && !scan_ws_ids.contains(&active_ws_id)
        {
            scan_ws_ids.push(active_ws_id);
        }
        for ws_id in scan_ws_ids {
            let cfg = self.hub.workspace_flow_config(ws_id);
            if !cfg.external_code_review {
                continue;
            }
            let change_key = overlay_storage_key(cfg.active_change.as_deref());
            let overlay = self.hub.flow_get_overlay(ws_id);
            if overlay.tasks.is_empty() {
                continue;
            }
            let batches = self
                .hub
                .flow_collect_review_batches(ws_id, &change_key, now_ms);
            for batch in batches {
                let Some(flush_reason) = batch.flush_reason else {
                    continue;
                };
                let pending_tasks: Vec<FlowTask> = batch
                    .pending_task_keys
                    .iter()
                    .filter_map(|key| {
                        overlay
                            .tasks
                            .iter()
                            .find(|t| {
                                t.key == *key
                                    && is_reviewable_code_review_task(t)
                                    && !t.review_delivered
                                    && t.review_dispatch_state == ReviewDispatchState::Queued
                            })
                            .cloned()
                    })
                    .collect();
                if pending_tasks.is_empty() {
                    continue;
                }
                let mut eligible_tasks = Vec::new();
                for task in pending_tasks {
                    if persisted_review_authors(&task).is_empty() {
                        if self.mark_review_tasks_undelivered_if_active(
                            ws_id,
                            &change_key,
                            std::slice::from_ref(&task),
                            NO_AUTHOR_REVIEW_NOTE,
                        ) {
                            any_changed = true;
                        }
                    } else {
                        eligible_tasks.push(task);
                    }
                }
                if eligible_tasks.is_empty() {
                    continue;
                }
                let eligible_snapshots: Vec<ReviewBatchTaskSnapshot> = eligible_tasks
                    .iter()
                    .map(review_batch_task_snapshot)
                    .collect();
                let authors: HashSet<String> = eligible_tasks
                    .iter()
                    .flat_map(persisted_review_authors)
                    .collect();
                let existing_rev =
                    self.select_non_author_review_agent(ws_id, &authors, &change_key);
                let mut spawn_err: Option<String> = None;
                let mut target_opt = if let Some(agent) = existing_rev {
                    Some((agent, false))
                } else if let Some(prev_err) = failed_spawns.get(&(ws_id, change_key.clone())) {
                    spawn_err = Some(prev_err.clone());
                    None
                } else {
                    let review_guard = self.review_author_guard_for_tasks(ws_id, &eligible_tasks);
                    match self.resolve_stage_dispatch_terminal_silent_with_guard(
                        ws_id,
                        StageSlot::Review,
                        code_review_phase_tag(&change_key),
                        &review_guard,
                        cx,
                    ) {
                        Ok(res) => Some((res.agent_name, res.newly_spawned)),
                        Err(err_msg) => {
                            failed_spawns.insert((ws_id, change_key.clone()), err_msg.clone());
                            spawn_err = Some(err_msg);
                            None
                        }
                    }
                };
                let needs_partial_fallback = match target_opt.as_ref() {
                    None => true,
                    Some((agent, _)) => {
                        let agent_clean = agent.trim().trim_start_matches('@');
                        authors.contains(agent_clean)
                            && Self::count_compatible_review_tasks(agent_clean, &eligible_tasks)
                                == 0
                    }
                };
                if needs_partial_fallback
                    && let Some(partial_agent) =
                        self.select_best_partial_review_agent(ws_id, &eligible_tasks, &change_key)
                {
                    target_opt = Some((partial_agent, false));
                }

                match target_opt {
                    Some((agent, newly_spawned)) => {
                        let agent_clean = agent.trim().trim_start_matches('@');
                        if Self::count_compatible_review_tasks(agent_clean, &eligible_tasks) == 0 {
                            let reason = format!(
                                "目标审查终端 @{agent_clean} 属于待审任务作者集合（assignee/review_submitter），严格互审禁止作者自审"
                            );
                            eprintln!(
                                "[arbiter-app] 批次 {}（{}）拒绝自动投递: {reason}",
                                short_review_batch_id(&batch.batch_id),
                                format_batch_flush_reason(flush_reason)
                            );
                            if self.mark_review_tasks_undelivered_if_active(
                                ws_id,
                                &change_key,
                                &eligible_tasks,
                                &reason,
                            ) {
                                any_changed = true;
                            }
                            continue;
                        }
                        if newly_spawned {
                            self.set_code_review_session_title(ws_id, &cfg, &change_key, &agent);
                        }
                        match self
                            .hub
                            .flow_deliver_code_review_batch_with_snapshots_for_change(
                                ws_id,
                                &change_key,
                                &agent,
                                "system",
                                &eligible_snapshots,
                                Some(&batch.batch_id),
                                false,
                                true,
                            ) {
                            Ok(outcome) => {
                                if !outcome.delivered_task_keys.is_empty()
                                    || !outcome.skipped_conflict_task_keys.is_empty()
                                    || !outcome.skipped_ineligible_task_keys.is_empty()
                                    || outcome.deferred_commit_retry
                                    || newly_spawned
                                {
                                    any_changed = true;
                                }
                                if !outcome.skipped_conflict_task_keys.is_empty() {
                                    eprintln!(
                                        "[arbiter-app] 批次 {}（{}）拆出与 @{agent} 执行者冲突的任务: {}",
                                        short_review_batch_id(&batch.batch_id),
                                        format_batch_flush_reason(flush_reason),
                                        outcome.skipped_conflict_task_keys.join(", ")
                                    );
                                }
                                if !outcome.skipped_ineligible_task_keys.is_empty() {
                                    eprintln!(
                                        "[arbiter-app] 批次 {}（{}）跳过状态变更或同步隔离任务: {}",
                                        short_review_batch_id(&batch.batch_id),
                                        format_batch_flush_reason(flush_reason),
                                        outcome.skipped_ineligible_task_keys.join(", ")
                                    );
                                }
                                if outcome.deferred_commit_retry {
                                    eprintln!(
                                        "[arbiter-app] 批次 {}（{}）已入 @{agent} 收件箱并保留 InFlight 等待补写 Delivered",
                                        short_review_batch_id(&batch.batch_id),
                                        format_batch_flush_reason(flush_reason)
                                    );
                                }
                            }
                            Err(err) => {
                                let reason = format!(
                                    "批次自动放行（{}）投递代码审查失败: {err:#}",
                                    format_batch_flush_reason(flush_reason)
                                );
                                eprintln!("[arbiter-app] {reason}");
                                self.mark_review_tasks_undelivered_if_active(
                                    ws_id,
                                    &change_key,
                                    &eligible_tasks,
                                    &reason,
                                );
                                any_changed = true;
                            }
                        }
                    }
                    None => {
                        let reason = spawn_err.unwrap_or_else(|| {
                            "后台拉起专属代码审查会话失败，请检查模型配置或手动点击「立即合并审查」"
                                .to_string()
                        });
                        eprintln!(
                            "[arbiter-app] 批次 {}（{}）拉起代码审查会话失败: {reason}",
                            short_review_batch_id(&batch.batch_id),
                            format_batch_flush_reason(flush_reason)
                        );
                        self.mark_review_tasks_undelivered_if_active(
                            ws_id,
                            &change_key,
                            &eligible_tasks,
                            &reason,
                        );
                        any_changed = true;
                    }
                }
            }
        }

        // 2. 保留既有单任务零延迟直审队列处理逻辑
        let pending = self.hub.take_pending_code_reviews();
        for req in pending {
            any_changed = true;
            match self.hub.validate_pending_code_review(&req) {
                PendingCodeReviewDecision::Drop => continue,
                PendingCodeReviewDecision::MarkUndelivered { reason } => {
                    self.hub.fail_pending_code_review(&req, &reason);
                    continue;
                }
                PendingCodeReviewDecision::Ready => {}
            }
            let existing_rev = self.hub.resolve_code_review_agent(
                req.workspace_id,
                &req.change_key,
                Some(&req.actor),
            );
            let mut spawn_err: Option<String> = None;
            let target_opt = if let Some(agent) = existing_rev {
                Some((agent, false))
            } else if let Some(prev_err) =
                failed_spawns.get(&(req.workspace_id, req.change_key.clone()))
            {
                spawn_err = Some(prev_err.clone());
                None
            } else {
                let req_tasks: Vec<FlowTask> = self
                    .hub
                    .flow_get_overlay(req.workspace_id)
                    .tasks
                    .into_iter()
                    .filter(|t| t.key == req.task_key)
                    .collect();
                let mut review_guard =
                    self.review_author_guard_for_tasks(req.workspace_id, &req_tasks);
                if review_guard.authors.is_empty() {
                    let actor_clean = req.actor.trim().trim_start_matches('@');
                    if !actor_clean.is_empty() && !is_human_actor(actor_clean) {
                        review_guard.authors.insert(actor_clean.to_string());
                    }
                }
                match self.resolve_stage_dispatch_terminal_silent_with_guard(
                    req.workspace_id,
                    StageSlot::Review,
                    code_review_phase_tag(&req.change_key),
                    &review_guard,
                    cx,
                ) {
                    Ok(res) => Some((res.agent_name, res.newly_spawned)),
                    Err(err_msg) => {
                        failed_spawns
                            .insert((req.workspace_id, req.change_key.clone()), err_msg.clone());
                        spawn_err = Some(err_msg);
                        None
                    }
                }
            };
            match target_opt {
                Some((agent, newly_spawned)) => {
                    if newly_spawned {
                        let cfg = self.hub.workspace_flow_config(req.workspace_id);
                        self.set_code_review_session_title(
                            req.workspace_id,
                            &cfg,
                            &req.change_key,
                            &agent,
                        );
                    }
                    if let Err(err) = self.hub.deliver_pending_code_review(&req, &agent) {
                        self.hub.fail_pending_code_review(&req, &format!("{err:#}"));
                    }
                }
                None => {
                    let reason = spawn_err.unwrap_or_else(|| {
                        "后台拉起专属代码审查会话失败，请检查模型配置或手动派发".to_string()
                    });
                    self.hub.fail_pending_code_review(&req, &reason);
                }
            }
        }
        if any_changed {
            cx.notify();
        }
    }

    pub(crate) fn board_dispatch_code_review(&mut self, task_key: String, cx: &mut Context<Self>) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let config = self.hub.workspace_flow_config(ws_id);
        let change_key = overlay_storage_key(config.active_change.as_deref());
        let tasks = self.active_flow_tasks(ws_id);
        let Some(task) = tasks.into_iter().find(|task| task.key == task_key) else {
            self.set_notice(true, format!("未找到任务 #{task_key}"), cx);
            return;
        };
        if !is_reviewable_code_review_task(&task) {
            self.set_notice(true, "仅待审非人工任务支持派发独立审查", cx);
            return;
        }
        if task.review_dispatch_state == ReviewDispatchState::InFlight {
            self.set_notice(
                false,
                format!(
                    "任务 #{} 已有在途（InFlight）审查派发包，保持原派发不覆盖",
                    task.key
                ),
                cx,
            );
            return;
        }
        let authors = persisted_review_authors(&task);
        if config.external_code_review && authors.is_empty() {
            self.hub
                .flow_mark_review_undelivered_with_snapshot_for_change(
                    ws_id,
                    &change_key,
                    &task_key,
                    task.revision,
                    task.review_rounds,
                    task.review_dispatch_state,
                    task.active_review_dispatch_id.as_deref(),
                    task.review_batch_id.as_deref(),
                    task.active_batch_id.as_deref(),
                    NO_AUTHOR_REVIEW_NOTE,
                );
            self.set_notice(
                true,
                format!(
                    "任务 #{} 缺少执行作者记录，无法自动校验防自审，请在看板人工指定审查终端或人工拍板",
                    task.key
                ),
                cx,
            );
            cx.notify();
            return;
        }
        let explicit_reviewer = task
            .reviewer
            .as_deref()
            .map(str::trim)
            .map(|name| name.trim_start_matches('@').trim())
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let (agent, newly_spawned) = if let Some(reviewer_clean) = explicit_reviewer {
            let terminal = self
                .hub
                .workspace_terminals(ws_id)
                .into_iter()
                .find(|term| {
                    term.agent_name.trim().trim_start_matches('@') == reviewer_clean.as_str()
                });
            let Some(term) = terminal else {
                self.set_notice(
                    true,
                    format!(
                        "任务 #{} 指定的审查终端 @{reviewer_clean} 不在当前工作区终端中，请检查任务属性栏 reviewer 或重新打开该会话",
                        task.key
                    ),
                    cx,
                );
                cx.notify();
                return;
            };
            let unavailable_reason = if !term.is_alive() {
                Some("已退出或不在线")
            } else if term.provider_id == "shell" || is_human_actor(&term.agent_name) {
                Some("不是 AI 终端")
            } else if !term.has_caller_token() {
                Some("缺少终端调用令牌，无法投递审查指令")
            } else {
                None
            };
            if let Some(reason) = unavailable_reason {
                self.set_notice(
                    true,
                    format!(
                        "任务 #{} 指定的审查终端 @{reviewer_clean} 当前不可用（{reason}），请在任务属性栏改派其他在线审查终端或人工处理",
                        task.key
                    ),
                    cx,
                );
                cx.notify();
                return;
            }
            (term.agent_name.clone(), false)
        } else if let Some(existing) =
            self.select_non_author_review_agent(ws_id, &authors, &change_key)
        {
            (existing, false)
        } else {
            let review_guard =
                self.review_author_guard_for_tasks(ws_id, std::slice::from_ref(&task));
            match self.resolve_stage_dispatch_terminal_silent_with_guard(
                ws_id,
                StageSlot::Review,
                code_review_phase_tag(&change_key),
                &review_guard,
                cx,
            ) {
                Ok(res) => (res.agent_name, res.newly_spawned),
                Err(reason) => {
                    let fail_reason = format!("拉起专属代码审查会话失败: {reason}");
                    self.hub
                        .flow_mark_review_undelivered_with_snapshot_for_change(
                            ws_id,
                            &change_key,
                            &task_key,
                            task.revision,
                            task.review_rounds,
                            task.review_dispatch_state,
                            task.active_review_dispatch_id.as_deref(),
                            task.review_batch_id.as_deref(),
                            task.active_batch_id.as_deref(),
                            &fail_reason,
                        );
                    self.set_notice(true, fail_reason, cx);
                    cx.notify();
                    return;
                }
            }
        };
        let agent_clean = agent.trim().trim_start_matches('@').to_string();
        if config.external_code_review && authors.contains(&agent_clean) {
            let reason = format!(
                "目标审查终端 @{agent_clean} 属于任务 #{task_key} 的作者集合（assignee/review_submitter），严格互审禁止作者自审"
            );
            self.hub
                .flow_mark_review_undelivered_with_snapshot_for_change(
                    ws_id,
                    &change_key,
                    &task_key,
                    task.revision,
                    task.review_rounds,
                    task.review_dispatch_state,
                    task.active_review_dispatch_id.as_deref(),
                    task.review_batch_id.as_deref(),
                    task.active_batch_id.as_deref(),
                    &reason,
                );
            self.set_notice(true, reason, cx);
            cx.notify();
            return;
        }
        if newly_spawned {
            self.set_code_review_session_title(ws_id, &config, &change_key, &agent);
        }
        let message = build_code_review_dispatch_message(&task, &config);
        match self.hub.flow_deliver_code_review_for_change(
            ws_id,
            &change_key,
            &task_key,
            &agent,
            "user",
            message,
            Some(task.revision),
            Some(task.review_rounds),
            false,
        ) {
            Ok(true) => self.set_notice(
                false,
                format!("已派发任务 #{} 至独立代码审查会话 @{agent}", task.key),
                cx,
            ),
            Ok(false) => self.set_notice(true, "任务状态已变更，无需重复派发审查", cx),
            Err(err) => {
                let reason = format!("派发独立审查失败: {err:#}");
                self.mark_review_tasks_undelivered_if_active(
                    ws_id,
                    &change_key,
                    std::slice::from_ref(&task),
                    &reason,
                );
                self.set_notice(true, reason, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn board_flush_pending_review_batch(&mut self, cx: &mut Context<Self>) {
        self.board_dispatch_all_pending_code_reviews_ex(true, cx);
    }

    pub(crate) fn board_dispatch_all_pending_code_reviews(&mut self, cx: &mut Context<Self>) {
        self.board_dispatch_all_pending_code_reviews_ex(true, cx);
    }

    pub(crate) fn board_dispatch_all_pending_code_reviews_ex(
        &mut self,
        force_flush: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(ws_id) = self.active_workspace_id else {
            return;
        };
        let config = self.hub.workspace_flow_config(ws_id);
        let change_key = overlay_storage_key(config.active_change.as_deref());
        let all_tasks = self.active_flow_tasks(ws_id);
        let now_ms = arbiter_swarm::now_unix_ms();
        let batches = self
            .hub
            .flow_collect_review_batches(ws_id, &change_key, now_ms);
        let has_pending_batches = !batches.is_empty();

        let mut seen = HashSet::new();
        let mut candidates: Vec<FlowTask> = Vec::new();
        if force_flush {
            for task in &all_tasks {
                if is_batch_merge_eligible_task(task) && seen.insert(task.key.clone()) {
                    candidates.push(task.clone());
                }
            }
        } else {
            for batch in &batches {
                if batch.flush_reason.is_none() {
                    continue;
                }
                for key in &batch.pending_task_keys {
                    if let Some(task) = all_tasks
                        .iter()
                        .find(|t| t.key == *key && is_batch_merge_eligible_task(t))
                        && seen.insert(task.key.clone())
                    {
                        candidates.push(task.clone());
                    }
                }
            }
        }

        if candidates.is_empty() {
            if has_pending_batches && !force_flush {
                self.set_notice(
                    false,
                    "当前待汇聚审查批次尚未收口，请等待或点击「立即合并审查」",
                    cx,
                );
            } else {
                self.set_notice(false, "当前变更没有待投递的代码审查任务", cx);
            }
            cx.notify();
            return;
        }

        // 按 active_batch_id 分组隔离（旧版仅写 review_batch_id 的 Queued 任务兼容回退），
        // 严禁不同批次被手动合并为同一审查包。
        let mut groups: Vec<(Option<String>, Vec<FlowTask>)> = Vec::new();
        for task in candidates {
            let key = manual_dispatch_batch_key(&task);
            if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
                list.push(task);
            } else {
                groups.push((key, vec![task]));
            }
        }

        struct GroupDispatchReport {
            batch_label: Option<String>,
            agent: Option<String>,
            delivered: Vec<String>,
            deferred_commit_retry: bool,
            conflicts: Vec<String>,
            skipped_ineligible: Vec<String>,
            no_author: Vec<String>,
            error: Option<String>,
        }

        let mut group_reports: Vec<GroupDispatchReport> = Vec::new();
        let mut single_outcome: Option<(String, BatchReviewDeliverOutcome)> = None;
        let single_group = groups.len() == 1;

        for (group_batch_id, group_tasks) in &groups {
            let mut eligible_tasks = Vec::new();
            let mut group_no_author = Vec::new();
            for task in group_tasks {
                if config.external_code_review && persisted_review_authors(task).is_empty() {
                    group_no_author.push(task.key.clone());
                    self.mark_review_tasks_undelivered_if_active(
                        ws_id,
                        &change_key,
                        std::slice::from_ref(task),
                        NO_AUTHOR_REVIEW_NOTE,
                    );
                } else {
                    eligible_tasks.push(task.clone());
                }
            }
            let group_label = group_batch_id
                .as_deref()
                .map(|b| short_review_batch_id(b).to_string());
            if eligible_tasks.is_empty() {
                group_reports.push(GroupDispatchReport {
                    batch_label: group_label,
                    agent: None,
                    delivered: Vec::new(),
                    deferred_commit_retry: false,
                    conflicts: Vec::new(),
                    skipped_ineligible: Vec::new(),
                    no_author: group_no_author,
                    error: None,
                });
                continue;
            }
            let keys: Vec<String> = eligible_tasks.iter().map(|t| t.key.clone()).collect();
            let eligible_snapshots: Vec<ReviewBatchTaskSnapshot> = eligible_tasks
                .iter()
                .map(review_batch_task_snapshot)
                .collect();
            let authors: HashSet<String> = eligible_tasks
                .iter()
                .flat_map(persisted_review_authors)
                .collect();
            let mut spawn_err: Option<String> = None;
            let mut resolved = if let Some(existing) =
                self.select_non_author_review_agent(ws_id, &authors, &change_key)
            {
                Some((existing, false))
            } else {
                match self.spawn_fresh_code_review_terminal_silent(
                    ws_id,
                    &change_key,
                    &eligible_tasks,
                    cx,
                ) {
                    Ok(res) => Some((res.agent_name, res.newly_spawned)),
                    Err(reason) => {
                        spawn_err = Some(reason);
                        None
                    }
                }
            };
            let needs_partial_fallback = config.external_code_review
                && match resolved.as_ref() {
                    None => true,
                    Some((agent, _)) => {
                        let agent_clean = agent.trim().trim_start_matches('@');
                        authors.contains(agent_clean)
                            && Self::count_compatible_review_tasks(agent_clean, &eligible_tasks)
                                == 0
                    }
                };
            if needs_partial_fallback
                && let Some(partial_agent) =
                    self.select_best_partial_review_agent(ws_id, &eligible_tasks, &change_key)
            {
                resolved = Some((partial_agent, false));
            }
            let Some((agent, newly_spawned)) = resolved else {
                let reason = spawn_err.unwrap_or_else(|| "无可用独立代码审查终端".to_string());
                let fail_reason = format!("拉起专属代码审查会话失败: {reason}");
                self.mark_review_tasks_undelivered_if_active(
                    ws_id,
                    &change_key,
                    &eligible_tasks,
                    &fail_reason,
                );
                group_reports.push(GroupDispatchReport {
                    batch_label: group_label,
                    agent: None,
                    delivered: Vec::new(),
                    deferred_commit_retry: false,
                    conflicts: Vec::new(),
                    skipped_ineligible: Vec::new(),
                    no_author: group_no_author,
                    error: Some(format!(
                        "待审任务 {} 新建专属审查会话失败（{reason}），请另行指派审查终端",
                        format_task_keys_label(&keys)
                    )),
                });
                continue;
            };
            let agent_clean = agent.trim().trim_start_matches('@').to_string();
            if config.external_code_review
                && Self::count_compatible_review_tasks(&agent_clean, &eligible_tasks) == 0
            {
                group_reports.push(GroupDispatchReport {
                    batch_label: group_label,
                    agent: Some(agent_clean),
                    delivered: Vec::new(),
                    deferred_commit_retry: false,
                    conflicts: keys,
                    skipped_ineligible: Vec::new(),
                    no_author: group_no_author,
                    error: None,
                });
                continue;
            }
            if newly_spawned {
                self.set_code_review_session_title(ws_id, &config, &change_key, &agent);
            }
            match self
                .hub
                .flow_deliver_code_review_batch_with_snapshots_for_change(
                    ws_id,
                    &change_key,
                    &agent,
                    "user",
                    &eligible_snapshots,
                    group_batch_id.as_deref(),
                    force_flush,
                    false,
                ) {
                Ok(outcome) => {
                    let batch_label = outcome
                        .review_batch_id
                        .as_deref()
                        .map(|b| short_review_batch_id(b).to_string())
                        .or(group_label);
                    group_reports.push(GroupDispatchReport {
                        batch_label,
                        agent: Some(agent_clean),
                        delivered: outcome.delivered_task_keys.clone(),
                        deferred_commit_retry: outcome.deferred_commit_retry,
                        conflicts: outcome.skipped_conflict_task_keys.clone(),
                        skipped_ineligible: outcome.skipped_ineligible_task_keys.clone(),
                        no_author: group_no_author,
                        error: None,
                    });
                    if single_group {
                        single_outcome = Some((agent, outcome));
                    }
                }
                Err(err) => {
                    let reason = format!(
                        "待审任务 {} 合并投递代码审查失败: {err:#}",
                        format_task_keys_label(&keys)
                    );
                    self.mark_review_tasks_undelivered_if_active(
                        ws_id,
                        &change_key,
                        &eligible_tasks,
                        &reason,
                    );
                    group_reports.push(GroupDispatchReport {
                        batch_label: group_label,
                        agent: Some(agent_clean),
                        delivered: Vec::new(),
                        deferred_commit_retry: false,
                        conflicts: Vec::new(),
                        skipped_ineligible: Vec::new(),
                        no_author: group_no_author,
                        error: Some(reason),
                    });
                }
            }
        }

        let total_delivered: usize = group_reports.iter().map(|g| g.delivered.len()).sum();
        let all_conflicts: Vec<String> = group_reports
            .iter()
            .flat_map(|g| g.conflicts.iter().cloned())
            .collect();
        let all_skipped_ineligible: Vec<String> = group_reports
            .iter()
            .flat_map(|g| g.skipped_ineligible.iter().cloned())
            .collect();
        let all_no_author: Vec<String> = group_reports
            .iter()
            .flat_map(|g| g.no_author.iter().cloned())
            .collect();
        let any_error = group_reports.iter().any(|g| g.error.is_some());

        if single_group
            && !any_error
            && all_no_author.is_empty()
            && let Some((agent, outcome)) = single_outcome
            && (!outcome.delivered_task_keys.is_empty()
                || !outcome.skipped_conflict_task_keys.is_empty()
                || !outcome.skipped_ineligible_task_keys.is_empty())
        {
            self.report_batch_review_deliver_outcome(&agent, outcome, cx);
        } else if !any_error
            && total_delivered == 0
            && !all_conflicts.is_empty()
            && all_no_author.is_empty()
            && all_skipped_ineligible.is_empty()
        {
            let conflict_agent = group_reports
                .iter()
                .find_map(|g| (!g.conflicts.is_empty()).then(|| g.agent.clone()).flatten())
                .unwrap_or_default();
            self.set_notice(
                true,
                format!(
                    "合并审查未投递：待审任务 {} 与当前可用代码审查终端 @{conflict_agent} 作者冲突，请另行指派审查终端",
                    format_task_keys_label(&all_conflicts)
                ),
                cx,
            );
        } else if !any_error
            && total_delivered == 0
            && all_conflicts.is_empty()
            && !all_no_author.is_empty()
            && all_skipped_ineligible.is_empty()
        {
            self.set_notice(
                true,
                format!(
                    "合并审查未投递：{} 项待审任务（{}）缺少执行作者记录（assignee/review_submitter），已标记为未投递，请人工指定审查终端或人工拍板",
                    all_no_author.len(),
                    format_task_keys_label(&all_no_author)
                ),
                cx,
            );
        } else if !any_error
            && total_delivered == 0
            && all_conflicts.is_empty()
            && all_no_author.is_empty()
            && all_skipped_ineligible.is_empty()
        {
            self.set_notice(false, "当前待审任务状态已变更，无需重复投递审查", cx);
        } else {
            let mut segments: Vec<String> = Vec::new();
            for g in &group_reports {
                let batch_prefix = g
                    .batch_label
                    .as_deref()
                    .map(|b| format!("批次 {b}："))
                    .unwrap_or_default();
                let mut parts: Vec<String> = Vec::new();
                if !g.delivered.is_empty() {
                    let agent_ref = g.agent.as_deref().unwrap_or("-");
                    let action_verb = if g.deferred_commit_retry {
                        "已入箱等待补写（InFlight）"
                    } else {
                        "已投递"
                    };
                    parts.push(format!(
                        "{batch_prefix}{action_verb} {} 项至 @{agent_ref}（{}）",
                        g.delivered.len(),
                        format_task_keys_label(&g.delivered)
                    ));
                }
                if !g.conflicts.is_empty() {
                    let agent_ref = g.agent.as_deref().unwrap_or("-");
                    parts.push(format!(
                        "{batch_prefix}{} 项与 @{agent_ref} 作者冲突未合入（{}）",
                        g.conflicts.len(),
                        format_task_keys_label(&g.conflicts)
                    ));
                }
                if !g.skipped_ineligible.is_empty() {
                    parts.push(format!(
                        "{batch_prefix}{} 项因状态变更或同步隔离跳过（{}）",
                        g.skipped_ineligible.len(),
                        format_task_keys_label(&g.skipped_ineligible)
                    ));
                }
                if !g.no_author.is_empty() {
                    parts.push(format!(
                        "{batch_prefix}{} 项缺少执行作者记录已标未投递（{}）",
                        g.no_author.len(),
                        format_task_keys_label(&g.no_author)
                    ));
                }
                if let Some(err) = g.error.as_deref() {
                    parts.push(format!("{batch_prefix}{err}"));
                }
                if !parts.is_empty() {
                    segments.push(parts.join("；"));
                }
            }
            let summary = if segments.is_empty() {
                "当前待审任务状态已变更，无需重复投递审查".to_string()
            } else {
                segments.join(" | ")
            };
            let is_err = any_error
                || (total_delivered == 0
                    && (!all_conflicts.is_empty() || !all_no_author.is_empty()));
            self.set_notice(is_err, summary, cx);
        }
        cx.notify();
    }

    fn report_batch_review_deliver_outcome(
        &mut self,
        agent: &str,
        outcome: BatchReviewDeliverOutcome,
        cx: &mut Context<Self>,
    ) {
        let delivered_count = outcome.delivered_task_keys.len();
        let conflict_keys = &outcome.skipped_conflict_task_keys;
        let ineligible_keys = &outcome.skipped_ineligible_task_keys;
        if delivered_count > 0 {
            let batch_suffix = outcome
                .review_batch_id
                .as_deref()
                .map(|bid| format!("批次 {}：", short_review_batch_id(bid)))
                .unwrap_or_default();
            let delivered_desc = format_task_keys_label(&outcome.delivered_task_keys);
            let mut extra_parts: Vec<String> = Vec::new();
            if !conflict_keys.is_empty() {
                extra_parts.push(format!(
                    "{} 项因执行者与 @{agent} 冲突未合入（{}），请在任务详情改派其他审查终端",
                    conflict_keys.len(),
                    format_task_keys_label(conflict_keys)
                ));
            }
            if !ineligible_keys.is_empty() {
                extra_parts.push(format!(
                    "{} 项因状态变更或同步隔离跳过（{}）",
                    ineligible_keys.len(),
                    format_task_keys_label(ineligible_keys)
                ));
            }
            let action_label = if outcome.deferred_commit_retry {
                "已入箱等待补写（InFlight）"
            } else {
                "已合并投递"
            };
            let msg = if extra_parts.is_empty() {
                format!(
                    "{action_label} {delivered_count} 项代码审查至 @{agent}（{batch_suffix}{delivered_desc}）"
                )
            } else {
                format!(
                    "{action_label} {delivered_count} 项代码审查至 @{agent}（{batch_suffix}{delivered_desc}）；{}",
                    extra_parts.join("；")
                )
            };
            self.set_notice(false, msg, cx);
        } else if !conflict_keys.is_empty() || !ineligible_keys.is_empty() {
            let mut parts: Vec<String> = Vec::new();
            if !conflict_keys.is_empty() {
                parts.push(format!(
                    "{} 项任务（{}）与审查终端 @{agent} 执行者冲突已拆出，请改派其他审查终端或人工审查",
                    conflict_keys.len(),
                    format_task_keys_label(conflict_keys)
                ));
            }
            if !ineligible_keys.is_empty() {
                parts.push(format!(
                    "{} 项任务因状态变更或同步隔离跳过（{}）",
                    ineligible_keys.len(),
                    format_task_keys_label(ineligible_keys)
                ));
            }
            self.set_notice(
                !conflict_keys.is_empty(),
                format!("合并审查未投递：{}", parts.join("；")),
                cx,
            );
        } else {
            self.set_notice(false, "当前待审任务状态已变更，无需重复投递审查", cx);
        }
    }
}
