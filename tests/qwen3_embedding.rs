//! Qwen3-Embedding-0.6B end to end: tokenizer, decoder inputs, last-token
//! pooling and the query instruction. Ignored by default because the model
//! is a 2.4 GB download. Run with
//! `cargo test --release --test qwen3_embedding -- --ignored`, and with
//! `PALACE_EMBED_GPU=0` set to check the GPU path (Windows).

use palace::embedder::{embed_documents_with, embed_query_with};
use palace::embedding_models::find;

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
#[ignore = "downloads Qwen3-Embedding-0.6B (2.4 GB)"]
fn qwen3_ranks_the_answering_note_first() {
    let spec = find("qwen3-0.6b").expect("qwen3 entry");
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

#[test]
#[ignore = "downloads Qwen3-Embedding-0.6B (2.4 GB)"]
fn qwen3_vectors_do_not_depend_on_batch_neighbours() {
    let spec = find("qwen3-0.6b").expect("qwen3 entry");
    let short = "short note";
    let long = "The palace keeps verbatim drawers and ranks them. ".repeat(30);
    let together = embed_documents_with(spec, &[short, long.as_str()]).expect("batch");
    let alone = embed_documents_with(spec, &[short]).expect("single");
    let similarity = cosine(&together[0], &alone[0]);
    assert!(similarity > 0.9999, "cosine {similarity}");
}
