//! Retrieval benchmark adapters and runner.
//!
//! This module is intentionally behind the non-default `benchmarks` feature.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use crate::embedding_models::ModelSpec;
use crate::evidence::{score_turns, EvidenceTurn, TurnScores, TurnSummary};
use crate::ranker::{hybrid_search_with, RankOptions, Spread};
use crate::store::{add_drawer_with_id, DrawerFilter, VectorSource};

const TOP_K: usize = 10;

/// Document vectors keyed by a hash of the text. LongMemEval haystacks share
/// about a fifth of their sessions, so each distinct text is embedded once
/// per run; with a directory, once per recipe across runs, since S takes
/// about 25 minutes to embed and M about 90.
///
/// A recipe names everything that shapes a vector (model, sequence length) and gets its own file, `<dir>/<recipe>.vectors`:
/// records of a little-endian u64 text key, u32 dimension and f32 values,
/// appended by [`VectorCache::flush`].
pub struct VectorCache {
    path: Option<std::path::PathBuf>,
    vectors: HashMap<u64, Vec<f32>>,
    pending: Vec<u64>,
}

impl VectorCache {
    /// Load the recipe's vectors from `dir`, or start an in-memory cache
    /// when `dir` is `None`. A torn last record (an interrupted flush) is
    /// ignored.
    pub fn open(dir: Option<&Path>, recipe: &str) -> Result<Self> {
        let mut cache = Self {
            path: None,
            vectors: HashMap::new(),
            pending: Vec::new(),
        };
        let Some(dir) = dir else {
            return Ok(cache);
        };
        fs::create_dir_all(dir)
            .with_context(|| format!("creating vector cache dir {}", dir.display()))?;
        let path = dir.join(format!("{recipe}.vectors"));
        if path.exists() {
            let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let mut at = 0;
            while at + 12 <= bytes.len() {
                let key = u64::from_le_bytes(bytes[at..at + 8].try_into()?);
                let dim = u32::from_le_bytes(bytes[at + 8..at + 12].try_into()?) as usize;
                let end = at + 12 + dim * 4;
                if end > bytes.len() {
                    break;
                }
                let vector = bytes[at + 12..end]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                cache.vectors.insert(key, vector);
                at = end;
            }
        }
        cache.path = Some(path);
        Ok(cache)
    }

    pub fn get(&self, text: &str) -> Option<&[f32]> {
        self.vectors.get(&text_key(text)).map(Vec::as_slice)
    }

    pub fn insert(&mut self, text: &str, vector: Vec<f32>) {
        let key = text_key(text);
        if self.vectors.insert(key, vector).is_none() {
            self.pending.push(key);
        }
    }

    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// Append vectors inserted since the last flush to the recipe's file.
    pub fn flush(&mut self) -> Result<()> {
        let Some(path) = &self.path else {
            self.pending.clear();
            return Ok(());
        };
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        for key in &self.pending {
            let vector = &self.vectors[key];
            bytes.extend_from_slice(&key.to_le_bytes());
            bytes.extend_from_slice(&(vector.len() as u32).to_le_bytes());
            for value in vector {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.write_all(&bytes)
            .with_context(|| format!("appending to {}", path.display()))?;
        self.pending.clear();
        Ok(())
    }

    fn embed(&mut self, model: &'static ModelSpec, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let mut missing: Vec<&str> = Vec::new();
        let mut seen = HashSet::new();
        for text in texts {
            if self.get(text).is_none() && seen.insert(text_key(text)) {
                missing.push(text);
            }
        }
        if !missing.is_empty() {
            let embeddings = crate::embedder::embed_documents_with(model, &missing)?;
            if embeddings.len() != missing.len() {
                anyhow::bail!(
                    "embed_documents_with returned {} vectors for {} inputs",
                    embeddings.len(),
                    missing.len()
                );
            }
            for (text, vector) in missing.into_iter().zip(embeddings) {
                self.insert(text, vector);
            }
        }
        Ok(texts
            .iter()
            .map(|text| self.get(text).expect("embedded above").to_vec())
            .collect())
    }
}

/// Embed each line of `input` (a JSON string per line) with `model` and write
/// the vectors to `output` as little-endian f32, `dim` values per line, in
/// input order. With `as_queries` each text is embedded the way a search
/// embeds its query. Returns (texts, dim).
pub fn embed_file(
    model: &'static ModelSpec,
    input: &Path,
    output: &Path,
    as_queries: bool,
) -> Result<(usize, usize)> {
    let raw = fs::read_to_string(input).with_context(|| format!("reading {}", input.display()))?;
    let texts: Vec<String> = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<String>(line).context("parsing a JSON string line"))
        .collect::<Result<_>>()?;
    let file = File::create(output).with_context(|| format!("creating {}", output.display()))?;
    let mut writer = BufWriter::new(file);
    let mut dim = 0;
    for batch in texts.chunks(256) {
        let vectors = if as_queries {
            batch
                .iter()
                .map(|text| crate::embedder::embed_query_with(model, text))
                .collect::<Result<Vec<_>>>()?
        } else {
            let refs: Vec<&str> = batch.iter().map(String::as_str).collect();
            crate::embedder::embed_documents_with(model, &refs)?
        };
        for vector in vectors {
            dim = vector.len();
            for value in vector {
                writer.write_all(&value.to_le_bytes())?;
            }
        }
    }
    writer.flush()?;
    Ok((texts.len(), dim))
}

/// The recipe a model's document vectors are cached under.
pub fn vector_recipe(model: &ModelSpec) -> String {
    format!("{}-seq{}", model.id, model.max_seq_len)
}

/// A key that stays the same across Rust versions, unlike `DefaultHasher`,
/// so cached vectors stay findable.
fn text_key(text: &str) -> u64 {
    let hash = blake3::hash(text.as_bytes());
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkSession {
    pub session_id: String,
    pub date: Option<String>,
    pub content: String,
    /// The session as the dataset stores it (LongMemEval: a list of
    /// role/content turns), for chunking modes that need the original turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkInstance {
    pub question_id: String,
    pub question_type: String,
    pub question: String,
    pub question_date: Option<String>,
    pub conversation_id: Option<String>,
    pub sessions: Vec<BenchmarkSession>,
    pub answer_session_ids: Vec<String>,
    /// The annotated turns that hold the answer, for evidence-turn recall.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_turns: Vec<EvidenceTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HitEvaluation {
    pub hit_at_1: bool,
    pub hit_at_5: bool,
    pub hit_at_10: bool,
    /// `recall_all`: every gold session is within the top K.
    pub all_at_1: bool,
    pub all_at_5: bool,
    pub all_at_10: bool,
}

/// Gold sessions among the top K drawers as a search returns them, where one
/// session can take several places. The recall figures rank sessions instead.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct DrawerView {
    pub any_at_5: usize,
    pub all_at_5: usize,
    pub any_at_10: usize,
    pub all_at_10: usize,
}

impl DrawerView {
    fn of(drawer_session_ids: &[String], answer_session_ids: &[String]) -> Self {
        let hits = evaluate_hits(drawer_session_ids, answer_session_ids);
        Self {
            any_at_5: usize::from(hits.hit_at_5),
            all_at_5: usize::from(hits.all_at_5),
            any_at_10: usize::from(hits.hit_at_10),
            all_at_10: usize::from(hits.all_at_10),
        }
    }

