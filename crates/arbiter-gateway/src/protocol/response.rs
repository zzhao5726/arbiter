use std::collections::HashMap;

use super::request::{
    GeminiCalls, chat_message, chat_turn, gemini_blocks, gemini_part, messages_block,
    messages_blocks, responses_turn,
};
use super::*;

pub(crate) fn read_usage(protocol: Protocol, body: &Value) -> Usage {
    let n = |name: &str| body[name].as_u64();
    match protocol {
        Protocol::Chat => Usage {
            input: n("prompt_tokens"),
            output: n("completion_tokens"),
            cached: body["prompt_tokens_details"]["cached_tokens"].as_u64(),
            reasoning: body["completion_tokens_details"]["reasoning_tokens"].as_u64(),
            ..Usage::default()
        },
        Protocol::Responses => Usage {
            input: n("input_tokens"),
            output: n("output_tokens"),
            cached: body["input_tokens_details"]["cached_tokens"].as_u64(),
            reasoning: body["output_tokens_details"]["reasoning_tokens"].as_u64(),
            ..Usage::default()
        },
        Protocol::Messages => {
            let cached = n("cache_read_input_tokens");
            let cache_write = n("cache_creation_input_tokens");
            Usage {
                input: n("input_tokens").map(|v| {
                    v.saturating_add(cached.unwrap_or(0))
                        .saturating_add(cache_write.unwrap_or(0))
                }),
                output: n("output_tokens"),
                cached,
                cache_write,
                reasoning: None,
            }
        }
        Protocol::Gemini => {
            let reasoning = n("thoughtsTokenCount");
            Usage {
                input: n("promptTokenCount"),
                cached: n("cachedContentTokenCount"),
                reasoning,
                output: n("candidatesTokenCount")
                    .map(|v| v.saturating_add(reasoning.unwrap_or(0)))
                    .or_else(|| {
                        n("totalTokenCount")
                            .zip(n("promptTokenCount"))
                            .map(|(t, p)| t.saturating_sub(p))
                    }),
                ..Usage::default()
            }
        }
    }
}

pub(crate) fn read_finish(protocol: Protocol, reason: &Value) -> Result<Finish> {
    Ok(match (protocol, reason.as_str()) {
        (Protocol::Chat, Some("stop"))
        | (Protocol::Messages, Some("end_turn"))
        | (Protocol::Gemini, Some("STOP")) => Finish::Stop,
        (Protocol::Chat, Some("length"))
        | (Protocol::Messages, Some("max_tokens"))
        | (Protocol::Gemini, Some("MAX_TOKENS")) => Finish::Length,
        (Protocol::Chat, Some("tool_calls" | "function_call"))
        | (Protocol::Messages, Some("tool_use")) => Finish::Tool,
        (Protocol::Chat, Some("content_filter"))
        | (
            Protocol::Gemini,
            Some(
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII"
                | "IMAGE_SAFETY",
            ),
        ) => Finish::Filter,
        (Protocol::Messages, Some("refusal")) => Finish::Refusal,
        (Protocol::Messages, Some("pause_turn")) => Finish::Pause,
        (Protocol::Messages, Some("stop_sequence")) => Finish::StopSequence,
        _ => bail!("unknown upstream finish reason"),
    })
}

