//! Importing a claude-mem database. The fixture uses the tables claude-mem
//! 17.20 creates (`src/services/sqlite/SessionStore.ts`), trimmed to the
//! columns that matter here.

use palace::claude_mem_import::{find_database, import, preview, read, ROOM};
use palace::db;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const SCHEMA: &str = "
    CREATE TABLE observations (
        id INTEGER PRIMARY KEY AUTOINCREMENT, memory_session_id TEXT NOT NULL,
        project TEXT NOT NULL, text TEXT, type TEXT NOT NULL, title TEXT, subtitle TEXT,
        facts TEXT, narrative TEXT, concepts TEXT, files_read TEXT, files_modified TEXT,
        prompt_number INTEGER, discovery_tokens INTEGER DEFAULT 0, created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL, content_hash TEXT, generated_by_model TEXT,
        merged_into_project TEXT, branch TEXT, commit_sha TEXT);
    CREATE TABLE session_summaries (
        id INTEGER PRIMARY KEY AUTOINCREMENT, memory_session_id TEXT NOT NULL,
        project TEXT NOT NULL, request TEXT, investigated TEXT, learned TEXT, completed TEXT,
        next_steps TEXT, files_read TEXT, files_edited TEXT, notes TEXT, prompt_number INTEGER,
        discovery_tokens INTEGER DEFAULT 0, created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL, merged_into_project TEXT);
    CREATE TABLE user_prompts (
        id INTEGER PRIMARY KEY AUTOINCREMENT, content_session_id TEXT NOT NULL,
        prompt_number INTEGER NOT NULL, prompt_text TEXT NOT NULL, created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL);";

const ROWS: &str = r#"
    INSERT INTO observations (memory_session_id, project, type, title, subtitle, facts, narrative,
        concepts, files_read, files_modified, created_at, created_at_epoch, generated_by_model)
    VALUES
        ('s1', 'My-App', 'bugfix', 'Login retries fixed', 'Session cookie race',
         '["The cookie was read before it was set","Retries are capped at 3"]',
         'The login test failed because the cookie arrived late.', '["gotcha"]',
         '["src/login.rs"]', '["src/session.rs"]', '2026-03-01T10:00:00.000Z', 1772359200000,
         'some-model'),
        ('s1', 'My-App', 'decision', 'User always prefers tabs', NULL, '[]',
         'The user always prefers tabs. Never use spaces.', NULL, NULL, NULL,
         '2026-03-01T10:05:00.000Z', 1772359500000, NULL),
        ('s1', 'My-App', 'change', '  ', NULL, '[]', NULL, NULL, NULL, NULL,
         '2026-03-01T10:06:00.000Z', 1772359560000, NULL);
    INSERT INTO observations (memory_session_id, project, type, title, narrative, created_at,
        created_at_epoch, merged_into_project)
    VALUES ('s2', 'my-app/feature-x', 'feature', 'Export button', 'Added a CSV export button.',
            '2026-03-02T10:00:00.000Z', 1772445600000, 'My-App');
    INSERT INTO session_summaries (memory_session_id, project, request, learned, completed,
        next_steps, created_at, created_at_epoch)
    VALUES ('s1', 'My-App', 'Fix the flaky login test', 'Cookies are set asynchronously',
            'Login test is stable', 'Watch CI', '2026-03-01T11:00:00.000Z', 1772362800000);
    INSERT INTO user_prompts (content_session_id, prompt_number, prompt_text, created_at,
        created_at_epoch)
    VALUES ('c1', 1, 'fix the login test', '2026-03-01T09:59:00.000Z', 1772359140000);"#;

fn claude_mem_dir() -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let path = root.path().join("claude-mem.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(ROWS).unwrap();
    (root, path)
}

fn drawer_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM drawers", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn finds_the_database_from_its_directory_or_any_file_with_the_tables() {
    let (root, path) = claude_mem_dir();
    assert_eq!(find_database(root.path()), Some(path.clone()));
    assert_eq!(find_database(&path), Some(path.clone()));

    let backup = root.path().join("backup-2026.db");
    std::fs::copy(&path, &backup).unwrap();
    assert_eq!(find_database(&backup), Some(backup));
}

#[test]
fn does_not_mistake_a_palace_for_claude_mem() {
    let root = TempDir::new().unwrap();
    let palace_db = root.path().join("palace.db");
    drop(db::open(&palace_db).unwrap());
    assert_eq!(find_database(root.path()), None);
    assert_eq!(find_database(&palace_db), None);
    assert_eq!(find_database(&root.path().join("missing")), None);
}

