import type { RequestSummary, SessionSummary } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { formatAgo, formatMicroUsd, formatTime, stateLabel, stateTone, truncate } from "../../domain/format";
import styles from "./SessionSidebar.module.scss";

interface SessionSidebarProps {
  sessions: SessionSummary[];
  requests: RequestSummary[];
  selectedId: string | null;
  onSelect: (id: string) => void;
}

export function SessionSidebar({ sessions, requests, selectedId, onSelect }: SessionSidebarProps) {
  return (
    <aside className={styles.sidebar} aria-label="Sessions">
      <div className={styles.heading}>Requests ({requests.length})</div>
      <div className={`${styles.list} ${styles.requests}`}>
        {requests.length === 0 ? (
          <div className={styles.empty}>No requests yet. Start a solve.</div>
        ) : (
          requests.map((r) => (
            <button
              key={r.id}
              type="button"
              className={`${styles.item} ${r.id === selectedId ? styles.selected : ""}`}
              onClick={() => onSelect(r.id)}
            >
              <div className={styles.top}>
                <span className={styles.task}>{r.text.replace(/\s+/g, " ").trim() || r.id}</span>
                <StatusTag tone={stateTone(r.status)} label={stateLabel(r.status)} />
              </div>
              <div className={styles.meta}>
                <span>{formatMicroUsd(r.cost)}</span>
                <span>{formatAgo(r.started_at_unix_ms)}</span>
              </div>
            </button>
          ))
        )}
      </div>
      <div className={styles.heading}>Sessions ({sessions.length})</div>
      <div className={styles.list}>
        {sessions.length === 0 ? (
          <div className={styles.empty}>No sessions yet. Start a run or solve.</div>
        ) : (
          sessions.map((s) => (
            <button
              key={s.session}
              type="button"
              className={`${styles.item} ${s.session === selectedId ? styles.selected : ""}`}
              onClick={() => onSelect(s.session)}
            >
              <div className={styles.top}>
                <span className={styles.task}>{truncate(s.task || s.session, 36)}</span>
                <StatusTag tone={stateTone(s.state)} label={stateLabel(s.state)} />
              </div>
              <div className={styles.meta}>
                <span>{s.model}</span>
                <span>{formatMicroUsd(s.cost_micro_usd)}</span>
              </div>
              <div className={styles.meta}>
                <span>{s.parent ? `fork of ${truncate(s.parent, 14)}` : truncate(s.session, 20)}</span>
                <span>{formatTime(s.started_at_unix_ms)}</span>
              </div>
            </button>
          ))
        )}
      </div>
    </aside>
  );
}
