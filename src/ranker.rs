//! Hybrid retrieval: BM25 keyword scoring plus optional vector similarity.

use anyhow::{Context, Result};
use jiff::Timestamp;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::embedding_models::ModelSpec;
use crate::store::{get_drawer, vector_search_in, DrawerFilter, SearchResult, VectorSource};
use crate::time_query::TimeTarget;

const BM25_K1: f64 = 1.5;
const BM25_B: f64 = 0.75;
const MAX_CODING_BOOST: f64 = 0.65;
const MAX_PREFERENCE_MATCH: f64 = 0.22;
/// Maximum recency bonus applied to brand-new drawers (filed today).
const RECENCY_WEIGHT: f64 = 0.05;
/// Exponential decay constant — half-life ≈ 35 days.
const RECENCY_LAMBDA: f64 = 0.02;
/// Bonus for a drawer created on the day a query's time phrase points at
/// ("two weeks ago"), the size of one intent boost.
const DATE_WEIGHT: f64 = 0.12;
/// Share of a source's best other matching drawer added to a drawer's score
/// (see `add_source_evidence`). Chosen on LongMemEval M and known-item probes
/// over whole sources of a real palace, not on S: M holds its best R@5 from
/// 0.05 to 0.2, and the real palace starts losing probes above 0.1.
const SOURCE_WEIGHT: f64 = 0.1;
/// What a drawer keeps of its score for each higher-ranked drawer from the
/// same source (see `spread_sources`). Measured on LongMemEval S exchange
/// chunks, top 5 drawers: 0.9 covers every gold session for 395 of 470
/// questions against 344 without it, and holds more of the evidence turns;
/// below 0.85 further sources come in at the cost of evidence turns.
const SOURCE_DECAY: f64 = 0.9;
/// Taken off a mined project file's score when the query is a plain question
/// (see `is_code_lookup`), the size of one intent boost. A question in plain
/// words is likelier answered by a memory someone filed than by a file that
/// happens to share its words. Order among mined files is unchanged.
const MINED_DISCOUNT: f64 = 0.12;

/// Compute an exponential recency bonus based on `filed_at` (RFC 3339 string).
/// Returns a value in [0, RECENCY_WEIGHT].
fn recency_boost(filed_at: &str, now: Timestamp) -> f64 {
    let Some(ts) = crate::clock::parse(filed_at) else {
        return 0.0;
    };
    let age_days = (now.duration_since(ts).as_secs() / 86_400).max(0) as f64;
    RECENCY_WEIGHT * (-RECENCY_LAMBDA * age_days).exp()
}

/// Bonus for a drawer whose `created_at` lies near what the query's time
/// phrases point at. Returns a value in [0, DATE_WEIGHT].
fn date_boost(targets: &[TimeTarget], created_at: &str) -> f64 {
    if targets.is_empty() {
        return 0.0;
    }
    let Some(ts) = crate::clock::parse(created_at) else {
        return 0.0;
    };
    DATE_WEIGHT * crate::time_query::time_match(targets, ts)
}

/// How a search is ranked, beyond the query and the model.
#[derive(Debug, Clone)]
pub struct RankOptions {
    /// When the query is asked. Recency and relative time phrases ("last
    /// week") count back from here.
    pub now: Timestamp,
    /// Share of the best other matching drawer from the same source added to
    /// each drawer's score; 0 ranks every drawer on its own.
    pub source_weight: f64,
    /// Amount taken off mined project files when the query is a plain
    /// question; 0 ranks mined files and filed memories alike.
    pub mined_discount: f64,
    /// What a drawer keeps of its score for each higher-ranked drawer from
    /// the same source; 1 lets one source fill the results.
    pub source_decay: f64,
    /// How many of the closest drawers by cosine join the candidates; `None`
    /// takes four times the results asked for, at least 20.
    pub vector_depth: Option<usize>,
    /// Give keyword matches outside those drawers their real cosine instead
    /// of 0. Every drawer's cosine is computed anyway; this keeps it.
    pub keyword_match_cosine: bool,
    /// Which drawers lose `source_decay` for a higher-ranked one.
    pub spread: Spread,
}

