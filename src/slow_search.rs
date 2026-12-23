//! Slow-search reports through public GitHub issues.
//!
//! When a search takes longer than [`THRESHOLD_MS`], Palace keeps that one
//! measurement in the local `meta` table. Once [`SLOW_COUNT`] searches have
//! been slow within [`SLOW_WINDOW_DAYS`], and at most once per
//! [`HINT_QUIET_DAYS`], it tells the user they can report it. A single slow
//! search (a virus scan, a disk waking up, a mine running alongside) is not
//! enough. The MCP `palace_search` response carries the hint for the agent;
//! `palace search` prints it to stderr.
//!
//! Reporting takes two steps, like impact's blind-spot reports:
//! `palace report slow-search` prints a draft, and only
//! `palace report slow-search --submit` opens a pre-filled GitHub issue that
//! the user reads and posts themselves. Palace sends nothing.
//!
//! The report holds counts, sizes, timings and the environment only. It never
//! holds the query, drawer text, wing or room names, or paths. The measurement
//! stored in `meta` is built from those same fields, so there is nothing
//! private to leak from it either.
//!
//! Timing starts after the embedding model is loaded, so a cold process start
//! or a first-time model download does not count as a slow search.

use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// A search slower than this many milliseconds is worth reporting.
pub const THRESHOLD_MS: u64 = 1000;
/// Overrides [`THRESHOLD_MS`] (whole milliseconds).
pub const THRESHOLD_ENV: &str = "PALACE_SLOW_SEARCH_MS";
/// Slow searches needed within [`SLOW_WINDOW_DAYS`] before the hint shows.
pub const SLOW_COUNT: usize = 3;
/// Days a slow search counts towards [`SLOW_COUNT`].
pub const SLOW_WINDOW_DAYS: i64 = 7;
/// Days the hint stays quiet after it was shown.
pub const HINT_QUIET_DAYS: i64 = 7;
/// Set to `1` (or any non-empty value other than `0`/`false`) to turn slow
/// search tracking and its hint off. `PALACE_FEEDBACK_DISABLED` also does.
pub const DISABLE_ENV: &str = "PALACE_SLOW_SEARCH_DISABLED";
/// Where the report goes: a new issue from the slow-search template.
pub const ISSUE_URL: &str = "https://github.com/AncientiCe/palace-rs/issues/new";
const TEMPLATE: &str = "slow_search.yml";

const KEY_LAST: &str = "slow_search_last";
const KEY_LAST_HINT: &str = "slow_search_last_hint";
const KEY_RECENT: &str = "slow_search_recent";
/// Most slow-search timestamps kept, so a palace that is always slow doesn't
/// grow the list without bound.
const RECENT_CAP: usize = 100;
const KEY_REPORTED_VERSION: &str = "slow_search_reported_version";

/// How long one search took, by phase, with the model already loaded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchTiming {
    /// Embedding the query.
    pub embed: Duration,
    /// Hybrid retrieval, including the preference recall pass.
    pub retrieve: Duration,
    /// Local reranking (zero when off).
    pub rerank: Duration,
    /// Everything from after the model load to the finished result.
    pub total: Duration,
    /// Results asked for.
    pub limit: usize,
    /// Whether a wing or room filter was given (never which one).
    pub filtered: bool,
    /// Whether reranking ran.
    pub reranked: bool,
}

impl SearchTiming {
    /// Whether this search went over `threshold_ms`.
    pub fn is_slow(&self, threshold_ms: u64) -> bool {
        self.total >= Duration::from_millis(threshold_ms)
    }
}

/// The slow measurement kept in `meta`. Only numbers and flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlowSearch {
    pub total_ms: u64,
    pub embed_ms: u64,
    pub retrieve_ms: u64,
    pub rerank_ms: u64,
    pub limit: usize,
    pub filtered: bool,
    pub reranked: bool,
    pub version: String,
}

