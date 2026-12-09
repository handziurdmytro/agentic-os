import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { RungKey, StatsBucket, StatsPick, StatsReport } from "../../api/types";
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
            <td className={styles.num}>{percent(b.pass_rate)}</td>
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

export function RoutingView() {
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
    return <section className={styles.view}><p className={styles.empty}>No observations yet</p></section>;
  }

  const buckets = [...report.buckets].sort(byKindThenComplexity);
  const picks = [...report.picks].sort(byKindThenComplexity);

  return (
    <section className={styles.view} aria-label="Routing statistics">
      <h2 className={styles.heading}>Buckets</h2>
      <BucketTable buckets={buckets} />
      <h2 className={styles.heading}>Router picks</h2>
      {picks.length === 0 ? (
        <p className={styles.empty}>No pick for these buckets</p>
      ) : (
        <PickTable picks={picks} />
      )}
    </section>
  );
}
