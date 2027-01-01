//! Temporal Entity-Relationship Knowledge Graph.
//!
//! Direct port of knowledge_graph.py.
//! Uses the same SQLite tables (entities + triples) in palace.db.
//!
//! - Entity nodes: people, projects, tools, concepts
//! - Typed relationship edges with temporal validity (valid_from → valid_to)
//! - Closet references linking back to source drawers

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Triple {
    pub direction: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub valid_from: Option<String>,
    pub valid_to: Option<String>,
    pub confidence: f64,
    pub source_closet: Option<String>,
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KgStats {
    pub entities: i64,
    pub triples: i64,
    pub current_facts: i64,
    pub expired_facts: i64,
    pub relationship_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, Eq, PartialEq)]
pub struct SeedReport {
    pub inserted: usize,
    pub unchanged: usize,
    pub invalidated: usize,
}

fn entity_id(name: &str) -> String {
    name.to_lowercase().replace(' ', "_").replace('\'', "")
}

fn normalize_predicate(pred: &str) -> String {
    pred.to_lowercase().replace(' ', "_")
}

fn triple_id(sub_id: &str, pred: &str, obj_id: &str) -> String {
    let hash = blake3::hash(
        format!("{sub_id}/{pred}/{obj_id}/{}", crate::clock::now_rfc3339()).as_bytes(),
    );
    format!("t_{sub_id}_{pred}_{obj_id}_{}", &hash.to_hex()[..8])
}

/// Add or update an entity node. Returns the entity ID.
pub fn add_entity(
    conn: &Connection,
    name: &str,
    entity_type: &str,
    properties: Option<&HashMap<String, serde_json::Value>>,
) -> Result<String> {
    let eid = entity_id(name);
    let props = serde_json::to_string(&properties.unwrap_or(&HashMap::new()))?;
    conn.execute(
        "INSERT OR REPLACE INTO entities (id, name, type, properties) VALUES (?1, ?2, ?3, ?4)",
        params![eid, name, entity_type, props],
    )
    .context("inserting entity")?;
    Ok(eid)
}

/// Ensure entity exists without overwriting existing data.
fn ensure_entity(conn: &Connection, name: &str) -> Result<String> {
    let eid = entity_id(name);
    conn.execute(
        "INSERT OR IGNORE INTO entities (id, name) VALUES (?1, ?2)",
        params![eid, name],
    )
    .context("ensuring entity")?;
    Ok(eid)
}

/// Copy an entity's type and properties from another palace without
/// overwriting what this palace already knows about it. Returns the entity ID.
pub(crate) fn import_entity(
    conn: &Connection,
    name: &str,
    entity_type: &str,
    properties: &str,
) -> Result<String> {
    let eid = ensure_entity(conn, name)?;
    conn.execute(
        "UPDATE entities
         SET type = CASE WHEN type = 'unknown' THEN ?2 ELSE type END,
             properties = CASE WHEN properties = '{}' THEN ?3 ELSE properties END
         WHERE id = ?1",
        params![eid, entity_type, properties],
    )
    .context("updating imported entity")?;
    Ok(eid)
}

/// A triple copied verbatim from another palace, history included.
pub(crate) struct ImportedTriple<'a> {
    pub subject: &'a str,
    pub predicate: &'a str,
    pub object: &'a str,
    pub valid_from: Option<&'a str>,
    pub valid_to: Option<&'a str>,
    pub confidence: f64,
    pub source_closet: Option<&'a str>,
    pub source_file: Option<&'a str>,
    pub extracted_at: Option<&'a str>,
}

