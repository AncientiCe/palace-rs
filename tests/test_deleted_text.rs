//! Text the user deletes must not stay readable in the palace files. These
//! tests run the real binary and read the raw bytes of `palace.db` and its
//! write-ahead log, because search alone can't show what is left on disk.

use palace::config::PalaceConfig;
use palace::mcp_server::dispatch_tool;
use palace::{db, store};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use tempfile::TempDir;

const SECRET: &str = "zqxjvwkanary";

/// Ordinary memories, different enough that Palace doesn't merge them.
const NOTES: [&str; 12] = [
    "The garden shed needs paint before winter.",
    "Invoices go to the accountant every quarter.",
    "Our dentist moved to the station square.",
    "The bicycle takes 28 inch tyres.",
    "Grandmother's bread recipe uses rye flour.",
    "The router restarts at four in the morning.",
    "Swimming lessons are on Thursday.",
    "The passport expires in 2031.",
    "Mountain huts must be booked in spring.",
    "The piano was tuned by a man from Graz.",
    "Our cat only eats fish.",
    "The library closes early on Saturday.",
];

fn palace(palace_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_palace"));
    command.env("PALACE_PALACE_PATH", palace_dir);
    command
}

fn run(palace_dir: &Path, args: &[&str]) -> Output {
    let output = palace(palace_dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// A `palace mcp` server that stays open, as it does under a real client.
struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn start(palace_dir: &Path) -> Self {
        let mut child = palace(palace_dir)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}});
        writeln!(self.stdin, "{request}").unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "server quit");
            let response: Value = serde_json::from_str(&line).unwrap();
            if response["id"] == 1 {
                let text = response["result"]["content"][0]["text"].as_str().unwrap();
                return serde_json::from_str(text).unwrap();
            }
        }
    }

    fn remember(&mut self, text: &str) -> String {
        let filed = self.call(
            "palace_remember",
            json!({"text": text, "wing": "home", "room": "notes"}),
        );
        filed["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{filed}"))
            .to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The raw bytes of the database file and its log, in lower case because the
/// keyword index stores lower-case words.
fn palace_bytes(palace_dir: &Path) -> Vec<u8> {
    ["palace.db", "palace.db-wal"]
        .iter()
        .filter_map(|name| std::fs::read(palace_dir.join(name)).ok())
        .flatten()
        .map(|byte| byte.to_ascii_lowercase())
        .collect()
}

/// Every place the secret appears, with the five bytes that follow it.
fn secrets_on_disk(palace_dir: &Path) -> Vec<String> {
    palace_bytes(palace_dir)
        .windows(SECRET.len() + 5)
        .filter(|window| window.starts_with(SECRET.as_bytes()))
        .map(|window| String::from_utf8_lossy(window).into_owned())
        .collect()
}

fn copies_on_disk(palace_dir: &Path) -> usize {
    secrets_on_disk(palace_dir).len()
}

/// One short memory and one that spills over several database pages, both
/// holding the secret, among ordinary notes.
fn remember_secrets(server: &mut Server) -> [String; 2] {
    let (before, after) = NOTES.split_at(NOTES.len() / 2);
    for note in before {
        server.remember(note);
    }
    let short = server.remember(&format!("The vault passphrase is {SECRET}."));
    let filler = "The long letter goes on about the house and the garden. ".repeat(200);
    let long = server.remember(&format!("{filler} It ends with {SECRET}."));
    for note in after {
        server.remember(note);
    }
    [short, long]
}

#[test]
fn a_deleted_memory_is_unreadable_while_the_server_still_runs() {
    for (tool, id_argument) in [
        ("palace_forget", "id"),
        ("palace_delete_drawer", "drawer_id"),
    ] {
        let tmp = TempDir::new().unwrap();
        let mut server = Server::start(tmp.path());
        let ids = remember_secrets(&mut server);
        assert_ne!(copies_on_disk(tmp.path()), 0);

        for id in ids {
            let deleted = server.call(tool, json!({ id_argument: id }));
            assert_eq!(deleted["success"], true, "{tool}: {deleted}");
        }

        assert_eq!(copies_on_disk(tmp.path()), 0, "{tool} left text behind");
        assert_eq!(
            server.call("palace_status", json!({}))["total_drawers"],
            NOTES.len(),
            "{tool} must keep every other memory"
        );
    }
}

