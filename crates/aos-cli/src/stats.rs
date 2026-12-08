use std::io::Write;
use std::path::{Path, PathBuf};

use aos_store::{EventLog, SqliteEventLog};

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

pub async fn import_from(main: &SqliteEventLog, source: &Path) -> Result<ImportReport, AppError> {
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
        let r = import_from(&main, source).await?;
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
        db.display()
    );
    Ok(total)
}
