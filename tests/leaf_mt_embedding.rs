//! LEAF-MT end to end: the ONNX file with external weights, its named
//! output, and the query prefix. Ignored by default because it downloads the
//! model (24 MB). Run with
//! `cargo test --release --test leaf_mt_embedding -- --ignored`.

use palace::embedder::{embed_documents_with, embed_query_with};
use palace::embedding_models::find;

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
#[ignore = "downloads mdbr-leaf-mt (24 MB)"]
fn leaf_mt_ranks_the_answering_note_first() {
    let spec = find("leaf-mt-q8").expect("leaf-mt entry");
    let notes = [
        "We moved the palace database to WAL mode so readers never block the miner.",
        "Lunch on Friday is at the Thai place near the station.",
        "The release workflow builds Windows ARM64 and Linux x86_64 archives.",
    ];
    let docs = embed_documents_with(spec, &notes).expect("documents");
    assert_eq!(docs.len(), notes.len());
    for vector in &docs {
        assert_eq!(vector.len(), spec.dim);
        let norm: f32 = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-3, "norm {norm}");
    }
    let query = embed_query_with(spec, "why don't searches block while mining?").expect("query");
    let scores: Vec<f32> = docs.iter().map(|d| cosine(&query, d)).collect();
    assert!(
        scores[0] > scores[1] && scores[0] > scores[2],
        "scores {scores:?}"
    );
}
