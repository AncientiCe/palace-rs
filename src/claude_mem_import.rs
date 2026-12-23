//! Import a claude-mem database into a palace.
//!
//! claude-mem has a model write observations and session summaries about each
//! session and keeps them in `claude-mem.db`. Both are read directly here, so
//! claude-mem does not need to be installed or running, and its database is
//! opened read-only.
//!
//! What arrives is a model's account of a session, not what was said, so every
//! entry is filed in its own room, cites a `claude-mem/ai-summary/` source and
//! is never tagged as a preference the user stated. User prompts are counted
//! but not copied: the transcripts hold them along with the replies.
//!
//! The import is idempotent. An entry's ID comes from its session and content,
//! so it stays the same after a wing rename, and two machines' databases don't
//! collide on row numbers.

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DATABASE_FILE: &str = "claude-mem.db";

/// The room every imported entry is filed in.
pub const ROOM: &str = "claude_mem_summaries";

/// How every imported entry's `source_file` starts.
pub const SOURCE_PREFIX: &str = "claude-mem/ai-summary/";

/// Below the default of 3, so a long history doesn't crowd out memories that
/// were filed on purpose.
const IMPORTANCE: f64 = 2.0;

/// Entries embedded and written per transaction.
const IMPORT_BATCH: usize = 64;

/// Epoch values below this are seconds; claude-mem has stored both units.
const MILLIS_EPOCH_FLOOR: i64 = 100_000_000_000;

/// Columns of `observations` the import uses. Older databases lack some.
const OBSERVATION_COLUMNS: &[&str] = &[
    "id",
    "memory_session_id",
    "project",
    "merged_into_project",
    "created_at",
    "created_at_epoch",
    "type",
    "title",
    "subtitle",
    "text",
    "narrative",
    "facts",
    "concepts",
    "files_read",
    "files_modified",
    "generated_by_model",
    "branch",
    "commit_sha",
];

/// Columns of `session_summaries` the import uses.
const SUMMARY_COLUMNS: &[&str] = &[
    "id",
    "memory_session_id",
    "project",
    "merged_into_project",
    "created_at",
    "created_at_epoch",
    "request",
    "investigated",
    "learned",
    "completed",
    "next_steps",
    "notes",
    "files_read",
    "files_edited",
    "branch",
    "commit_sha",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Observation,
    SessionSummary,
}

impl Kind {
    fn slug(self) -> &'static str {
        match self {
            Self::Observation => "observation",
            Self::SessionSummary => "session-summary",
        }
    }
}

/// One claude-mem entry, ready to file.
#[derive(Debug, Clone)]
struct Entry {
    kind: Kind,
    id: String,
    project: String,
    content: String,
    source_file: String,
    filed_at: Option<String>,
    metadata: Value,
}

/// What a claude-mem database holds.
#[derive(Debug, Clone)]
pub struct ClaudeMemData {
    entries: Vec<Entry>,
    empty: usize,
    prompts: usize,
}

/// What an import added, or what a preview says it would add.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClaudeMemReport {
    pub observations: usize,
    pub session_summaries: usize,
    pub already_present: usize,
    /// Entries with no text to file.
    pub empty: usize,
    pub prompts_left_out: usize,
    /// New entries per wing.
    pub wings: BTreeMap<String, usize>,
}

/// The claude-mem database at `path`: its data directory, or a database file
/// such as a backup. `None` when it isn't one.
pub fn find_database(path: &Path) -> Option<PathBuf> {
    let file = if path.is_dir() {
        path.join(DATABASE_FILE)
    } else {
        path.to_path_buf()
    };
    if !file.is_file() {
        return None;
    }
    let conn = open_read_only(&file).ok()?;
    let has_tables = ["observations", "session_summaries"]
        .iter()
        .all(|table| columns(&conn, table).is_ok_and(|names| names.contains("memory_session_id")));
    has_tables.then_some(file)
}

/// Read every observation and session summary from a claude-mem database.
pub fn read(path: &Path) -> Result<ClaudeMemData> {
    let conn = open_read_only(path)?;
    let mut data = ClaudeMemData {
        entries: Vec::new(),
        empty: 0,
        prompts: 0,
    };
    for (kind, table, wanted) in [
        (Kind::Observation, "observations", OBSERVATION_COLUMNS),
        (Kind::SessionSummary, "session_summaries", SUMMARY_COLUMNS),
    ] {
        for row in read_rows(&conn, table, wanted)? {
            match entry(kind, &row) {
                Some(entry) => data.entries.push(entry),
                None => data.empty += 1,
            }
        }
    }
    if !columns(&conn, "user_prompts")?.is_empty() {
        let prompts: i64 = conn
            .query_row("SELECT COUNT(*) FROM user_prompts", [], |row| row.get(0))
            .context("counting claude-mem prompts")?;
        data.prompts = usize::try_from(prompts).unwrap_or(0);
    }
    Ok(data)
}

