import type { ChangeEvent } from "react";
import { useRef } from "react";
import type { SessionSummary, UiConfig } from "../../api/types";
import { LIVE_STATES } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import styles from "./AppHeader.module.scss";

interface AppHeaderProps {
  config: UiConfig | null;
  offline: boolean;
  activeSession: SessionSummary | null;
  routingOpen: boolean;
  onToggleRouting: () => void;
  onNewRun: () => void;
  onNewSolve: () => void;
  onStop: () => void;
  onResume: () => void;
  onOpenFile: (text: string, name: string) => void;
}

export function AppHeader({
  config,
  offline,
  activeSession,
  routingOpen,
  onToggleRouting,
  onNewRun,
  onNewSolve,
  onStop,
  onResume,
  onOpenFile,
}: AppHeaderProps) {
  const fileRef = useRef<HTMLInputElement>(null);
  const isLive = activeSession ? LIVE_STATES.has(activeSession.state) : false;
  const canResume = Boolean(
    activeSession && !isLive && activeSession.state !== "completed" && activeSession.model !== "solve",
  );

  function handleFileChange(e: ChangeEvent<HTMLInputElement>): void {
    const file = e.target.files?.[0];
    if (!file) {
      return;
    }
    void file.text().then((text) => onOpenFile(text, file.name));
    e.target.value = "";
  }

  return (
    <header className={styles.header}>
      <div className={styles.brand}>
        <h1 className={styles.title}>AOS</h1>
        {offline ? (
          <StatusTag tone="err" label="disconnected" />
        ) : (
          <StatusTag tone="ok" label={config ? `sandbox: ${config.sandbox}` : "connecting"} />
        )}
        {config && <span className={styles.meta}>{config.db}</span>}
      </div>

      <div className={styles.actions}>
        <button type="button" className={styles.primary} onClick={onNewRun}>
          + Run
        </button>
        <button type="button" className={styles.primary} onClick={onNewSolve}>
          + Solve
        </button>
        {isLive && (
          <button type="button" className={styles.danger} onClick={onStop}>
            Stop
          </button>
        )}
        {canResume && (
          <button type="button" className={styles.btn} onClick={onResume}>
            Resume
          </button>
        )}
        <button
          type="button"
          className={styles.btn}
          aria-pressed={routingOpen}
          onClick={onToggleRouting}
        >
          {routingOpen ? "Sessions" : "Routing"}
        </button>
        <button type="button" className={styles.btn} onClick={() => fileRef.current?.click()}>
          Open JSONL
        </button>
        <input ref={fileRef} type="file" accept=".jsonl,.log,.txt" hidden onChange={handleFileChange} />
      </div>
    </header>
  );
}