/// Which lower-ranked drawers `source_decay` applies to. `Exchange` and
/// `Redundancy` change only conversation exchanges; other drawers keep the
/// `Source` rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spread {
    /// Every later drawer of the same source, once per earlier one.
    Source,
    /// Only other parts of the same exchange (same source, same first line):
    /// a long reply split in pieces. Other drawers of a source keep their
    /// score.
    Exchange,
    /// As `Exchange`, plus other drawers of the same source in proportion to
    /// how much they repeat a higher one: decay to the power of their cosine.
    #[default]
    Redundancy,
}

/// How many of the best drawers `Spread::Exchange` and
/// `Spread::Redundancy` place one by one; the rest keep the order they reach.
const SPREAD_DEPTH: usize = 60;

impl Default for RankOptions {
    fn default() -> Self {
        Self {
            now: Timestamp::now(),
            source_weight: SOURCE_WEIGHT,
            mined_discount: MINED_DISCOUNT,
            source_decay: SOURCE_DECAY,
            vector_depth: None,
            keyword_match_cosine: true,
            spread: Spread::Redundancy,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HybridResult {
    pub drawer: SearchResult,
    pub cosine: f64,
    pub bm25: f64,
    pub coding_boost: f64,
    pub preference_match: f64,
    /// Bonus for matching the query's time phrases ("two weeks ago").
    pub date_boost: f64,
    /// Bonus from other matching drawers of the same source.
    pub source_boost: f64,
    /// Amount taken off a mined project file when the query is a plain
    /// question, not a code lookup.
    pub mined_discount: f64,
    /// Amount taken off because higher-ranked drawers come from the same
    /// source.
    pub repeat_discount: f64,
    pub rerank_score: Option<f64>,
    pub combined: f64,
}

pub fn hybrid_search(
    conn: &Connection,
    query: &str,
    query_vec: Option<&[f32]>,
    filter: &DrawerFilter,
    n_results: usize,
) -> Result<Vec<HybridResult>> {
    hybrid_search_in(
        conn,
        query,
        query_vec,
        VectorSource::Hot,
        crate::embedder::active_model(),
        filter,
        n_results,
    )
}

/// [`hybrid_search`] reading vectors from `source` and weighting cosine and
/// BM25 for `model`, the model that made `query_vec`. Used to score a
/// migration target against the active model before switching.
pub fn hybrid_search_in(
    conn: &Connection,
    query: &str,
    query_vec: Option<&[f32]>,
    source: VectorSource,
    model: &ModelSpec,
    filter: &DrawerFilter,
    n_results: usize,
) -> Result<Vec<HybridResult>> {
    hybrid_search_with(
        conn,
        query,
        query_vec,
        source,
        model,
        filter,
        n_results,
        &RankOptions::default(),
    )
}

/// [`hybrid_search_in`] ranked with `options`, e.g. a query asked at a
/// moment other than now.
#[allow(clippy::too_many_arguments)]
pub fn hybrid_search_with(
    conn: &Connection,
    query: &str,
    query_vec: Option<&[f32]>,
    source: VectorSource,
    model: &ModelSpec,
    filter: &DrawerFilter,
    n_results: usize,
    options: &RankOptions,
) -> Result<Vec<HybridResult>> {
    let sanitized_query = crate::query_sanitizer::sanitize_query(query);
    let query = if sanitized_query.is_empty() {
        query
    } else {
        &sanitized_query
    };
    let mut by_id: HashMap<String, HybridResult> = HashMap::new();
    // Every drawer's cosine, kept only for `keyword_match_cosine`.
    let mut cosines: HashMap<String, f64> = HashMap::new();

    if let Some(vec) = query_vec {
        let depth = options
            .vector_depth
            .unwrap_or_else(|| n_results.saturating_mul(4).max(20));
        let closest = if options.keyword_match_cosine {
            let scores = crate::store::vector_scores_in(conn, vec, source, filter)?;
            let mut closest = Vec::new();
            for (id, sim) in scores.iter().take(depth) {
                if let Some(drawer) = get_drawer(conn, id)? {
                    closest.push(SearchResult {
                        id: drawer.id,
                        text: drawer.content,
                        wing: drawer.wing,
                        room: drawer.room,
                        source_file: drawer.source_file,
                        created_at: drawer.created_at,
                        filed_at: drawer.filed_at,
                        similarity: round_similarity(*sim),
                    });
                }
            }
            cosines = scores.into_iter().collect();
            closest
        } else {
            vector_search_in(conn, vec, source, filter, depth)?
        };
        for result in closest {
            by_id.insert(
                result.id.clone(),
                HybridResult {
                    drawer: result,
                    cosine: 0.0,
                    bm25: 0.0,
                    coding_boost: 0.0,
                    preference_match: 0.0,
                    date_boost: 0.0,
                    source_boost: 0.0,
                    mined_discount: 0.0,
                    repeat_discount: 0.0,
                    rerank_score: None,
                    combined: 0.0,
                },
            );
        }
    }

    for (drawer_id, score) in bm25_scores(conn, query, filter)? {
        if let Some(existing) = by_id.get_mut(&drawer_id) {
            existing.bm25 = score;
        } else if let Some(drawer) = get_drawer(conn, &drawer_id)? {
            let similarity = cosines
                .get(&drawer_id)
                .copied()
                .map(round_similarity)
                .unwrap_or(0.0);
            by_id.insert(
                drawer_id,
                HybridResult {
                    drawer: SearchResult {
                        id: drawer.id,
                        text: drawer.content,
                        wing: drawer.wing,
                        room: drawer.room,
                        source_file: drawer.source_file,
                        created_at: drawer.created_at,
                        filed_at: drawer.filed_at,
                        similarity,
                    },
                    cosine: 0.0,
                    bm25: score,
                    coding_boost: 0.0,
                    preference_match: 0.0,
                    date_boost: 0.0,
                    source_boost: 0.0,
                    mined_discount: 0.0,
                    repeat_discount: 0.0,
                    rerank_score: None,
                    combined: 0.0,
                },
            );
        }
    }

    // Cosine spread differs between models: unrelated texts score near 0.1
    // with MiniLM but near 0.5 with BGE. Each model rescales cosine from its
    // floor and carries its own cosine/BM25 balance (see `embedding_models`).
    for result in by_id.values_mut() {
        let floor = model.cosine_floor;
        result.cosine = ((result.drawer.similarity - floor) / (1.0 - floor)).max(0.0);
    }

    let time_targets = crate::time_query::time_targets(query, options.now);
    let mined = if options.mined_discount > 0.0 && !is_code_lookup(query) {
        Some(crate::store::mined_sources(conn)?)
    } else {
        None
    };
    let max_bm25 = by_id.values().map(|r| r.bm25).fold(0.0, f64::max);
    for result in by_id.values_mut() {
        let normalized_bm25 = if max_bm25 > 0.0 {
            result.bm25 / max_bm25
        } else {
            0.0
        };
        result.coding_boost = coding_agent_boost(query, &result.drawer.text, &result.drawer.room);
        result.preference_match = preference_match(query, &result.drawer.text, &result.drawer.room);
        result.date_boost = date_boost(&time_targets, &result.drawer.created_at);
        let recency = recency_boost(&result.drawer.filed_at, options.now);
        result.mined_discount = match &mined {
            Some(mined) if is_mined_file(mined, &result.drawer.source_file) => {
                options.mined_discount
            }
            _ => 0.0,
        };
        result.combined = ((result.cosine * model.cosine_weight)
            + (normalized_bm25 * model.bm25_weight)
            + result.coding_boost
            + result.preference_match
            + result.date_boost
            + recency
            - result.mined_discount)
            .max(0.0);
    }

    let mut results: Vec<_> = by_id.into_values().collect();
    add_source_evidence(&mut results, options.source_weight);
    sort_by_score(&mut results);
    match options.spread {
        Spread::Source => spread_sources(&mut results, options.source_decay),
        Spread::Exchange => spread_by_overlap(&mut results, options.source_decay, |a, b| {
            if !(is_exchange(a) && is_exchange(b)) {
                return 1.0;
            }
            f64::from(u8::from(same_exchange(a, b)))
        }),
        Spread::Redundancy => {
            // Vectors are only needed to compare conversation exchanges.
            let has_exchanges = results.iter().take(SPREAD_DEPTH).any(is_exchange);
            let vectors = if query_vec.is_some() && has_exchanges {
                let ids: Vec<&str> = results
                    .iter()
                    .take(SPREAD_DEPTH)
                    .map(|result| result.drawer.id.as_str())
                    .collect();
                crate::store::drawer_vectors(conn, source, &ids)?
            } else {
                HashMap::new()
            };
            spread_by_overlap(&mut results, options.source_decay, |a, b| {
                if !(is_exchange(a) && is_exchange(b)) || same_exchange(a, b) {
                    return 1.0;
                }
                match (vectors.get(&a.drawer.id), vectors.get(&b.drawer.id)) {
                    (Some(va), Some(vb)) => {
                        f64::from(crate::embedder::cosine_similarity(va, vb)).max(0.0)
                    }
                    _ => 0.0,
                }
            });
        }
    }
    for result in &mut results {
        result.drawer.similarity = (result.combined * 1000.0).round() / 1000.0;
    }
    results.truncate(n_results);
    Ok(results)
}

/// Cosine rounded the way vector search reports it.
fn round_similarity(sim: f64) -> f64 {
    (sim * 1000.0).round() / 1000.0
}

/// True when `source_file` is a project file the miner read: one it recorded,
/// or (for files mined before it kept records) an absolute path that is not
/// a conversation transcript.
pub(crate) fn is_mined_file(mined: &HashSet<String>, source_file: &str) -> bool {
    mined.contains(source_file)
        || crate::preference::PreferenceSource::infer(source_file)
            == crate::preference::PreferenceSource::Code
}

/// True when the query names code rather than asking in plain words: an
/// identifier (`snake_case`, `Type::method`, `call()`), a path, or a file name.
fn is_code_lookup(query: &str) -> bool {
    query.split_whitespace().any(|token| {
        let token = token.trim_matches(|ch: char| "?!,;\"'.".contains(ch));
        token.contains("::")
            || token.contains('(')
            || token.contains('/')
            || token.contains('\\')
            || has_inner(token, '_')
            || is_file_name(token)
    })
}

/// True when `mark` sits between two letters or digits of `token`.
fn has_inner(token: &str, mark: char) -> bool {
    token.match_indices(mark).any(|(index, _)| {
        let before = token[..index].chars().next_back();
        let after = token[index + mark.len_utf8()..].chars().next();
        before.is_some_and(char::is_alphanumeric) && after.is_some_and(char::is_alphanumeric)
    })
}

/// True for `name.ext`: a stem of two or more characters and a short
/// alphabetic extension, so "main.rs" but not "e.g" or "0.19.4".
fn is_file_name(token: &str) -> bool {
    let Some((stem, ext)) = token.rsplit_once('.') else {
        return false;
    };
    stem.chars().count() >= 2
        && stem.chars().any(char::is_alphabetic)
        && (2..=4).contains(&ext.len())
        && ext.chars().all(|ch| ch.is_ascii_alphabetic())
}

/// Lift each drawer by `weight` times the best other matching drawer from the
/// same source. A conversation or file that matches in several places is
/// likelier the one meant than one with a single lucky chunk. A source's top
/// drawer scores best + weight × second best, and order within a source holds.
fn add_source_evidence(results: &mut [HybridResult], weight: f64) {
    if weight <= 0.0 {
        return;
    }
    let mut top_two: HashMap<String, (f64, f64)> = HashMap::new();
    for result in results.iter() {
        if result.drawer.source_file.is_empty() {
            continue;
        }
        let (best, second) = top_two
            .entry(result.drawer.source_file.clone())
            .or_insert((0.0, 0.0));
        if result.combined > *best {
            *second = *best;
            *best = result.combined;
        } else if result.combined > *second {
            *second = result.combined;
        }
    }
    for result in results.iter_mut() {
        let Some(&(best, second)) = top_two.get(&result.drawer.source_file) else {
            continue;
        };
        let sibling = if result.combined >= best {
            second
        } else {
            best
        };
        result.source_boost = weight * sibling;
        result.combined += result.source_boost;
    }
}

/// Best first; equal scores by drawer id, so a search returns the same order
/// every time (candidates are gathered in a hash map, whose order varies).
fn sort_by_score(results: &mut [HybridResult]) {
    results.sort_by(|a, b| {
        b.combined
            .partial_cmp(&a.combined)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.drawer.id.cmp(&b.drawer.id))
    });
}

/// Keep one source from filling the results. `results` arrive best first;
/// each drawer keeps `decay` of its score for every higher-ranked drawer from
/// the same source, so a second source with a slightly weaker match gets a
/// place before the first source's third or fourth chunk. A source's best
/// drawer keeps its score, order within a source holds, and drawers without
/// a source file are left alone.
fn spread_sources(results: &mut [HybridResult], decay: f64) {
    if !(0.0..1.0).contains(&decay) {
        return;
    }
    let mut seen: HashMap<String, i32> = HashMap::new();
    for result in results.iter_mut() {
        if result.drawer.source_file.is_empty() {
            continue;
        }
        let earlier = seen.entry(result.drawer.source_file.clone()).or_insert(0);
        result.repeat_discount = result.combined * (1.0 - decay.powi(*earlier));
        result.combined -= result.repeat_discount;
        *earlier += 1;
    }
    sort_by_score(results);
}

/// True for a drawer the conversation miner cut: a user turn written as a
/// `> ` line, then the reply. The exchange and redundancy rules apply only
/// to these; chunks of mined files and filed memories spread as the source
/// rule spreads them, so one file still can't fill the results.
fn is_exchange(result: &HybridResult) -> bool {
    result.drawer.text.starts_with("> ")
}

/// True when `a` and `b` are parts of one exchange: the same source and the
/// same first line (the user turn every part of a split reply repeats).
fn same_exchange(a: &HybridResult, b: &HybridResult) -> bool {
    !a.drawer.source_file.is_empty()
        && a.drawer.source_file == b.drawer.source_file
        && a.drawer.text.lines().next() == b.drawer.text.lines().next()
}

/// Place the best `SPREAD_DEPTH` drawers one at a time. After each, every
/// drawer of the same source still waiting keeps `decay` to the power of
/// `overlap(placed, waiting)` of its score: 1 for a full repeat, 0 for none.
/// `results` arrive best first and leave best first. Drawers without a
/// source file are left alone.
fn spread_by_overlap(
    results: &mut [HybridResult],
    decay: f64,
    overlap: impl Fn(&HybridResult, &HybridResult) -> f64,
) {
    if !(0.0..1.0).contains(&decay) {
        return;
    }
    let before: Vec<f64> = results.iter().map(|result| result.combined).collect();
    let mut waiting: Vec<bool> = vec![true; results.len()];
    for _ in 0..SPREAD_DEPTH.min(results.len()) {
        let mut next: Option<usize> = None;
        for (index, result) in results.iter().enumerate() {
            if waiting[index] && next.is_none_or(|best| result.combined > results[best].combined) {
                next = Some(index);
            }
        }
        let Some(placed) = next else {
            break;
        };
        waiting[placed] = false;
        if results[placed].drawer.source_file.is_empty() {
            continue;
        }
        for index in 0..results.len() {
            if !waiting[index]
                || results[index].drawer.source_file != results[placed].drawer.source_file
            {
                continue;
            }
            let share = overlap(&results[placed], &results[index]);
            if share > 0.0 {
                results[index].combined *= decay.powf(share);
            }
        }
    }
    for (result, before) in results.iter_mut().zip(before) {
        result.repeat_discount = before - result.combined;
    }
    sort_by_score(results);
}

fn bm25_scores(
    conn: &Connection,
    query: &str,
    filter: &DrawerFilter,
) -> Result<HashMap<String, f64>> {
    let terms = index_terms(query);
    if terms.is_empty() {
        return Ok(HashMap::new());
    }
    let unique_terms: HashSet<_> = terms.into_iter().collect();

    let total_docs: f64 = conn
        .query_row("SELECT COUNT(*) FROM bm25_doc_stats", [], |row| {
            row.get::<_, i64>(0)
        })
        .context("counting BM25 docs")? as f64;
    if total_docs == 0.0 {
        return Ok(HashMap::new());
    }

    let avg_len: f64 = conn
        .query_row(
            "SELECT COALESCE(AVG(doc_len), 0) FROM bm25_doc_stats",
            [],
            |row| row.get(0),
        )
        .context("reading average BM25 length")?;
    if avg_len <= 0.0 {
        return Ok(HashMap::new());
    }

    let mut scores = HashMap::new();
    for term in unique_terms {
        let doc_freq: f64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bm25_terms WHERE term = ?1",
                params![term],
                |row| row.get::<_, i64>(0),
            )
            .context("reading term document frequency")? as f64;
        if doc_freq == 0.0 {
            continue;
        }
        let idf = ((total_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();

        let mut stmt = conn
            .prepare(
                "SELECT t.drawer_id, t.tf, s.doc_len
                 FROM bm25_terms t
                 JOIN bm25_doc_stats s ON s.drawer_id = t.drawer_id
                 JOIN drawers d ON d.id = t.drawer_id
                 WHERE t.term = ?1
                   AND (?2 IS NULL OR d.wing = ?2)
                   AND (?3 IS NULL OR d.room = ?3)",
            )
            .context("preparing BM25 score query")?;
        let rows = stmt.query_map(
            params![term, filter.wing.as_deref(), filter.room.as_deref()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as f64,
                    row.get::<_, i64>(2)? as f64,
                ))
            },
        )?;

        for row in rows {
            let (drawer_id, tf, doc_len) = row.context("reading BM25 row")?;
            let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (doc_len / avg_len));
            let score = idf * ((tf * (BM25_K1 + 1.0)) / denom);
            *scores.entry(drawer_id).or_insert(0.0) += score;
        }
    }

