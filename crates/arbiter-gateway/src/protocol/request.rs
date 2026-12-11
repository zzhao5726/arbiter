use std::collections::{HashMap, VecDeque};

use super::*;

pub(crate) fn decode_request(
    protocol: Protocol,
    model: Option<&str>,
    stream: bool,
    body: &Value,
) -> Result<ModelRequest> {
    ensure!(body.is_object(), "request must be a JSON object");
    let model = model.map_or_else(|| string(&body["model"]), Ok)?;
    ensure!(
        !model.trim().is_empty() && model.len() <= 512,
        "invalid model"
    );
    let stream = if protocol == Protocol::Gemini {
        stream
    } else {
        optional(body, "stream")
            .map(|v| v.as_bool().context("invalid stream flag"))
            .transpose()?
            .unwrap_or(false)
    };
    let mut req = ModelRequest {
        protocol,
        model: model.into(),
        stream,
        previous: None,
        store: true,
        chat_usage: body["stream_options"]["include_usage"]
            .as_bool()
            .unwrap_or(false),
        include_encrypted_reasoning: false,
        history: vec![],
        instructions: vec![],
        tools: parse_tools(protocol, body)?,
        choice: parse_choice(protocol, body)?,
        generation: parse_generation(protocol, body)?,
        thinking: parse_thinking(protocol, body)?,
    };
    match protocol {
        Protocol::Chat => {
            ensure!(
                body["n"].as_u64().unwrap_or(1) == 1,
                "only one Chat choice is supported"
            );
            for msg in array(&body["messages"])? {
                req.history.push(chat_turn(msg)?);
            }
        }
        Protocol::Responses => {
            req.previous = optional(body, "previous_response_id")
                .map(string)
                .transpose()?
                .map(str::to_owned);
            req.store = optional(body, "store")
                .map(|v| v.as_bool().context("invalid store flag"))
                .transpose()?
                .unwrap_or(true);
            req.include_encrypted_reasoning = body["include"]
                .as_array()
                .is_some_and(|values| values.iter().any(|v| v == "reasoning.encrypted_content"));
            if let Some(value) = optional(body, "instructions") {
                req.instructions
                    .push(Turn::text(Role::System, string(value)?));
            }
            if let Some(input) = optional(body, "input") {
                if let Some(text) = input.as_str() {
                    req.history.push(Turn::text(Role::User, text));
                } else {
                    for item in array(input)? {
                        req.history.push(responses_turn(item)?);
                    }
                }
            }
            ensure!(
                req.previous.is_some() || !req.instructions.is_empty() || !req.history.is_empty(),
                "missing Responses input"
            );
        }
        Protocol::Messages => {
            if let Some(system) = optional(body, "system") {
                req.instructions.push(Turn {
                    role: Role::System,
                    blocks: text_blocks(system)?,
                });
            }
            for msg in array(&body["messages"])? {
                req.history.push(Turn {
                    role: Role::parse(&msg["role"])?,
                    blocks: messages_blocks(&msg["content"])?,
                });
            }
        }
        Protocol::Gemini => {
            ensure!(
                body["generationConfig"]["candidateCount"]
                    .as_u64()
                    .unwrap_or(1)
                    == 1,
                "only one Gemini candidate is supported"
            );
            let mut calls = GeminiCalls::default();
            if let Some(system) = optional(body, "systemInstruction") {
                let blocks = gemini_blocks(&system["parts"], &mut calls)?;
                ensure!(
                    blocks.iter().all(|b| matches!(b, Block::Text { .. })),
                    "invalid Gemini system instruction"
                );
                req.instructions.push(Turn {
                    role: Role::System,
                    blocks,
                });
            }
            for content in array(&body["contents"])? {
                let role = optional(content, "role")
                    .map(Role::parse)
                    .transpose()?
                    .unwrap_or(Role::User);
                req.history.push(Turn {
                    role,
                    blocks: gemini_blocks(&content["parts"], &mut calls)?,
                });
            }
        }
    }
    Ok(req)
}

