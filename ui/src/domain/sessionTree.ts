import type { EventKind, MessagePart, SessionEvent, ShellRecord } from "../api/types";
import { summarizeEvent, summarizeToolInput, truncate } from "./format";

export type TimelineNodeKind =
  | "prompt"
  | "turn"
  | "tool"
  | "shell"
  | "decision"
  | "verify"
  | "end"
  | "meta";

export type NodeStatus = "ok" | "running" | "warn" | "err" | "muted";

export interface TimelineNode {
  id: string;
  parentId: string | null;
  lane: 0 | 1;
  kind: TimelineNodeKind;
  title: string;
  subtitle: string;
  text: string;
  status: NodeStatus;
  seqStart: number;
  seqEnd: number;
  costMicroUsd: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  events: SessionEvent[];
  shell?: ShellRecord;
  toolName?: string;
  toolInput?: unknown;
  toolOutput?: string;
  toolError?: boolean;
  approved?: boolean;
  checkpointCommit?: string;
  workNode?: string | null;
  judges?: { question: string; probability: number }[];
}

export interface SessionStats {
  eventsCount: number;
  turns: number;
  tools: number;
  shellCalls: number;
  errors: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  costMicroUsd: number;
  costComplete: boolean;
  planNodes: number;
  attempts: number;
  attemptsPassed: number;
  judgeCalls: number;
  solveCostMicroUsd: number;
}

export function computeStats(events: SessionEvent[]): SessionStats {
  const stats: SessionStats = {
    eventsCount: events.length,
    turns: 0,
    tools: 0,
    shellCalls: 0,
    errors: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    costMicroUsd: 0,
    costComplete: true,
    planNodes: 0,
    attempts: 0,
    attemptsPassed: 0,
    judgeCalls: 0,
    solveCostMicroUsd: 0,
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
    stats.cacheWriteTokens += k.spend.cache_write_tokens;
    stats.costMicroUsd += k.spend.cost;
    if (!k.cost_known) {
      stats.costComplete = false;
    }
  } else if (k.type === "decided") {
    stats.costMicroUsd += k.cost;
    stats.judgeCalls += 1;
  } else if (k.type === "planned" || k.type === "attempt_recorded") {
    applySolveStats(stats, k);
  } else if (k.type === "tool_started") {
    stats.tools += 1;
  } else if (k.type === "shell_executed") {
    stats.shellCalls += 1;
  } else if ((k.type === "tool_finished" && k.is_error) || (k.type === "verified" && !k.passed)) {
    stats.errors += 1;
  }
}

function applySolveStats(
  stats: SessionStats,
  k: Extract<EventKind, { type: "planned" | "attempt_recorded" }>,
): void {
  stats.solveCostMicroUsd += k.cost;
  if (k.type === "planned") {
    stats.planNodes = k.nodes.length;
    return;
  }
  stats.attempts += 1;
  stats.attemptsPassed += k.passed ? 1 : 0;
}

function extractAssistantText(parts: MessagePart[]): string {
  const chunks: string[] = [];
  for (const part of parts) {
    if (part.type === "text" && part.text.trim()) {
      chunks.push(part.text);
    }
  }
  return chunks.join("\n\n");
}

interface BuildCtx {
  nodes: TimelineNode[];
  toolByCall: Map<string, TimelineNode>;
  lastTrunkId: string | null;
}

export function buildTimeline(events: SessionEvent[]): TimelineNode[] {
  const ctx: BuildCtx = { nodes: [], toolByCall: new Map(), lastTrunkId: null };
  for (const ev of events) {
    appendEvent(ctx, ev);
  }
  return ctx.nodes;
}

function appendEvent(ctx: BuildCtx, ev: SessionEvent): void {
  const k = ev.kind;
  if (k.type === "run_started") {
    return;
  }
  if (k.type === "checkpoint") {
    attachCheckpoint(ctx.nodes, k.after_seq, k.commit, ev);
    return;
  }
  if (k.type === "tool_started") {
    addToolNode(ctx, ev, k);
    return;
  }
  if (k.type === "tool_approval" || k.type === "shell_executed" || k.type === "tool_finished") {
    const existing = ctx.toolByCall.get(k.call_id);
    if (existing) {
      updateToolNode(existing, ev);
      return;
    }
  }
  if (k.type === "decided" && mergeJudge(ctx, ev, k)) {
    return;
  }
  const node = createTrunkOrBranchNode(ev, ctx.lastTrunkId);
  ctx.nodes.push(node);
  if (node.lane === 0) {
    ctx.lastTrunkId = node.id;
  }
}

