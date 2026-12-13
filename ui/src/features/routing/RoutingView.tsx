import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { RequestSummary, RungKey, StatsBucket, StatsPick, StatsReport } from "../../api/types";
import { formatMicroUsd } from "../../domain/format";
import styles from "./RoutingView.module.scss";

function rungLabel(rung: RungKey): string {
  const base = `${rung.tier}/${rung.effort}`;
  return rung.advisor ? `${base}+${rung.advisor}` : base;
}

function kindLabel(kind: string): string {
  return kind === "" ? "(unknown)" : kind;
}

function byKindThenComplexity(a: { kind: string; complexity: number }, b: { kind: string; complexity: number }) {
  return a.kind.localeCompare(b.kind) || a.complexity - b.complexity;
}

function percent(rate: number): string {
  return `${Math.round(rate * 100)}%`;
}

function Kpi({ label, value, hint, accent }: { label: string; value: string; hint?: string; accent?: boolean }) {
  return (
    <div className={`${styles.kpi} ${accent ? styles.kpiAccent : ""}`}>
      <span className={styles.kpiLabel}>{label}</span>
      <span className={styles.kpiValue}>{value}</span>
      {hint && <span className={styles.kpiHint}>{hint}</span>}
    </div>
  );
}

function RequestKpis({ requests, report }: { requests: RequestSummary[]; report: StatsReport | null }) {
  const verified = requests.filter((r) => r.verified);
  const spent = requests.reduce((sum, r) => sum + r.cost, 0);
  const perVerified = verified.length > 0 ? spent / verified.length : null;
  const attempts = report?.buckets.reduce((sum, b) => sum + b.n, 0) ?? 0;
  const cheapPasses = report?.buckets
    .filter((b) => b.rung.tier === "haiku")
    .reduce((sum, b) => sum + Math.round(b.n * b.pass_rate), 0) ?? 0;
  const passes = report?.buckets.reduce((sum, b) => sum + Math.round(b.n * b.pass_rate), 0) ?? 0;
  return (
    <div className={styles.kpis}>
      <Kpi
        accent
        label="Cost per verified task"
        value={perVerified === null ? "—" : formatMicroUsd(Math.round(perVerified))}
        hint="all spend ÷ verified requests"
      />
      <Kpi label="Requests verified" value={`${verified.length} / ${requests.length}`} hint={requests.length ? percent(verified.length / requests.length) : undefined} />
      <Kpi label="Total spend" value={formatMicroUsd(spent)} hint="plans, attempts, judges" />
      <Kpi label="Attempts" value={String(attempts)} hint={`${passes} passed verification`} />
      <Kpi label="Passed on haiku" value={passes ? percent(cheapPasses / passes) : "—"} hint="cheapest rung that worked" />
    </div>
  );
}

function PassBar({ rate }: { rate: number }) {
  let tone = styles.barErr;
  if (rate >= 0.8) {
    tone = styles.barOk;
  } else if (rate >= 0.5) {
    tone = styles.barWarn;
  }
  return (
    <span className={styles.passCell}>
      <span className={styles.barTrack}>
        <span className={`${styles.barFill} ${tone}`} style={{ width: `${Math.round(rate * 100)}%` }} />
      </span>
      {percent(rate)}
    </span>
  );
}

function BucketTable({ buckets }: { buckets: StatsBucket[] }) {
  return (
    <table className={styles.table}>
      <thead>
        <tr>
          <th>Kind</th>
          <th>Complexity</th>
          <th>Rung</th>
          <th className={styles.num}>n</th>
          <th className={styles.num}>Pass rate</th>
          <th className={styles.num}>Mean cost</th>
        </tr>
      </thead>
      <tbody>
        {buckets.map((b) => (
          <tr key={`${b.kind}|${b.complexity}|${rungLabel(b.rung)}`}>
            <td>{kindLabel(b.kind)}</td>
            <td>{b.complexity}</td>
            <td>{rungLabel(b.rung)}</td>
            <td className={styles.num}>{b.n}</td>
            <td className={styles.num}><PassBar rate={b.pass_rate} /></td>
            <td className={styles.num}>{formatMicroUsd(b.mean_cost)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function PickTable({ picks }: { picks: StatsPick[] }) {
  return (
    <table className={styles.table}>
      <thead>
        <tr>
          <th>Kind</th>
          <th>Complexity</th>
          <th>Pick</th>
          <th>Source</th>
          <th className={styles.num}>Expected cost</th>
          <th className={styles.num}>n</th>
        </tr>
      </thead>
      <tbody>
        {picks.map((p) => (
          <tr key={`${p.kind}|${p.complexity}`}>
            <td>{kindLabel(p.kind)}</td>
            <td>{p.complexity}</td>
            <td>{rungLabel(p.rung)}</td>
            <td>{p.source}</td>
            <td className={styles.num}>{formatMicroUsd(p.expected_cost)}</td>
            <td className={styles.num}>{p.n}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function RoutingView({ requests }: { requests: RequestSummary[] }) {
  const [report, setReport] = useState<StatsReport | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    api
      .listStats()
      .then((r) => {
        if (!cancelled) {
          setReport(r);
        }
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setError(e instanceof Error ? e.message : "request failed");
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (error) {
    return <section className={styles.view}><p className={styles.empty}>{error}</p></section>;
  }
  if (!report) {
    return <section className={styles.view}><p className={styles.empty}>Loading</p></section>;
  }
  if (report.buckets.length === 0) {
    return (
      <section className={styles.view}>
        <RequestKpis requests={requests} report={report} />
        <p className={styles.empty}>No routing observations yet</p>
      </section>
    );
  }

  const buckets = [...report.buckets].sort(byKindThenComplexity);
  const picks = [...report.picks].sort(byKindThenComplexity);

  return (
    <section className={styles.view} aria-label="Routing statistics">
      <RequestKpis requests={requests} report={report} />
      <h2 className={styles.heading}>Routing ladder: observed attempts per rung</h2>
      <BucketTable buckets={buckets} />
      <h2 className={styles.heading}>Router picks for the next task</h2>
      {picks.length === 0 ? (
        <p className={styles.empty}>No pick for these buckets</p>
      ) : (
        <PickTable picks={picks} />
      )}
    </section>
  );
}
