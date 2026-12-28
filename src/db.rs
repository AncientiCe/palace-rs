//! Database layer: SQLite with WAL mode and schema migrations.
//!
//! Single palace.db file replaces both ChromaDB (drawers) and SQLite KG (triples).

use anyhow::{Context, Result};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// Open (or create) the palace SQLite database with WAL mode enabled.
///
/// Several palace processes share one file (an MCP server per client, hooks,
/// miners), so the connection waits for another writer instead of failing,
/// and opening an up-to-date palace takes no write lock at all.
pub fn open(db_path: &Path) -> Result<Connection> {
    open_unlocked_by(db_path, |_| Ok(()))
}

/// [`open`], calling `unlock` on the connection before anything reads the file.
pub(crate) fn open_unlocked_by(
    db_path: &Path,
    unlock: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Connection> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating palace directory {}", parent.display()))?;
    }

    let config = crate::config::PalaceConfig::new();
    let busy_timeout_ms = config.busy_timeout_ms();
    open_configured(
        db_path,
        Duration::from_millis(busy_timeout_ms),
        config.embedding_model().as_deref(),
        unlock,
    )
    .map_err(|err| {
        if is_busy(&err) {
            err.context(format!(
                "palace database {} is locked by another palace process (waited \
                 {busy_timeout_ms} ms); retry when it finishes, or raise PALACE_BUSY_TIMEOUT_MS",
                db_path.display()
            ))
        } else if has_code(&err, rusqlite::ErrorCode::NotADatabase) {
            err.context(format!(
                "cannot read {}: it needs its encryption key, the key is wrong, or the file is \
                 damaged",
                db_path.display()
            ))
        } else {
            err
        }
    })
}

fn open_configured(
    db_path: &Path,
    busy_timeout: Duration,
    wanted_model: Option<&str>,
    unlock: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .with_context(|| format!("opening database {}", db_path.display()))?;

    // Before any other statement, so the PRAGMAs and migrations wait too.
    conn.busy_timeout(busy_timeout)
        .context("setting busy timeout")?;
    unlock(&conn)?;
    switch_to_wal(&conn, busy_timeout)?;
    // secure_delete overwrites deleted text with zeros; without it SQLite only
    // marks the space as free and the text stays readable in the file.
    conn.execute_batch(
        "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;",
    )?;

    migrate(&conn)?;
    init_embedding_model(&conn, wanted_model)?;
    Ok(conn)
}

/// Turn on WAL mode. While another process does the same to a new file, SQLite
/// reports it as locked at once, without using the busy timeout, so wait here.
fn switch_to_wal(conn: &Connection, busy_timeout: Duration) -> Result<()> {
    let started = Instant::now();
    loop {
        match conn.execute_batch("PRAGMA journal_mode=WAL") {
            Err(err)
                if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && started.elapsed() < busy_timeout =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result.context("turning on WAL mode"),
        }
    }
}

/// Set once the database has been rewritten without old deleted text.
const META_DELETED_TEXT_PURGED: &str = "deleted_text_purged";

/// Empty the write-ahead log, which keeps earlier versions of changed pages,
/// deleted text included, for as long as any process has the palace open.
fn empty_log(conn: &Connection) -> Result<()> {
    let busy: i64 = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .context("emptying the write-ahead log")?;
    anyhow::ensure!(
        busy == 0,
        "another palace process is using the palace, so deleted text may still be in \
         palace.db-wal; close your agents and run `palace repair --mode deleted-text`"
    );
    Ok(())
}

/// Finish a delete or overwrite by clearing the old text from disk. The first
/// one in a palace also clears what releases before `secure_delete` left
/// behind. The change itself is already saved, so a busy palace is a warning,
/// not a failure: the next delete tries again.
pub fn clear_deleted_text(conn: &Connection) {
    let cleared = is_purged(conn).and_then(|purged| {
        if purged {
            empty_log(conn)
        } else {
            purge_deleted_text(conn)
        }
    });
    if let Err(e) = cleared {
        tracing::warn!(error = %e, "Palace: deleted text may still be readable in the palace files");
    }
}

/// Rewrite the database without the text that releases before `secure_delete`
/// left in its unused space.
pub fn purge_deleted_text(conn: &Connection) -> Result<()> {
    conn.execute_batch("VACUUM")
        .context("rewriting the palace database")?;
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')",
        [META_DELETED_TEXT_PURGED],
    )
    .context("recording the rewrite")?;
    empty_log(conn)
}

fn is_purged(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
        [META_DELETED_TEXT_PURGED],
        |row| row.get(0),
    )
    .context("reading palace metadata")
}

