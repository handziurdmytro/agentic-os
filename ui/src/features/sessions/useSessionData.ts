import { useCallback } from "react";
import { useRequests } from "./useRequests";
import { useSessions } from "./useSessions";

export function useSessionData(onError: (message: string) => void) {
  const { config, sessions, offline, refresh: refreshSessionList } = useSessions(onError);
  const { requests, refresh: refreshRequests } = useRequests();
  const refresh = useCallback(
    () => Promise.all([refreshSessionList(), refreshRequests()]).then(() => undefined),
    [refreshSessionList, refreshRequests],
  );
  return { config, sessions, offline, requests, refresh };
}