/// Insert a triple exactly as it was recorded elsewhere, expired ones too.
///
/// Unlike [`add_triple`], a triple matching on subject, predicate, object and
/// both validity bounds is treated as already present, so re-running an
/// import adds nothing. Returns `true` when a row was inserted.
pub(crate) fn import_triple(conn: &Connection, triple: &ImportedTriple<'_>) -> Result<bool> {
    let sub_id = ensure_entity(conn, triple.subject)?;
    let obj_id = ensure_entity(conn, triple.object)?;
    let pred = normalize_predicate(triple.predicate);
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM triples
             WHERE subject = ?1 AND predicate = ?2 AND object = ?3
               AND valid_from IS ?4 AND valid_to IS ?5)",
            params![sub_id, pred, obj_id, triple.valid_from, triple.valid_to],
            |row| row.get(0),
        )
        .context("checking for imported triple")?;
    if exists {
        return Ok(false);
    }
    let extracted_at = triple
        .extracted_at
        .map(str::to_string)
        .unwrap_or_else(crate::clock::now_rfc3339);
    // Keyed on the validity bounds too: expired and current copies of one fact
    // are imported in the same instant, so the clock alone would collide.
    let hash = blake3::hash(
        format!(
            "{sub_id}/{pred}/{obj_id}/{}/{}/{extracted_at}",
            triple.valid_from.unwrap_or(""),
            triple.valid_to.unwrap_or("")
        )
        .as_bytes(),
    );
    let tid = format!("t_{sub_id}_{pred}_{obj_id}_{}", &hash.to_hex()[..8]);
    conn.execute(
        "INSERT INTO triples (id, subject, predicate, object, valid_from, valid_to, confidence,
                              source_closet, source_file, extracted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            tid,
            sub_id,
            pred,
            obj_id,
            triple.valid_from,
            triple.valid_to,
            triple.confidence,
            triple.source_closet,
            triple.source_file,
            extracted_at
        ],
    )
    .context("inserting imported triple")?;
    Ok(true)
}

/// Add a relationship triple. Auto-creates entities if they don't exist.
/// Returns the triple ID.
#[allow(clippy::too_many_arguments)]
pub fn add_triple(
    conn: &Connection,
    subject: &str,
    predicate: &str,
    obj: &str,
    valid_from: Option<&str>,
    valid_to: Option<&str>,
    confidence: f64,
    source_closet: Option<&str>,
    source_file: Option<&str>,
) -> Result<String> {
    let sub_id = ensure_entity(conn, subject)?;
    let obj_id = ensure_entity(conn, obj)?;
    let pred = normalize_predicate(predicate);

    // Check for existing identical active triple
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM triples WHERE subject=?1 AND predicate=?2 AND object=?3 AND valid_to IS NULL",
            params![sub_id, pred, obj_id],
            |r| r.get(0),
        )
        .ok();

    if let Some(id) = existing {
        return Ok(id);
    }

    let tid = triple_id(&sub_id, &pred, &obj_id);
    conn.execute(
        "INSERT INTO triples (id, subject, predicate, object, valid_from, valid_to, confidence, source_closet, source_file)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![tid, sub_id, pred, obj_id, valid_from, valid_to, confidence, source_closet, source_file],
    )
    .context("inserting triple")?;
    Ok(tid)
}

pub fn seed_agent_adoption_facts(conn: &Connection, project: &str) -> Result<SeedReport> {
    let mut report = SeedReport::default();
    let project = project.trim();
    let project = if project.is_empty() {
        "current project"
    } else {
        project
    };

    let facts = [
        ("Palace", "supports_client", "Cursor"),
        ("Palace", "supports_client", "Codex"),
        ("Palace", "supports_client", "Claude Code"),
        ("Palace", "supports_client", "Claude Desktop"),
        ("Palace", "requires_protocol_step", "session status"),
        ("Palace", "requires_protocol_step", "diary warm-start"),
        (
            "Palace",
            "requires_protocol_step",
            "memory search before project answers",
        ),
        (
            "Palace",
            "requires_protocol_step",
            "KG query before durable facts",
        ),
        (
            "Palace",
            "requires_protocol_step",
            "diary write after substantive work",
        ),
        (
            "Palace",
            "requires_protocol_step",
            "invalidate old fact before replacement",
        ),
        (
            "Palace",
            "uses_memory_routing",
            "Palace for prior decisions and preferences",
        ),
        (
            "Palace",
            "uses_memory_routing",
            "code search for current symbols",
        ),
        (
            "User",
            "prefers_agent_behavior",
            "memory-first Palace usage",
        ),
        (project, "has_role", "Rust memory engine for coding agents"),
        (project, "requires_quality_gate", "cargo fmt --all --check"),
        (
            project,
            "requires_quality_gate",
            "cargo clippy --all-targets --all-features -- -D warnings",
        ),
        (project, "requires_quality_gate", "cargo audit"),
        (
            project,
            "requires_quality_gate",
            "cargo test --all-features",
        ),
    ];

    for (subject, predicate, object) in facts {
        if active_fact_exists(conn, subject, predicate, object)? {
            report.unchanged += 1;
        } else {
            add_triple(
                conn,
                subject,
                predicate,
                object,
                Some(&crate::clock::local_date()),
                None,
                1.0,
                None,
                Some("palace adoption seed"),
            )?;
            report.inserted += 1;
        }
    }

    Ok(report)
}