impl From<&SearchTiming> for SlowSearch {
    fn from(timing: &SearchTiming) -> Self {
        Self {
            total_ms: millis(timing.total),
            embed_ms: millis(timing.embed),
            retrieve_ms: millis(timing.retrieve),
            rerank_ms: millis(timing.rerank),
            limit: timing.limit,
            filtered: timing.filtered,
            reranked: timing.reranked,
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// The threshold in effect.
pub fn threshold_ms() -> u64 {
    std::env::var(THRESHOLD_ENV)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(THRESHOLD_MS)
}

/// Whether the user turned slow search tracking off.
pub fn disabled() -> bool {
    let set = |name: &str| {
        std::env::var(name)
            .map(|value| {
                let value = value.trim();
                !(value.is_empty() || value == "0" || value.eq_ignore_ascii_case("false"))
            })
            .unwrap_or(false)
    };
    set(DISABLE_ENV) || crate::feedback::disabled()
}

/// Record `timing` if it was slow, and return the hint when one is due.
///
/// The latest slow measurement is always kept (so a later report has it); the
/// hint itself needs [`SLOW_COUNT`] slow searches within [`SLOW_WINDOW_DAYS`],
/// shows at most once per [`HINT_QUIET_DAYS`], and not at all for a version
/// the user already drafted a report for.
pub fn note(
    conn: &Connection,
    timing: &SearchTiming,
    now: jiff::Timestamp,
) -> Result<Option<Value>> {
    if disabled() {
        return Ok(None);
    }
    note_with_threshold(conn, timing, now, threshold_ms())
}

/// [`note`] with an explicit threshold and without reading the environment.
pub fn note_with_threshold(
    conn: &Connection,
    timing: &SearchTiming,
    now: jiff::Timestamp,
    threshold_ms: u64,
) -> Result<Option<Value>> {
    if !timing.is_slow(threshold_ms) {
        return Ok(None);
    }
    let slow = SlowSearch::from(timing);
    crate::feedback::meta_write(conn, KEY_LAST, &serde_json::to_string(&slow)?)?;
    let recent = record_recent(conn, now)?;

    if crate::feedback::meta_read(conn, KEY_REPORTED_VERSION)?.as_deref() == Some(&slow.version) {
        return Ok(None);
    }
    if recent < SLOW_COUNT {
        return Ok(None);
    }
    let last_hint = crate::feedback::meta_read(conn, KEY_LAST_HINT)?
        .and_then(|value| crate::clock::parse(&value));
    if last_hint.is_some_and(|then| now.duration_since(then) < crate::clock::days(HINT_QUIET_DAYS))
    {
        return Ok(None);
    }
    crate::feedback::meta_write(conn, KEY_LAST_HINT, &crate::clock::rfc3339(now))?;

    Ok(Some(json!({
        "total_ms": slow.total_ms,
        "threshold_ms": threshold_ms,
        "slow_searches": recent,
        "window_days": SLOW_WINDOW_DAYS,
        "instruction": format!(
            "This search took {} ms, and {recent} searches in the last {SLOW_WINDOW_DAYS} days \
             went over Palace's {threshold_ms} ms target. Once, after the \
             current task is done (never mid-task), tell the user in one short sentence and \
             suggest they run `palace report slow-search` to see a draft GitHub issue. The draft \
             holds only counts, sizes and timings: no queries, memory text, names or paths. \
             Never run `palace report slow-search --submit` yourself; only the user submits. To \
             turn this off: {DISABLE_ENV}=1.",
            slow.total_ms
        ),
    })))
}

/// Add `now` to the slow searches inside the window, drop older ones, and
/// return how many are left. Only timestamps are kept.
fn record_recent(conn: &Connection, now: jiff::Timestamp) -> Result<usize> {
    let window = crate::clock::days(SLOW_WINDOW_DAYS);
    let mut recent: Vec<String> = crate::feedback::meta_read(conn, KEY_RECENT)?
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default();
    recent.retain(|value| {
        crate::clock::parse(value).is_some_and(|then| now.duration_since(then) < window)
    });
    recent.push(crate::clock::rfc3339(now));
    if recent.len() > RECENT_CAP {
        recent.drain(..recent.len() - RECENT_CAP);
    }
    crate::feedback::meta_write(conn, KEY_RECENT, &serde_json::to_string(&recent)?)?;
    Ok(recent.len())
}

/// The one-line stderr hint for `palace search`, when one is due.
pub fn cli_hint(hint: &Value) -> String {
    format!(
        "\n  This search took {} ms ({} slow searches in {SLOW_WINDOW_DAYS} days). Run \
         `palace report slow-search` to draft a GitHub issue (counts and timings only; nothing \
         is sent). Turn off with {DISABLE_ENV}=1.\n",
        hint.get("total_ms")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        hint.get("slow_searches")
            .and_then(Value::as_u64)
            .unwrap_or_default()
    )
}

/// A drafted slow-search issue.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub title: String,
    /// The environment block, one fact per line.
    pub environment: String,
}

impl Report {
    /// Link to a new issue from the slow-search template, pre-filled.
    pub fn issue_url(&self) -> String {
        format!(
            "{ISSUE_URL}?template={TEMPLATE}&title={}&environment={}",
            crate::feedback::encode(&self.title),
            crate::feedback::encode(&self.environment)
        )
    }
}

/// Facts about the palace that go in the report. Counts and sizes only.
#[derive(Debug, Clone, PartialEq)]
pub struct PalaceShape {
    pub drawers: i64,
    pub wings: i64,
    pub rooms: i64,
    pub db_bytes: u64,
}

impl PalaceShape {
    pub fn read(conn: &Connection, db_path: &std::path::Path) -> Result<Self> {
        let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |row| row.get(0))?) };
        let db_bytes = ["", "-wal"]
            .iter()
            .filter_map(|suffix| {
                let mut path = db_path.as_os_str().to_owned();
                path.push(suffix);
                std::fs::metadata(path).ok().map(|meta| meta.len())
            })
            .sum();
        Ok(Self {
            drawers: crate::store::count_drawers(conn)?,
            wings: count("SELECT COUNT(DISTINCT wing) FROM drawers")?,
            rooms: count("SELECT COUNT(*) FROM (SELECT DISTINCT wing, room FROM drawers)")?,
            db_bytes,
        })
    }
}

