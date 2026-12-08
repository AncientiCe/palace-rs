# Benchmarks

Retrieval quality and speed of Palace. No LLM at any stage, no GPU, no API
calls: a local embedder (`all-MiniLM-L6-v2`, int8) and Palace's hybrid search
on one SQLite file.

## LongMemEval

[LongMemEval](https://github.com/xiaowu0162/LongMemEval) asks questions about a
long chat history. Each question comes with its own haystack of past sessions,
and the retriever has to find the session that holds the answer.

### `s_cleaned`: about 50 sessions (115k tokens) per question

| Questions | R@1 | R@5 | R@10 |
|---|---:|---:|---:|
| All 500 (29 Oct run) | 0.912 | **0.986** | 0.994 |
| 470, abstention excluded (the usual convention) | 0.913 | **0.987** | 0.996 |

| Question type | Questions | R@1 | R@5 | R@10 |
|---|---:|---:|---:|---:|
| knowledge-update | 72 | 0.958 | 1.000 | 1.000 |
| multi-session | 121 | 0.909 | 0.992 | 1.000 |
| single-session-assistant | 56 | 1.000 | 1.000 | 1.000 |
| single-session-preference | 30 | 0.767 | 0.933 | 0.933 |
| single-session-user | 64 | 0.984 | 1.000 | 1.000 |
| temporal-reasoning | 127 | 0.850 | 0.976 | 1.000 |
| abstention (29 Oct run) | 30 | 0.867 | 0.967 | 0.967 |

R@1 on the 470 was 0.915 until a chunking fix in November changed one
haystack; one temporal question moved from first to second place.

#### Every gold session, and what comes back

Some questions need several sessions. The tables above count a question as
found when any one of its gold sessions is in the top K (`recall_any`).
`recall_all` counts it only when every one of them is. On the 470:

| Metric | @5 | @10 |
|---|---:|---:|
| `recall_any` | 0.987 | 0.996 |
| `recall_all` | 0.900 | 0.938 |

| Question type | Questions | `recall_all@5` | `recall_all@10` |
|---|---:|---:|---:|
| knowledge-update | 72 | 0.986 | 1.000 |
| multi-session | 121 | 0.818 | 0.876 |
| single-session-assistant | 56 | 1.000 | 1.000 |
| single-session-preference | 30 | 0.933 | 0.933 |
| single-session-user | 64 | 1.000 | 1.000 |
| temporal-reasoning | 127 | 0.827 | 0.906 |

The five drawers behind the @5 figures, the best one from each session, hold
about 1,700 tokens between them: 1.3% of the haystack. The ten behind @10
hold about 3,300. Tokens are counted as four bytes of text.

A search returns drawers, and one session can fill several places. Counted
over the drawers a search actually returns:

| | Any gold session | Every gold session |
|---|---:|---:|
| First 5 drawers | 0.979 | 0.819 |
| First 10 drawers | 0.991 | 0.904 |

#### The turns that hold the answer

LongMemEval marks the turns that contain each answer. Evidence-turn recall
is the share of those turns found in the drawers a search returns. A drawer
holds a turn when it has half of the turn's five-word sequences (20 are
enough), or all its words in order for a turn under five words. This is our
own metric, not part of the official evaluation.

| First 5 drawers | First 10 drawers | Within 2,000 tokens | Within 4,000 tokens | Within 8,000 tokens |
|---:|---:|---:|---:|---:|
| 0.753 | 0.859 | 0.770 | 0.864 | 0.926 |

### `m_cleaned`: about 500 sessions (1.5M tokens) per question

Ten times the haystack of `s_cleaned`: around 4,000 drawers to search per
question.

| Questions | R@1 | R@5 | R@10 |
|---|---:|---:|---:|
| 470, abstention excluded | 0.734 | **0.919** | 0.949 |

| Question type | Questions | R@1 | R@5 | R@10 | `recall_all@5` | `recall_all@10` |
|---|---:|---:|---:|---:|---:|---:|
| knowledge-update | 72 | 0.889 | 0.986 | 1.000 | 0.917 | 0.958 |
| multi-session | 121 | 0.678 | 0.934 | 0.975 | 0.479 | 0.645 |
| single-session-assistant | 56 | 0.982 | 1.000 | 1.000 | 1.000 | 1.000 |
| single-session-preference | 30 | 0.300 | 0.700 | 0.733 | 0.700 | 0.733 |
| single-session-user | 64 | 0.719 | 0.953 | 0.953 | 0.953 | 0.953 |
| temporal-reasoning | 127 | 0.701 | 0.866 | 0.921 | 0.638 | 0.748 |
| All | 470 | 0.734 | 0.919 | 0.949 | 0.730 | 0.811 |

Evidence turns in the first 10 drawers: 0.723; within 8,000 tokens: 0.817.

#### Compared with the LongMemEval paper

