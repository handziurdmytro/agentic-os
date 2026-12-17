import type { ActivityKind, LiveActivity } from "../../domain/activity";
import { useElapsedMs } from "../../domain/activity";
import { formatElapsed, truncate } from "../../domain/format";
import styles from "./ThinkingIndicator.module.scss";

interface ThinkingIndicatorProps {
  activity: LiveActivity;
  variant?: "card" | "inline";
}

function toneClass(kind: ActivityKind): string {
  if (kind === "awaiting_approval") {
    return styles.warn ?? "";
  }
  if (kind === "offline") {
    return styles.err ?? "";
  }
  return styles.active ?? "";
}

function Dots({ animated }: { animated: boolean }) {
  if (!animated) {
    return <span className={styles.staticDot} aria-hidden="true" />;
  }
  return (
    <span className={styles.dots} aria-hidden="true">
      <span className={styles.dot} />
      <span className={styles.dot} />
      <span className={styles.dot} />
    </span>
  );
}

export function ThinkingIndicator({ activity, variant = "card" }: ThinkingIndicatorProps) {
  const elapsedMs = useElapsedMs(activity.sinceUnixMs);
  const animated = activity.kind !== "offline";
  const tone = toneClass(activity.kind);
  const elapsed = formatElapsed(elapsedMs);

  if (variant === "inline") {
    return (
      <span className={`${styles.inline} ${tone}`} role="status" aria-live="polite">
        <Dots animated={animated} />
        <span className={styles.label}>{activity.label}</span>
        {activity.detail && (
          <span className={styles.inlineDetail}>· {truncate(activity.detail, 36)}</span>
        )}
        <span className={styles.timer}>{elapsed}</span>
      </span>
    );
  }

  return (
    <div className={`${styles.card} ${tone}`} role="status" aria-live="polite">
      <div className={styles.head}>
        <div className={styles.headLeft}>
          <Dots animated={animated} />
          <span className={styles.label}>{activity.label}</span>
        </div>
        <span className={styles.timer}>{elapsed}</span>
      </div>
      {activity.detail && <div className={styles.detail}>{truncate(activity.detail, 120)}</div>}
    </div>
  );
}