fn text_blocks(value: &Value) -> Result<Vec<Block>> {
    if let Some(text) = value.as_str() {
        return Ok(vec![Block::text(text)]);
    }
    array(value)?
        .iter()
        .map(|v| {
            Ok(match v["type"].as_str() {
                Some("text" | "input_text" | "output_text") => Block::text(string(&v["text"])?),
                Some("refusal") => Block::Refusal(string(&v["refusal"])?.into()),
                _ => bail!("unsupported content block"),
            })
        })
        .collect()
}

pub(super) fn chat_turn(msg: &Value) -> Result<Turn> {
    if msg["role"] == "tool" || msg["role"] == "function" {
        let legacy = msg["role"] == "function";
        return Ok(Turn {
            role: Role::User,
            blocks: vec![Block::Result {
                id: string(&msg[if legacy { "name" } else { "tool_call_id" }])?.into(),
                name: msg["name"].as_str().map(str::to_owned),
                output: if msg["content"].is_array() {
                    json!(plain_text(text_blocks(&msg["content"])?.iter()))
                } else {
                    msg["content"].clone()
                },
                is_error: false,
            }],
        });
    }
    let mut blocks = vec![];
    if let Some(text) = msg["reasoning_content"]
        .as_str()
        .or(msg["reasoning"].as_str())
    {
        blocks.push(Block::Reasoning {
            text: text.into(),
            native: None,
        });
    }
    if let Some(content) = optional(msg, "content") {
        blocks.extend(text_blocks(content)?);
    }
    if let Some(text) = msg["refusal"].as_str() {
        blocks.push(Block::Refusal(text.into()));
    }
    if let Some(calls) = optional(msg, "tool_calls") {
        for call in array(calls)? {
            ensure!(
                call["type"].as_str().unwrap_or("function") == "function",
                "unsupported Chat tool type"
            );
            blocks.push(call_block(
                &call["id"],
                &call["function"]["name"],
                &call["function"]["arguments"],
                None,
            )?);
        }
    }
    if let Some(call) = optional(msg, "function_call") {
        blocks.push(call_block(
            &call["name"],
            &call["name"],
            &call["arguments"],
            None,
        )?);
    }
    Ok(Turn {
        role: Role::parse(&msg["role"])?,
        blocks,
    })
}

fn call_block(id: &Value, name: &Value, args: &Value, native: Option<Native>) -> Result<Block> {
    let arguments = if let Some(text) = args.as_str() {
        text.into()
    } else if args.is_object() {
        args.to_string()
    } else {
        bail!("invalid function arguments");
    };
    Ok(Block::Call {
        id: string(id)?.into(),
        name: string(name)?.into(),
        arguments,
        native,
    })
}

pub(crate) fn responses_turn(item: &Value) -> Result<Turn> {
    let typ = item["type"].as_str().unwrap_or("message");
    let (role, blocks) = match typ {
        "message" => (Role::parse(&item["role"])?, text_blocks(&item["content"])?),
        "function_call" => (
            Role::Assistant,
            vec![call_block(
                &item["call_id"],
                &item["name"],
                &item["arguments"],
                None,
            )?],
        ),
        "function_call_output" => (
            Role::User,
            vec![Block::Result {
                id: string(&item["call_id"])?.into(),
                name: None,
                output: if item["output"].is_array() {
                    json!(plain_text(text_blocks(&item["output"])?.iter()))
                } else {
                    item["output"].clone()
                },
                is_error: false,
            }],
        ),
        "reasoning" => {
            let values = optional(item, "content")
                .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                .or(optional(item, "summary"));
            let text = values
                .map(array)
                .transpose()?
                .unwrap_or_default()
                .iter()
                .map(|part| string(&part["text"]))
                .collect::<Result<Vec<_>>>()?
                .join("\n");
            let native = item["id"].is_string().then(|| Native {
                protocol: Protocol::Responses,
                data: item.clone(),
            });
            (Role::Assistant, vec![Block::Reasoning { text, native }])
        }
        _ => bail!("unsupported Responses input item"),
    };
    Ok(Turn { role, blocks })
}

