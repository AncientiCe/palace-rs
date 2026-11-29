//! Spreading rules on a real palace: known-item probes over every drawer,
//! searched with each `Spread`. Opt-in, since it needs a palace and the
//! embedding model:
//!
//! ```text
//! PALACE_SPREAD_GUARD_DB=~/.palace/palace/palace.db \
//!   cargo test --release --test spread_guards -- --nocapture
//! ```
//!
//! The palace is opened read-only. Each probe is an inner sentence of a
//! sampled drawer with some words dropped (`known_item_probe`); a hit is that
//! drawer in the top 1 or 5. Also reported: how many distinct sources fill
//! the top 5, so a rule that lets one source flood the results shows up.

use palace::embedding_eval::{known_item_probe, Rng};
use palace::ranker::{hybrid_search_with, RankOptions, Spread};
use palace::store::{load_vectors, DrawerFilter, VectorSource};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;

const SEED: u64 = 4040;
const PROBES: usize = 300;

#[test]
fn spread_rules_on_a_real_palace() {
    let Ok(path) = std::env::var("PALACE_SPREAD_GUARD_DB") else {
        eprintln!("PALACE_SPREAD_GUARD_DB not set; skipping");
        return;
    };
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open palace read-only");
    let drawers: Vec<(String, String, String)> = conn
        .prepare("SELECT id, content, source_file FROM drawers ORDER BY id")
        .and_then(|mut stmt| {
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        })
        .expect("list drawers");
    let loaded =
        load_vectors(&conn, VectorSource::Hot, &DrawerFilter::default()).expect("load vectors");
    let model = palace::embedder::active_model();

    let mut rng = Rng::new(SEED);
    let mut probes: Vec<(String, String, bool)> = Vec::new();
    for index in rng.sample_indices(drawers.len(), drawers.len()) {
        if probes.len() == PROBES {
            break;
        }
        let (id, content, _) = &drawers[index];
        if let Some(query) = known_item_probe(content, &mut rng) {
            probes.push((query, id.clone(), content.starts_with("> ")));
        }
    }
    let vectors: Vec<Vec<f32>> = probes
        .iter()
        .map(|(query, _, _)| palace::embedder::embed_query_with(model, query).expect("embed"))
        .collect();

    eprintln!(
        "palace: {} drawers, {} vectors; {} probes ({} on conversation exchanges)",
        drawers.len(),
        loaded.len(),
        probes.len(),
        probes.iter().filter(|(_, _, convo)| *convo).count()
    );
    for spread in [Spread::Source, Spread::Redundancy, Spread::Exchange] {
        let (mut top1, mut top5, mut convo1, mut convo5, mut sources) = (0, 0, 0, 0, 0usize);
        let started = std::time::Instant::now();
        for ((query, gold, convo), vector) in probes.iter().zip(&vectors) {
            let results = hybrid_search_with(
                &conn,
                query,
                Some(vector),
                VectorSource::Loaded(&loaded),
                model,
                &DrawerFilter::default(),
                5,
                &RankOptions {
                    spread,
                    ..RankOptions::default()
                },
            )
            .expect("search");
            let at1 = results.first().is_some_and(|r| &r.drawer.id == gold);
            let at5 = results.iter().any(|r| &r.drawer.id == gold);
            top1 += usize::from(at1);
            top5 += usize::from(at5);
            if *convo {
                convo1 += usize::from(at1);
                convo5 += usize::from(at5);
            }
            sources += results
                .iter()
                .map(|r| r.drawer.source_file.as_str())
                .collect::<HashSet<_>>()
                .len();
        }
        let n = probes.len() as f64;
        eprintln!(
            "{spread:?}: R@1 {top1} ({:.3}) R@5 {top5} ({:.3}) | on exchanges R@1 {convo1} R@5 {convo5} | distinct sources in top 5 {:.2} | {:.0} ms/search",
            top1 as f64 / n,
            top5 as f64 / n,
            sources as f64 / n,
            started.elapsed().as_secs_f64() * 1000.0 / n
        );
        assert!(top5 > 0, "{spread:?} found nothing");
    }
}
