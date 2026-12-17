import type { RequestSummary, SessionSummary } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { formatMicroUsd, formatTime, stateLabel, stateTone, truncate } from "../../domain/format";
import styles from "./SessionSidebar.module.scss";

function sessionKind(s: SessionSummary, req: RequestSummary | undefined): string {
  if (req) {
    return "◇ plan + route";
  }
  return s.parent ? `fork · ${s.model}` : s.model;
}

interface SessionSidebarProps {
  sessions: SessionSummary[];
  requests: Map<string, RequestSummary>;
  selectedId: string | null;
  offline: boolean;
  onNewSession: () => void;
  onSelect: (id: string) => void;
}

export function SessionSidebar({
  sessions,
  requests,
  selectedId,
  offline,
  onNewSession,
  onSelect,
}: SessionSidebarProps) {
  return (
    <aside className={styles.sidebar} aria-label="Sessions">
      <div className={styles.topBar}>
        <span className={styles.heading}>Sessions ({sessions.length})</span>
        <button type="button" className={styles.newBtn} onClick={onNewSession}>
          + New
        </button>
      </div>
      <div className={styles.list}>
        {sessions.length === 0 ? (
          <div className={styles.empty}>No sessions yet.</div>
        ) : (
          sessions.map((s) => {
            const req = requests.get(s.session);
            const cost = req ? req.cost : s.cost_micro_usd;
            const state = req ? req.status : s.state;
            return (
            <button
              key={s.session}
              type="button"
              className={`${styles.item} ${s.session === selectedId ? styles.selected : ""}`}
              onClick={() => onSelect(s.session)}
            >
              <div className={styles.top}>
                <span className={styles.task}>{truncate(s.task || s.session, 34)}</span>
                <StatusTag
                  tone={stateTone(state)}
                  label={stateLabel(state)}
                  pulse={!offline && (state === "running" || state === "planning")}
                />
              </div>
              <div className={styles.meta}>
                <span className={req ? styles.solve : undefined}>{sessionKind(s, req)}</span>
                <span>{formatMicroUsd(cost)}</span>
              </div>
              <div className={styles.meta}>
                <span>{truncate(s.workdir.split("/").at(-1) || s.workdir, 18)}</span>
                <span>{formatTime(s.started_at_unix_ms)}</span>
              </div>
            </button>
            );
          })
        )}
      </div>
    </aside>
  );
}