pub(crate) fn messages_blocks(content: &Value) -> Result<Vec<Block>> {
    if content.is_string() {
        return text_blocks(content);
    }
    array(content)?
        .iter()
        .map(|part| {
            Ok(match part["type"].as_str() {
                Some("text") => Block::text(string(&part["text"])?),
                Some("thinking" | "redacted_thinking") => Block::Reasoning {
                    text: part["thinking"].as_str().unwrap_or_default().into(),
                    native: Some(Native {
                        protocol: Protocol::Messages,
                        data: part.clone(),
                    }),
                },
                Some("tool_use") => call_block(&part["id"], &part["name"], &part["input"], None)?,
                Some("tool_result") => Block::Result {
                    id: string(&part["tool_use_id"])?.into(),
                    name: None,
                    output: if part["content"].is_array() {
                        json!(plain_text(text_blocks(&part["content"])?.iter()))
                    } else {
                        part["content"].clone()
                    },
                    is_error: part["is_error"].as_bool().unwrap_or(false),
                },
                _ => bail!("unsupported Messages content block"),
            })
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct GeminiCalls(HashMap<String, VecDeque<String>>);

pub(crate) fn gemini_blocks(parts: &Value, calls: &mut GeminiCalls) -> Result<Vec<Block>> {
    array(parts)?
        .iter()
        .map(|part| {
            let native = part["thoughtSignature"].as_str().map(|v| Native {
                protocol: Protocol::Gemini,
                data: json!(v),
            });
            Ok(if let Some(call) = optional(part, "functionCall") {
                let name = string(&call["name"])?;
                let call_id = call["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| id("call_arb_"));
                calls
                    .0
                    .entry(name.into())
                    .or_default()
                    .push_back(call_id.clone());
                call_block(
                    &json!(call_id),
                    &call["name"],
                    &optional(call, "args").cloned().unwrap_or_else(|| json!({})),
                    native,
                )?
            } else if let Some(result) = optional(part, "functionResponse") {
                let name = string(&result["name"])?;
                let pending = calls.0.entry(name.into()).or_default();
                let call_id = if let Some(id) = result["id"].as_str() {
                    if let Some(index) = pending.iter().position(|v| v == id) {
                        pending.remove(index);
                    }
                    id.to_owned()
                } else {
                    pending
                        .pop_front()
                        .context("Gemini functionResponse has no matching call")?
                };
                Block::Result {
                    id: call_id,
                    name: Some(name.into()),
                    output: result["response"].clone(),
                    is_error: false,
                }
            } else if part["thought"] == true || (native.is_some() && part["text"].is_null()) {
                Block::Reasoning {
                    text: part["text"].as_str().unwrap_or_default().into(),
                    native,
                }
            } else if let Some(text) = part["text"].as_str() {
                Block::Text {
                    text: text.into(),
                    native,
                }
            } else {
                bail!("unsupported Gemini part");
            })
        })
        .collect()
}

fn parse_tools(protocol: Protocol, body: &Value) -> Result<Vec<Tool>> {
    let mut tools = vec![];
    let Some(raw) = optional(body, "tools") else {
        return Ok(tools);
    };
    for item in array(raw)? {
        let declarations = match protocol {
            Protocol::Chat if item["type"] == "function" => std::slice::from_ref(&item["function"]),
            Protocol::Responses if item["type"] == "function" => std::slice::from_ref(item),
            Protocol::Messages if item.get("input_schema").is_some() => std::slice::from_ref(item),
            Protocol::Gemini => array(&item["functionDeclarations"])?,
            _ => bail!("only function tools are supported"),
        };
        for tool in declarations {
            let schema = match protocol {
                Protocol::Messages => optional(tool, "input_schema"),
                Protocol::Gemini => {
                    optional(tool, "parametersJsonSchema").or(optional(tool, "parameters"))
                }
                _ => optional(tool, "parameters"),
            };
            tools.push(Tool {
                name: string(&tool["name"])?.into(),
                description: tool["description"].as_str().map(str::to_owned),
                schema: schema
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}})),
                strict: tool["strict"].as_bool(),
            });
        }
    }
    Ok(tools)
}

