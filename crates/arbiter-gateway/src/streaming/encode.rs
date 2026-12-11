use std::collections::{HashMap, VecDeque};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::{Progress, Slot};
use crate::SseEvent;
use crate::protocol::{
    Block, Completion, Protocol, Reply, Usage, gemini_part, item_id, responses_item,
};

#[derive(Default)]
struct Emitted {
    id: String,
    offset: usize,
    opened: bool,
    closed: bool,
    tool_index: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Encoder {
    sequence: u64,
    state: Vec<Emitted>,
    active_messages_index: usize,
    next_chat_tool: usize,
    pub queue: VecDeque<SseEvent>,
}

impl Encoder {
    fn event(&mut self, name: &'static str, mut payload: Value, protocol: Protocol) -> Result<()> {
        if matches!(protocol, Protocol::Responses | Protocol::Messages) {
            payload["type"] = json!(name);
            if protocol == Protocol::Responses {
                payload["sequence_number"] = json!(self.sequence);
                self.sequence += 1;
            }
        }
        let name = matches!(protocol, Protocol::Responses | Protocol::Messages).then_some(name);
        self.queue.push_back(SseEvent::json(name, &payload)?);
        Ok(())
    }

    pub fn start(&mut self, reply: &Reply<'_>, usage: Usage) -> Result<()> {
        match reply.request.protocol {
            Protocol::Chat => self.event("", reply.chat_chunk(Some(json!({"role":"assistant","content":""})), None, None), Protocol::Chat),
            Protocol::Responses => {
                let response = reply.responses("in_progress", vec![], None, None);
                self.event("response.created", json!({"response":response}), Protocol::Responses)?;
                self.event("response.in_progress", json!({"response":response}), Protocol::Responses)
            }
            Protocol::Messages => self.event("message_start", json!({"message":reply.messages(vec![], Usage { output: Some(0), ..usage }, None, None)}), Protocol::Messages),
            Protocol::Gemini => Ok(()),
        }
    }

    pub fn flush(&mut self, decoder: &mut super::Decoder, reply: &Reply<'_>) -> Result<()> {
        let Progress { slots, changes, .. } = &mut decoder.progress;
        let p = reply.request.protocol;
        if p == Protocol::Messages {
            // Chat may interleave fragments for parallel calls; Messages requires fully
            // serialized content blocks. Buffer subsequent blocks until the active one closes.
            if changes.is_empty() {
                return Ok(());
            }
            changes.clear();
            while let Some(slot) = slots.get(self.active_messages_index) {
                self.flush_block(reply, self.active_messages_index, slot)?;
                if !slot.closed {
                    break;
                }
                self.active_messages_index += 1;
            }
        } else {
            while let Some(index) = changes.pop_front() {
                self.flush_block(reply, index, &slots[index])?;
            }
        }
        Ok(())
    }

    fn flush_block(&mut self, reply: &Reply<'_>, index: usize, slot: &Slot) -> Result<()> {
        let p = reply.request.protocol;
        let block = &slot.block;
        if self.state.len() <= index {
            self.state.resize_with(index + 1, Emitted::default);
        }
        let mut state = std::mem::take(&mut self.state[index]);
        if state.closed {
            self.state[index] = state;
            return Ok(());
        }
        if let Block::Call { id, name, .. } = block
            && (id.is_empty() || name.is_empty())
        {
            ensure!(!slot.closed, "upstream tool block omitted its id or name");
            self.state[index] = state;
            return Ok(());
        }
        let text = match block {
            Block::Text { text: t, .. }
            | Block::Refusal(t)
            | Block::Reasoning { text: t, .. }
            | Block::Call { arguments: t, .. } => t,
            Block::Result { .. } => anyhow::bail!("unexpected upstream tool result"),
        };
        let delta = text
            .get(state.offset..)
            .ok_or_else(|| anyhow::anyhow!("upstream rewrote a streamed block"))?;
        if !state.opened {
            state.id = item_id(block);
            self.block_start(reply, index, block, &mut state)?;
            state.opened = true;
        }
        if !delta.is_empty() {
            self.block_delta(reply, index, block, &state, delta)?;
            state.offset = text.len();
        }
        if slot.closed {
            self.block_end(reply, index, block, &state)?;
            state.closed = true;
        }
        if p == Protocol::Gemini && !slot.closed && block.native(p).is_some() {
            // Native signed parts are emitted together at block end.
            state.offset = 0;
        }
        self.state[index] = state;
        Ok(())
    }