function judgeStatus(isAccept: boolean, probability: number): NodeStatus {
  if (!isAccept) {
    return "muted";
  }
  return probability >= 0.5 ? "ok" : "err";
}

function judgeSubtitle(judges: { probability: number }[]): string {
  const min = Math.min(...judges.map((j) => j.probability));
  return `${judges.length} checks · min p=${min.toFixed(2)}`;
}

function mergeJudge(
  ctx: BuildCtx,
  ev: SessionEvent,
  k: { question: string; probability: number; cost: number },
): boolean {
  if (!k.question.startsWith("accept")) {
    return false;
  }
  const last = ctx.nodes.at(-1);
  if (!last || !last.judges || last.workNode !== ev.node) {
    return false;
  }
  last.judges.push({ question: k.question, probability: k.probability });
  last.subtitle = judgeSubtitle(last.judges);
  last.costMicroUsd += k.cost;
  last.seqEnd = ev.seq;
  last.events.push(ev);
  if (k.probability < 0.5) {
    last.status = "err";
  }
  last.text = last.judges.map((j) => `${j.question}: p=${j.probability.toFixed(2)}`).join("\n");
  return true;
}

function attachCheckpoint(
  nodes: TimelineNode[],
  afterSeq: number,
  commit: string,
  ev: SessionEvent,
): void {
  for (let i = nodes.length - 1; i >= 0; i -= 1) {
    const n = nodes[i];
    if (n && n.seqEnd <= afterSeq) {
      n.checkpointCommit = commit;
      n.seqEnd = Math.max(n.seqEnd, ev.seq);
      n.events.push(ev);
      return;
    }
  }
}

function addToolNode(
  ctx: BuildCtx,
  ev: SessionEvent,
  tool: { call_id: string; name: string; input: unknown },
): void {
  const isShell = tool.name === "bash" || tool.name === "verify";
  const node: TimelineNode = {
    id: `tool-${tool.call_id}`,
    parentId: ctx.lastTrunkId,
    lane: 1,
    kind: isShell ? "shell" : "tool",
    title: isShell ? `$ ${summarizeToolInput(tool.input)}` : tool.name,
    subtitle: isShell ? tool.name : summarizeToolInput(tool.input),
    text: "",
    status: "running",
    seqStart: ev.seq,
    seqEnd: ev.seq,
    costMicroUsd: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    events: [ev],
    toolName: tool.name,
    toolInput: tool.input,
  };
  ctx.toolByCall.set(tool.call_id, node);
  ctx.nodes.push(node);
}

function updateToolNode(node: TimelineNode, ev: SessionEvent): void {
  node.seqEnd = ev.seq;
  node.events.push(ev);
  const k = ev.kind;
  if (k.type === "tool_approval") {
    node.approved = k.approved;
    if (!k.approved) {
      node.status = "warn";
    }
  } else if (k.type === "shell_executed") {
    node.kind = "shell";
    node.shell = k.record;
    node.title = `$ ${truncate(k.record.command, 56)}`;
    node.subtitle = `${k.record.risk} · exit ${k.record.exit_code ?? "—"}`;
  } else if (k.type === "tool_finished") {
    node.toolOutput = k.content;
    node.toolError = k.is_error;
    node.status = k.is_error ? "err" : "ok";
  }
}

type NodePatch = Partial<TimelineNode>;