fn parse_choice(protocol: Protocol, body: &Value) -> Result<Option<Choice>> {
    let Some(raw) = (if protocol == Protocol::Gemini {
        optional(&body["toolConfig"], "functionCallingConfig")
    } else {
        optional(body, "tool_choice")
    }) else {
        return Ok(None);
    };
    let mode = raw.as_str().or(raw[if protocol == Protocol::Gemini {
        "mode"
    } else {
        "type"
    }]
    .as_str());
    Ok(Some(match mode {
        Some("auto" | "AUTO" | "VALIDATED" | "MODE_UNSPECIFIED") => Choice::Auto,
        Some("none" | "NONE") => Choice::None,
        Some("required" | "any") => Choice::Required,
        Some("ANY") => match optional(raw, "allowedFunctionNames")
            .map(array)
            .transpose()?
        {
            Some(names) if !names.is_empty() => Choice::Named(
                names
                    .iter()
                    .map(|v| string(v).map(str::to_owned))
                    .collect::<Result<_>>()?,
            ),
            _ => Choice::Required,
        },
        Some("function" | "tool") => Choice::Named(vec![
            string(match protocol {
                Protocol::Chat => &raw["function"]["name"],
                _ => &raw["name"],
            })?
            .into(),
        ]),
        _ => bail!("unsupported tool choice"),
    }))
}

fn parse_generation(protocol: Protocol, body: &Value) -> Result<Generation> {
    let g = if protocol == Protocol::Gemini {
        &body["generationConfig"]
    } else {
        body
    };
    let (max, top_p, top_k, stop) = match protocol {
        Protocol::Gemini => ("maxOutputTokens", "topP", "topK", "stopSequences"),
        Protocol::Responses => ("max_output_tokens", "top_p", "top_k", "stop"),
        Protocol::Chat => ("max_completion_tokens", "top_p", "top_k", "stop"),
        Protocol::Messages => ("max_tokens", "top_p", "top_k", "stop_sequences"),
    };
    let stop = optional(g, stop)
        .map(|v| {
            if let Some(s) = v.as_str() {
                Ok(vec![s.to_owned()])
            } else {
                array(v)?
                    .iter()
                    .map(|v| string(v).map(str::to_owned))
                    .collect::<Result<_>>()
            }
        })
        .transpose()?;
    Ok(Generation {
        max_tokens: g[max].as_u64().or(g["max_tokens"].as_u64()),
        temperature: g["temperature"].as_f64(),
        top_p: g[top_p].as_f64(),
        top_k: g[top_k].as_u64(),
        stop,
        parallel_tools: body["parallel_tool_calls"].as_bool().or_else(|| {
            body["tool_choice"]["disable_parallel_tool_use"]
                .as_bool()
                .map(|v| !v)
        }),
    })
}

fn parse_thinking(protocol: Protocol, body: &Value) -> Result<Thinking> {
    let mut t = Thinking::default();
    match protocol {
        Protocol::Chat => {
            t.effort = optional(body, "reasoning_effort")
                .map(string)
                .transpose()?
                .map(str::to_owned)
        }
        Protocol::Responses => {
            t.effort = optional(&body["reasoning"], "effort")
                .map(string)
                .transpose()?
                .map(str::to_owned);
            t.summary = body["reasoning"]["summary"].as_str().map(str::to_owned);
        }
        Protocol::Messages => {
            if let Some(thinking) = optional(body, "thinking") {
                let kind = string(&thinking["type"])?;
                ensure!(
                    matches!(kind, "enabled" | "disabled" | "adaptive"),
                    "invalid thinking type"
                );
                t.enabled = Some(kind != "disabled");
                t.adaptive = kind == "adaptive";
                t.budget = thinking["budget_tokens"].as_i64();
                t.effort = body["output_config"]["effort"].as_str().map(str::to_owned);
            }
        }
        Protocol::Gemini => {
            let thinking = &body["generationConfig"]["thinkingConfig"];
            t.effort = thinking["thinkingLevel"]
                .as_str()
                .map(str::to_ascii_lowercase);
            t.budget = thinking["thinkingBudget"].as_i64();
            t.enabled = thinking["includeThoughts"].as_bool();
        }
    }
    Ok(t)
}