    fn add(&mut self, other: &Self) {
        self.any_at_5 += other.any_at_5;
        self.all_at_5 += other.all_at_5;
        self.any_at_10 += other.any_at_10;
        self.all_at_10 += other.all_at_10;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeSummary {
    pub evaluated_questions: usize,
    pub hits_at_1: usize,
    pub hits_at_5: usize,
    pub hits_at_10: usize,
    pub recall_at_1: f64,
    pub recall_at_5: f64,
    pub recall_at_10: f64,
    pub all_hits_at_1: usize,
    pub all_hits_at_5: usize,
    pub all_hits_at_10: usize,
    pub recall_all_at_1: f64,
    pub recall_all_at_5: f64,
    pub recall_all_at_10: f64,
}

impl TypeSummary {
    fn new() -> Self {
        Self {
            evaluated_questions: 0,
            hits_at_1: 0,
            hits_at_5: 0,
            hits_at_10: 0,
            recall_at_1: 0.0,
            recall_at_5: 0.0,
            recall_at_10: 0.0,
            all_hits_at_1: 0,
            all_hits_at_5: 0,
            all_hits_at_10: 0,
            recall_all_at_1: 0.0,
            recall_all_at_5: 0.0,
            recall_all_at_10: 0.0,
        }
    }

    fn record(&mut self, hits: &HitEvaluation) {
        self.evaluated_questions += 1;
        self.hits_at_1 += usize::from(hits.hit_at_1);
        self.hits_at_5 += usize::from(hits.hit_at_5);
        self.hits_at_10 += usize::from(hits.hit_at_10);
        self.all_hits_at_1 += usize::from(hits.all_at_1);
        self.all_hits_at_5 += usize::from(hits.all_at_5);
        self.all_hits_at_10 += usize::from(hits.all_at_10);
        self.recompute();
    }

    fn recompute(&mut self) {
        if self.evaluated_questions == 0 {
            return;
        }
        let denominator = self.evaluated_questions as f64;
        self.recall_at_1 = self.hits_at_1 as f64 / denominator;
        self.recall_at_5 = self.hits_at_5 as f64 / denominator;
        self.recall_at_10 = self.hits_at_10 as f64 / denominator;
        self.recall_all_at_1 = self.all_hits_at_1 as f64 / denominator;
        self.recall_all_at_5 = self.all_hits_at_5 as f64 / denominator;
        self.recall_all_at_10 = self.all_hits_at_10 as f64 / denominator;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkSummary {
    pub benchmark: String,
    /// Embedding model id, or `bm25-only`.
    pub model: String,
    pub evaluated_questions: usize,
    pub skipped_questions: usize,
    pub unscored_questions: usize,
    pub failed_questions: usize,
    pub drawers_indexed: usize,
    pub ingest_ms: u128,
    pub query_ms: u128,
    pub hits_at_1: usize,
    pub hits_at_5: usize,
    pub hits_at_10: usize,
    pub recall_at_1: f64,
    pub recall_at_5: f64,
    pub recall_at_10: f64,
    pub all_hits_at_1: usize,
    pub all_hits_at_5: usize,
    pub all_hits_at_10: usize,
    pub recall_all_at_1: f64,
    pub recall_all_at_5: f64,
    pub recall_all_at_10: f64,
    /// Questions whose gold sessions are among the top K drawers.
    #[serde(default)]
    pub drawer_view: DrawerView,
    /// The same with `source_decay` off: one source may fill the results.
    #[serde(default)]
    pub drawer_view_without_source_decay: DrawerView,
    /// Estimated tokens in the best drawer of each of the top 5 and top 10
    /// ranked sessions, averaged over the evaluated questions. A token is
    /// counted as four bytes of text, as `palace gain` counts them.
    #[serde(default)]
    pub returned_tokens_at_5: f64,
    #[serde(default)]
    pub returned_tokens_at_10: f64,
    #[serde(skip)]
    returned_tokens_sum: (usize, usize),
    /// Evidence-turn recall over the questions that cite their turns.
    #[serde(default)]
    pub turns: TurnSummary,
    pub per_question_type: BTreeMap<String, TypeSummary>,
}

impl BenchmarkSummary {
    pub fn new(benchmark: impl Into<String>) -> Self {
        Self {
            benchmark: benchmark.into(),
            model: String::new(),
            evaluated_questions: 0,
            skipped_questions: 0,
            unscored_questions: 0,
            failed_questions: 0,
            drawers_indexed: 0,
            ingest_ms: 0,
            query_ms: 0,
            hits_at_1: 0,
            hits_at_5: 0,
            hits_at_10: 0,
            recall_at_1: 0.0,
            recall_at_5: 0.0,
            recall_at_10: 0.0,
            all_hits_at_1: 0,
            all_hits_at_5: 0,
            all_hits_at_10: 0,
            recall_all_at_1: 0.0,
            recall_all_at_5: 0.0,
            recall_all_at_10: 0.0,
            drawer_view: DrawerView::default(),
            drawer_view_without_source_decay: DrawerView::default(),
            returned_tokens_at_5: 0.0,
            returned_tokens_at_10: 0.0,
            returned_tokens_sum: (0, 0),
            turns: TurnSummary::default(),
            per_question_type: BTreeMap::new(),
        }
    }

    pub fn record(&mut self, question_type: &str, hits: &HitEvaluation) {
        self.evaluated_questions += 1;
        self.hits_at_1 += usize::from(hits.hit_at_1);
        self.hits_at_5 += usize::from(hits.hit_at_5);
        self.hits_at_10 += usize::from(hits.hit_at_10);
        self.all_hits_at_1 += usize::from(hits.all_at_1);
        self.all_hits_at_5 += usize::from(hits.all_at_5);
        self.all_hits_at_10 += usize::from(hits.all_at_10);
        self.per_question_type
            .entry(question_type.to_string())
            .or_insert_with(TypeSummary::new)
            .record(hits);
        self.recompute();
    }

    fn recompute(&mut self) {
        if self.evaluated_questions == 0 {
            return;
        }
        let denominator = self.evaluated_questions as f64;
        self.recall_at_1 = self.hits_at_1 as f64 / denominator;
        self.recall_at_5 = self.hits_at_5 as f64 / denominator;
        self.recall_at_10 = self.hits_at_10 as f64 / denominator;
        self.recall_all_at_1 = self.all_hits_at_1 as f64 / denominator;
        self.recall_all_at_5 = self.all_hits_at_5 as f64 / denominator;
        self.recall_all_at_10 = self.all_hits_at_10 as f64 / denominator;
        self.returned_tokens_at_5 = self.returned_tokens_sum.0 as f64 / denominator;
        self.returned_tokens_at_10 = self.returned_tokens_sum.1 as f64 / denominator;
    }

    /// Count one evaluated question's returned tokens. Call after `record`.
    fn record_returned_tokens(&mut self, at_5: usize, at_10: usize) {
        self.returned_tokens_sum.0 += at_5;
        self.returned_tokens_sum.1 += at_10;
        self.recompute();
    }
}

/// Estimated tokens in the best drawer of each of the first `k` ranked
/// sessions, the text the recall figures at `k` stand for: four bytes a token.
fn returned_tokens(
    results: &[crate::ranker::HybridResult],
    source_to_session: &HashMap<String, String>,
    k: usize,
) -> usize {
    let mut seen = HashSet::new();
    results
        .iter()
        .filter(|result| {
            source_to_session
                .get(&result.drawer.source_file)
                .is_some_and(|session_id| seen.insert(session_id))
        })
        .take(k)
        .map(|result| result.drawer.text.len())
        .sum::<usize>()
        / 4
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub benchmark: String,
    pub input_path: std::path::PathBuf,
    pub output_dir: std::path::PathBuf,
    pub limit: Option<usize>,
    pub bm25_only: bool,
    /// Embeds sessions and questions, and sets the cosine floor and
    /// cosine/BM25 weights for ranking. Ignored with `bm25_only`.
    pub model: &'static ModelSpec,
    pub chunking: Chunking,
    /// Write each case's best `dump_chunks` chunk scores to the cases file,
    /// for comparing ranking rules offline. 0 writes none.
    pub dump_chunks: usize,
    /// LongMemEval only: also evaluate the abstention (`_abs`) questions,
    /// which are skipped by default. Each still names its gold sessions.
    pub include_abstention: bool,
    /// Keep document vectors in this directory across runs, one file per
    /// model recipe. `None` embeds everything afresh.
    pub vector_cache_dir: Option<std::path::PathBuf>,
    /// Write every question with its drawers and query vector, and every
    /// distinct drawer text, to `research_questions.jsonl` and
    /// `research_texts.jsonl` in the output directory. With the vector cache
    /// this is everything an offline replay of the ranker needs.
    pub research_dump: bool,
    /// Which drawers lose `source_decay` for a higher-ranked one.
    pub spread: Spread,
    /// Ask every question of one shared haystack, the union of all their
    /// sessions (each session id once), instead of each of its own: a
    /// palace that grows with the number of questions.
    pub pool: bool,
}

/// One haystack holding every session of `instances`, each session id once,
/// in first-seen order.
fn pooled_instance(instances: &[BenchmarkInstance]) -> BenchmarkInstance {
    let mut seen = HashSet::new();
    let sessions = instances
        .iter()
        .flat_map(|instance| instance.sessions.iter())
        .filter(|session| seen.insert(session.session_id.clone()))
        .cloned()
        .collect();
    BenchmarkInstance {
        question_id: "pool".to_string(),
        question_type: String::new(),
        question: String::new(),
        question_date: None,
        conversation_id: Some("pool".to_string()),
        sessions,
        answer_session_ids: Vec::new(),
        evidence_turns: Vec::new(),
    }
}

/// Writers behind [`RunOptions::research_dump`].
struct ResearchDump {
    questions: BufWriter<File>,
    texts: BufWriter<File>,
    seen: HashSet<u64>,
}

impl ResearchDump {
    fn create(dir: &Path) -> Result<Self> {
        let open = |name: &str| -> Result<BufWriter<File>> {
            let path = dir.join(name);
            Ok(BufWriter::new(
                File::create(&path).with_context(|| format!("creating {}", path.display()))?,
            ))
        };
        Ok(Self {
            questions: open("research_questions.jsonl")?,
            texts: open("research_texts.jsonl")?,
            seen: HashSet::new(),
        })
    }

    fn write(
        &mut self,
        instance: &BenchmarkInstance,
        drawers: &[(usize, usize, String)],
        query_vector: Option<&[f32]>,
    ) -> Result<()> {
        let mut rows = Vec::with_capacity(drawers.len());
        for (session_index, chunk_index, text) in drawers {
            let key = text_key(text);
            if self.seen.insert(key) {
                serde_json::to_writer(
                    &mut self.texts,
                    &serde_json::json!({ "key": format!("{key:016x}"), "text": text }),
                )?;
                self.texts.write_all(
                    b"
",
                )?;
            }
            rows.push(serde_json::json!([
                session_index,
                chunk_index,
                format!("{key:016x}")
            ]));
        }
        let sessions: Vec<Value> = instance
            .sessions
            .iter()
            .map(|session| serde_json::json!([session.session_id, session.date]))
            .collect();
        serde_json::to_writer(
            &mut self.questions,
            &serde_json::json!({
                "question_id": instance.question_id,
                "question_type": instance.question_type,
                "question": instance.question,
                "question_date": instance.question_date,
                "conversation_id": instance.conversation_id,
                "answer_session_ids": instance.answer_session_ids,
                "sessions": sessions,
                "drawers": rows,
                "query_vector": query_vector,
            }),
        )?;
        self.questions.write_all(
            b"
",
        )?;
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.questions.flush()?;
        self.texts.flush()?;
        Ok(())
    }
}

/// How sessions become drawers. Chunked modes rank a session by its best chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Chunking {
    /// One drawer per session, the usual LongMemEval granularity.
    #[default]
    Session,
    /// The project miner's `chunk_text`: 800-character chunks.
    Text,
    /// The conversation miner's path: `normalize_content`, then one chunk per
    /// user turn and its reply (`chunk_exchanges`).
    Exchange,
    /// Experiment: one drawer per user turn, without the reply.
    User,
    /// Experiment: every pair of neighbouring sentences of each user turn.
    Sentence,
}

impl Chunking {
    pub fn as_str(self) -> &'static str {
        match self {
            Chunking::Session => "session",
            Chunking::Text => "text",
            Chunking::Exchange => "exchange",
            Chunking::User => "user",
            Chunking::Sentence => "sentence",
        }
    }
}

/// The user turns of a session stored as role/content turns.
fn user_turns(raw: Option<&Value>) -> Vec<String> {
    raw.and_then(Value::as_array)
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| string_field(turn, "role").as_deref() == Some("user"))
                .filter_map(|turn| string_field(turn, "content"))
                .collect()
        })
        .unwrap_or_default()
}