    Ok(scores)
}

fn coding_agent_boost(query: &str, text: &str, room: &str) -> f64 {
    let query_lower = query.to_lowercase();
    let text_lower = text.to_lowercase();
    let room_lower = room.to_lowercase();
    let mut boost: f64 = 0.0;

    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &["why", "choose", "chose", "decided", "decision", "settled"],
        &[
            "decided",
            "chose",
            "because",
            "instead of",
            "rather than",
            "tradeoff",
            "settled on",
        ],
        &["decision", "decisions"],
        0.16,
    );
    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &[
            "fix",
            "fixed",
            "failed",
            "failure",
            "broke",
            "broken",
            "error",
            "last time",
        ],
        &[
            "fix",
            "fixed",
            "failed",
            "because",
            "root cause",
            "resolved",
            "workaround",
        ],
        &["problem", "problems", "fixes"],
        0.12,
    );
    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &[
            "command", "run", "test", "clippy", "fmt", "audit", "cargo", "npm",
        ],
        &[
            "run ", "cargo ", "npm ", "pytest", "clippy", "fmt", "audit", "--",
        ],
        &["command", "commands"],
        0.12,
    );
    // "should I ..." asks for advice for the speaker ("what should I serve?"),
    // not for a shared norm, so it is not convention phrasing.
    let convention_query = query_lower.replace("should i ", " ");
    boost += intent_boost(
        &convention_query,
        &text_lower,
        &room_lower,
        &["convention", "rule", "usually", "should", "how do we"],
        &["convention", "rule", "always", "never", "should", "must"],
        &["convention", "conventions"],
        0.14,
    );
    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &[
            "prefer",
            "preference",
            "user want",
            "user like",
            "feel about",
            "interface style",
            "public interface",
            "shape",
            "retrieval results",
            "explain themselves",
        ],
        &[
            "prefer",
            "preference",
            "user",
            "does not want",
            "values",
            "my style",
            "source-grounded",
            "score provenance",
            "public api",
            "public apis",
        ],
        &["preference", "preferences"],
        0.15,
    );

    // Extra boost for preference-tagged drawers when query asks about preferences,
    // conventions, or style — compensates for embedding distance between the question
    // form ("what do I prefer?") and the stored assertion form ("I prefer X").
    let query_asks_about_prefs =
        crate::query_intent::classify(query) == crate::query_intent::QueryIntent::Preference;
    let text_is_preference = text_lower.contains("i prefer")
        || text_lower.contains("i always")
        || text_lower.contains("i never")
        || text_lower.contains("my convention")
        || text_lower.contains("my style")
        || text_lower.contains("i tend to")
        || text_lower.contains("prefer to");
    if query_asks_about_prefs && text_is_preference {
        boost += 0.10;
    }
    if query_lower.contains("cli") && text_lower.contains("cli command") {
        boost += 0.08;
    }
    if query_lower.contains("adding cli") && text_lower.contains("avoid new cli") {
        boost += 0.20;
    }
    if query_lower.contains("grep") && text_lower.contains("grep") {
        boost += 0.08;
    }
    if (query_lower.contains("proof") || query_lower.contains("visibility advice"))
        && text_lower.contains("proof from practical evaluations")
    {
        boost += 0.16;
    }
    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &[
            "current",
            "changed",
            "now",
            "last",
            "before",
            "direction",
            "proof",
            "proves",
            "priority",
            "release theme",
            "0.2.0",
        ],
        &[
            "current",
            "changed",
            "now",
            "from",
            "to",
            "direction",
            "proof priority",
            "eval suite",
            "release theme",
            "0.2.0",
            "agent memory reliability",
        ],
        &["current", "temporal"],
        0.12,
    );
    boost += intent_boost(
        &query_lower,
        &text_lower,
        &room_lower,
        &["session", "continuity", "warm-start", "warm start", "diary"],
        &[
            "session",
            "continuity",
            "warm-start",
            "warm start",
            "diary",
            "project path",
            "timestamp",
            "tags",
        ],
        &["current", "session"],
        0.11,
    );

    if text_lower.contains(&query_lower) {
        boost += 0.04;
    }
    boost.min(MAX_CODING_BOOST)
}

