//! Evidence-turn scoring for the retrieval benchmarks, and the LoCoMo
//! converter. Behind the `benchmarks` feature.
//!
//! Session-level recall says whether the right conversation came back.
//! Evidence-turn recall says whether the turns that hold the answer did: the
//! share of a question's annotated turns found in the drawers a search
//! returns, cut at K drawers or at a token budget.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// One annotated turn that holds part of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceTurn {
    pub session_id: String,
    pub content: String,
}

/// Where the returned drawers are cut: the first K, or as many as fit a
/// token budget (four bytes a token, as `palace gain` counts them).
pub const CUTS: [Cut; 5] = [
    Cut::Drawers(5),
    Cut::Drawers(10),
    Cut::Tokens(2_000),
    Cut::Tokens(4_000),
    Cut::Tokens(8_000),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    Drawers(usize),
    Tokens(usize),
}

impl Cut {
    pub fn name(self) -> String {
        match self {
            Cut::Drawers(k) => format!("k{k}"),
            Cut::Tokens(t) => format!("t{t}"),
        }
    }
}

fn words(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn five_grams(words: &[String]) -> HashSet<&[String]> {
    words.windows(5).collect()
}

/// True when `drawer` holds `turn`: half of the turn's word 5-grams (20 are
/// enough, since a long reply is split over several drawers), or, for a turn
/// under five words, all its words in order.
pub fn turn_held(turn: &str, drawer: &str) -> bool {
    let turn_words = words(turn);
    let drawer_words = words(drawer);
    if turn_words.is_empty() {
        return false;
    }
    if turn_words.len() < 5 {
        return drawer_words
            .windows(turn_words.len())
            .any(|window| window == turn_words.as_slice());
    }
    let wanted = five_grams(&turn_words);
    let have = five_grams(&drawer_words);
    let need = wanted.len().div_ceil(2).min(20);
    wanted.iter().filter(|gram| have.contains(*gram)).count() >= need
}

/// One question's evidence-turn scores at every cut.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnScores {
    pub turns: usize,
    /// Turns no drawer holds (lost in chunking); counted as missed.
    pub unreachable: usize,
    /// Per cut: (share of turns returned, all returned, any returned, tokens).
    pub at: BTreeMap<String, (f64, bool, bool, usize)>,
}

/// Score `evidence` against drawers in the order a search returned them:
/// `(session id, text)` best first.
pub fn score_turns(evidence: &[EvidenceTurn], ranked: &[(&str, &str)]) -> Option<TurnScores> {
    if evidence.is_empty() {
        return None;
    }
    // For each turn, the earliest rank of a drawer of its session holding it.
    let first_rank: Vec<Option<usize>> = evidence
        .iter()
        .map(|turn| {
            ranked.iter().position(|(session, text)| {
                *session == turn.session_id && turn_held(&turn.content, text)
            })
        })
        .collect();
    let mut cumulative = Vec::with_capacity(ranked.len());
    let mut total = 0;
    for (_, text) in ranked {
        total += text.len() / 4;
        cumulative.push(total);
    }
    let mut at = BTreeMap::new();
    for cut in CUTS {
        let count = match cut {
            Cut::Drawers(k) => k.min(ranked.len()),
            Cut::Tokens(budget) => cumulative
                .iter()
                .take_while(|tokens| **tokens <= budget)
                .count(),
        };
        let found = first_rank
            .iter()
            .filter(|rank| rank.is_some_and(|rank| rank < count))
            .count();
        let tokens = if count == 0 { 0 } else { cumulative[count - 1] };
        at.insert(
            cut.name(),
            (
                found as f64 / evidence.len() as f64,
                found == evidence.len(),
                found > 0,
                tokens,
            ),
        );
    }
    Some(TurnScores {
        turns: evidence.len(),
        unreachable: first_rank.iter().filter(|rank| rank.is_none()).count(),
        at,
    })
}

