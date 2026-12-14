use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use aos_core::{
    BucketStats, Complexity, MicroUsd, Risk, RoutingObservation, Rung, RungKey, aggregate,
};
use aos_router::{PolicyRouter, RouteInput, RouteSource, Router, StatsConfig, StatsRouter};
use aos_store::{EventIndex, EventLog, EventStore, SqliteEventLog};
use serde::{Deserialize, Serialize};

use crate::app::{AppError, open_log};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: usize,
    pub events: usize,
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

pub async fn import_from(main: &dyn EventStore, source: &Path) -> Result<ImportReport, AppError> {
    let from = SqliteEventLog::open(source).await?;
    let mut report = ImportReport::default();
    for session in from.routing_sessions().await? {
        if main.next_seq(&session).await? > 0 {
            report.skipped += 1;
            continue;
        }
        let events = from.read(&session, 0).await?;
        report.events += events.len();
        main.append(events).await?;
        report.imported += 1;
    }
    Ok(report)
}

pub async fn import(
    db: &Path,
    sources: &[PathBuf],
    out: &mut impl Write,
) -> Result<ImportReport, AppError> {
    let main = open_log(db).await?;
    let mut total = ImportReport::default();
    for source in sources {
        if !source.is_file() {
            return Err(AppError::InvalidArgument(format!(
                "{} is not an event database",
                source.display()
            )));
        }
        if same_file(source, db) {
            continue;
        }
        let r = import_from(main.as_ref(), source).await?;
        total.imported += r.imported;
        total.skipped += r.skipped;
        total.events += r.events;
        let _ = writeln!(
            out,
            "{}: imported {} sessions, skipped {} already present",
            source.display(),
            r.imported,
            r.skipped
        );
    }
    let _ = writeln!(
        out,
        "imported {} sessions ({} events) into {}",
        total.imported,
        total.events,
        crate::app::db_label(db)
    );
    Ok(total)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BucketRow {
    pub kind: String,
    pub complexity: u8,
    pub rung: RungKey,
    pub n: u64,
    pub passed: u64,
    pub pass_rate: f64,
    pub mean_cost: MicroUsd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickRow {
    pub kind: String,
    pub complexity: u8,
    pub rung: RungKey,
    pub source: RouteSource,
    pub expected_cost: MicroUsd,
    pub n: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatsReport {
    pub buckets: Vec<BucketRow>,
    pub picks: Vec<PickRow>,
}

fn bucket_row(b: &BucketStats) -> BucketRow {
    let n = b.n.max(1);
    BucketRow {
        kind: b.kind.clone(),
        complexity: b.complexity,
        rung: b.rung,
        n: b.n,
        passed: b.passed,
        pass_rate: b.passed as f64 / n as f64,
        mean_cost: MicroUsd(b.cost_sum.0 / n),
    }
}

pub fn report(observations: &[RoutingObservation]) -> StatsReport {
    let stats = aggregate(observations);
    let buckets = stats.iter().map(bucket_row).collect();
    let mut config = StatsConfig::new(std::sync::Arc::new(|| 1.0));
    config.explore = 0.0;
    let router = StatsRouter::new(
        PolicyRouter::new(|_| true, |_, _| true),
        stats.clone(),
        config,
    );
    let keys: BTreeSet<(String, u8)> = stats
        .iter()
        .map(|s| (s.kind.clone(), s.complexity))
        .collect();
    let picks = keys
        .into_iter()
        .filter_map(|(kind, c)| {
            let complexity = Complexity::new(c).ok()?;
            let input = RouteInput {
                kind: kind.clone(),
                complexity,
                risk: Risk::Low,
                irreversible: false,
                kb_pattern: false,
                failed_attempts: 0,
                node: None,
            };
            let (rung, reason) = router.route_with_reason(&input).ok()?;
            let Rung::Model(choice) = rung else {
                return None;
            };
            Some(PickRow {
                kind,
                complexity: c,
                rung: RungKey {
                    tier: choice.tier,
                    effort: choice.effort,
                    advisor: choice.advisor,
                },
                source: reason.source,
                expected_cost: reason.expected_cost,
                n: reason.n,
            })
        })
        .collect();
    StatsReport { buckets, picks }
}

fn rung_label(rung: &RungKey) -> String {
    let base = format!("{}/{}", serde_label(&rung.tier), serde_label(&rung.effort));
    match &rung.advisor {
        Some(a) => format!("{base}+{}", serde_label(a)),
        None => base,
    }
}

fn serde_label(value: &impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn kind_label(kind: &str) -> &str {
    if kind.is_empty() { "(unknown)" } else { kind }
}

fn usd(cost: MicroUsd) -> String {
    format!("${:.4}", cost.0 as f64 / 1_000_000.0)
}

pub(crate) fn write_table(out: &mut impl Write, header: &[&str], rows: &[Vec<String>]) {
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:<w$}"))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let _ = writeln!(out, "{}", line(header.to_vec()));
    for row in rows {
        let _ = writeln!(out, "{}", line(row.iter().map(String::as_str).collect()));
    }
}

pub fn render(report: &StatsReport, out: &mut impl Write) {
    if report.buckets.is_empty() {
        let _ = writeln!(out, "no observations yet");
        return;
    }
    let rows: Vec<Vec<String>> = report
        .buckets
        .iter()
        .map(|b| {
            vec![
                kind_label(&b.kind).to_owned(),
                b.complexity.to_string(),
                rung_label(&b.rung),
                b.n.to_string(),
                format!("{:.0}%", b.pass_rate * 100.0),
                usd(b.mean_cost),
            ]
        })
        .collect();
    write_table(
        out,
        &["kind", "complexity", "rung", "n", "pass", "mean cost"],
        &rows,
    );
    if report.picks.is_empty() {
        return;
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "router picks (exploration off)");
    let rows: Vec<Vec<String>> = report
        .picks
        .iter()
        .map(|p| {
            vec![
                kind_label(&p.kind).to_owned(),
                p.complexity.to_string(),
                rung_label(&p.rung),
                p.source.as_str().to_owned(),
                usd(p.expected_cost),
                p.n.to_string(),
            ]
        })
        .collect();
    write_table(
        out,
        &["kind", "complexity", "pick", "source", "expected cost", "n"],
        &rows,
    );
}

pub async fn show(db: &Path, json: bool, out: &mut impl Write) -> Result<StatsReport, AppError> {
    let log = open_log(db).await?;
    let report = report(&log.routing_observations().await?);
    if json {
        let text =
            serde_json::to_string(&report).map_err(|e| AppError::InvalidArgument(e.to_string()))?;
        let _ = writeln!(out, "{text}");
    } else {
        render(&report, out);
    }
    Ok(report)
}
