import type { SessionStats } from "../../domain/sessionTree";
import { formatMicroUsd, formatTokens } from "../../domain/format";
import styles from "./StatsBar.module.scss";

interface StatsBarProps {
  stats: SessionStats;
}

export function StatsBar({ stats }: StatsBarProps) {
  return (
    <section className={styles.bar} aria-label="Session metrics">
      <div className={styles.metric}>
        <span className={styles.label}>events</span>
        <span className={styles.value}>{stats.eventsCount}</span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>turns</span>
        <span className={styles.value}>{stats.turns}</span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>tools</span>
        <span className={styles.value}>{stats.tools}</span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>errors</span>
        <span className={`${styles.value} ${stats.errors > 0 ? styles.err : ""}`}>
          {stats.errors}
        </span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>tokens</span>
        <span className={styles.value}>
          {formatTokens(stats.inputTokens)} in / {formatTokens(stats.outputTokens)} out
        </span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>cache read</span>
        <span className={styles.value}>{formatTokens(stats.cacheReadTokens)}</span>
      </div>
      <div className={styles.metric}>
        <span className={styles.label}>cost</span>
        <span className={styles.value}>
          {formatMicroUsd(stats.costMicroUsd)}
          {stats.costComplete ? "" : "+"}
        </span>
      </div>
    </section>
  );
}