pub fn seed_or_update_fact(
    conn: &Connection,
    subject: &str,
    predicate: &str,
    old_object: &str,
    new_object: &str,
) -> Result<SeedReport> {
    let mut report = SeedReport::default();
    if old_object == new_object {
        if active_fact_exists(conn, subject, predicate, new_object)? {
            report.unchanged = 1;
            return Ok(report);
        }
    } else if active_fact_exists(conn, subject, predicate, old_object)? {
        invalidate(conn, subject, predicate, old_object, None)?;
        report.invalidated = 1;
    }

    if active_fact_exists(conn, subject, predicate, new_object)? {
        report.unchanged += 1;
    } else {
        add_triple(
            conn,
            subject,
            predicate,
            new_object,
            Some(&crate::clock::local_date()),
            None,
            1.0,
            None,
            Some("palace adoption seed"),
        )?;
        report.inserted += 1;
    }

    Ok(report)
}

fn active_fact_exists(
    conn: &Connection,
    subject: &str,
    predicate: &str,
    object: &str,
) -> Result<bool> {
    let sub_id = entity_id(subject);
    let obj_id = entity_id(object);
    let pred = normalize_predicate(predicate);
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM triples WHERE subject=?1 AND predicate=?2 AND object=?3 AND valid_to IS NULL",
            params![sub_id, pred, obj_id],
            |row| row.get(0),
        )
        .optional()
        .context("checking active fact")?;
    Ok(existing.is_some())
}

/// Mark an active relationship as no longer valid by setting valid_to.
pub fn invalidate(
    conn: &Connection,
    subject: &str,
    predicate: &str,
    obj: &str,
    ended: Option<&str>,
) -> Result<()> {
    let sub_id = entity_id(subject);
    let obj_id = entity_id(obj);
    let pred = normalize_predicate(predicate);
    let end_date = ended
        .map(String::from)
        .unwrap_or_else(crate::clock::local_date);

    conn.execute(
        "UPDATE triples SET valid_to=?1 WHERE subject=?2 AND predicate=?3 AND object=?4 AND valid_to IS NULL",
        params![end_date, sub_id, pred, obj_id],
    )
    .context("invalidating triple")?;
    Ok(())
}

