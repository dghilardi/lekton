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
//!     --queries eval/queries.jsonl [--top-k 10] [--json-output out.json]
//! ```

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
    }

    fn metrics_line(m: &Metrics, k: usize) -> String {
        format!(
            "R@{k}={:>5.3}  MRR={:>5.3}  nDCG={:>5.3}",
            m.recall_at_k, m.mrr, m.ndcg_at_k
        )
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

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let config = AppConfig::load().map_err(|e| format!("config load failed: {e}"))?;
        if args.top_k > config.rag.context_chunk_limit {
            eprintln!(
                "warning: --top-k {} exceeds rag.context_chunk_limit {}; post-rerank metrics are limited by the final context budget. Use a smaller --top-k or raise context_chunk_limit for comparable pre/post metrics.",
                args.top_k, config.rag.context_chunk_limit
            );
        }
        let ctx = RagEvalContext::from_config(&config)
            .await
            .map_err(|e| format!("RagEvalContext init failed: {e}"))?;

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

        for (idx, q) in queries.iter().enumerate() {
            let qid = q.id.clone().unwrap_or_else(|| format!("Q{:03}", idx + 1));
            let report = ctx
                .evaluate(qid.clone(), q, k, args.profile)
                .await
                .map_err(|e| format!("evaluation failed for {qid}: {e}"))?;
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

        if let Some(path) = &args.json_output {
            let report = RunReport {
                profile: args.profile,
                top_k: args.top_k,
                queries: reports,
                aggregate,
            };
            let mut file = File::create(path)
                .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
            serde_json::to_writer_pretty(&mut file, &report)
                .map_err(|e| format!("failed to serialize report: {e}"))?;
            file.write_all(b"\n").ok();
            eprintln!("rag-eval: wrote JSON report to {}", path.display());
        }

        Ok(())
    }
}