#[test]
fn imports_observations_and_summaries_with_their_dates_and_project() {
    let (_root, path) = claude_mem_dir();
    let conn = db::open_in_memory().unwrap();
    let report = import(&read(&path).unwrap(), &conn).unwrap();
    assert_eq!(report.observations, 3);
    assert_eq!(report.session_summaries, 1);
    assert_eq!(report.empty, 1, "the observation with no text");
    assert_eq!(report.already_present, 0);
    assert_eq!(report.prompts_left_out, 1);
    assert_eq!(
        report.wings.into_iter().collect::<Vec<_>>(),
        [("my_app".to_string(), 4)],
        "a merged worktree files under the project it was merged into"
    );

    let (content, room, filed_at, created_at, added_by): (String, String, String, String, String) =
        conn.query_row(
            "SELECT content, room, filed_at, created_at, added_by FROM drawers
             WHERE content LIKE '%Login retries fixed%'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    for part in [
        "bugfix",
        "Session cookie race",
        "The login test failed because the cookie arrived late.",
        "- Retries are capped at 3",
        "src/session.rs",
    ] {
        assert!(content.contains(part), "missing {part:?} in {content}");
    }
    assert_eq!(room, ROOM);
    assert_eq!(filed_at, "2026-03-01T10:00:00.000000000+00:00");
    assert_eq!(created_at, filed_at);
    assert_eq!(added_by, "claude-mem");

    let summary: String = conn
        .query_row(
            "SELECT content FROM drawers WHERE content LIKE '%Fix the flaky login test%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(summary.contains("Learned: Cookies are set asynchronously"));
    assert!(summary.contains("Next steps: Watch CI"));
    assert!(
        !summary.contains("Investigated"),
        "empty fields are left out"
    );

    let wings: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM wings WHERE name = 'my_app'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wings, 1, "the wing is registered");
}

#[test]
fn imported_text_is_labelled_as_an_ai_summary() {
    let (_root, path) = claude_mem_dir();
    let conn = db::open_in_memory().unwrap();
    import(&read(&path).unwrap(), &conn).unwrap();
    let mut stmt = conn
        .prepare("SELECT room, source_file, metadata FROM drawers")
        .unwrap();
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 4);
    for (room, source_file, metadata) in rows {
        assert_eq!(room, "claude_mem_summaries");
        assert!(source_file.starts_with("claude-mem/ai-summary/"));
        let metadata: Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(metadata["migrated_from"], "claude-mem");
        assert_eq!(metadata["content_kind"], "ai_summary");
    }
}

#[test]
fn an_ai_summary_never_becomes_a_stated_preference() {
    let (_root, path) = claude_mem_dir();
    let conn = db::open_in_memory().unwrap();
    import(&read(&path).unwrap(), &conn).unwrap();
    let tagged = || -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM drawers
             WHERE pref_embedding IS NOT NULL OR json_extract(metadata, '$.preference') = 1",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(tagged(), 0);
    palace::store::refresh_preference_tags(&conn, false).unwrap();
    assert_eq!(tagged(), 0, "re-tagging keeps them out too");
}

#[test]
fn a_second_import_adds_only_what_is_new() {
    let (_root, path) = claude_mem_dir();
    let conn = db::open_in_memory().unwrap();
    import(&read(&path).unwrap(), &conn).unwrap();
    // Renaming the wing must not make the entries look new.
    palace::wings::rename_wing(&conn, "my_app", "app").unwrap();

    let again = import(&read(&path).unwrap(), &conn).unwrap();
    assert_eq!(again.observations + again.session_summaries, 0);
    assert_eq!(again.already_present, 4);
    assert_eq!(drawer_count(&conn), 4);

    Connection::open(&path)
        .unwrap()
        .execute(
            "INSERT INTO observations (memory_session_id, project, type, title, created_at,
                 created_at_epoch)
             VALUES ('s3', 'My-App', 'discovery', 'A later find', '2026-03-03T10:00:00.000Z', ?1)",
            params![1_772_532_000_000_i64],
        )
        .unwrap();
    let later = import(&read(&path).unwrap(), &conn).unwrap();
    assert_eq!(later.observations, 1);
    assert_eq!(later.already_present, 4);
}

