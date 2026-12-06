use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aos_core::{Effort, Event, EventKind, ModelRef, RunEndReason, SessionId, Spend};
use aos_model::{
    CacheHint, ChatMessage, ChatRequest, ChatResponse, Cost, ModelProvider, Part, Role, SpendError,
    StopReason,
};
use aos_store::EventLog;
use aos_tools::{Risk, ToolContext, ToolSet};
use serde::{Deserialize, Serialize};

use crate::approval::{ApprovalRequest, Approver};
use crate::cancel::CancelToken;
use crate::checkpoint::Checkpointer;
use crate::state::{SessionConfig, tool_results_message, user_task_message};
use crate::{Error, Result};

/// System prompt sent with every call of every session. Invariant: static; changing it per
/// session or per turn would invalidate the prompt cache (unchecked).
const SYSTEM_PROMPT: &str = "You are a coding agent working on a software task. \
Use the provided tools to inspect and change files and to run commands. \
Work only inside the working directory given in the first message. \
Read a file before you edit it. \
When the task is done, end with a short summary of what you changed.";

/// Longest wait for a provider rate limit before the single retry, in milliseconds.
const MAX_RATE_WAIT_MS: u64 = 60_000;

const INTERRUPTED: &str = "interrupted before completion; it may or may not have taken effect. Check the state before retrying.";

const DENIED: &str = "denied: irreversible tool calls need the user's approval";

const CANCELLED_BEFORE_APPROVAL: &str = "cancelled by the user before approval";

/// Parameters of a new session. Invariant: `max_turns` and `max_output_tokens` are > 0 (checked
/// by `start`); `workdir` is the absolute path the tools operate in (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub session: SessionId,
    pub task: String,
    pub model: ModelRef,
    pub effort: Option<Effort>,
    pub workdir: String,
    /// Model calls allowed in this invocation.
    pub max_turns: u32,
    pub max_output_tokens: u32,
}

/// How an invocation ended. Invariant: `reason` equals the `RunEnded` event it appended; `spend`
/// and `turns` cover the whole session so far (unchecked).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunOutcome {
    pub session: SessionId,
    pub reason: RunEndReason,
    pub turns: u32,
    pub spend: Spend,
    /// Joined text of the last response, set only for `Completed`.
    pub final_text: Option<String>,
}

/// Runs one session on one model. Invariant: every state change is appended to the log before it
/// takes effect; model, tools, effort and system prompt never change within a session (test: tests/agent.rs::requests_keep_model_tools_effort_system_fixed).
pub struct AgentLoop {
    pub(crate) provider: Arc<dyn ModelProvider>,
    pub(crate) log: Arc<dyn EventLog>,
    pub(crate) tools: ToolSet,
    pub(crate) approver: Arc<dyn Approver>,
    pub(crate) ctx: ToolContext,
    pub(crate) cancel: CancelToken,
    pub(crate) checkpointer: Option<Arc<dyn Checkpointer>>,
}

/// Appends events one at a time with a locally tracked seq. Invariant: `seq` is the seq of the
/// next event; it advances only after a successful append (unchecked).
pub(crate) struct Emitter<'a> {
    log: &'a dyn EventLog,
    session: SessionId,
    seq: u64,
    observer: &'a (dyn Fn(&Event) + Send + Sync),
}

impl<'a> Emitter<'a> {
    pub(crate) fn new(
        log: &'a dyn EventLog,
        session: SessionId,
        seq: u64,
        observer: &'a (dyn Fn(&Event) + Send + Sync),
    ) -> Self {
        Self {
            log,
            session,
            seq,
            observer,
        }
    }

    /// Returns the seq of the appended event, not the next one
    /// (test: crates/aos-harness/tests/checkpoints.rs::checkpoint_after_run_started_and_mutating_tools).
    pub(crate) async fn emit(&mut self, kind: EventKind) -> Result<u64> {
        let at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        let event = Event {
            session: self.session.clone(),
            seq: self.seq,
            at_unix_ms,
            node: None,
            kind,
        };
        self.log.append(vec![event.clone()]).await?;
        self.seq += 1;
        (self.observer)(&event);
        Ok(event.seq)
    }
}

