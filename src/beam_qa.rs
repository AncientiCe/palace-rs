//! BEAM end-to-end QA with a local LLM (Ollama): answer each probing question
//! from Palace's retrieved chunks, then judge the answer per rubric item.
//!
//! Scoring mirrors the public past.dev BEAM harness (github.com/pastdotdev/
//! benchmarks, `beam/scoring.py`): rubric items scored 0 / 0.5 / 1 and
//! averaged per question; event ordering scored with Kendall tau-b as
//! `(tau + 1) / 2`; micro average over questions and macro over types. The
//! prompts are written here, not copied, since that harness's prompts are not
//! under its MIT license.
//!
//! Retrieval comes from a `palace-bench beam --dump-chunks N` cases file: the
//! ranked chunk text per question, cut at a token budget (bytes / 4).

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Which dataset annotations the answer prompt gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Hints {
    /// No annotations: the model sees only the question and the context.
    None,
    /// The annotations the past.dev harness puts in the answer prompt: why a
    /// question is unanswerable, temporal time points and calculation, the
    /// topics to order, the instruction or preference being tested, and the
    /// summarization rubric.
    Exabase,
}

/// Where the answer context comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ContextSource {
    /// Palace's ranked chunks from the beam run's cases file.
    Palace,
    /// Oracle: the turns BEAM cites as evidence (`answer_turns`), in
    /// conversation order. Questions without cited turns get no context.
    Gold,
}

impl Hints {
    pub fn as_str(self) -> &'static str {
        match self {
            Hints::None => "none",
            Hints::Exabase => "exabase",
        }
    }
}

pub struct QaOptions {
    /// Canonical BEAM JSONL with `gold` (from tools/beam-convert).
    pub questions: PathBuf,
    /// `beam_cases.jsonl` from `palace-bench beam --dump-chunks N`.
    pub cases: PathBuf,
    pub output_dir: PathBuf,
    pub ollama_url: String,
    pub answer_model: String,
    pub judge_model: String,
    pub max_tokens: usize,
    pub num_ctx: u32,
    pub limit: Option<usize>,
    pub types: Vec<String>,
    pub hints: Hints,
    pub context: ContextSource,
}