#[test]
fn the_same_row_ids_on_another_machine_are_different_entries() {
    let (_first, first_path) = claude_mem_dir();
    let (_second, second_path) = claude_mem_dir();
    Connection::open(&second_path)
        .unwrap()
        .execute_batch(
            "UPDATE observations SET memory_session_id = 'other-' || memory_session_id;
             UPDATE session_summaries SET memory_session_id = 'other-' || memory_session_id;",
        )
        .unwrap();
    let conn = db::open_in_memory().unwrap();
    import(&read(&first_path).unwrap(), &conn).unwrap();
    let second = import(&read(&second_path).unwrap(), &conn).unwrap();
    assert_eq!(second.observations + second.session_summaries, 4);
    assert_eq!(drawer_count(&conn), 8);
}

#[test]
fn a_preview_counts_what_an_import_would_add_and_writes_nothing() {
    let (_root, path) = claude_mem_dir();
    let conn = db::open_in_memory().unwrap();
    let source = read(&path).unwrap();
    let previewed = preview(&source, &conn).unwrap();
    assert_eq!(drawer_count(&conn), 0);
    assert_eq!(import(&source, &conn).unwrap(), previewed);
}

#[test]
fn reads_the_first_schema_with_plain_text_and_epoch_seconds() {
    let root = TempDir::new().unwrap();
    let path = root.path().join("claude-mem.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE observations (id INTEGER PRIMARY KEY, memory_session_id TEXT,
                 project TEXT, text TEXT, type TEXT, created_at TEXT, created_at_epoch INTEGER);
             CREATE TABLE session_summaries (id INTEGER PRIMARY KEY, memory_session_id TEXT,
                 project TEXT, request TEXT, investigated TEXT, learned TEXT, completed TEXT,
                 next_steps TEXT, notes TEXT, created_at TEXT, created_at_epoch INTEGER);
             INSERT INTO observations VALUES (1, 's1', '', 'Deploys need the staging gate.',
                 'discovery', 'not a date', 1772359200);",
        )
        .unwrap();
    let conn = db::open_in_memory().unwrap();
    let report = import(&read(&path).unwrap(), &conn).unwrap();
    assert_eq!(report.observations, 1);
    let (wing, content, filed_at): (String, String, String) = conn
        .query_row("SELECT wing, content, filed_at FROM drawers", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(wing, "general", "no project name to file under");
    assert!(content.contains("Deploys need the staging gate."));
    assert_eq!(filed_at, "2026-03-01T10:00:00.000000000+00:00");
}

fn palace(palace_dir: &Path, claude_mem: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_palace"))
        .args(args)
        .env("HOME", claude_mem)
        .env("PALACE_PALACE_PATH", palace_dir)
        .env("CLAUDE_MEM_DATA_DIR", claude_mem)
        .output()
        .unwrap()
}

#[test]
fn migrate_command_previews_then_imports() {
    let (source, _path) = claude_mem_dir();
    let home = TempDir::new().unwrap();
    let palace_dir = home.path().join("new-palace");

    let dry = palace(
        &palace_dir,
        source.path(),
        &["migrate", "--claude-mem", "--dry-run"],
    );
    let stdout = String::from_utf8_lossy(&dry.stdout).to_string();
    assert!(dry.status.success(), "{dry:?}");
    assert!(stdout.contains("Would import 3 observations and 1 session summary"));
    assert!(!palace_dir.exists(), "a preview creates no palace");

    let run = palace(&palace_dir, source.path(), &["migrate", "--claude-mem"]);
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(run.status.success(), "{run:?}");
    assert!(stdout.contains("Imported 3 observations and 1 session summary"));
}

#[test]
fn migrate_command_takes_a_path_together_with_the_claude_mem_flag() {
    let (source, _path) = claude_mem_dir();
    let elsewhere = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let palace_dir = home.path().join("new-palace");

    // HOME and CLAUDE_MEM_DATA_DIR point at an empty folder: only the path can find the data.
    let run = palace(
        &palace_dir,
        elsewhere.path(),
        &["migrate", "--claude-mem", source.path().to_str().unwrap()],
    );
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(run.status.success(), "{run:?}");
    assert!(stdout.contains("Imported 3 observations and 1 session summary"));

    let missing = palace(
        &palace_dir,
        source.path(),
        &[
            "migrate",
            "--claude-mem",
            elsewhere.path().to_str().unwrap(),
        ],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no claude-mem database found"));
}

#[test]
fn dry_run_is_refused_for_sources_it_cannot_preview() {
    let source = TempDir::new().unwrap();
    let source_db = source.path().join("palace.db");
    drop(db::open(&source_db).unwrap());
    let home = TempDir::new().unwrap();
    let palace_dir = home.path().join("new-palace");
    let out = palace(
        &palace_dir,
        source.path(),
        &["migrate", "--dry-run", source_db.to_str().unwrap()],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--dry-run"));
    assert!(!palace_dir.exists());
}
