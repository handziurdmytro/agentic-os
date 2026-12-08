import type { EventKind, SessionEvent, ShellRecord } from "../api/types";
import { summarizeEvent, summarizeToolInput, truncate } from "./format";

export type TimelineNodeKind =
  | "session"
  | "turn"
  | "tool"
  | "user"
  | "solve"
  | "decision"
  | "end"
  | "meta";

export interface TimelineNode {
  id: string;
  kind: TimelineNodeKind;
  title: string;
  subtitle: string;
  status: "ok" | "running" | "warn" | "err" | "muted";
  seqStart: number;
  seqEnd: number;
  costMicroUsd: number;
  events: SessionEvent[];
  shell?: ShellRecord;
  depth: number;
}

export interface SessionStats {
  eventsCount: number;
  turns: number;
  tools: number;
  errors: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  costMicroUsd: number;
  costComplete: boolean;
}

export type MachineStage =
  | "idle"
  | "prompt"
  | "model"
  | "approval"
  | "tool"
  | "verify"
  | "done";

const STAGE_BY_EVENT: Record<EventKind["type"], MachineStage> = {
  session_started: "prompt",
  run_started: "prompt",
  user_message: "prompt",
  request_received: "prompt",
  model_responded: "model",
  node_routed: "model",
  tool_started: "approval",
  tool_approval: "tool",
  shell_executed: "tool",
  tool_finished: "tool",
  checkpoint: "tool",
  decided: "verify",
  verified: "verify",
  run_ended: "done",
  forked: "done",
  unknown: "model",
};

export function deriveMachineStage(events: SessionEvent[]): MachineStage {
  const last = events.at(-1);
  if (!last) {
    return "idle";
  }
  return STAGE_BY_EVENT[last.kind.type] ?? "model";
}

export function computeStats(events: SessionEvent[]): SessionStats {
  const stats: SessionStats = {
    eventsCount: events.length,
    turns: 0,
    tools: 0,
    errors: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    costMicroUsd: 0,
    costComplete: true,
  };

  for (const ev of events) {
    applyEventStats(stats, ev);
  }
  return stats;
}

function applyEventStats(stats: SessionStats, ev: SessionEvent): void {
  const k = ev.kind;
  if (k.type === "model_responded") {
    stats.turns += 1;
    stats.inputTokens += k.spend.input_tokens;
    stats.outputTokens += k.spend.output_tokens;
    stats.cacheReadTokens += k.spend.cache_read_tokens;
    stats.costMicroUsd += k.spend.cost;
    if (!k.cost_known) {
      stats.costComplete = false;
    }
  } else if (k.type === "decided") {
    stats.costMicroUsd += k.cost;
  } else if (k.type === "tool_started") {
    stats.tools += 1;
  } else if (k.type === "tool_finished" && k.is_error) {
    stats.errors += 1;
  } else if (k.type === "verified" && !k.passed) {
    stats.errors += 1;
  }
}

export function buildTimeline(events: SessionEvent[]): TimelineNode[] {
  const nodes: TimelineNode[] = [];
  const toolByCall = new Map<string, TimelineNode>();

  for (const ev of events) {
    appendTimelineEvent(nodes, toolByCall, ev);
  }
  return nodes;
}

function appendTimelineEvent(
  nodes: TimelineNode[],
  toolByCall: Map<string, TimelineNode>,
  ev: SessionEvent,
): void {
  const k = ev.kind;
  if (k.type === "tool_started") {
    const node: TimelineNode = {
      id: `tool-${k.call_id}`,
      kind: "tool",
      title: k.name,
      subtitle: summarizeToolInput(k.input),
      status: "running",
      seqStart: ev.seq,
      seqEnd: ev.seq,
      costMicroUsd: 0,
      events: [ev],
      depth: 1,
    };
    toolByCall.set(k.call_id, node);
    nodes.push(node);
    return;
  }

  if (k.type === "tool_approval" || k.type === "shell_executed" || k.type === "tool_finished") {
    const existing = toolByCall.get(k.call_id);
    if (existing) {
      updateToolNode(existing, ev);
      return;
    }
  }

  nodes.push(createStandaloneNode(ev));
}

function updateToolNode(node: TimelineNode, ev: SessionEvent): void {
  node.seqEnd = ev.seq;
  node.events.push(ev);
  const k = ev.kind;
  if (k.type === "tool_approval" && !k.approved) {
    node.status = "warn";
  } else if (k.type === "shell_executed") {
    node.shell = k.record;
  } else if (k.type === "tool_finished") {
    node.status = k.is_error ? "err" : "ok";
  }
}

type NodeOverrides = Partial<
  Pick<TimelineNode, "kind" | "title" | "subtitle" | "status" | "costMicroUsd" | "depth">
>;

const STANDALONE_OVERRIDES: Partial<{
  [K in EventKind["type"]]: (
    k: Extract<EventKind, { type: K }>,
    ev: SessionEvent,
  ) => NodeOverrides;
}> = {
  session_started: (k) => ({
    kind: "session",
    title: "Session started",
    subtitle: truncate(k.task, 80),
    status: "ok",
  }),
  model_responded: (k) => ({
    kind: "turn",
    title: `Turn ${k.turn}`,
    subtitle: k.stop,
    status: k.stop === "end_turn" ? "ok" : "running",
    costMicroUsd: k.spend.cost,
  }),
  user_message: (k) => ({
    kind: "user",
    title: "User message",
    subtitle: truncate(k.text, 80),
    status: "ok",
  }),
  decided: (k) => ({
    kind: "decision",
    title: `Judge: ${k.question}`,
    subtitle: `${k.backend} · p=${k.probability.toFixed(2)}`,
    status: k.probability >= 0.5 ? "ok" : "err",
    costMicroUsd: k.cost,
    depth: 1,
  }),
  verified: (k, ev) => ({
    kind: "solve",
    title: ev.node ? `Verify ${ev.node}` : "Verified",
    subtitle: k.passed ? "passed" : truncate(k.reason ?? "failed", 80),
    status: k.passed ? "ok" : "err",
    depth: 1,
  }),
  run_ended: (k) => ({
    kind: "end",
    title: `Run ended: ${k.reason.replace(/_/g, " ")}`,
    subtitle: k.detail ? truncate(k.detail, 80) : "",
    status: k.reason === "completed" ? "ok" : "warn",
  }),
};

function createStandaloneNode(ev: SessionEvent): TimelineNode {
  const base: TimelineNode = {
    id: `ev-${ev.seq}`,
    kind: "meta",
    title: ev.kind.type.replace(/_/g, " "),
    subtitle: summarizeEvent(ev),
    status: "muted",
    seqStart: ev.seq,
    seqEnd: ev.seq,
    costMicroUsd: 0,
    events: [ev],
    depth: 0,
  };
  const fn = STANDALONE_OVERRIDES[ev.kind.type] as
    | ((k: EventKind, e: SessionEvent) => NodeOverrides)
    | undefined;
  return fn ? { ...base, ...fn(ev.kind, ev) } : base;
}

export function parseJsonl(text: string): SessionEvent[] {
  const out: SessionEvent[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) {
      continue;
    }
    try {
      const parsed = JSON.parse(line) as SessionEvent;
      if (parsed && typeof parsed.seq === "number" && parsed.kind) {
        out.push(parsed);
      }
    } catch {
      continue;
    }
  }
  return out.sort((a, b) => a.seq - b.seq);
}
