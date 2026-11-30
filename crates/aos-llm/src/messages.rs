//! The Messages endpoint and count_tokens.

use std::pin::Pin;
use std::sync::Arc;

use aos_model::{Reservation, SpendError, SpendLedger};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::Value;

use crate::cost::{self, PricingMode};
use crate::model::Model;
use crate::sse;
use crate::stream::{self, StreamEvent};
use crate::transport::HttpClient;
use crate::types::request::{MessagesRequest, Tool};
use crate::types::response::{MessageResponse, Usage};
use crate::{Error, Result};

const MESSAGES_PATH: &str = "/v1/messages";
const COUNT_TOKENS_PATH: &str = "/v1/messages/count_tokens";

/// Client for the Messages endpoints. Invariant: every method validates the request before any
/// network I/O and sends the betas the request requires. Every billed method (`create`, `stream`,
/// `stream_to_message`, `create_raw`, `stream_raw`) reserves its worst-case cost on the shared
/// spend ledger before the billed POST; `count_tokens` is free and not guarded. The transport and
/// the ledger are private so no caller can skip validation or the spend guard.
///
/// ```compile_fail,E0616
/// fn f(c: &aos_llm::messages::MessagesClient) {
///     let _ = &c.http;
/// }
/// ```
#[derive(Debug)]
pub struct MessagesClient {
    http: HttpClient,
    ledger: Arc<SpendLedger>,
}

#[derive(Deserialize)]
struct CountResponse {
    input_tokens: u64,
}

impl MessagesClient {
    /// `ledger` is the run's shared spend ledger; every billed call reserves on it.
    pub fn new(http: HttpClient, ledger: Arc<SpendLedger>) -> Self {
        Self { http, ledger }
    }

    /// Replaces every occurrence of the exact API key value in `text` by `<api-key>`; never
    /// returns or logs the key. See [`HttpClient::redact_key`].
    pub fn redact_key(&self, text: &str) -> String {
        self.http.redact_key(text)
    }

    /// `POST /v1/messages` with `stream` forced off. On success the reservation is settled to
    /// the usage's cost, except for advisor requests (advisor iterations are not priced from
    /// usage yet), which stay charged at the worst case. An error keeps the full reservation.
    pub async fn create(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        let reservation = self.reserve(req).await?;
        let body = with_stream(req, false);
        let resp: MessageResponse = self
            .http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await?;
        if !has_advisor(req)
            && let Ok(actual) = cost::cost(&req.model, &resp.usage, PricingMode::Standard)
        {
            reservation.settle(actual);
        }
        Ok(resp)
    }

