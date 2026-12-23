//! `palace status | head` closes stdout while palace is still printing. These
//! tests run the real binary with a pipe whose reader is already gone.

use palace::db;
use rusqlite::Connection;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Run palace with nobody reading its stdout.
fn run_unread(palace_dir: &Path, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_palace"))
        .args(args)
        .env("HOME", palace_dir)
        .env("PALACE_PALACE_PATH", palace_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    child.wait_with_output().unwrap()
}

#[test]
fn status_ends_quietly_when_the_reader_is_gone() {
    let tmp = TempDir::new().unwrap();
    drop(db::open(&tmp.path().join("palace.db")).unwrap());
    let output = run_unread(tmp.path(), &["status"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(output.status.success(), "stderr: {stderr}");
}

#[test]
fn a_command_that_writes_still_finishes_its_work() {
    let tmp = TempDir::new().unwrap();
    let source_db = tmp.path().join("old.db");
    let source = db::open(&source_db).unwrap();
    source
        .execute(
            "INSERT INTO drawers (id, wing, room, content) VALUES ('d1', 'w', 'r', 'kept')",
            [],
        )
        .unwrap();
    drop(source);
    let palace_dir = tmp.path().join("palace");
    std::fs::create_dir(&palace_dir).unwrap();
    let export = tmp.path().join("export.json");
    let conn = Connection::open(&source_db).unwrap();
    let doc = palace::export::export_drawers(&conn).unwrap();
    std::fs::write(&export, serde_json::to_string(&doc).unwrap()).unwrap();

    let output = run_unread(&palace_dir, &["import", export.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let drawers: i64 = db::open(&palace_dir.join("palace.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM drawers", [], |row| row.get(0))
        .unwrap();
    assert_eq!(drawers, 1);
}