/// Builds the request of one call. Invariant: model, effort, output ceiling, system prompt and
/// tools come only from `config` and `tools`; the cache breakpoint sits on the last message (test: tests/agent.rs::requests_keep_model_tools_effort_system_fixed).
pub(crate) fn build_request(
    config: &SessionConfig,
    messages: &[ChatMessage],
    tools: &ToolSet,
) -> ChatRequest {
    ChatRequest {
        model: config.model.clone(),
        system: vec![Part::Text {
            text: SYSTEM_PROMPT.to_owned(),
        }],
        messages: messages.to_vec(),
        tools: tools
            .specs()
            .into_iter()
            .map(|s| aos_model::ToolSpec {
                name: s.name,
                description: s.description,
                input_schema: s.input_schema,
            })
            .collect(),
        max_output_tokens: config.max_output_tokens,
        effort: config.effort,
        output_schema: None,
        cache: vec![CacheHint {
            after_message: messages.len().saturating_sub(1),
        }],
        advisor: None,
    }
}

fn add_spend(a: Spend, b: Spend) -> Spend {
    Spend {
        cost: a.cost.saturating_add(b.cost),
        input_tokens: a.input_tokens.saturating_add(b.input_tokens),
        cache_write_tokens: a.cache_write_tokens.saturating_add(b.cache_write_tokens),
        cache_read_tokens: a.cache_read_tokens.saturating_add(b.cache_read_tokens),
        output_tokens: a.output_tokens.saturating_add(b.output_tokens),
    }
}

fn response_spend(resp: &ChatResponse) -> (Spend, bool) {
    let (cost, known) = match resp.cost {
        Cost::Priced(x) => (x, true),
        Cost::Unknown => (aos_core::MicroUsd(0), false),
        _ => (aos_core::MicroUsd(0), true),
    };
    (
        Spend {
            cost,
            input_tokens: resp.usage.input,
            cache_write_tokens: resp.usage.cache_write,
            cache_read_tokens: resp.usage.cache_read,
            output_tokens: resp.usage.output,
        },
        known,
    )
}

fn stop_name(stop: StopReason) -> String {
    serde_json::to_value(stop)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "other".to_owned())
}

/// Mutable progress of one invocation. Invariant: `messages` is the conversation to send next (unchecked).
pub(crate) struct Progress {
    pub(crate) messages: Vec<ChatMessage>,
    pub(crate) turns: u32,
    pub(crate) spend: Spend,
}

async fn end(
    em: &mut Emitter<'_>,
    p: &Progress,
    reason: RunEndReason,
    detail: Option<String>,
    final_text: Option<String>,
) -> Result<RunOutcome> {
    em.emit(EventKind::RunEnded { reason, detail }).await?;
    Ok(RunOutcome {
        session: em.session.clone(),
        reason,
        turns: p.turns,
        spend: p.spend,
        final_text,
    })
}

impl AgentLoop {
    /// Wires the loop. Invariant: nothing runs until `start` (unchecked).
    pub fn new(
        provider: Arc<dyn ModelProvider>,
        log: Arc<dyn EventLog>,
        tools: ToolSet,
        approver: Arc<dyn Approver>,
        ctx: ToolContext,
    ) -> Self {
        Self {
            provider,
            log,
            tools,
            approver,
            ctx,
            cancel: CancelToken::default(),
            checkpointer: None,
        }
    }

    /// Checked before every model call and tool dispatch; an in-flight model call or approval wait
    /// is dropped, a running tool is never interrupted; a cancelled run ends `Cancelled`, never
    /// `TurnLimit`
    /// (test: crates/aos-harness/tests/cancel.rs::cancel_aborts_inflight_model_call, crates/aos-harness/tests/cancel.rs::cancel_during_approval_denies_without_running, crates/aos-harness/tests/cancel.rs::cancel_between_tool_calls_leaves_rest_unstarted, crates/aos-harness/tests/cancel.rs::cancel_after_last_turn_ends_cancelled_not_turn_limit).
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Snapshots after each `RunStarted` and after each `ToolFinished` of a non-read-only tool
    /// that ran (test: crates/aos-harness/tests/checkpoints.rs::checkpoint_after_run_started_and_mutating_tools, crates/aos-harness/tests/checkpoints.rs::no_checkpoint_after_read_only_or_denied_tool).
    pub fn with_checkpointer(mut self, checkpointer: Arc<dyn Checkpointer>) -> Self {
        self.checkpointer = Some(checkpointer);
        self
    }