pub(crate) fn decode_response(protocol: Protocol, value: &Value) -> Result<Completion> {
    ensure!(
        value.is_object() && value["error"].is_null(),
        "upstream returned an error object"
    );
    let (blocks, finish) = match protocol {
        Protocol::Chat => {
            let choices = array(&value["choices"])?;
            ensure!(choices.len() == 1, "expected a single Chat choice");
            (
                chat_turn(&choices[0]["message"])?.blocks,
                read_finish(protocol, &choices[0]["finish_reason"])?,
            )
        }
        Protocol::Responses => {
            let finish = match value["status"].as_str() {
                Some("completed") => Finish::Stop,
                Some("incomplete")
                    if value["incomplete_details"]["reason"] == "max_output_tokens" =>
                {
                    Finish::Length
                }
                Some("incomplete") => Finish::Filter,
                _ => bail!("Responses upstream did not complete"),
            };
            let mut blocks = vec![];
            for item in array(&value["output"])? {
                blocks.extend(responses_turn(item)?.blocks);
            }
            (blocks, finish)
        }
        Protocol::Messages => (
            messages_blocks(&value["content"])?,
            read_finish(protocol, &value["stop_reason"])?,
        ),
        Protocol::Gemini => {
            let choices = value["candidates"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            match choices {
                [choice] => (
                    if let Some(parts) = optional(&choice["content"], "parts") {
                        gemini_blocks(parts, &mut GeminiCalls::default())?
                    } else {
                        vec![]
                    },
                    read_finish(protocol, &choice["finishReason"])?,
                ),
                [] if value["promptFeedback"]["blockReason"].is_string() => {
                    (vec![], Finish::Filter)
                }
                _ => bail!("expected a single Gemini candidate"),
            }
        }
    };
    let mut completion = Completion {
        upstream_id: value[if protocol == Protocol::Gemini {
            "responseId"
        } else {
            "id"
        }]
        .as_str()
        .map(str::to_owned),
        blocks,
        usage: read_usage(
            protocol,
            &value[if protocol == Protocol::Gemini {
                "usageMetadata"
            } else {
                "usage"
            }],
        ),
        finish,
        stop_sequence: value["stop_sequence"].as_str().map(str::to_owned),
    };
    completion.infer_tools();
    completion.normalize_calls()?;
    Ok(completion)
}

pub(crate) struct Reply<'a> {
    pub id: &'a str,
    pub request: &'a ModelRequest,
    pub created: u64,
}

impl Reply<'_> {
    pub(crate) fn responses(
        &self,
        status: &str,
        output: Vec<Value>,
        usage: Option<Usage>,
        incomplete: Option<&str>,
    ) -> Value {
        let req = self.request;
        let instructions = plain_text_instructions(req);
        let tools: Vec<_> = req
            .tools
            .iter()
            .map(|t| {
                json!({"type":"function","name":t.name,"description":t.description,
            "parameters":t.schema,"strict":t.strict.unwrap_or(false)})
            })
            .collect();
        let tool_choice = match &req.choice {
            Some(Choice::Named(names)) if names.len() == 1 => {
                json!({"type":"function","name":names[0]})
            }
            Some(Choice::Named(_) | Choice::Required) => json!("required"),
            Some(Choice::None) => json!("none"),
            _ => json!("auto"),
        };
        json!({"id":self.id,"object":"response","created_at":self.created,"model":req.model,"status":status,
            "output":output,"usage":usage.map(|u| u.json(Protocol::Responses)),"incomplete_details":incomplete.map(|reason| json!({"reason":reason})),
            "error":null,"previous_response_id":req.previous,"instructions":instructions,"tools":tools,"tool_choice":tool_choice,
            "parallel_tool_calls":req.generation.parallel_tools.unwrap_or(true),"max_output_tokens":req.generation.max_tokens,
            "store":req.store,"reasoning":{"effort":req.thinking.effort,"summary":req.thinking.summary},"metadata":{}})
    }

    pub(crate) fn messages(
        &self,
        content: Vec<Value>,
        usage: Usage,
        finish: Option<Finish>,
        stop_sequence: Option<&str>,
    ) -> Value {
        json!({"id":self.id,"type":"message","model":self.request.model,"role":"assistant","content":content,
            "stop_reason":finish.map(|v| v.wire(Protocol::Messages)),"stop_sequence":stop_sequence,"usage":usage.json(Protocol::Messages)})
    }

    pub(crate) fn chat_chunk(
        &self,
        delta: Option<Value>,
        finish: Option<Finish>,
        usage: Option<Usage>,
    ) -> Value {
        let choices = delta.map(|d| vec![json!({"index":0,"delta":d,"finish_reason":finish.map(|v| v.wire(Protocol::Chat))})]).unwrap_or_default();
        let mut chunk = json!({"id":self.id,"model":self.request.model,"object":"chat.completion.chunk","created":self.created,"choices":choices});
        if self.request.chat_usage {
            chunk["usage"] = json!(usage.map(|v| v.json(Protocol::Chat)));
        }
        chunk
    }

    pub(crate) fn gemini(
        &self,
        parts: Vec<Value>,
        finish: Option<Finish>,
        usage: Option<Usage>,
    ) -> Value {
        let mut choice = json!({"index":0,"content":{"role":"model","parts":parts}});
        if let Some(finish) = finish {
            choice["finishReason"] = json!(finish.wire(Protocol::Gemini));
        }
        let mut body =
            json!({"responseId":self.id,"modelVersion":self.request.model,"candidates":[choice]});
        if let Some(usage) = usage {
            body["usageMetadata"] = usage.json(Protocol::Gemini);
        }
        body
    }
}

