import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, api } from "../../api/client";
import type { RequestSummary, SessionSummary, UiConfig } from "../../api/types";

interface UseSessionsResult {
  config: UiConfig | null;
  sessions: SessionSummary[];
  requests: Map<string, RequestSummary>;
  offline: boolean;
  refresh: () => Promise<void>;
}

export function useSessions(onAuthError: (msg: string) => void): UseSessionsResult {
  const [config, setConfig] = useState<UiConfig | null>(null);
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [requests, setRequests] = useState<Map<string, RequestSummary>>(new Map());
  const [offline, setOffline] = useState(false);
  const authFailedRef = useRef(false);

  const handlePollError = useCallback(
    (err: unknown) => {
      if (err instanceof ApiError && err.status === 401) {
        if (!authFailedRef.current) {
          authFailedRef.current = true;
          onAuthError("Token rejected: open the URL printed by aos ui.");
        }
        return;
      }
      setOffline(true);
    },
    [onAuthError],
  );

  const refresh = useCallback(async () => {
    if (authFailedRef.current) {
      return;
    }
    try {
      const [list, reqs] = await Promise.all([
        api.getSessions(),
        api.listRequests().catch(() => [] as RequestSummary[]),
      ]);
      setSessions(list);
      setRequests(new Map(reqs.map((r) => [r.id, r])));
      setOffline(false);
    } catch (err) {
      handlePollError(err);
    }
  }, [handlePollError]);

  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;

    async function loadConfig(): Promise<void> {
      if (cancelled || authFailedRef.current) {
        return;
      }
      try {
        const cfg = await api.getConfig();
        if (!cancelled) {
          setConfig(cfg);
          setOffline(false);
        }
      } catch (err) {
        if (!cancelled) {
          handlePollError(err);
          if (!authFailedRef.current) {
            timer = window.setTimeout(() => void loadConfig(), 2000);
          }
        }
      }
    }

    void loadConfig();
    return () => {
      cancelled = true;
      if (timer !== undefined) {
        window.clearTimeout(timer);
      }
    };
  }, [handlePollError]);

  useEffect(() => {
    void refresh();
    const id = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(id);
  }, [refresh]);

  return { config, sessions, requests, offline, refresh };
}
