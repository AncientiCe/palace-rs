#[cfg(feature = "benchmarks")]
use anyhow::Result;
#[cfg(feature = "benchmarks")]
use clap::{Args, Parser, Subcommand};
#[cfg(feature = "benchmarks")]
use palace::beam_qa::{run_beam_qa, ContextSource, Hints, QaOptions};
#[cfg(feature = "benchmarks")]
use palace::benchmarks::{
    prepare_beam_jsonl, run_benchmark, BenchmarkSummary, Chunking, RunOptions,
};
#[cfg(feature = "benchmarks")]
use palace::embedding_models::{self, ModelSpec};
#[cfg(feature = "benchmarks")]
use palace::ranker::Spread;
#[cfg(feature = "benchmarks")]
use std::path::PathBuf;

#[cfg(feature = "benchmarks")]
#[derive(Parser)]
#[command(
    name = "palace-bench",
    version = env!("CARGO_PKG_VERSION"),
    about = "Retrieval benchmark harness for Palace"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[cfg(feature = "benchmarks")]
#[derive(Args)]
struct RunArgs {
    /// Input file: LongMemEval JSON or canonical BEAM JSONL.
    input: PathBuf,
    /// Directory for outputs; each model writes *_cases.jsonl and
    /// *_summary.json under <output_dir>/<model-id>/.
    output_dir: PathBuf,
    /// Maximum questions to evaluate.
    #[arg(long)]
    limit: Option<usize>,
    /// Use BM25-only retrieval without embedding model downloads.
    #[arg(long)]
    bm25_only: bool,
    /// Embedding model ids, comma-separated, or `all` for every model.
    #[arg(long, value_delimiter = ',', default_value = embedding_models::DEFAULT_MODEL_ID)]
    model: Vec<String>,
    /// How sessions become drawers; chunked modes rank a session by its best
    /// chunk. Non-session modes write to <output_dir>/<model-id>-<mode>/.
    #[arg(long, value_enum, default_value_t = Chunking::Session)]
    chunking: Chunking,
    /// Also write each case's best N chunk scores to the cases file, for
    /// comparing ranking rules offline.
    #[arg(long, default_value_t = 0)]
    dump_chunks: usize,
    /// LongMemEval: also evaluate the 30 abstention (`_abs`) questions, for
    /// the full 500-question set. Skipped by default.
    #[arg(long)]
    include_abstention: bool,
    /// Keep document vectors here across runs, one file per model recipe
    /// (model, sequence length, tokenizer revision).
    #[arg(long)]
    vector_cache: Option<PathBuf>,
    /// Write every question with its drawers and query vector, and every
    /// distinct drawer text, for replaying the ranker offline.
    #[arg(long)]
    research_dump: bool,
    /// Which lower drawers lose the source decay for a higher one. A value
    /// other than `redundancy` (the default) writes to <output_dir>/<model-id>-<mode>-<spread>/.
    #[arg(long, value_enum, default_value_t = SpreadArg::Redundancy)]
    spread: SpreadArg,
    /// Experiment: stem keyword terms (Snowball English) in the index and
    /// the query. Writes to <output_dir>/<model-id>-<mode>[-<spread>]-stem/.
    #[arg(long)]
    stem: bool,
    /// Ask every question of one shared haystack, the union of all their
    /// sessions; with --limit N, a palace of N questions' sessions. Writes to
    /// <output_dir>/<model-id>-<mode>[-<spread>][-stem]-pool<N>/.
    #[arg(long)]
    pool: bool,
}

#[cfg(feature = "benchmarks")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum SpreadArg {
    /// Every later drawer of the same source (the old default).
    Source,
    /// Only other parts of the same exchange.
    Exchange,
    /// Parts of the same exchange, and other drawers of the source by how
    /// much they repeat a higher one.
    Redundancy,
}

#[cfg(feature = "benchmarks")]
impl SpreadArg {
    fn spread(self) -> Spread {
        match self {
            SpreadArg::Source => Spread::Source,
            SpreadArg::Exchange => Spread::Exchange,
            SpreadArg::Redundancy => Spread::Redundancy,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            SpreadArg::Source => "source",
            SpreadArg::Exchange => "exchange",
            SpreadArg::Redundancy => "redundancy",
        }
    }
}