pub(super) fn plain_text<'a>(blocks: impl Iterator<Item = &'a Block>) -> String {
    blocks
        .filter_map(|b| match b {
            Block::Text { text: t, .. } | Block::Refusal(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn chat_message(role: Role, blocks: &[&Block]) -> Value {
    let mut msg = json!({"role":role.wire(),"content":null});
    let (mut text, mut refusal, mut thinking, mut calls) =
        (String::new(), String::new(), String::new(), vec![]);
    for block in blocks {
        match block {
            Block::Text { text: t, .. } => text.push_str(t),
            Block::Refusal(t) => refusal.push_str(t),
            Block::Reasoning { text, .. } => thinking.push_str(text),
            Block::Call {
                id,
                name,
                arguments,
                ..
            } => calls.push(
                json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}}),
            ),
            Block::Result { .. } => (),
        }
    }
    if !text.is_empty() || role != Role::Assistant {
        msg["content"] = json!(text);
    }
    if !refusal.is_empty() {
        msg["refusal"] = json!(refusal);
    }
    if !thinking.is_empty() {
        msg["reasoning_content"] = json!(thinking);
    }
    if !calls.is_empty() {
        msg["tool_calls"] = json!(calls);
    }
    msg
}

pub(super) fn messages_block(block: &Block, result: bool) -> Result<Option<Value>> {
    Ok(Some(match block {
        Block::Text { text, .. } | Block::Refusal(text) => json!({"type":"text","text":text}),
        Block::Reasoning { text, .. } => match block.native(Protocol::Messages) {
            Some(native)
                if result
                    || native["type"] == "redacted_thinking"
                    || native["signature"].as_str().is_some_and(|v| !v.is_empty()) =>
            {
                native.clone()
            }
            // Never invent a provider signature. Foreign thought is not a signed history block.
            _ if result => json!({"type":"thinking","thinking":text,"signature":""}),
            _ if !text.is_empty() => {
                json!({"type":"text","text":format!("[Prior reasoning]\n{text}")})
            }
            _ => return Ok(None),
        },
        Block::Call {
            id,
            name,
            arguments: args,
            ..
        } => json!({"type":"tool_use","id":id,"name":name,"input":arguments(args)?}),
        Block::Result {
            id,
            output,
            is_error,
            ..
        } => {
            json!({"type":"tool_result","tool_use_id":id,"content":output_text(output),"is_error":is_error})
        }
    }))
}

pub(crate) fn gemini_part(block: &Block, names: &HashMap<&str, &str>) -> Result<Option<Value>> {
    let mut part = match block {
        Block::Text { text, .. } | Block::Refusal(text) => json!({"text":text}),
        Block::Reasoning { text, .. }
            if !text.is_empty() || block.native(Protocol::Gemini).is_some() =>
        {
            json!({"text":text,"thought":true})
        }
        Block::Reasoning { .. } => return Ok(None),
        Block::Call {
            id,
            name,
            arguments: args,
            ..
        } => json!({"functionCall":{"id":id,"name":name,"args":arguments(args)?}}),
        Block::Result {
            id,
            name,
            output,
            is_error,
        } => {
            let name = name
                .as_deref()
                .or_else(|| names.get(id.as_str()).copied())
                .context("function response has no matching call")?;
            let response = if output.is_object() && !is_error {
                output.clone()
            } else if *is_error {
                json!({"error":output})
            } else if let Some(parsed) = output
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .filter(Value::is_object)
            {
                parsed
            } else {
                json!({"output":output})
            };
            json!({"functionResponse":{"id":id,"name":name,"response":response}})
        }
    };
    if let Some(signature) = block.native(Protocol::Gemini) {
        part["thoughtSignature"] = signature.clone();
    }
    Ok(Some(part))
}

fn tool_output_text(output: &Value, is_error: bool) -> String {
    let text = output_text(output);
    if is_error {
        format!("[Tool error]\n{text}")
    } else {
        text
    }
}

fn push_content(list: &mut Vec<Value>, role: &str, field: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = list.last_mut().filter(|v| v["role"] == role) {
        if let Some(existing) = last[field].as_array_mut() {
            existing.extend(parts);
        }
    } else {
        list.push(json!({"role":role, (field):parts}));
    }
}

pub(crate) fn encode_request(
    req: &ModelRequest,
    protocol: Protocol,
    model: &str,
    history: &[Turn],
    previous: Option<&str>,
) -> Result<Value> {
    let turns = req.instructions.iter().chain(history);
    let mut body = match protocol {
        Protocol::Chat => {
            let mut messages = vec![];
            // Responses separates assistant text/reasoning/tool items; Chat combines them in one turn.
            let mut assistant = vec![];
            for turn in turns {
                if turn.role == Role::Assistant {
                    assistant.extend(turn.blocks.iter());
                    continue;
                }
                if !assistant.is_empty() {
                    messages.push(chat_message(Role::Assistant, &assistant));
                    assistant.clear();
                }
                let mut content = vec![];
                for block in &turn.blocks {
                    if let Block::Result {
                        id,
                        output,
                        is_error,
                        ..
                    } = block
                    {
                        if !content.is_empty() {
                            messages.push(chat_message(turn.role, &content));
                            content.clear();
                        }
                        messages.push(json!({"role":"tool","tool_call_id":id,"content":tool_output_text(output, *is_error)}));
                    } else {
                        content.push(block);
                    }
                }
                if !content.is_empty() {
                    messages.push(chat_message(turn.role, &content));
                }
            }
            if !assistant.is_empty() {
                messages.push(chat_message(Role::Assistant, &assistant));
            }
            let mut body = json!({"model":model,"messages":messages,"stream":req.stream});
            if req.stream {
                body["stream_options"] = json!({"include_usage":true});
            }
            body
        }
        Protocol::Responses => {
            let mut input = vec![];
            for turn in history {
                for block in &turn.blocks {
                    let item = match block {
                        Block::Text { text, .. } => {
                            json!({"type":"message","role":turn.role.wire(),"content":[{
                            "type":if turn.role == Role::Assistant {"output_text"} else {"input_text"},"text":text}]})
                        }
                        Block::Refusal(text) => {
                            json!({"type":"message","role":turn.role.wire(),"content":[{"type":"refusal","refusal":text}]})
                        }
                        Block::Reasoning { text, .. } => match block.native(protocol) {
                            Some(native) if native["encrypted_content"].is_string() => {
                                native.clone()
                            }
                            _ if !text.is_empty() => {
                                json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":format!("[Prior reasoning]\n{text}")}]})
                            }
                            _ => continue,
                        },
                        Block::Call {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments})
                        }
                        Block::Result {
                            id,
                            output,
                            is_error,
                            ..
                        } => {
                            json!({"type":"function_call_output","call_id":id,"output":tool_output_text(output, *is_error)})
                        }
                    };
                    input.push(item);
                }
            }
            let mut body =
                json!({"model":model,"input":input,"stream":req.stream,"store":req.store});
            if let Some(previous) = previous {
                body["previous_response_id"] = json!(previous);
            }
            if req.include_encrypted_reasoning {
                body["include"] = json!(["reasoning.encrypted_content"]);
            }
            let instructions = plain_text(req.instructions.iter().flat_map(|t| t.blocks.iter()));
            if !instructions.is_empty() {
                body["instructions"] = json!(instructions);
            }
            body
        }
        Protocol::Messages | Protocol::Gemini => {
            let mut messages = vec![];
            let mut system = vec![];
            let mut names = HashMap::new();
            for turn in turns {
                if matches!(turn.role, Role::System | Role::Developer) {
                    system.extend(turn.blocks.iter());
                    continue;
                }
                if protocol == Protocol::Messages {
                    let parts = turn
                        .blocks
                        .iter()
                        .map(|b| messages_block(b, false))
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .flatten()
                        .collect();
                    push_content(&mut messages, turn.role.wire(), "content", parts);
                } else {
                    let mut parts = vec![];
                    for block in &turn.blocks {
                        if let Block::Call { id, name, .. } = block {
                            names.insert(id.as_str(), name.as_str());
                        }
                        if let Some(part) = gemini_part(block, &names)? {
                            parts.push(part);
                        }
                    }
                    push_content(
                        &mut messages,
                        if turn.role == Role::Assistant {
                            "model"
                        } else {
                            "user"
                        },
                        "parts",
                        parts,
                    );
                }
            }
            let system = plain_text(system.into_iter());
            if protocol == Protocol::Messages {
                let mut body = json!({"model":model,"messages":messages,"stream":req.stream,"max_tokens":4096});
                if !system.is_empty() {
                    body["system"] = json!(system);
                }
                body
            } else {
                let mut body = json!({"contents":messages});
                if !system.is_empty() {
                    body["systemInstruction"] = json!({"parts":[{"text":system}]});
                }
                body
            }
        }
    };
    set_tools(&mut body, protocol, req)?;
    set_generation(&mut body, protocol, req);
    Ok(body)
}

