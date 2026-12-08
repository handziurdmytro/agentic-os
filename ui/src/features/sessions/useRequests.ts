import { useCallback, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { RequestSummary } from "../../api/types";

export function useRequests() {
  const [requests, setRequests] = useState<RequestSummary[]>([]);

  const refresh = useCallback(async () => {
    try {
      setRequests(await api.listRequests());
    } catch {
      return;
    }
  }, []);

  useEffect(() => {
    void refresh();
    const id = window.setInterval(() => void refresh(), 2000);
    return () => window.clearInterval(id);
  }, [refresh]);

  return { requests, refresh };
}