#[derive(Deserialize)]
struct AnswerTurn {
    id: i64,
    session_id: String,
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct Question {
    #[serde(default)]
    answer_turns: Vec<AnswerTurn>,
    question_id: String,
    question_type: String,
    question: String,
    #[serde(default)]
    gold: Map<String, Value>,
}

#[derive(Deserialize)]
struct Case {
    question_id: String,
    #[serde(default)]
    chunks: Vec<Chunk>,
}

#[derive(Deserialize, Serialize, Clone)]
struct Chunk {
    session_id: String,
    text: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Verdict {
    pub criterion: String,
    pub raw: Option<f64>,
    pub score: f64,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct QaCase {
    pub question_id: String,
    pub question_type: String,
    pub question: String,
    pub answer: String,
    pub score: f64,
    pub verdicts: Vec<Verdict>,
    pub failed_verdicts: usize,
    pub context_tokens: usize,
    pub chunks_used: usize,
    pub answer_ms: u128,
    pub judge_ms: u128,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct TypeScore {
    pub questions: usize,
    pub mean: f64,
}

#[derive(Serialize)]
pub struct QaSummary {
    pub answer_model: String,
    pub judge_model: String,
    pub hints: String,
    pub context: String,
    pub max_tokens: usize,
    pub questions: usize,
    pub micro_average: f64,
    pub macro_average: f64,
    pub failed_questions: usize,
    pub failed_verdicts: usize,
    pub mean_context_tokens: f64,
    pub per_type: BTreeMap<String, TypeScore>,
}

pub fn run_beam_qa(options: &QaOptions) -> Result<QaSummary> {
    fs::create_dir_all(&options.output_dir)?;
    let cases_path = options.output_dir.join("qa_cases.jsonl");
    let mut done: Vec<QaCase> = Vec::new();
    if cases_path.exists() {
        for line in BufReader::new(File::open(&cases_path)?).lines() {
            let line = line?;
            if !line.trim().is_empty() {
                done.push(serde_json::from_str(&line)?);
            }
        }
    }
    let done_ids: HashSet<String> = done.iter().map(|c| c.question_id.clone()).collect();

    let questions = load_questions(options)?;
    let mut chunks = match options.context {
        ContextSource::Palace => load_chunks(&options.cases)?,
        ContextSource::Gold => HashMap::new(),
    };
    let client = Ollama::new(&options.ollama_url, options.num_ctx)?;
    let mut out = BufWriter::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&cases_path)?,
    );

    let total = questions.len();
    for (index, question) in questions.iter().enumerate() {
        if done_ids.contains(&question.question_id) {
            continue;
        }
        let ranked = match options.context {
            ContextSource::Palace => chunks.remove(&question.question_id).unwrap_or_default(),
            ContextSource::Gold => gold_chunks(question),
        };
        let case = answer_and_judge(&client, options, question, ranked);
        eprintln!(
            "[{}/{total}] {} {:.2} ({} ms answer, {} ms judge){}",
            index + 1,
            case.question_id,
            case.score,
            case.answer_ms,
            case.judge_ms,
            case.error
                .as_deref()
                .map(|e| format!(" ERROR {e}"))
                .unwrap_or_default()
        );
        serde_json::to_writer(&mut out, &case)?;
        out.write_all(b"\n")?;
        out.flush()?;
        done.push(case);
    }

    let wanted: HashSet<&str> = questions.iter().map(|q| q.question_id.as_str()).collect();
    done.retain(|c| wanted.contains(c.question_id.as_str()));
    let summary = summarize(options, &done);
    fs::write(
        options.output_dir.join("qa_summary.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

fn load_questions(options: &QaOptions) -> Result<Vec<Question>> {
    let file = File::open(&options.questions)
        .with_context(|| format!("opening {}", options.questions.display()))?;
    let mut questions = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let question: Question = serde_json::from_str(&line)?;
        if !options.types.is_empty() && !options.types.contains(&question.question_type) {
            continue;
        }
        questions.push(question);
    }
    if let Some(limit) = options.limit {
        questions = take_per_type(questions, limit);
    }
    Ok(questions)
}

/// `limit` questions per type, keeping file order, so a short run still
/// covers every type.
fn take_per_type(questions: Vec<Question>, limit: usize) -> Vec<Question> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    questions
        .into_iter()
        .filter(|q| {
            let count = seen.entry(q.question_type.clone()).or_default();
            *count += 1;
            *count <= limit
        })
        .collect()
}

fn load_chunks(path: &PathBuf) -> Result<HashMap<String, Vec<Chunk>>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut map = HashMap::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Case = serde_json::from_str(&line)?;
        map.insert(case.question_id, case.chunks);
    }
    Ok(map)
}

/// The cited evidence turns as context, in conversation order.
fn gold_chunks(question: &Question) -> Vec<Chunk> {
    let mut turns: Vec<&AnswerTurn> = question.answer_turns.iter().collect();
    turns.sort_by_key(|t| t.id);
    turns
        .into_iter()
        .map(|t| Chunk {
            session_id: t.session_id.clone(),
            text: format!("{}: {}", t.role, t.content),
        })
        .collect()
}

/// Token estimate used across the bench: bytes / 4.
fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Ranked chunks up to the token budget, in rank order.
fn budget_chunks(ranked: Vec<Chunk>, max_tokens: usize) -> (Vec<Chunk>, usize) {
    let mut used = 0;
    let mut kept = Vec::new();
    for chunk in ranked {
        let tokens = estimate_tokens(&chunk.text);
        if used + tokens > max_tokens {
            break;
        }
        used += tokens;
        kept.push(chunk);
    }
    (kept, used)
}

fn answer_and_judge(
    client: &Ollama,
    options: &QaOptions,
    question: &Question,
    ranked: Vec<Chunk>,
) -> QaCase {
    let (context, context_tokens) = budget_chunks(ranked, options.max_tokens);
    let mut case = QaCase {
        question_id: question.question_id.clone(),
        question_type: question.question_type.clone(),
        question: question.question.clone(),
        answer: String::new(),
        score: 0.0,
        verdicts: Vec::new(),
        failed_verdicts: 0,
        context_tokens,
        chunks_used: context.len(),
        answer_ms: 0,
        judge_ms: 0,
        error: None,
    };
    let started = Instant::now();
    let prompt = answer_prompt(question, &context, options.hints);
    match client.complete(&options.answer_model, &prompt, false) {
        Ok(answer) => case.answer = answer.trim().to_string(),
        Err(error) => {
            case.error = Some(format!("answer: {error:#}"));
            return case;
        }
    }
    case.answer_ms = started.elapsed().as_millis();

    let started = Instant::now();
    let scored = if question.question_type == "event_ordering" {
        score_event_ordering(client, options, question, &case.answer)
    } else {
        score_rubric(client, options, question, &case.answer)
    };
    case.judge_ms = started.elapsed().as_millis();
    match scored {
        Ok((score, verdicts, failed)) => {
            case.score = score;
            case.verdicts = verdicts;
            case.failed_verdicts = failed;
        }
        Err(error) => case.error = Some(format!("judge: {error:#}")),
    }
    case
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.trim().is_empty())
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn gold_text(gold: &Map<String, Value>, key: &str) -> Option<String> {
    gold.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The reference answer, by the same field preference as the past.dev harness.
fn gold_answer(gold: &Map<String, Value>) -> Option<String> {
    [
        "ideal_response",
        "answer",
        "expected_answer",
        "expected",
        "gold_answer",
        "reference",
        "ideal_answer",
        "ideal_summary",
        "expected_compliance",
    ]
    .iter()
    .find_map(|key| gold_text(gold, key))
}

fn rubric(gold: &Map<String, Value>) -> Vec<String> {
    let items = string_list(gold.get("rubric"));
    if !items.is_empty() {
        return items;
    }
    gold_answer(gold)
        .map(|answer| vec![format!("LLM response should contain: {answer}")])
        .unwrap_or_default()
}

/// Strip a "1st: " style ordinal prefix from an ordering topic.
fn strip_ordinal(topic: &str) -> String {
    let trimmed = topic.trim();
    if let Some((head, tail)) = trimmed.split_once(':') {
        let head = head.trim().to_ascii_lowercase();
        let ordinal = head.chars().take_while(|c| c.is_ascii_digit()).count();
        if ordinal > 0 && ["st", "nd", "rd", "th"].contains(&&head[ordinal..]) {
            return tail.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn answer_prompt(question: &Question, context: &[Chunk], hints: Hints) -> String {
    let gold = &question.gold;
    let mut guidance: Vec<String> = Vec::new();
    match question.question_type.as_str() {
        "abstention" => {
            guidance.push(
                "If the context does not explicitly contain the information asked for, reply: \"Based on the provided chat, there is no information related to <topic>.\" Do not guess or infer missing details."
                    .into(),
            );
            if hints == Hints::Exabase {
                if let Some(why) = gold_text(gold, "why_unanswerable") {
                    guidance.push(format!("Why this may be unanswerable: {why}"));
                }
            }
        }
        "event_ordering" => {
            guidance.push(
                "List the items in the order they were first brought up in the conversation, one item per line, numbered. Describe each item in a few words (never just a session number). List only the items asked for."
                    .into(),
            );
            if hints == Hints::Exabase {
                let topics = string_list(gold.get("ordering_tested"));
                if !topics.is_empty() {
                    let lines: Vec<String> = topics
                        .iter()
                        .map(|t| format!("- {}", strip_ordinal(t)))
                        .collect();
                    guidance.push(format!("Topics to order:\n{}", lines.join("\n")));
                }
            }
        }
        "knowledge_update" => guidance.push(
            "If a value changed over time, give only the most recent value.".into(),
        ),
        "temporal_reasoning" => {
            guidance.push(
                "Find the relevant dates in the context and show the date arithmetic step by step before the final answer."
                    .into(),
            );
            if hints == Hints::Exabase {
                let points = string_list(gold.get("time_points"));
                if !points.is_empty() {
                    guidance.push(format!("Key time points: {}", points.join("; ")));
                }
                if let Some(calc) = gold_text(gold, "calculation_required") {
                    guidance.push(format!("Calculation hint: {calc}"));
                }
            }
        }
        "multi_session_reasoning" => guidance.push(
            "Collect every relevant item across the whole context, remove duplicates, then count or combine them."
                .into(),
        ),
        "information_extraction" => guidance.push(
            "Give the value as first stated, unless the question asks about a later change.".into(),
        ),
        "contradiction_resolution" => guidance.push(
            "If the context holds statements that contradict each other on this point, say so, quote both, and ask which is correct."
                .into(),
        ),
        "summarization" => {
            guidance.push("Write a complete summary covering every relevant aspect.".into());
            if hints == Hints::Exabase {
                let aspects: Vec<String> = string_list(gold.get("rubric"))
                    .iter()
                    .map(|item| {
                        let text = item.rsplit_once(": ").map(|(_, t)| t).unwrap_or(item);
                        format!("- {text}")
                    })
                    .collect();
                if !aspects.is_empty() {
                    guidance.push(format!(
                        "Make sure the summary covers:\n{}",
                        aspects.join("\n")
                    ));
                }
            }
        }
        "instruction_following" => {
            guidance.push(
                "Follow any standing instructions the user gave earlier in the conversation.".into(),
            );
            if hints == Hints::Exabase {
                if let Some(instruction) = gold_text(gold, "instruction_being_tested") {
                    guidance.push(format!("Instruction to follow: {instruction}"));
                }
                let indicators = string_list(gold.get("compliance_indicators"));
                if !indicators.is_empty() {
                    guidance.push(format!("Compliance indicators: {}", indicators.join(", ")));
                }
            }
        }
        "preference_following" => {
            guidance.push(
                "Respect the preferences the user stated earlier in the conversation.".into(),
            );
            if hints == Hints::Exabase {
                if let Some(preference) = gold_text(gold, "preference_being_tested") {
                    guidance.push(format!("User's preference: {preference}"));
                }
            }
        }
        _ => {}
    }

    let context_json: Vec<Value> = context
        .iter()
        .map(|c| json!({"session": c.session_id, "text": c.text}))
        .collect();
    format!(
        "You answer questions about a long conversation between a user and an assistant, using memories retrieved from it.\n\
         Use ONLY the information in the retrieved context. Session numbers are chronological (session-0 is the earliest).\n\n\
         {}\n\n\
         Question: {}\n\n\
         Retrieved context:\n{}\n\n\
         Answer:",
        guidance.join("\n"),
        question.question,
        serde_json::to_string(&context_json).unwrap_or_default()
    )
}

fn rubric_prompt(question: &str, answer: &str, criterion: &str) -> String {
    format!(
        "You grade an AI assistant's answer against one criterion.\n\n\
         Question: {question}\n\n\
         Answer:\n{answer}\n\n\
         Criterion: {criterion}\n\n\
         Judge only whether the answer satisfies this criterion. A criterion like \"should state: X\" or \"should mention: X\" is satisfied when the answer says X or something with the same meaning; exact wording is not required. Do not judge anything else about the answer.\n\
         Score: 1.0 = fully satisfied, 0.5 = partially satisfied, 0.0 = not satisfied.\n\
         Reply with JSON only, reason first: {{\"reason\": \"<one sentence>\", \"score\": <number>}}"
    )
}

fn equivalence_prompt(reference: &str, candidate: &str) -> String {
    format!(
        "Do these two items describe the same topic or event?\n\n\
         Item A: {reference}\n\
         Item B: {candidate}\n\n\
         Reply with JSON only: {{\"same\": \"YES\"}} or {{\"same\": \"NO\"}}"
    )
}

/// Map a raw judge score onto 0 / 0.5 / 1.
fn round_rubric_score(raw: f64) -> f64 {
    if raw >= 0.75 {
        1.0
    } else if raw >= 0.25 {
        0.5
    } else {
        0.0
    }
}

fn score_rubric(
    client: &Ollama,
    options: &QaOptions,
    question: &Question,
    answer: &str,
) -> Result<(f64, Vec<Verdict>, usize)> {
    let items = rubric(&question.gold);
    if items.is_empty() {
        bail!("no rubric or gold answer");
    }
    let mut verdicts = Vec::new();
    let mut failed = 0;
    for criterion in items {
        let prompt = rubric_prompt(&question.question, answer, &criterion);
        let verdict = client
            .complete(&options.judge_model, &prompt, true)
            .and_then(|text| parse_rubric_verdict(&text));
        match verdict {
            Ok((raw, reason)) => verdicts.push(Verdict {
                criterion,
                raw: Some(raw),
                score: round_rubric_score(raw),
                reason,
            }),
            Err(error) => {
                failed += 1;
                verdicts.push(Verdict {
                    criterion,
                    raw: None,
                    score: 0.0,
                    reason: format!("judge failed: {error:#}"),
                });
            }
        }
    }
    let score = verdicts.iter().map(|v| v.score).sum::<f64>() / verdicts.len() as f64;
    Ok((score, verdicts, failed))
}

fn parse_rubric_verdict(text: &str) -> Result<(f64, String)> {
    let value: Value = serde_json::from_str(text.trim())
        .with_context(|| format!("judge reply is not JSON: {text}"))?;
    let raw = match value.get("score") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| anyhow!("judge reply has no score: {text}"))?;
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok((raw, reason))
}

/// Answer lines with list markers ("1.", "1)", "-", "*") removed.
fn list_items(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let line = line.trim();
            let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
            let rest = if digits > 0 {
                let after = &line[digits..];
                after
                    .strip_prefix('.')
                    .or_else(|| after.strip_prefix(')'))
                    .unwrap_or(line)
            } else {
                line.strip_prefix('-')
                    .or_else(|| line.strip_prefix('*'))
                    .unwrap_or(line)
            };
            rest.trim().to_string()
        })
        .filter(|item| !item.is_empty())
        .collect()
}

fn score_event_ordering(
    client: &Ollama,
    options: &QaOptions,
    question: &Question,
    answer: &str,
) -> Result<(f64, Vec<Verdict>, usize)> {
    let mut reference: Vec<String> = string_list(question.gold.get("ordering_tested"))
        .iter()
        .map(|t| strip_ordinal(t))
        .collect();
    if reference.is_empty() {
        reference = gold_answer(&question.gold)
            .map(|g| list_items(&g))
            .unwrap_or_default();
    }
    if reference.is_empty() {
        return Ok((0.0, Vec::new(), 0));
    }
    let items = list_items(answer);
    if items.is_empty() {
        return Ok((0.0, Vec::new(), 0));
    }

    let mut matched = vec![false; reference.len()];
    let mut renamed = Vec::new();
    let mut verdicts = Vec::new();
    let mut failed = 0;
    for item in &items {
        let mut name = item.clone();
        for (index, topic) in reference.iter().enumerate() {
            if matched[index] {
                continue;
            }
            let reply = client
                .complete(&options.judge_model, &equivalence_prompt(topic, item), true)
                .and_then(|text| parse_equivalence(&text));
            let same = match reply {
                Ok(same) => same,
                Err(_) => {
                    failed += 1;
                    false
                }
            };
            if same {
                matched[index] = true;
                name = topic.clone();
                verdicts.push(Verdict {
                    criterion: format!("{item} == {topic}"),
                    raw: Some(1.0),
                    score: 1.0,
                    reason: String::new(),
                });
                break;
            }
        }
        renamed.push(name);
    }
    Ok((ordering_score(&reference, &renamed), verdicts, failed))
}

fn parse_equivalence(text: &str) -> Result<bool> {
    let value: Value = serde_json::from_str(text.trim())
        .with_context(|| format!("judge reply is not JSON: {text}"))?;
    let same = value
        .get("same")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("judge reply has no `same`: {text}"))?;
    Ok(same.trim().eq_ignore_ascii_case("yes"))
}

/// `(tau_b + 1) / 2` between the reference order and the answer order, over
/// the union of their topics; a topic missing from one list ranks last there.
pub fn ordering_score(reference: &[String], answer: &[String]) -> f64 {
    let mut topics: Vec<&String> = Vec::new();
    for topic in reference.iter().chain(answer) {
        if !topics.contains(&topic) {
            topics.push(topic);
        }
    }
    let rank = |list: &[String], topic: &String| -> f64 {
        list.iter()
            .position(|t| t == topic)
            .map(|p| (p + 1) as f64)
            .unwrap_or((topics.len() + 1) as f64)
    };
    let xs: Vec<f64> = topics.iter().map(|t| rank(reference, t)).collect();
    let ys: Vec<f64> = topics.iter().map(|t| rank(answer, t)).collect();
    match kendall_tau_b(&xs, &ys) {
        Some(tau) => (tau + 1.0) / 2.0,
        None => 0.0,
    }
}

/// Kendall tau-b; `None` when either side has no untied pair.
pub fn kendall_tau_b(xs: &[f64], ys: &[f64]) -> Option<f64> {
    let (mut concordant, mut discordant, mut ties_x, mut ties_y) = (0i64, 0i64, 0i64, 0i64);
    for i in 0..xs.len() {
        for j in (i + 1)..xs.len() {
            let dx = xs[i] - xs[j];
            let dy = ys[i] - ys[j];
            if dx == 0.0 && dy == 0.0 {
                continue;
            } else if dx == 0.0 {
                ties_x += 1;
            } else if dy == 0.0 {
                ties_y += 1;
            } else if (dx > 0.0) == (dy > 0.0) {
                concordant += 1;
            } else {
                discordant += 1;
            }
        }
    }
    let n0 = (concordant + discordant + ties_x) as f64;
    let n1 = (concordant + discordant + ties_y) as f64;
    let denominator = (n0 * n1).sqrt();
    if denominator == 0.0 {
        None
    } else {
        Some((concordant - discordant) as f64 / denominator)
    }
}

fn summarize(options: &QaOptions, cases: &[QaCase]) -> QaSummary {
    let mut per_type: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for case in cases {
        per_type
            .entry(case.question_type.clone())
            .or_default()
            .push(case.score);
    }
    let mean = |v: &[f64]| {
        if v.is_empty() {
            0.0
        } else {
            v.iter().sum::<f64>() / v.len() as f64
        }
    };
    let per_type: BTreeMap<String, TypeScore> = per_type
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                TypeScore {
                    questions: v.len(),
                    mean: mean(&v),
                },
            )
        })
        .collect();
    let scores: Vec<f64> = cases.iter().map(|c| c.score).collect();
    let type_means: Vec<f64> = per_type.values().map(|t| t.mean).collect();
    let tokens: Vec<f64> = cases.iter().map(|c| c.context_tokens as f64).collect();
    QaSummary {
        answer_model: options.answer_model.clone(),
        judge_model: options.judge_model.clone(),
        hints: options.hints.as_str().to_string(),
        context: format!("{:?}", options.context).to_lowercase(),
        max_tokens: options.max_tokens,
        questions: cases.len(),
        micro_average: mean(&scores),
        macro_average: mean(&type_means),
        failed_questions: cases.iter().filter(|c| c.error.is_some()).count(),
        failed_verdicts: cases.iter().map(|c| c.failed_verdicts).sum(),
        mean_context_tokens: mean(&tokens),
        per_type,
    }
}

