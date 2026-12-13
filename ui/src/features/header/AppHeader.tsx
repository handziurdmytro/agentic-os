import type { ChangeEvent } from "react";
import { useRef } from "react";
import type { SessionSummary, UiConfig } from "../../api/types";
import { StatusTag } from "../../components/StatusTag/StatusTag";
import { truncate } from "../../domain/format";
import styles from "./AppHeader.module.scss";

interface AppHeaderProps {
  config: UiConfig | null;
  offline: boolean;
  activeSession: SessionSummary | null;
  view: "sessions" | "routing";
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  onToggleView: () => void;
  onOpenFile: (text: string, name: string) => void;
}

export function AppHeader({
  config,
  offline,
  activeSession,
  view,
  sidebarOpen,
  onToggleSidebar,
  onToggleView,
  onOpenFile,
}: AppHeaderProps) {
  const fileRef = useRef<HTMLInputElement>(null);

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
        {view === "sessions" && (
          <button
            type="button"
            className={styles.btn}
            onClick={onToggleSidebar}
            title={sidebarOpen ? "Hide sessions" : "Show sessions"}
            aria-label={sidebarOpen ? "Hide sessions" : "Show sessions"}
            aria-pressed={sidebarOpen}
          >
            {sidebarOpen ? "◧" : "◨"}
          </button>
        )}
        <h1 className={styles.title}>AOS</h1>
        {offline ? (
          <StatusTag tone="err" label="disconnected" />
        ) : (
          <StatusTag tone="ok" label={config ? config.sandbox : "connecting"} />
        )}
        {activeSession && (
          <span className={styles.meta}>
            {activeSession.model} · {truncate(activeSession.workdir, 48)}
          </span>
        )}
      </div>

      <div className={styles.actions}>
        <button type="button" className={styles.btn} onClick={onToggleView}>
          {view === "routing" ? "Sessions" : "Insights"}
        </button>
        <button type="button" className={styles.btn} onClick={() => fileRef.current?.click()}>
          Open JSONL
        </button>
        <input ref={fileRef} type="file" accept=".jsonl,.log,.txt" hidden onChange={handleFileChange} />
      </div>
    </header>
  );
}
