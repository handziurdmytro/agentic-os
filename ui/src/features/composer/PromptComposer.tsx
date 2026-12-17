import type { FormEvent, KeyboardEvent } from "react";
import { useState } from "react";
import type {
  EffortLevel,
  RunRequestPayload,
  SessionSummary,
  SolveRequestPayload,
  UiConfig,
} from "../../api/types";
import { LIVE_STATES } from "../../api/types";
import { ThinkingIndicator } from "../../components/ThinkingIndicator/ThinkingIndicator";
import type { LiveActivity } from "../../domain/activity";
import { WorkdirPicker } from "./WorkdirPicker";
import styles from "./PromptComposer.module.scss";

interface PromptComposerProps {
  config: UiConfig | null;
  activeSession: SessionSummary | null;
  activity: LiveActivity | null;
  recentDirs: string[];
  canFollowUp: boolean;
  submitting: boolean;
  onStartRun: (payload: RunRequestPayload) => Promise<boolean>;
  onStartSolve: (payload: SolveRequestPayload) => Promise<boolean>;
  onSendMessage: (text: string) => void;
  onStop: () => void;
  onResume: () => void;
}

const LAST_DIR_KEY = "aos-last-workdir";
const EFFORTS: Array<"" | EffortLevel> = ["", "low", "medium", "high", "xhigh", "max"];

interface NewControlsProps {
  config: UiConfig | null;
  workdir: string;
  recentDirs: string[];
  model: string;
  effort: "" | EffortLevel;
  autoPlan: boolean;
  onWorkdir: (v: string) => void;
  onModel: (v: string) => void;
  onEffort: (v: "" | EffortLevel) => void;
  onAutoPlan: (v: boolean) => void;
}

function NewSessionControls(props: NewControlsProps) {
  return (
    <div className={styles.controls}>
      <WorkdirPicker value={props.workdir} recentDirs={props.recentDirs} onChange={props.onWorkdir} />
      <select
        className={styles.select}
        value={props.model}
        onChange={(e) => props.onModel(e.target.value)}
        aria-label="Model"
      >
        <option value="">{props.config?.models[0] ?? "Default model"}</option>
        {(props.config?.models ?? []).map((m) => (
          <option key={m} value={m}>
            {m}
          </option>
        ))}
      </select>
      {!props.autoPlan && (
        <select
          className={styles.select}
          value={props.effort}
          onChange={(e) => props.onEffort(e.target.value as "" | EffortLevel)}
          aria-label="Effort"
        >
          {EFFORTS.map((item) => (
            <option key={item || "default"} value={item}>
              {item ? `effort: ${item}` : "effort: default"}
            </option>
          ))}
        </select>
      )}
      <label className={styles.check}>
        <input
          type="checkbox"
          checked={props.autoPlan}
          onChange={(e) => props.onAutoPlan(e.target.checked)}
        />
        <span>Auto-plan</span>
      </label>
    </div>
  );
}

function LockedStatusBar({
  session,
  activity,
  onStop,
  onResume,
}: {
  session: SessionSummary;
  activity: LiveActivity | null;
  onStop: () => void;
  onResume: () => void;
}) {
  const isLive = LIVE_STATES.has(session.state);
  const canResume = !isLive && session.state !== "completed" && session.model !== "solve";
  return (
    <div className={styles.composer}>
      <div className={styles.statusRow}>
        {activity ? (
          <ThinkingIndicator activity={activity} variant="inline" />
        ) : (
          <span>Session status: {session.state.replace(/_/g, " ")}</span>
        )}
        {isLive && (
          <button type="button" className={styles.danger} onClick={onStop}>
            Stop
          </button>
        )}
        {canResume && (
          <button type="button" className={styles.send} onClick={onResume}>
            Resume session
          </button>
        )}
      </div>
    </div>
  );
}

export function PromptComposer(props: PromptComposerProps) {
  const [text, setText] = useState("");
  const [workdir, setWorkdir] = useState(
    () => window.localStorage.getItem(LAST_DIR_KEY) ?? props.recentDirs[0] ?? "",
  );
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState<"" | EffortLevel>("");
  const [autoPlan, setAutoPlan] = useState(false);

  const isNew = props.activeSession === null;
  if (props.activeSession && !props.canFollowUp) {
    return (
      <LockedStatusBar session={props.activeSession} activity={props.activity} onStop={props.onStop} onResume={props.onResume} />
    );
  }

  function updateWorkdir(next: string): void {
    setWorkdir(next);
    if (next.trim()) {
      window.localStorage.setItem(LAST_DIR_KEY, next.trim());
    }
  }

  async function submitPrompt(): Promise<void> {
    const trimmed = text.trim();
    if (!trimmed || props.submitting) {
      return;
    }
    if (!isNew) {
      props.onSendMessage(trimmed);
      setText("");
      return;
    }
    const dir = workdir.trim();
    if (!dir) {
      return;
    }
    updateWorkdir(dir);
    const ok = autoPlan
      ? await props.onStartSolve({ text: trimmed, workdir: dir, planner_model: model || undefined })
      : await props.onStartRun({ task: trimmed, workdir: dir, model: model || undefined, effort: effort || undefined });
    if (ok) {
      setText("");
    }
  }

  function handleKeyDown(e: KeyboardEvent<HTMLTextAreaElement>): void {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void submitPrompt();
    }
  }

  const handleSubmit = (e: FormEvent): void => {
    e.preventDefault();
    void submitPrompt();
  };

  return (
    <form className={styles.composer} onSubmit={handleSubmit}>
      {isNew && (
        <NewSessionControls
          config={props.config}
          workdir={workdir}
          recentDirs={props.recentDirs}
          model={model}
          effort={effort}
          autoPlan={autoPlan}
          onWorkdir={updateWorkdir}
          onModel={setModel}
          onEffort={setEffort}
          onAutoPlan={setAutoPlan}
        />
      )}
      <div className={styles.row}>
        <textarea
          className={styles.textarea}
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={isNew ? "Prompt for new session… (Enter to send)" : "Reply in this session…"}
          disabled={props.submitting}
        />
        <button
          type="submit"
          className={styles.send}
          disabled={props.submitting || !text.trim() || (isNew && !workdir.trim())}
        >
          {props.submitting ? "Sending…" : "Send"}
        </button>
      </div>
    </form>
  );
}
