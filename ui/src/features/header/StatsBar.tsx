import type { SessionStats } from "../../domain/sessionTree";
import { formatMicroUsd, formatTokens } from "../../domain/format";
import styles from "./StatsBar.module.scss";

interface StatsBarProps {
  stats: SessionStats;
  totalCostMicroUsd?: number | null;
}

function Metric({ label, value, tone }: { label: string; value: string | number; tone?: "err" | "ok" }) {
  return (
    <div className={styles.metric}>
      <span className={styles.label}>{label}</span>
      <span className={`${styles.value} ${tone ? styles[tone] : ""}`}>{value}</span>
    </div>
  );
}

function SolveMetrics({ stats, totalCostMicroUsd }: StatsBarProps) {
  const failed = stats.attempts - stats.attemptsPassed;
  const cost = totalCostMicroUsd ?? stats.solveCostMicroUsd + stats.costMicroUsd;
  return (
    <>
      <Metric label="plan nodes" value={stats.planNodes} />
      <Metric label="attempts" value={stats.attempts} />
      <Metric label="passed" value={stats.attemptsPassed} tone={stats.attemptsPassed > 0 ? "ok" : undefined} />
      <Metric label="failed attempts" value={failed} tone={failed > 0 ? "err" : undefined} />
      <Metric label="judge calls" value={stats.judgeCalls} />
      <Metric label="total cost" value={formatMicroUsd(cost)} />
    </>
  );
}

function RunMetrics({ stats }: StatsBarProps) {
  return (
    <>
      <Metric label="turns" value={stats.turns} />
      <Metric label="tools" value={stats.tools} />
      <Metric label="shell" value={stats.shellCalls} />
      <Metric label="errors" value={stats.errors} tone={stats.errors > 0 ? "err" : undefined} />
      <Metric label="tokens" value={`${formatTokens(stats.inputTokens)} in · ${formatTokens(stats.outputTokens)} out`} />
      <Metric label="cache" value={`${formatTokens(stats.cacheReadTokens)} r · ${formatTokens(stats.cacheWriteTokens)} w`} />
      <Metric label="cost" value={`${formatMicroUsd(stats.costMicroUsd)}${stats.costComplete ? "" : "+"}`} />
    </>
  );
}

export function StatsBar({ stats, totalCostMicroUsd }: StatsBarProps) {
  const isSolve = stats.planNodes > 0 || stats.attempts > 0;
  return (
    <section className={styles.bar} aria-label="Session usage">
      {isSolve ? <SolveMetrics stats={stats} totalCostMicroUsd={totalCostMicroUsd} /> : <RunMetrics stats={stats} />}
    </section>
  );
}
