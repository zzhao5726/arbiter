use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use http_body_util::BodyExt;
use hyper::body::{Bytes, Incoming};
use serde_json::Value;

use crate::protocol::{Block, Completion, Finish, Protocol, Usage};
use crate::upstream::{AttemptOutcome, IO_TIMEOUT, UpstreamSignal};

mod decode;
mod encode;
pub(crate) use decode::Decoder;
pub(crate) use encode::Encoder;

const MAX_EVENT: usize = 2 * 1024 * 1024;
const MAX_STREAM: usize = 16 * 1024 * 1024;
const MAX_BLOCKS: usize = 4096;

/// Bounded SSE reader. HTTP chunks need not align with UTF-8, lines, or event boundaries.
pub(crate) struct Reader {
    body: Incoming,
    chunk: Bytes,
    offset: usize,
    total: usize,
    line: Vec<u8>,
    data: String,
    has_data: bool,
    event: Option<String>,
    skip_lf: bool,
    first_line: bool,
}

pub(crate) struct WireEvent {
    name: Option<String>,
    data: String,
}

impl Reader {
    pub fn new(body: Incoming) -> Self {
        Self {
            body,
            chunk: Bytes::new(),
            offset: 0,
            total: 0,
            line: vec![],
            data: String::new(),
            has_data: false,
            event: None,
            skip_lf: false,
            first_line: true,
        }
    }

    pub async fn next(&mut self) -> Result<Option<WireEvent>> {
        loop {
            if self.offset == self.chunk.len() {
                let frame = tokio::time::timeout(IO_TIMEOUT, self.body.frame())
                    .await
                    .map_err(|_| UpstreamSignal(AttemptOutcome::Timeout))?;
                let Some(frame) = frame else { return Ok(None) };
                let Ok(chunk) = frame
                    .map_err(|_| UpstreamSignal(AttemptOutcome::TransportError))?
                    .into_data()
                else {
                    continue;
                };
                self.total = self.total.saturating_add(chunk.len());
                ensure!(
                    self.total <= MAX_STREAM,
                    "upstream stream exceeds size limit"
                );
                self.chunk = chunk;
                self.offset = 0;
            }
            while let Some(&byte) = self.chunk.get(self.offset) {
                self.offset += 1;
                if std::mem::take(&mut self.skip_lf) && byte == b'\n' {
                    continue;
                }
                if matches!(byte, b'\n' | b'\r') {
                    self.skip_lf = byte == b'\r';
                    if let Some(event) = self.read_line()? {
                        return Ok(Some(event));
                    }
                } else {
                    self.line.push(byte);
                    ensure!(
                        self.line.len() <= MAX_EVENT,
                        "upstream SSE line exceeds size limit"
                    );
                }
            }
        }
    }

    fn read_line(&mut self) -> Result<Option<WireEvent>> {
        let line = std::str::from_utf8(&self.line)?;
        let line = if std::mem::take(&mut self.first_line) {
            line.trim_start_matches('\u{feff}')
        } else {
            line
        };
        let mut event = None;
        if line.is_empty() {
            let name = self.event.take();
            if std::mem::take(&mut self.has_data) {
                event = Some(WireEvent {
                    name,
                    data: std::mem::take(&mut self.data),
                });
            }
        } else {
            let (key, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match key {
                "data" => {
                    if self.has_data {
                        self.data.push('\n');
                    }
                    self.has_data = true;
                    self.data.push_str(value);
                    ensure!(
                        self.data.len() <= MAX_EVENT,
                        "upstream SSE event exceeds size limit"
                    );
                }
                "event" => self.event = Some(value.into()),
                _ => (),
            }
        }
        self.line.clear();
        Ok(event)
    }
}

struct Slot {
    block: Block,
    closed: bool,
}

struct Progress {
    slots: Vec<Slot>,
    changes: VecDeque<usize>,
    upstream_id: Option<String>,
    usage: Usage,
    finish: Option<Finish>,
    stop_sequence: Option<String>,
    done: bool,
}

impl Progress {
    fn push(&mut self, block: Block) -> Result<usize> {
        let index = self.slots.len();
        ensure!(index < MAX_BLOCKS, "too many upstream content blocks");
        self.slots.push(Slot {
            block,
            closed: false,
        });
        self.changes.push_back(index);
        Ok(index)
    }

    fn update(&mut self, index: usize, f: impl FnOnce(&mut Block) -> Result<()>) -> Result<()> {
        let slot = self
            .slots
            .get_mut(index)
            .context("unknown upstream content block")?;
        ensure!(!slot.closed, "upstream changed a closed block");
        f(&mut slot.block)?;
        self.changes.push_back(index);
        Ok(())
    }

    fn delta(&mut self, index: usize, text: &str) -> Result<()> {
        self.update(index, |block| {
            block
                .fragment_mut()
                .context("upstream block cannot accept deltas")?
                .push_str(text);
            Ok(())
        })
    }

    fn close(&mut self, index: usize) {
        if !self.slots[index].closed {
            if let Block::Call { arguments, .. } = &mut self.slots[index].block
                && arguments.is_empty()
            {
                arguments.push_str("{}");
            }
            self.slots[index].closed = true;
            self.changes.push_back(index);
        }
    }

    fn finish(&mut self) -> Result<()> {
        ensure!(
            self.finish.is_some(),
            "upstream stream ended without a finish event"
        );
        for index in 0..self.slots.len() {
            self.close(index);
        }
        self.done = true;
        Ok(())
    }

    fn completion(&self) -> Result<Completion> {
        ensure!(self.done, "incomplete upstream stream");
        let mut result = Completion {
            upstream_id: self.upstream_id.clone(),
            blocks: self.slots.iter().map(|v| v.block.clone()).collect(),
            usage: self.usage,
            finish: self.finish.context("missing finish reason")?,
            stop_sequence: self.stop_sequence.clone(),
        };
        result.infer_tools();
        result.normalize_calls()?;
        Ok(result)
    }

    fn metadata(&mut self, protocol: Protocol, value: &Value) {
        let (id, usage) = if protocol == Protocol::Gemini {
            ("responseId", "usageMetadata")
        } else {
            ("id", "usage")
        };
        if let Some(id) = value[id].as_str() {
            self.upstream_id = Some(id.into());
        }
        self.usage
            .merge(crate::protocol::read_usage(protocol, &value[usage]));
    }
}