fn set_tools(body: &mut Value, protocol: Protocol, req: &ModelRequest) -> Result<()> {
    let named = match &req.choice {
        Some(Choice::Named(names)) => Some(names),
        _ => None,
    };
    if let Some(names) = named {
        ensure!(
            names
                .iter()
                .all(|name| req.tools.iter().any(|tool| &tool.name == name)),
            "unknown named function"
        );
    }
    let tools = req
        .tools
        .iter()
        .filter(|t| {
            !(protocol != Protocol::Gemini
                && named.is_some_and(|names| names.len() > 1 && !names.contains(&t.name)))
        })
        .map(|t| {
            let key = match protocol {
                Protocol::Messages => "input_schema",
                Protocol::Gemini => "parametersJsonSchema",
                _ => "parameters",
            };
            let mut tool = json!({"name":t.name,(key):t.schema});
            if let Some(description) = &t.description {
                tool["description"] = json!(description);
            }
            if matches!(
                protocol,
                Protocol::Chat | Protocol::Responses | Protocol::Messages
            ) && let Some(strict) = t.strict
            {
                tool["strict"] = json!(strict);
            }
            match protocol {
                Protocol::Chat => json!({"type":"function","function":tool}),
                Protocol::Responses => {
                    tool["type"] = json!("function");
                    tool
                }
                _ => tool,
            }
        })
        .collect::<Vec<_>>();
    if !tools.is_empty() {
        body["tools"] = if protocol == Protocol::Gemini {
            json!([{"functionDeclarations":tools}])
        } else {
            json!(tools)
        };
    }
    if let Some(choice) = &req.choice {
        let name = match choice {
            Choice::Named(names) if names.len() == 1 => names.first(),
            _ => None,
        };
        let required = matches!(choice, Choice::Required | Choice::Named(_));
        let none = matches!(choice, Choice::None);
        match protocol {
            Protocol::Chat | Protocol::Responses => {
                body["tool_choice"] = if let Some(name) = name {
                    if protocol == Protocol::Chat {
                        json!({"type":"function","function":{"name":name}})
                    } else {
                        json!({"type":"function","name":name})
                    }
                } else {
                    json!(if none {
                        "none"
                    } else if required {
                        "required"
                    } else {
                        "auto"
                    })
                };
            }
            Protocol::Messages => {
                body["tool_choice"] = if let Some(name) = name {
                    json!({"type":"tool","name":name})
                } else {
                    json!({"type":if none { "none" } else if required { "any" } else { "auto" }})
                };
            }
            Protocol::Gemini => {
                let mut config =
                    json!({"mode":if none { "NONE" } else if required { "ANY" } else { "AUTO" }});
                if let Some(names) = named {
                    config["allowedFunctionNames"] = json!(names);
                }
                body["toolConfig"] = json!({"functionCallingConfig":config});
            }
        }
    }
    if !req.tools.is_empty()
        && let Some(parallel) = req.generation.parallel_tools
    {
        match protocol {
            Protocol::Chat | Protocol::Responses => body["parallel_tool_calls"] = json!(parallel),
            Protocol::Messages if !parallel && body["tool_choice"]["type"] != "none" => {
                if body["tool_choice"].is_null() {
                    body["tool_choice"] = json!({"type":"auto"});
                }
                body["tool_choice"]["disable_parallel_tool_use"] = json!(true);
            }
            _ => (),
        }
    }
    Ok(())
}