The LongMemEval paper ([arXiv 2410.10813](https://arxiv.org/abs/2410.10813),
Table 3) reports session-level retrieval on `m_cleaned` with Stella V5, a
1.5B-parameter dense retriever. No memory vendor we found publishes retrieval
recall on M.

| System | Index | Recall@5 | Recall@10 |
|---|---|---:|---:|
| Stella V5 1.5B (paper) | session text | 0.706 | 0.783 |
| Stella V5 1.5B (paper) | session text plus facts an LLM extracted from it | 0.732 | 0.862 |
| Palace, MiniLM-L6 int8 (22M) | verbatim exchanges, no LLM | **0.919** | **0.949** |
| Palace, every gold session (`recall_all`) | verbatim exchanges, no LLM | 0.730 | 0.811 |

The paper does not say whether its Recall@k counts a question when any gold
session is retrieved or only when all are. Its evaluation code computes both
(`recall_any` and `recall_all` in `src/retrieval/eval_utils.py`). The
`recall_any` reading is the likelier one; the bold Palace row is scored that
way. Under the strict reading, compare Palace's `recall_all` row instead:
above the session-text row, level with the fact-extraction row at 5 (0.730
against 0.732) and below it at 10.

## LoCoMo

[LoCoMo](https://github.com/snap-research/locomo) has ten long conversations
between two people, about 27 sessions each, and 1,986 questions. The 1,536
with annotated evidence are scored; category 5 (adversarial, no evidence) is
left out. Speaker A's turns are stored as the user side, so every exchange is
one drawer, as `palace mine-convos` stores a chat.

| Category | Questions | R@1 | R@5 | R@10 | `recall_all@5` | `recall_all@10` | Evidence turns, first 10 drawers |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 multi-hop | 282 | 0.482 | 0.844 | 0.950 | 0.355 | 0.546 | 0.39 |
| 2 temporal | 321 | 0.660 | 0.897 | 0.941 | 0.866 | 0.931 | 0.76 |
| 3 open-domain | 92 | 0.370 | 0.707 | 0.880 | 0.478 | 0.630 | 0.36 |
| 4 single-hop | 841 | 0.765 | 0.943 | 0.976 | 0.943 | 0.976 | 0.81 |
| All | 1,536 | 0.667 | 0.901 | 0.958 | 0.791 | 0.867 | 0.695 |

The first 5 drawers hold about 370 tokens; within 2,000 tokens, 0.791 of the
evidence turns come back, and 0.934 within 8,000.

## BEAM

[BEAM](https://arxiv.org/abs/2510.27246) has long coding and planning
conversations of one user, at 100K, 500K, 1M and 10M tokens, with questions
on ten memory abilities. Its official score is answer quality judged by an
LLM; these are retrieval figures only. A BEAM conversation has 3 to 10
sessions, so session recall is close to 1 and says little; the turns BEAM
cites as evidence are the useful measure. Abstention questions cite none and
are not scored.

| Size | Questions | Drawers | R@1 | R@5 | `recall_all@5` | Evidence turns, first 10 drawers | Within 8,000 tokens | Query |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 100K | 355 | 7,694 | 0.775 | 1.000 | 1.000 | 0.561 | 0.650 | 10 ms |
| 500K | 629 | 49,749 | 0.665 | 0.944 | 0.723 | 0.489 | 0.566 | 39 ms |
| 1M | 625 | 100,833 | 0.630 | 0.936 | 0.709 | 0.360 | 0.439 | 85 ms |

Evidence turns in the first 10 drawers, by ability:

| Ability | 100K | 500K | 1M |
|---|---:|---:|---:|
| temporal reasoning | 0.85 | 0.74 | 0.62 |
| knowledge update | 0.82 | 0.65 | 0.57 |
| information extraction | 0.77 | 0.64 | 0.48 |
| contradiction resolution | 0.76 | 0.71 | 0.48 |
| multi-session reasoning | 0.56 | 0.68 | 0.35 |
| preference following | 0.54 | 0.43 | 0.33 |
| summarization | 0.28 | 0.17 | 0.12 |
| event ordering | 0.25 | 0.08 | 0.05 |
| instruction following | 0.19 | 0.30 | 0.22 |

Summarization and event ordering cite eight or more turns, more than ten
drawers can hold. Instruction-following questions don't name the rule they
test, so no similarity search finds it; in Palace a standing rule reaches the
agent through session-start recall instead. The 10M split was not run.

### Method

- **Data:** `longmemeval_s_cleaned.json` and `longmemeval_m_cleaned.json`
  from [xiaowu0162/longmemeval-cleaned](https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned);
  `locomo10.json` from [snap-research/locomo](https://github.com/snap-research/locomo);
  the 100K, 500K and 1M splits of [Mohammadta/BEAM](https://huggingface.co/datasets/Mohammadta/BEAM).
- **Storage:** each session goes through the same normaliser and chunker as
  `palace mine-convos`, one drawer per user turn and its reply, stored
  verbatim. Nothing is filtered, summarised, or extracted by an LLM.
- **Retrieval:** Palace's normal hybrid search (BM25 fused with cosine
  similarity, plus its ranking rules), `minilm-l6-v2-q8`. A session ranks by
  its best drawer. Each question is asked on its own `question_date`, so
  relative dates ("two weeks ago") resolve as they would in a live palace.
- **Metric:** `recall_any@K` at session level: a hit if any gold session is in
  the top K. `recall_all@K` needs every gold session in the top K.
  Evidence-turn recall is described under LongMemEval above.
- **No parameters were fitted on any of these datasets.**
- **Version:** LongMemEval S and M, LoCoMo and BEAM figures are from 29 Nov
  2026 runs of the ranking on `main` (redundancy-based spreading of long
  conversations). A re-run of M on 8 Dec 2026 gave the same figures. Our
  own runs, not independently reproduced.
- **Hardware:** Windows, 16 threads, CPU only. Average query time per
  question: 8 ms on `s_cleaned`, 97 ms on `m_cleaned`, 7 ms on LoCoMo,
  85 ms on BEAM 1M.

The runner, `palace-bench`, lives on the
[`benchmarks/longmemeval-beam-runner`](https://github.com/AncientiCe/palace-rs/tree/benchmarks/longmemeval-beam-runner)
branch:

```bash
palace-bench long-mem-eval data/longmemeval/longmemeval_s_cleaned.json \
  data/out/longmemeval/s_cleaned --model minilm-l6-v2-q8 --chunking exchange \
  --include-abstention
```

Leave out `--include-abstention` for the 470-question set. LoCoMo and BEAM
are converted first, then run with `palace-bench beam`:

```bash
palace-bench prepare-locomo data/locomo/locomo10.json data/locomo/locomo10_canonical.jsonl
palace-bench beam data/locomo/locomo10_canonical.jsonl data/out/locomo \
  --model minilm-l6-v2-q8 --chunking exchange
```

See the branch's `BENCHMARKS.md` for datasets and setup.

## Coding-agent memory eval

A fixture of realistic project memories (decisions, past failures, commands,
conventions, preferences, current direction) with 51 questions such as "why
did we choose bundled sqlite?" or "what clippy command should I run?".

| Model | R@1 | R@5 |
|---|---:|---:|
| `minilm-l6-v2-q8` (default) | 0.882 | 1.000 |
| `minilm-l6-v2` | 0.882 | 1.000 |
| Keyword-only | 0.804 | 0.961 |

```bash
cargo test --test coding_agent_eval -- --nocapture
```

Measured 29 Nov 2026, untuned. The ranker used to carry a few phrases taken
from this eval's questions; with them it scored 0.902 (default model) and
0.863 (keyword-only), so they bought one and three of the 51 questions and
nothing outside this eval. They were removed. Before 20 Nov the default
model scored 0.922 with them; that day keyword matches outside the closest
drawers started keeping their real cosine instead of 0, and one preference
question now ranks a near-identical drawer first.

## Embedding model bake-off

Every [embedding model](../README.md#embedding-models) on the coding-agent
eval, on 200 known-item probes from a real palace of about 14,300 drawers
(400 drawers sampled), and on speed. Measured 29 Nov 2026, untuned ranking.
The probes are sampled from a live palace, so they shift a little as it
grows.

| Model | Coding eval R@1 / R@5 | Palace probes R@1 / R@5 | Indexing | Query p95 |
|---|---:|---:|---:|---:|
| `minilm-l6-v2-q8` (default) | **0.882** / 1.000 | 0.890 / 0.985 | **152 drawers/s** | **2.0 ms** |
| `minilm-l6-v2` | **0.882** / 1.000 | 0.900 / 0.985 | 128 drawers/s | 2.4 ms |
| `bge-small` | 0.843 / 1.000 | **0.920** / 0.985 | 59 drawers/s | 6.7 ms |
| `bge-small-q8` | 0.843 / 1.000 | 0.915 / 0.985 | 69 drawers/s | 5.7 ms |
| `bge-base-q8` | 0.843 / 1.000 | 0.915 / 0.985 | 37 drawers/s | 6.8 ms |

On real-palace probes the BGE models are slightly ahead at R@1 (3 to 6 more
of the 200 probes); on the coding eval MiniLM is ahead by two questions, and
it indexes about twice as fast.

```bash
PALACE_RUN_BAKEOFF=1 PALACE_BAKEOFF_DB=~/.palace/palace/palace.db \
  cargo test --release --test embedding_bakeoff -- --nocapture
```

Windows, 16 threads. Each probe is an inner sentence of a drawer with about
30% of its words dropped.