    fn block_start(
        &mut self,
        reply: &Reply<'_>,
        index: usize,
        block: &Block,
        state: &mut Emitted,
    ) -> Result<()> {
        let p = reply.request.protocol;
        match p {
            Protocol::Chat => {
                if let Block::Call { id, name, .. } = block {
                    let tool_index = self.next_chat_tool;
                    self.next_chat_tool += 1;
                    state.tool_index = Some(tool_index);
                    self.event("", reply.chat_chunk(Some(json!({"tool_calls":[{"index":tool_index,"id":id,"type":"function","function":{"name":name,"arguments":""}}]})), None, None), p)?;
                }
            }
            Protocol::Responses => {
                self.event("response.output_item.added", json!({"output_index":index,"item":responses_item(block,&state.id,"in_progress",false)?}), p)?;
                let base = json!({"output_index":index,"item_id":state.id});
                match block {
                    Block::Text { .. } | Block::Refusal(_) => {
                        let part = if matches!(block, Block::Text { .. }) {
                            json!({"type":"output_text","text":"","annotations":[]})
                        } else {
                            json!({"type":"refusal","refusal":""})
                        };
                        self.event("response.content_part.added", json!({"output_index":index,"item_id":state.id,"content_index":0,"part":part}), p)?;
                    }
                    Block::Reasoning { text, .. } if !text.is_empty() => {
                        let mut event = base;
                        event["summary_index"] = json!(0);
                        event["part"] = json!({"type":"summary_text","text":""});
                        self.event("response.reasoning_summary_part.added", event, p)?;
                    }
                    _ => (),
                }
            }
            Protocol::Messages => {
                let content = match block {
                    Block::Text { .. } | Block::Refusal(_) => json!({"type":"text","text":""}),
                    Block::Reasoning { .. } => match block.native(p) {
                        Some(v) if v["type"] == "redacted_thinking" => v.clone(),
                        _ => json!({"type":"thinking","thinking":""}),
                    },
                    Block::Call { id, name, .. } => {
                        json!({"type":"tool_use","id":id,"name":name,"input":{}})
                    }
                    Block::Result { .. } => unreachable!(),
                };
                self.event(
                    "content_block_start",
                    json!({"index":index,"content_block":content}),
                    p,
                )?;
            }
            Protocol::Gemini => (),
        }
        Ok(())
    }