/// Evidence-turn scores averaged over questions, overall and per type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnSummary {
    pub questions: usize,
    /// Per cut: mean share of turns returned.
    pub recall: BTreeMap<String, f64>,
    /// Per cut: share of questions with every turn returned.
    pub all: BTreeMap<String, f64>,
    /// Per cut: share of questions with at least one turn returned.
    pub any: BTreeMap<String, f64>,
    /// Per cut: mean tokens returned.
    pub tokens: BTreeMap<String, f64>,
    pub per_question_type: BTreeMap<String, TurnTypeSummary>,
    #[serde(skip)]
    sums: BTreeMap<String, [f64; 4]>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnTypeSummary {
    pub questions: usize,
    pub recall: BTreeMap<String, f64>,
    pub all: BTreeMap<String, f64>,
    #[serde(skip)]
    sums: BTreeMap<String, [f64; 2]>,
}

impl TurnSummary {
    pub fn record(&mut self, question_type: &str, scores: &TurnScores) {
        self.questions += 1;
        let kind = self
            .per_question_type
            .entry(question_type.to_string())
            .or_default();
        kind.questions += 1;
        for (cut, (recall, all, any, tokens)) in &scores.at {
            let sums = self.sums.entry(cut.clone()).or_default();
            sums[0] += recall;
            sums[1] += f64::from(u8::from(*all));
            sums[2] += f64::from(u8::from(*any));
            sums[3] += *tokens as f64;
            let n = self.questions as f64;
            self.recall.insert(cut.clone(), sums[0] / n);
            self.all.insert(cut.clone(), sums[1] / n);
            self.any.insert(cut.clone(), sums[2] / n);
            self.tokens.insert(cut.clone(), sums[3] / n);

            let type_sums = kind.sums.entry(cut.clone()).or_default();
            type_sums[0] += recall;
            type_sums[1] += f64::from(u8::from(*all));
            let m = kind.questions as f64;
            kind.recall.insert(cut.clone(), type_sums[0] / m);
            kind.all.insert(cut.clone(), type_sums[1] / m);
        }
    }
}

/// The evidence turns of a LongMemEval question: the turns marked
/// `has_answer` in its haystack.
pub fn longmemeval_turns(value: &Value) -> Vec<EvidenceTurn> {
    let ids = value.get("haystack_session_ids").and_then(Value::as_array);
    let sessions = value.get("haystack_sessions").and_then(Value::as_array);
    let (Some(ids), Some(sessions)) = (ids, sessions) else {
        return Vec::new();
    };
    let mut turns = Vec::new();
    for (id, session) in ids.iter().zip(sessions) {
        let (Some(id), Some(session)) = (id.as_str(), session.as_array()) else {
            continue;
        };
        for turn in session {
            if turn.get("has_answer").and_then(Value::as_bool) == Some(true) {
                if let Some(content) = turn.get("content").and_then(Value::as_str) {
                    turns.push(EvidenceTurn {
                        session_id: id.to_string(),
                        content: content.to_string(),
                    });
                }
            }
        }
    }
    turns
}

const LOCOMO_CATEGORIES: [(i64, &str); 5] = [
    (1, "1-multi-hop"),
    (2, "2-temporal"),
    (3, "3-open-domain"),
    (4, "4-single-hop"),
    (5, "5-adversarial"),
];

