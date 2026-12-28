//! Multi-config RAG benchmark with automated document ingest.
//!
//! For each config file in `<bench-dir>/configs/`, this tool:
//! 1. Creates a fresh, isolated Qdrant collection, and a Meilisearch index
//!    when the config enables hybrid search.
//! 2. Ingests every page of `<bench-dir>/docs/` and every file of
//!    `<bench-dir>/attachments/`.
//! 3. Runs all queries from the queries JSONL file.
//! 4. Writes a per-config JSON report to `<output-dir>/<config-name>.json`.
//! 5. After all configs, writes a comparative Markdown report.
//! 6. With `--baseline`, fails if a config is worse than in an earlier run.
//! 7. Drops the ephemeral collections and indexes (unless `--keep-collections`
//!    is set).
//!
//! # Usage
//!
//! ```sh
//! cargo run --bin rag-bench --features ssr --no-default-features -- \
//!     --bench-dir eval [--top-k 10] [--output-dir eval/reports]
//! ```
//!
//! # Config file format (TOML, self-sufficient)
//!
//! ```toml
//! name        = "baseline"
//! description = "Dense vector search, chunk_size=256"
//!
//! qdrant_url          = "http://localhost:6334"
//! embedding_url       = "http://localhost:11434/v1"
//! embedding_model     = "nomic-embed-text"
//! embedding_dimensions = 768
//! embedding_api_key   = ""
//! chunk_size_tokens   = 256
//! chunk_overlap_tokens = 64
//!
//! # optional — reranker disabled when empty
//! reranker_url = ""
//!
//! # optional — hybrid search disabled when false or meilisearch_url is empty
//! hybrid_search_enabled = false
//! # meilisearch_url   = "http://localhost:7700"
//! # meilisearch_api_key = ""
//! ```
//!
//! # Document file naming
//!
//! Each `.md` file in the `docs/` directory becomes a document.
//! The slug is derived from the filename (without extension).
//! The title is taken from the first `# Heading` in the file, or falls back
//! to the slug with hyphens replaced by spaces. Access level, draft state, tags,
//! source and release can be given in TOML between two `+++` lines at the start.

#[cfg(not(feature = "ssr"))]
fn main() {
    eprintln!("rag-bench requires the `ssr` feature");
    std::process::exit(1);
}

