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

/// Every method validates the request before any network I/O (test: tests/messages.rs::invalid_request_never_sent, tests/messages.rs::raw_methods_validate_before_io).
/// Every billed method refuses with no I/O when the output-only worst case exceeds the ledger's headroom (test: tests/messages.rs::over_cap_request_sends_nothing).
/// `create` reserves the full worst case before the billed POST (test: tests/messages.rs::over_cap_after_count_sends_no_message); the other billed methods do the same (unchecked).
/// `create` sends `required_betas()` (test: tests/messages.rs::advisor_request_sends_beta_header); the other methods do the same (unchecked).
/// `http` is private so no caller can skip validation or the spend guard; the doctest below pins it.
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
    pub fn new(http: HttpClient, ledger: Arc<SpendLedger>) -> Self {
        Self { http, ledger }
    }

    /// Replaces the exact API key value by `<api-key>` (test: examples/record_fixtures.rs::tests::redact_removes_unprefixed_key).
    /// `HttpClient::redact_key` replaces every occurrence and leaves partial matches (test: src/transport.rs::tests::redact_key_replaces_exact_value).
    pub fn redact_key(&self, text: &str) -> String {
        self.http.redact_key(text)
    }

    /// On success the reservation is settled to the usage's cost (test: tests/messages.rs::create_settles_to_actual_cost).
    /// Advisor requests stay charged at the worst case (test: tests/messages.rs::advisor_request_sends_beta_header).
    /// An error keeps the full reservation (test: tests/messages.rs::error_keeps_reservation).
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

    /// The reservation moves into the returned stream and is settled per `Settle` (test: tests/messages.rs::stream_settles_on_message_stop).
    /// Advisor requests are never settled (unchecked).
    /// An error item or `error` event keeps it in full (test: tests/messages.rs::stream_error_keeps_reservation, tests/messages.rs::err_item_then_stop_keeps_reservation).
    /// An early drop keeps it in full (test: tests/messages.rs::stream_dropped_early_keeps_reservation).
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

    /// A mid-stream `error` event is returned as its `Error::Api` (test: tests/messages.rs::stream_error_event_is_api_error).
    pub async fn stream_to_message(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        let events = self.stream(req).await?;
        let mut events = Box::pin(events);
        let mut acc = stream::Accumulator::new();
        while let Some(ev) = events.next().await {
            acc.push(ev?)?;
        }
        acc.finish()
    }

    /// The body omits `max_tokens`, `stream` and `metadata` (test: tests/messages.rs::count_tokens_body_has_no_max_tokens_or_stream).
    /// Free, so not guarded by the ledger (unchecked).
    pub async fn count_tokens(&self, req: &MessagesRequest) -> Result<u64> {
        count_input_tokens(&self.http, req).await
    }

    /// The reservation is kept in full (unchecked).
    pub async fn create_raw(&self, req: &MessagesRequest) -> Result<Value> {
        let _reservation = self.reserve(req).await?;
        let body = with_stream(req, false);
        self.http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    /// The reservation is kept in full (unchecked).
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

    pub async fn count_tokens_raw(&self, req: &MessagesRequest) -> Result<Value> {
        count_tokens_json(&self.http, req).await
    }

    /// Validates and refuses with no I/O when the output-only worst case exceeds the ledger's headroom (test: tests/messages.rs::invalid_request_never_sent, tests/messages.rs::over_cap_request_sends_nothing).
    /// Then counts the input, free, and reserves the worst case for `input_ceiling(count)` (test: tests/messages.rs::over_cap_after_count_sends_no_message, tests/messages.rs::error_keeps_reservation).
    /// An unpriced model or an unbudgetable tool refuses the send (unchecked).
    /// The count is not rate-counted and retries of the billed POST reuse the returned reservation (test: tests/messages.rs::retries_reuse_one_reservation).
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

/// Validates before I/O (test: tests/messages.rs::invalid_request_never_sent); never charged to a spend ledger (unchecked).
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

/// `reservation` is settled to the usage's cost on `message_stop` (test: tests/messages.rs::stream_settles_on_message_stop, tests/messages.rs::inline_complete_stream_settles).
/// It is settled at most once and never without a prior usage-carrying `message_delta` (unchecked).
/// A stream dropped before `message_stop` leaves it unsettled (test: tests/messages.rs::stream_dropped_early_keeps_reservation).
/// An error item, `error` event or failed usage merge drops it unsettled, so it stays charged in full (test: tests/messages.rs::err_item_then_stop_keeps_reservation, tests/messages.rs::error_event_then_stop_keeps_reservation, tests/messages.rs::bad_usage_merge_then_stop_keeps_reservation).
/// An out-of-order usage event does the same (unchecked).
struct Settle {
    events: Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>,
    reservation: Option<Reservation>,
    model: Model,
    advisor: bool,
    usage: Option<Usage>,
    saw_delta: bool,
}

impl Settle {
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
