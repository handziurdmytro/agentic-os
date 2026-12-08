import { useCallback, useMemo, useState } from "react";
import type { SessionEvent } from "./api/types";
import { Toast } from "./components/Toast/Toast";
import { computeStats, parseJsonl } from "./domain/sessionTree";
import { AppHeader } from "./features/header/AppHeader";
import { StatsBar } from "./features/header/StatsBar";
import { RollbackModal } from "./features/rollback/RollbackModal";
import { useRollback } from "./features/rollback/useRollback";
import { NewRunModal } from "./features/runs/NewRunModal";
import { SessionSidebar } from "./features/sessions/SessionSidebar";
import { useRequests } from "./features/sessions/useRequests";
import { useSessions } from "./features/sessions/useSessions";
import { NewSolveModal } from "./features/solve/NewSolveModal";
import { useReplay } from "./features/timeline/useReplay";
import { useSessionEvents } from "./features/timeline/useSessionEvents";
import { SessionWorkspace } from "./SessionWorkspace";
import { useAppActions } from "./useAppActions";
import styles from "./App.module.scss";

function resolveActive(
  sessions: ReturnType<typeof useSessions>["sessions"],
  selectedId: string | null,
  hasLocalFile: boolean,
) {
  if (hasLocalFile) {
    return { id: null, session: null };
  }
  const id = selectedId ?? sessions[0]?.session ?? null;
  return { id, session: sessions.find((s) => s.session === id) ?? null };
}

export function App() {
  const [toast, setToast] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [modal, setModal] = useState<"none" | "run" | "solve">("none");
  const [localFile, setLocalFile] = useState<{ name: string; events: SessionEvent[] } | null>(null);

  const showToast = useCallback((msg: string) => setToast(msg), []);
  const { config, sessions, offline, refresh: refreshSessionList } = useSessions(showToast);
  const { requests, refresh: refreshRequests } = useRequests();
  const refresh = useCallback(
    () => Promise.all([refreshSessionList(), refreshRequests()]).then(() => undefined),
    [refreshSessionList, refreshRequests],
  );
  const { id: effectiveId, session: activeSession } = resolveActive(
    sessions,
    selectedId,
    localFile !== null,
  );

  const { events, approvals, rollbackPoints, solveOutcome, reload } = useSessionEvents({
    sessionId: effectiveId,
    sessionState: activeSession?.state ?? null,
    isSolve: activeSession?.model === "solve",
    onAuthError: showToast,
  });

  const selectSession = useCallback((id: string) => {
    setLocalFile(null);
    setSelectedId(id);
  }, []);

  const actions = useAppActions({
    sessionId: effectiveId,
    onSelectSession: selectSession,
    refreshSessions: refresh,
    reloadEvents: reload,
    onError: showToast,
  });
  const rollback = useRollback({
    sessionId: effectiveId,
    onRolledBack: selectSession,
    refreshSessions: refresh,
    onError: showToast,
  });

  const allEvents = localFile ? localFile.events : events;
  const resetKey = localFile ? localFile.name : effectiveId;
  const replay = useReplay(allEvents.length, resetKey);
  const stats = useMemo(() => computeStats(allEvents.slice(0, replay.cursor)), [allEvents, replay.cursor]);

  return (
    <div className={styles.shell}>
      <AppHeader
        config={config}
        offline={offline}
        activeSession={activeSession}
        onNewRun={() => setModal("run")}
        onNewSolve={() => setModal("solve")}
        onStop={actions.stop}
        onResume={actions.resume}
        onOpenFile={(text, name) => setLocalFile({ name, events: parseJsonl(text) })}
      />
      <StatsBar stats={stats} />
      <div className={styles.workspace}>
        <SessionSidebar sessions={sessions} requests={requests} selectedId={effectiveId} onSelect={selectSession} />
        <SessionWorkspace
          key={resetKey ?? "empty"}
          localFileName={localFile?.name ?? null}
          activeSession={activeSession}
          allEvents={allEvents}
          cursor={replay.cursor}
          playing={replay.playing}
          approvals={approvals}
          busyCallId={actions.busyCallId}
          rollbackPoints={rollbackPoints}
          solveOutcome={solveOutcome}
          submitting={actions.submitting}
          onClearLocalFile={() => setLocalFile(null)}
          onSelectSession={selectSession}
          onDecideApproval={(item, ok) => void actions.decideApproval(item, ok)}
          onRequestRollback={(pt) => void rollback.request(pt)}
          onSendMessage={actions.sendMessage}
          onSeek={replay.seek}
          onTogglePlay={replay.togglePlay}
        />
      </div>
      <NewRunModal open={modal === "run"} config={config} submitting={actions.submitting} onClose={() => setModal("none")} onSubmit={(p) => void actions.startRun(p).then((ok) => ok && setModal("none"))} />
      <NewSolveModal open={modal === "solve"} config={config} submitting={actions.submitting} onClose={() => setModal("none")} onSubmit={(p) => void actions.startSolve(p).then((ok) => ok && setModal("none"))} />
      <RollbackModal point={rollback.target} changes={rollback.changes} loading={rollback.loading} submitting={rollback.submitting} onClose={rollback.close} onConfirm={(seq, text) => void rollback.confirm(seq, text)} />
      <Toast message={toast} onDismiss={() => setToast(null)} />
    </div>
  );
}