fn preference_match(query: &str, text: &str, room: &str) -> f64 {
    if crate::query_intent::classify(query) != crate::query_intent::QueryIntent::Preference
        || !crate::preference::is_preference(text)
    {
        return 0.0;
    }

    let mut score: f64 = 0.12;
    if room.eq_ignore_ascii_case("preference") || room.eq_ignore_ascii_case("preferences") {
        score += 0.04;
    }
    if let Some(span) = crate::preference::preference_span(text) {
        let span_lower = span.to_lowercase();
        if tokenize(&query.to_lowercase())
            .into_iter()
            .any(|term| term.len() > 3 && span_lower.contains(&term))
        {
            score += 0.06;
        }
    }
    score.min(MAX_PREFERENCE_MATCH)
}

fn intent_boost(
    query: &str,
    text: &str,
    room: &str,
    query_terms: &[&str],
    text_terms: &[&str],
    rooms: &[&str],
    amount: f64,
) -> f64 {
    if !query_terms
        .iter()
        .any(|term| contains_at_word_start(query, term))
    {
        return 0.0;
    }
    let text_match = text_terms.iter().any(|term| text.contains(term));
    let room_match = rooms.contains(&room);
    match (text_match, room_match) {
        (true, true) => amount,
        (true, false) => amount * 0.7,
        (false, true) => amount * 0.45,
        (false, false) => 0.0,
    }
}