/// The latest slow measurement, if there is one.
pub fn last(conn: &Connection) -> Result<Option<SlowSearch>> {
    Ok(crate::feedback::meta_read(conn, KEY_LAST)?
        .and_then(|value| serde_json::from_str(&value).ok()))
}

/// Draft the report from the latest slow measurement. `None` when no search
/// has been slow yet.
pub fn draft(
    conn: &Connection,
    db_path: &std::path::Path,
    info: &crate::feedback::FeedbackInfo,
) -> Result<Option<Report>> {
    let Some(slow) = last(conn)? else {
        return Ok(None);
    };
    let shape = PalaceShape::read(conn, db_path)?;
    Ok(Some(build_report(
        &slow,
        &shape,
        info,
        crate::embedder::active_model().id,
    )))
}

/// Assemble the report text. Pure, so the privacy test can check it.
pub fn build_report(
    slow: &SlowSearch,
    shape: &PalaceShape,
    info: &crate::feedback::FeedbackInfo,
    model: &str,
) -> Report {
    let on_off = |flag: bool| if flag { "on" } else { "off" };
    let environment = format!(
        "{}\nmeasured on: palace {}\nembedding model: {model}\nrerank: {}\n\
         drawers: {}\nwings: {}\nrooms: {}\ndb size: {:.1} MB\n\
         search: {} ms total (embed {} ms, retrieve {} ms, rerank {} ms)\n\
         limit: {}\nwing/room filter: {}",
        info.environment(),
        slow.version,
        on_off(slow.reranked),
        shape.drawers,
        shape.wings,
        shape.rooms,
        shape.db_bytes as f64 / (1024.0 * 1024.0),
        slow.total_ms,
        slow.embed_ms,
        slow.retrieve_ms,
        slow.rerank_ms,
        slow.limit,
        if slow.filtered { "yes" } else { "no" },
    );
    Report {
        title: format!(
            "slow search: {} ms on {} drawers (palace {})",
            slow.total_ms, shape.drawers, slow.version
        ),
        environment,
    }
}

/// Quiet the hint until the next Palace version: the user has seen the draft.
pub fn mark_reported(conn: &Connection) -> Result<()> {
    crate::feedback::meta_write(conn, KEY_REPORTED_VERSION, env!("CARGO_PKG_VERSION"))
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