    async fn checkpoint(&self, em: &mut Emitter<'_>, after_seq: u64) -> Result<()> {
        let Some(checkpointer) = &self.checkpointer else {
            return Ok(());
        };
        match checkpointer.snapshot().await {
            Ok(commit) => {
                em.emit(EventKind::Checkpoint { after_seq, commit }).await?;
                Ok(())
            }
            Err(e) => {
                let reason = match e {
                    Error::Checkpoint(reason) => reason,
                    other => other.to_string(),
                };
                em.emit(EventKind::RunEnded {
                    reason: RunEndReason::Error,
                    detail: Some(format!("checkpoint failed: {reason}")),
                })
                .await?;
                Err(Error::Checkpoint(reason))
            }
        }
    }

    /// Starts a new session and runs it until the model ends its turn or a limit is hit.
    /// Budget, rate and turn limits are clean outcomes (`Ok`); store and provider failures are `Err`.
    pub async fn start(
        &self,
        spec: RunSpec,
        observer: &(dyn Fn(&Event) + Send + Sync),
    ) -> Result<RunOutcome> {
        if spec.max_turns == 0 {
            return Err(Error::InvalidSpec("max_turns must be > 0"));
        }
        if spec.max_output_tokens == 0 {
            return Err(Error::InvalidSpec("max_output_tokens must be > 0"));
        }
        if self.log.next_seq(&spec.session).await? != 0 {
            return Err(Error::SessionExists(spec.session));
        }
        let config = SessionConfig {
            task: spec.task.clone(),
            model: spec.model.clone(),
            effort: spec.effort,
            workdir: spec.workdir.clone(),
            tools: self.tools.names(),
            max_output_tokens: spec.max_output_tokens,
        };
        let mut em = Emitter::new(self.log.as_ref(), spec.session.clone(), 0, observer);
        em.emit(EventKind::SessionStarted {
            task: spec.task.clone(),
            model: spec.model,
            effort: spec.effort,
            workdir: spec.workdir.clone(),
            tools: config.tools.clone(),
            max_output_tokens: spec.max_output_tokens,
        })
        .await?;
        let run_started = em
            .emit(EventKind::RunStarted {
                max_turns: spec.max_turns,
                resumed: false,
            })
            .await?;
        self.checkpoint(&mut em, run_started).await?;
        let progress = Progress {
            messages: vec![user_task_message(&spec.task, &spec.workdir)],
            turns: 0,
            spend: Spend::default(),
        };
        self.run_loop(&mut em, &config, progress, spec.max_turns)
            .await
    }