const NODE_BUILDERS: Partial<{
  [K in EventKind["type"]]: (k: Extract<EventKind, { type: K }>, ev: SessionEvent) => NodePatch;
}> = {
  session_started: (k) => ({
    kind: "prompt",
    lane: 0,
    title: "Prompt",
    subtitle: truncate(k.task, 48),
    text: k.task,
    status: "ok",
  }),
  request_received: (k) => ({
    kind: "prompt",
    lane: 0,
    title: "Request",
    subtitle: truncate(k.text, 48),
    text: k.text,
    status: "ok",
  }),
  user_message: (k) => ({
    kind: "prompt",
    lane: 0,
    title: "User",
    subtitle: truncate(k.text, 48),
    text: k.text,
    status: "ok",
  }),
  model_responded: (k) => {
    const text = extractAssistantText(k.message.parts);
    return {
      kind: "turn",
      lane: 0,
      title: `Turn ${k.turn}`,
      subtitle: text ? truncate(text, 48) : k.stop,
      text,
      status: k.stop === "end_turn" ? "ok" : "running",
      costMicroUsd: k.spend.cost,
      inputTokens: k.spend.input_tokens,
      outputTokens: k.spend.output_tokens,
      cacheReadTokens: k.spend.cache_read_tokens,
      cacheWriteTokens: k.spend.cache_write_tokens,
    };
  },
  decided: (k, ev) => {
    const isAccept = k.question.startsWith("accept");
    return {
      kind: "decision",
      lane: 1,
      title: isAccept ? "Judge: acceptance" : `Judge: ${k.question}`,
      subtitle: isAccept ? judgeSubtitle([k]) : `${k.backend} · p=${k.probability.toFixed(2)}`,
      text: `${k.question}: p=${k.probability.toFixed(2)} via ${k.backend}`,
      status: judgeStatus(isAccept, k.probability),
      costMicroUsd: k.cost,
      workNode: ev.node,
      judges: isAccept ? [{ question: k.question, probability: k.probability }] : undefined,
    };
  },
  follow_up_received: (k) => ({
    kind: "prompt",
    lane: 0,
    title: "Follow-up",
    subtitle: truncate(k.text, 48),
    text: k.text,
    status: "ok",
  }),
  planned: (k) => ({
    kind: "meta",
    lane: 0,
    title: k.replan ? "Re-plan" : "Plan",
    subtitle: `${k.nodes.length} nodes · ${k.accepted ? "accepted" : "rejected"}`,
    text: k.nodes.map((n, i) => `${i + 1}. ${n.id}: ${n.title}`).join("\n"),
    status: k.accepted ? "ok" : "warn",
    costMicroUsd: k.cost,
  }),
  node_routed: (k, ev) => ({
    kind: "meta",
    lane: 0,
    title: `Route ${ev.node ?? ""}`.trim(),
    subtitle: k.choice
      ? `${k.choice.tier}/${k.choice.effort}${k.source ? ` · ${k.source}` : ""}`
      : "deterministic",
    status: "running",
    workNode: ev.node,
  }),
  attempt_recorded: (k, ev) => ({
    kind: "verify",
    lane: 0,
    title: `${k.passed ? "Passed" : "Failed"} ${ev.node ?? ""}`.trim(),
    subtitle: `${k.model.replace(/^claude-/, "")}/${k.effort ?? "default"}`,
    text: k.reason,
    status: k.passed ? "ok" : "err",
    costMicroUsd: k.cost,
    workNode: ev.node,
  }),
  verified: (k, ev) => ({
    kind: "verify",
    lane: 1,
    title: ev.node ? `Verify ${ev.node}` : "Verify",
    subtitle: k.passed ? "passed" : truncate(k.reason ?? "failed", 48),
    status: k.passed ? "ok" : "err",
  }),
  forked: (k) => ({
    kind: "meta",
    lane: 0,
    title: "Forked",
    subtitle: `from #${k.at_seq}`,
    status: "warn",
    checkpointCommit: k.checkpoint ?? undefined,
  }),
  run_ended: (k) => ({
    kind: "end",
    lane: 0,
    title: k.reason.replace(/_/g, " "),
    subtitle: k.detail ? truncate(k.detail, 48) : "",
    text: k.detail ?? "",
    status: k.reason === "completed" ? "ok" : "warn",
  }),
};

function createTrunkOrBranchNode(ev: SessionEvent, parentId: string | null): TimelineNode {
  const base: TimelineNode = {
    id: `ev-${ev.seq}`,
    parentId,
    lane: 0,
    kind: "meta",
    title: ev.kind.type.replace(/_/g, " "),
    subtitle: summarizeEvent(ev),
    text: "",
    status: "muted",
    seqStart: ev.seq,
    seqEnd: ev.seq,
    costMicroUsd: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    events: [ev],
  };
  const fn = NODE_BUILDERS[ev.kind.type] as
    | ((k: EventKind, e: SessionEvent) => NodePatch)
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
