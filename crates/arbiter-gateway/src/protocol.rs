//! Provider-neutral conversation and completion data shared by JSON, SSE and persistence.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod request;
mod response;
pub(crate) use request::{
    GeminiCalls, decode_request, encode_request, gemini_blocks, gemini_part, messages_blocks,
    responses_turn,
};
pub(crate) use response::{
    Reply, decode_response, encode_response, item_id, read_finish, read_usage, responses_item,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Chat,
    Responses,
    Messages,
    Gemini,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Role {
    System,
    Developer,
    User,
    Assistant,
}

impl Role {
    fn parse(value: &Value) -> Result<Self> {
        Ok(match value.as_str() {
            Some("system") => Self::System,
            Some("developer") => Self::Developer,
            Some("user") => Self::User,
            Some("assistant" | "model") => Self::Assistant,
            _ => bail!("unsupported message role"),
        })
    }

    fn wire(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Block {
    Text {
        text: String,
        native: Option<Native>,
    },
    Refusal(String),
    Reasoning {
        text: String,
        native: Option<Native>,
    },
    Call {
        id: String,
        name: String,
        arguments: String,
        native: Option<Native>,
    },
    Result {
        id: String,
        name: Option<String>,
        output: Value,
        is_error: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Native {
    pub protocol: Protocol,
    pub data: Value,
}

impl Block {
    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            native: None,
        }
    }

    pub(crate) fn native(&self, protocol: Protocol) -> Option<&Value> {
        match self {
            Self::Text {
                native: Some(v), ..
            }
            | Self::Reasoning {
                native: Some(v), ..
            }
            | Self::Call {
                native: Some(v), ..
            } if v.protocol == protocol => Some(&v.data),
            _ => None,
        }
    }

    pub(crate) fn clear_native(&mut self) {
        if let Self::Text { native, .. }
        | Self::Reasoning { native, .. }
        | Self::Call { native, .. } = self
        {
            *native = None;
        }
    }

    pub(crate) fn has_native(&self) -> bool {
        matches!(
            self,
            Self::Text {
                native: Some(_),
                ..
            } | Self::Reasoning {
                native: Some(_),
                ..
            } | Self::Call {
                native: Some(_),
                ..
            }
        )
    }

    pub(crate) fn fragment_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Text { text: v, .. }
            | Self::Refusal(v)
            | Self::Reasoning { text: v, .. }
            | Self::Call { arguments: v, .. } => Some(v),
            Self::Result { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Turn {
    pub role: Role,
    pub blocks: Vec<Block>,
}

impl Turn {
    fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            blocks: vec![Block::text(text)],
        }
    }
}

#[derive(Clone)]
struct Tool {
    name: String,
    description: Option<String>,
    schema: Value,
    strict: Option<bool>,
}

#[derive(Clone)]
enum Choice {
    Auto,
    None,
    Required,
    Named(Vec<String>),
}

#[derive(Clone, Default)]
struct Generation {
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    top_k: Option<u64>,
    stop: Option<Vec<String>>,
    parallel_tools: Option<bool>,
}

#[derive(Clone, Default)]
struct Thinking {
    effort: Option<String>,
    budget: Option<i64>,
    enabled: Option<bool>,
    summary: Option<String>,
    adaptive: bool,
}

pub(crate) struct ModelRequest {
    pub protocol: Protocol,
    pub model: String,
    pub stream: bool,
    pub previous: Option<String>,
    pub store: bool,
    pub chat_usage: bool,
    pub(crate) include_encrypted_reasoning: bool,
    pub history: Vec<Turn>,
    instructions: Vec<Turn>,
    tools: Vec<Tool>,
    choice: Option<Choice>,
    generation: Generation,
    thinking: Thinking,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Usage {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub cache_write: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
}

impl Usage {
    pub(crate) fn merge(&mut self, latest: Self) {
        self.input = latest.input.or(self.input);
        self.cached = latest.cached.or(self.cached);
        self.cache_write = latest.cache_write.or(self.cache_write);
        self.output = latest.output.or(self.output);
        self.reasoning = latest.reasoning.or(self.reasoning);
    }

    pub(crate) fn json(self, protocol: Protocol) -> Value {
        let (input, output, cache, reasoning, write) = (
            self.input.unwrap_or(0),
            self.output.unwrap_or(0),
            self.cached.unwrap_or(0),
            self.reasoning.unwrap_or(0),
            self.cache_write.unwrap_or(0),
        );
        let total = input.saturating_add(output);
        match protocol {
            Protocol::Chat => {
                json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":total,
                "prompt_tokens_details":{"cached_tokens":cache},"completion_tokens_details":{"reasoning_tokens":reasoning}})
            }
            Protocol::Responses => {
                json!({"input_tokens":input,"output_tokens":output,"total_tokens":total,
                "input_tokens_details":{"cached_tokens":cache},"output_tokens_details":{"reasoning_tokens":reasoning}})
            }
            Protocol::Messages => {
                json!({"input_tokens":input.saturating_sub(cache).saturating_sub(write),
                "cache_read_input_tokens":cache,"cache_creation_input_tokens":write,"output_tokens":output})
            }
            Protocol::Gemini => {
                json!({"promptTokenCount":input,"candidatesTokenCount":output.saturating_sub(reasoning),
                "totalTokenCount":total,"cachedContentTokenCount":cache,"thoughtsTokenCount":reasoning})
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Stop,
    Length,
    Tool,
    Filter,
    Refusal,
    Pause,
    StopSequence,
}

impl Finish {
    pub(crate) fn wire(self, protocol: Protocol) -> &'static str {
        use Finish::*;
        match (protocol, self) {
            (Protocol::Chat, Length) => "length",
            (Protocol::Chat, Tool) => "tool_calls",
            (Protocol::Chat, Filter | Refusal) => "content_filter",
            (Protocol::Chat, _) => "stop",
            (Protocol::Messages, Length) => "max_tokens",
            (Protocol::Messages, Tool) => "tool_use",
            (Protocol::Messages, Filter | Refusal) => "refusal",
            (Protocol::Messages, Pause) => "pause_turn",
            (Protocol::Messages, StopSequence) => "stop_sequence",
            (Protocol::Messages, _) => "end_turn",
            (Protocol::Gemini, Length) => "MAX_TOKENS",
            (Protocol::Gemini, Filter | Refusal) => "SAFETY",
            (Protocol::Gemini, _) => "STOP",
            (Protocol::Responses, Length | Filter | Pause) => "incomplete",
            (Protocol::Responses, _) => "completed",
        }
    }

    pub(crate) fn incomplete_reason(self) -> &'static str {
        match self {
            Self::Length | Self::Pause => "max_output_tokens",
            _ => "content_filter",
        }
    }
}

pub(crate) struct Completion {
    pub upstream_id: Option<String>,
    pub blocks: Vec<Block>,
    pub usage: Usage,
    pub finish: Finish,
    pub stop_sequence: Option<String>,
}

impl Completion {
    pub(crate) fn infer_tools(&mut self) {
        if self.finish == Finish::Stop
            && self.blocks.iter().any(|b| matches!(b, Block::Call { .. }))
        {
            self.finish = Finish::Tool;
        }
    }

    pub(crate) fn normalize_calls(&mut self) -> Result<()> {
        for block in &mut self.blocks {
            if let Block::Call {
                id,
                name,
                arguments,
                ..
            } = block
            {
                ensure!(
                    !id.is_empty() && !name.is_empty(),
                    "function call missing id or name"
                );
                if arguments.is_empty() {
                    arguments.push_str("{}");
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn string(value: &Value) -> Result<&str> {
    value.as_str().context("expected a string")
}

pub(crate) fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .context("expected an array")
}

fn optional<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    body.get(name).filter(|v| !v.is_null())
}

pub(crate) fn arguments(value: &str) -> Result<Value> {
    let output = if value.is_empty() {
        json!({})
    } else {
        serde_json::from_str(value)?
    };
    ensure!(
        output.is_object(),
        "function arguments must be a JSON object"
    );
    Ok(output)
}

pub(crate) fn output_text(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

pub(crate) fn id(prefix: &str) -> String {
    format!("{prefix}{}", Uuid::new_v4().simple())
}
