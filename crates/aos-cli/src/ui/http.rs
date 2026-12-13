use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as Sse, KeepAlive, Sse as SseResponse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::stream::{self, Stream};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::net::TcpListener;

use super::{
    FollowUpRequest, MessageRequest, ResumeRequest, RollbackRequest, RunRequest, SolveRequest,
    UiError, UiState,
};
use crate::app::AppError;

const PAGE: &str = include_str!("../../../../ui/viewer.html");
const TOKEN_HEADER: &str = "x-aos-token";
const POLL: Duration = Duration::from_millis(250);
const KEEPALIVE: Duration = Duration::from_secs(15);

fn error(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "error": text }))).into_response()
}

impl IntoResponse for UiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        error(status, &self.to_string())
    }
}

type ApiResult = Result<Response, UiError>;

fn body<T: DeserializeOwned>(bytes: &Bytes) -> Result<T, UiError> {
    serde_json::from_slice(bytes).map_err(|e| UiError::BadRequest(format!("bad json body: {e}")))
}

fn body_or_default<T: DeserializeOwned + Default>(bytes: &Bytes) -> Result<T, UiError> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        Ok(T::default())
    } else {
        body(bytes)
    }
}

fn path<T>(p: Result<Path<T>, PathRejection>) -> Result<T, UiError> {
    p.map(|Path(v)| v)
        .map_err(|e| UiError::BadRequest(e.body_text()))
}

fn json_with(status: StatusCode, v: impl serde::Serialize) -> Response {
    (status, axum::Json(v)).into_response()
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn guard(State(st): State<Arc<UiState>>, req: Request, next: Next) -> Response {
    let port = st.port();
    let headers = req.headers();
    let text = |h: &HeaderMap, name: header::HeaderName| {
        h.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned)
    };
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !text(headers, header::HOST).is_some_and(|h| hosts.contains(&h)) {
        return error(StatusCode::FORBIDDEN, "forbidden host");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let ok = origin
            .to_str()
            .is_ok_and(|o| hosts.iter().any(|h| o == format!("http://{h}")));
        if !ok {
            return error(StatusCode::FORBIDDEN, "forbidden origin");
        }
    }
    let p = req.uri().path();
    if p == "/api" || p.starts_with("/api/") {
        let given = headers
            .get(TOKEN_HEADER)
            .map(|v| v.as_bytes())
            .unwrap_or_default();
        if !same_bytes(given, st.token().as_bytes()) {
            return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
        }
    }
    next.run(req).await
}

async fn index() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        PAGE,
    )
        .into_response()
}

async fn config(State(st): State<Arc<UiState>>) -> Response {
    json_with(StatusCode::OK, st.config())
}

async fn sessions(State(st): State<Arc<UiState>>) -> ApiResult {
    Ok(json_with(StatusCode::OK, st.sessions().await?))
}

#[derive(Deserialize)]
struct From {
    #[serde(default)]
    from: u64,
}

async fn events(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    q: Result<Query<From>, QueryRejection>,
) -> ApiResult {
    let id = path(id)?;
    let Query(q) = q.map_err(|e| UiError::BadRequest(e.body_text()))?;
    Ok(json_with(StatusCode::OK, st.events(&id, q.from).await?))
}

struct Tail {
    st: Arc<UiState>,
    id: String,
    next: u64,
    queue: VecDeque<Sse>,
    first: bool,
    done: bool,
}

async fn step(mut t: Tail) -> Option<(Result<Sse, Infallible>, Tail)> {
    loop {
        if let Some(message) = t.queue.pop_front() {
            return Some((Ok(message), t));
        }
        if t.done {
            return None;
        }
        if !t.first {
            tokio::time::sleep(POLL).await;
        }
        t.first = false;
        if t.st.is_closing() {
            return None;
        }
        let live = t.st.is_live(&t.id);
        let events = t.st.events(&t.id, t.next).await.ok()?;
        if let Some(last) = events.last() {
            t.next = last.seq + 1;
            for e in &events {
                if let Ok(message) = Sse::default()
                    .id(e.seq.to_string())
                    .event("event")
                    .json_data(e)
                {
                    t.queue.push_back(message);
                }
            }
        } else if !live {
            let state = t.st.session_state(&t.id).await.ok()?;
            if let Ok(message) = Sse::default()
                .event("end")
                .json_data(json!({ "state": state }))
            {
                t.queue.push_back(message);
            }
            t.done = true;
        }
    }
}