/// Report what [`import`] would add to `dest`, without writing.
pub fn preview(data: &ClaudeMemData, dest: &Connection) -> Result<ClaudeMemReport> {
    Ok(plan(data, dest)?.1)
}

/// File every entry `dest` doesn't have yet.
pub fn import(data: &ClaudeMemData, dest: &Connection) -> Result<ClaudeMemReport> {
    let (new, report) = plan(data, dest)?;
    for batch in new.chunks(IMPORT_BATCH) {
        let texts: Vec<&str> = batch.iter().map(|(_, e)| e.content.as_str()).collect();
        let embeddings = crate::embedder::embed_documents(&texts).unwrap_or_else(|error| {
            tracing::warn!(%error, "Palace: importing without vectors; run `palace upgrade-embeddings`");
            Vec::new()
        });
        crate::store::with_write_batch(dest, |conn| {
            for (index, (wing, entry)) in batch.iter().enumerate() {
                crate::store::add_drawer_with_id(
                    conn,
                    &entry.id,
                    wing,
                    ROOM,
                    &entry.content,
                    embeddings.get(index).map(Vec::as_slice),
                    &entry.source_file,
                    "claude-mem",
                    Some(&entry.metadata),
                )
                .with_context(|| format!("importing {}", entry.source_file))?;
                conn.execute(
                    "UPDATE drawers
                     SET importance = ?2,
                         filed_at = COALESCE(?3, filed_at),
                         created_at = COALESCE(?3, created_at)
                     WHERE id = ?1",
                    rusqlite::params![entry.id, IMPORTANCE, entry.filed_at],
                )
                .context("restoring the entry's date")?;
            }
            Ok(())
        })?;
    }
    crate::migrate::backfill_wings_registry(dest)?;
    Ok(report)
}

