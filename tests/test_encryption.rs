//! Encryption at rest, as a host app uses it: through the library, with a key
//! the app supplies.
#![cfg(feature = "encryption")]

use palace::config::PalaceConfig;
use palace::encryption::{self, EncryptionKey};
use palace::palace::{Palace, PalaceBuilder};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::thread;
use tempfile::TempDir;

const SECRET: &str = "Patient Okonkwo is allergic to penicillin";
/// One word of the secret, as the keyword index stores it.
const SECRET_WORD: &str = "okonkwo";

fn key(byte: u8) -> EncryptionKey {
    EncryptionKey::from_bytes([byte; 32])
}

fn open_palace(dir: &Path, key: Option<EncryptionKey>) -> anyhow::Result<Palace> {
    let builder = PalaceBuilder::new().config(PalaceConfig::with_config_dir(Some(dir)));
    match key {
        Some(key) => builder.encryption_key(key).build(),
        None => builder.build(),
    }
}

fn db_path(dir: &Path) -> PathBuf {
    PalaceConfig::with_config_dir(Some(dir)).palace_db_path()
}

fn remember_secret(palace: &Palace) {
    palace
        .add_memory("ward", "allergies", SECRET, "chart.md", 4.0)
        .unwrap();
}

fn finds_secret(palace: &Palace) -> bool {
    palace
        .search("What is Okonkwo allergic to?", 3)
        .unwrap()
        .iter()
        .any(|hit| hit.text == SECRET)
}

/// Every file in the palace folder that shows the secret, or that is a plain
/// SQLite database.
fn readable_files(db: &Path) -> Vec<PathBuf> {
    let folder = db.parent().unwrap();
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let bytes = std::fs::read(path).unwrap();
            let text = String::from_utf8_lossy(&bytes).to_lowercase();
            bytes.starts_with(b"SQLite format 3\0") || text.contains(SECRET_WORD)
        })
        .collect()
}

#[test]
fn an_encrypted_palace_works_and_leaves_nothing_readable_on_disk() {
    let tmp = TempDir::new().unwrap();
    let palace = open_palace(tmp.path(), Some(key(7))).unwrap();
    remember_secret(&palace);

    assert!(finds_secret(&palace));
    let db = db_path(tmp.path());
    let log = db.with_file_name("palace.db-wal");
    assert!(std::fs::metadata(&log).unwrap().len() > 0, "log is in use");
    assert_eq!(readable_files(&db), Vec::<PathBuf>::new(), "while open");

    drop(palace);
    assert_eq!(readable_files(&db), Vec::<PathBuf>::new(), "after closing");
    assert!(finds_secret(
        &open_palace(tmp.path(), Some(key(7))).unwrap()
    ));
}

#[test]
fn the_wrong_key_or_no_key_is_refused_and_changes_nothing() {
    let tmp = TempDir::new().unwrap();
    remember_secret(&open_palace(tmp.path(), Some(key(7))).unwrap());
    let before = std::fs::read(db_path(tmp.path())).unwrap();

    for wrong in [Some(key(8)), None] {
        let err = open_palace(tmp.path(), wrong).err().expect("refused");
        assert!(
            format!("{err:#}").contains("encryption key"),
            "unhelpful error: {err:#}"
        );
    }

    assert_eq!(std::fs::read(db_path(tmp.path())).unwrap(), before);
}

#[test]
fn a_key_for_an_unencrypted_palace_is_refused() {
    let tmp = TempDir::new().unwrap();
    remember_secret(&open_palace(tmp.path(), None).unwrap());

    assert!(open_palace(tmp.path(), Some(key(7))).is_err());
    assert!(finds_secret(&open_palace(tmp.path(), None).unwrap()));
}

#[test]
fn a_changed_file_is_refused() {
    let tmp = TempDir::new().unwrap();
    remember_secret(&open_palace(tmp.path(), Some(key(7))).unwrap());
    let db = db_path(tmp.path());
    let mut bytes = std::fs::read(&db).unwrap();
    bytes[2000] ^= 1;
    std::fs::write(&db, bytes).unwrap();

    assert!(open_palace(tmp.path(), Some(key(7))).is_err());
}

#[test]
fn copying_turns_encryption_on_changes_the_key_and_turns_it_off() {
    let steps = [None, Some(7), Some(8), None];
    let dirs: Vec<TempDir> = steps.iter().map(|_| TempDir::new().unwrap()).collect();
    remember_secret(&open_palace(dirs[0].path(), None).unwrap());

    for i in 1..steps.len() {
        let (from, to) = (db_path(dirs[i - 1].path()), db_path(dirs[i].path()));
        let (old, new) = (steps[i - 1].map(key), steps[i].map(key));
        encryption::copy_palace(&from, old.as_ref(), &to, new.as_ref()).unwrap();

        assert_eq!(readable_files(&to).is_empty(), steps[i].is_some());
        let copy = open_palace(dirs[i].path(), steps[i].map(key)).unwrap();
        assert_eq!(copy.drawer_count().unwrap(), 1);
        assert!(finds_secret(&copy));
    }
    assert!(finds_secret(&open_palace(dirs[0].path(), None).unwrap()));
}

#[test]
fn a_copy_includes_what_another_connection_has_not_moved_out_of_the_log() {
    let (from, to) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let still_open = open_palace(from.path(), None).unwrap();
    remember_secret(&still_open);

    encryption::copy_palace(
        &db_path(from.path()),
        None,
        &db_path(to.path()),
        Some(&key(7)),
    )
    .unwrap();

    assert!(finds_secret(&open_palace(to.path(), Some(key(7))).unwrap()));
}

#[test]
fn a_copy_never_overwrites_a_file_or_leaves_a_failed_one_behind() {
    let (from, to) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    remember_secret(&open_palace(from.path(), Some(key(7))).unwrap());
    let (source, target) = (db_path(from.path()), db_path(to.path()));

    assert!(encryption::copy_palace(&source, Some(&key(8)), &target, None).is_err());
    assert!(!target.exists(), "wrong key must not leave a file");

    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, "mine").unwrap();
    assert!(encryption::copy_palace(&source, Some(&key(7)), &target, None).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"mine");

    let missing = from.path().join("missing.db");
    let other = to.path().join("other.db");
    assert!(encryption::copy_palace(&missing, None, &other, Some(&key(7))).is_err());
    assert!(!missing.exists() && !other.exists());
}

#[test]
fn several_connections_can_use_an_encrypted_palace_at_once() {
    let tmp = TempDir::new().unwrap();
    let path = db_path(tmp.path());
    drop(encryption::open(&path, &key(7)).unwrap());
    let start = Arc::new(Barrier::new(6));
    let writers: Vec<_> = (0..6)
        .map(|n| {
            let (path, start) = (path.clone(), Arc::clone(&start));
            thread::spawn(move || {
                start.wait();
                let conn = encryption::open(&path, &key(7)).unwrap();
                for i in 0..20 {
                    let text = format!("note {i} from writer {n}");
                    let source = format!("{n}.md");
                    palace::store::add_drawer(&conn, "w", "r", &text, None, &source, i, "t", 3.0)
                        .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }

    let conn = encryption::open(&path, &key(7)).unwrap();
    assert_eq!(palace::store::count_drawers(&conn).unwrap(), 120);
}

#[test]
fn a_key_is_never_printed() {
    let shown = format!("{:?}", EncryptionKey::from_bytes([171; 32]));
    assert!(!shown.contains("171") && !shown.to_lowercase().contains("ab"));
}
