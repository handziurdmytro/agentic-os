import { useState } from "react";
import { api } from "../../api/client";
import type { FileChange, RollbackPoint } from "../../api/types";

interface UseRollbackParams {
  sessionId: string | null;
  onRolledBack: (newSession: string) => void;
  refreshSessions: () => Promise<void>;
  onError: (msg: string) => void;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function useRollback({
  sessionId,
  onRolledBack,
  refreshSessions,
  onError,
}: UseRollbackParams) {
  const [target, setTarget] = useState<RollbackPoint | null>(null);
  const [changes, setChanges] = useState<FileChange[]>([]);
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  async function request(point: RollbackPoint): Promise<void> {
    if (!sessionId) {
      return;
    }
    setTarget(point);
    setChanges([]);
    setLoading(true);
    try {
      const plan = await api.getRollbackPlan(sessionId, point.seq);
      setChanges(plan.changes);
    } catch (err) {
      onError(errorText(err));
      setTarget(null);
    } finally {
      setLoading(false);
    }
  }

  async function confirm(atSeq: number, text?: string): Promise<void> {
    if (!sessionId) {
      return;
    }
    setSubmitting(true);
    try {
      const res = await api.rollback(sessionId, atSeq, text);
      setTarget(null);
      onRolledBack(res.session);
      await refreshSessions();
    } catch (err) {
      onError(errorText(err));
    } finally {
      setSubmitting(false);
    }
  }

  return {
    target,
    changes,
    loading,
    submitting,
    close: () => setTarget(null),
    request,
    confirm,
  };
}
