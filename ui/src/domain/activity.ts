import { useEffect, useState } from "react";
import type { SessionEvent, SessionSummary, SolveOutcome } from "../api/types";
import { LIVE_STATES } from "../api/types";
import type { TimelineNode } from "./sessionTree";

export type ActivityKind =
  | "thinking"
  | "tool"
  | "planning"
  | "judging"
  | "awaiting_approval"
  | "offline";

export interface LiveActivity {
  kind: ActivityKind;
  label: string;
  detail: string | null;
  sinceUnixMs: number;
}

export interface DeriveActivityInput {
  session: SessionSummary | null;
  events: SessionEvent[];
  nodes: TimelineNode[];
  solveOutcome: SolveOutcome | null;
  offline: boolean;
}

function solveActivity(
  events: SessionEvent[],
  solveOutcome: SolveOutcome | null,
  sinceUnixMs: number,
): LiveActivity {
  const last = events.at(-1);
  if (
    !last ||
    last.kind.type === "request_received" ||
    last.kind.type === "follow_up_received" ||
    solveOutcome?.status === "planning"
  ) {
    return {
      kind: "planning",
      label: "Planning",
      detail: "Decomposing request into verifiable nodes",
      sinceUnixMs,
    };
  }
  if (last.kind.type === "node_routed") {
    const target = last.node ? `Running ${last.node}` : "Running node";
    const rung = last.kind.choice
      ? `${last.kind.choice.tier}/${last.kind.choice.effort}`
      : "deterministic";
    return { kind: "thinking", label: target, detail: rung, sinceUnixMs };
  }
  if (last.kind.type === "decided") {
    const target = last.node ? `Judging ${last.node}` : "Judging";
    return { kind: "judging", label: target, detail: last.kind.backend, sinceUnixMs };
  }
  return { kind: "thinking", label: "Working", detail: "Orchestrating next step", sinceUnixMs };
}

function runActivity(
  session: SessionSummary,
  nodes: TimelineNode[],
  sinceUnixMs: number,
): LiveActivity {
  const runningTools = nodes.filter(
    (n) => (n.kind === "tool" || n.kind === "shell") && n.status === "running",
  );
  if (runningTools.length === 1) {
    const tool = runningTools[0];
    if (tool) {
      const startedAt = tool.events.at(-1)?.at_unix_ms ?? sinceUnixMs;
      return {
        kind: "tool",
        label: `Running ${tool.toolName ?? "tool"}`,
        detail: tool.title,
        sinceUnixMs: startedAt,
      };
    }
  }
  if (runningTools.length > 1) {
    const names = runningTools.map((t) => t.toolName ?? t.kind).join(", ");
    return {
      kind: "tool",
      label: `Running ${runningTools.length} tools`,
      detail: names,
      sinceUnixMs,
    };
  }
  return { kind: "thinking", label: "Thinking", detail: session.model || null, sinceUnixMs };
}

export function deriveActivity(input: DeriveActivityInput): LiveActivity | null {
  const { session, events, nodes, solveOutcome, offline } = input;
  if (!session || !LIVE_STATES.has(session.state)) {
    return null;
  }
  const sinceUnixMs = events.at(-1)?.at_unix_ms ?? session.started_at_unix_ms;
  if (offline) {
    return {
      kind: "offline",
      label: "Connection lost",
      detail: "Waiting for aos ui server to reconnect",
      sinceUnixMs,
    };
  }
  if (session.state === "awaiting_approval") {
    return {
      kind: "awaiting_approval",
      label: "Waiting for approval",
      detail: "Review the pending tool call above",
      sinceUnixMs,
    };
  }
  if (session.model === "solve") {
    return solveActivity(events, solveOutcome, sinceUnixMs);
  }
  return runActivity(session, nodes, sinceUnixMs);
}

export function useElapsedMs(sinceUnixMs: number | null): number {
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (sinceUnixMs === null) {
      return;
    }
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [sinceUnixMs]);

  if (sinceUnixMs === null) {
    return 0;
  }
  return Math.max(0, now - sinceUnixMs);
}
