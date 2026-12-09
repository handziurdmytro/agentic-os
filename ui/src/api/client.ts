import type {
  FileChange,
  PendingApproval,
  RequestSummary,
  RollbackPoint,
  RunRequestPayload,
  SessionEvent,
  SessionSummary,
  SolveOutcome,
  SolveRequestPayload,
  StatsReport,
  UiConfig,
} from "./types";

const TOKEN_KEY = "aos-ui-token";

export class ApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export function extractTokenFromLocation(): string {
  const hash = window.location.hash;
  if (hash.startsWith("#token=")) {
    const token = decodeURIComponent(hash.slice("#token=".length));
    window.sessionStorage.setItem(TOKEN_KEY, token);
    window.history.replaceState(null, "", window.location.pathname + window.location.search);
    return token;
  }
  return window.sessionStorage.getItem(TOKEN_KEY) ?? "";
}

function getToken(): string {
  return window.sessionStorage.getItem(TOKEN_KEY) ?? "";
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) {
    headers["x-aos-token"] = token;
  }
  if (body !== undefined) {
    headers["content-type"] = "application/json";
  }

  const res = await fetch(path, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });

  if (res.status === 204) {
    return undefined as T;
  }

  const text = await res.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = { error: text };
    }
  }

  if (!res.ok) {
    const message =
      typeof parsed === "object" && parsed !== null && "error" in parsed
        ? String((parsed as { error: unknown }).error)
        : `HTTP ${res.status}`;
    throw new ApiError(res.status, message);
  }

  return parsed as T;
}

const sessionPath = (id: string) => `/api/sessions/${encodeURIComponent(id)}`;

export const api = {
  getConfig: () => request<UiConfig>("GET", "/api/config"),
  getSessions: () => request<SessionSummary[]>("GET", "/api/sessions"),
  getEvents: (session: string, from = 0) =>
    request<SessionEvent[]>("GET", `${sessionPath(session)}/events?from=${from}`),
  startRun: (payload: RunRequestPayload) =>
    request<{ session: string }>("POST", "/api/runs", payload),
  startSolve: (payload: SolveRequestPayload) =>
    request<{ request: string }>("POST", "/api/solve", payload),
  listRequests: () => request<RequestSummary[]>("GET", "/api/requests"),
  listStats: () => request<StatsReport>("GET", "/api/stats"),
  getRequestOutcome: (id: string) =>
    request<SolveOutcome>("GET", `/api/requests/${encodeURIComponent(id)}`),
  stopSession: (session: string) =>
    request<Record<string, never>>("POST", `${sessionPath(session)}/stop`),
  resumeSession: (session: string, maxTurns?: number) =>
    request<{ session: string }>(
      "POST",
      `${sessionPath(session)}/resume`,
      maxTurns ? { max_turns: maxTurns } : {},
    ),
  sendMessage: (session: string, text: string, maxTurns?: number) =>
    request<{ session: string }>("POST", `${sessionPath(session)}/message`, {
      text,
      ...(maxTurns ? { max_turns: maxTurns } : {}),
    }),
  getApprovals: () => request<PendingApproval[]>("GET", "/api/approvals"),
  decideApproval: (session: string, callId: string, approved: boolean) =>
    request<void>(
      "POST",
      `/api/approvals/${encodeURIComponent(session)}/${encodeURIComponent(callId)}`,
      { approved },
    ),
  getRollbackPoints: (session: string) =>
    request<RollbackPoint[]>("GET", `${sessionPath(session)}/rollback-points`),
  getRollbackPlan: (session: string, atSeq: number) =>
    request<{ changes: FileChange[] }>(
      "GET",
      `${sessionPath(session)}/rollback-plan?at_seq=${atSeq}`,
    ),
  rollback: (session: string, atSeq: number, text?: string) =>
    request<{ session: string; changes: FileChange[]; started: boolean }>(
      "POST",
      `${sessionPath(session)}/rollback`,
      text ? { at_seq: atSeq, text } : { at_seq: atSeq },
    ),
};
