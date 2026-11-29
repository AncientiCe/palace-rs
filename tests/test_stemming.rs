//! Stemmed keyword terms, an experiment switch (`ranker::set_stemming`). It
//! is process-wide, so these tests live in their own test binary.

use palace::db;
use palace::ranker::{hybrid_search, set_stemming};
use palace::store::{add_drawer, DrawerFilter};

#[test]
fn stemming_matches_other_forms_of_a_word() {
    let search = |stem: bool| -> Vec<String> {
        set_stemming(stem);
        let conn = db::open_in_memory().expect("db should open");
        for (source, text) in [
            ("a.txt", "Melanie painted a sunrise over the lake"),
            ("b.txt", "Caroline went hiking in the hills"),
        ] {
            add_drawer(&conn, "w", "r", text, None, source, 0, "test", 3.0).unwrap();
        }
        hybrid_search(&conn, "paintings", None, &DrawerFilter::default(), 5)
            .expect("search")
            .into_iter()
            .filter(|result| result.bm25 > 0.0)
            .map(|result| result.drawer.source_file)
            .collect()
    };
    assert!(
        search(false).is_empty(),
        "plain terms: paintings is not painted"
    );
    assert_eq!(search(true), vec!["a.txt"], "stemmed: both are paint");
    set_stemming(false);
}