fn tail(st: Arc<UiState>, id: String, next: u64) -> impl Stream<Item = Result<Sse, Infallible>> {
    stream::unfold(
        Tail {
            st,
            id,
            next,
            queue: VecDeque::new(),
            first: true,
            done: false,
        },
        step,
    )
}

async fn stream(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    q: Result<Query<From>, QueryRejection>,
    headers: HeaderMap,
) -> ApiResult {
    let id = path(id)?;
    let Query(q) = q.map_err(|e| UiError::BadRequest(e.body_text()))?;
    st.open_stream(&id).await?;
    let resume = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(0, |last| last.saturating_add(1));
    let sse = SseResponse::new(tail(st, id, q.from.max(resume)))
        .keep_alive(KeepAlive::new().interval(KEEPALIVE).text("keepalive"));
    let mut response = sse.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

async fn start_run(State(st): State<Arc<UiState>>, bytes: Bytes) -> ApiResult {
    let req: RunRequest = body(&bytes)?;
    let session = st.start_run(req).await?;
    Ok(json_with(
        StatusCode::CREATED,
        json!({ "session": session }),
    ))
}

async fn start_solve(State(st): State<Arc<UiState>>, bytes: Bytes) -> ApiResult {
    let req: SolveRequest = body(&bytes)?;
    let request = st.start_solve(req).await?;
    Ok(json_with(
        StatusCode::CREATED,
        json!({ "request": request }),
    ))
}

async fn follow_up(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    bytes: Bytes,
) -> ApiResult {
    let id = path(id)?;
    let req: FollowUpRequest = body(&bytes)?;
    let request = st.follow_up(&id, req).await?;
    Ok(json_with(
        StatusCode::ACCEPTED,
        json!({ "request": request }),
    ))
}

async fn request(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
) -> ApiResult {
    Ok(json_with(StatusCode::OK, st.request(&path(id)?).await?))
}

async fn requests(State(st): State<Arc<UiState>>) -> ApiResult {
    Ok(json_with(StatusCode::OK, st.requests().await?))
}

async fn stats(State(st): State<Arc<UiState>>) -> ApiResult {
    Ok(json_with(StatusCode::OK, st.stats().await?))
}

#[derive(Deserialize)]
struct KbWorkdir {
    workdir: String,
}

#[derive(Deserialize)]
struct KbSearch {
    workdir: String,
    q: String,
    #[serde(default = "kb_default_limit")]
    limit: usize,
}

#[derive(Deserialize)]
struct KbEntryQuery {
    workdir: String,
    id: String,
}

fn kb_default_limit() -> usize {
    10
}

const KB_MAX_LIMIT: usize = 100;

fn kb_query<T>(q: Result<Query<T>, QueryRejection>) -> Result<T, UiError> {
    q.map(|Query(v)| v)
        .map_err(|e| UiError::BadRequest(e.body_text()))
}

async fn kb_list(
    State(st): State<Arc<UiState>>,
    q: Result<Query<KbWorkdir>, QueryRejection>,
) -> ApiResult {
    let q = kb_query(q)?;
    Ok(json_with(StatusCode::OK, st.kb_listing(&q.workdir).await?))
}

async fn kb_search(
    State(st): State<Arc<UiState>>,
    q: Result<Query<KbSearch>, QueryRejection>,
) -> ApiResult {
    let q = kb_query(q)?;
    let limit = q.limit.min(KB_MAX_LIMIT);
    Ok(json_with(
        StatusCode::OK,
        st.kb_search(&q.workdir, &q.q, limit).await?,
    ))
}

async fn kb_entry(
    State(st): State<Arc<UiState>>,
    q: Result<Query<KbEntryQuery>, QueryRejection>,
) -> ApiResult {
    let q = kb_query(q)?;
    Ok(json_with(
        StatusCode::OK,
        st.kb_entry(&q.workdir, &q.id).await?,
    ))
}

async fn stop(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
) -> ApiResult {
    st.stop(&path(id)?)?;
    Ok(json_with(StatusCode::ACCEPTED, json!({})))
}

async fn resume(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    bytes: Bytes,
) -> ApiResult {
    let id = path(id)?;
    let req: ResumeRequest = body_or_default(&bytes)?;
    st.resume(&id, req).await?;
    Ok(json_with(StatusCode::ACCEPTED, json!({ "session": id })))
}

async fn approvals(State(st): State<Arc<UiState>>) -> Response {
    json_with(StatusCode::OK, st.approvals())
}

#[derive(Deserialize)]
struct Decision {
    approved: bool,
}

async fn decide(
    State(st): State<Arc<UiState>>,
    ids: Result<Path<(String, String)>, PathRejection>,
    bytes: Bytes,
) -> ApiResult {
    let (session, call_id) = path(ids)?;
    let d: Decision = body(&bytes)?;
    st.decide(&session, &call_id, d.approved)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn rollback(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    bytes: Bytes,
) -> ApiResult {
    let id = path(id)?;
    let req: RollbackRequest = body(&bytes)?;
    let out = st.rollback(&id, req).await?;
    Ok(json_with(StatusCode::CREATED, out))
}

async fn message(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    bytes: Bytes,
) -> ApiResult {
    let id = path(id)?;
    let req: MessageRequest = body(&bytes)?;
    st.message(&id, req).await?;
    Ok(json_with(StatusCode::ACCEPTED, json!({ "session": id })))
}

async fn rollback_points(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
) -> ApiResult {
    let id = path(id)?;
    Ok(json_with(StatusCode::OK, st.rollback_points(&id).await?))
}

#[derive(Deserialize)]
struct AtSeq {
    at_seq: u64,
}

async fn rollback_plan(
    State(st): State<Arc<UiState>>,
    id: Result<Path<String>, PathRejection>,
    q: Result<Query<AtSeq>, QueryRejection>,
) -> ApiResult {
    let id = path(id)?;
    let Query(q) = q.map_err(|e| UiError::BadRequest(e.body_text()))?;
    Ok(json_with(
        StatusCode::OK,
        st.rollback_plan(&id, q.at_seq).await?,
    ))
}

async fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "not found")
}