/// The entries `dest` lacks with the wing each belongs in, and the report.
fn plan<'a>(
    data: &'a ClaudeMemData,
    dest: &Connection,
) -> Result<(Vec<(String, &'a Entry)>, ClaudeMemReport)> {
    let mut report = ClaudeMemReport {
        empty: data.empty,
        prompts_left_out: data.prompts,
        ..ClaudeMemReport::default()
    };
    let mut exists = dest
        .prepare("SELECT 1 FROM drawers WHERE id = ?1")
        .context("looking up imported entries")?;
    let mut seen = HashSet::new();
    let mut wings: BTreeMap<&str, String> = BTreeMap::new();
    let mut new = Vec::new();
    for entry in &data.entries {
        if !seen.insert(entry.id.as_str()) || exists.exists([&entry.id])? {
            report.already_present += 1;
            continue;
        }
        let wing = match wings.get(entry.project.as_str()) {
            Some(wing) => wing.clone(),
            None => {
                let wing = wing_for(dest, &entry.project)?;
                wings.insert(&entry.project, wing.clone());
                wing
            }
        };
        match entry.kind {
            Kind::Observation => report.observations += 1,
            Kind::SessionSummary => report.session_summaries += 1,
        }
        *report.wings.entry(wing.clone()).or_default() += 1;
        new.push((wing, entry));
    }
    Ok((new, report))
}

/// The wing for a claude-mem project, or `general` when its name has no
/// letters or digits a wing name can use.
fn wing_for(dest: &Connection, project: &str) -> Result<String> {
    if crate::config::normalize_wing_name(project).is_empty() {
        return Ok("general".to_string());
    }
    crate::wings::resolve_wing(dest, project)
}

fn open_read_only(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("opening {}", path.display()))?;
    // claude-mem may be running and writing.
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

/// The column names of `table`; empty when it doesn't exist.
fn columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = stmt
        .query_map([table], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()
        .with_context(|| format!("reading the columns of {table}"))?;
    Ok(names)
}

/// One row as column name to text, holding only values that aren't blank.
type Row = BTreeMap<&'static str, String>;

fn read_rows(conn: &Connection, table: &str, wanted: &[&'static str]) -> Result<Vec<Row>> {
    let present = columns(conn, table)?;
    let wanted: Vec<&'static str> = wanted
        .iter()
        .copied()
        .filter(|name| present.contains(*name))
        .collect();
    let select = wanted
        .iter()
        .map(|name| format!("CAST({name} AS TEXT)"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn
        .prepare(&format!("SELECT {select} FROM {table} ORDER BY id"))
        .with_context(|| format!("reading claude-mem {table}"))?;
    let rows = stmt
        .query_map([], |row| {
            let mut values = Row::new();
            for (index, name) in wanted.iter().enumerate() {
                if let Some(text) = row.get::<_, Option<String>>(index)? {
                    let text = text.trim();
                    if !text.is_empty() {
                        values.insert(name, text.to_string());
                    }
                }
            }
            Ok(values)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .with_context(|| format!("reading claude-mem {table}"))?;
    Ok(rows)
}

fn entry(kind: Kind, row: &Row) -> Option<Entry> {
    let content = match kind {
        Kind::Observation => observation_text(row)?,
        Kind::SessionSummary => summary_text(row)?,
    };
    let field = |name: &str| row.get(name).map(String::as_str).unwrap_or_default();

    // The raw fields rather than `content`, so rewording the layout below
    // never makes entries look new.
    let identity: &[&str] = match kind {
        Kind::Observation => &["type", "title", "subtitle", "text", "narrative", "facts"],
        Kind::SessionSummary => &[
            "request",
            "investigated",
            "learned",
            "completed",
            "next_steps",
            "notes",
        ],
    };
    let mut hasher = blake3::Hasher::new();
    for part in [kind.slug(), field("memory_session_id")]
        .into_iter()
        .chain(identity.iter().map(|name| field(name)))
    {
        hasher.update(part.as_bytes());
        hasher.update(b"\0");
    }
    let hash = hasher.finalize().to_hex();

    let mut metadata = Map::new();
    metadata.insert("migrated_from".into(), json!("claude-mem"));
    metadata.insert("content_kind".into(), json!("ai_summary"));
    metadata.insert("claude_mem_kind".into(), json!(kind.slug()));
    for (key, column) in [
        ("legacy_id", "id"),
        ("claude_mem_session", "memory_session_id"),
        ("claude_mem_project", "project"),
        ("claude_mem_type", "type"),
        ("generated_by_model", "generated_by_model"),
        ("branch", "branch"),
        ("commit_sha", "commit_sha"),
    ] {
        if let Some(value) = row.get(column) {
            metadata.insert(key.into(), json!(value));
        }
    }
    for column in ["concepts", "files_read", "files_modified", "files_edited"] {
        let items = list(row, column);
        if !items.is_empty() {
            metadata.insert(column.into(), json!(items));
        }
    }

    Some(Entry {
        kind,
        id: format!("drawer_claude_mem_{}", &hash[..16]),
        project: row
            .get("merged_into_project")
            .or_else(|| row.get("project"))
            .cloned()
            .unwrap_or_default(),
        content,
        source_file: format!("{SOURCE_PREFIX}{}-{}", kind.slug(), &hash[..16]),
        filed_at: filed_at(row),
        metadata: Value::Object(metadata),
    })
}

/// A list column: a JSON array, or plain text in rows that predate it.
fn list(row: &Row, column: &str) -> Vec<String> {
    let Some(raw) = row.get(column) else {
        return Vec::new();
    };
    let items = match serde_json::from_str(raw) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(text) => text,
                other => other.to_string(),
            })
            .collect(),
        Ok(Value::Null) => Vec::new(),
        _ => vec![raw.clone()],
    };
    items
        .into_iter()
        .map(|item: String| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn observation_text(row: &Row) -> Option<String> {
    let mut parts: Vec<String> = ["title", "subtitle", "narrative", "text"]
        .iter()
        .filter_map(|name| row.get(name).cloned())
        .collect();
    let facts = list(row, "facts");
    if !facts.is_empty() {
        let lines: Vec<String> = facts.iter().map(|fact| format!("- {fact}")).collect();
        parts.push(lines.join("\n"));
    }
    if parts.is_empty() {
        return None;
    }
    if let Some(kind) = row.get("type") {
        parts[0] = format!("{kind}: {}", parts[0]);
    }
    let files = list(row, "files_modified");
    if !files.is_empty() {
        parts.push(format!("Files modified: {}", files.join(", ")));
    }
    Some(parts.join("\n\n"))
}

fn summary_text(row: &Row) -> Option<String> {
    let parts: Vec<String> = [
        ("Session request", "request"),
        ("Investigated", "investigated"),
        ("Learned", "learned"),
        ("Completed", "completed"),
        ("Next steps", "next_steps"),
        ("Notes", "notes"),
    ]
    .iter()
    .filter_map(|(label, column)| row.get(column).map(|text| format!("{label}: {text}")))
    .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// When claude-mem wrote the entry, in the shape Palace stores.
fn filed_at(row: &Row) -> Option<String> {
    if let Some(at) = row
        .get("created_at")
        .and_then(|text| crate::clock::parse(text))
    {
        return Some(crate::clock::rfc3339(at));
    }
    let epoch: i64 = row.get("created_at_epoch")?.parse().ok()?;
    let millis = if epoch < MILLIS_EPOCH_FLOOR {
        epoch.checked_mul(1000)?
    } else {
        epoch
    };
    jiff::Timestamp::from_millisecond(millis)
        .ok()
        .map(crate::clock::rfc3339)
}
