export type SandboxMode = "bwrap" | "none";

export type EffortLevel = "low" | "medium" | "high" | "xhigh" | "max";

export type JudgeChoice = "jev" | "model" | "none";

export type ToolRisk = "read_only" | "reversible" | "irreversible";

export type SessionState =
  | "running"
  | "awaiting_approval"
  | "completed"
  | "turn_limit"
  | "budget_exceeded"
  | "rate_limited"
  | "model_stopped"
  | "cancelled"
  | "error"
  | "interrupted";

export interface UiConfig {
  models: string[];
  sandbox: SandboxMode;
  network: boolean;
  db: string;
}

export interface SessionSummary {
  session: string;
  task: string;
  model: string;
  workdir: string;
  started_at_unix_ms: number;
  last_seq: number;
  cost_micro_usd: number;
  state: SessionState;
  parent: string | null;
}

export interface ModelRef {
  provider: string;
  model: string;
}

export interface Spend {
  cost: number;
  input_tokens: number;
  cache_write_tokens: number;
  cache_read_tokens: number;
  output_tokens: number;
}

export type MessagePart =
  | { type: "text"; text: string }
  | { type: "tool_call"; id: string; name: string; input: unknown }
  | { type: "tool_result"; call_id: string; content: MessagePart[]; is_error: boolean }
  | { type: "opaque"; model: ModelRef; raw: unknown }
  | { type: "unknown" };

export interface AssistantMessage {
  role: string;
  parts: MessagePart[];
}

export interface ShellRecord {
  command: string;
  cwd: string;
  exit_code: number | null;
  stdout: string;
  stderr: string;
  duration_ms: number;
  timed_out: boolean;
  risk: string;
  reason: string;
}

export interface ModelChoice {
  tier: string;
  effort: EffortLevel;
  advisor?: string | null;
}

export type EventKind =
  | {
      type: "session_started";
      task: string;
      model: ModelRef;
      effort: EffortLevel | null;
      workdir: string;
      tools: string[];
      max_output_tokens: number;
    }
  | { type: "run_started"; max_turns: number; resumed: boolean }
  | {
      type: "model_responded";
      turn: number;
      message: AssistantMessage;
      stop: string;
      spend: Spend;
      cost_known: boolean;
    }
  | { type: "tool_started"; call_id: string; name: string; input: unknown }
  | { type: "tool_approval"; call_id: string; approved: boolean }
  | { type: "shell_executed"; call_id: string; record: ShellRecord }
  | { type: "tool_finished"; call_id: string; content: string; is_error: boolean }
  | { type: "checkpoint"; after_seq: number; commit: string }
  | { type: "user_message"; text: string }
  | {
      type: "forked";
      parent: string;
      at_seq: number;
      checkpoint: string | null;
      undo: string | null;
    }
  | { type: "run_ended"; reason: string; detail: string | null }
  | { type: "request_received"; request: string; text: string; workdir?: string }
  | { type: "follow_up_received"; text: string }
  | {
      type: "planned";
      nodes: { id: string; title: string }[];
      cost: number;
      replan: boolean;
      accepted: boolean;
    }
  | {
      type: "node_routed";
      choice: ModelChoice | null;
      source?: string;
      expected_cost?: number;
      observations?: number;
    }
  | {
      type: "attempt_recorded";
      session: string;
      model: string;
      effort: EffortLevel | null;
      passed: boolean;
      cost: number;
      reason: string;
      complexity?: number;
      budget?: number;
    }
  | {
      type: "decided";
      question: string;
      backend: string;
      value: unknown;
      probability: number;
      cost: number;
    }
  | { type: "verified"; passed: boolean; reason: string | null }
  | { type: "unknown" };

export interface SessionEvent {
  session: string;
  seq: number;
  at_unix_ms: number;
  node: string | null;
  kind: EventKind;
}

export interface PendingApproval {
  session: string;
  call_id: string;
  tool: string;
  input: unknown;
  risk: ToolRisk;
  reason: string;
}

export interface RollbackPoint {
  seq: number;
  checkpoint: string | null;
  needs_message: boolean;
}

export interface FileChange {
  path: string;
  kind: string;
  added: number | null;
  removed: number | null;
}

export interface RunRequestPayload {
  task: string;
  workdir: string;
  model?: string;
  effort?: EffortLevel;
  max_turns?: number;
}

export interface SolveRequestPayload {
  text: string;
  workdir: string;
  planner_model?: string;
  judge?: JudgeChoice;
}

export interface RequestSummary {
  id: string;
  text: string;
  status: string;
  verified: boolean;
  cost: number;
  started_at_unix_ms: number;
}

export interface AttemptResult {
  session: string;
  model: string;
  effort: EffortLevel | null;
  passed: boolean;
  cost: number;
  reason: string;
}

export interface NodeResult {
  id: string;
  title: string;
  attempts: AttemptResult[];
  passed: boolean;
  replaced: boolean;
}

export interface SolveOutcome {
  request: string;
  status: string;
  nodes: NodeResult[];
  verified: boolean;
  cost: number;
  detail: string | null;
}

export const LIVE_STATES: ReadonlySet<SessionState> = new Set([
  "running",
  "awaiting_approval",
]);

export type Tier = "haiku" | "sonnet" | "opus" | "fable";

export interface RungKey {
  tier: Tier;
  effort: EffortLevel;
  advisor: Tier | null;
}

export interface StatsBucket {
  kind: string;
  complexity: number;
  rung: RungKey;
  n: number;
  passed: number;
  pass_rate: number;
  mean_cost: number;
}

export interface StatsPick {
  kind: string;
  complexity: number;
  rung: RungKey;
  source: "policy" | "stats" | "pooled" | "explore";
  expected_cost: number;
  n: number;
}

export interface StatsReport {
  buckets: StatsBucket[];
  picks: StatsPick[];
}