struct Ollama {
    client: reqwest::blocking::Client,
    url: String,
    num_ctx: u32,
}

impl Ollama {
    fn new(base: &str, num_ctx: u32) -> Result<Self> {
        Ok(Self {
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(600))
                .build()?,
            url: format!("{}/api/chat", base.trim_end_matches('/')),
            num_ctx,
        })
    }

    /// One user message, temperature 0; `json` asks Ollama for a JSON reply.
    fn complete(&self, model: &str, prompt: &str, json_reply: bool) -> Result<String> {
        let mut body = json!({
            "model": model,
            "messages": [{"role": "user", "content": prompt}],
            "stream": false,
            "options": {"temperature": 0, "num_ctx": self.num_ctx, "seed": 7},
        });
        if json_reply {
            body["format"] = json!("json");
        }
        let mut last_error = None;
        for _ in 0..3 {
            match self.client.post(&self.url).json(&body).send() {
                Ok(response) if response.status().is_success() => {
                    let value: Value = response.json()?;
                    return value["message"]["content"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| anyhow!("ollama reply without content"));
                }
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().unwrap_or_default();
                    last_error = Some(anyhow!("ollama {status}: {text}"));
                }
                Err(error) => last_error = Some(error.into()),
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("ollama call failed")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    #[test]
    fn ordering_score_perfect_reversed_and_partial() {
        let reference = s(&["a", "b", "c"]);
        assert_eq!(ordering_score(&reference, &s(&["a", "b", "c"])), 1.0);
        assert_eq!(ordering_score(&reference, &s(&["c", "b", "a"])), 0.0);
        // A missing topic ranks last, so a prefix in order still scores 1.
        assert_eq!(ordering_score(&reference, &s(&["a", "b"])), 1.0);
        let partial = ordering_score(&reference, &s(&["a", "c"]));
        assert!((partial - 2.0 / 3.0).abs() < 1e-9, "{partial}");
    }

    #[test]
    fn single_topic_scores_zero_like_scipy_nan() {
        assert_eq!(ordering_score(&s(&["a"]), &s(&["a"])), 0.0);
    }

    #[test]
    fn list_items_strips_markers() {
        assert_eq!(
            list_items("1. one\n2) two\n- three\n\n* four"),
            s(&["one", "two", "three", "four"])
        );
    }

    #[test]
    fn strip_ordinal_prefix() {
        assert_eq!(
            strip_ordinal("1st: Core functionality"),
            "Core functionality"
        );
        assert_eq!(strip_ordinal("Note: keep"), "Note: keep");
    }

    #[test]
    fn rubric_rounding() {
        assert_eq!(round_rubric_score(0.8), 1.0);
        assert_eq!(round_rubric_score(0.5), 0.5);
        assert_eq!(round_rubric_score(0.1), 0.0);
    }

    #[test]
    fn budget_stops_at_limit() {
        let chunk = |t: &str| Chunk {
            session_id: "s".into(),
            text: t.into(),
        };
        let (kept, used) = budget_chunks(vec![chunk("aaaa"), chunk("bbbbbbbb"), chunk("c")], 2);
        assert_eq!(kept.len(), 1);
        assert_eq!(used, 1);
    }
}