#[cfg(feature = "benchmarks")]
#[derive(Args)]
struct QaArgs {
    /// Canonical BEAM JSONL with `gold` fields (tools/beam-convert output).
    questions: PathBuf,
    /// beam_cases.jsonl from `palace-bench beam --dump-chunks N`.
    cases: PathBuf,
    /// Output directory; qa_cases.jsonl is appended to, so a stopped run
    /// resumes where it left off.
    output_dir: PathBuf,
    #[arg(long, default_value = "http://localhost:11434")]
    ollama_url: String,
    /// Ollama model that answers.
    #[arg(long, default_value = "qwen2.5:7b")]
    answer_model: String,
    /// Ollama model that judges.
    #[arg(long, default_value = "qwen2.5:7b")]
    judge_model: String,
    /// Retrieved-context budget in estimated tokens (bytes / 4).
    #[arg(long, default_value_t = 8000)]
    max_tokens: usize,
    /// Ollama context window.
    #[arg(long, default_value_t = 16384)]
    num_ctx: u32,
    /// Questions per type.
    #[arg(long)]
    limit: Option<usize>,
    /// Only these question types, comma-separated.
    #[arg(long, value_delimiter = ',')]
    types: Vec<String>,
    /// Dataset annotations given to the answering model.
    #[arg(long, value_enum, default_value_t = Hints::None)]
    hints: Hints,
    /// Context source: Palace's retrieved chunks, or the cited gold turns
    /// (oracle upper bound for the answering model).
    #[arg(long, value_enum, default_value_t = ContextSource::Palace)]
    context: ContextSource,
}

#[cfg(feature = "benchmarks")]
#[derive(Subcommand)]
enum Command {
    /// Run LongMemEval retrieval recall over an official JSON file.
    LongMemEval(RunArgs),
    /// Run BEAM retrieval recall over canonical JSONL.
    Beam(RunArgs),
    /// Normalize a JSONL BEAM export into the canonical Palace benchmark shape.
    /// Answer BEAM questions from a beam run's dumped chunks with a local
    /// Ollama model, then judge each answer per rubric item.
    BeamQa(QaArgs),
    /// Embed a file of JSON-string lines to raw little-endian f32 vectors.
    Embed {
        /// One JSON string per line.
        input: PathBuf,
        /// Output: `dim` f32 values per input line.
        output: PathBuf,
        #[arg(long, default_value = "minilm-l6-v2-q8")]
        model: String,
        /// Embed each line the way a search embeds its query.
        #[arg(long)]
        queries: bool,
    },
    PrepareBeam {
        /// Input JSONL exported from BEAM/Hugging Face tooling.
        input: PathBuf,
        /// Output canonical JSONL.
        output: PathBuf,
    },
    /// Convert LoCoMo's locomo10.json to canonical JSONL, run with `beam`.
    PrepareLocomo {
        /// locomo10.json from snap-research/locomo.
        input: PathBuf,
        /// Output canonical JSONL.
        output: PathBuf,
    },
}

#[cfg(feature = "benchmarks")]
fn models(ids: &[String]) -> Result<Vec<&'static ModelSpec>> {
    if ids.iter().any(|id| id == "all") {
        return Ok(embedding_models::MODELS.iter().collect());
    }
    ids.iter()
        .map(|id| {
            embedding_models::find(id).ok_or_else(|| {
                let known: Vec<&str> = embedding_models::MODELS.iter().map(|m| m.id).collect();
                anyhow::anyhow!("unknown model {id}; known: {}", known.join(", "))
            })
        })
        .collect()
}

