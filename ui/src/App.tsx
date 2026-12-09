import { useCallback, useMemo, useState } from "react";
import type { SessionEvent, SessionSummary } from "./api/types";
import { Toast } from "./components/Toast/Toast";
import { computeStats, parseJsonl } from "./domain/sessionTree";
import { AppHeader } from "./features/header/AppHeader";
import { StatsBar } from "./features/header/StatsBar";
import { RoutingView } from "./features/routing/RoutingView";
import { RollbackModal } from "./features/rollback/RollbackModal";
import { useRollback } from "./features/rollback/useRollback";
import { SessionSidebar } from "./features/sessions/SessionSidebar";
import { useSessionData } from "./features/sessions/useSessionData";
import { useReplay } from "./features/timeline/useReplay";
import { useSessionEvents } from "./features/timeline/useSessionEvents";
import { StartModals } from "./StartModals";
import { SessionWorkspace } from "./SessionWorkspace";
import { useAppActions } from "./useAppActions";
import styles from "./App.module.scss";

function resolveActive(
  sessions: SessionSummary[],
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
  const [routingOpen, setRoutingOpen] = useState(false);
  const [modal, setModal] = useState<"none" | "run" | "solve">("none");
  const [localFile, setLocalFile] = useState<{ name: string; events: SessionEvent[] } | null>(null);

  const showToast = useCallback((msg: string) => setToast(msg), []);
  const { config, sessions, offline, requests, refresh } = useSessionData(showToast);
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
        routingOpen={routingOpen}
        onToggleRouting={() => setRoutingOpen((open) => !open)}
        onNewRun={() => setModal("run")}
        onNewSolve={() => setModal("solve")}
        onStop={actions.stop}
        onResume={actions.resume}
        onOpenFile={(text, name) => setLocalFile({ name, events: parseJsonl(text) })}
      />
      {routingOpen ? (
        <RoutingView />
      ) : (
        <>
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
        </>
      )}
      <StartModals modal={modal} config={config} actions={actions} onClose={() => setModal("none")} />
      <RollbackModal point={rollback.target} changes={rollback.changes} loading={rollback.loading} submitting={rollback.submitting} onClose={rollback.close} onConfirm={(seq, text) => void rollback.confirm(seq, text)} />
      <Toast message={toast} onDismiss={() => setToast(null)} />
    </div>
  );
}
