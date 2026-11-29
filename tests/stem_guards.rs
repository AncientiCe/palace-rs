//! Stemmed keyword terms on the checks that sank stemming before: the
//! coding-agent eval (hybrid, with embeddings) and known-item probes over a
//! real palace. Opt-in, since it needs a palace and the embedding model:
//!
//! ```text
//! PALACE_STEM_GUARD_DB=~/.palace/palace/palace.db \
//!   cargo test --release --test stem_guards -- --nocapture
//! ```
//!
//! Stemming changes stored index terms, so each run copies the palace into
//! memory and indexes it afresh, without and then with stemming. The switch
//! is process-wide; this file is its own test binary and runs one test.

mod common;

use common::coding_eval::{DOCS, QUESTIONS};
use palace::embedding_eval::{known_item_probe, Rng};
use palace::ranker::{hybrid_search_in, set_stemming};
use palace::store::{add_drawer, add_drawer_with_id, DrawerFilter, VectorSource};
use rusqlite::{Connection, OpenFlags};

const SEED: u64 = 4040;
const PROBES: usize = 300;

/// R@1 and R@5 of `cases` (query, query vector, gold id) on `conn`, where
/// `gold_of` reads the id a result is scored by.
fn score(
    conn: &Connection,
    cases: &[(String, Vec<f32>, String)],
    gold_of: impl Fn(&palace::ranker::HybridResult) -> String,
) -> (usize, usize) {
    let model = palace::embedder::active_model();
    let (mut top1, mut top5) = (0, 0);
    for (query, vector, gold) in cases {
        let results = hybrid_search_in(
            conn,
            query,
            Some(vector),
            VectorSource::Hot,
            model,
            &DrawerFilter::default(),
            5,
        )
        .expect("search");
        top1 += usize::from(results.first().is_some_and(|r| &gold_of(r) == gold));
        top5 += usize::from(results.iter().any(|r| &gold_of(r) == gold));
    }
    (top1, top5)
}

#[test]
fn stemming_on_the_coding_eval_and_a_real_palace() {
    let Ok(path) = std::env::var("PALACE_STEM_GUARD_DB") else {
        eprintln!("PALACE_STEM_GUARD_DB not set; skipping");
        return;
    };
    let model = palace::embedder::active_model();

    let doc_vectors = palace::embedder::embed_documents_with(
        model,
        &DOCS.iter().map(|doc| doc.text).collect::<Vec<_>>(),
    )
    .expect("embed eval docs");
    let coding_cases: Vec<(String, Vec<f32>, String)> = QUESTIONS
        .iter()
        .map(|q| {
            let vector = palace::embedder::embed_query_with(model, q.query).expect("embed");
            (q.query.to_string(), vector, q.gold_source.to_string())
        })
        .collect();

    let live = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open palace read-only");
    let drawers: Vec<(String, String, String, String, String)> = live
        .prepare("SELECT id, wing, room, content, source_file FROM drawers ORDER BY id")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect()
        })
        .expect("list drawers");
    let by_id: std::collections::HashMap<String, Vec<f32>> = live
        .prepare("SELECT id, embedding FROM drawers WHERE embedding IS NOT NULL")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    palace::embedder::blob_to_vec(&row.get::<_, Vec<u8>>(1)?),
                ))
            })?
            .collect()
        })
        .expect("read vectors");
    let mut rng = Rng::new(SEED);
    let mut probe_cases = Vec::new();
    for index in rng.sample_indices(drawers.len(), drawers.len()) {
        if probe_cases.len() == PROBES {
            break;
        }
        let (id, _, _, content, _) = &drawers[index];
        if let Some(query) = known_item_probe(content, &mut rng) {
            let vector = palace::embedder::embed_query_with(model, &query).expect("embed");
            probe_cases.push((query, vector, id.clone()));
        }
    }

    for stem in [false, true] {
        set_stemming(stem);
        let coding = palace::db::open_in_memory().expect("db");
        for (doc, vector) in DOCS.iter().zip(&doc_vectors) {
            add_drawer(
                &coding,
                "palace_rs",
                doc.room,
                doc.text,
                Some(vector),
                doc.id,
                0,
                "eval",
                3.0,
            )
            .expect("add eval drawer");
        }
        let (c1, c5) = score(&coding, &coding_cases, |r| r.drawer.source_file.clone());

        let palace = palace::db::open_in_memory().expect("db");
        for (id, wing, room, content, source) in &drawers {
            add_drawer_with_id(
                &palace,
                id,
                wing,
                room,
                content,
                by_id.get(id).map(Vec::as_slice),
                source,
                "guard",
                None,
            )
            .expect("copy drawer");
        }
        let (p1, p5) = score(&palace, &probe_cases, |r| r.drawer.id.clone());
        eprintln!(
            "stemming {}: coding eval R@1/R@5 {c1}/{c5} of {} | real palace probes R@1/R@5 {p1}/{p5} of {} ({} drawers)",
            if stem { "on " } else { "off" },
            coding_cases.len(),
            probe_cases.len(),
            drawers.len()
        );
        assert!(c5 > 0 && p5 > 0);
    }
    set_stemming(false);
}
