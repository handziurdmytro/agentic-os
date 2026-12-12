use std::time::{SystemTime, UNIX_EPOCH};

use aos_kb::{Entry, EntryType, Frontmatter};

pub const MAX_SLUG_CHARS: usize = 60;
pub const MAX_SUMMARY_CHARS: usize = 200;
pub const MAX_TITLE_CHARS: usize = 120;
pub const MAX_FIELD_CHARS: usize = 600;
pub const LESSON_SHA: &str = "0000000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lesson {
    pub title: String,
    pub symptom: String,
    pub cause: String,
    pub fix: String,
    pub tags: Vec<String>,
    pub update_of: Option<String>,
}

pub fn cut_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

pub fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = joined.trim_matches('"').trim();
    cut_chars(trimmed, max).trim_end().to_owned()
}

pub fn kebab(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let cut = cut_chars(&out, max);
    cut.trim_matches('-').to_owned()
}

pub fn slug(title: &str) -> String {
    let s = kebab(title, MAX_SLUG_CHARS);
    if s.is_empty() { "lesson".to_owned() } else { s }
}

pub fn summary(lesson: &Lesson) -> String {
    let text = if lesson.symptom.is_empty() {
        lesson.fix.clone()
    } else {
        format!("{} -> {}", lesson.symptom, lesson.fix)
    };
    one_line(&text, MAX_SUMMARY_CHARS)
}

fn list(items: &[String]) -> String {
    format!("[{}]", items.join(", "))
}

pub fn frontmatter_text(fm: &Frontmatter) -> String {
    let kind = match fm.entry_type {
        EntryType::Adr => "adr",
        EntryType::Module => "module",
        EntryType::Pattern => "pattern",
        EntryType::Gotcha => "gotcha",
        EntryType::Architecture => "architecture",
        EntryType::Glossary => "glossary",
    };
    let mut t = format!(
        "---\nid: {}\ntype: {kind}\ntitle: {}\nsummary: {}\ntags: {}\nrelated: {}\nsources: {}\nstatus: {}\nconfidence: {}\nlast_verified: {}\n",
        fm.id,
        fm.title,
        fm.summary,
        list(&fm.tags),
        list(&fm.related),
        list(&fm.sources),
        fm.status,
        fm.confidence,
        fm.last_verified
    );
    if let Some(d) = &fm.decision {
        t.push_str(&format!("decision: {d}\n"));
    }
    t.push_str("---\n");
    t
}

pub fn gotcha(
    id: &str,
    lesson: &Lesson,
    tags: Vec<String>,
    sources: Vec<String>,
    today: &str,
) -> String {
    let fm = Frontmatter {
        id: id.to_owned(),
        entry_type: EntryType::Gotcha,
        title: lesson.title.clone(),
        summary: summary(lesson),
        tags,
        related: Vec::new(),
        sources,
        status: "active".to_owned(),
        confidence: "inferred".to_owned(),
        last_verified: format!("{today}@{LESSON_SHA}"),
        decision: None,
    };
    format!(
        "{}**Symptom:** {}\n\n**Cause:** {}\n\n**Fix:** {}\n",
        frontmatter_text(&fm),
        lesson.symptom,
        lesson.cause,
        lesson.fix
    )
}

pub fn seen_again(entry: &Entry, request: &str, today: &str) -> Option<String> {
    let mut fm = entry.frontmatter.clone();
    fm.last_verified = format!("{today}@{LESSON_SHA}");
    let mut body = entry.body.trim_end_matches('\n').to_owned();
    body.push_str(&format!(
        "\n\n**Seen again:** {today}, request {request}.\n"
    ));
    let text = format!("{}{body}", frontmatter_text(&fm));
    (text.matches('\n').count() <= fm.entry_type.max_lines()).then_some(text)
}

pub fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

pub fn today_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let (y, m, d) = civil_date(days);
    format!("{y:04}-{m:02}-{d:02}")
}
