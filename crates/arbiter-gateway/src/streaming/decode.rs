use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{Progress, WireEvent};
use crate::protocol::{
    Block, Finish, GeminiCalls, Protocol, Usage, array, decode_response, gemini_blocks, id,
    messages_blocks, read_finish, read_usage, responses_turn, string,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Text,
    Reasoning,
    Refusal,
    Call,
}

impl Kind {
    fn block(self) -> Block {
        match self {
            Self::Text => Block::text(""),
            Self::Refusal => Block::Refusal(String::new()),
            Self::Reasoning => Block::Reasoning {
                text: String::new(),
                native: None,
            },
            Self::Call => Block::Call {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
                native: None,
            },
        }
    }
}

pub(crate) struct Decoder {
    protocol: Protocol,
    pub(super) progress: Progress,
    /// Provider wire indexes may be sparse; the canonical order is first appearance.
    indexed: HashMap<(u64, u64, Kind), usize>,
    current_text: Option<(Kind, usize)>,
    gemini_calls: GeminiCalls,
}

impl Decoder {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            progress: Progress {
                slots: vec![],
                changes: Default::default(),
                upstream_id: None,
                usage: Usage::default(),
                finish: None,
                stop_sequence: None,
                done: false,
            },
            indexed: HashMap::new(),
            current_text: None,
            gemini_calls: GeminiCalls::default(),
        }
    }

    pub fn done(&self) -> bool {
        self.progress.done
    }

    pub fn completion(&self) -> Result<crate::protocol::Completion> {
        self.progress.completion()
    }

    pub fn usage(&self) -> Usage {
        self.progress.usage
    }

    pub fn eof(&mut self) -> Result<()> {
        // Gemini has no separate terminal frame. Some Chat-compatible servers omit [DONE].
        ensure!(
            matches!(self.protocol, Protocol::Chat | Protocol::Gemini),
            "missing terminal upstream event"
        );
        self.progress.finish()
    }

    pub fn accept(&mut self, event: WireEvent) -> Result<()> {
        if self.protocol == Protocol::Chat && event.data.trim() == "[DONE]" {
            return self.progress.finish();
        }
        let data: Value = serde_json::from_str(&event.data)?;
        if let Some(outcome) = crate::upstream::error_payload(&data, hyper::StatusCode::OK, None) {
            return Err(crate::upstream::UpstreamSignal(outcome).into());
        }
        let kind = data["type"]
            .as_str()
            .or(event.name.as_deref())
            .unwrap_or("");
        ensure!(
            data.is_object()
                && data["error"].is_null()
                && kind != "error"
                && event.name.as_deref() != Some("error"),
            "upstream stream error"
        );
        match self.protocol {
            Protocol::Chat => self.chat(&data),
            Protocol::Responses => self.responses(kind, &data),
            Protocol::Messages => self.messages(kind, &data),
            Protocol::Gemini => self.gemini(&data),
        }
    }

    fn text_index(&mut self, kind: Kind) -> Result<usize> {
        if let Some((prev, index)) = self.current_text.take() {
            if kind == prev {
                self.current_text = Some((prev, index));
                return Ok(index);
            }
            self.progress.close(index);
        }
        let index = self.progress.push(kind.block())?;
        self.current_text = Some((kind, index));
        Ok(index)
    }

    fn close_text(&mut self) {
        if let Some((_, index)) = self.current_text.take() {
            self.progress.close(index);
        }
    }

    fn indexed(&mut self, key: (u64, u64, Kind), new: Block) -> Result<usize> {
        if let Some(index) = self.indexed.get(&key) {
            return Ok(*index);
        }
        let index = self.progress.push(new)?;
        self.indexed.insert(key, index);
        Ok(index)
    }

    fn chat(&mut self, body: &Value) -> Result<()> {
        self.progress.metadata(Protocol::Chat, body);
        let choices = array(&body["choices"])?;
        if choices.is_empty() {
            return Ok(());
        }
        ensure!(
            choices.len() == 1 && choices[0]["index"].as_u64().unwrap_or(0) == 0,
            "unexpected Chat choice index"
        );
        let choice = &choices[0];
        let delta = &choice["delta"];
        for (kind, value) in [
            (
                Kind::Reasoning,
                delta["reasoning_content"]
                    .as_str()
                    .or(delta["reasoning"].as_str()),
            ),
            (Kind::Text, delta["content"].as_str()),
            (Kind::Refusal, delta["refusal"].as_str()),
        ] {
            if let Some(text) = value.filter(|text| !text.is_empty()) {
                let index = self.text_index(kind)?;
                self.progress.delta(index, text)?;
            }
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            self.close_text();
            for call in calls {
                let wire_index = call["index"].as_u64().context("invalid Chat tool index")?;
                ensure!(
                    call["type"].as_str().unwrap_or("function") == "function",
                    "unsupported streamed tool type"
                );
                self.chat_call(wire_index, call["id"].as_str(), &call["function"])?;
            }
        }
        if delta["function_call"].is_object() {
            self.close_text();
            self.chat_call(u64::MAX, None, &delta["function_call"])?;
        }
        if choice["finish_reason"].is_string() {
            self.progress.finish = Some(read_finish(Protocol::Chat, &choice["finish_reason"])?);
        }
        Ok(())
    }

    fn chat_call(
        &mut self,
        wire_index: u64,
        upstream_id: Option<&str>,
        function: &Value,
    ) -> Result<()> {
        let index = self.indexed((wire_index, 0, Kind::Call), Kind::Call.block())?;
        self.progress.update(index, |b| {
            let Block::Call {
                id: call_id,
                name,
                arguments,
                ..
            } = b
            else {
                bail!("invalid tool block")
            };
            if let Some(id) = upstream_id {
                *call_id = id.into();
            }
            if wire_index == u64::MAX && call_id.is_empty() {
                *call_id = id("call_arb_");
            }
            if let Some(delta) = function["name"].as_str() {
                name.push_str(delta);
            }
            if let Some(delta) = function["arguments"].as_str() {
                arguments.push_str(delta);
            }
            Ok(())
        })
    }

    fn messages(&mut self, kind: &str, data: &Value) -> Result<()> {
        let key = || {
            data["index"]
                .as_u64()
                .context("invalid Messages block index")
                .map(|i| (i, 0, Kind::Text))
        };
        match kind {
            "message_start" => {
                self.progress.metadata(Protocol::Messages, &data["message"]);
                for (i, block) in messages_blocks(&data["message"]["content"])?
                    .into_iter()
                    .enumerate()
                {
                    self.indexed((i as u64, 0, Kind::Text), block)?;
                }
            }
            "content_block_start" => {
                let mut block = messages_blocks(&json!([data["content_block"]]))?
                    .pop()
                    .context("missing Messages block")?;
                if let Block::Call { arguments, .. } = &mut block
                    && data["content_block"]["input"]
                        .as_object()
                        .is_some_and(|o| o.is_empty())
                {
                    arguments.clear();
                }
                let key = key()?;
                ensure!(
                    !self.indexed.contains_key(&key),
                    "duplicate Messages block index"
                );
                self.indexed(key, block)?;
            }
            "content_block_delta" => {
                let delta = &data["delta"];
                let index = *self
                    .indexed
                    .get(&key()?)
                    .context("Messages delta without block start")?;
                match delta["type"].as_str() {
                    Some("text_delta") => self.progress.delta(index, string(&delta["text"])?)?,
                    Some("thinking_delta" | "signature_delta") => {
                        self.progress.update(index, |b| {
                            let Block::Reasoning {
                                text,
                                native: Some(native),
                            } = b
                            else {
                                bail!("invalid Messages thinking block")
                            };
                            if delta["type"] == "thinking_delta" {
                                text.push_str(string(&delta["thinking"])?);
                            } else {
                                let mut signature = native.data["signature"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned();
                                signature.push_str(string(&delta["signature"])?);
                                native.data["signature"] = json!(signature);
                            }
                            Ok(())
                        })?
                    }
                    Some("input_json_delta") => self
                        .progress
                        .delta(index, string(&delta["partial_json"])?)?,
                    Some("citations_delta") => (),
                    _ => bail!("unsupported Messages stream delta"),
                }
            }
            "content_block_stop" => {
                let index = *self
                    .indexed
                    .get(&key()?)
                    .context("Messages stop without block start")?;
                self.progress.update(index, |b| {
                    if let Block::Reasoning {
                        text,
                        native: Some(native),
                    } = b
                        && native.data["type"] == "thinking"
                    {
                        native.data["thinking"] = json!(text);
                    }
                    Ok(())
                })?;
                self.progress.close(index);
            }
            "message_delta" => {
                self.progress
                    .usage
                    .merge(read_usage(Protocol::Messages, &data["usage"]));
                let delta = &data["delta"];
                if !delta["stop_reason"].is_null() {
                    self.progress.finish =
                        Some(read_finish(Protocol::Messages, &delta["stop_reason"])?);
                }
                self.progress.stop_sequence = delta["stop_sequence"].as_str().map(str::to_owned);
            }
            "message_stop" => self.progress.finish()?,
            _ => (),
        }
        Ok(())
    }

    fn gemini(&mut self, data: &Value) -> Result<()> {
        self.progress.metadata(Protocol::Gemini, data);
        if data["promptFeedback"]["blockReason"].is_string() {
            self.progress.finish = Some(Finish::Filter);
        }
        let Some(candidates) = data["candidates"].as_array() else {
            return Ok(());
        };
        if candidates.is_empty() {
            return Ok(());
        }
        ensure!(
            candidates.len() == 1 && candidates[0]["index"].as_u64().unwrap_or(0) == 0,
            "unexpected Gemini candidate index"
        );
        let candidate = &candidates[0];
        if !candidate["content"]["parts"].is_null() {
            for block in gemini_blocks(&candidate["content"]["parts"], &mut self.gemini_calls)? {
                match block {
                    Block::Text {
                        ref text,
                        native: None,
                    } => {
                        let index = self.text_index(Kind::Text)?;
                        self.progress.delta(index, text)?;
                    }
                    Block::Reasoning {
                        ref text,
                        native: None,
                    } => {
                        let index = self.text_index(Kind::Reasoning)?;
                        self.progress.delta(index, text)?;
                    }
                    _ => {
                        self.close_text();
                        let index = self.progress.push(block)?;
                        self.progress.close(index);
                    }
                }
            }
        }
        if candidate["finishReason"].is_string() {
            self.progress.finish = Some(read_finish(Protocol::Gemini, &candidate["finishReason"])?);
        }
        Ok(())
    }

    fn responses(&mut self, kind: &str, data: &Value) -> Result<()> {
        let output = || {
            data["output_index"]
                .as_u64()
                .context("invalid Responses output index")
        };
        let content = || {
            data["content_index"]
                .as_u64()
                .context("invalid Responses content index")
        };
        match kind {
            "response.created" | "response.in_progress" => self
                .progress
                .metadata(Protocol::Responses, &data["response"]),
            "response.output_item.added" => {
                let item = &data["item"];
                match item["type"].as_str() {
                    Some("function_call") => {
                        let block = responses_turn(item)?
                            .blocks
                            .pop()
                            .context("missing Responses tool")?;
                        self.indexed((output()?, 0, Kind::Call), block)?;
                    }
                    Some("message" | "reasoning") => (),
                    _ => bail!("unsupported Responses output item"),
                }
            }
            "response.output_text.delta"
            | "response.refusal.delta"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta"
            | "response.function_call_arguments.delta" => {
                let key = match kind {
                    "response.output_text.delta" => (output()?, content()?, Kind::Text),
                    "response.refusal.delta" => (output()?, content()?, Kind::Refusal),
                    "response.function_call_arguments.delta" => (output()?, 0, Kind::Call),
                    // Keep visible reasoning and its summary as different parts when both exist.
                    "response.reasoning_text.delta" => (output()?, content()?, Kind::Reasoning),
                    _ => (
                        output()?,
                        data["summary_index"]
                            .as_u64()
                            .unwrap_or_default()
                            .saturating_add(1_u64 << 63),
                        Kind::Reasoning,
                    ),
                };
                let index = if key.2 == Kind::Call {
                    *self
                        .indexed
                        .get(&key)
                        .context("Responses tool delta without item")?
                } else {
                    self.indexed(key, key.2.block())?
                };
                self.progress.delta(index, string(&data["delta"])?)?;
            }
            "response.output_item.done" => self.responses_item_done(output()?, &data["item"])?,
            "response.completed" | "response.incomplete" => {
                let response = &data["response"];
                let completion = decode_response(Protocol::Responses, response)?;
                for (index, item) in array(&response["output"])?.iter().enumerate() {
                    self.responses_item_done(index as u64, item)?;
                }
                self.progress.metadata(Protocol::Responses, response);
                self.progress.finish = Some(completion.finish);
                self.progress.finish()?;
            }
            "response.failed" => bail!("Responses upstream failed"),
            _ => (),
        }
        Ok(())
    }

    fn responses_item_done(&mut self, output: u64, item: &Value) -> Result<()> {
        let turn = responses_turn(item)?;
        if item["type"] == "reasoning" {
            let mut indexes: Vec<_> = self
                .indexed
                .iter()
                .filter_map(|(&(o, _, k), &index)| {
                    (o == output && k == Kind::Reasoning).then_some(index)
                })
                .collect();
            indexes.sort_unstable();
            let block = turn
                .blocks
                .into_iter()
                .next()
                .context("missing Responses reasoning block")?;
            if let Some((first, _)) = indexes.split_first() {
                if !self.progress.slots[*first].closed {
                    self.progress.update(*first, |b| {
                        if let (
                            Block::Reasoning { native, .. },
                            Block::Reasoning { native: new, .. },
                        ) = (b, block)
                        {
                            *native = new;
                        }
                        Ok(())
                    })?;
                }
                for index in indexes {
                    self.progress.close(index);
                }
            } else {
                let index = self.indexed((output, 0, Kind::Reasoning), block)?;
                self.progress.close(index);
            }
            return Ok(());
        }
        for (i, block) in turn.blocks.into_iter().enumerate() {
            let kind = match block {
                Block::Text { .. } => Kind::Text,
                Block::Refusal(_) => Kind::Refusal,
                Block::Call { .. } => Kind::Call,
                _ => bail!("unexpected Responses output block"),
            };
            let key = (output, i as u64, kind);
            let index = if let Some(&index) = self.indexed.get(&key) {
                if !self.progress.slots[index].closed {
                    self.progress.update(index, |current| {
                        *current = block;
                        Ok(())
                    })?;
                }
                index
            } else {
                self.indexed(key, block)?
            };
            self.progress.close(index);
        }
        Ok(())
    }
}