fn set_generation(body: &mut Value, protocol: Protocol, req: &ModelRequest) {
    let g = &req.generation;
    let t = &req.thinking;
    let effort = t.effort.as_deref().or_else(|| match t.budget {
        Some(0) => Some("none"),
        Some(1..=2048) => Some("low"),
        Some(2049..=8192) => Some("medium"),
        Some(8193..) => Some("high"),
        _ if t.enabled == Some(true) => Some("medium"),
        _ => None,
    });
    let budget = t.budget.or_else(|| match effort {
        Some("none") => Some(0),
        Some("minimal" | "low") => Some(1024),
        Some("medium") => Some(4096),
        Some("high" | "xhigh" | "max") => Some(8192),
        _ if t.enabled == Some(true) => Some(4096),
        _ => None,
    });
    let mut config = json!({});
    let dest = if protocol == Protocol::Gemini {
        &mut config
    } else {
        &mut *body
    };
    let (max, top_p, top_k, stop) = match protocol {
        Protocol::Chat => ("max_completion_tokens", "top_p", None, Some("stop")),
        Protocol::Responses => ("max_output_tokens", "top_p", None, None),
        Protocol::Messages => ("max_tokens", "top_p", Some("top_k"), Some("stop_sequences")),
        Protocol::Gemini => (
            "maxOutputTokens",
            "topP",
            Some("topK"),
            Some("stopSequences"),
        ),
    };
    if let Some(value) = g.max_tokens {
        dest[max] = json!(value);
    }
    if let Some(value) = g.temperature {
        dest["temperature"] = json!(value);
    }
    if let Some(value) = g.top_p {
        dest[top_p] = json!(value);
    }
    if let (Some(key), Some(value)) = (top_k, g.top_k) {
        dest[key] = json!(value);
    }
    if let (Some(key), Some(value)) = (stop, &g.stop) {
        dest[key] = json!(value);
    }
    match protocol {
        Protocol::Chat => {
            if let Some(effort) = effort {
                body["reasoning_effort"] = json!(effort);
            }
        }
        Protocol::Responses => {
            if let Some(effort) = effort {
                body["reasoning"]["effort"] = json!(effort);
            }
            if let Some(summary) = &t.summary {
                body["reasoning"]["summary"] = json!(summary);
            }
        }
        Protocol::Messages => {
            if t.adaptive {
                body["thinking"] = json!({"type":"adaptive"});
                if let Some(effort) = &t.effort {
                    body["output_config"]["effort"] = json!(effort);
                }
            } else if t.enabled == Some(false) || budget == Some(0) {
                body["thinking"] = json!({"type":"disabled"});
            } else if let Some(budget) = budget {
                let budget = budget.max(1024);
                body["thinking"] = json!({"type":"enabled","budget_tokens":budget});
                if g.max_tokens.is_none() {
                    body[max] = json!(4096_i64.max(budget.saturating_add(1024)));
                }
            }
        }
        Protocol::Gemini => {
            if let Some(level) = &t.effort
                && t.budget.is_none()
                && req.protocol == Protocol::Gemini
            {
                config["thinkingConfig"]["thinkingLevel"] = json!(level.to_ascii_uppercase());
            } else if let Some(budget) = budget {
                config["thinkingConfig"]["thinkingBudget"] = json!(budget);
            }
            if let Some(enabled) = t
                .enabled
                .or_else(|| budget.map(|v| v != 0))
                .or_else(|| t.summary.as_ref().map(|_| true))
            {
                config["thinkingConfig"]["includeThoughts"] = json!(enabled);
            }
            if config.as_object().is_some_and(|obj| !obj.is_empty()) {
                body["generationConfig"] = config;
            }
        }
    }
}
