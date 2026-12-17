import type { EventKind, SessionEvent, SessionState } from "../api/types";

export function formatMicroUsd(microUsd: number): string {
  const safe = Math.max(0, Math.round(microUsd));
  const whole = Math.floor(safe / 1_000_000);
  const frac = String(safe % 1_000_000).padStart(6, "0");
  return `$${whole}.${frac}`;
}

export function formatTime(unixMs: number): string {
  if (!unixMs) {
    return "—";
  }
  return new Date(unixMs).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function formatAgo(unixMs: number, now = Date.now()): string {
  if (!unixMs) {
    return "—";
  }
  const sec = Math.max(0, Math.round((now - unixMs) / 1000));
  if (sec < 60) {
    return `${sec}s ago`;
  }
  if (sec < 3600) {
    return `${Math.floor(sec / 60)}m ago`;
  }
  if (sec < 86400) {
    return `${Math.floor(sec / 3600)}h ago`;
  }
  return `${Math.floor(sec / 86400)}d ago`;
}

export function formatDuration(ms: number): string {
  if (ms < 1000) {
    return `${ms} ms`;
  }
  return `${(ms / 1000).toFixed(1)} s`;
}

export function formatElapsed(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  if (totalSec < 60) {
    return `${totalSec}s`;
  }
  const mins = Math.floor(totalSec / 60);
  const secs = String(totalSec % 60).padStart(2, "0");
  if (mins < 60) {
    return `${mins}m ${secs}s`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = String(mins % 60).padStart(2, "0");
  return `${hours}h ${remMins}m`;
}

export function formatTokens(count: number): string {
  if (count >= 1_000_000) {
    return `${(count / 1_000_000).toFixed(2)}M`;
  }
  if (count >= 1_000) {
    return `${(count / 1_000).toFixed(1)}k`;
  }
  return String(count);
}

export function truncate(text: string, max = 80): string {
  const single = text.replace(/\s+/g, " ").trim();
  if (single.length <= max) {
    return single;
  }
  return `${single.slice(0, max - 1)}…`;
}

export function summarizeToolInput(input: unknown): string {
  if (input === null || input === undefined) {
    return "";
  }
  if (typeof input === "string") {
    return truncate(input, 72);
  }
  if (typeof input === "object") {
    const rec = input as Record<string, unknown>;
    const preferred = rec.command ?? rec.path ?? rec.pattern ?? rec.query;
    if (typeof preferred === "string") {
      return truncate(preferred, 72);
    }
  }
  return truncate(JSON.stringify(input), 72);
}

export type TagTone = "ok" | "info" | "warn" | "err" | "muted";

const STATE_TONES: Record<string, TagTone> = {
  completed: "ok",
  verified: "ok",
  running: "info",
  planning: "info",
  awaiting_approval: "warn",
  turn_limit: "warn",
  rate_limited: "warn",
  cancelled: "warn",
  interrupted: "warn",
  error: "err",
  failed: "err",
  budget_exceeded: "err",
  model_stopped: "err",
};

export function stateTone(state: SessionState | string): TagTone {
  return STATE_TONES[state] ?? "muted";
}

export function stateLabel(state: SessionState | string): string {
  return state.replace(/_/g, " ");
}

type EventFormatter<K extends EventKind["type"]> = (
  kind: Extract<EventKind, { type: K }>,
) => string;

const EVENT_SUMMARIES: { [K in EventKind["type"]]: EventFormatter<K> } = {
  session_started: (k) => `${k.model.model} · ${truncate(k.task, 64)}`,
  run_started: (k) => `${k.resumed ? "resumed" : "started"} · max ${k.max_turns} turns`,
  model_responded: (k) => `turn ${k.turn} · ${k.stop} · ${formatMicroUsd(k.spend.cost)}`,
  tool_started: (k) => `${k.name} ${summarizeToolInput(k.input)}`,
  tool_approval: (k) => `${k.call_id} · ${k.approved ? "approved" : "denied"}`,
  shell_executed: (k) =>
    `${k.record.risk} · exit ${k.record.exit_code ?? "—"} · ${truncate(k.record.command, 56)}`,
  tool_finished: (k) => `${k.call_id} · ${k.is_error ? "error" : "ok"}`,
  checkpoint: (k) => `after #${k.after_seq} · ${k.commit.slice(0, 8)}`,
  user_message: (k) => truncate(k.text, 72),
  forked: (k) => `from ${k.parent} @ #${k.at_seq}`,
  run_ended: (k) => (k.detail ? `${k.reason}: ${truncate(k.detail, 60)}` : k.reason),
  request_received: (k) => `${k.request} · ${truncate(k.text, 64)}`,
  follow_up_received: (k) => truncate(k.text, 72),
  planned: (k) => `${k.replan ? "re-plan" : "plan"} · ${k.nodes.length} nodes · ${formatMicroUsd(k.cost)}`,
  node_routed: (k) => (k.choice ? `${k.choice.tier}/${k.choice.effort}` : "deterministic"),
  attempt_recorded: (k) =>
    `${k.model}/${k.effort ?? "default"} · ${k.passed ? "passed" : "failed"} · ${formatMicroUsd(k.cost)}`,
  decided: (k) => `${k.question} via ${k.backend} · p=${k.probability.toFixed(2)}`,
  verified: (k) => (k.passed ? "passed" : `failed: ${truncate(k.reason ?? "", 60)}`),
  unknown: () => "unknown",
};

export function summarizeEvent(event: SessionEvent): string {
  const formatter = EVENT_SUMMARIES[event.kind.type] as (kind: EventKind) => string;
  return formatter ? formatter(event.kind) : event.kind.type;
}
