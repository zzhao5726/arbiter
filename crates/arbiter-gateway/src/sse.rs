use std::error::Error;

use anyhow::{Result, ensure};
use futures_lite::{Stream, StreamExt};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::Response;
use hyper::body::{Bytes, Frame};
use hyper::header::{self, HeaderValue};
use serde::Serialize;

type BoxError = Box<dyn Error + Send + Sync>;
pub type GatewayBody = UnsyncBoxBody<Bytes, BoxError>;

/// 一个已编码的 SSE 帧。
pub struct SseEvent(Bytes);

impl SseEvent {
    pub fn json(event: Option<&str>, data: &impl Serialize) -> Result<Self> {
        Self::data(event, &serde_json::to_string(data)?)
    }

    /// 支持纯文本数据；每一行单独编码成 `data:`，正文无法引入其他 SSE 字段。
    pub fn data(event: Option<&str>, data: &str) -> Result<Self> {
        let mut frame = String::new();
        if let Some(event) = event {
            ensure!(
                !event.is_empty() && !event.chars().any(char::is_control),
                "无效的 SSE 事件名"
            );
            frame.push_str("event: ");
            frame.push_str(event);
            frame.push('\n');
        }
        let data = data.replace("\r\n", "\n");
        for line in data.split(['\r', '\n']) {
            frame.push_str("data: ");
            frame.push_str(line);
            frame.push('\n');
        }
        frame.push('\n');
        Ok(Self(Bytes::from(frame)))
    }

    pub fn keep_alive() -> Self {
        Self(Bytes::from_static(b": keep-alive\n\n"))
    }

    pub(crate) async fn apply_middleware(self, middleware: &crate::middleware::Middleware) -> Self {
        if middleware.is_empty() {
            return self;
        }
        let Ok(frame) = std::str::from_utf8(&self.0) else {
            return self;
        };
        let mut event = None;
        let mut payload = None;
        for line in frame.lines() {
            if let Some(name) = line.strip_prefix("event: ") {
                event = Some(name);
            }
            if let Some(data) = line.strip_prefix("data: ") {
                payload = serde_json::from_str::<serde_json::Value>(data).ok();
            }
        }
        let Some(payload) = payload else {
            return self;
        };
        let updated = middleware.apply("on_event", payload).await;
        if updated.is_object() {
            Self::json(event, &updated).unwrap_or(self)
        } else {
            self
        }
    }
}

/// 将事件流转换为按需拉取的 HTTP/SSE 响应。凭据检查和事件订阅由具体路由负责。
pub fn sse_response<S, E>(events: S) -> Response<GatewayBody>
where
    S: Stream<Item = Result<SseEvent, E>> + Send + 'static,
    E: Into<BoxError>,
{
    let frames = events.map(|event| event.map(|event| Frame::data(event.0)).map_err(Into::into));
    let mut response = Response::new(StreamBody::new(frames).boxed_unsync());
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    response
}

pub(crate) fn full_body(bytes: Vec<u8>) -> GatewayBody {
    Full::new(Bytes::from(bytes))
        .map_err(|never| match never {})
        .boxed_unsync()
}