/// `text` as windows of `size` neighbouring sentences, one step apart. A text
/// of `size` sentences or fewer stays whole.
fn sentence_windows(text: &str, size: usize) -> Vec<String> {
    let mut sentences: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        current.push(ch);
        let ends = ch == '\n'
            || (matches!(ch, '.' | '!' | '?') && chars.peek().is_none_or(|c| c.is_whitespace()));
        if ends {
            let sentence = current.trim();
            // A fragment such as "1." joins the sentence after it.
            if sentence.len() >= 12 {
                sentences.push(sentence.to_string());
                current.clear();
            }
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        sentences.push(rest.to_string());
    }
    if sentences.len() <= size {
        return vec![text.trim().to_string()];
    }
    sentences.windows(size).map(|w| w.join(" ")).collect()
}

#[derive(Debug, Serialize)]
struct CaseOutput {
    question_id: String,
    question_type: String,
    scored: bool,
    answer_session_ids: Vec<String>,
    ranked_session_ids: Vec<String>,
    hit_at_1: Option<bool>,
    hit_at_5: Option<bool>,
    hit_at_10: Option<bool>,
    all_at_1: Option<bool>,
    all_at_5: Option<bool>,
    all_at_10: Option<bool>,
    drawer_view: Option<DrawerView>,
    drawer_view_without_source_decay: Option<DrawerView>,
    returned_tokens_at_5: usize,
    returned_tokens_at_10: usize,
    /// Evidence-turn recall, when the question cites its turns.
    #[serde(skip_serializing_if = "Option::is_none")]
    turns: Option<TurnScores>,
    ingest_ms: u128,
    query_ms: u128,
    drawer_count: usize,
    error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    chunks: Vec<ChunkScore>,
}

