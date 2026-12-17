use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arbiter_plugin::provider::CliProvider;
use arbiter_swarm::terminal::ManagedTerminal;
use arbiter_swarm::terminal::side_chat::{
    SIDE_CHAT_CAPTURE_TIMEOUT, SideChatBaseline, SideChatCaptureOutcome, SideChatDelivery,
    SideChatInjectResult, has_native_side_chat_answer_patterns,
    normalize_side_chat_question_preview,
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
    capturing: bool,
    uncertain: bool,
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
                capturing: false,
                uncertain: false,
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

    fn close_side_chat(&mut self, cx: &mut Context<Self>) {
        self.side_chat.visible = false;
        if let Some(session) = self.side_chat.session.as_mut() {
            if let Some(cancel) = session.capture_cancel.take() {
                cancel.store(true, Ordering::Release);
            }
            if let Some(prev_preview) = session.capturing_question_preview.take() {
                push_unsettled_preview(&mut session.unsettled_turn_previews, &prev_preview);
            }
            session.capturing = false;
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
        if session.pending || session.uncertain {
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

        // 每次新提问立即递增轮次并清空本轮答案，绝不复用历史答案
        session.active_turn_id = session.active_turn_id.saturating_add(1);
        let id = session.id;
        let turn_id = session.active_turn_id;
        session.current_turn_answer = None;
        session.pending = true;
        session.feedback = Some("正在向主终端投递原生旁聊…".into());

        let target = session.target.clone();
        let provider = target
            .as_ref()
            .and_then(|term| self.plugin_host.find_provider(&term.provider_id));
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
                        let mut capture_job: Option<(
                            Arc<ManagedTerminal>,
                            CliProvider,
                            SideChatBaseline,
                            String,
                            Vec<String>,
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

                                if !app.side_chat.visible {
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
                                session.feedback =
                                    Some(format!("未投递至主终端（0 字节写入）：{reason}"));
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
        if session.pending || session.capturing || session.uncertain {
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

        let id = session.id;
        let turn_id = session.active_turn_id;
        session.pending = true;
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
                            "通过当前活跃终端原生 /btw 提问并捕获本轮回答，确认后可复制或回流主会话。",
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
        .child(Input::new(&session.input).disabled(session.pending || session.uncertain))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children((!session.uncertain).then(|| {
                    Button::new("side-chat-send")
                        .primary()
                        .with_size(Size::Small)
                        .disabled(session.pending)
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
                        && session.target.is_some()
                        && !session.uncertain
                        && !session.pending)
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
