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

    pub fn redact_key(&self, text: &str) -> String {
        self.http.redact_key(text)
    }

    pub async fn create(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        let (reservation, max_tokens) = self.reserve(req).await?;
        let body = outgoing(req, false, max_tokens);
        let resp: MessageResponse = self
            .http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await?;
        if let Some(actual) = cost::settle_amount(has_advisor(req), &req.model, &resp.usage) {
            reservation.settle(actual);
        }
        Ok(resp)
    }

    pub async fn stream(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<StreamEvent>> + use<>> {
        let (reservation, max_tokens) = self.reserve(req).await?;
        let body = outgoing(req, true, max_tokens);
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

    pub async fn stream_to_message(&self, req: &MessagesRequest) -> Result<MessageResponse> {
        let events = self.stream(req).await?;
        let mut events = Box::pin(events);
        let mut acc = stream::Accumulator::new();
        while let Some(ev) = events.next().await {
            acc.push(ev?)?;
        }
        acc.finish()
    }

    pub async fn count_tokens(&self, req: &MessagesRequest) -> Result<u64> {
        count_input_tokens(&self.http, req).await
    }

    pub async fn create_raw(&self, req: &MessagesRequest) -> Result<Value> {
        let (_reservation, max_tokens) = self.reserve(req).await?;
        let body = outgoing(req, false, max_tokens);
        self.http
            .post_json(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    pub async fn stream_raw(
        &self,
        req: &MessagesRequest,
    ) -> Result<impl Stream<Item = Result<Bytes>> + use<>> {
        let (_reservation, max_tokens) = self.reserve(req).await?;
        let body = outgoing(req, true, max_tokens);
        self.http
            .post_stream(MESSAGES_PATH, &body, &req.required_betas())
            .await
    }

    pub async fn count_tokens_raw(&self, req: &MessagesRequest) -> Result<Value> {
        count_tokens_json(&self.http, req).await
    }

    async fn reserve(&self, req: &MessagesRequest) -> Result<(Reservation, u32)> {
        req.validate()?;
        let least = req.max_tokens.min(cost::MIN_CLAMPED_MAX_TOKENS);
        let output_only = cost::worst_case_at(req, 0, PricingMode::Standard, least)?;
        if output_only > self.ledger.remaining() {
            return Err(SpendError::BudgetExceeded {
                cap: self.ledger.limit().cap,
                spent: self.ledger.charged(),
                requested: output_only,
            }
            .into());
        }
        let counted = count_input_tokens(&self.http, req).await?;
        let ceiling = cost::input_ceiling(counted);
        let max_tokens =
            cost::fitting_max_tokens(req, ceiling, PricingMode::Standard, self.ledger.headroom())?
                .unwrap_or(req.max_tokens);
        if max_tokens < req.max_tokens {
            tracing::debug!(
                model = req.model.as_str(),
                requested = req.max_tokens,
                clamped = max_tokens,
                "max_tokens lowered so the worst case fits the remaining budget"
            );
        }
        let worst = cost::worst_case_at(req, ceiling, PricingMode::Standard, max_tokens)?;
        Ok((self.ledger.reserve(worst)?, max_tokens))
    }
}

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
                    && let (Some(usage), Some(res)) = (&self.usage, self.reservation.take())
                    && let Some(actual) = cost::settle_amount(self.advisor, &self.model, usage)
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

fn outgoing(req: &MessagesRequest, on: bool, max_tokens: u32) -> MessagesRequest {
    let mut r = req.clone();
    r.stream = on.then_some(true);
    r.max_tokens = max_tokens;
    r
}