/// One ranked drawer, as `--dump-chunks` writes it.
#[derive(Debug, Serialize)]
struct ChunkScore {
    session_id: String,
    drawer_id: String,
    combined: f64,
    cosine: f64,
    bm25: f64,
    coding_boost: f64,
    preference_match: f64,
    date_boost: f64,
    source_boost: f64,
    repeat_discount: f64,
    mined_discount: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    text: String,
}

/// Parses a LongMemEval JSON file. Abstention (`_abs`) questions are skipped
/// unless `include_abstention` is set.
pub fn parse_longmemeval(raw: &str, include_abstention: bool) -> Result<Vec<BenchmarkInstance>> {
    let values: Vec<Value> = serde_json::from_str(raw).context("parsing LongMemEval JSON")?;
    let mut instances = Vec::new();

    for value in values {
        let question_id = string_field(&value, "question_id").unwrap_or_default();
        if !include_abstention && question_id.ends_with("_abs") {
            continue;
        }

        let question_type = string_field(&value, "question_type").unwrap_or_default();
        let question = string_field(&value, "question").unwrap_or_default();
        let question_date = string_field(&value, "question_date");
        let session_ids = string_array_field(&value, "haystack_session_ids");
        let dates = string_array_field(&value, "haystack_dates");
        let answer_session_ids = string_array_field(&value, "answer_session_ids");
        let haystack_sessions = value
            .get("haystack_sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut sessions = Vec::with_capacity(haystack_sessions.len());
        for (index, session_value) in haystack_sessions.iter().enumerate() {
            let session_id = session_ids
                .get(index)
                .cloned()
                .unwrap_or_else(|| format!("session-{index}"));
            sessions.push(BenchmarkSession {
                session_id,
                date: dates.get(index).cloned(),
                content: session_content(session_value),
                raw: Some(session_value.clone()),
            });
        }

        instances.push(BenchmarkInstance {
            question_id,
            question_type,
            question,
            question_date,
            conversation_id: None,
            sessions,
            answer_session_ids,
            evidence_turns: crate::evidence::longmemeval_turns(&value),
        });
    }

    Ok(instances)
}

pub fn parse_beam_jsonl(raw: &str) -> Result<Vec<BenchmarkInstance>> {
    let mut instances = Vec::new();
    for (line_index, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("parsing BEAM JSONL line {}", line_index + 1))?;
        instances.push(parse_beam_instance(&value, line_index)?);
    }
    Ok(instances)
}

