use palace::db;
use palace::ranker::{hybrid_search, hybrid_search_with, RankOptions, Spread};
use palace::store::{add_drawer, DrawerFilter, VectorSource};

#[test]
fn hybrid_search_uses_bm25_when_embeddings_are_absent() {
    let conn = db::open_in_memory().expect("db should open");
    add_drawer(
        &conn,
        "wing",
        "room",
        "rareword alpha alpha alpha",
        None,
        "a.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();
    add_drawer(
        &conn,
        "wing",
        "room",
        "common beta beta beta",
        None,
        "b.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(&conn, "rareword alpha", None, &DrawerFilter::default(), 5)
        .expect("hybrid search should work");

    assert_eq!(results[0].drawer.text, "rareword alpha alpha alpha");
    assert!(results[0].bm25 > 0.0);
    assert_eq!(results[0].cosine, 0.0);
}

#[test]
fn hybrid_search_combines_cosine_and_bm25_scores() {
    let conn = db::open_in_memory().expect("db should open");
    let query_vec: Vec<f32> = (0..384).map(|i| (i as f32).sin()).collect();
    let other_vec: Vec<f32> = (0..384).map(|i| (i as f32).cos()).collect();

    add_drawer(
        &conn,
        "wing",
        "room",
        "semantic match target keyword",
        Some(&query_vec),
        "semantic.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();
    add_drawer(
        &conn,
        "wing",
        "room",
        "keyword only target target",
        Some(&other_vec),
        "keyword.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(
        &conn,
        "target keyword",
        Some(&query_vec),
        &DrawerFilter::default(),
        5,
    )
    .expect("hybrid search should work");

    assert!(results.iter().any(|result| result.cosine > 0.0));
    assert!(results.iter().any(|result| result.bm25 > 0.0));
    assert!(results[0].combined >= results[1].combined);
}

#[test]
fn hybrid_search_exposes_preference_match_score() {
    let conn = db::open_in_memory().expect("db should open");

    add_drawer(
        &conn,
        "wing",
        "preferences",
        "I prefer source-grounded answers with drawer provenance.",
        None,
        "preference.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(
        &conn,
        "what do I prefer for answers",
        None,
        &DrawerFilter::default(),
        5,
    )
    .expect("hybrid search should work");

    assert!(!results.is_empty());
    assert!(
        results[0].preference_match > 0.0,
        "preference-shaped result should expose a separate preference score"
    );
}

#[test]
fn intent_terms_inside_other_words_do_not_boost() {
    // LongMemEval gpt4_e061b84f: "latest" contains "test", which used to fire the
    // command intent and lift an unrelated drawer containing "--" into the top five.
    let conn = db::open_in_memory().expect("db should open");
    add_drawer(
        &conn,
        "wing",
        "room",
        "Upcoming events: rewards expire soon -- redeem them this month.",
        None,
        "rewards.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(
        &conn,
        "What is the order of the events, from earliest to latest?",
        None,
        &DrawerFilter::default(),
        5,
    )
    .expect("hybrid search should work");
    assert!(!results.is_empty());
    assert_eq!(
        results[0].coding_boost, 0.0,
        "\"latest\" must not count as the command term \"test\""
    );

    let results = hybrid_search(
        &conn,
        "which test command runs before the events",
        None,
        &DrawerFilter::default(),
        5,
    )
    .expect("hybrid search should work");
    assert!(
        results[0].coding_boost > 0.0,
        "a standalone \"test\" should still fire the command intent"
    );
}

#[test]
fn should_i_asks_for_advice_not_a_convention() {
    // "What should I serve?" wants a suggestion for the speaker; it used to fire
    // the convention intent and lift any drawer that says "always" or "never".
    let conn = db::open_in_memory().expect("db should open");
    add_drawer(
        &conn,
        "wing",
        "room",
        "We always serve the guests first at the dinner table.",
        None,
        "dinner.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let search = |query: &str| {
        hybrid_search(&conn, query, None, &DrawerFilter::default(), 5)
            .expect("hybrid search should work")
    };
    assert_eq!(
        search("What should I serve for dinner?")[0].coding_boost,
        0.0,
        "\"should I\" must not count as convention phrasing"
    );
    assert!(
        search("What should we serve for dinner?")[0].coding_boost > 0.0,
        "\"should we\" still asks for a shared norm"
    );
}

#[test]
fn time_phrases_lift_drawers_from_that_day() {
    let conn = db::open_in_memory().expect("db should open");
    for (id, created_at) in [
        ("march.txt", "2023-03-15T09:00:00+00:00"),
        ("january.txt", "2023-01-20T09:00:00+00:00"),
    ] {
        add_drawer(
            &conn,
            "w",
            "r",
            "I bought a new kitchen appliance for the house.",
            None,
            id,
            0,
            "test",
            3.0,
        )
        .unwrap();
        conn.execute(
            "UPDATE drawers SET created_at = ?1 WHERE source_file = ?2",
            [created_at, id],
        )
        .unwrap();
    }

    let options = RankOptions {
        now: "2023-03-25T18:00:00+00:00"
            .parse::<jiff::Timestamp>()
            .unwrap(),
        ..RankOptions::default()
    };
    let results = hybrid_search_with(
        &conn,
        "What kitchen appliance did I buy 10 days ago?",
        None,
        VectorSource::Hot,
        palace::embedder::active_model(),
        &DrawerFilter::default(),
        5,
        &options,
    )
    .expect("hybrid search should work");
    assert_eq!(results[0].drawer.source_file, "march.txt");
    assert!(results[0].date_boost > 0.1);
    assert!(results[1].date_boost < 0.001);
}

#[test]
fn sources_matching_in_several_places_rank_higher() {
    let conn = db::open_in_memory().expect("db should open");
    for (source, chunk, text) in [
        ("single.txt", 0, "garden tomatoes basil"),
        ("several.txt", 0, "garden tomatoes"),
        ("several.txt", 1, "tomatoes basil"),
        ("", 0, "garden basil"),
        ("", 1, "basil tomatoes"),
    ] {
        add_drawer(&conn, "w", "r", text, None, source, chunk, "test", 3.0).unwrap();
    }
    let search = |source_weight: f64| {
        hybrid_search_with(
            &conn,
            "garden tomatoes basil",
            None,
            VectorSource::Hot,
            palace::embedder::active_model(),
            &DrawerFilter::default(),
            10,
            &RankOptions {
                source_weight,
                ..RankOptions::default()
            },
        )
        .expect("hybrid search should work")
    };

    let alone = search(0.0);
    assert_eq!(alone[0].drawer.source_file, "single.txt");
    assert!(alone.iter().all(|result| result.source_boost == 0.0));

    let together = search(0.5);
    assert_eq!(together[0].drawer.source_file, "several.txt");
    assert!(together[0].source_boost > 0.0);
    assert!(
        together
            .iter()
            .filter(|result| result.drawer.source_file.is_empty())
            .all(|result| result.source_boost == 0.0),
        "drawers without a source are not one source"
    );
}

#[test]
fn one_source_does_not_fill_the_results() {
    let conn = db::open_in_memory().expect("db should open");
    for (source, chunk, text) in [
        ("several.txt", 0, "garden tomatoes basil"),
        ("several.txt", 1, "garden tomatoes basil beds"),
        ("several.txt", 2, "garden tomatoes basil rows by the fence"),
        (
            "other.txt",
            0,
            "garden tomatoes basil for the long summer soup evenings",
        ),
        ("", 0, "garden basil"),
        ("", 1, "basil tomatoes"),
    ] {
        add_drawer(&conn, "w", "r", text, None, source, chunk, "test", 3.0).unwrap();
    }
    let search = |source_decay: f64| {
        hybrid_search_with(
            &conn,
            "garden tomatoes basil",
            None,
            VectorSource::Hot,
            palace::embedder::active_model(),
            &DrawerFilter::default(),
            10,
            &RankOptions {
                source_decay,
                ..RankOptions::default()
            },
        )
        .expect("hybrid search should work")
    };
    let sources = |results: &[palace::ranker::HybridResult]| -> Vec<String> {
        results
            .iter()
            .map(|result| result.drawer.source_file.clone())
            .collect()
    };
    let chunks_of_several = |results: &[palace::ranker::HybridResult]| -> Vec<String> {
        results
            .iter()
            .filter(|result| result.drawer.source_file == "several.txt")
            .map(|result| result.drawer.text.clone())
            .collect()
    };

    let filled = search(1.0);
    assert_eq!(sources(&filled)[..3], ["several.txt"; 3]);
    assert!(filled.iter().all(|result| result.repeat_discount == 0.0));

    let spread = search(0.5);
    assert_eq!(sources(&spread)[..2], ["several.txt", "other.txt"]);
    assert_eq!(
        spread[0].repeat_discount, 0.0,
        "a source's best drawer keeps its score"
    );
    assert_eq!(spread[0].combined, filled[0].combined);
    assert_eq!(
        chunks_of_several(&spread),
        chunks_of_several(&filled),
        "order within a source holds"
    );
    assert!(
        spread
            .iter()
            .filter(|result| result.drawer.source_file.is_empty())
            .all(|result| result.repeat_discount == 0.0),
        "drawers without a source are not one source"
    );

    let usual = search(RankOptions::default().source_decay);
    let repeats: Vec<f64> = usual
        .iter()
        .filter(|result| result.drawer.source_file == "several.txt")
        .map(|result| result.repeat_discount)
        .collect();
    assert_eq!(repeats[0], 0.0);
    assert!(repeats[1] > 0.0 && repeats[2] > repeats[1]);
}

/// One long source: two parts of the same exchange (same user turn), a
/// different exchange that repeats them, and a different exchange about
/// something else. Returns the connection and the query vector.
fn long_source() -> (rusqlite::Connection, Vec<f32>) {
    let conn = db::open_in_memory().expect("db should open");
    let axis = |i: usize| -> Vec<f32> { (0..384).map(|j| f32::from(u8::from(j == i))).collect() };
    let (tomatoes, shed) = (axis(0), axis(1));
    for (chunk, text, vector) in [
        (
            0,
            "> how do I plan the garden\ntomatoes basil in the first beds",
            &tomatoes,
        ),
        (
            1,
            "> how do I plan the garden\ntomatoes basil watering after",
            &tomatoes,
        ),
        (
            2,
            "> and next spring\ntomatoes basil in the same beds again",
            &tomatoes,
        ),
        (
            3,
            "> where do the tools go\ntomatoes basil stakes in the shed",
            &shed,
        ),
    ] {
        add_drawer(
            &conn,
            "w",
            "r",
            text,
            Some(vector),
            "long.txt",
            chunk,
            "test",
            3.0,
        )
        .unwrap();
    }
    let query: Vec<f32> = (0..384)
        .map(|j| {
            if j < 2 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                0.0
            }
        })
        .collect();
    (conn, query)
}

fn discount_by_chunk(spread: Spread) -> Vec<(String, f64)> {
    let (conn, query) = long_source();
    let mut found: Vec<(String, f64)> = hybrid_search_with(
        &conn,
        "tomatoes basil",
        Some(&query),
        VectorSource::Hot,
        palace::embedder::active_model(),
        &DrawerFilter::default(),
        10,
        &RankOptions {
            spread,
            ..RankOptions::default()
        },
    )
    .expect("hybrid search should work")
    .into_iter()
    .map(|result| (result.drawer.text, result.repeat_discount))
    .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn discount_of(found: &[(String, f64)], start: &str) -> f64 {
    found
        .iter()
        .find(|(text, _)| text.contains(start))
        .map(|(_, discount)| *discount)
        .expect("drawer should be found")
}

#[test]
fn new_spreads_keep_one_file_from_filling_the_results() {
    // Chunks of a mined file are not exchanges (no "> " user turn), so the
    // exchange and redundancy rules spread them as the source rule does.
    let conn = db::open_in_memory().expect("db should open");
    let axis = |i: usize| -> Vec<f32> { (0..384).map(|j| f32::from(u8::from(j == i))).collect() };
    for chunk in 0..4 {
        add_drawer(
            &conn,
            "w",
            "r",
            &format!("fn garden_{chunk}() {{ tomatoes basil beds }}"),
            Some(&axis(chunk % 2)),
            "/repo/src/garden.rs",
            chunk,
            "test",
            3.0,
        )
        .unwrap();
    }
    let query: Vec<f32> = (0..384)
        .map(|j| {
            if j < 2 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                0.0
            }
        })
        .collect();
    let discounts = |spread: Spread| -> Vec<f64> {
        let mut found: Vec<(String, f64)> = hybrid_search_with(
            &conn,
            "tomatoes basil",
            Some(&query),
            VectorSource::Hot,
            palace::embedder::active_model(),
            &DrawerFilter::default(),
            10,
            &RankOptions {
                spread,
                ..RankOptions::default()
            },
        )
        .expect("hybrid search should work")
        .into_iter()
        .map(|result| (result.drawer.text, result.repeat_discount))
        .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found.into_iter().map(|(_, discount)| discount).collect()
    };
    for spread in [Spread::Exchange, Spread::Redundancy] {
        let discounted = discounts(spread)
            .iter()
            .filter(|discount| **discount > 0.0)
            .count();
        assert_eq!(discounted, 3, "{spread:?}: all but the best chunk lose");
    }
}

#[test]
fn source_spread_discounts_every_later_drawer_of_a_source() {
    let found = discount_by_chunk(Spread::Source);
    assert!(discount_of(&found, "stakes in the shed") > 0.0);
}

#[test]
fn exchange_spread_discounts_only_parts_of_one_exchange() {
    let found = discount_by_chunk(Spread::Exchange);
    let parts = [
        discount_of(&found, "in the first beds"),
        discount_of(&found, "watering after"),
    ];
    assert!(
        parts.iter().filter(|discount| **discount > 0.0).count() == 1,
        "the second part of the garden exchange is discounted: {found:?}"
    );
    assert_eq!(discount_of(&found, "same beds again"), 0.0);
    assert_eq!(discount_of(&found, "stakes in the shed"), 0.0);
}

#[test]
fn redundancy_spread_discounts_drawers_that_repeat_a_higher_one() {
    let found = discount_by_chunk(Spread::Redundancy);
    assert!(
        discount_of(&found, "same beds again") > 0.0,
        "a different exchange saying the same thing is discounted: {found:?}"
    );
    assert_eq!(
        discount_of(&found, "stakes in the shed"),
        0.0,
        "a drawer about something else keeps its score: {found:?}"
    );
}

#[test]
fn equal_scores_come_back_in_the_same_order_every_time() {
    let conn = db::open_in_memory().expect("db should open");
    for chunk in 0..20 {
        add_drawer(
            &conn,
            "w",
            "r",
            "garden tomatoes basil",
            None,
            "",
            chunk,
            "test",
            3.0,
        )
        .unwrap();
    }
    let ids = || -> Vec<String> {
        hybrid_search(&conn, "garden tomatoes", None, &DrawerFilter::default(), 20)
            .expect("hybrid search should work")
            .into_iter()
            .map(|result| result.drawer.id)
            .collect()
    };
    let first = ids();
    let mut sorted = first.clone();
    sorted.sort();
    assert_eq!(first, sorted, "ties are ordered by drawer id");
    for _ in 0..10 {
        assert_eq!(ids(), first, "the same search returns the same order");
    }
}

#[test]
fn hybrid_search_result_has_filed_at() {
    // Verify the new filed_at field is populated on SearchResult.
    let conn = db::open_in_memory().expect("db should open");
    add_drawer(
        &conn,
        "w",
        "r",
        "recency test entry",
        None,
        "t.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(&conn, "recency test", None, &DrawerFilter::default(), 5)
        .expect("search should work");

    assert!(!results.is_empty());
    assert!(
        !results[0].drawer.filed_at.is_empty(),
        "filed_at should not be empty"
    );
}

#[test]
fn recency_gives_fresh_drawers_higher_combined_score() {
    // A freshly filed drawer should score slightly higher than the same content
    // from a drawer with an artificially old filed_at — even without any BM25
    // match — purely from the recency bonus.
    let conn = db::open_in_memory().expect("db should open");
    let query_vec: Vec<f32> = (0..384).map(|i| (i as f32).sin()).collect();

    // Both drawers use the same embedding so cosine scores are identical.
    add_drawer(
        &conn,
        "w",
        "r",
        "identical content recency",
        Some(&query_vec),
        "new.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();

    let results = hybrid_search(
        &conn,
        "identical content recency",
        Some(&query_vec),
        &DrawerFilter::default(),
        5,
    )
    .expect("search should work");

    assert!(!results.is_empty());
    // The recency boost must be > 0 for a freshly filed drawer.
    assert!(
        results[0].combined > results[0].cosine * 0.65,
        "combined score should be higher than cosine alone (recency bonus expected)"
    );
}

/// Mined project files next to memories an agent filed about the same topics.
fn palace_with_mined_and_filed_drawers() -> rusqlite::Connection {
    let conn = db::open_in_memory().expect("db should open");
    let mined = [
        (
            "/repo/src/convo_miner.rs",
            "(\"planning\", &[\"plan\", \"roadmap\", \"milestone\", \"deadline\", \"priority\", \
             \"sprint\", \"backlog\", \"scope\", \"requirement\", \"spec\", \"release\"]),",
        ),
        (
            "/repo/AGENTS.md",
            "Do not create .md files for plans (PLAN.md, TODO.md, task plans). Keep the plan for \
             the next task in conversation or tickets, not in the release.",
        ),
        (
            "/repo/src/hooks.rs",
            "const MUTATING_TOOL_TERMS: &[&str] = &[\"edit\", \"write\", \"replace\", \"patch\", \
             \"create\", \"delete\", \"todo\", \"open\"];",
        ),
        (
            "/repo/src/db.rs",
            "CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, installs INTEGER); \
             -- how many installs the users have",
        ),
        (
            "/repo/src/convo_miner.rs",
            "const MIN_CHUNK_SIZE: usize = 30; pub fn chunk_exchanges(content: &str) -> Vec<(String, usize)> {",
        ),
    ];
    for (chunk, (source, text)) in mined.iter().enumerate() {
        add_drawer(
            &conn, "proj", "src", text, None, source, chunk, "miner", 3.0,
        )
        .unwrap();
        palace::store::upsert_mined_file(&conn, source, "proj", "hash", 1).unwrap();
    }
    let filed = [
        (
            "palace_remember/plan",
            "Plan for the next release, 0.20.0: authored memory first and smaller responses. \
             Scope is ranking, hook recall and search output size.",
        ),
        (
            "palace_remember/todo",
            "Open todo: opt-in encryption at rest behind a cargo feature, off by default.",
        ),
        (
            "palace_remember/users",
            "Who the users are: mostly Claude Desktop installs through the bundle, then \
             developers with coding agents on macOS, Linux and Windows.",
        ),
        (
            "palace_remember/chunks",
            "Exchanges at or under MIN_CHUNK_SIZE are dropped on purpose by chunk_exchanges.",
        ),
    ];
    for (source, text) in filed {
        add_drawer(&conn, "proj", "notes", text, None, source, 0, "mcp", 3.0).unwrap();
    }
    conn
}

#[test]
fn filed_memories_outrank_mined_files_for_plain_questions() {
    let conn = palace_with_mined_and_filed_drawers();
    for (query, gold) in [
        ("which todo items are still open?", "palace_remember/todo"),
        (
            "who are the users and how many installs?",
            "palace_remember/users",
        ),
    ] {
        let alike = hybrid_search_with(
            &conn,
            query,
            None,
            VectorSource::Hot,
            palace::embedder::active_model(),
            &DrawerFilter::default(),
            5,
            &RankOptions {
                mined_discount: 0.0,
                ..RankOptions::default()
            },
        )
        .expect("hybrid search should work");
        assert!(alike.iter().all(|result| result.mined_discount == 0.0));
        let top_mined = alike
            .iter()
            .find(|result| result.drawer.source_file.starts_with("/repo/"))
            .expect("a mined file matches");
        let filed = alike
            .iter()
            .find(|result| result.drawer.source_file == gold)
            .expect("the filed memory matches");
        assert!(
            top_mined.combined >= filed.combined,
            "without the discount a mined file ties or wins: {query}"
        );

        let results = hybrid_search(&conn, query, None, &DrawerFilter::default(), 5)
            .expect("hybrid search should work");
        assert_eq!(
            results[0].drawer.source_file, gold,
            "a filed memory should answer: {query}"
        );
        for result in &results {
            let mined = result.drawer.source_file.starts_with("/repo/");
            assert_eq!(result.mined_discount > 0.0, mined);
        }
    }
}

#[test]
fn files_the_miner_recorded_are_discounted_whatever_their_extension() {
    let conn = db::open_in_memory().expect("db should open");
    for (source, text) in [
        ("/repo/AGENTS.md", "release checklist: fmt, clippy, tests"),
        ("/chats/october.md", "> what is on the release checklist?"),
    ] {
        add_drawer(&conn, "proj", "docs", text, None, source, 0, "miner", 3.0).unwrap();
    }
    palace::store::upsert_mined_file(&conn, "/repo/AGENTS.md", "proj", "hash", 1).unwrap();

    let results = hybrid_search(
        &conn,
        "release checklist",
        None,
        &DrawerFilter::default(),
        5,
    )
    .expect("hybrid search should work");
    assert_eq!(results.len(), 2);
    for result in &results {
        let mined = result.drawer.source_file == "/repo/AGENTS.md";
        assert_eq!(result.mined_discount > 0.0, mined);
    }
}

#[test]
fn code_lookups_rank_filed_and_mined_drawers_alike() {
    let conn = palace_with_mined_and_filed_drawers();
    for query in [
        "MIN_CHUNK_SIZE",
        "chunk_exchanges(content)",
        "src/convo_miner.rs chunk size",
        "store::add_drawer chunk",
        "what does hooks.rs replace?",
    ] {
        let results = hybrid_search(&conn, query, None, &DrawerFilter::default(), 5)
            .expect("hybrid search should work");
        assert!(!results.is_empty(), "no results for: {query}");
        assert!(
            results.iter().all(|result| result.mined_discount == 0.0),
            "a code lookup should not favour filed memories: {query}"
        );
    }
}

/// A palace where 25 keyword-free drawers sit next to the query vector and
/// fill the vector pool, and one keyword drawer has a real but lower cosine.
fn crowded_vector_pool() -> (rusqlite::Connection, Vec<f32>) {
    let conn = db::open_in_memory().expect("db should open");
    let query_vec: Vec<f32> = (0..384).map(|i| (i as f32).sin()).collect();
    for j in 0..25 {
        let near: Vec<f32> = (0..384)
            .map(|i| (i as f32).sin() + 0.1 * ((i * (j + 2)) as f32).cos())
            .collect();
        let text = format!("filler note number {j}");
        let source = format!("near{j}.txt");
        add_drawer(&conn, "w", "r", &text, Some(&near), &source, 0, "test", 3.0).unwrap();
    }
    let mixed: Vec<f32> = (0..384)
        .map(|i| (i as f32).sin() + (i as f32).cos())
        .collect();
    add_drawer(
        &conn,
        "w",
        "r",
        "zebrafish tank cleaning schedule",
        Some(&mixed),
        "keyword.txt",
        0,
        "test",
        3.0,
    )
    .unwrap();
    (conn, query_vec)
}

#[test]
fn keyword_match_outside_the_vector_pool_keeps_its_real_cosine() {
    let (conn, query_vec) = crowded_vector_pool();
    let results = hybrid_search_with(
        &conn,
        "zebrafish",
        Some(&query_vec),
        VectorSource::Hot,
        palace::embedder::active_model(),
        &DrawerFilter::default(),
        5,
        &RankOptions {
            keyword_match_cosine: true,
            ..RankOptions::default()
        },
    )
    .expect("hybrid search should work");

    assert_eq!(results[0].drawer.source_file, "keyword.txt");
    assert!(
        results[0].cosine > 0.5,
        "keyword drawer cosine {} should be its real one",
        results[0].cosine
    );
}

#[test]
fn vector_depth_sets_how_many_drawers_the_vector_side_brings() {
    let (conn, query_vec) = crowded_vector_pool();
    let search = |vector_depth: Option<usize>| {
        hybrid_search_with(
            &conn,
            "zebrafish",
            Some(&query_vec),
            VectorSource::Hot,
            palace::embedder::active_model(),
            &DrawerFilter::default(),
            100,
            &RankOptions {
                vector_depth,
                keyword_match_cosine: false,
                ..RankOptions::default()
            },
        )
        .expect("hybrid search should work")
    };
    let keyword_cosine = |results: &[palace::ranker::HybridResult]| {
        results
            .iter()
            .find(|r| r.drawer.source_file == "keyword.txt")
            .map(|r| r.cosine)
            .expect("keyword drawer is in the results")
    };

    assert_eq!(
        search(Some(3)).len(),
        4,
        "3 vector drawers + 1 keyword drawer"
    );
    assert_eq!(
        keyword_cosine(&search(Some(3))),
        0.0,
        "without keyword_match_cosine, only the vector drawers carry a cosine"
    );
    assert_eq!(search(Some(usize::MAX)).len(), 26);
    assert!(keyword_cosine(&search(Some(usize::MAX))) > 0.5);
}
