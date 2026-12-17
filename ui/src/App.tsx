import { useCallback, useMemo, useState } from "react";
import type { SessionEvent, SessionSummary, SolveOutcome } from "./api/types";
import { Toast } from "./components/Toast/Toast";
import { computeStats, parseJsonl } from "./domain/sessionTree";
import { AppHeader } from "./features/header/AppHeader";
import { StatsBar } from "./features/header/StatsBar";
import { RollbackModal } from "./features/rollback/RollbackModal";
import { useRollback } from "./features/rollback/useRollback";
import { RoutingView } from "./features/routing/RoutingView";
import { SessionSidebar } from "./features/sessions/SessionSidebar";
import { useSessions } from "./features/sessions/useSessions";
import { useReplay } from "./features/timeline/useReplay";
import { useSessionEvents } from "./features/timeline/useSessionEvents";
import { SessionWorkspace } from "./SessionWorkspace";
import { useAppActions } from "./useAppActions";
import styles from "./App.module.scss";

function resolveActive(
  sessions: SessionSummary[],
  selectedId: string | null,
  draftNew: boolean,
  hasLocalFile: boolean,
) {
  if (draftNew || hasLocalFile) {
    return { id: null, session: null };
  }
  const id = selectedId ?? sessions[0]?.session ?? null;
  return { id, session: sessions.find((s) => s.session === id) ?? null };
}

function collectRecentDirs(sessions: SessionSummary[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const s of sessions) {
    if (s.workdir && !seen.has(s.workdir)) {
      seen.add(s.workdir);
      out.push(s.workdir);
    }
  }
  return out;
}

function finalCost(outcome: SolveOutcome | null, cursor: number, total: number): number | null {
  return outcome && cursor >= total ? outcome.cost : null;
}

const SIDEBAR_KEY = "aos-sidebar-open";

function useSidebarToggle() {
  const [open, setOpen] = useState(() => window.localStorage.getItem(SIDEBAR_KEY) !== "false");
  const toggle = useCallback(() => {
    setOpen((prev) => {
      window.localStorage.setItem(SIDEBAR_KEY, String(!prev));
      return !prev;
    });
  }, []);
  return [open, toggle] as const;
}

export function App() {
  const [toast, setToast] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draftNew, setDraftNew] = useState(false);
  const [view, setView] = useState<"sessions" | "routing">("sessions");
  const [sidebarOpen, toggleSidebar] = useSidebarToggle();
  const [localFile, setLocalFile] = useState<{ name: string; events: SessionEvent[] } | null>(null);

  const showToast = useCallback((msg: string) => setToast(msg), []);
  const { config, sessions, requests, offline, refresh } = useSessions(showToast);
  const { id: effectiveId, session: activeSession } = resolveActive(sessions, selectedId, draftNew, localFile !== null);
  const { events, approvals, rollbackPoints, solveOutcome, reload } = useSessionEvents({
    sessionId: effectiveId,
    sessionState: activeSession?.state ?? null,
    isSolve: activeSession?.model === "solve",
    onAuthError: showToast,
  });

  const selectSession = useCallback((id: string) => {
    setLocalFile(null);
    setDraftNew(false);
    setView("sessions");
    setSelectedId(id);
  }, []);

  const actions = useAppActions({ sessionId: effectiveId, onSelectSession: selectSession, refreshSessions: refresh, reloadEvents: reload, onError: showToast });
  const rollback = useRollback({ sessionId: effectiveId, onRolledBack: selectSession, refreshSessions: refresh, onError: showToast });
  const recentDirs = useMemo(() => collectRecentDirs(sessions), [sessions]);
  const allEvents = localFile ? localFile.events : events;
  const resetKey = localFile ? localFile.name : (effectiveId ?? "new");
  const replay = useReplay(allEvents.length, resetKey);
  const stats = useMemo(() => computeStats(allEvents.slice(0, replay.cursor)), [allEvents, replay.cursor]);

  return (
    <div className={styles.shell}>
      <AppHeader
        config={config}
        offline={offline}
        activeSession={activeSession}
        view={view}
        sidebarOpen={sidebarOpen}
        onToggleSidebar={toggleSidebar}
        onToggleView={() => setView((v) => (v === "routing" ? "sessions" : "routing"))}
        onOpenFile={(text, name) => { setView("sessions"); setDraftNew(false); setLocalFile({ name, events: parseJsonl(text) }); }}
      />
      {view === "sessions" && <StatsBar stats={stats} totalCostMicroUsd={finalCost(solveOutcome, replay.cursor, allEvents.length)} />}
      <div className={styles.workspace}>
        {view === "routing" ? (
          <RoutingView requests={[...requests.values()]} />
        ) : (
          <>
            {sidebarOpen && (
              <SessionSidebar
                sessions={sessions} requests={requests} selectedId={effectiveId} offline={offline}
                onNewSession={() => { setLocalFile(null); setDraftNew(true); }}
                onSelect={selectSession}
              />
            )}
            <SessionWorkspace
              key={resetKey}
              config={config}
              offline={offline}
              localFileName={localFile?.name ?? null}
              activeSession={activeSession}
              recentDirs={recentDirs}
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
              onStartRun={actions.startRun}
              onStartSolve={actions.startSolve}
              onSendMessage={actions.sendMessage}
              onStop={actions.stop}
              onResume={actions.resume}
              onDecideApproval={(item, ok) => void actions.decideApproval(item, ok)}
              onRequestRollback={(pt) => void rollback.request(pt)}
              onSeek={replay.seek}
              onTogglePlay={replay.togglePlay}
            />
          </>
        )}
      </div>
      <RollbackModal point={rollback.target} changes={rollback.changes} loading={rollback.loading} submitting={rollback.submitting} onClose={rollback.close} onConfirm={(seq, text) => void rollback.confirm(seq, text)} />
      <Toast message={toast} onDismiss={() => setToast(null)} />
    </div>
  );
}