/// SQLite moves rows between pages as a table changes. Some versions leave the
/// old copy behind even with `secure_delete` (3.50 does, the bundled 3.55 does
/// not), mostly in the keyword index. This palace holds thousands of distinct
/// words and loses some of its memories along the way.
#[test]
fn no_word_of_a_deleted_memory_survives_in_a_large_palace() {
    let tmp = TempDir::new().unwrap();
    let conn = db::open(&tmp.path().join("palace.db")).unwrap();
    let mut kept = Vec::new();
    let mut deleted = Vec::new();
    for n in 0..600 {
        let words: Vec<_> = (0..30)
            .map(|word| format!("{SECRET}{:05}", n * 30 + word))
            .collect();
        let source = format!("source-{n}");
        let text = words.join(" ");
        let (_, id) =
            store::add_drawer(&conn, "home", "notes", &text, None, &source, 0, "test", 3.0)
                .unwrap();
        kept.push((id, words));
        if n % 2 == 0 {
            let (id, words) = kept.swap_remove(n * 31 % kept.len());
            store::delete_drawer(&conn, &id).unwrap();
            deleted.extend(words);
        }
    }

    let (id, words) = kept.swap_remove(0);
    let forgotten = dispatch_tool(
        &conn,
        &PalaceConfig::new(),
        "palace_forget",
        &json!({ "id": id }),
    );
    assert_eq!(forgotten["success"], true, "{forgotten}");
    deleted.extend(words);

    // SQLCipher still has SQLite 3.54, where only a rewrite clears old copies.
    #[cfg(feature = "encryption")]
    db::purge_deleted_text(&conn).unwrap();

    let on_disk: HashSet<String> = secrets_on_disk(tmp.path()).into_iter().collect();
    deleted.retain(|word| on_disk.contains(word));
    assert!(deleted.is_empty(), "still readable: {deleted:?}");
    assert!(kept
        .iter()
        .flat_map(|(_, words)| words)
        .all(|word| on_disk.contains(word)));
}

#[test]
fn the_old_text_of_an_updated_memory_is_unreadable() {
    let tmp = TempDir::new().unwrap();
    let mut server = Server::start(tmp.path());

    for id in remember_secrets(&mut server) {
        let updated = server.call(
            "palace_update_drawer",
            json!({"drawer_id": id, "content": "The passphrase moved to the safe."}),
        );
        assert_eq!(updated["success"], true, "{updated}");
    }

    assert_eq!(copies_on_disk(tmp.path()), 0);
}

#[test]
fn pruned_memories_are_unreadable_while_a_server_runs() {
    for through_server in [true, false] {
        let tmp = TempDir::new().unwrap();
        let mut server = Server::start(tmp.path());
        for id in remember_secrets(&mut server) {
            db::open(&tmp.path().join("palace.db"))
                .unwrap()
                .execute(
                    "UPDATE drawers SET filed_at = '2020-01-01T00:00:00Z' WHERE id = ?1",
                    [id],
                )
                .unwrap();
        }

        if through_server {
            let pruned = server.call("palace_prune", json!({"older_than_days": 30}));
            assert_eq!(pruned["pruned"], 2, "{pruned}");
        } else {
            run(tmp.path(), &["prune", "--older-than-days", "30"]);
        }

        assert_eq!(copies_on_disk(tmp.path()), 0, "server: {through_server}");
    }
}

/// Delete like the releases before `secure_delete`, which left the text behind.
fn delete_like_an_older_release(palace_dir: &Path, ids: &[String]) {
    let conn = Connection::open(palace_dir.join("palace.db")).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=OFF;")
        .unwrap();
    for id in ids {
        conn.execute("DELETE FROM drawers WHERE id = ?1", [id])
            .unwrap();
    }
}

#[test]
fn the_first_delete_after_an_upgrade_clears_older_leftovers() {
    let tmp = TempDir::new().unwrap();
    let mut server = Server::start(tmp.path());
    let ids = remember_secrets(&mut server);
    delete_like_an_older_release(tmp.path(), &ids);
    assert_ne!(copies_on_disk(tmp.path()), 0);

    let other = server.remember("The tent pegs are in the blue box.");
    let deleted = server.call("palace_forget", json!({ "id": other }));

    assert_eq!(deleted["success"], true, "{deleted}");
    assert_eq!(copies_on_disk(tmp.path()), 0);
}

#[test]
fn repair_clears_text_deleted_by_an_older_release() {
    let tmp = TempDir::new().unwrap();
    let mut server = Server::start(tmp.path());
    let ids = remember_secrets(&mut server);
    delete_like_an_older_release(tmp.path(), &ids);
    assert_ne!(copies_on_disk(tmp.path()), 0);

    run(tmp.path(), &["repair", "--mode", "deleted-text"]);

    assert_eq!(copies_on_disk(tmp.path()), 0);
    let status = server.call("palace_status", json!({}));
    assert_eq!(status["total_drawers"], NOTES.len());
}

#[test]
fn repair_says_so_when_a_reader_keeps_old_text_in_the_log() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("palace.db");
    drop(db::open(&db_path).unwrap());
    let reader = Connection::open(&db_path).unwrap();
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM drawers;")
        .unwrap();

    let output = palace(tmp.path())
        .args(["repair", "--mode", "deleted-text"])
        .env("PALACE_BUSY_TIMEOUT_MS", "200")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("another palace process"),
        "stderr: {stderr}"
    );
}