fn plain_text_instructions(req: &ModelRequest) -> Option<String> {
    (!req.instructions.is_empty())
        .then(|| super::request::plain_text(req.instructions.iter().flat_map(|t| &t.blocks)))
}

pub(crate) fn item_id(block: &Block) -> String {
    id(match block {
        Block::Call { .. } => "fc_arb_",
        Block::Reasoning { .. } => "rs_arb_",
        _ => "msg_arb_",
    })
}

pub(crate) fn responses_item(
    block: &Block,
    id: &str,
    status: &str,
    include_encrypted: bool,
) -> Result<Value> {
    let started = status == "in_progress";
    Ok(match block {
        Block::Text { text, .. } => {
            json!({"id":id,"type":"message","role":"assistant","status":status,"content":
            if started { vec![] } else { vec![json!({"type":"output_text","text":text,"annotations":[]})] }})
        }
        Block::Refusal(text) => {
            json!({"id":id,"type":"message","role":"assistant","status":status,"content":
            if started { vec![] } else { vec![json!({"type":"refusal","refusal":text})] }})
        }
        Block::Reasoning { text, .. } => {
            let mut item = json!({"id":id,"type":"reasoning","summary":if started || text.is_empty() { vec![] }
                else { vec![json!({"type":"summary_text","text":text})] }});
            if !started
                && include_encrypted
                && let Some(encrypted) = block
                    .native(Protocol::Responses)
                    .and_then(|v| v["encrypted_content"].as_str())
            {
                item["encrypted_content"] = json!(encrypted);
            }
            item
        }
        Block::Call {
            id: call_id,
            name,
            arguments,
            ..
        } => json!({"id":id,"type":"function_call","call_id":call_id,"name":name,
            "arguments":if started {""} else {arguments},"status":status}),
        Block::Result { .. } => bail!("unexpected tool result in completion"),
    })
}

pub(crate) fn encode_response(reply: &Reply<'_>, completion: &Completion) -> Result<Value> {
    let p = reply.request.protocol;
    let usage = completion.usage;
    let finish = completion.finish;
    let blocks = &completion.blocks;
    Ok(match p {
        Protocol::Chat => {
            json!({"id":reply.id,"object":"chat.completion","created":reply.created,"model":reply.request.model,
            "choices":[{"index":0,"message":chat_message(Role::Assistant,&blocks.iter().collect::<Vec<_>>()),"finish_reason":finish.wire(p)}],"usage":usage.json(p)})
        }
        Protocol::Responses => {
            let status = finish.wire(p);
            let output = blocks
                .iter()
                .map(|b| {
                    responses_item(
                        b,
                        &item_id(b),
                        status,
                        reply.request.include_encrypted_reasoning,
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            reply.responses(
                status,
                output,
                Some(usage),
                (status == "incomplete").then(|| finish.incomplete_reason()),
            )
        }
        Protocol::Messages => reply.messages(
            blocks
                .iter()
                .map(|b| messages_block(b, true))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect(),
            usage,
            Some(finish),
            completion.stop_sequence.as_deref(),
        ),
        Protocol::Gemini => reply.gemini(
            blocks
                .iter()
                .map(|b| gemini_part(b, &HashMap::new()))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect(),
            Some(finish),
            Some(usage),
        ),
    })
}