    /// Resumes a session from its log. Model, effort, output ceiling and task come from the log.
    /// A call with `ToolStarted` and no `ToolFinished` is never re-run: it gets an error result
    /// (test: tests/resume.rs::resume_never_reexecutes_started_call).
    /// Results already logged after the last `ModelResponded` are reused, because the projection
    /// keeps finished calls pending until the whole group is done (unchecked).
    /// `turns` and `spend` of the outcome cover all invocations.
    pub async fn resume(
        &self,
        session: &SessionId,
        max_turns: u32,
        observer: &(dyn Fn(&Event) + Send + Sync),
    ) -> Result<RunOutcome> {
        if max_turns == 0 {
            return Err(Error::InvalidSpec("max_turns must be > 0"));
        }
        let events = self.log.read(session, 0).await?;
        if events.is_empty() {
            return Err(Error::SessionNotFound(session.clone()));
        }
        let state = crate::state::project(&events)?;
        if state.last_end == Some(RunEndReason::Completed) {
            return Err(Error::AlreadyCompleted(session.clone()));
        }
        if self.tools.names() != state.config.tools {
            return Err(Error::ConfigMismatch("tool set"));
        }
        let mut done: std::collections::HashMap<String, (String, bool)> =
            std::collections::HashMap::new();
        if !state.pending.is_empty() {
            let last_resp = events
                .iter()
                .rposition(|e| matches!(e.kind, EventKind::ModelResponded { .. }))
                .unwrap_or(0);
            for e in &events[last_resp..] {
                if let EventKind::ToolFinished {
                    call_id,
                    content,
                    is_error,
                } = &e.kind
                {
                    done.insert(call_id.clone(), (content.clone(), *is_error));
                }
            }
        }
        let mut em = Emitter::new(self.log.as_ref(), session.clone(), state.next_seq, observer);
        let run_started = em
            .emit(EventKind::RunStarted {
                max_turns,
                resumed: true,
            })
            .await?;
        self.checkpoint(&mut em, run_started).await?;
        let mut progress = Progress {
            messages: state.messages,
            turns: state.turns,
            spend: state.spend,
        };
        if !state.pending.is_empty() {
            let mut results = Vec::with_capacity(state.pending.len());
            for call in state.pending {
                let (content, is_error) = if let Some(r) = done.remove(&call.call_id) {
                    r
                } else if call.started {
                    let content = INTERRUPTED.to_owned();
                    em.emit(EventKind::ToolFinished {
                        call_id: call.call_id.clone(),
                        content: content.clone(),
                        is_error: true,
                    })
                    .await?;
                    (content, true)
                } else {
                    if self.cancel.is_cancelled() {
                        return end(&mut em, &progress, RunEndReason::Cancelled, None, None).await;
                    }
                    self.dispatch(&mut em, &call.call_id, &call.name, call.input)
                        .await?
                };
                results.push((call.call_id, content, is_error));
            }
            progress.messages.push(tool_results_message(&results));
        }
        self.run_loop(&mut em, &state.config, progress, max_turns)
            .await
    }