/// Whether SQLite gave up waiting for another connection's lock.
fn is_busy(err: &anyhow::Error) -> bool {
    has_code(err, rusqlite::ErrorCode::DatabaseBusy)
}

fn has_code(err: &anyhow::Error, code: rusqlite::ErrorCode) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code)
            == Some(code)
    })
}

/// Open an in-memory database for testing.
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    migrate(&conn)?;
    init_embedding_model(&conn, None)?;
    Ok(conn)
}

/// Record the palace's embedding model if it has none, point the embedder
/// at it, and warn when stored vectors do not fit it. A palace written by a
/// newer release with an unknown model keeps working on BM25.
fn init_embedding_model(conn: &Connection, wanted: Option<&str>) -> Result<()> {
    crate::embedding_migration::ensure_active_model(conn, wanted)?;
    if let Err(e) = crate::embedding_migration::sync_active_model(conn) {
        tracing::warn!(error = %e, "Palace: cannot use this palace's embedding model");
    }
    crate::embedding_migration::check_vector_dimensions(conn)
}

/// Run schema migrations — idempotent, safe to call on every startup.
fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        -- ── Metadata ─────────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        -- ── Drawers ──────────────────────────────────────────────────────────
        -- Replaces ChromaDB palace_drawers collection.
        -- embedding is a little-endian f32 byte array (384 floats = 1536 bytes).
        CREATE TABLE IF NOT EXISTS drawers (
            id          TEXT PRIMARY KEY,
            wing        TEXT NOT NULL,
            room        TEXT NOT NULL,
            content     TEXT NOT NULL,
            embedding   BLOB,
            source_file TEXT NOT NULL DEFAULT '',
            chunk_index INTEGER NOT NULL DEFAULT 0,
            added_by    TEXT NOT NULL DEFAULT 'palace',
            filed_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            importance  REAL NOT NULL DEFAULT 3.0,
            created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            entity_metadata TEXT NOT NULL DEFAULT '{}',
            hall        TEXT,
            normalize_version INTEGER NOT NULL DEFAULT 0,
            metadata    TEXT NOT NULL DEFAULT '{}',
            pref_embedding BLOB
        );
        CREATE INDEX IF NOT EXISTS idx_drawers_wing ON drawers(wing);
        CREATE INDEX IF NOT EXISTS idx_drawers_room ON drawers(room);
        CREATE INDEX IF NOT EXISTS idx_drawers_source ON drawers(source_file);

        -- ── Closets ──────────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS closets (
            id          TEXT PRIMARY KEY,
            wing        TEXT NOT NULL,
            room        TEXT NOT NULL,
            topic       TEXT NOT NULL,
            pointer_drawer_ids TEXT NOT NULL DEFAULT '[]',
            embedding   BLOB,
            created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_closets_wing_room ON closets(wing, room);
        CREATE INDEX IF NOT EXISTS idx_closets_topic ON closets(topic);

        -- ── Tunnels ──────────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS tunnels (
            id          TEXT PRIMARY KEY,
            wing_a      TEXT NOT NULL,
            room_a      TEXT NOT NULL,
            wing_b      TEXT NOT NULL,
            room_b      TEXT NOT NULL,
            kind        TEXT NOT NULL DEFAULT 'explicit',
            created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(wing_a, room_a, wing_b, room_b, kind)
        );
        CREATE INDEX IF NOT EXISTS idx_tunnels_a ON tunnels(wing_a, room_a);
        CREATE INDEX IF NOT EXISTS idx_tunnels_b ON tunnels(wing_b, room_b);

        -- ── Wings registry ───────────────────────────────────────────────────
        -- First-class declaration of wings (both repos and topics). Drawers keep
        -- their `wing` string; this table is the source of truth for what wings
        -- exist, their kind, and (for projects) their on-disk path + mined state.
        CREATE TABLE IF NOT EXISTS wings (
            name          TEXT PRIMARY KEY,
            kind          TEXT NOT NULL DEFAULT 'topic',
            description   TEXT NOT NULL DEFAULT '',
            project_path  TEXT,
            last_mined_at TEXT,
            created_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_wings_kind ON wings(kind);
        CREATE INDEX IF NOT EXISTS idx_wings_path ON wings(project_path);

        -- ── Mined files tracking ─────────────────────────────────────────────
        -- Content-hash checkpoint per mined source file, so `mine` can tell
        -- new/changed/unchanged apart on re-runs instead of skipping any file
        -- that already has drawers forever. Also the basis for pruning
        -- drawers of files that have since been deleted from disk.
        CREATE TABLE IF NOT EXISTS mined_files (
            source_file  TEXT PRIMARY KEY,
            wing         TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            mined_at     TEXT NOT NULL,
            chunk_count  INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_mined_files_wing ON mined_files(wing);

        -- ── BM25 index ───────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS bm25_terms (
            drawer_id   TEXT NOT NULL REFERENCES drawers(id) ON DELETE CASCADE,
            term        TEXT NOT NULL,
            tf          INTEGER NOT NULL,
            PRIMARY KEY(drawer_id, term)
        );
        CREATE INDEX IF NOT EXISTS idx_bm25_terms_term ON bm25_terms(term);

        CREATE TABLE IF NOT EXISTS bm25_doc_stats (
            drawer_id   TEXT PRIMARY KEY REFERENCES drawers(id) ON DELETE CASCADE,
            doc_len     INTEGER NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );

        -- ── KG Entities ───────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS entities (
            id          TEXT PRIMARY KEY,
            name        TEXT NOT NULL,
            type        TEXT NOT NULL DEFAULT 'unknown',
            properties  TEXT NOT NULL DEFAULT '{}',
            created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );

        -- ── KG Triples ────────────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS triples (
            id              TEXT PRIMARY KEY,
            subject         TEXT NOT NULL REFERENCES entities(id),
            predicate       TEXT NOT NULL,
            object          TEXT NOT NULL REFERENCES entities(id),
            valid_from      TEXT,
            valid_to        TEXT,
            confidence      REAL NOT NULL DEFAULT 1.0,
            source_closet   TEXT,
            source_file     TEXT,
            extracted_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        CREATE INDEX IF NOT EXISTS idx_triples_subject   ON triples(subject);
        CREATE INDEX IF NOT EXISTS idx_triples_object    ON triples(object);
        CREATE INDEX IF NOT EXISTS idx_triples_predicate ON triples(predicate);
        CREATE INDEX IF NOT EXISTS idx_triples_valid     ON triples(valid_from, valid_to);

        -- ── Usage telemetry ──────────────────────────────────────────────────
        CREATE TABLE IF NOT EXISTS usage_events (
            id               INTEGER PRIMARY KEY AUTOINCREMENT,
            ts               TEXT NOT NULL,
            session_id       TEXT NOT NULL,
            project          TEXT NOT NULL,
            tool             TEXT NOT NULL,
            wing             TEXT,
            room             TEXT,
            query_hash       TEXT,
            result_count     INTEGER NOT NULL DEFAULT 0,
            top_similarity   REAL,
            bytes_returned   INTEGER NOT NULL DEFAULT 0,
            est_tokens_saved INTEGER NOT NULL DEFAULT 0,
            duration_ms      INTEGER NOT NULL DEFAULT 0,
            outcome          TEXT NOT NULL,
            meta             TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX IF NOT EXISTS idx_usage_events_ts ON usage_events(ts);
        CREATE INDEX IF NOT EXISTS idx_usage_events_project_ts ON usage_events(project, ts);
        CREATE INDEX IF NOT EXISTS idx_usage_events_tool ON usage_events(tool);
        CREATE INDEX IF NOT EXISTS idx_usage_events_query_hash ON usage_events(query_hash);

        -- Per-agent-session activity recorded by the hooks (see hook_sessions.rs).
        CREATE TABLE IF NOT EXISTS hook_sessions (
            session_id  TEXT PRIMARY KEY,
            cwd         TEXT NOT NULL DEFAULT '',
            prompts     INTEGER NOT NULL DEFAULT 0,
            tool_calls  INTEGER NOT NULL DEFAULT 0,
            palace_used INTEGER NOT NULL DEFAULT 0,
            saved       INTEGER NOT NULL DEFAULT 0,
            updated_at  TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_hook_sessions_updated ON hook_sessions(updated_at);

        CREATE TABLE IF NOT EXISTS gain_feedback (
            query_id   TEXT NOT NULL,
            drawer_id  TEXT NOT NULL,
            verdict    TEXT NOT NULL,
            source     TEXT NOT NULL,
            note       TEXT,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY(query_id, drawer_id, source)
        );
        CREATE INDEX IF NOT EXISTS idx_gain_feedback_query ON gain_feedback(query_id);
        CREATE INDEX IF NOT EXISTS idx_gain_feedback_drawer ON gain_feedback(drawer_id);

        -- ── Embedding vectors of non-active models ──────────────────────────
        -- The hot columns (drawers.embedding, drawers.pref_embedding,
        -- closets.embedding) hold the active model's vectors. This table holds
        -- a migration target's vectors while they are built and the previous
        -- model's after cutover (see embedding_migration.rs). owner_kind is
        -- 'drawer', 'pref' or 'closet'.
        CREATE TABLE IF NOT EXISTS embedding_vectors (
            owner_kind TEXT NOT NULL,
            owner_id   TEXT NOT NULL,
            model      TEXT NOT NULL,
            vec        BLOB NOT NULL,
            PRIMARY KEY (owner_kind, owner_id, model)
        );
        CREATE INDEX IF NOT EXISTS idx_embedding_vectors_model
            ON embedding_vectors(model, owner_kind);
        CREATE TRIGGER IF NOT EXISTS trg_drawers_delete_vectors
        AFTER DELETE ON drawers BEGIN
            DELETE FROM embedding_vectors
            WHERE owner_kind IN ('drawer', 'pref') AND owner_id = OLD.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_drawers_content_vectors
        AFTER UPDATE OF content ON drawers WHEN NEW.content IS NOT OLD.content BEGIN
            DELETE FROM embedding_vectors
            WHERE owner_kind IN ('drawer', 'pref') AND owner_id = NEW.id;
        END;
        -- Re-tagging can change a preference span without touching content.
        CREATE TRIGGER IF NOT EXISTS trg_drawers_metadata_pref_vectors
        AFTER UPDATE OF metadata ON drawers WHEN NEW.metadata IS NOT OLD.metadata BEGIN
            DELETE FROM embedding_vectors WHERE owner_kind = 'pref' AND owner_id = NEW.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_closets_delete_vectors
        AFTER DELETE ON closets BEGIN
            DELETE FROM embedding_vectors WHERE owner_kind = 'closet' AND owner_id = OLD.id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_closets_topic_vectors
        AFTER UPDATE OF topic ON closets WHEN NEW.topic IS NOT OLD.topic BEGIN
            DELETE FROM embedding_vectors WHERE owner_kind = 'closet' AND owner_id = NEW.id;
        END;
        "#,
    )
    .context("running schema migrations")?;

    add_column_if_missing(conn, "drawers", "created_at", "TEXT NOT NULL DEFAULT ''")?;
    add_column_if_missing(
        conn,
        "drawers",
        "entity_metadata",
        "TEXT NOT NULL DEFAULT '{}'",
    )?;
    add_column_if_missing(conn, "drawers", "hall", "TEXT")?;
    add_column_if_missing(
        conn,
        "drawers",
        "normalize_version",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    add_column_if_missing(conn, "drawers", "metadata", "TEXT NOT NULL DEFAULT '{}'")?;
    add_column_if_missing(conn, "drawers", "pref_embedding", "BLOB")?;

    conn.execute_batch(
        r#"
        CREATE INDEX IF NOT EXISTS idx_drawers_created_at ON drawers(created_at);
        CREATE INDEX IF NOT EXISTS idx_drawers_hall ON drawers(hall);
        "#,
    )
    .context("creating phase one drawer indexes")?;

    // Fail open: a busy or locked palace must not stop it from opening. Both
    // steps are idempotent and leave their work undone, so the next open
    // retries.
    if let Err(err) = crate::migrate::backfill_wings_registry(conn) {
        tracing::warn!(error = %err, "palace: could not backfill the wings registry");
    }
    if let Err(err) = retag_preferences_if_stale(conn) {
        tracing::warn!(error = %err, "palace: could not re-tag preference drawers");
    }
    if let Err(err) = record_schema_version(conn) {
        tracing::warn!(error = %err, "palace: could not record the schema version");
    }
    Ok(())
}

/// Record the schema version, writing only when it is missing or different so
/// an up-to-date palace opens without the write lock.
fn record_schema_version(conn: &Connection) -> Result<()> {
    const KEY: &str = "schema_version";
    const VERSION: &str = "1";
    let current: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![KEY],
            |row| row.get(0),
        )
        .optional()?;
    if current.as_deref() == Some(VERSION) {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, VERSION],
    )
    .context("recording schema version")?;
    Ok(())
}

/// Re-tag drawers once whenever the preference-tagging rules change.
fn retag_preferences_if_stale(conn: &Connection) -> Result<()> {
    const KEY: &str = "preference_tagging_version";
    let current: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![KEY],
            |row| row.get(0),
        )
        .optional()?;
    if current.as_deref() == Some(crate::store::PREFERENCE_TAGGING_VERSION) {
        return Ok(());
    }
    // IMMEDIATE: take the write lock up front, where the busy timeout applies.
    // A deferred transaction that reads first cannot wait for a writer.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    crate::store::refresh_preference_tags(&tx, false).context("re-tagging preference drawers")?;
    tx.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, crate::store::PREFERENCE_TAGGING_VERSION],
    )
    .context("recording preference tagging version")?;
    tx.commit()?;
    Ok(())
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .with_context(|| format!("reading columns for {table}"))?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if columns.iter().any(|existing| existing == column) {
        return Ok(());
    }

    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
        [],
    )
    .with_context(|| format!("adding {table}.{column}"))?;
    Ok(())
}