#[cfg(feature = "ssr")]
#[tokio::main]
async fn main() {
    if let Err(e) = ssr::run().await {
        eprintln!("rag-bench failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(feature = "ssr")]
mod ssr {
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use chrono::Utc;
    use clap::Parser;
    use serde::{Deserialize, Serialize};

    use lekton::config::{ChatStepConfig, LlmConfig, LlmStepConfig, RagConfig};
    use lekton::error::AppError;
    use lekton::rag::eval::{
        read_queries, Aggregate, EvalQuery, Metrics, Profile, QueryReport, RagEvalContext,
    };
    use lekton::rag::eval_corpus::Corpus;
    use lekton::rag::service::DefaultRagService;
    use lekton::rag::vectorstore::{QdrantVectorStore, VectorStore};
    use lekton::search::attachment_search::{
        AttachmentSearchService, MeilisearchAttachmentService,
    };
    use lekton::search::client::{MeilisearchService, SearchService};

    // ── CLI ───────────────────────────────────────────────────────────────────

    #[derive(Parser)]
    #[command(
        name = "rag-bench",
        about = "Multi-config RAG benchmark with automated document ingest.\n\n\
                 For each .toml file in <bench-dir>/configs/, ingests docs, \
                 runs queries, and produces per-config and comparative reports."
    )]
    struct Args {
        /// Root benchmark directory (must contain configs/, docs/ subdirs and
        /// a queries.jsonl file, or use --queries to override the query path).
        #[arg(short, long, default_value = "eval")]
        bench_dir: PathBuf,

        /// Path to the JSONL queries file. Defaults to <bench-dir>/queries.jsonl.
        #[arg(short, long)]
        queries: Option<PathBuf>,

        /// Top-k cutoff for Recall@k, MRR and nDCG@k.
        #[arg(short = 'k', long, default_value_t = 10, value_parser = parse_top_k)]
        top_k: usize,

        /// Directory to write reports. Defaults to <bench-dir>/reports.
        #[arg(short, long)]
        output_dir: Option<PathBuf>,

        /// Keep the ephemeral Qdrant collections and Meilisearch indexes after the
        /// run (useful for debugging).
        #[arg(long)]
        keep_collections: bool,

        /// What to evaluate: a chat turn, or the MCP tool `search_documents`.
        #[arg(long, value_enum, default_value_t = Profile::Chat)]
        profile: Profile,

        /// Directory with the reports of an earlier run. Fails when an average
        /// is lower than there.
        #[arg(long)]
        baseline: Option<PathBuf>,

        /// Run only the named config(s), comma-separated. Defaults to all configs.
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
    }

    // ── Bench config ──────────────────────────────────────────────────────────

    /// A self-sufficient configuration for one benchmark variant.
    #[derive(Debug, Deserialize)]
    struct BenchConfig {
        /// Short identifier used in report filenames and the comparative table.
        name: String,
        /// Human-readable description shown in reports (optional).
        #[serde(default)]
        description: String,

        // Qdrant
        qdrant_url: String,
        /// Overrides the auto-derived collection name (`lekton_bench_<name>`).
        #[serde(default)]
        qdrant_collection: Option<String>,

        // Embedding
        embedding_url: String,
        embedding_model: String,
        embedding_dimensions: u32,
        #[serde(default)]
        embedding_api_key: String,
        #[serde(default)]
        embedding_headers: HashMap<String, String>,
        /// Needed by the models that tell documents and queries apart by it.
        #[serde(default)]
        embedding_document_prefix: String,
        #[serde(default)]
        embedding_query_prefix: String,

        // Chunking
        #[serde(default = "default_chunk_size")]
        chunk_size_tokens: u32,
        #[serde(default = "default_chunk_overlap")]
        chunk_overlap_tokens: u32,

        // Retrieval options
        #[serde(default)]
        expand_to_parent: bool,
        #[serde(default)]
        hybrid_search_enabled: bool,
        #[serde(default = "lekton::config::default_retrieval_candidate_limit")]
        retrieval_candidate_limit: usize,
        #[serde(default = "lekton::config::default_context_chunk_limit")]
        context_chunk_limit: usize,
        #[serde(default)]
        meilisearch_url: String,
        #[serde(default)]
        meilisearch_api_key: String,

        // Reranker (disabled when both URL and Google project are empty)
        #[serde(default)]
        reranker_url: String,
        #[serde(default)]
        reranker_vertex_project_id: String,
        #[serde(default)]
        reranker_vertex_model: String,
        #[serde(default)]
        reranker_model: String,
        #[serde(default)]
        reranker_api_key: String,
        #[serde(default)]
        reranker_headers: HashMap<String, String>,

        // Optional LLM-based retrieval enhancement steps
        #[serde(default)]
        analyzer: Option<LlmStepConfig>,
        #[serde(default)]
        hyde: Option<LlmStepConfig>,
        #[serde(default)]
        rewriter: Option<LlmStepConfig>,
    }

    /// The search indexes filled for one config.
    #[derive(Clone)]
    struct SearchIndexes {
        pages: Arc<MeilisearchService>,
        attachments: Arc<MeilisearchAttachmentService>,
    }

    impl SearchIndexes {
        async fn delete(&self) -> Result<(), AppError> {
            self.pages.delete_index().await?;
            self.attachments.delete_index().await
        }

        /// Start from empty indexes, whatever an interrupted run left.
        async fn reset(&self) -> Result<(), AppError> {
            self.delete().await?;
            self.pages.configure_index().await?;
            self.attachments.configure_index().await
        }
    }

    fn default_chunk_size() -> u32 {
        256
    }
    fn default_chunk_overlap() -> u32 {
        64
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

    impl BenchConfig {
        fn default_index_name(&self) -> String {
            let safe = self.name.replace([' ', '-', '/'], "_");
            format!("lekton_bench_{safe}")
        }

        fn collection_name(&self) -> String {
            self.qdrant_collection
                .clone()
                .unwrap_or_else(|| self.default_index_name())
        }

        /// The Meilisearch indexes of this config, when it searches them. Never
        /// named by the config: the run deletes them.
        fn search_indexes(&self) -> Result<Option<SearchIndexes>, String> {
            if !self.hybrid_search_enabled {
                return Ok(None);
            }
            let key = Some(self.meilisearch_api_key.as_str()).filter(|key| !key.is_empty());
            let failed = |e| format!("[{}] failed to build Meilisearch client: {e}", self.name);
            let pages = MeilisearchService::new(&self.meilisearch_url, key)
                .map_err(failed)?
                .with_index_name(self.default_index_name());
            let attachments = MeilisearchAttachmentService::new(&self.meilisearch_url, key)
                .map_err(failed)?
                .with_index_name(format!("{}_attachments", self.default_index_name()));
            Ok(Some(SearchIndexes {
                pages: Arc::new(pages),
                attachments: Arc::new(attachments),
            }))
        }

        /// Reject obviously broken configs early with an actionable message.
        fn validate(&self) -> Result<(), String> {
            if self.name.is_empty() {
                return Err("config has empty 'name'".into());
            }
            if self.qdrant_url.is_empty() {
                return Err(format!("[{}] qdrant_url must not be empty", self.name));
            }
            if self.embedding_url.is_empty() {
                return Err(format!("[{}] embedding_url must not be empty", self.name));
            }
            if self.embedding_dimensions == 0 {
                return Err(format!("[{}] embedding_dimensions must be > 0", self.name));
            }
            if self.chunk_size_tokens == 0 {
                return Err(format!("[{}] chunk_size_tokens must be > 0", self.name));
            }
            if self.chunk_overlap_tokens >= self.chunk_size_tokens {
                return Err(format!(
                    "[{}] chunk_overlap_tokens ({}) must be < chunk_size_tokens ({})",
                    self.name, self.chunk_overlap_tokens, self.chunk_size_tokens
                ));
            }
            if self.hybrid_search_enabled && self.meilisearch_url.is_empty() {
                return Err(format!(
                    "[{}] hybrid_search_enabled = true requires meilisearch_url",
                    self.name
                ));
            }
            self.to_rag_config().validate()?;
            Ok(())
        }

        fn to_rag_config(&self) -> RagConfig {
            RagConfig {
                qdrant_url: self.qdrant_url.clone(),
                qdrant_collection: self.collection_name(),
                embedding_url: self.embedding_url.clone(),
                embedding_model: self.embedding_model.clone(),
                embedding_dimensions: self.embedding_dimensions,
                embedding_api_key: self.embedding_api_key.clone(),
                embedding_headers: self.embedding_headers.clone(),
                embedding_vertex_project_id: String::new(),
                embedding_vertex_location: String::new(),
                embedding_document_prefix: self.embedding_document_prefix.clone(),
                embedding_query_prefix: self.embedding_query_prefix.clone(),
                embedding_cache_store_text: false,
                embedding_cache_query: false,
                chunk_size_tokens: self.chunk_size_tokens,
                chunk_overlap_tokens: self.chunk_overlap_tokens,
                expand_to_parent: self.expand_to_parent,
                hybrid_search_enabled: self.hybrid_search_enabled,
                retrieval_candidate_limit: self.retrieval_candidate_limit,
                context_chunk_limit: self.context_chunk_limit,
                reranker_vertex_project_id: self.reranker_vertex_project_id.clone(),
                reranker_vertex_model: self.reranker_vertex_model.clone(),
                reranker_url: self.reranker_url.clone(),
                reranker_model: self.reranker_model.clone(),
                reranker_api_key: self.reranker_api_key.clone(),
                reranker_headers: self.reranker_headers.clone(),
                // LLM / chat fields are not actually exercised by the bench
                // (we only call retrieve_only, never chat completion), but
                // ChatService::from_rag_config refuses to build without a model
                // and a parseable Tera template — so we provide harmless stubs.
                llm: LlmConfig {
                    // Non-empty URL satisfies LlmProvider validation; the bench
                    // never actually calls chat completion so it's never dialled.
                    url: "http://rag-bench-stub.invalid".into(),
                    api_key: String::new(),
                    model: "rag-bench-stub".into(),
                    headers: HashMap::new(),
                    vertex_project_id: String::new(),
                    vertex_location: String::new(),
                },
                chat: ChatStepConfig {
                    model: Some("rag-bench-stub".into()),
                    url: None,
                    api_key: None,
                    headers: None,
                    vertex_project_id: None,
                    vertex_location: None,
                    system_prompt_template: "stub".into(),
                    max_output_tokens: 2048,
                },
                analyzer: self.analyzer.clone(),
                hyde: self.hyde.clone(),
                rewriter: self.rewriter.clone(),
                vlm: None,
                attachment_page_text_threshold: 100,
            }
        }
    }

    // ── Report types ──────────────────────────────────────────────────────────

    #[derive(Debug, Serialize)]
    struct ConfigReport {
        config_name: String,
        description: String,
        collection: String,
        profile: Profile,
        top_k: usize,
        doc_count: usize,
        attachment_count: usize,
        queries: Vec<QueryReport>,
        #[serde(flatten)]
        aggregate: Aggregate,
    }

    /// What `--baseline` needs of an earlier [`ConfigReport`].
    #[derive(Deserialize)]
    struct BaselineReport {
        profile: Profile,
        top_k: usize,
        #[serde(flatten)]
        aggregate: Aggregate,
    }

    // ── Run one config ────────────────────────────────────────────────────────

    /// Run the ingest + eval phases for one config. The caller is responsible
    /// for cleaning up the collection and the index, so it always runs regardless
    /// of success or error.
    async fn run_config_inner(
        bench: &BenchConfig,
        vectorstore: &QdrantVectorStore,
        search: Option<SearchIndexes>,
        corpus: &Corpus,
        queries: &[EvalQuery],
        top_k: usize,
        profile: Profile,
    ) -> Result<ConfigReport, String> {
        let rag_config = bench.to_rag_config();
        let collection = bench.collection_name();

        // Clean start: drop any leftover collection from a previous interrupted run.
        eprintln!("[{}] cleaning collection '{collection}'…", bench.name);
        vectorstore
            .delete_collection()
            .await
            .map_err(|e| format!("[{}] delete_collection: {e}", bench.name))?;
        vectorstore
            .ensure_collection(bench.embedding_dimensions)
            .await
            .map_err(|e| format!("[{}] ensure_collection: {e}", bench.name))?;
        if let Some(search) = &search {
            search
                .reset()
                .await
                .map_err(|e| format!("[{}] Meilisearch indexes: {e}", bench.name))?;
        }

        eprintln!(
            "[{}] ingesting {} pages and {} attachments…",
            bench.name,
            corpus.page_count(),
            corpus.attachment_count()
        );
        let rag_service = DefaultRagService::from_rag_config(&rag_config)
            .await
            .map_err(|e| format!("[{}] DefaultRagService init: {e}", bench.name))?;
        let indexes = search.as_ref().map(|indexes| {
            (
                indexes.pages.as_ref() as &dyn SearchService,
                indexes.attachments.as_ref() as &dyn AttachmentSearchService,
            )
        });
        corpus
            .ingest(&rag_service, indexes)
            .await
            .map_err(|e| format!("[{}] {e}", bench.name))?;
        eprintln!("[{}] ingest complete", bench.name);

        let (pages, attachments) = match search {
            Some(indexes) => (
                Some(indexes.pages as Arc<dyn SearchService>),
                Some(indexes.attachments as Arc<dyn AttachmentSearchService>),
            ),
            None => (None, None),
        };
        let ctx = RagEvalContext::from_rag_config(&rag_config, pages, attachments)
            .await
            .map_err(|e| format!("[{}] RagEvalContext init: {e}", bench.name))?;

        let mut query_reports: Vec<QueryReport> = Vec::with_capacity(queries.len());
        for (idx, q) in queries.iter().enumerate() {
            let qid = q.id.clone().unwrap_or_else(|| format!("Q{:03}", idx + 1));
            let report = ctx
                .evaluate(qid.clone(), q, top_k, profile)
                .await
                .map_err(|e| format!("[{}] evaluate {qid}: {e}", bench.name))?;
            if let Some(source) = corpus.leaked_source(&q.reader(), &report) {
                return Err(format!(
                    "[{}] {qid} returned '{source}', which its reader cannot see",
                    bench.name
                ));
            }
            query_reports.push(report);
        }

        Ok(ConfigReport {
            config_name: bench.name.clone(),
            description: bench.description.clone(),
            collection,
            profile,
            top_k,
            doc_count: corpus.page_count(),
            attachment_count: corpus.attachment_count(),
            aggregate: Aggregate::of(&query_reports),
            queries: query_reports,
        })
    }

    /// Wrap [`run_config_inner`] so the collection and the search index are always
    /// dropped on the way out — even when ingest or retrieval fails partway through.
    async fn run_config(
        bench: &BenchConfig,
        corpus: &Corpus,
        queries: &[EvalQuery],
        args: &Args,
    ) -> Result<ConfigReport, String> {
        bench.validate()?;
        let top_k = args.top_k;
        if top_k > bench.context_chunk_limit {
            eprintln!(
                "[{}] warning: --top-k {} exceeds context_chunk_limit {}; post-rerank metrics are limited by the final context budget. Use a smaller --top-k or raise context_chunk_limit for comparable pre/post metrics.",
                bench.name, top_k, bench.context_chunk_limit
            );
        }
        let collection = bench.collection_name();

        let vectorstore = QdrantVectorStore::new(&bench.qdrant_url, &collection)
            .map_err(|e| format!("[{}] failed to build Qdrant client: {e}", bench.name))?;

        let search = bench.search_indexes()?;

        let result = run_config_inner(
            bench,
            &vectorstore,
            search.clone(),
            corpus,
            queries,
            top_k,
            args.profile,
        )
        .await;

        if !args.keep_collections {
            // Best-effort cleanup: never override the original error if we have one,
            // but warn on cleanup failure so leaked collections are visible.
            if let Err(e) = vectorstore.delete_collection().await {
                eprintln!(
                    "[{}] cleanup warning (collection may leak): {e}",
                    bench.name
                );
            } else {
                eprintln!("[{}] dropped collection '{collection}'", bench.name);
            }
            if let Some(search) = search {
                if let Err(e) = search.delete().await {
                    eprintln!(
                        "[{}] cleanup warning (search index may leak): {e}",
                        bench.name
                    );
                }
            }
        }

        result
    }

    // ── Comparative Markdown report ───────────────────────────────────────────

    fn write_comparative_report(
        output_dir: &Path,
        reports: &[ConfigReport],
        top_k: usize,
        run_at: &str,
    ) -> Result<(), String> {
        let path = output_dir.join("comparative.md");
        let mut md = String::new();

        md.push_str("# RAG Benchmark — Comparative Report\n\n");
        md.push_str(&format!("Run at: {run_at}  \n"));
        md.push_str(&format!(
            "Profile: {}  |  Pages: {}  |  Attachments: {}  |  Queries: {}  |  Top-k: {top_k}\n\n",
            reports.first().map_or("", |r| r.profile.name()),
            reports.first().map(|r| r.doc_count).unwrap_or(0),
            reports.first().map(|r| r.attachment_count).unwrap_or(0),
            reports.first().map(|r| r.queries.len()).unwrap_or(0),
        ));

        // Aggregate table (post-rerank).
        md.push_str("## Aggregate Metrics (post-rerank)\n\n");
        md.push_str(&format!(
            "| Config | Description | Recall@{top_k} | MRR | nDCG@{top_k} |\n"
        ));
        md.push_str("|--------|-------------|-----------|-----|----------|\n");
        for r in reports {
            md.push_str(&format!(
                "| `{}` | {} | {:.3} | {:.3} | {:.3} |\n",
                r.config_name,
                markdown_table_cell(&r.description),
                r.aggregate.post.recall_at_k,
                r.aggregate.post.mrr,
                r.aggregate.post.ndcg_at_k,
            ));
        }
        md.push('\n');

        // Pre-rerank table for comparison.
        md.push_str("## Aggregate Metrics (pre-rerank)\n\n");
        md.push_str(&format!(
            "| Config | Recall@{top_k} | MRR | nDCG@{top_k} |\n"
        ));
        md.push_str("|--------|-----------|-----|----------|\n");
        for r in reports {
            md.push_str(&format!(
                "| `{}` | {:.3} | {:.3} | {:.3} |\n",
                r.config_name,
                r.aggregate.pre.recall_at_k,
                r.aggregate.pre.mrr,
                r.aggregate.pre.ndcg_at_k,
            ));
        }
        md.push('\n');

        // What the model reads, with its price in characters.
        md.push_str("## Aggregate Metrics (model context)\n\n");
        md.push_str(&format!(
            "| Config | Recall@{top_k} | MRR | nDCG@{top_k} | Mean characters |\n"
        ));
        md.push_str("|--------|-----------|-----|----------|-----------------|\n");
        for r in reports {
            md.push_str(&format!(
                "| `{}` | {:.3} | {:.3} | {:.3} | {} |\n",
                r.config_name,
                r.aggregate.context.recall_at_k,
                r.aggregate.context.mrr,
                r.aggregate.context.ndcg_at_k,
                r.aggregate.mean_context_chars,
            ));
        }
        md.push('\n');

        // Kept apart: an unanswerable query has nothing to recall.
        md.push_str("## Unanswerable Queries\n\n");
        md.push_str("| Config | Queries | False positive rate |\n");
        md.push_str("|--------|---------|---------------------|\n");
        for r in reports {
            md.push_str(&format!(
                "| `{}` | {} | {:.3} |\n",
                r.config_name, r.aggregate.unanswerable_queries, r.aggregate.false_positive_rate,
            ));
        }
        md.push('\n');

        // Per-config, per-query detail.
        md.push_str("## Per-Query Detail\n\n");
        for r in reports {
            md.push_str(&format!("### `{}`\n\n", r.config_name));
            if !r.description.is_empty() {
                md.push_str(&format!("{}\n\n", r.description));
            }
            md.push_str(&format!(
                "| ID | Query | pre R@{top_k} | pre MRR | post R@{top_k} | post MRR | context R@{top_k} | context MRR |\n"
            ));
            md.push_str(
                "|-----|-------|----------|---------|----------|----------|----------|----------|\n",
            );
            for q in r.queries.iter().filter(|q| !q.unanswerable) {
                let query_short = truncate_chars(&q.query, 60);
                md.push_str(&format!(
                    "| {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} |\n",
                    q.id,
                    markdown_table_cell(&query_short),
                    q.metrics_pre.recall_at_k,
                    q.metrics_pre.mrr,
                    q.metrics_post.recall_at_k,
                    q.metrics_post.mrr,
                    q.metrics_context.recall_at_k,
                    q.metrics_context.mrr,
                ));
            }
            md.push('\n');
        }

        fs::write(&path, &md).map_err(|e| {
            format!(
                "failed to write comparative report to {}: {e}",
                path.display()
            )
        })?;
        eprintln!("rag-bench: comparative report → {}", path.display());
        Ok(())
    }

    /// Fail when a config is worse than in the report of an earlier run.
    fn compare_with_baseline(baseline: &Path, reports: &[ConfigReport]) -> Result<(), String> {
        let mut worse = Vec::new();
        for report in reports {
            let path = baseline.join(format!("{}.json", report.config_name));
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read the baseline {}: {e}", path.display()))?;
            let before: BaselineReport = serde_json::from_str(&text)
                .map_err(|e| format!("parse error in {}: {e}", path.display()))?;
            if (before.profile, before.top_k) != (report.profile, report.top_k) {
                return Err(format!(
                    "{} is for --profile {} --top-k {}",
                    path.display(),
                    before.profile.name(),
                    before.top_k
                ));
            }
            for change in report.aggregate.regressions(&before.aggregate) {
                worse.push(format!("[{}] {change}", report.config_name));
            }
        }
        if worse.is_empty() {
            println!("no regression against {}", baseline.display());
            return Ok(());
        }
        Err(format!("worse than the baseline:\n{}", worse.join("\n")))
    }

    fn truncate_chars(value: &str, max_chars: usize) -> String {
        let mut chars = value.chars();
        let truncated: String = chars.by_ref().take(max_chars).collect();
        if chars.next().is_some() {
            format!("{truncated}…")
        } else {
            truncated
        }
    }

    fn markdown_table_cell(value: &str) -> String {
        value.replace('|', "\\|").replace(['\r', '\n'], " ")
    }

    // ── Entry point ───────────────────────────────────────────────────────────

    pub async fn run() -> Result<(), String> {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "warn,lekton::rag=info".into()),
            )
            .init();

        let args = Args::parse();

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let configs_dir = args.bench_dir.join("configs");
        let queries_path = args
            .queries
            .clone()
            .unwrap_or_else(|| args.bench_dir.join("queries.jsonl"));
        let output_dir = args
            .output_dir
            .clone()
            .unwrap_or_else(|| args.bench_dir.join("reports"));

        // Load configs.
        let mut config_files: Vec<PathBuf> = fs::read_dir(&configs_dir)
            .map_err(|e| format!("cannot read configs dir {}: {e}", configs_dir.display()))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("toml"))
            .collect();
        config_files.sort();

        if config_files.is_empty() {
            return Err(format!(
                "no .toml config files found in {}",
                configs_dir.display()
            ));
        }

        let mut configs: Vec<BenchConfig> = Vec::new();
        for path in &config_files {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let cfg: BenchConfig = toml::from_str(&text)
                .map_err(|e| format!("parse error in {}: {e}", path.display()))?;
            if !args.only.is_empty() && !args.only.contains(&cfg.name) {
                continue;
            }
            configs.push(cfg);
        }

        if configs.is_empty() {
            return Err("no configs to run (check --only filter)".into());
        }

        // Load the corpus and the queries.
        let corpus = Corpus::load(&args.bench_dir)?;
        let mut queries = read_queries(&queries_path)?;
        if args.profile == Profile::Mcp {
            // An agent writes complete questions, not follow-ups.
            queries.retain(|q| q.history.is_empty());
        }

        eprintln!(
            "rag-bench: {} config(s), {} page(s), {} quer(ies), top-k={}",
            configs.len(),
            corpus.page_count(),
            queries.len(),
            args.top_k
        );

        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("cannot create output dir {}: {e}", output_dir.display()))?;

        let run_at = Utc::now().to_rfc3339();
        let mut all_reports: Vec<ConfigReport> = Vec::new();

        for bench in &configs {
            eprintln!("\n=== config: {} ===", bench.name);
            let report = run_config(bench, &corpus, &queries, &args).await?;

            // Print aggregate to stdout.
            let line = |m: &Metrics| {
                format!(
                    "R@{}={:.3}  MRR={:.3}  nDCG={:.3}",
                    args.top_k, m.recall_at_k, m.mrr, m.ndcg_at_k
                )
            };
            println!(
                "{:<20} post {}   context {}",
                bench.name,
                line(&report.aggregate.post),
                line(&report.aggregate.context),
            );

            // Write per-config JSON report.
            let json_path = output_dir.join(format!("{}.json", bench.name));
            let mut file = fs::File::create(&json_path)
                .map_err(|e| format!("cannot create {}: {e}", json_path.display()))?;
            serde_json::to_writer_pretty(&mut file, &report)
                .map_err(|e| format!("failed to serialise report: {e}"))?;
            eprintln!("rag-bench: wrote {}", json_path.display());

            all_reports.push(report);
        }

        // Write comparative Markdown report.
        write_comparative_report(&output_dir, &all_reports, args.top_k, &run_at)?;

        eprintln!("\nrag-bench: done — reports in {}", output_dir.display());
        match &args.baseline {
            Some(baseline) => compare_with_baseline(baseline, &all_reports),
            None => Ok(()),
        }
    }
}