    /// The loop shared by `start` and resume. Invariant: makes at most `max_turns` model calls and
    /// appends exactly one `RunEnded` unless it returns `Err` (test: tests/agent.rs::turn_limit_stops_run).
    pub(crate) async fn run_loop(
        &self,
        em: &mut Emitter<'_>,
        config: &SessionConfig,
        mut p: Progress,
        max_turns: u32,
    ) -> Result<RunOutcome> {
        let mut calls = 0u32;
        loop {
            if self.cancel.is_cancelled() {
                return end(em, &p, RunEndReason::Cancelled, None, None).await;
            }
            if calls >= max_turns {
                return end(em, &p, RunEndReason::TurnLimit, None, None).await;
            }
            let request = build_request(config, &p.messages, &self.tools);
            let mut rate_retried = false;
            let resp = loop {
                if self.cancel.is_cancelled() {
                    return end(em, &p, RunEndReason::Cancelled, None, None).await;
                }
                let sent = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => None,
                    r = self.provider.send(request.clone()) => Some(r),
                };
                let Some(sent) = sent else {
                    return end(em, &p, RunEndReason::Cancelled, None, None).await;
                };
                match sent {
                    Ok(r) => break r,
                    Err(aos_model::Error::Spend(e @ SpendError::BudgetExceeded { .. })) => {
                        return end(
                            em,
                            &p,
                            RunEndReason::BudgetExceeded,
                            Some(e.to_string()),
                            None,
                        )
                        .await;
                    }
                    Err(aos_model::Error::Spend(SpendError::RateLimited {
                        retry_after_ms,
                        ..
                    })) => {
                        if rate_retried {
                            return end(em, &p, RunEndReason::RateLimited, None, None).await;
                        }
                        rate_retried = true;
                        let wait = Duration::from_millis(retry_after_ms.min(MAX_RATE_WAIT_MS));
                        tokio::select! {
                            biased;
                            () = self.cancel.cancelled() => {
                                return end(em, &p, RunEndReason::Cancelled, None, None).await;
                            }
                            () = tokio::time::sleep(wait) => {}
                        }
                    }
                    Err(e) => {
                        end(em, &p, RunEndReason::Error, Some(e.to_string()), None).await?;
                        return Err(Error::Model(e));
                    }
                }
            };
            calls += 1;
            p.turns += 1;
            let (turn_spend, cost_known) = response_spend(&resp);
            p.spend = add_spend(p.spend, turn_spend);
            let assistant = ChatMessage {
                role: Role::Assistant,
                parts: resp.parts.clone(),
            };
            let message =
                serde_json::to_value(&assistant).map_err(|_| Error::Encode("assistant message"))?;
            em.emit(EventKind::ModelResponded {
                turn: p.turns,
                message,
                stop: stop_name(resp.stop),
                spend: turn_spend,
                cost_known,
            })
            .await?;
            p.messages.push(assistant);

            let tool_calls: Vec<(String, String, serde_json::Value)> = resp
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::ToolCall { id, name, input } => {
                        Some((id.clone(), name.clone(), input.clone()))
                    }
                    _ => None,
                })
                .collect();

            if tool_calls.is_empty() {
                if resp.stop == StopReason::EndTurn {
                    let text = resp
                        .parts
                        .iter()
                        .filter_map(|part| match part {
                            Part::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    return end(em, &p, RunEndReason::Completed, None, Some(text)).await;
                }
                return end(
                    em,
                    &p,
                    RunEndReason::ModelStopped,
                    Some(stop_name(resp.stop)),
                    None,
                )
                .await;
            }

            let mut results = Vec::with_capacity(tool_calls.len());
            for (id, name, input) in tool_calls {
                if self.cancel.is_cancelled() {
                    return end(em, &p, RunEndReason::Cancelled, None, None).await;
                }
                let (content, is_error) = self.dispatch(em, &id, &name, input).await?;
                results.push((id, content, is_error));
            }
            p.messages.push(tool_results_message(&results));
        }
    }

    /// Runs one call after logging `ToolStarted`; returns `(content, is_error)` after logging
    /// `ToolFinished`. Invariant: an irreversible call without approval is never executed (test: tests/agent.rs::irreversible_denied_by_default).
    /// Event order is `ToolStarted`, `ToolApproval`, `ToolFinished` (test: crates/aos-harness/tests/agent.rs::irreversible_approved_logs_started_approval_finished, crates/aos-harness/tests/agent.rs::irreversible_denied_logs_started_approval_finished).
    async fn dispatch(
        &self,
        em: &mut Emitter<'_>,
        id: &str,
        name: &str,
        input: serde_json::Value,
    ) -> Result<(String, bool)> {
        em.emit(EventKind::ToolStarted {
            call_id: id.to_owned(),
            name: name.to_owned(),
            input: input.clone(),
        })
        .await?;
        self.execute_started(em, id, name, input).await
    }

    /// Approval, execution and `ToolFinished` for a call whose `ToolStarted` is already logged.
    async fn execute_started(
        &self,
        em: &mut Emitter<'_>,
        id: &str,
        name: &str,
        input: serde_json::Value,
    ) -> Result<(String, bool)> {
        let mut mutated = false;
        let (content, is_error) = match self.tools.get(name) {
            None => (format!("unknown tool: {name}"), true),
            Some(tool) => {
                let risk = tool.spec().risk;
                let decision = if risk == Risk::Irreversible {
                    let req = ApprovalRequest {
                        call_id: id.to_owned(),
                        tool: name.to_owned(),
                        input: input.clone(),
                        risk,
                    };
                    let decision = tokio::select! {
                        biased;
                        () = self.cancel.cancelled() => None,
                        ok = self.approver.approve(&req) => Some(ok),
                    };
                    em.emit(EventKind::ToolApproval {
                        call_id: id.to_owned(),
                        approved: decision == Some(true),
                    })
                    .await?;
                    decision
                } else {
                    Some(true)
                };
                match decision {
                    Some(true) => {
                        mutated = risk != Risk::ReadOnly;
                        match tool.execute(&self.ctx, input).await {
                            Ok(out) => (out.content, out.is_error),
                            Err(e) => (e.to_string(), true),
                        }
                    }
                    Some(false) => (DENIED.to_owned(), true),
                    None => (CANCELLED_BEFORE_APPROVAL.to_owned(), true),
                }
            }
        };
        let finished = em
            .emit(EventKind::ToolFinished {
                call_id: id.to_owned(),
                content: content.clone(),
                is_error,
            })
            .await?;
        if mutated {
            self.checkpoint(em, finished).await?;
        }
        Ok((content, is_error))
    }
}