pub fn router(state: Arc<UiState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/config", get(config))
        .route("/api/sessions", get(sessions))
        .route("/api/sessions/{id}/events", get(events))
        .route("/api/sessions/{id}/stream", get(stream))
        .route("/api/sessions/{id}/stop", post(stop))
        .route("/api/sessions/{id}/resume", post(resume))
        .route("/api/sessions/{id}/rollback", post(rollback))
        .route("/api/sessions/{id}/message", post(message))
        .route("/api/sessions/{id}/rollback-points", get(rollback_points))
        .route("/api/sessions/{id}/rollback-plan", get(rollback_plan))
        .route("/api/runs", post(start_run))
        .route("/api/solve", post(start_solve))
        .route("/api/requests", get(requests))
        .route("/api/requests/{id}", get(request))
        .route("/api/requests/{id}/message", post(follow_up))
        .route("/api/stats", get(stats))
        .route("/api/kb", get(kb_list))
        .route("/api/kb/search", get(kb_search))
        .route("/api/kb/entry", get(kb_entry))
        .route("/api/approvals", get(approvals))
        .route("/api/approvals/{session}/{call_id}", post(decide))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

pub async fn serve(
    listener: TcpListener,
    state: Arc<UiState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), AppError> {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let app = router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
    });
    shutdown.await;
    state.shutdown(Duration::from_secs(5)).await;
    let _ = tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    Ok(())
}