pub fn canonicalize_beam_jsonl(raw: &str) -> Result<String> {
    let mut out = String::new();
    for instance in parse_beam_jsonl(raw)? {
        out.push_str(&serde_json::to_string(&instance)?);
        out.push('\n');
    }
    Ok(out)
}

pub fn benchmark_source_file(benchmark: &str, question_id: &str, session_id: &str) -> String {
    format!(
        "{}__{}__{}",
        sanitize_id(benchmark),
        sanitize_id(question_id),
        sanitize_id(session_id)
    )
}

pub fn evaluate_hits(
    ranked_session_ids: &[String],
    answer_session_ids: &[String],
) -> HitEvaluation {
    let answers: HashSet<&str> = answer_session_ids.iter().map(String::as_str).collect();
    let covers_all = |k: usize| {
        let top: HashSet<&str> = ranked_session_ids
            .iter()
            .take(k)
            .map(String::as_str)
            .collect();
        !answers.is_empty() && answers.iter().all(|id| top.contains(id))
    };
    HitEvaluation {
        all_at_1: covers_all(1),
        all_at_5: covers_all(5),
        all_at_10: covers_all(10),
        hit_at_1: ranked_session_ids
            .iter()
            .take(1)
            .any(|session_id| answers.contains(session_id.as_str())),
        hit_at_5: ranked_session_ids
            .iter()
            .take(5)
            .any(|session_id| answers.contains(session_id.as_str())),
        hit_at_10: ranked_session_ids
            .iter()
            .take(10)
            .any(|session_id| answers.contains(session_id.as_str())),
    }
}

pub fn run_benchmark(options: &RunOptions) -> Result<BenchmarkSummary> {
    fs::create_dir_all(&options.output_dir)
        .with_context(|| format!("creating output dir {}", options.output_dir.display()))?;
    let raw = fs::read_to_string(&options.input_path)
        .with_context(|| format!("reading {}", options.input_path.display()))?;
    let skipped_questions = match options.benchmark.as_str() {
        "longmemeval" if options.include_abstention => 0,
        "longmemeval" => count_longmemeval_abstentions(&raw)?,
        "beam" => 0,
        other => anyhow::bail!("unsupported benchmark: {other}"),
    };
    let mut instances = match options.benchmark.as_str() {
        "longmemeval" => parse_longmemeval(&raw, options.include_abstention)?,
        "beam" => parse_beam_jsonl(&raw)?,
        other => anyhow::bail!("unsupported benchmark: {other}"),
    };
    if let Some(limit) = options.limit {
        instances.truncate(limit);
    }

    let mut summary = BenchmarkSummary::new(&options.benchmark);
    summary.model = if options.bm25_only {
        "bm25-only".to_string()
    } else {
        options.model.id.to_string()
    };
    summary.skipped_questions = skipped_questions;
    let cases_path = options
        .output_dir
        .join(format!("{}_cases.jsonl", options.benchmark));
    let cases_file = File::create(&cases_path)
        .with_context(|| format!("creating cases file {}", cases_path.display()))?;
    let mut writer = BufWriter::new(cases_file);

    let total = instances.len();
    let progress_interval = progress_interval_for(total);
    let started = Instant::now();
    eprintln!(
        "[{}] starting benchmark: {} questions ({}, {})",
        options.benchmark,
        total,
        if options.bm25_only {
            "bm25-only".to_string()
        } else {
            format!("hybrid, {}", options.model.id)
        },
        match options.chunking {
            Chunking::Session => "one drawer per session",
            Chunking::Text => "text chunks, best chunk per session",
            Chunking::Exchange => "exchange chunks, best chunk per session",
            Chunking::User => "user turns, best turn per session",
            Chunking::Sentence => "user sentence pairs, best pair per session",
        }
    );
    let mut cache = VectorCache::open(
        options.vector_cache_dir.as_deref(),
        &vector_recipe(options.model),
    )?;
    let mut research = if options.research_dump {
        Some(ResearchDump::create(&options.output_dir)?)
    } else {
        None
    };
    let pool = options.pool.then(|| pooled_instance(&instances));
    let mut haystack: Option<(String, Haystack)> = None;
    let mut ingest_error: Option<anyhow::Error> = None;
    for (index, instance) in instances.iter().enumerate() {
        let source = pool.as_ref().unwrap_or(instance);
        let key = haystack_key(source);
        let reusable = matches!(&haystack, Some((held, _)) if held == key);
        if !reusable {
            haystack = None;
            match ingest_haystack(source, options, &mut cache) {
                Ok(ingested) => {
                    summary.drawers_indexed += ingested.drawers.len();
                    summary.ingest_ms += ingested.ingest_ms;
                    haystack = Some((key.to_string(), ingested));
                }
                Err(error) => ingest_error = Some(error),
            }
        }
        let outcome = match (&haystack, ingest_error.take()) {
            (Some((_, ingested)), None) => run_case(instance, options, ingested, research.as_mut()),
            (_, Some(error)) => Err(error),
            (None, None) => Err(anyhow::anyhow!("no haystack for {}", instance.question_id)),
        };
        let case = match outcome {
            Ok(case) => {
                summary.query_ms += case.query_ms;
                if case.scored {
                    let hits = HitEvaluation {
                        hit_at_1: case.hit_at_1.unwrap_or(false),
                        hit_at_5: case.hit_at_5.unwrap_or(false),
                        hit_at_10: case.hit_at_10.unwrap_or(false),
                        all_at_1: case.all_at_1.unwrap_or(false),
                        all_at_5: case.all_at_5.unwrap_or(false),
                        all_at_10: case.all_at_10.unwrap_or(false),
                    };
                    summary.record(&instance.question_type, &hits);
                    summary.record_returned_tokens(
                        case.returned_tokens_at_5,
                        case.returned_tokens_at_10,
                    );
                    if let Some(view) = &case.drawer_view {
                        summary.drawer_view.add(view);
                    }
                    if let Some(view) = &case.drawer_view_without_source_decay {
                        summary.drawer_view_without_source_decay.add(view);
                    }
                    if let Some(turns) = &case.turns {
                        summary.turns.record(&instance.question_type, turns);
                    }
                } else {
                    summary.unscored_questions += 1;
                }
                case
            }
            Err(error) => {
                summary.failed_questions += 1;
                CaseOutput {
                    question_id: instance.question_id.clone(),
                    question_type: instance.question_type.clone(),
                    scored: false,
                    answer_session_ids: instance.answer_session_ids.clone(),
                    ranked_session_ids: Vec::new(),
                    hit_at_1: None,
                    hit_at_5: None,
                    hit_at_10: None,
                    all_at_1: None,
                    all_at_5: None,
                    all_at_10: None,
                    drawer_view: None,
                    drawer_view_without_source_decay: None,
                    returned_tokens_at_5: 0,
                    returned_tokens_at_10: 0,
                    turns: None,
                    ingest_ms: 0,
                    query_ms: 0,
                    drawer_count: 0,
                    error: Some(error.to_string()),
                    chunks: Vec::new(),
                }
            }
        };
        serde_json::to_writer(&mut writer, &case)?;
        writer.write_all(b"\n")?;

        let done = index + 1;
        if done == total || done % progress_interval == 0 {
            cache.flush()?;
            let elapsed_secs = started.elapsed().as_secs_f64().max(0.001);
            let rate = done as f64 / elapsed_secs;
            let eta_secs = if rate > 0.0 {
                ((total - done) as f64 / rate) as u64
            } else {
                0
            };
            eprintln!(
                "[{} {}] {}/{}  recall_any@5={:.3}  recall_all@5={:.3}  tokens@5={:.0}  failed={}  unscored={}  {:.1}q/s  eta={}",
                options.benchmark,
                summary.model,
                done,
                total,
                summary.recall_at_5,
                summary.recall_all_at_5,
                summary.returned_tokens_at_5,
                summary.failed_questions,
                summary.unscored_questions,
                rate,
                format_duration(eta_secs),
            );
        }
    }
    writer.flush()?;
    if let Some(research) = research.as_mut() {
        research.flush()?;
    }

    let summary_path = options
        .output_dir
        .join(format!("{}_summary.json", options.benchmark));
    fs::write(&summary_path, serde_json::to_string_pretty(&summary)?)
        .with_context(|| format!("writing {}", summary_path.display()))?;

    Ok(summary)
}