/// Query all relationships for an entity.
///
/// direction: "outgoing" (entity→?), "incoming" (?→entity), "both"
/// as_of: only return facts valid at this date (ISO format)
pub fn query_entity(
    conn: &Connection,
    name: &str,
    as_of: Option<&str>,
    direction: &str,
) -> Result<Vec<Triple>> {
    let eid = entity_id(name);
    let mut results = Vec::new();

    if direction == "outgoing" || direction == "both" {
        let mut q = String::from(
            "SELECT t.predicate, t.valid_from, t.valid_to, t.confidence, t.source_closet, e.name
             FROM triples t JOIN entities e ON t.object = e.id WHERE t.subject = ?1",
        );
        let mut p: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(eid.clone())];
        if let Some(d) = as_of {
            q.push_str(" AND (t.valid_from IS NULL OR t.valid_from <= ?2) AND (t.valid_to IS NULL OR t.valid_to >= ?3)");
            p.push(Box::new(d.to_string()));
            p.push(Box::new(d.to_string()));
        }
        let mut stmt = conn.prepare(&q)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(p.iter().map(|x| x.as_ref())),
            |r| {
                Ok(Triple {
                    direction: "outgoing".into(),
                    subject: name.to_string(),
                    predicate: r.get(0)?,
                    object: r.get(5)?,
                    valid_from: r.get(1)?,
                    valid_to: r.get(2)?,
                    confidence: r.get(3)?,
                    source_closet: r.get(4)?,
                    current: r.get::<_, Option<String>>(2)?.is_none(),
                })
            },
        )?;
        for row in rows {
            results.push(row.context("outgoing triple row")?);
        }
    }

    if direction == "incoming" || direction == "both" {
        let mut q = String::from(
            "SELECT t.predicate, t.valid_from, t.valid_to, t.confidence, t.source_closet, e.name
             FROM triples t JOIN entities e ON t.subject = e.id WHERE t.object = ?1",
        );
        let mut p: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(eid.clone())];
        if let Some(d) = as_of {
            q.push_str(" AND (t.valid_from IS NULL OR t.valid_from <= ?2) AND (t.valid_to IS NULL OR t.valid_to >= ?3)");
            p.push(Box::new(d.to_string()));
            p.push(Box::new(d.to_string()));
        }
        let mut stmt = conn.prepare(&q)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(p.iter().map(|x| x.as_ref())),
            |r| {
                Ok(Triple {
                    direction: "incoming".into(),
                    subject: r.get(5)?,
                    predicate: r.get(0)?,
                    object: name.to_string(),
                    valid_from: r.get(1)?,
                    valid_to: r.get(2)?,
                    confidence: r.get(3)?,
                    source_closet: r.get(4)?,
                    current: r.get::<_, Option<String>>(2)?.is_none(),
                })
            },
        )?;
        for row in rows {
            results.push(row.context("incoming triple row")?);
        }
    }

    Ok(results)
}

/// Share of a query's weight a fact must cover to be returned with a search.
const LEAST_COVERAGE: f64 = 0.4;