    /// `POST /v1/messages` with `stream` forced on; yields decoded events. The reservation moves
    /// into the returned stream. On `message_stop` after at least one `message_delta` with usage
    /// it is settled to the cost of the merged usage, except for advisor requests. An error item
    /// or `error` event or a failed usage merge anywhere before `message_stop`, a stream that
    /// ends without `message_stop`, or an early drop keeps it in full.
    pub async fn stream(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<StreamEvent>> + use<>> {
        let reservation = self.reserve(req).await?;
        let body = with_stream(req, true);
        let bytes = self
            .http
            .post_stream(MESSAGES_PATH, &body, &req.required_betas())
            .await?;
        let events = Box::pin(sse::events(bytes).map(|item| StreamEvent::from_sse(&item?)));
        let state = Settle {
            events,
            reservation: Some(reservation),
            model: req.model.clone(),
            advisor: has_advisor(req),
            usage: None,
            saw_delta: false,
        };
        Ok(futures_util::stream::unfold(state, |mut st| async move {
            let item = st.events.next().await?;
            match &item {
                Ok(ev) => st.observe(ev),
                Err(_) => st.poison(),
            }
            Some((item, st))
        }))
    }

    /// Streams and folds the events into the final message; a mid-stream `error` event is
    /// returned as its `Error::Api`. Reserves once, through [`Self::stream`].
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
    /// Free, so not guarded by the ledger.
    pub async fn count_tokens(&self, req: &MessagesRequest) -> Result<u64> {
        count_input_tokens(&self.http, req).await
    }

    /// Like [`Self::create`] but returns the response body as raw JSON; the reservation is kept
    /// in full.
    pub async fn create_raw(&self, req: &MessagesRequest) -> Result<Value> {
        let _reservation = self.reserve(req).await?;
        let body = with_stream(req, false);
        self.http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// Like [`Self::stream`] but yields the undecoded SSE bytes; the reservation is kept in full.
    pub async fn stream_raw(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<Bytes>> + use<>> {
        let _reservation = self.reserve(req).await?;
        let body = with_stream(req, true);
        self.http
            .post_stream(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// Like [`Self::count_tokens`] but returns the response body as raw JSON.
    pub async fn count_tokens_raw(&self, req: &MessagesRequest) -> Result<Value> {
        count_tokens_json(&self.http, req).await
    }

    /// The spend guard shared by every billed method. Order: validate; refuse with no I/O when
    /// the output-only part of the worst case exceeds the ledger's headroom; count the input
    /// (free, not rate-counted); reserve the worst case for `input_ceiling(count)` input tokens.
    /// An unpriced model or an unbudgetable tool refuses the send. Retries of the billed POST
    /// reuse the returned reservation.
    async fn reserve(&self, req: &MessagesRequest) -> Result<Reservation> {
        req.validate()?;
        let output_only = cost::worst_case(req, 0, PricingMode::Standard)?;
        if output_only > self.ledger.remaining() {
            return Err(SpendError::BudgetExceeded {
                cap: self.ledger.limit().cap,
                spent: self.ledger.charged(),
                requested: output_only,
            }
            .into());
        }
        let counted = count_input_tokens(&self.http, req).await?;
        let worst = cost::worst_case(req, cost::input_ceiling(counted), PricingMode::Standard)?;
        Ok(self.ledger.reserve(worst)?)
    }
}

/// `POST /v1/messages/count_tokens` for `req`, validated first; returns `input_tokens`. Free and
/// never charged to a spend ledger.
pub(crate) async fn count_input_tokens(http: &HttpClient, req: &MessagesRequest) -> Result<u64> {
    let resp: CountResponse = count_tokens_json(http, req).await?;
    Ok(resp.input_tokens)
}

async fn count_tokens_json<T: serde::de::DeserializeOwned>(
    http: &HttpClient,
    req: &MessagesRequest,
) -> Result<T> {
    req.validate()?;
    let body = count_tokens_body(req)?;
    http.post_json(COUNT_TOKENS_PATH, &body, &req.required_betas())
        .await
}

/// State of a streamed call. Invariant: `reservation` is settled at most once, only on
/// `message_stop` after a usage-carrying `message_delta`, and only if no error item, `error`
/// event, failed usage merge or out-of-order usage event came first. Any of those drops it
/// unsettled at once (a `Reservation` has no refunding `Drop`, so it stays charged in full).
struct Settle {
    events: Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>,
    reservation: Option<Reservation>,
    model: Model,
    advisor: bool,
    usage: Option<Usage>,
    saw_delta: bool,
}

impl Settle {
    /// Gives up settling: the reservation is dropped and stays charged at the worst case.
    fn poison(&mut self) {
        self.reservation = None;
    }

    fn observe(&mut self, ev: &StreamEvent) {
        match ev {
            StreamEvent::MessageStart { message } => {
                if self.usage.is_some() {
                    self.poison();
                }
                self.usage = Some(message.usage.clone());
            }
            StreamEvent::MessageDelta { usage, .. } => {
                let merged = self
                    .usage
                    .as_mut()
                    .is_some_and(|cur| stream::merge_usage(cur, usage).is_ok());
                if !merged {
                    self.poison();
                } else if usage.is_object() {
                    self.saw_delta = true;
                }
            }
            StreamEvent::Error(_) => self.poison(),
            StreamEvent::MessageStop => {
                if self.saw_delta
                    && !self.advisor
                    && let (Some(usage), Some(res)) = (&self.usage, self.reservation.take())
                    && let Ok(actual) = cost::cost(&self.model, usage, PricingMode::Standard)
                {
                    res.settle(actual);
                }
            }
            _ => {}
        }
    }
}

fn has_advisor(req: &MessagesRequest) -> bool {
    req.tools.iter().any(|t| matches!(t, Tool::Advisor(_)))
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