pub fn prepare_beam_jsonl(input_path: &Path, output_path: &Path) -> Result<usize> {
    let raw = fs::read_to_string(input_path)
        .with_context(|| format!("reading {}", input_path.display()))?;
    let canonical = canonicalize_beam_jsonl(&raw)?;
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating output dir {}", parent.display()))?;
    }
    fs::write(output_path, canonical)
        .with_context(|| format!("writing {}", output_path.display()))?;
    Ok(parse_beam_jsonl(&fs::read_to_string(output_path)?)?.len())
}

/// One haystack ingested into an in-memory palace.
struct Haystack {
    conn: rusqlite::Connection,
    source_to_session: HashMap<String, String>,
    /// (session index, chunk index, text): one entry per drawer.
    drawers: Vec<(usize, usize, String)>,
    ingest_ms: u128,
}

/// What names a question's haystack: BEAM and LoCoMo ask many questions of
/// one conversation, which is then ingested once; LongMemEval builds a
/// haystack per question.
fn haystack_key(instance: &BenchmarkInstance) -> &str {
    instance
        .conversation_id
        .as_deref()
        .unwrap_or(&instance.question_id)
}

fn ingest_haystack(
    instance: &BenchmarkInstance,
    options: &RunOptions,
    cache: &mut VectorCache,
) -> Result<Haystack> {
    let benchmark = options.benchmark.as_str();
    let haystack = haystack_key(instance);
    let conn = crate::db::open_in_memory()?;
    let mut source_to_session = HashMap::new();

    let ingest_start = Instant::now();
    // (session index, chunk index, text): one entry per drawer.
    let drawers: Vec<(usize, usize, String)> = instance
        .sessions
        .iter()
        .enumerate()
        .flat_map(|(session_index, session)| {
            let chunks = match options.chunking {
                Chunking::Session => Vec::new(),
                Chunking::Text => crate::miner::chunk_text(&session.content),
                Chunking::Exchange => {
                    let transcript = match &session.raw {
                        Some(raw) => crate::normalize::normalize_content(&raw.to_string(), "json"),
                        None => session.content.clone(),
                    };
                    crate::convo_miner::chunk_exchanges(&transcript)
                }
                Chunking::User => user_turns(session.raw.as_ref())
                    .into_iter()
                    .enumerate()
                    .map(|(index, text)| (text, index))
                    .collect(),
                Chunking::Sentence => user_turns(session.raw.as_ref())
                    .iter()
                    .flat_map(|turn| sentence_windows(turn, 2))
                    .enumerate()
                    .map(|(index, text)| (text, index))
                    .collect(),
            };
            if chunks.is_empty() {
                // Sessions too short to chunk stay whole.
                vec![(session_index, 0, session.content.clone())]
            } else {
                chunks
                    .into_iter()
                    .map(|(text, chunk_index)| (session_index, chunk_index, text))
                    .collect()
            }
        })
        .collect();
    let drawer_embeddings = if options.bm25_only {
        Vec::new()
    } else {
        let texts: Vec<&str> = drawers.iter().map(|(_, _, text)| text.as_str()).collect();
        cache.embed(options.model, &texts)?
    };
    for (index, (session_index, chunk_index, text)) in drawers.iter().enumerate() {
        let session = &instance.sessions[*session_index];
        let source_file = benchmark_source_file(benchmark, haystack, &session.session_id);
        source_to_session.insert(source_file.clone(), session.session_id.clone());
        let embedding = drawer_embeddings.get(index).map(Vec::as_slice);
        let metadata = serde_json::json!({
            "benchmark": benchmark,
            "question_id": instance.question_id,
            "question_type": instance.question_type,
            "question_date": instance.question_date,
            "conversation_id": instance.conversation_id,
            "session_id": session.session_id,
            "session_date": session.date,
            "turn_count": session.content.lines().count(),
            "chunk_index": chunk_index,
        });
        let drawer_id = if options.chunking == Chunking::Session {
            source_file.clone()
        } else {
            format!("{source_file}#{chunk_index}")
        };
        add_drawer_with_id(
            &conn,
            &drawer_id,
            benchmark,
            &instance.question_type,
            text,
            embedding,
            &source_file,
            "palace-bench",
            Some(&metadata),
        )?;
        // Date drawers by their session, as a live palace dates them by when
        // they were filed, so time phrases in the question can match.
        if let Some(date) = session.date.as_deref().and_then(parse_dataset_date) {
            conn.execute(
                "UPDATE drawers SET created_at = ?1 WHERE id = ?2",
                rusqlite::params![crate::clock::rfc3339(date), drawer_id],
            )?;
        }
    }
    Ok(Haystack {
        conn,
        source_to_session,
        drawers,
        ingest_ms: ingest_start.elapsed().as_millis(),
    })
}

