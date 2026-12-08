import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, api } from "../../api/client";
import type {
  PendingApproval,
  RollbackPoint,
  SessionEvent,
  SessionState,
  SolveOutcome,
} from "../../api/types";
import { LIVE_STATES } from "../../api/types";

interface UseSessionEventsParams {
  sessionId: string | null;
  sessionState: SessionState | null;
  isSolve: boolean;
  onAuthError: (msg: string) => void;
}

interface UseSessionEventsResult {
  events: SessionEvent[];
  approvals: PendingApproval[];
  rollbackPoints: RollbackPoint[];
  solveOutcome: SolveOutcome | null;
  reload: () => Promise<void>;
}

function mergeEvents(prev: SessionEvent[], incoming: SessionEvent[]): SessionEvent[] {
  if (incoming.length === 0) {
    return prev;
  }
  const map = new Map<number, SessionEvent>();
  for (const e of prev) {
    map.set(e.seq, e);
  }
  for (const e of incoming) {
    map.set(e.seq, e);
  }
  return Array.from(map.values()).sort((a, b) => a.seq - b.seq);
}

async function safeMeta(
  sessionId: string,
  isSolve: boolean,
): Promise<{ points: RollbackPoint[]; outcome: SolveOutcome | null }> {
  if (isSolve) {
    const outcome = await api.getRequestOutcome(sessionId).catch(() => null);
    return { points: [], outcome };
  }
  const points = await api.getRollbackPoints(sessionId).catch(() => []);
  return { points, outcome: null };
}

export function useSessionEvents({
  sessionId,
  sessionState,
  isSolve,
  onAuthError,
}: UseSessionEventsParams): UseSessionEventsResult {
  const [events, setEvents] = useState<SessionEvent[]>([]);
  const [approvals, setApprovals] = useState<PendingApproval[]>([]);
  const [rollbackPoints, setRollbackPoints] = useState<RollbackPoint[]>([]);
  const [solveOutcome, setSolveOutcome] = useState<SolveOutcome | null>(null);
  const nextSeqRef = useRef(0);
  const isLive = sessionState !== null && LIVE_STATES.has(sessionState);

  const handleErr = useCallback(
    (err: unknown) => {
      if (err instanceof ApiError && err.status === 401) {
        onAuthError("Token rejected: open the URL printed by aos ui.");
      }
    },
    [onAuthError],
  );

  const reload = useCallback(async () => {
    if (!sessionId) {
      return;
    }
    try {
      const [list, meta] = await Promise.all([api.getEvents(sessionId, 0), safeMeta(sessionId, isSolve)]);
      nextSeqRef.current = list.length > 0 ? (list.at(-1)?.seq ?? -1) + 1 : 0;
      setEvents(list);
      setRollbackPoints(meta.points);
      setSolveOutcome(meta.outcome);
    } catch (err) {
      handleErr(err);
    }
  }, [sessionId, isSolve, handleErr]);

  useEffect(() => {
    setEvents([]);
    setApprovals([]);
    setRollbackPoints([]);
    setSolveOutcome(null);
    nextSeqRef.current = 0;
    if (sessionId) {
      void reload();
    }
  }, [sessionId, reload]);

  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let cancelled = false;
    const tick = async (): Promise<void> => {
      try {
        const chunk = await api.getEvents(sessionId, nextSeqRef.current);
        if (!cancelled && chunk.length > 0) {
          nextSeqRef.current = (chunk.at(-1)?.seq ?? nextSeqRef.current - 1) + 1;
          setEvents((prev) => mergeEvents(prev, chunk));
        }
        const [meta, allApprovals] = await Promise.all([
          safeMeta(sessionId, isSolve),
          isLive ? api.getApprovals() : Promise.resolve([]),
        ]);
        if (!cancelled) {
          setRollbackPoints(meta.points);
          setSolveOutcome(meta.outcome);
          setApprovals(allApprovals.filter((a) => a.session === sessionId));
        }
      } catch (err) {
        handleErr(err);
      }
    };
    if (!isLive) {
      void tick();
      return () => {
        cancelled = true;
      };
    }
    const id = window.setInterval(() => void tick(), 700);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [sessionId, isLive, sessionState, isSolve, handleErr]);

  return { events, approvals, rollbackPoints, solveOutcome, reload };
}
