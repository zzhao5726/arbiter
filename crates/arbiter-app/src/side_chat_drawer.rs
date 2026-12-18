use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arbiter_plugin::provider::CliProvider;
use arbiter_plugin::{
    SideChatAiOutcome, SideChatAiRequest, SideChatHeadlessTarget, SideChatHistoryTurn,
    resolve_side_chat_headless_target, run_side_chat_headless,
};
use arbiter_swarm::terminal::ManagedTerminal;
use arbiter_swarm::terminal::side_chat::{
    SIDE_CHAT_CAPTURE_TIMEOUT, SideChatBaseline, SideChatCaptureOutcome, SideChatDelivery,
    SideChatInjectResult, has_native_side_chat_answer_patterns,
    normalize_side_chat_question_preview, static_native_side_chat_gate,
};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::*;
use uuid::Uuid;

use crate::state::ArbiterApp;

const MAX_UNSETTLED_PREVIEWS: usize = 16;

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
    input: Entity<InputState>,
    messages: Vec<Message>,
    active_turn_id: u64,
    current_turn_answer: Option<String>,
    unsettled_turn_previews: Vec<String>,
    capturing_question_preview: Option<String>,
    capture_cancel: Option<Arc<AtomicBool>>,
    pending: bool,
    /// 原生 PTY 投递或回流仍在途：关闭后重开必须保留该会话与未知状态锁，不可重建丢弃回调。
    native_inflight: bool,
    /// 无头只读旁聊正在后台执行：允许连发新问题取消旧请求，不阻塞输入与提交。
    headless_running: bool,
    capturing: bool,
    uncertain: bool,
    close_generation: u64,
    channel_hint: Option<String>,
    unavailable_reason: Option<String>,
    feedback: Option<String>,
}