/// LoCoMo's `locomo10.json` as canonical benchmark JSONL, one line per
/// question. Each session becomes role/content turns, `speaker_a` on the
/// user side, so Palace chunks it like any mined chat; each turn starts with
/// the speaker's name and an image turn carries its caption. Evidence turns
/// keep their text. Category 5 (adversarial, no evidence) and questions
/// without evidence get no gold and stay unscored.
pub fn convert_locomo(raw: &str) -> Result<String> {
    let samples: Vec<Value> = serde_json::from_str(raw).context("parsing locomo10.json")?;
    let mut out = String::new();
    for sample in samples {
        let sample_id = sample
            .get("sample_id")
            .and_then(Value::as_str)
            .context("LoCoMo sample without sample_id")?;
        let conversation = sample
            .get("conversation")
            .and_then(Value::as_object)
            .context("LoCoMo sample without conversation")?;
        let speaker_a = conversation
            .get("speaker_a")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut numbers: Vec<u32> = conversation
            .keys()
            .filter_map(|key| key.strip_prefix("session_"))
            .filter_map(|rest| rest.parse().ok())
            .collect();
        numbers.sort_unstable();
        let mut sessions = Vec::new();
        let mut turn_text = BTreeMap::new();
        let mut last_date = None;
        for number in numbers {
            let Some(turns) = conversation
                .get(&format!("session_{number}"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            let session_id = format!("S{number}");
            let mut rows = Vec::new();
            for turn in turns {
                let speaker = turn
                    .get("speaker")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let mut text = turn
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if let Some(caption) = turn.get("blip_caption").and_then(Value::as_str) {
                    text = format!("{text} [shares a photo: {caption}]");
                }
                let content = format!("{speaker}: {text}");
                if let Some(dia_id) = turn.get("dia_id").and_then(Value::as_str).and_then(dia_key) {
                    turn_text.insert(dia_id, (session_id.clone(), content.clone()));
                }
                let role = if speaker == speaker_a {
                    "user"
                } else {
                    "assistant"
                };
                rows.push(serde_json::json!({ "role": role, "content": content }));
            }
            let date = conversation
                .get(&format!("session_{number}_date_time"))
                .and_then(Value::as_str)
                .and_then(locomo_date);
            if date.is_some() {
                last_date.clone_from(&date);
            }
            sessions.push(serde_json::json!({
                "session_id": session_id,
                "date": date,
                "turns": rows,
            }));
        }
        let questions = sample
            .get("qa")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (index, qa) in questions.iter().enumerate() {
            let category = qa.get("category").and_then(Value::as_i64).unwrap_or(0);
            let label = LOCOMO_CATEGORIES
                .iter()
                .find(|(id, _)| *id == category)
                .map_or("unknown", |(_, name)| *name);
            // Evidence ids sometimes come joined ("D8:6; D9:17"); take every
            // "D<session>:<turn>" in each entry.
            let mut evidence: Vec<EvidenceTurn> = Vec::new();
            if category != 5 {
                for entry in qa
                    .get("evidence")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    // Ids that name no turn (a few annotations do) are dropped.
                    for id in entry
                        .as_str()
                        .map(dia_ids)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|id| dia_key(id))
                    {
                        if let Some((session_id, content)) = turn_text.get(&id) {
                            evidence.push(EvidenceTurn {
                                session_id: session_id.clone(),
                                content: content.clone(),
                            });
                        }
                    }
                }
            }
            let mut gold: Vec<String> = evidence
                .iter()
                .map(|turn| turn.session_id.clone())
                .collect();
            gold.sort();
            gold.dedup();
            let line = serde_json::json!({
                "question_id": format!("{sample_id}_q{index}"),
                "question_type": label,
                "question": qa.get("question").and_then(Value::as_str).unwrap_or_default(),
                "question_date": last_date,
                "conversation_id": sample_id,
                "sessions": sessions,
                "answer_session_ids": gold,
                "answer_turns": evidence,
            });
            out.push_str(&serde_json::to_string(&line)?);
            out.push('\n');
        }
    }
    Ok(out)
}

/// Every "D<n>:<m>" in `text`.
fn dia_ids(text: &str) -> Vec<String> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == ':'))
        .filter(|part| {
            part.strip_prefix('D').is_some_and(|rest| {
                rest.split_once(':').is_some_and(|(a, b)| {
                    !a.is_empty()
                        && !b.is_empty()
                        && a.chars().all(|c| c.is_ascii_digit())
                        && b.chars().all(|c| c.is_ascii_digit())
                })
            })
        })
        .map(str::to_string)
        .collect()
}

/// A dialog id with its numbers read as numbers, so "D30:05" is "D30:5".
fn dia_key(id: &str) -> Option<String> {
    let (session, turn) = id.strip_prefix('D')?.split_once(':')?;
    Some(format!(
        "D{}:{}",
        session.parse::<u32>().ok()?,
        turn.parse::<u32>().ok()?
    ))
}

