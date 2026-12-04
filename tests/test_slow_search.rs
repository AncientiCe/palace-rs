//! Slow-search reports: timing, the hint's schedule, and what the draft holds.

use palace::db;
use palace::feedback::FeedbackInfo;
use palace::searcher::{search_memories_timed, SearchOptions};
use palace::slow_search::{self, SearchTiming};
use palace::store::add_drawer;
use std::time::Duration;

const SECRET_WING: &str = "acme_secret_merger";
const SECRET_ROOM: &str = "board_minutes";
const SECRET_TEXT: &str = "The zebra-falcon codename covers the Q3 acquisition of Initech.";
const SECRET_SOURCE: &str = "C:/Users/someone/private/notes/zebra.md";
const SECRET_QUERY: &str = "zebra-falcon acquisition codename";

fn test_db() -> rusqlite::Connection {
    db::open_in_memory().expect("in-memory DB should open")
}

fn add_secret(conn: &rusqlite::Connection) {
    add_drawer(
        conn,
        SECRET_WING,
        SECRET_ROOM,
        SECRET_TEXT,
        None,
        SECRET_SOURCE,
        0,
        "test",
        3.0,
    )
    .expect("drawer should be added");
}

fn slow(ms: u64) -> SearchTiming {
    SearchTiming {
        embed: Duration::from_millis(40),
        retrieve: Duration::from_millis(ms.saturating_sub(40)),
        rerank: Duration::ZERO,
        total: Duration::from_millis(ms),
        limit: 5,
        filtered: true,
        reranked: false,
    }
}

fn at(text: &str) -> jiff::Timestamp {
    text.parse().expect("timestamp")
}

fn info() -> FeedbackInfo {
    FeedbackInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        os: "windows".into(),
        arch: "x86_64".into(),
        client: Some("claude-code".into()),
        profile: "default".into(),
    }
}

#[test]
fn fast_search_records_nothing() {
    let conn = test_db();
    let now = at("2026-11-29T12:00:00Z");
    let hint = slow_search::note_with_threshold(&conn, &slow(999), now, 1000).unwrap();
    assert!(hint.is_none());
    assert!(slow_search::last(&conn).unwrap().is_none());
}

/// Note a slow search and return its hint, if any.
fn note(conn: &rusqlite::Connection, ms: u64, when: &str) -> Option<serde_json::Value> {
    slow_search::note_with_threshold(conn, &slow(ms), at(when), 1000).unwrap()
}

#[test]
fn one_or_two_slow_searches_are_not_enough() {
    let conn = test_db();
    assert!(note(&conn, 1400, "2026-11-29T12:00:00Z").is_none());
    assert!(note(&conn, 1600, "2026-11-30T12:00:00Z").is_none());
    assert_eq!(
        slow_search::last(&conn).unwrap().unwrap().total_ms,
        1600,
        "each slow measurement is still kept for a report"
    );
}

#[test]
fn slow_searches_older_than_the_window_do_not_count() {
    let conn = test_db();
    assert!(note(&conn, 1400, "2026-11-20T12:00:00Z").is_none());
    assert!(note(&conn, 1400, "2026-11-25T12:00:00Z").is_none());
    // The first one is now over 7 days old: only two count.
    assert!(note(&conn, 1400, "2026-11-27T12:00:01Z").is_none());
    let hint = note(&conn, 1400, "2026-11-28T12:00:00Z").expect("three within 7 days");
    assert_eq!(hint["slow_searches"], 3);
}

