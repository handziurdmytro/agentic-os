import { Fragment } from "react";
import type { MachineStage } from "../../domain/sessionTree";
import styles from "./StateMachine.module.scss";

interface StateMachineProps {
  stage: MachineStage;
}

const STAGES: Array<{ id: MachineStage; label: string }> = [
  { id: "prompt", label: "Prompt" },
  { id: "model", label: "Model" },
  { id: "approval", label: "Approval" },
  { id: "tool", label: "Tool" },
  { id: "verify", label: "Verify" },
  { id: "done", label: "Done" },
];

export function StateMachine({ stage }: StateMachineProps) {
  return (
    <div className={styles.box} aria-label="Agent loop stage">
      <div className={styles.caption}>Agent loop · state</div>
      <div className={styles.track}>
        {STAGES.map((s, idx) => (
          <Fragment key={s.id}>
            {idx > 0 && <span className={styles.arrow}>→</span>}
            <span className={`${styles.step} ${stage === s.id ? styles.active : ""}`}>
              {s.label}
            </span>
          </Fragment>
        ))}
      </div>
    </div>
  );
}
