//! Encryption at rest for apps that embed the crate (feature `encryption`).
//!
//! The whole palace file is encrypted with SQLCipher (AES-256 with an
//! HMAC-SHA512 on every page): memory text, embeddings, the keyword index, the
//! knowledge graph and the write-ahead log. A changed page is refused.
//!
//! The host app supplies the key. Palace never creates, stores or logs it, and
//! never falls back to an unencrypted file.
//!
//! ```rust,no_run
//! use palace::encryption::EncryptionKey;
//! use palace::palace::PalaceBuilder;
//!
//! # fn key_from_your_key_store() -> [u8; 32] { [0; 32] }
//! # fn main() -> anyhow::Result<()> {
//! let key = EncryptionKey::from_bytes(key_from_your_key_store());
//! let palace = PalaceBuilder::new().encryption_key(key).build()?;
//! # Ok(())
//! # }
//! ```
//!
//! # Building
//!
//! Set this in the `.cargo/config.toml` of the app, or the build fails:
//!
//! ```toml
//! [env]
//! LIBSQLITE3_FLAGS = "-DSQLCIPHER_CRYPTO_CUSTOM=aws_lc_sqlcipher_setup"
//! ```
//!
//! # What it does not protect
//!
//! - Memories the app has opened. Whatever the app lets an AI agent query, the
//!   agent can read.
//! - The key. Code running as the same user can read a key from an environment
//!   variable or a file, so keep it in a key store that code cannot use.
//! - Files other than the palace database: `config.json`, `identity.txt`,
//!   exports, and copies made before encryption was turned on.
//!
//! - Every trace of a deleted memory from someone who has the key. The SQLite
//!   inside SQLCipher can leave a copy of a few deleted words in the file.
//!   [`crate::db::purge_deleted_text`] rewrites the file without them.
//!
//! A lost key means lost memories.

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;
use zeroize::Zeroizing;

// Links the crypto provider that SQLCipher calls.
use aws_lc_sqlcipher as _;

/// A 256-bit key, wiped from memory when dropped.
///
/// Use 32 random bytes. To start from a passphrase, derive them first with a
/// password hash such as Argon2id.
#[derive(Clone)]
pub struct EncryptionKey(Zeroizing<[u8; 32]>);

impl EncryptionKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// The form SQLCipher uses as is, without deriving a key from it.
    fn literal(&self) -> Zeroizing<String> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        // Sized up front, so growing never leaves a copy behind.
        let mut literal = Zeroizing::new(String::with_capacity(67));
        literal.push_str("x'");
        for byte in self.0.iter() {
            literal.push(char::from(HEX[usize::from(byte >> 4)]));
            literal.push(char::from(HEX[usize::from(byte & 15)]));
        }
        literal.push('\'');
        literal
    }
}

impl std::fmt::Debug for EncryptionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EncryptionKey(hidden)")
    }
}

/// Open (or create) an encrypted palace. An unencrypted palace, or one with
/// another key, is refused.
pub fn open(db_path: &Path, key: &EncryptionKey) -> Result<Connection> {
    prepare_sqlcipher();
    crate::db::open_unlocked_by(db_path, |conn| unlock(conn, key))
}

/// SQLCipher sets itself up on the first connection, and a connection keyed on
/// another thread during that can fail.
fn prepare_sqlcipher() {
    static READY: Once = Once::new();
    READY.call_once(|| {
        // A failure here comes back when the palace itself is opened.
        let _ = Connection::open_in_memory();
    });
}

fn unlock(conn: &Connection, key: &EncryptionKey) -> Result<()> {
    // Plain SQLite ignores `PRAGMA key` and would write an unencrypted file.
    conn.query_row("PRAGMA cipher_version", [], |_| Ok(()))
        .context("this build has no SQLCipher, so the palace cannot be encrypted")?;
    let sql = Zeroizing::new(format!("PRAGMA key = \"{}\"", key.literal().as_str()));
    conn.execute_batch(&sql)
        .map_err(|_| anyhow::anyhow!("setting the encryption key failed"))
}

/// Copy a palace to a new file, changing how it is encrypted: from no key to a
/// key turns encryption on, from one key to another replaces the key, and from
/// a key to no key turns encryption off.
///
/// Writers wait while the copy runs, but anything they write to the old file
/// afterwards is not in the new one, so close the palace first. The old file is
/// left as it was. When turning encryption on, delete it, its `-wal` and `-shm`
/// files and any backups yourself; an SSD can keep traces of deleted files.
pub fn copy_palace(
    from: &Path,
    from_key: Option<&EncryptionKey>,
    to: &Path,
    to_key: Option<&EncryptionKey>,
) -> Result<()> {
    anyhow::ensure!(from.is_file(), "no palace at {}", from.display());
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating directory {}", parent.display()))?;
    }
    std::fs::File::create_new(to).with_context(|| format!("creating {}", to.display()))?;

    let copied = write_copy(from, from_key, to, to_key)
        .with_context(|| format!("copying palace {} to {}", from.display(), to.display()));
    if copied.is_err() {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let mut file = to.as_os_str().to_owned();
            file.push(suffix);
            // Usually only the first exists.
            let _ = std::fs::remove_file(PathBuf::from(file));
        }
    }
    copied
}

fn write_copy(
    from: &Path,
    from_key: Option<&EncryptionKey>,
    to: &Path,
    to_key: Option<&EncryptionKey>,
) -> Result<()> {
    let source = open_existing(from, from_key)?;
    let to_name = to.to_str().context("the new path is not valid UTF-8")?;
    // An empty key means an unencrypted file.
    let to_literal = to_key.map(EncryptionKey::literal).unwrap_or_default();
    source
        .execute(
            "ATTACH DATABASE ?1 AS copy KEY ?2",
            [to_name, to_literal.as_str()],
        )
        .context("opening the new file")?;
    source.execute_batch("PRAGMA foreign_keys=OFF; BEGIN IMMEDIATE")?;
    let expected = count_drawers(&source)?;
    source
        .query_row("SELECT sqlcipher_export('copy')", [], |_| Ok(()))
        .context("writing the new file")?;
    source.execute_batch("COMMIT; DETACH DATABASE copy")?;

    let copy = open_existing(to, to_key)?;
    let check: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    anyhow::ensure!(check == "ok", "the new file is damaged: {check}");
    anyhow::ensure!(
        count_drawers(&copy)? == expected,
        "the new file is missing memories"
    );
    Ok(())
}

fn open_existing(path: &Path, key: Option<&EncryptionKey>) -> Result<Connection> {
    prepare_sqlcipher();
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(Duration::from_millis(
        crate::config::PalaceConfig::new().busy_timeout_ms(),
    ))?;
    if let Some(key) = key {
        unlock(&conn, key)?;
    }
    Ok(conn)
}

fn count_drawers(conn: &Connection) -> Result<i64> {
    conn.query_row("SELECT count(*) FROM drawers", [], |row| row.get(0))
        .context("reading the palace; check its encryption key")
}
