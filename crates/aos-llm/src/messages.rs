//! The Messages endpoint and count_tokens.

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
/// network I/O and sends the betas the request requires.
#[derive(Debug)]
pub struct MessagesClient {
    pub http: HttpClient,
}

#[derive(Deserialize)]
struct CountResponse {
    input_tokens: u64,
}

impl MessagesClient {
    pub fn new(http: HttpClient) -> Self {
        Self { http }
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
        req.validate()?;
        let mut body =
            serde_json::to_value(req).map_err(|e| Error::decode("count_tokens request", &e))?;
        if let Value::Object(map) = &mut body {
            for key in ["max_tokens", "stream", "metadata"] {
                map.remove(key);
            }
        }
        let resp: CountResponse = self
            .http
            .post_json(COUNT_TOKENS_PATH, &body, &req.required_betas())
            .await?;
        Ok(resp.input_tokens)
    }
}

fn with_stream(req: &MessagesRequest, on: bool) -> MessagesRequest {
    let mut r = req.clone();
    r.stream = on.then_some(true);
    r
}