#[cfg(feature = "benchmarks")]
fn run(benchmark: &str, args: RunArgs) -> Result<()> {
    palace::ranker::set_stemming(args.stem);
    let models = if args.bm25_only {
        vec![embedding_models::default_model()]
    } else {
        models(&args.model)?
    };
    let mut summaries = Vec::new();
    for model in models {
        let name = if args.bm25_only {
            "bm25-only"
        } else {
            model.id
        };
        let mut dir_name = if args.chunking == Chunking::Session {
            name.to_string()
        } else {
            format!("{name}-{}", args.chunking.as_str())
        };
        if args.spread != SpreadArg::Redundancy {
            dir_name = format!("{dir_name}-{}", args.spread.as_str());
        }
        if args.stem {
            dir_name = format!("{dir_name}-stem");
        }
        if args.pool {
            let size = args
                .limit
                .map_or_else(|| "all".to_string(), |limit| limit.to_string());
            dir_name = format!("{dir_name}-pool{size}");
        }
        let output_dir = args.output_dir.join(dir_name);
        let summary = run_benchmark(&RunOptions {
            benchmark: benchmark.to_string(),
            input_path: args.input.clone(),
            output_dir,
            limit: args.limit,
            bm25_only: args.bm25_only,
            model,
            chunking: args.chunking,
            dump_chunks: args.dump_chunks,
            include_abstention: args.include_abstention,
            vector_cache_dir: args.vector_cache.clone(),
            research_dump: args.research_dump,
            spread: args.spread.spread(),
            pool: args.pool,
        })?;
        println!("{}", serde_json::to_string_pretty(&summary)?);
        summaries.push(summary);
    }
    println!("{}", summary_table(&summaries));
    Ok(())
}

/// Markdown tables of aggregate and per-question-type recall at 1, 5 and 10:
/// `any` counts a question when one gold session is in the top K, `all` when
/// every gold session is. `tokens@5` is the estimated size of the best
/// drawer of each of the top 5 sessions, averaged per question.
#[cfg(feature = "benchmarks")]
fn summary_table(summaries: &[BenchmarkSummary]) -> String {
    let mut out = String::from(
        "| Model | any@1 | any@5 | any@10 | all@1 | all@5 | all@10 | tokens@5 | Ingest | Query |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for s in summaries {
        out.push_str(&format!(
            "| `{}` | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.0} | {}s | {}ms |\n",
            s.model,
            s.recall_at_1,
            s.recall_at_5,
            s.recall_at_10,
            s.recall_all_at_1,
            s.recall_all_at_5,
            s.recall_all_at_10,
            s.returned_tokens_at_5,
            s.ingest_ms / 1000,
            s.query_ms
        ));
    }
    let types: Vec<&String> = summaries
        .iter()
        .flat_map(|s| s.per_question_type.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for question_type in types {
        out.push_str(&format!(
            "\n{question_type}\n\n| Model | any@1 | any@5 | any@10 | all@1 | all@5 | all@10 |\n|---|---:|---:|---:|---:|---:|---:|\n"
        ));
        for s in summaries {
            if let Some(t) = s.per_question_type.get(question_type) {
                out.push_str(&format!(
                    "| `{}` | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} |\n",
                    s.model,
                    t.recall_at_1,
                    t.recall_at_5,
                    t.recall_at_10,
                    t.recall_all_at_1,
                    t.recall_all_at_5,
                    t.recall_all_at_10
                ));
            }
        }
    }
    out
}

#[cfg(feature = "benchmarks")]
fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::LongMemEval(args) => run("longmemeval", args)?,
        Command::Beam(args) => run("beam", args)?,
        Command::BeamQa(args) => {
            let summary = run_beam_qa(&QaOptions {
                questions: args.questions,
                cases: args.cases,
                output_dir: args.output_dir,
                ollama_url: args.ollama_url,
                answer_model: args.answer_model,
                judge_model: args.judge_model,
                max_tokens: args.max_tokens,
                num_ctx: args.num_ctx,
                limit: args.limit,
                types: args.types,
                hints: args.hints,
                context: args.context,
            })?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
        Command::Embed {
            input,
            output,
            model,
            queries,
        } => {
            let model = models(&[model])?[0];
            let (texts, dim) = palace::benchmarks::embed_file(model, &input, &output, queries)?;
            println!(
                "Embedded {texts} texts ({dim} dimensions) into {}",
                output.display()
            );
        }
        Command::PrepareLocomo { input, output } => {
            let raw = std::fs::read_to_string(&input)?;
            let canonical = palace::evidence::convert_locomo(&raw)?;
            std::fs::write(&output, &canonical)?;
            println!(
                "Wrote {} LoCoMo questions to {}",
                canonical.lines().count(),
                output.display()
            );
        }
        Command::PrepareBeam { input, output } => {
            let rows = prepare_beam_jsonl(&input, &output)?;
            println!("Prepared {rows} BEAM rows into {}", output.display());
        }
    }
    Ok(())
}

#[cfg(not(feature = "benchmarks"))]
fn main() {}