impl Drop for SideChatSession {
    fn drop(&mut self) {
        if let Some(cancel) = self.capture_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SideChatAction {
    Ask,
    Return,
}

struct Message {
    role: &'static str,
    content: String,
}

fn push_unsettled_preview(list: &mut Vec<String>, preview: &str) {
    let normalized = normalize_side_chat_question_preview(preview);
    if normalized.is_empty() {
        return;
    }
    if let Some(pos) = list.iter().position(|item| item == &normalized) {
        list.remove(pos);
    }
    list.push(normalized);
    if list.len() > MAX_UNSETTLED_PREVIEWS {
        let excess = list.len() - MAX_UNSETTLED_PREVIEWS;
        list.drain(..excess);
    }
}

fn collect_side_chat_history(messages: &[Message]) -> Vec<SideChatHistoryTurn> {
    messages
        .iter()
        .filter(|message| message.role == "user" || message.role == "assistant")
        .map(|message| SideChatHistoryTurn {
            role: message.role.to_string(),
            content: message.content.clone(),
        })
        .collect()
}

fn provider_supports_native_side_chat(term: &ManagedTerminal, provider: &CliProvider) -> bool {
    static_native_side_chat_gate(&term.provider_id, provider, term.cli_version_at_spawn()).is_ok()
}

fn native_side_chat_provider(
    app: &ArbiterApp,
    target: Option<&Arc<ManagedTerminal>>,
) -> Option<CliProvider> {
    let term = target?;
    let provider = app.plugin_host.find_provider(&term.provider_id)?;
    provider_supports_native_side_chat(term, &provider).then_some(provider)
}

#[allow(clippy::too_many_arguments)]
fn resolve_headless_target(
    providers: &[CliProvider],
    target_provider_id: Option<&str>,
    commit_ai_provider: &str,
    commit_ai_model: &str,
    native_title_ai_provider: &str,
    native_title_ai_model: &str,
) -> Option<SideChatHeadlessTarget> {
    // 即使自动生成开关关闭，已配置的提供方偏好仍按顺位参与候选；是否合格由候选自身 enabled/环境/隔离条件决定。
    resolve_side_chat_headless_target(
        providers,
        target_provider_id,
        commit_ai_provider.trim(),
        commit_ai_model.trim(),
        native_title_ai_provider.trim(),
        native_title_ai_model.trim(),
    )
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
        // 原生投递/回流在途时即使已关闭也保留原会话，确保迟到 DeliveryUncertain 仍作用于该锁；
        // 无头请求可丢弃（关闭已置取消令牌），重开直接重建新会话。
        let keep_inflight_session = self.side_chat.session.as_ref().is_some_and(|session| {
            session.pending && (self.side_chat.visible || session.native_inflight)
        });
        if keep_inflight_session {
            self.side_chat.visible = true;
            cx.notify();
            return;
        }

        let mut inherited_unsettled = Vec::new();
        if let Some(prev) = self.side_chat.session.take() {
            let same_target = match (&prev.target, &target) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            if let Some(cancel) = &prev.capture_cancel {
                cancel.store(true, Ordering::Release);
            }
            if same_target {
                inherited_unsettled = prev.unsettled_turn_previews.clone();
                if let Some(in_flight_preview) = prev.capturing_question_preview.as_deref() {
                    push_unsettled_preview(&mut inherited_unsettled, in_flight_preview);
                }
            }
        }

        let native_supported = native_side_chat_provider(self, target.as_ref()).is_some();
        let headless = resolve_headless_target(
            &self.plugin_host.providers(),
            target.as_ref().map(|term| term.provider_id.as_str()),
            &self.commit_ai_provider,
            &self.commit_ai_model,
            &self.app_prefs.native_title_ai_provider,
            &self.app_prefs.native_title_ai_model,
        );
        let (channel_hint, unavailable_reason) = match (native_supported, headless.as_ref()) {
            (true, Some(headless)) => (
                Some(format!(
                    "通道：原生 `/btw`（@agent）；主终端繁忙或受限时自动切入无头只读旁聊（{}）",
                    headless.provider_id
                )),
                None,
            ),
            (true, None) => (
                Some(
                    "通道：原生 `/btw`（@agent）；当前无可用无头只读旁聊 CLI，仅使用原生通道。"
                        .to_string(),
                ),
                None,
            ),
            (false, Some(headless)) => (
                Some(format!(
                    "通道：独立无头只读旁聊（{}），不写入主终端",
                    headless.provider_id
                )),
                None,
            ),
            (false, None) => (
                None,
                Some(
                    "原生旁聊不可用，且未找到已启用且环境完备的 `claude` / `codex` / `grok` 无头只读 CLI，无法发起旁聊。"
                        .to_string(),
                ),
            ),
        };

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
                input,
                messages: Vec::new(),
                active_turn_id: 0,
                current_turn_answer: None,
                unsettled_turn_previews: inherited_unsettled,
                capturing_question_preview: None,
                capture_cancel: None,
                pending: false,
                native_inflight: false,
                headless_running: false,
                capturing: false,
                uncertain: false,
                close_generation: 0,
                channel_hint,
                unavailable_reason,
                feedback: None,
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

    pub(crate) fn close_side_chat(&mut self, cx: &mut Context<Self>) {
        self.side_chat.visible = false;
        if let Some(session) = self.side_chat.session.as_mut() {
            session.close_generation = session.close_generation.saturating_add(1);
            if let Some(cancel) = session.capture_cancel.take() {
                cancel.store(true, Ordering::Release);
            }
            if let Some(prev_preview) = session.capturing_question_preview.take() {
                push_unsettled_preview(&mut session.unsettled_turn_previews, &prev_preview);
            }
            session.capturing = false;
            session.headless_running = false;
        }
        cx.notify();
    }

    fn send_side_chat(
        &mut self,
        action: SideChatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SideChatAction::Ask => self.submit_side_chat_ask(window, cx),
            SideChatAction::Return => self.submit_side_chat_return(window, cx),
        }
    }

    fn submit_side_chat_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.side_chat.session.as_mut() else {
            return;
        };
        if session.pending || session.uncertain || session.unavailable_reason.is_some() {
            return;
        }
        let question = session.input.read(cx).value().trim().to_string();
        if question.is_empty() {
            return;
        }

        // 若上一轮已 Confirmed 但仍在等待捕获，立即取消旧捕获并将其提问预览记入未结队列
        if let Some(cancel) = session.capture_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        if let Some(prev_preview) = session.capturing_question_preview.take() {
            push_unsettled_preview(&mut session.unsettled_turn_previews, &prev_preview);
        }
        session.capturing = false;
        // 取消上一轮无头请求后先清除标志，仅在新一轮实际启动无头时再置回 true，避免转入原生通道成功后仍被阻止回流。
        session.headless_running = false;

        // 每次新提问立即递增轮次并清空本轮答案，绝不复用历史答案
        session.active_turn_id = session.active_turn_id.saturating_add(1);
        let id = session.id;
        let turn_id = session.active_turn_id;
        let close_gen = session.close_generation;
        session.current_turn_answer = None;

        let target = session.target.clone();
        let provider = target
            .as_ref()
            .and_then(|term| self.plugin_host.find_provider(&term.provider_id));
        let native_supported = target.as_ref().is_some_and(|term| {
            provider
                .as_ref()
                .is_some_and(|provider| provider_supports_native_side_chat(term, provider))
        });

        if !native_supported {
            let headless = resolve_headless_target(
                &self.plugin_host.providers(),
                target.as_ref().map(|term| term.provider_id.as_str()),
                &self.commit_ai_provider,
                &self.commit_ai_model,
                &self.app_prefs.native_title_ai_provider,
                &self.app_prefs.native_title_ai_model,
            );
            let Some(headless) = headless else {
                session.pending = false;
                session.headless_running = false;
                session.current_turn_answer = None;
                session.feedback = Some(
                    "原生旁聊不可用，且未找到已启用且环境完备的无头只读旁聊 CLI（claude / codex / grok），无法发起旁聊。"
                        .into(),
                );
                cx.notify();
                return;
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let provider_id = headless.provider_id.clone();
            let request = SideChatAiRequest {
                selection: session.selection.clone(),
                context: session.context.clone(),
                history: collect_side_chat_history(&session.messages),
                question: question.clone(),
            };
            session.capture_cancel = Some(cancel.clone());
            session.headless_running = true;
            session.feedback = Some(format!("正在通过无头只读旁聊（{provider_id}）生成回答…"));
            spawn_headless_side_chat_ask(
                id, turn_id, close_gen, headless, request, cancel, window, cx,
            );
            cx.notify();
            return;
        }

        session.pending = true;
        session.native_inflight = true;
        session.feedback = Some("正在向主终端投递原生旁聊…".into());
        let context = format!(
            "选区：\n{}\n\n上下文：\n{}",
            session.selection, session.context
        );
        let payload = format!("{question}\n{context}");

        let app = cx.weak_entity();
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let inject_target = target.clone();
                let inject_provider = provider.clone();
                let inject_payload = payload.clone();
                let inject_result = executor
                    .spawn(async move {
                        match (inject_target, inject_provider) {
                            (Some(term), Some(provider)) => {
                                term.inject_side_chat_with_baseline(&provider, &inject_payload)
                            }
                            (None, _) => SideChatInjectResult {
                                delivery: SideChatDelivery::DrawerOnly(
                                    "当前选区没有可用的原生旁聊终端会话".into(),
                                ),
                                baseline: None,
                                submitted_body: None,
                            },
                            (Some(_), None) => SideChatInjectResult {
                                delivery: SideChatDelivery::DrawerOnly(
                                    "未找到当前终端对应的 Agent 配置，无法使用原生旁聊".into(),
                                ),
                                baseline: None,
                                submitted_body: None,
                            },
                        }
                    })
                    .await;

                let _ = cx.update(|window, cx| {
                    let _ = app.update(cx, |app, cx| {
                        let Some(session) = app
                            .side_chat
                            .session
                            .as_mut()
                            .filter(|s| s.id == id && s.active_turn_id == turn_id)
                        else {
                            return;
                        };
                        session.pending = false;
                        session.native_inflight = false;
                        let mut capture_job: Option<(
                            Arc<ManagedTerminal>,
                            CliProvider,
                            SideChatBaseline,
                            String,
                            Vec<String>,
                            Arc<AtomicBool>,
                        )> = None;
                        let mut headless_job: Option<(
                            SideChatHeadlessTarget,
                            SideChatAiRequest,
                            Arc<AtomicBool>,
                        )> = None;

                        match inject_result.delivery {
                            SideChatDelivery::Confirmed => {
                                if session.input.read(cx).value().trim() == question {
                                    session
                                        .input
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                                session.messages.push(Message {
                                    role: "user",
                                    content: question.clone(),
                                });

                                let capture_question = inject_result
                                    .submitted_body
                                    .unwrap_or_else(|| payload.clone());

                                if !app.side_chat.visible
                                    || session.close_generation != close_gen
                                {
                                    push_unsettled_preview(
                                        &mut session.unsettled_turn_previews,
                                        &capture_question,
                                    );
                                    session.feedback = Some(
                                        "主终端已确认接收原生旁聊，请在主终端核对回答。".into(),
                                    );
                                } else if let (Some(baseline), Some(term), Some(provider)) =
                                    (inject_result.baseline, target, provider)
                                {
                                    if !has_native_side_chat_answer_patterns(&provider) {
                                        push_unsettled_preview(
                                            &mut session.unsettled_turn_previews,
                                            &capture_question,
                                        );
                                        session.current_turn_answer = None;
                                        session.feedback = Some(
                                            "主终端已确认接收原生旁聊，但未配置实际回答规则，已禁用自动采纳，请在主终端核对回答。".into(),
                                        );
                                    } else {
                                        let cancel = Arc::new(AtomicBool::new(false));
                                        let unsettled_snapshot =
                                            session.unsettled_turn_previews.clone();
                                        session.capturing = true;
                                        session.capturing_question_preview =
                                            Some(capture_question.clone());
                                        session.capture_cancel = Some(cancel.clone());
                                        session.feedback = Some(
                                            "主终端已确认接收原生旁聊，正在等待原生回答…".into(),
                                        );
                                        capture_job = Some((
                                            term,
                                            provider,
                                            baseline,
                                            capture_question,
                                            unsettled_snapshot,
                                            cancel,
                                        ));
                                    }
                                } else {
                                    push_unsettled_preview(
                                        &mut session.unsettled_turn_previews,
                                        &capture_question,
                                    );
                                    session.feedback = Some(
                                        "主终端已确认接收原生旁聊，但未采集到屏幕基线，请在主终端核对回答。".into(),
                                    );
                                }
                            }
                            SideChatDelivery::DrawerOnly(reason) => {
                                session.current_turn_answer = None;
                                if app.side_chat.visible && session.close_generation == close_gen {
                                    let headless = resolve_headless_target(
                                        &app.plugin_host.providers(),
                                        target.as_ref().map(|term| term.provider_id.as_str()),
                                        &app.commit_ai_provider,
                                        &app.commit_ai_model,
                                        &app.app_prefs.native_title_ai_provider,
                                        &app.app_prefs.native_title_ai_model,
                                    );
                                    if let Some(headless) = headless {
                                        let cancel = Arc::new(AtomicBool::new(false));
                                        let provider_id = headless.provider_id.clone();
                                        let request = SideChatAiRequest {
                                            selection: session.selection.clone(),
                                            context: session.context.clone(),
                                            history: collect_side_chat_history(&session.messages),
                                            question: question.clone(),
                                        };
                                        session.headless_running = true;
                                        session.capture_cancel = Some(cancel.clone());
                                        session.feedback = Some(format!(
                                            "原生旁聊不可用（{reason}），已切换无头只读旁聊（{provider_id}）…"
                                        ));
                                        headless_job = Some((headless, request, cancel));
                                    } else {
                                        session.feedback = Some(format!(
                                            "未投递至主终端（0 字节写入）：{reason}；且未找到已启用且环境完备的无头只读旁聊 CLI（claude / codex / grok）。"
                                        ));
                                    }
                                } else {
                                    session.feedback = Some(
                                        "已关闭或重新打开抽屉，本轮原生旁聊未投递（0 字节写入），请重新提问。"
                                            .into(),
                                    );
                                }
                            }
                            SideChatDelivery::DeliveryUncertain(reason) => {
                                session.uncertain = true;
                                session.current_turn_answer = None;
                                session.feedback = Some(format!(
                                    "投递状态未知，已禁止重复发送，请人工核查主终端输入框。{reason}"
                                ));
                                app.side_chat.visible = true;
                            }
                        }

                        if let Some((
                            term,
                            provider,
                            baseline,
                            capture_question,
                            unsettled_snapshot,
                            cancel,
                        )) = capture_job
                        {
                            spawn_native_side_chat_capture(
                                id,
                                turn_id,
                                term,
                                provider,
                                baseline,
                                capture_question,
                                unsettled_snapshot,
                                cancel,
                                window,
                                cx,
                            );
                        }
                        if let Some((headless, request, cancel)) = headless_job {
                            spawn_headless_side_chat_ask(
                                id, turn_id, close_gen, headless, request, cancel, window, cx,
                            );
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
        cx.notify();
    }

    fn submit_side_chat_return(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.side_chat.session.as_mut() else {
            return;
        };
        if session.pending || session.capturing || session.uncertain || session.headless_running {
            return;
        }
        let Some(answer) = session
            .current_turn_answer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return;
        };
        let Some(target) = session.target.clone() else {
            session.feedback = Some("当前选区没有可回流的主终端会话（0 字节写入）".into());
            cx.notify();
            return;
        };
        if !target.is_alive() {
            session.feedback =
                Some("目标主终端已退出，无法回流结论，请复制结论后重试（0 字节写入）".into());
            cx.notify();
            return;
        }

        let id = session.id;
        let turn_id = session.active_turn_id;
        session.pending = true;
        session.native_inflight = true;
        session.feedback = Some("正在将本轮旁聊结论回流至主会话…".into());

        let app = cx.weak_entity();
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let delivery = executor
                    .spawn(async move { target.inject_side_chat_return_safe(&answer) })
                    .await;
                let _ = cx.update(|_window, cx| {
                    let _ = app.update(cx, |app, cx| {
                        let Some(session) = app
                            .side_chat
                            .session
                            .as_mut()
                            .filter(|s| s.id == id && s.active_turn_id == turn_id)
                        else {
                            return;
                        };
                        session.pending = false;
                        session.native_inflight = false;
                        match delivery {
                            SideChatDelivery::Confirmed => {
                                session.feedback = Some("已将本轮旁聊结论回流至主会话。".into());
                            }
                            SideChatDelivery::DrawerOnly(reason) => {
                                session.feedback = Some(reason);
                            }
                            SideChatDelivery::DeliveryUncertain(reason) => {
                                session.uncertain = true;
                                session.feedback = Some(format!(
                                    "回流状态未知，已禁止重复发送，请人工核查主终端输入框。{reason}"
                                ));
                                app.side_chat.visible = true;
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

#[allow(clippy::too_many_arguments)]
fn spawn_headless_side_chat_ask(
    id: Uuid,
    turn_id: u64,
    close_gen: u64,
    target: SideChatHeadlessTarget,
    request: SideChatAiRequest,
    cancel: Arc<AtomicBool>,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) {
    let app = cx.weak_entity();
    let executor = cx.background_executor().clone();
    let provider_id = target.provider_id.clone();
    let question = request.question.clone();
    window
        .spawn(cx, async move |cx| {
            let run_cancel = cancel.clone();
            let outcome = executor
                .spawn(async move {
                    run_side_chat_headless(&target, &request, Some(run_cancel.as_ref()))
                })
                .await;
            let _ = cx.update(|window, cx| {
                let _ = app.update(cx, |app, cx| {
                    let Some(session) = app
                        .side_chat
                        .session
                        .as_mut()
                        .filter(|s| s.id == id && s.active_turn_id == turn_id)
                    else {
                        return;
                    };
                    session.headless_running = false;
                    if !app.side_chat.visible
                        || session.close_generation != close_gen
                        || cancel.load(Ordering::Acquire)
                    {
                        return;
                    }
                    session.capture_cancel = None;

                    match outcome {
                        SideChatAiOutcome::Answered(answer) => {
                            if answer.trim().is_empty() {
                                session.current_turn_answer = None;
                                session.feedback = Some(
                                    "无头只读旁聊未生成有效回答（空答），请重试或调整选区。".into(),
                                );
                            } else {
                                session.messages.push(Message {
                                    role: "user",
                                    content: question.clone(),
                                });
                                session.messages.push(Message {
                                    role: "assistant",
                                    content: answer.clone(),
                                });
                                if session.input.read(cx).value().trim() == question {
                                    session
                                        .input
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                                session.current_turn_answer = Some(answer);
                                session.feedback =
                                    Some(format!("本轮回答来自无头只读旁聊（{provider_id}）。"));
                            }
                        }
                        SideChatAiOutcome::Empty => {
                            session.current_turn_answer = None;
                            session.feedback = Some(
                                "无头只读旁聊未生成有效回答（空答），请重试或调整选区。".into(),
                            );
                        }
                        SideChatAiOutcome::TimedOut => {
                            session.current_turn_answer = None;
                            session.feedback =
                                Some("等待无头只读旁聊回答超时（60 秒），请重试。".into());
                        }
                        SideChatAiOutcome::Failed(reason) => {
                            session.current_turn_answer = None;
                            let detail = reason.trim();
                            session.feedback = Some(if detail.is_empty() {
                                "无头只读旁聊执行失败。".into()
                            } else {
                                format!("无头只读旁聊失败：{detail}")
                            });
                        }
                        SideChatAiOutcome::Cancelled => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
}

#[allow(clippy::too_many_arguments)]
fn spawn_native_side_chat_capture(
    id: Uuid,
    turn_id: u64,
    term: Arc<ManagedTerminal>,
    provider: CliProvider,
    baseline: SideChatBaseline,
    capture_question: String,
    unsettled_snapshot: Vec<String>,
    cancel: Arc<AtomicBool>,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) {
    let app = cx.weak_entity();
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let outcome = executor
                .spawn(async move {
                    term.capture_native_side_chat_answer(
                        &provider,
                        &baseline,
                        &capture_question,
                        &unsettled_snapshot,
                        Some(SIDE_CHAT_CAPTURE_TIMEOUT),
                        Some(cancel.as_ref()),
                    )
                })
                .await;

            let _ = cx.update(|_window, cx| {
                let _ = app.update(cx, |app, cx| {
                    let Some(session) = app
                        .side_chat
                        .session
                        .as_mut()
                        .filter(|s| s.id == id && s.active_turn_id == turn_id)
                    else {
                        return;
                    };
                    session.capturing = false;
                    session.capture_cancel = None;
                    let captured_preview = session.capturing_question_preview.take();

                    match outcome {
                        SideChatCaptureOutcome::Answered(answer) => {
                            if answer.trim().is_empty() {
                                session.current_turn_answer = None;
                                session.feedback = Some(
                                    "主终端未生成有效旁聊回答（空答），请在主终端核对或重新提问。"
                                        .into(),
                                );
                            } else {
                                session.current_turn_answer = Some(answer.clone());
                                session.messages.push(Message {
                                    role: "assistant",
                                    content: answer,
                                });
                                session.feedback = None;
                            }
                        }
                        SideChatCaptureOutcome::Empty => {
                            session.current_turn_answer = None;
                            session.feedback = Some(
                                "主终端未生成有效旁聊回答（空答），请在主终端核对或重新提问。"
                                    .into(),
                            );
                        }
                        SideChatCaptureOutcome::TimedOut => {
                            if let Some(preview) = captured_preview.as_deref() {
                                push_unsettled_preview(
                                    &mut session.unsettled_turn_previews,
                                    preview,
                                );
                            }
                            session.current_turn_answer = None;
                            session.feedback = Some(
                                "等待原生旁聊回答超时（60 秒），请在主终端核对输出；可继续提问。"
                                    .into(),
                            );
                        }
                        SideChatCaptureOutcome::Indistinguishable(reason) => {
                            if let Some(preview) = captured_preview.as_deref() {
                                push_unsettled_preview(
                                    &mut session.unsettled_turn_previews,
                                    preview,
                                );
                            }
                            session.current_turn_answer = None;
                            let detail = reason.trim();
                            session.feedback = Some(if detail.is_empty() {
                                "旁聊回答归属不可区分，请在主终端核对。".into()
                            } else {
                                detail.to_string()
                            });
                        }
                        SideChatCaptureOutcome::Failed(reason) => {
                            session.current_turn_answer = None;
                            let detail = reason.trim();
                            session.feedback = Some(if detail.is_empty() {
                                "原生旁聊执行失败，请在主终端核对。".into()
                            } else {
                                format!("原生旁聊失败：{detail}")
                            });
                        }
                        SideChatCaptureOutcome::Cancelled => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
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
    let current_answer = session
        .current_turn_answer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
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
                            app.close_side_chat(cx);
                        })),
                ),
        )
        .children(
            session
                .channel_hint
                .as_ref()
                .map(|hint| div().text_xs().text_color(theme.muted_foreground).child(hint.clone())),
        )
        .children(
            session
                .unavailable_reason
                .as_ref()
                .map(|reason| div().text_sm().text_color(theme.muted_foreground).child(reason.clone())),
        )
        .child(
            v_flex()
                .id("side-chat-messages")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap_2()
                .child(div().text_xs().font_family("Menlo").child(summary))
                .children(
                    (session.messages.is_empty() && session.feedback.is_none()).then(|| {
                        div().text_xs().text_color(theme.muted_foreground).child(
                            "支持原生单帧旁聊的终端优先通过 /btw 提问并捕获本轮回答；原生不可用或受限时自动切换无头只读旁聊（claude / codex / grok），确认后可复制或回流主会话。",
                        )
                    }),
                )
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
                .feedback
                .as_ref()
                .map(|feedback| div().text_sm().child(feedback.clone())),
        )
        .child(Input::new(&session.input).disabled(
            session.pending || session.uncertain || session.unavailable_reason.is_some(),
        ))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children((!session.uncertain).then(|| {
                    Button::new("side-chat-send")
                        .primary()
                        .with_size(Size::Small)
                        .disabled(session.pending || session.unavailable_reason.is_some())
                        .label(if session.pending {
                            "投递中…"
                        } else {
                            "提问"
                        })
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.send_side_chat(SideChatAction::Ask, window, cx)
                        }))
                }))
                .children(current_answer.clone().map(|answer| {
                    Button::new("side-chat-copy")
                        .ghost()
                        .with_size(Size::Small)
                        .label("复制结论")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(answer.clone()))
                        })
                }))
                .children(
                    (current_answer.is_some()
                        && session
                            .target
                            .as_ref()
                            .is_some_and(|term| term.provider_id != "shell" && term.is_alive())
                        && !session.uncertain
                        && !session.pending
                        && !session.headless_running
                        && !session.capturing)
                        .then(|| {
                            Button::new("side-chat-return")
                                .secondary()
                                .with_size(Size::Small)
                                .label("回流主会话")
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.send_side_chat(SideChatAction::Return, window, cx)
                                }))
                        }),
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