#[test]
fn slow_search_hints_once_then_stays_quiet_for_a_week() {
    let conn = test_db();
    assert!(note(&conn, 1200, "2026-11-29T10:00:00Z").is_none());
    assert!(note(&conn, 1300, "2026-11-29T11:00:00Z").is_none());
    let first = at("2026-11-29T12:00:00Z");
    let hint = slow_search::note_with_threshold(&conn, &slow(1400), first, 1000)
        .unwrap()
        .expect("third slow search within the week hints");
    assert_eq!(hint["total_ms"], 1400);
    assert_eq!(hint["slow_searches"], 3);
    assert_eq!(hint["window_days"], 7);
    assert!(slow_search::cli_hint(&hint).contains("3 slow searches in 7 days"));
    let instruction = hint["instruction"].as_str().unwrap();
    assert!(instruction.contains("palace report slow-search"));
    assert!(instruction.contains("Never run `palace report slow-search --submit` yourself"));

    let next_day = at("2026-11-30T12:00:00Z");
    assert!(
        slow_search::note_with_threshold(&conn, &slow(2100), next_day, 1000)
            .unwrap()
            .is_none(),
        "quiet within the week"
    );
    assert_eq!(
        slow_search::last(&conn).unwrap().unwrap().total_ms,
        2100,
        "the latest slow measurement is still kept while quiet"
    );

    // A week on, the 29 Nov searches have aged out; the 30 Nov one still counts,
    // so two more are needed.
    assert!(note(&conn, 1500, "2026-12-06T12:00:01Z").is_none());
    let hint = note(&conn, 1500, "2026-12-06T13:00:00Z").expect("quiet week over");
    assert_eq!(hint["slow_searches"], 3);
}

#[test]
fn drafting_a_report_quiets_the_hint_for_this_version() {
    let conn = test_db();
    slow_search::mark_reported(&conn).unwrap();
    for hour in 10..13 {
        assert!(note(&conn, 3000, &format!("2026-11-29T{hour}:00:00Z")).is_none());
    }
    assert!(
        slow_search::last(&conn).unwrap().is_some(),
        "still recorded"
    );
}

#[test]
fn no_draft_without_a_slow_search() {
    let conn = test_db();
    let draft = slow_search::draft(&conn, std::path::Path::new("missing.db"), &info()).unwrap();
    assert!(draft.is_none());
}

#[test]
fn draft_holds_counts_and_timings_and_nothing_private() {
    let conn = test_db();
    add_secret(&conn);
    let options = SearchOptions::default();
    let (response, timing) =
        search_memories_timed(&conn, SECRET_QUERY, Some(SECRET_WING), None, 5, options);
    assert!(response.get("error").is_none(), "search works: {response}");
    // Force the real measurement over the line, whatever this machine's speed,
    // as often as the hint needs.
    let mut hint = None;
    for _ in 0..slow_search::SLOW_COUNT {
        hint = slow_search::note_with_threshold(&conn, &timing, at("2026-11-29T12:00:00Z"), 0)
            .unwrap();
    }
    hint.expect("hint with a zero threshold");

    let report = slow_search::draft(&conn, std::path::Path::new("missing.db"), &info())
        .unwrap()
        .expect("a draft");
    let url = report.issue_url();
    assert!(report.environment.contains("drawers: 1"));
    assert!(report.environment.contains("wings: 1"));
    assert!(report.environment.contains("rooms: 1"));
    assert!(report.environment.contains("wing/room filter: yes"));
    assert!(url.starts_with(
        "https://github.com/AncientiCe/palace-rs/issues/new?template=slow_search.yml"
    ));

    let words = [
        SECRET_WING,
        SECRET_ROOM,
        SECRET_SOURCE,
        SECRET_QUERY,
        SECRET_TEXT,
        "zebra",
        "falcon",
        "acme",
        "Initech",
        "board",
        "someone",
    ];
    let stored = slow_search::last(&conn).unwrap().unwrap();
    let stored = serde_json::to_string(&stored).unwrap();
    for text in [&report.title, &report.environment, &url, &stored] {
        let lower = text.to_lowercase();
        for word in words {
            assert!(
                !lower.contains(&word.to_lowercase()),
                "{word:?} leaked into: {text}"
            );
        }
    }
}

#[test]
fn timed_search_phases_fit_inside_the_total_and_exclude_model_load() {
    let conn = test_db();
    add_secret(&conn);
    let wall = std::time::Instant::now();
    let (_, timing) = search_memories_timed(
        &conn,
        "acquisition codename",
        None,
        None,
        3,
        SearchOptions {
            rerank: true,
            context: true,
        },
    );
    let wall = wall.elapsed();
    assert!(timing.reranked);
    assert!(!timing.filtered);
    assert_eq!(timing.limit, 3);
    assert!(timing.embed + timing.retrieve + timing.rerank <= timing.total);
    assert!(timing.total <= wall);
}