    fn block_delta(
        &mut self,
        reply: &Reply<'_>,
        index: usize,
        block: &Block,
        state: &Emitted,
        text: &str,
    ) -> Result<()> {
        let p = reply.request.protocol;
        match p {
            Protocol::Chat => {
                let delta = match block {
                    Block::Text { .. } => json!({"content":text}),
                    Block::Refusal(_) => json!({"refusal":text}),
                    Block::Reasoning { .. } => json!({"reasoning_content":text}),
                    Block::Call { .. } => {
                        json!({"tool_calls":[{"index":state.tool_index,"function":{"arguments":text}}]})
                    }
                    _ => unreachable!(),
                };
                self.event("", reply.chat_chunk(Some(delta), None, None), p)?;
            }
            Protocol::Responses => {
                let mut data = json!({"output_index":index,"item_id":state.id,"delta":text});
                let name = match block {
                    Block::Text { .. } => {
                        data["content_index"] = json!(0);
                        data["logprobs"] = json!([]);
                        "response.output_text.delta"
                    }
                    Block::Refusal(_) => {
                        data["content_index"] = json!(0);
                        "response.refusal.delta"
                    }
                    Block::Reasoning { .. } => {
                        data["summary_index"] = json!(0);
                        "response.reasoning_summary_text.delta"
                    }
                    Block::Call { .. } => "response.function_call_arguments.delta",
                    _ => unreachable!(),
                };
                self.event(name, data, p)?;
            }
            Protocol::Messages => {
                let delta = match block {
                    Block::Text { .. } | Block::Refusal(_) => {
                        json!({"type":"text_delta","text":text})
                    }
                    Block::Reasoning { .. } => json!({"type":"thinking_delta","thinking":text}),
                    Block::Call { .. } => json!({"type":"input_json_delta","partial_json":text}),
                    _ => unreachable!(),
                };
                self.event(
                    "content_block_delta",
                    json!({"index":index,"delta":delta}),
                    p,
                )?;
            }
            Protocol::Gemini => {
                if block.native(p).is_none() {
                    let part = match block {
                        Block::Text { .. } | Block::Refusal(_) => Some(json!({"text":text})),
                        Block::Reasoning { .. } => Some(json!({"text":text,"thought":true})),
                        _ => None,
                    };
                    if let Some(part) = part {
                        self.event("", reply.gemini(vec![part], None, None), p)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn block_end(
        &mut self,
        reply: &Reply<'_>,
        index: usize,
        block: &Block,
        state: &Emitted,
    ) -> Result<()> {
        let p = reply.request.protocol;
        match p {
            Protocol::Chat => (),
            Protocol::Responses => {
                let item = responses_item(
                    block,
                    &state.id,
                    "completed",
                    reply.request.include_encrypted_reasoning,
                )?;
                let mut done = json!({"output_index":index,"item_id":state.id});
                match block {
                    Block::Text { text, .. } | Block::Refusal(text) => {
                        done["content_index"] = json!(0);
                        if matches!(block, Block::Text { .. }) {
                            done["text"] = json!(text);
                            done["logprobs"] = json!([]);
                            self.event("response.output_text.done", done.clone(), p)?;
                        } else {
                            done["refusal"] = json!(text);
                            self.event("response.refusal.done", done.clone(), p)?;
                        }
                        self.event("response.content_part.done", json!({"output_index":index,"item_id":state.id,"content_index":0,"part":item["content"][0]}), p)?;
                    }
                    Block::Reasoning { text, .. } if !text.is_empty() => {
                        done["summary_index"] = json!(0);
                        done["text"] = json!(text);
                        self.event("response.reasoning_summary_text.done", done, p)?;
                        self.event("response.reasoning_summary_part.done", json!({"output_index":index,"item_id":state.id,"summary_index":0,"part":item["summary"][0]}), p)?;
                    }
                    Block::Call {
                        name, arguments, ..
                    } => {
                        done["name"] = json!(name);
                        done["arguments"] = json!(arguments);
                        self.event("response.function_call_arguments.done", done, p)?;
                    }
                    _ => (),
                }
                self.event(
                    "response.output_item.done",
                    json!({"output_index":index,"item":item}),
                    p,
                )?;
            }
            Protocol::Messages => {
                if let Some(signature) = block
                    .native(p)
                    .and_then(|v| v["signature"].as_str())
                    .filter(|s| !s.is_empty())
                {
                    self.event("content_block_delta", json!({"index":index,"delta":{"type":"signature_delta","signature":signature}}), p)?;
                }
                self.event("content_block_stop", json!({"index":index}), p)?;
            }
            Protocol::Gemini => {
                if (matches!(block, Block::Call { .. }) || block.native(p).is_some())
                    && let Some(part) = gemini_part(block, &HashMap::new())?
                {
                    self.event("", reply.gemini(vec![part], None, None), p)?;
                }
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, reply: &Reply<'_>, done: &Completion) -> Result<()> {
        let p = reply.request.protocol;
        match p {
            Protocol::Chat => {
                self.event(
                    "",
                    reply.chat_chunk(Some(json!({})), Some(done.finish), None),
                    p,
                )?;
                if reply.request.chat_usage {
                    self.event("", reply.chat_chunk(None, None, Some(done.usage)), p)?;
                }
                self.queue.push_back(SseEvent::data(None, "[DONE]")?);
            }
            Protocol::Responses => {
                let status = done.finish.wire(p);
                let output = done
                    .blocks
                    .iter()
                    .zip(&self.state)
                    .map(|(b, s)| {
                        responses_item(
                            b,
                            &s.id,
                            "completed",
                            reply.request.include_encrypted_reasoning,
                        )
                    })
                    .collect::<Result<_>>()?;
                let data = reply.responses(
                    status,
                    output,
                    Some(done.usage),
                    (status == "incomplete").then(|| done.finish.incomplete_reason()),
                );
                self.event(
                    if status == "completed" {
                        "response.completed"
                    } else {
                        "response.incomplete"
                    },
                    json!({"response":data}),
                    p,
                )?;
            }
            Protocol::Messages => {
                self.event("message_delta", json!({"delta":{"stop_reason":done.finish.wire(p),"stop_sequence":done.stop_sequence},"usage":done.usage.json(p)}), p)?;
                self.event("message_stop", json!({}), p)?;
            }
            Protocol::Gemini => self.event(
                "",
                reply.gemini(vec![], Some(done.finish), Some(done.usage)),
                p,
            )?,
        }
        Ok(())
    }

    pub fn error(&mut self, reply: &Reply<'_>, code: &'static str) -> Result<()> {
        let p = reply.request.protocol;
        match p {
            Protocol::Responses => {
                let mut data = reply.responses("failed", vec![], None, None);
                data["error"] =
                    json!({"code":code,"message":"Gateway could not complete the response"});
                self.event("response.failed", json!({"response":data}), p)
            }
            Protocol::Messages => self.event(
                "error",
                json!({"error":{"type":"api_error","message":code}}),
                p,
            ),
            Protocol::Chat | Protocol::Gemini => self.event(
                "",
                json!({"error":{"code":code,"message":"Gateway could not complete the response"}}),
                p,
            ),
        }
    }
}