/// Current facts that are about the words of `query`, closest first.
///
/// A fact needs a word of the query in its subject or predicate, and at least
/// two of the query's words overall, unless the query has only one. Its words
/// must also carry a fair share of the query's weight: rare words weigh more than
/// words many facts share, and words no fact holds weigh nothing. A word found
/// only in the object counts half, because it says less about what the fact is
/// about. Facts about a joined name in the query, such as "palace-rs", come before
/// the others, and equally close facts come newest first.
pub fn search_current(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Triple>> {
    let terms: Vec<String> = crate::reranker::meaningful_terms(query)
        .into_iter()
        .collect();
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    let mut stmt = conn.prepare(
        "SELECT s.name, t.predicate, o.name, t.valid_from, t.confidence, t.source_closet
         FROM triples t
         JOIN entities s ON t.subject = s.id
         JOIN entities o ON t.object = o.id
         WHERE t.valid_to IS NULL
         ORDER BY COALESCE(t.valid_from, t.extracted_at) DESC, t.rowid DESC",
    )?;
    let facts = stmt
        .query_map([], |r| {
            Ok(Triple {
                direction: "outgoing".into(),
                subject: r.get(0)?,
                predicate: r.get(1)?,
                object: r.get(2)?,
                valid_from: r.get(3)?,
                valid_to: None,
                confidence: r.get(4)?,
                source_closet: r.get(5)?,
                current: true,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("reading current facts")?;

    let fact_count = facts.len() as f64;
    let mut facts_with_term = vec![0usize; terms.len()];
    let mut candidates = Vec::new();
    for fact in facts {
        let about = crate::ranker::tokenize(&format!("{} {}", fact.subject, fact.predicate));
        let object = crate::ranker::tokenize(&fact.object);
        let in_about: Vec<bool> = terms.iter().map(|term| has_word(&about, term)).collect();
        let matched: Vec<usize> = (0..terms.len())
            .filter(|&i| in_about[i] || has_word(&object, &terms[i]))
            .collect();
        for &i in &matched {
            facts_with_term[i] += 1;
        }
        if in_about.contains(&true) && matched.len() >= terms.len().min(2) {
            let matched: Vec<(usize, f64)> = matched
                .into_iter()
                .map(|i| (i, if in_about[i] { 1.0 } else { 0.5 }))
                .collect();
            candidates.push((fact, matched));
        }
    }

    let weights: Vec<f64> = facts_with_term
        .iter()
        .map(|&count| match count {
            0 => 0.0,
            count => (1.0 + fact_count / count as f64).ln(),
        })
        .collect();
    let least = weights.iter().sum::<f64>() * LEAST_COVERAGE;
    let mut scored: Vec<(f64, Triple)> = candidates
        .into_iter()
        .map(|(fact, matched)| {
            let score: f64 = matched.iter().map(|&(i, part)| weights[i] * part).sum();
            (score, fact)
        })
        .filter(|(score, _)| *score >= least)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    // The terms leave out short parts of a name, such as the "rs" in "palace-rs".
    let names = joined_names(query);
    scored.sort_by_cached_key(|(_, fact)| {
        !joined_names(&fact.subject)
            .iter()
            .any(|name| names.iter().any(|asked| continues(name, asked)))
    });
    Ok(scored
        .into_iter()
        .take(limit)
        .map(|(_, fact)| fact)
        .collect())
}

/// The words of `text` that are joined from several parts, such as "palace-rs".
fn joined_names(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| {
            let word = word.trim_matches(|ch: char| !ch.is_alphanumeric());
            word.strip_suffix("'s").unwrap_or(word).to_lowercase()
        })
        .filter(|word| word.contains(|ch: char| !ch.is_alphanumeric()))
        .collect()
}

/// True when `name` is `asked` or goes on after it, as "palace-rs-docs" does
/// after "palace-rs".
fn continues(name: &str, asked: &str) -> bool {
    name.strip_prefix(asked)
        .is_some_and(|rest| !rest.starts_with(|ch: char| ch.is_alphanumeric()))
}

/// True when `words` holds `term` or a close inflection of it ("pickup" and
/// "pickups", "pick" and "pickup").
fn has_word(words: &[String], term: &str) -> bool {
    const SHORTEST_STEM: usize = 4;
    const LONGEST_ENDING: usize = 3;
    words.iter().any(|word| {
        let (short, long) = if word.len() <= term.len() {
            (word.as_str(), term)
        } else {
            (term, word.as_str())
        };
        short == long
            || (short.len() >= SHORTEST_STEM
                && long.len() - short.len() <= LONGEST_ENDING
                && long.starts_with(short))
    })
}

/// Get all triples with a given relationship type.
pub fn query_relationship(
    conn: &Connection,
    predicate: &str,
    as_of: Option<&str>,
) -> Result<Vec<Triple>> {
    let pred = normalize_predicate(predicate);
    let mut q = String::from(
        "SELECT t.predicate, t.valid_from, t.valid_to, t.confidence, s.name, o.name
         FROM triples t
         JOIN entities s ON t.subject = s.id
         JOIN entities o ON t.object = o.id
         WHERE t.predicate = ?1",
    );
    let mut p: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(pred.clone())];
    if let Some(d) = as_of {
        q.push_str(" AND (t.valid_from IS NULL OR t.valid_from <= ?2) AND (t.valid_to IS NULL OR t.valid_to >= ?3)");
        p.push(Box::new(d.to_string()));
        p.push(Box::new(d.to_string()));
    }

    let mut stmt = conn.prepare(&q)?;
    let rows = stmt.query_map(
        rusqlite::params_from_iter(p.iter().map(|x| x.as_ref())),
        |r| {
            Ok(Triple {
                direction: "outgoing".into(),
                subject: r.get(4)?,
                predicate: r.get(0)?,
                object: r.get(5)?,
                valid_from: r.get(1)?,
                valid_to: r.get(2)?,
                confidence: r.get(3)?,
                source_closet: None,
                current: r.get::<_, Option<String>>(2)?.is_none(),
            })
        },
    )?;
    rows.map(|r| r.context("relationship row")).collect()
}

/// Get all facts in chronological order, optionally filtered by entity.
pub fn timeline(conn: &Connection, entity_name: Option<&str>) -> Result<Vec<Triple>> {
    let (q, p): (String, Vec<Box<dyn rusqlite::ToSql>>) = if let Some(name) = entity_name {
        let eid = entity_id(name);
        (
            "SELECT t.predicate, t.valid_from, t.valid_to, t.confidence, s.name, o.name
             FROM triples t
             JOIN entities s ON t.subject = s.id
             JOIN entities o ON t.object = o.id
             WHERE (t.subject = ?1 OR t.object = ?2)
             ORDER BY t.valid_from ASC NULLS LAST
             LIMIT 100"
                .into(),
            vec![Box::new(eid.clone()), Box::new(eid)],
        )
    } else {
        (
            "SELECT t.predicate, t.valid_from, t.valid_to, t.confidence, s.name, o.name
             FROM triples t
             JOIN entities s ON t.subject = s.id
             JOIN entities o ON t.object = o.id
             ORDER BY t.valid_from ASC NULLS LAST
             LIMIT 100"
                .into(),
            vec![],
        )
    };

    let mut stmt = conn.prepare(&q)?;
    let rows = stmt.query_map(
        rusqlite::params_from_iter(p.iter().map(|x| x.as_ref())),
        |r| {
            Ok(Triple {
                direction: "outgoing".into(),
                subject: r.get(4)?,
                predicate: r.get(0)?,
                object: r.get(5)?,
                valid_from: r.get(1)?,
                valid_to: r.get(2)?,
                confidence: r.get(3)?,
                source_closet: None,
                current: r.get::<_, Option<String>>(2)?.is_none(),
            })
        },
    )?;
    rows.map(|r| r.context("timeline row")).collect()
}

/// Summary statistics about the knowledge graph.
pub fn stats(conn: &Connection) -> Result<KgStats> {
    let entities: i64 = conn.query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))?;
    let triples: i64 = conn.query_row("SELECT COUNT(*) FROM triples", [], |r| r.get(0))?;
    let current: i64 = conn.query_row(
        "SELECT COUNT(*) FROM triples WHERE valid_to IS NULL",
        [],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare("SELECT DISTINCT predicate FROM triples ORDER BY predicate")?;
    let predicates: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(KgStats {
        entities,
        triples,
        current_facts: current,
        expired_facts: triples - current,
        relationship_types: predicates,
    })
}

/// Seed the graph from a map of entity facts (port of seed_from_entity_facts).
pub fn seed_from_entity_facts(conn: &Connection, entity_facts: &serde_json::Value) -> Result<()> {
    let obj = match entity_facts.as_object() {
        Some(o) => o,
        None => return Ok(()),
    };

    for (key, facts) in obj {
        let name = facts
            .get("full_name")
            .and_then(|v| v.as_str())
            .unwrap_or(key)
            .to_string();
        let etype = facts
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("person");
        let mut props = HashMap::new();
        if let Some(g) = facts.get("gender").and_then(|v| v.as_str()) {
            props.insert(
                "gender".to_string(),
                serde_json::Value::String(g.to_string()),
            );
        }
        if let Some(b) = facts.get("birthday").and_then(|v| v.as_str()) {
            props.insert(
                "birthday".to_string(),
                serde_json::Value::String(b.to_string()),
            );
        }
        add_entity(conn, &name, etype, Some(&props))?;

        let birthday = facts.get("birthday").and_then(|v| v.as_str()).unwrap_or("");

        if let Some(parent) = facts.get("parent").and_then(|v| v.as_str()) {
            let parent_cap = capitalize(parent);
            add_triple(
                conn,
                &name,
                "child_of",
                &parent_cap,
                Some(birthday).filter(|s| !s.is_empty()),
                None,
                1.0,
                None,
                None,
            )?;
        }

        if let Some(partner) = facts.get("partner").and_then(|v| v.as_str()) {
            let partner_cap = capitalize(partner);
            add_triple(
                conn,
                &name,
                "married_to",
                &partner_cap,
                None,
                None,
                1.0,
                None,
                None,
            )?;
        }

        if let Some(interests) = facts.get("interests").and_then(|v| v.as_array()) {
            for interest in interests {
                if let Some(i) = interest.as_str() {
                    add_triple(
                        conn,
                        &name,
                        "loves",
                        &capitalize(i),
                        Some("2025-01-01"),
                        None,
                        1.0,
                        None,
                        None,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}