fn run_case(
    instance: &BenchmarkInstance,
    options: &RunOptions,
    haystack: &Haystack,
    research: Option<&mut ResearchDump>,
) -> Result<CaseOutput> {
    let Haystack {
        conn,
        source_to_session,
        drawers,
        ingest_ms,
    } = haystack;
    let ingest_ms = *ingest_ms;

    let query_embedding = if options.bm25_only {
        None
    } else {
        Some(crate::embedder::embed_query_with(
            options.model,
            &instance.question,
        )?)
    };
    if let Some(research) = research {
        research.write(instance, drawers, query_embedding.as_deref())?;
    }
    let query_start = Instant::now();
    // Chunked runs rank every chunk so each session can surface through its
    // best one; results arrive best first, so the first chunk seen per
    // session is that session's score.
    let n_results = if options.chunking == Chunking::Session {
        TOP_K
    } else {
        drawers.len()
    };
    // The question is asked on its own date, not today.
    let rank_options = RankOptions {
        now: instance
            .question_date
            .as_deref()
            .and_then(parse_dataset_date)
            .unwrap_or_else(jiff::Timestamp::now),
        spread: options.spread,
        ..RankOptions::default()
    };
    let results = hybrid_search_with(
        conn,
        &instance.question,
        query_embedding.as_deref(),
        VectorSource::Hot,
        options.model,
        &DrawerFilter::default(),
        n_results.max(options.dump_chunks),
        &rank_options,
    )?;
    let query_ms = query_start.elapsed().as_millis();

    let returned_tokens_at_5 = returned_tokens(&results, source_to_session, 5);
    let returned_tokens_at_10 = returned_tokens(&results, source_to_session, 10);
    let scored = !instance.answer_session_ids.is_empty();
    let drawer_sessions = |results: &[crate::ranker::HybridResult]| -> Vec<String> {
        results
            .iter()
            .take(TOP_K)
            .filter_map(|result| source_to_session.get(&result.drawer.source_file).cloned())
            .collect()
    };
    let drawer_view =
        scored.then(|| DrawerView::of(&drawer_sessions(&results), &instance.answer_session_ids));
    let drawer_view_without_source_decay = if scored {
        let plain = hybrid_search_with(
            conn,
            &instance.question,
            query_embedding.as_deref(),
            VectorSource::Hot,
            options.model,
            &DrawerFilter::default(),
            TOP_K,
            &RankOptions {
                source_decay: 1.0,
                ..rank_options.clone()
            },
        )?;
        Some(DrawerView::of(
            &drawer_sessions(&plain),
            &instance.answer_session_ids,
        ))
    } else {
        None
    };

    let ranked_texts: Vec<(&str, &str)> = results
        .iter()
        .filter_map(|result| {
            Some((
                source_to_session.get(&result.drawer.source_file)?.as_str(),
                result.drawer.text.as_str(),
            ))
        })
        .collect();
    let turns = score_turns(&instance.evidence_turns, &ranked_texts);

    let chunks = results
        .iter()
        .take(options.dump_chunks)
        .filter_map(|result| {
            Some(ChunkScore {
                session_id: source_to_session.get(&result.drawer.source_file)?.clone(),
                drawer_id: result.drawer.id.clone(),
                combined: result.combined,
                cosine: result.cosine,
                bm25: result.bm25,
                coding_boost: result.coding_boost,
                preference_match: result.preference_match,
                date_boost: result.date_boost,
                source_boost: result.source_boost,
                repeat_discount: result.repeat_discount,
                mined_discount: result.mined_discount,
                // The research dump already holds every text once.
                text: if options.research_dump {
                    String::new()
                } else {
                    result.drawer.text.clone()
                },
            })
        })
        .collect();

    let mut seen = HashSet::new();
    let ranked_session_ids: Vec<String> = results
        .into_iter()
        .filter_map(|result| source_to_session.get(&result.drawer.source_file).cloned())
        .filter(|session_id| seen.insert(session_id.clone()))
        .take(TOP_K)
        .collect();
    let hits = scored.then(|| evaluate_hits(&ranked_session_ids, &instance.answer_session_ids));

    Ok(CaseOutput {
        question_id: instance.question_id.clone(),
        question_type: instance.question_type.clone(),
        scored,
        answer_session_ids: instance.answer_session_ids.clone(),
        ranked_session_ids,
        hit_at_1: hits.as_ref().map(|hit| hit.hit_at_1),
        hit_at_5: hits.as_ref().map(|hit| hit.hit_at_5),
        hit_at_10: hits.as_ref().map(|hit| hit.hit_at_10),
        all_at_1: hits.as_ref().map(|hit| hit.all_at_1),
        all_at_5: hits.as_ref().map(|hit| hit.all_at_5),
        all_at_10: hits.as_ref().map(|hit| hit.all_at_10),
        drawer_view,
        drawer_view_without_source_decay,
        returned_tokens_at_5,
        returned_tokens_at_10,
        turns,
        ingest_ms,
        query_ms,
        drawer_count: drawers.len(),
        error: None,
        chunks,
    })
}