/// LoCoMo's "1:56 pm on 8 May, 2023" as RFC 3339.
fn locomo_date(text: &str) -> Option<String> {
    let (time, date) = text.trim().split_once(" on ")?;
    let (clock, half) = time.trim().split_once(' ')?;
    let (hour, minute) = clock.split_once(':')?;
    let mut hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    hour %= 12;
    if half.eq_ignore_ascii_case("pm") {
        hour += 12;
    }
    let mut parts = date.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month = parts.next()?.trim_end_matches(',');
    let year: i32 = parts.next()?.parse().ok()?;
    let month = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ]
    .iter()
    .position(|name| name.eq_ignore_ascii_case(month))? as u32
        + 1;
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawer_holds_a_turn_it_contains() {
        let turn = "I went to a LGBTQ support group yesterday and it was so powerful.";
        let drawer = format!("> Caroline: {turn}\nMelanie: Wow, that's cool!");
        assert!(turn_held(turn, &drawer));
        assert!(!turn_held(
            turn,
            "> Caroline: I painted a sunrise last year."
        ));
    }

    #[test]
    fn a_short_turn_needs_all_its_words_in_order() {
        assert!(turn_held(
            "Yes, totally!",
            "> Melanie: yes totally! see you"
        ));
        assert!(!turn_held("Yes, totally!", "> Melanie: totally yes"));
    }

    #[test]
    fn half_of_a_long_turn_is_enough() {
        let turn: String = (0..60).map(|i| format!("word{i} ")).collect();
        let first_half: String = (0..32).map(|i| format!("word{i} ")).collect();
        let first_tenth: String = (0..8).map(|i| format!("word{i} ")).collect();
        assert!(turn_held(&turn, &first_half));
        assert!(!turn_held(&turn, &first_tenth));
    }

    #[test]
    fn turn_scores_cut_at_drawers_and_at_tokens() {
        let evidence = vec![
            EvidenceTurn {
                session_id: "S1".into(),
                content: "the blue heron nests by the old mill pond".into(),
            },
            EvidenceTurn {
                session_id: "S2".into(),
                content: "we moved the shed behind the garage in spring".into(),
            },
        ];
        let filler = "x".repeat(4_000);
        let ranked = vec![
            ("S1", "the blue heron nests by the old mill pond each year"),
            ("S3", filler.as_str()),
            ("S3", filler.as_str()),
            ("S1", "the blue heron nests by the old mill pond"),
            ("S2", "we moved the shed behind the garage in spring"),
            ("S2", "we moved the shed behind the garage in spring"),
        ];
        let scores = score_turns(&evidence, &ranked).expect("evidence present");
        // Drawers hold 12, 1000, 1000, 10 and 11 tokens.
        assert_eq!(scores.at["k5"], (1.0, true, true, 2_033));
        assert_eq!(scores.at["t2000"], (0.5, false, true, 1_012));
        assert_eq!(scores.unreachable, 0);
        assert!(score_turns(&[], &ranked).is_none());
    }

    #[test]
    fn locomo_becomes_canonical_questions_with_evidence() {
        let raw = r#"[{
            "sample_id": "conv-1",
            "conversation": {
                "speaker_a": "Ann", "speaker_b": "Bo",
                "session_1_date_time": "1:56 pm on 8 May, 2023",
                "session_1": [
                    {"speaker": "Ann", "dia_id": "D1:1", "text": "I adopted a dog."},
                    {"speaker": "Bo", "dia_id": "D1:2", "text": "Lovely!", "blip_caption": "a puppy"}
                ],
                "session_2_date_time": "9:00 am on 2 June, 2023",
                "session_2": [{"speaker": "Ann", "dia_id": "D2:1", "text": "The dog is called Rex."}]
            },
            "qa": [
                {"question": "What is the dog called?", "answer": "Rex", "evidence": ["D1:1; D2:1"], "category": 1},
                {"question": "Did Ann adopt a cat?", "evidence": ["D1:1"], "category": 5}
            ]
        }]"#;
        let out = convert_locomo(raw).expect("converts");
        let lines: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["question_type"], "1-multi-hop");
        assert_eq!(
            lines[0]["answer_session_ids"],
            serde_json::json!(["S1", "S2"])
        );
        assert_eq!(
            lines[0]["answer_turns"][1]["content"],
            "Ann: The dog is called Rex."
        );
        assert_eq!(lines[0]["question_date"], "2023-06-02T09:00:00Z");
        assert_eq!(lines[0]["sessions"][0]["date"], "2023-05-08T13:56:00Z");
        assert_eq!(
            lines[0]["sessions"][0]["turns"][1],
            serde_json::json!({"role": "assistant", "content": "Bo: Lovely! [shares a photo: a puppy]"})
        );
        assert_eq!(lines[1]["answer_session_ids"], serde_json::json!([]));
    }
}
