//! The Messages endpoint and count_tokens.

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::Value;

use crate::sse;
use crate::stream::{self, StreamEvent};
use crate::transport::HttpClient;
use crate::types::request::MessagesRequest;
use crate::types::response::MessageResponse;
use crate::{Error, Result};

const MESSAGES_PATH: &str = "/v1/messages";
const COUNT_TOKENS_PATH: &str = "/v1/messages/count_tokens";

/// Client for the Messages endpoints. Invariant: every method validates the request before any
/// network I/O and sends the betas the request requires. The transport is private so no caller can
/// skip validation.
///
/// ```compile_fail,E0616
/// fn f(c: &aos_llm::messages::MessagesClient) {
///     let _ = &c.http;
/// }
/// ```
#[derive(Debug)]
pub struct MessagesClient {
    http: HttpClient,
}

#[derive(Deserialize)]
struct CountResponse {
    input_tokens: u64,
}

impl MessagesClient {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
    }

    /// Replaces every occurrence of the exact API key value in `text` by `<api-key>`; never
    /// returns or logs the key. See [`HttpClient::redact_key`].
    pub fn redact_key(&self, text: &str) -> String {
        self.http.redact_key(text)
    }

    /// `POST /v1/messages` with `stream` forced off.
    pub async fn create(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        req.validate()?;
        let body = with_stream(req, false);
        self.http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// `POST /v1/messages` with `stream` forced on; yields decoded events.
    pub async fn stream(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<StreamEvent>> + use<>> {
        req.validate()?;
        let body = with_stream(req, true);
        let bytes = self
            .http
            .post_stream(MESSAGES_PATH, &body, &req.required_betas())
            .await?;
        Ok(sse::events(bytes).map(|item| StreamEvent::from_sse(&item?)))
    }

    /// Streams and folds the events into the final message; a mid-stream `error` event is
    /// returned as its `Error::Api`.
    pub async fn stream_to_message(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        let events = self.stream(req).await?;
        let mut events = Box::pin(events);
        let mut acc = stream::Accumulator::new();
        while let Some(ev) = events.next().await {
            acc.push(ev?)?;
        }
        acc.finish()
    }

    /// `POST /v1/messages/count_tokens`; the body omits `max_tokens`, `stream` and `metadata`.
    pub async fn count_tokens(&self, req: &MessagesRequest) -> Result<u64> {
        let resp: CountResponse = self.count_tokens_json(req).await?;
        Ok(resp.input_tokens)
    }

    /// Like [`Self::create`] but returns the response body as raw JSON.
    pub async fn create_raw(&self, req: &MessagesRequest) -> Result<Value> {
        req.validate()?;
        let body = with_stream(req, false);
        self.http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// Like [`Self::stream`] but yields the undecoded SSE bytes.
    pub async fn stream_raw(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<Bytes>> + use<>> {
        req.validate()?;
        let body = with_stream(req, true);
        self.http
            .post_stream(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// Like [`Self::count_tokens`] but returns the response body as raw JSON.
    pub async fn count_tokens_raw(&self, req: &MessagesRequest) -> Result<Value> {
        self.count_tokens_json(req).await
    }

    async fn count_tokens_json<T: serde::de::DeserializeOwned>(
        &self,
        req: &MessagesRequest,
    ) -> Result<T> {
        req.validate()?;
        let body = count_tokens_body(req)?;
        self.http
            .post_json(COUNT_TOKENS_PATH, &body, &req.required_betas())
            .await
    }
}

fn count_tokens_body(req: &MessagesRequest) -> Result<Value> {
    let mut body =
        serde_json::to_value(req).map_err(|e| Error::decode("count_tokens request", &e))?;
    if let Value::Object(map) = &mut body {
        for key in ["max_tokens", "stream", "metadata"] {
            map.remove(key);
        }
    }
    Ok(body)
}

fn with_stream(req: &MessagesRequest, on: bool) -> MessagesRequest {
    let mut r = req.clone();
    r.stream = on.then_some(true);
    r
}