/// A dataset timestamp: LongMemEval's "2023/05/20 (Sat) 02:21", RFC 3339,
/// or a bare "2023-05-20".
fn parse_dataset_date(text: &str) -> Option<jiff::Timestamp> {
    use jiff::civil::{Date, DateTime};
    use jiff::tz::TimeZone;
    let text = text.trim();
    if let Some(at) = crate::clock::parse(text) {
        return Some(at);
    }
    if let Ok(naive) = DateTime::strptime("%Y/%m/%d (%a) %H:%M", text) {
        return TimeZone::UTC.to_timestamp(naive).ok();
    }
    Date::strptime("%Y-%m-%d", text)
        .ok()
        .and_then(|date| TimeZone::UTC.to_timestamp(date.at(12, 0, 0, 0)).ok())
}

fn parse_beam_instance(value: &Value, line_index: usize) -> Result<BenchmarkInstance> {
    let question_id = string_field(value, "question_id")
        .or_else(|| string_field(value, "id"))
        .unwrap_or_else(|| format!("beam-{}", line_index + 1));
    let question_type = string_field(value, "question_type")
        .or_else(|| string_field(value, "ability"))
        .unwrap_or_else(|| "unknown".to_string());
    let question = string_field(value, "question")
        .or_else(|| string_field(value, "query"))
        .context("BEAM instance missing question")?;
    let conversation_id = string_field(value, "conversation_id");
    let answer_session_ids = string_array_field(value, "answer_session_ids");

    let sessions = if let Some(sessions) = value.get("sessions").and_then(Value::as_array) {
        sessions
            .iter()
            .enumerate()
            .map(|(index, session)| {
                let session_id = string_field(session, "session_id")
                    .or_else(|| string_field(session, "id"))
                    .unwrap_or_else(|| format!("session-{index}"));
                let content = string_field(session, "content").unwrap_or_else(|| {
                    session
                        .get("turns")
                        .map(session_content)
                        .unwrap_or_else(|| session_content(session))
                });
                // A session exported as "role: text" lines is read back as
                // turns, so it is chunked by exchange like any mined chat.
                let raw = session
                    .get("turns")
                    .cloned()
                    .or_else(|| turns_from_content(&content));
                BenchmarkSession {
                    session_id,
                    date: string_field(session, "date"),
                    content,
                    raw,
                }
            })
            .collect()
    } else if let Some(chat) = value.get("chat") {
        vec![BenchmarkSession {
            session_id: "chat".to_string(),
            date: None,
            content: session_content(chat),
            raw: Some(chat.clone()),
        }]
    } else {
        anyhow::bail!("BEAM instance missing sessions/chat");
    };

    // BEAM and LoCoMo canonical files cite their evidence turns.
    let evidence_turns = value
        .get("answer_turns")
        .and_then(Value::as_array)
        .map(|turns| {
            turns
                .iter()
                .filter_map(|turn| {
                    Some(EvidenceTurn {
                        session_id: string_field(turn, "session_id")?,
                        content: string_field(turn, "content")?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(BenchmarkInstance {
        question_id,
        question_type,
        question,
        question_date: string_field(value, "question_date"),
        conversation_id,
        sessions,
        answer_session_ids,
        evidence_turns,
    })
}

/// The turns of a transcript written as "user: ..." / "assistant: ..."
/// lines, where a turn runs until the next such line. `None` when the text
/// has no such lines.
fn turns_from_content(content: &str) -> Option<Value> {
    let mut turns: Vec<(String, String)> = Vec::new();
    for line in content.lines() {
        let start = ["user", "assistant"].into_iter().find_map(|role| {
            line.strip_prefix(role)
                .and_then(|rest| rest.strip_prefix(": "))
                .map(|rest| (role, rest))
        });
        match (start, turns.last_mut()) {
            (Some((role, rest)), _) => turns.push((role.to_string(), rest.to_string())),
            (None, Some((_, text))) => {
                text.push('\n');
                text.push_str(line);
            }
            (None, None) => return None,
        }
    }
    if turns.is_empty() {
        return None;
    }
    Some(Value::Array(
        turns
            .into_iter()
            .map(|(role, content)| serde_json::json!({ "role": role, "content": content }))
            .collect(),
    ))
}

fn count_longmemeval_abstentions(raw: &str) -> Result<usize> {
    let values: Vec<Value> = serde_json::from_str(raw).context("parsing LongMemEval JSON")?;
    Ok(values
        .iter()
        .filter(|value| {
            string_field(value, "question_id")
                .as_deref()
                .is_some_and(|question_id| question_id.ends_with("_abs"))
        })
        .count())
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn string_array_field(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn session_content(value: &Value) -> String {
    match value {
        Value::Array(turns) => turns
            .iter()
            .map(turn_content)
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => turn_content(value),
        Value::String(text) => text.clone(),
        _ => String::new(),
    }
}

fn turn_content(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    let role = string_field(value, "role").unwrap_or_else(|| "message".to_string());
    let content = string_field(value, "content")
        .or_else(|| string_field(value, "text"))
        .unwrap_or_default();
    if content.is_empty() {
        String::new()
    } else {
        format!("{role}: {content}")
    }
}

fn progress_interval_for(total: usize) -> usize {
    match total {
        0..=20 => 1,
        21..=200 => 10,
        201..=2_000 => 25,
        _ => 50,
    }
}

fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m{secs:02}s")
    } else if minutes > 0 {
        format!("{minutes}m{secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn sanitize_id(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_was_sep = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_was_sep = false;
        } else if !last_was_sep {
            out.push('_');
            last_was_sep = true;
        }
    }
    out.trim_matches('_').to_string()
}

#[cfg(test)]
mod tests {
    use super::parse_dataset_date;

    #[test]
    fn parses_dataset_dates() {
        let expected = "2023-05-20T02:21:00Z";
        for text in [
            "2023/05/20 (Sat) 02:21",
            "2023-05-20T02:21:00Z",
            " 2023/05/20 (Sat) 02:21 ",
        ] {
            assert_eq!(parse_dataset_date(text).unwrap().to_string(), expected);
        }
        assert_eq!(
            parse_dataset_date("2023-05-20").unwrap().to_string(),
            "2023-05-20T12:00:00Z"
        );
        assert!(parse_dataset_date("last spring").is_none());
    }
}