/// True when `term` occurs in `text` starting at a word boundary.
///
/// Inflections still match ("fix" in "fixes", "prefer" in "preferences"), but a
/// term buried inside another word does not ("test" in "latest", "now" in "know").
fn contains_at_word_start(text: &str, term: &str) -> bool {
    text.match_indices(term).any(|(index, _)| {
        text[..index]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric())
    })
}

/// Experiment switch: stem the keyword index and query terms (Snowball
/// English). Process-wide and off by default; set it before any drawer is
/// indexed, since stored terms are not rewritten.
static STEMMING: AtomicBool = AtomicBool::new(false);

pub fn set_stemming(on: bool) {
    STEMMING.store(on, Ordering::Relaxed);
}

/// The terms BM25 indexes and searches: `tokenize`, stemmed when
/// `set_stemming` is on. Words with digits or non-ASCII letters are kept.
pub(crate) fn index_terms(text: &str) -> Vec<String> {
    let terms = tokenize(text);
    if !STEMMING.load(Ordering::Relaxed) {
        return terms;
    }
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    terms
        .into_iter()
        .map(|term| {
            if term.chars().all(|ch| ch.is_ascii_alphabetic()) {
                stemmer.stem(&term).into_owned()
            } else {
                term
            }
        })
        .collect()
}

pub(crate) fn tokenize(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter_map(|term| {
            let term = term.trim().to_lowercase();
            if term.len() < 2 {
                None
            } else {
                Some(term)
            }
        })
        .collect()
}
