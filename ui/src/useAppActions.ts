import { useState } from "react";
import { api } from "./api/client";
import type { PendingApproval, RunRequestPayload, SolveRequestPayload } from "./api/types";

interface UseAppActionsParams {
  sessionId: string | null;
  onSelectSession: (id: string) => void;
  refreshSessions: () => Promise<void>;
  reloadEvents: () => Promise<void>;
  onError: (msg: string) => void;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function useAppActions({
  sessionId,
  onSelectSession,
  refreshSessions,
  reloadEvents,
  onError,
}: UseAppActionsParams) {
  const [submitting, setSubmitting] = useState(false);
  const [busyCallId, setBusyCallId] = useState<string | null>(null);

  async function runGuarded(task: () => Promise<void>): Promise<boolean> {
    setSubmitting(true);
    try {
      await task();
      return true;
    } catch (err) {
      onError(errorText(err));
      return false;
    } finally {
      setSubmitting(false);
    }
  }

  const startRun = (payload: RunRequestPayload) =>
    runGuarded(async () => {
      const res = await api.startRun(payload);
      onSelectSession(res.session);
      await refreshSessions();
    });

  const startSolve = (payload: SolveRequestPayload) =>
    runGuarded(async () => {
      const res = await api.startSolve(payload);
      onSelectSession(res.request);
      await refreshSessions();
    });

  const stop = () => {
    if (sessionId) {
      void api.stopSession(sessionId).then(refreshSessions).catch((e) => onError(errorText(e)));
    }
  };

  const resume = () => {
    if (sessionId) {
      void api.resumeSession(sessionId).then(refreshSessions).catch((e) => onError(errorText(e)));
    }
  };

  const sendMessage = (text: string) => {
    if (!sessionId) {
      return;
    }
    void runGuarded(async () => {
      await api.sendMessage(sessionId, text);
      await refreshSessions();
      await reloadEvents();
    });
  };

  const decideApproval = async (item: PendingApproval, approved: boolean) => {
    setBusyCallId(item.call_id);
    try {
      await api.decideApproval(item.session, item.call_id, approved);
      await refreshSessions();
    } catch (err) {
      onError(errorText(err));
    } finally {
      setBusyCallId(null);
    }
  };

  return { submitting, busyCallId, startRun, startSolve, stop, resume, sendMessage, decideApproval };
}
