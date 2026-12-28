//! Offline retrieval evaluation harness.
//!
//! Reads a JSONL eval set, runs the retrieval of a chat turn against an
//! already-indexed Qdrant collection, and reports Recall@k, MRR and nDCG@k at
//! three stages: before the reranker, after it, and in the model's context.
//!
//! Configuration is loaded from the standard Lekton config stack (env vars +
//! `config/lekton.toml`). The collection must already be indexed; this tool
//! does not ingest documents. Use `rag-bench` when you also need ingest and
//! multi-config comparison.
//!
//! # Usage
//!
//! ```sh
//! cargo run --bin rag-eval --features ssr --no-default-features -- \
//!     --queries eval/queries.jsonl [--top-k 10] [--json-output out.json] \
//!     [--judge-model <model>]
//! ```
//!
//! `--judge-model` also writes the answer to each question, as the chat does,
//! and has that model check it. This makes paid model calls.

#[cfg(not(feature = "ssr"))]
fn main() {
    eprintln!("rag-eval requires the `ssr` feature");
    std::process::exit(1);
}

#[cfg(feature = "ssr")]
#[tokio::main]
async fn main() {
    if let Err(e) = ssr::run().await {
        eprintln!("rag-eval failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(feature = "ssr")]
mod ssr {
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;

    use clap::Parser;
    use serde::Serialize;

    use lekton::config::AppConfig;
    use lekton::rag::eval::{
        read_queries, Aggregate, Metrics, Profile, QueryReport, RagEvalContext,
    };
    use lekton::rag::eval_answer::{AnswerAggregate, Judge};
    use lekton::usage::{guard, pricing};

    #[derive(Parser)]
    #[command(
        name = "rag-eval",
        about = "Offline retrieval metrics for the Lekton RAG pipeline.\n\n\
                 Requires an already-indexed Qdrant collection. \
                 Use rag-bench when you need automated ingest + multi-config comparison."
    )]
    struct Args {
        /// JSONL eval set (one query record per line).
        #[arg(short, long)]
        queries: PathBuf,

        /// Top-k cutoff for Recall@k, MRR and nDCG@k.
        #[arg(short = 'k', long, default_value_t = 10, value_parser = parse_top_k)]
        top_k: usize,

        /// What to evaluate: a chat turn, or the MCP tool `search_documents`.
        #[arg(long, value_enum, default_value_t = Profile::Chat)]
        profile: Profile,

        /// Also write each answer and have this model check it against the
        /// documents. Runs on the provider of the chat model.
        #[arg(long)]
        judge_model: Option<String>,

        /// Write a full JSON report to this path (optional).
        #[arg(short, long)]
        json_output: Option<PathBuf>,
    }

    #[derive(Debug, Serialize)]
    struct RunReport {
        profile: Profile,
        top_k: usize,
        queries: Vec<QueryReport>,
        #[serde(flatten)]
        aggregate: Aggregate,
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<AnswerAggregate>,
    }

    fn metrics_line(m: &Metrics, k: usize) -> String {
        format!(
            "R@{k}={:>5.3}  MRR={:>5.3}  nDCG={:>5.3}",
            m.recall_at_k, m.mrr, m.ndcg_at_k
        )
    }

    fn print_answers(a: &AnswerAggregate) {
        println!("\n─── written answers ───");
        println!(
            "answerable   {:.3} answered, {:.3} in part, {:.3} wrongly declined",
            a.answered, a.partial, a.wrongly_declined
        );
        println!("unanswerable {:.3} rightly declined", a.rightly_declined);
        println!(
            "statements   {} in all, {:.3} supported by the documents",
            a.statements, a.faithfulness
        );
        println!(
            "citations    on {:.3} of the statements, {:.3} of them right",
            a.cited, a.citation_precision
        );
        println!(
            "first text   p50 {} ms, p95 {} ms",
            a.first_text_ms_p50, a.first_text_ms_p95
        );
        println!(
            "whole answer p50 {} ms, p95 {} ms",
            a.total_ms_p50, a.total_ms_p95
        );
        println!(
            "credits      {:.2} per answer on average, {:.1} for the judge in all",
            a.mean_credits, a.judge_credits
        );
        if a.not_judged > 0 {
            println!("not judged   {} answers", a.not_judged);
        }
    }

    fn parse_top_k(value: &str) -> Result<usize, String> {
        let parsed = value
            .parse::<usize>()
            .map_err(|e| format!("invalid top-k value: {e}"))?;
        if parsed == 0 {
            Err("top-k must be at least 1".into())
        } else {
            Ok(parsed)
        }
    }

    pub async fn run() -> Result<(), String> {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "warn,lekton::rag=info".into()),
            )
            .init();

        let args = Args::parse();
        if args.judge_model.is_some() && args.profile == Profile::Mcp {
            return Err("--judge-model needs the chat profile: MCP writes no answer".into());
        }

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let config = AppConfig::load().map_err(|e| format!("config load failed: {e}"))?;
        if args.top_k > config.rag.context_chunk_limit {
            eprintln!(
                "warning: --top-k {} exceeds rag.context_chunk_limit {}; post-rerank metrics are limited by the final context budget. Use a smaller --top-k or raise context_chunk_limit for comparable pre/post metrics.",
                args.top_k, config.rag.context_chunk_limit
            );
        }
        let mut ctx = RagEvalContext::from_config(&config)
            .await
            .map_err(|e| format!("RagEvalContext init failed: {e}"))?;
        if let Some(model) = args.judge_model {
            let prices = pricing::PriceList::new(config.usage.pricing.clone());
            let chat = config.rag.resolve_chat().model;
            prices.warn_about_unpriced(&[&chat, &config.rag.embedding_model, &model]);
            pricing::install(prices);
            // Spending is counted only under a ceiling. This one stops nothing.
            let today = chrono::Utc::now().date_naive();
            guard::install(guard::LlmGuard::new(0, f64::INFINITY, today));
            let judge = Judge::new(&config.rag, model)
                .await
                .map_err(|e| format!("judge init failed: {e}"))?;
            ctx = ctx.with_judge(judge);
        }

        let mut queries = read_queries(&args.queries)?;
        if args.profile == Profile::Mcp {
            // An agent writes complete questions, not follow-ups.
            queries.retain(|q| q.history.is_empty());
        }
        if queries.is_empty() {
            return Err(format!("no queries found in {}", args.queries.display()));
        }
        eprintln!(
            "rag-eval: loaded {} queries from {}",
            queries.len(),
            args.queries.display()
        );

        let k = args.top_k;
        let mut reports: Vec<QueryReport> = Vec::with_capacity(queries.len());
        // The questions done so far may have been paid for: a failure stops the
        // run, but they are still reported.
        let mut outcome = Ok(());

        for (idx, q) in queries.iter().enumerate() {
            let qid = q.id.clone().unwrap_or_else(|| format!("Q{:03}", idx + 1));
            let report = match ctx.evaluate(qid.clone(), q, k, args.profile).await {
                Ok(report) => report,
                Err(e) => {
                    outcome = Err(format!(
                        "evaluation failed for {qid}, the report has only the {} queries before it: {e}",
                        reports.len()
                    ));
                    break;
                }
            };
            if report.unanswerable {
                let found = report.retrieved_context.len();
                println!("{qid:<10} unanswerable, {found} passages");
                reports.push(report);
                continue;
            }
            println!(
                "{qid:<10} pre  {}   post {}   context {}",
                metrics_line(&report.metrics_pre, k),
                metrics_line(&report.metrics_post, k),
                metrics_line(&report.metrics_context, k),
            );
            reports.push(report);
        }

        let aggregate = Aggregate::of(&reports);

        println!();
        println!(
            "─── aggregate over {} queries (top-k={k}) ───",
            reports.len() - aggregate.unanswerable_queries
        );
        println!("pre-rerank   {}", metrics_line(&aggregate.pre, k));
        println!("post-rerank  {}", metrics_line(&aggregate.post, k));
        println!(
            "context      {}  ({} characters on average)",
            metrics_line(&aggregate.context, k),
            aggregate.mean_context_chars
        );
        println!(
            "unanswerable {} queries, false positive rate {:.3}",
            aggregate.unanswerable_queries, aggregate.false_positive_rate
        );

        let answers: Vec<_> = reports
            .iter()
            .filter_map(|r| Some((r.unanswerable, r.answer.as_ref()?)))
            .collect();
        let answers = (!answers.is_empty()).then(|| AnswerAggregate::of(&answers));
        if let Some(a) = &answers {
            print_answers(a);
        }

        if let Some(path) = &args.json_output {
            let report = RunReport {
                profile: args.profile,
                top_k: args.top_k,
                queries: reports,
                aggregate,
                answers,
            };
            let mut file = File::create(path)
                .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
            serde_json::to_writer_pretty(&mut file, &report)
                .map_err(|e| format!("failed to serialize report: {e}"))?;
            file.write_all(b"\n").ok();
            eprintln!("rag-eval: wrote JSON report to {}", path.display());
        }

        outcome
    }
}
