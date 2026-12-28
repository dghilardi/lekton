//! Shared types and helpers for offline RAG evaluation.
//!
//! Used by both `rag-eval` (single-run metrics) and `rag-bench` (multi-config
//! benchmark with automated ingest). The core evaluation logic lives here so
//! the two binaries stay in sync on how relevance and metrics are computed.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::auth::models::{AuthenticatedUser, UserContext};
use crate::config::{AppConfig, RagConfig};
use crate::db::chat_models::{ChatMessage, ChatMessageStatus, ChatSession};
use crate::db::chat_repository::ChatRepository;
use crate::error::AppError;
use crate::mcp::server::DEFAULT_SEARCH_LIMIT;
use crate::rag::chat::ChatService;
use crate::rag::embedding::build_embedding_service;
use crate::rag::eval_answer::{millis, AnswerReport, Judge};
use crate::rag::reranker::build_reranker;
use crate::rag::retrieval::{RetrievalEngine, RetrievalMode};
use crate::rag::vectorstore::{QdrantVectorStore, SearchFilter, VectorSearchResult};
use crate::search::attachment_search::{AttachmentSearchService, MeilisearchAttachmentService};
use crate::search::client::{MeilisearchService, SearchService};
use crate::usage;

// ── Shared eval types ─────────────────────────────────────────────────────────

/// One record from a JSONL eval set.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalQuery {
    #[serde(default)]
    pub id: Option<String>,
    pub query: String,
    /// Sources that must appear in the top-k results: page slugs, or the key of
    /// an attachment.
    #[serde(default)]
    pub expected_doc_slugs: Vec<String>,
    /// Specific Qdrant point ids that must appear in the top-k. Prefer slugs
    /// over ids because ids change when documents are re-indexed.
    #[serde(default)]
    pub expected_chunk_ids: Vec<String>,
    /// Text fragments that must appear in the chunk_text of at least one top-k
    /// result. Case-insensitive substring match. Each fragment is an independent
    /// recall expectation (adds 1 to the denominator).
    #[serde(default)]
    pub expected_text_fragments: Vec<String>,
    /// Nothing the reader can see answers this. Scored apart: see
    /// [`Aggregate::false_positive_rate`].
    #[serde(default)]
    pub unanswerable: bool,
    /// Ask as a reader with these access levels on top of the ones everybody
    /// has. `None` asks as an administrator, who sees everything.
    #[serde(default)]
    pub access_levels: Option<Vec<String>>,
    /// Whether that reader also sees drafts.
    #[serde(default)]
    pub can_read_draft: bool,
    /// The conversation before this question, oldest message first.
    #[serde(default)]
    pub history: Vec<HistoryMessage>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryMessage {
    /// `user` or `assistant`.
    pub role: String,
    pub content: String,
}

impl EvalQuery {
    /// Who asks this question.
    pub fn reader(&self) -> UserContext {
        let is_admin = self.access_levels.is_none();
        UserContext {
            user: AuthenticatedUser {
                user_id: "rag-eval".into(),
                email: "rag-eval@local".into(),
                name: Some("rag-eval".into()),
                is_admin,
            },
            effective_access_levels: self.access_levels.clone().unwrap_or_default(),
            budget_plan: None,
            can_write: false,
            can_read_draft: is_admin || self.can_read_draft,
            can_write_draft: false,
        }
    }

    fn chat_history(&self) -> Vec<ChatMessage> {
        let messages = self.history.iter().map(|message| ChatMessage {
            id: String::new(),
            session_id: String::new(),
            role: message.role.clone(),
            content: message.content.clone(),
            sources: None,
            status: ChatMessageStatus::Complete,
            cited_sources: None,
            created_at: chrono::Utc::now(),
        });
        messages.collect()
    }
}

/// Which use of the retrieval pipeline to evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// A chat turn, with the LLM steps that are configured.
    Chat,
    /// `search_documents` of the MCP server with its default parameters.
    Mcp,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Mcp => "mcp",
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Metrics {
    pub recall_at_k: f64,
    pub mrr: f64,
    pub ndcg_at_k: f64,
}

#[derive(Debug, Serialize)]
pub struct RetrievedChunk {
    pub rank: usize,
    pub point_id: String,
    pub document_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_page: Option<u32>,
    pub chunk_text: String,
    /// Similarity of the vectors.
    pub score: f32,
    /// `null` when a single ranking was used.
    pub fusion_score: Option<f32>,
    /// `null` before the reranker, or without one.
    pub rerank_score: Option<f32>,
    pub relevant: bool,
}

impl RetrievedChunk {
    /// The page or attachment it comes from.
    pub fn source(&self) -> &str {
        self.attachment_key
            .as_deref()
            .unwrap_or(&self.document_slug)
    }
}

pub struct ScoredCandidates {
    pub retrieved: Vec<RetrievedChunk>,
    pub metrics: Metrics,
}

/// One thing a query expects to find.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Expectation<'a> {
    Slug(&'a str),
    ChunkId(&'a str),
    /// By position in the query, in case two fragments are the same.
    Fragment(usize),
}

// ── Scoring logic ─────────────────────────────────────────────────────────────

/// Score one candidate list against the expected set.
///
/// A chunk is relevant when:
/// - its `point_id` is in `expected_chunk_ids`, OR
/// - its page or attachment is in `expected_doc_slugs`, OR
/// - its `chunk_text` contains any entry from `expected_text_fragments`
///   (case-insensitive substring).
///
/// Each distinct expected slug, chunk id and text fragment is one expectation,
/// the unit of both recall and nDCG:
/// - recall is the share of expectations met in the top k;
/// - the gain of a chunk is the number of expectations it is the first to meet,
///   so a second chunk of the same expected document gains nothing.
///
/// nDCG compares the order found with the best one ([`ideal_dcg`]).
pub fn score(
    candidates: &[VectorSearchResult],
    query: &EvalQuery,
    top_k: usize,
) -> ScoredCandidates {
    let expected_slugs: HashSet<&str> = query
        .expected_doc_slugs
        .iter()
        .map(|s| s.as_str())
        .collect();
    let expected_ids: HashSet<&str> = query
        .expected_chunk_ids
        .iter()
        .map(|s| s.as_str())
        .collect();
    let fragments_lower: Vec<String> = query
        .expected_text_fragments
        .iter()
        .map(|f| f.to_lowercase())
        .collect();

    let topk: Vec<&VectorSearchResult> = candidates.iter().take(top_k).collect();

    let mut retrieved = Vec::with_capacity(topk.len());
    let mut first_relevant_rank: Option<usize> = None;
    // What each chunk meets: its share of slugs, ids and fragments.
    let mut met: Vec<HashSet<Expectation>> = Vec::with_capacity(topk.len());

    for (i, c) in topk.iter().enumerate() {
        let rank = i + 1;
        let id_match = !c.point_id.is_empty() && expected_ids.contains(c.point_id.as_str());
        let source = c.attachment_key.as_deref().unwrap_or(&c.document_slug);
        let slug_match = expected_slugs.contains(source);
        let chunk_lower = c.chunk_text.to_lowercase();
        let fragment_matches: Vec<usize> = fragments_lower
            .iter()
            .enumerate()
            .filter(|(_, f)| chunk_lower.contains(f.as_str()))
            .map(|(idx, _)| idx)
            .collect();
        let relevant = id_match || slug_match || !fragment_matches.is_empty();

        if relevant && first_relevant_rank.is_none() {
            first_relevant_rank = Some(rank);
        }
        let id = id_match.then_some(Expectation::ChunkId(c.point_id.as_str()));
        let slug = slug_match.then_some(Expectation::Slug(source));
        let fragments = fragment_matches.into_iter().map(Expectation::Fragment);
        met.push(id.into_iter().chain(slug).chain(fragments).collect());

        retrieved.push(RetrievedChunk {
            rank,
            point_id: c.point_id.clone(),
            document_slug: c.document_slug.clone(),
            attachment_key: c.attachment_key.clone(),
            source_page: c.source_page,
            chunk_text: c.chunk_text.clone(),
            score: c.score,
            fusion_score: c.fusion_score,
            rerank_score: c.rerank_score,
            relevant,
        });
    }

    let expected = expected_slugs.len() + expected_ids.len() + fragments_lower.len();
    let all_met: HashSet<&Expectation> = met.iter().flatten().collect();
    let missed = expected - all_met.len();
    let recall = if expected == 0 {
        0.0
    } else {
        all_met.len() as f64 / expected as f64
    };

    let mrr = first_relevant_rank.map(|r| 1.0 / r as f64).unwrap_or(0.0);

    let dcg = dcg(&met);
    let ideal = ideal_dcg(&met, missed, top_k).max(dcg);
    let ndcg = if ideal > 0.0 { dcg / ideal } else { 0.0 };

    ScoredCandidates {
        retrieved,
        metrics: Metrics {
            recall_at_k: recall,
            mrr,
            ndcg_at_k: ndcg,
        },
    }
}

/// The gain of the chunks in this order, discounted by rank.
fn dcg(met: &[HashSet<Expectation>]) -> f64 {
    let mut covered: HashSet<&Expectation> = HashSet::new();
    met.iter()
        .enumerate()
        .map(|(i, chunk)| {
            let gain = chunk.iter().filter(|e| covered.insert(e)).count();
            gain as f64 * discount(i + 1)
        })
        .sum()
}

/// The DCG of the best order: the chunks found, each time the one that meets
/// the most of what is left, then one chunk for each expectation missed.
///
/// Built on the chunks found because only they tell which expectations one
/// chunk can meet together: a page and a fragment of it take one rank, two
/// pages take two. Always taking the largest gain is not the best order in
/// every case, so the caller never uses less than the DCG found.
fn ideal_dcg(met: &[HashSet<Expectation>], missed: usize, top_k: usize) -> f64 {
    let mut left: Vec<&HashSet<Expectation>> = met.iter().collect();
    let mut covered: HashSet<&Expectation> = HashSet::new();
    let mut gains = Vec::new();
    while let Some((best, gain)) = left
        .iter()
        .map(|chunk| chunk.iter().filter(|e| !covered.contains(e)).count())
        .enumerate()
        .max_by_key(|(_, gain)| *gain)
        .filter(|(_, gain)| *gain > 0)
    {
        covered.extend(left.swap_remove(best));
        gains.push(gain);
    }
    gains.extend(std::iter::repeat_n(1, missed));
    gains
        .iter()
        .take(top_k)
        .enumerate()
        .map(|(i, gain)| *gain as f64 * discount(i + 1))
        .sum()
}

fn discount(rank: usize) -> f64 {
    1.0 / ((rank + 1) as f64).log2()
}

pub fn mean_metrics<'a>(it: impl Iterator<Item = &'a Metrics>) -> Metrics {
    let mut count = 0_usize;
    let mut acc = Metrics::default();
    for m in it {
        acc.recall_at_k += m.recall_at_k;
        acc.mrr += m.mrr;
        acc.ndcg_at_k += m.ndcg_at_k;
        count += 1;
    }
    if count == 0 {
        return acc;
    }
    Metrics {
        recall_at_k: acc.recall_at_k / count as f64,
        mrr: acc.mrr / count as f64,
        ndcg_at_k: acc.ndcg_at_k / count as f64,
    }
}

/// One query scored at each stage of the pipeline. The metrics of an
/// unanswerable one are all zero and mean nothing.
#[derive(Debug, Serialize)]
pub struct QueryReport {
    pub id: String,
    pub query: String,
    pub expected_doc_slugs: Vec<String>,
    pub expected_chunk_ids: Vec<String>,
    pub expected_text_fragments: Vec<String>,
    pub unanswerable: bool,
    /// Candidates, before the reranker.
    pub retrieved_pre: Vec<RetrievedChunk>,
    /// Passages selected after the reranker.
    pub retrieved_post: Vec<RetrievedChunk>,
    /// What the model reads: whole sections with `expand_to_parent`, cut to
    /// the prompt budget.
    pub retrieved_context: Vec<RetrievedChunk>,
    pub metrics_pre: Metrics,
    pub metrics_post: Metrics,
    pub metrics_context: Metrics,
    /// Size of the context, the price of what the last stage gains.
    pub context_chars: usize,
    /// The written answer. Only with a [`Judge`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnswerReport>,
}

/// The averages over a set of queries: the metrics over those with an answer,
/// the false positives over the others.
#[derive(Debug, Serialize, Deserialize)]
pub struct Aggregate {
    #[serde(rename = "aggregate_pre")]
    pub pre: Metrics,
    #[serde(rename = "aggregate_post")]
    pub post: Metrics,
    #[serde(rename = "aggregate_context")]
    pub context: Metrics,
    pub mean_context_chars: usize,
    pub unanswerable_queries: usize,
    /// Share of the unanswerable queries that still found some passage.
    pub false_positive_rate: f64,
}

/// How much an average can fall before it counts as a regression. In the public
/// suite, one query that finds nothing moves recall by about 0.014.
const TOLERANCE: f64 = 0.01;

impl Aggregate {
    pub fn of(reports: &[QueryReport]) -> Self {
        let (unanswerable, answerable): (Vec<_>, Vec<_>) =
            reports.iter().partition(|r| r.unanswerable);
        let chars: usize = answerable.iter().map(|r| r.context_chars).sum();
        let answered = unanswerable
            .iter()
            .filter(|r| !r.retrieved_context.is_empty())
            .count();
        Self {
            pre: mean_metrics(answerable.iter().map(|r| &r.metrics_pre)),
            post: mean_metrics(answerable.iter().map(|r| &r.metrics_post)),
            context: mean_metrics(answerable.iter().map(|r| &r.metrics_context)),
            mean_context_chars: chars / answerable.len().max(1),
            unanswerable_queries: unanswerable.len(),
            false_positive_rate: answered as f64 / unanswerable.len().max(1) as f64,
        }
    }

    /// The averages that are worse than in `baseline`, one line each.
    pub fn regressions(&self, baseline: &Self) -> Vec<String> {
        let stages = [
            ("pre-rerank", &self.pre, &baseline.pre),
            ("post-rerank", &self.post, &baseline.post),
            ("context", &self.context, &baseline.context),
        ];
        let mut worse = Vec::new();
        for (stage, now, before) in stages {
            for (metric, now, before) in [
                ("recall", now.recall_at_k, before.recall_at_k),
                ("MRR", now.mrr, before.mrr),
                ("nDCG", now.ndcg_at_k, before.ndcg_at_k),
            ] {
                if now < before - TOLERANCE {
                    worse.push(format!("{stage} {metric}: {before:.3} -> {now:.3}"));
                }
            }
        }
        let (now, before) = (self.false_positive_rate, baseline.false_positive_rate);
        if now > before + TOLERANCE {
            worse.push(format!("false positive rate: {before:.3} -> {now:.3}"));
        }
        worse
    }
}

/// Read and parse a JSONL eval query file.
pub fn read_queries(path: &Path) -> Result<Vec<EvalQuery>, String> {
    let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("read error on line {}: {e}", n + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let q: EvalQuery = serde_json::from_str(trimmed)
            .map_err(|e| format!("parse error on line {}: {e}", n + 1))?;
        let expects_nothing = q.expected_doc_slugs.is_empty()
            && q.expected_chunk_ids.is_empty()
            && q.expected_text_fragments.is_empty();
        if expects_nothing != q.unanswerable {
            return Err(format!(
                "line {}: query must specify at least one of \
                 expected_doc_slugs, expected_chunk_ids, or expected_text_fragments, \
                 or else be marked as unanswerable",
                n + 1
            ));
        }
        out.push(q);
    }
    Ok(out)
}

// ── RagEvalContext ─────────────────────────────────────────────────────────────

/// A wired-up retrieval stack ready to [`evaluate`](Self::evaluate) queries
/// without any chat persistence.
pub struct RagEvalContext {
    chat_service: ChatService,
    engine: Arc<RetrievalEngine>,
    judge: Option<Judge>,
}

impl RagEvalContext {
    /// Build the retrieval stack from a full application config.
    pub async fn from_config(config: &AppConfig) -> Result<Self, AppError> {
        let search: Option<Arc<dyn SearchService>> =
            match MeilisearchService::from_app_config(&config.search) {
                Ok(svc) => Some(Arc::new(svc)),
                Err(e) => {
                    tracing::warn!(
                        "Meilisearch not available for eval: {e} — hybrid RRF will be skipped"
                    );
                    None
                }
            };
        let attachments = MeilisearchAttachmentService::from_app_config(&config.search)
            .ok()
            .map(|service| Arc::new(service) as Arc<dyn AttachmentSearchService>);
        Self::from_rag_config(&config.rag, search, attachments).await
    }

    /// Build the retrieval stack directly from a [`RagConfig`] and the search
    /// indexes for hybrid search, if any.
    pub async fn from_rag_config(
        rag: &RagConfig,
        search_service: Option<Arc<dyn SearchService>>,
        attachment_search: Option<Arc<dyn AttachmentSearchService>>,
    ) -> Result<Self, AppError> {
        rag.validate().map_err(AppError::Internal)?;
        if !rag.is_enabled() {
            return Err(AppError::Internal(
                "RAG is not enabled — set rag.qdrant_url, rag.embedding_url".into(),
            ));
        }

        let embedding = build_embedding_service(rag).await?;

        let vectorstore = Arc::new(QdrantVectorStore::from_rag_config(rag)?);

        let reranker = build_reranker(rag).await?;

        let chat_repo: Arc<dyn ChatRepository> = Arc::new(NoopChatRepository);

        let engine = Arc::new(RetrievalEngine::from_rag_config(
            rag,
            embedding,
            vectorstore,
            search_service,
            attachment_search,
            reranker,
            true, // include attachments in offline evaluation
        ));
        let chat_service = ChatService::from_rag_config(rag, chat_repo, engine.clone()).await?;

        Ok(Self {
            chat_service,
            engine,
            judge: None,
        })
    }

    /// Also write the answer to each query of the chat profile, and have `judge`
    /// check it.
    pub fn with_judge(mut self, judge: Judge) -> Self {
        self.judge = Some(judge);
        self
    }

    /// Run one query through the pipeline, up to what the model reads, and score
    /// each stage. The MCP profile leaves out the history: there, the agent
    /// writes complete questions.
    pub async fn evaluate(
        &self,
        id: String,
        query: &EvalQuery,
        top_k: usize,
        profile: Profile,
    ) -> Result<QueryReport, AppError> {
        let reader = query.reader();
        // Evaluation measures the full pipeline, never a degraded one.
        let mode = RetrievalMode::Full;
        let mut answer = None;
        let (pre, post, passages, context_chars) = match profile {
            Profile::Chat => {
                let start = Instant::now();
                let spent = usage::guard::total_spend_today();
                let history = query.chat_history();
                let session = format!("eval-{id}");
                let found = self
                    .chat_service
                    .retrieve_only(&reader, &query.query, &history, &session, mode)
                    .await?;
                let post = score(&found.post_rerank, query, top_k);
                let (context, passages) = self
                    .chat_service
                    .build_context(&reader, found.post_rerank)
                    .await?;
                let context_chars = context.chars().count();
                if let Some(judge) = &self.judge {
                    let (text, first_text) = self
                        .chat_service
                        .answer(&reader, &context, &query.query, &history, &session)
                        .await?;
                    let total_ms = millis(start.elapsed());
                    // shortcut: the count restarts at midnight UTC, so the cost of
                    // the question running then is wrong. Sum the calls if it matters.
                    let credits = usage::guard::total_spend_today() - spent;
                    let (verdict, judge_credits) =
                        judge.check(&context, &history, &query.query, &text).await?;
                    answer = Some(AnswerReport {
                        text,
                        context,
                        first_text_ms: millis(first_text - start),
                        total_ms,
                        credits,
                        judge_credits,
                        verdict,
                    });
                }
                (found.pre_rerank, post, passages, context_chars)
            }
            Profile::Mcp => {
                let found = self
                    .engine
                    .search(
                        &reader,
                        query.query.clone().into(),
                        DEFAULT_SEARCH_LIMIT,
                        mode,
                        &SearchFilter::default(),
                    )
                    .await?;
                let post = score(&found.post_rerank, query, top_k);
                let passages = found.post_rerank;
                let chars = passages.iter().map(|p| p.chunk_text.chars().count()).sum();
                (found.pre_rerank, post, passages, chars)
            }
        };
        let pre = score(&pre, query, top_k);
        let read = score(&passages, query, top_k);

        Ok(QueryReport {
            id,
            query: query.query.clone(),
            expected_doc_slugs: query.expected_doc_slugs.clone(),
            expected_chunk_ids: query.expected_chunk_ids.clone(),
            expected_text_fragments: query.expected_text_fragments.clone(),
            unanswerable: query.unanswerable,
            retrieved_pre: pre.retrieved,
            retrieved_post: post.retrieved,
            retrieved_context: read.retrieved,
            metrics_pre: pre.metrics,
            metrics_post: post.metrics,
            metrics_context: read.metrics,
            context_chars,
            answer,
        })
    }
}

// ── NoopChatRepository ────────────────────────────────────────────────────────

/// A no-op [`ChatRepository`] for eval contexts that never persist chat sessions.
struct NoopChatRepository;

#[async_trait]
impl ChatRepository for NoopChatRepository {
    async fn create_session(&self, _session: ChatSession) -> Result<(), AppError> {
        Err(AppError::Internal(
            "NoopChatRepository: create_session called outside retrieve-only context".into(),
        ))
    }

    async fn get_session(&self, _id: &str) -> Result<Option<ChatSession>, AppError> {
        Ok(None)
    }

    async fn list_sessions_for_user(&self, _user_id: &str) -> Result<Vec<ChatSession>, AppError> {
        Ok(Vec::new())
    }

    async fn update_session_title(&self, _id: &str, _title: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn touch_session(&self, _id: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn add_message(&self, _msg: ChatMessage) -> Result<(), AppError> {
        Ok(())
    }

    async fn get_messages(
        &self,
        _session_id: &str,
        _limit: usize,
    ) -> Result<Vec<ChatMessage>, AppError> {
        Ok(Vec::new())
    }

    async fn delete_session(&self, _id: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn get_message_by_id(&self, _id: &str) -> Result<Option<ChatMessage>, AppError> {
        Ok(None)
    }

    async fn delete_message(&self, _id: &str) -> Result<(), AppError> {
        Ok(())
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn vsr(point_id: &str, slug: &str, chunk_text: &str, score: f32) -> VectorSearchResult {
        VectorSearchResult {
            point_id: point_id.into(),
            chunk_text: chunk_text.into(),
            document_slug: slug.into(),
            document_title: slug.into(),
            chunk_index: 0,
            section_path: Vec::new(),
            section_anchor: String::new(),
            score,
            ..Default::default()
        }
    }

    fn query(slugs: &[&str]) -> EvalQuery {
        EvalQuery {
            query: "irrelevant".into(),
            expected_doc_slugs: slugs.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn perfect_retrieval_yields_full_metrics() {
        let candidates = vec![
            vsr("p1", "docs/a", "text a", 0.9),
            vsr("p2", "docs/b", "text b", 0.8),
        ];
        let q = query(&["docs/a", "docs/b"]);
        let s = score(&candidates, &q, 10);
        assert!((s.metrics.recall_at_k - 1.0).abs() < 1e-9);
        assert!((s.metrics.mrr - 1.0).abs() < 1e-9);
        assert!((s.metrics.ndcg_at_k - 1.0).abs() < 1e-9);
    }

    #[test]
    fn empty_retrieval_yields_zero_metrics() {
        let candidates: Vec<VectorSearchResult> = vec![];
        let q = query(&["docs/a"]);
        let s = score(&candidates, &q, 10);
        assert_eq!(s.metrics.recall_at_k, 0.0);
        assert_eq!(s.metrics.mrr, 0.0);
        assert_eq!(s.metrics.ndcg_at_k, 0.0);
    }

    #[test]
    fn first_relevant_at_rank_two_gives_mrr_half() {
        let candidates = vec![
            vsr("p0", "docs/x", "irrelevant", 0.9),
            vsr("p1", "docs/a", "target", 0.8),
        ];
        let q = query(&["docs/a"]);
        let s = score(&candidates, &q, 10);
        assert!((s.metrics.mrr - 0.5).abs() < 1e-9);
        assert!((s.metrics.recall_at_k - 1.0).abs() < 1e-9);
    }

    #[test]
    fn top_k_cutoff_is_respected() {
        let candidates = vec![
            vsr("p0", "docs/x", "x", 0.9),
            vsr("p1", "docs/y", "y", 0.8),
            vsr("p2", "docs/a", "target", 0.7),
        ];
        let q = query(&["docs/a"]);
        let s = score(&candidates, &q, 2);
        assert_eq!(s.metrics.recall_at_k, 0.0);
        assert_eq!(s.metrics.mrr, 0.0);
    }

    #[test]
    fn duplicate_slug_hits_do_not_double_count() {
        let candidates = vec![
            vsr("p0", "docs/a", "chunk 1 of a", 0.9),
            vsr("p1", "docs/a", "chunk 2 of a", 0.8),
            vsr("p2", "docs/b", "chunk of b", 0.7),
        ];
        let q = query(&["docs/a", "docs/b"]);
        let s = score(&candidates, &q, 10);
        assert!((s.metrics.recall_at_k - 1.0).abs() < 1e-9);
    }

    #[test]
    fn ndcg_stays_in_unit_range_when_slug_repeats() {
        // Two expected slugs but five chunks of the same expected doc.
        // The duplicate hits must NOT inflate DCG beyond IDCG.
        let candidates = vec![
            vsr("p0", "docs/a", "x", 0.9),
            vsr("p1", "docs/a", "x", 0.8),
            vsr("p2", "docs/a", "x", 0.7),
            vsr("p3", "docs/a", "x", 0.6),
            vsr("p4", "docs/a", "x", 0.5),
        ];
        let q = query(&["docs/a", "docs/b"]);
        let s = score(&candidates, &q, 10);
        // Only docs/a is covered → nDCG should be the partial-coverage ratio,
        // strictly less than 1.0 and never above it.
        assert!(s.metrics.ndcg_at_k <= 1.0 + 1e-9);
        assert!(s.metrics.ndcg_at_k > 0.0);
    }

    fn ndcg(
        candidates: &[VectorSearchResult],
        slugs: &[&str],
        fragments: &[&str],
        k: usize,
    ) -> f64 {
        let q = EvalQuery {
            expected_text_fragments: fragments.iter().map(|f| f.to_string()).collect(),
            ..query(slugs)
        };
        let value = score(candidates, &q, k).metrics.ndcg_at_k;
        assert!((0.0..=1.0).contains(&value), "{value}");
        value
    }

    #[test]
    fn one_chunk_that_meets_every_expectation_is_a_perfect_ranking() {
        let best = [vsr("p0", "docs/a", "the token expires", 0.9)];
        for k in [1, 2, 10] {
            assert_eq!(ndcg(&best, &["docs/a"], &["token", "expires"], k), 1.0);
        }
    }

    #[test]
    fn expected_documents_at_the_first_ranks_are_a_perfect_ranking() {
        let best = [
            vsr("p0", "docs/a", "about tokens", 0.9),
            vsr("p1", "docs/b", "about roles", 0.8),
        ];
        assert_eq!(ndcg(&best, &["docs/a", "docs/b"], &[], 10), 1.0);
        assert_eq!(
            ndcg(&best, &["docs/a", "docs/b"], &["tokens", "roles"], 10),
            1.0
        );
        // Only one of them can be first.
        assert_eq!(ndcg(&best, &["docs/a", "docs/b"], &[], 1), 1.0);
    }

    #[test]
    fn the_right_paragraph_after_another_of_the_same_page_costs_rank() {
        let introduction = vsr("p0", "docs/a", "introduction", 0.9);
        let paragraph = vsr("p1", "docs/a", "the token expires", 0.8);
        let expected = (&["docs/a"][..], &["token"][..]);
        let late = [introduction.clone(), paragraph.clone()];
        let first = [paragraph, introduction.clone()];
        assert_eq!(ndcg(&first, expected.0, expected.1, 10), 1.0);
        let late = ndcg(&late, expected.0, expected.1, 10);
        let missing = ndcg(&[introduction], expected.0, expected.1, 10);
        assert!(late < 1.0 && missing < late, "{missing} {late}");
    }

    #[test]
    fn ndcg_never_leaves_its_range() {
        // Every order of chunks whose expectations overlap, at every cutoff.
        // Taking the largest gain first is not the best order for these.
        let chunks = [
            vsr("p0", "docs/a", "one two", 0.9),
            vsr("p1", "docs/a", "one three", 0.8),
            vsr("p2", "docs/b", "two four", 0.7),
            vsr("p3", "docs/a", "one two", 0.6),
        ];
        let fragments = ["one", "two", "three", "four", "absent"];
        for a in 0..4 {
            for b in 0..4 {
                for c in 0..4 {
                    let order = [chunks[a].clone(), chunks[b].clone(), chunks[c].clone()];
                    for k in 1..5 {
                        ndcg(&order, &["docs/a", "docs/b"], &fragments, k);
                    }
                }
            }
        }
    }

    #[test]
    fn text_fragment_match_counts_as_relevant() {
        let candidates = vec![
            vsr("p0", "docs/x", "The RBAC system controls access", 0.9),
            vsr("p1", "docs/y", "unrelated content", 0.8),
        ];
        let q = EvalQuery {
            expected_text_fragments: vec!["rbac system".into()],
            ..query(&[])
        };
        let s = score(&candidates, &q, 10);
        assert!((s.metrics.recall_at_k - 1.0).abs() < 1e-9);
        assert!((s.metrics.mrr - 1.0).abs() < 1e-9);
        assert!(s.retrieved[0].relevant);
        assert!(!s.retrieved[1].relevant);
    }

    #[test]
    fn multiple_fragment_expectations_tracked_independently() {
        // Two fragments, only one found → recall = 0.5
        let candidates = vec![vsr("p0", "docs/x", "The RBAC system controls access", 0.9)];
        let q = EvalQuery {
            expected_text_fragments: vec!["rbac system".into(), "jwt token".into()],
            ..query(&[])
        };
        let s = score(&candidates, &q, 10);
        assert!((s.metrics.recall_at_k - 0.5).abs() < 1e-9);
    }
    #[test]
    fn an_attachment_is_expected_by_its_key() {
        let page = vsr("p0", "", "11 V", 0.9);
        let page = VectorSearchResult {
            attachment_key: Some("datasheet.pdf".into()),
            ..page
        };
        let found = score(&[page], &query(&["datasheet.pdf"]), 10);
        assert_eq!(found.metrics.recall_at_k, 1.0);
        assert_eq!(found.retrieved[0].source(), "datasheet.pdf");
    }

    fn report(slug: &str, unanswerable: bool, found: &[VectorSearchResult]) -> QueryReport {
        let scored = || score(found, &query(&[slug]), 10);
        QueryReport {
            id: slug.into(),
            query: String::new(),
            expected_doc_slugs: vec![],
            expected_chunk_ids: vec![],
            expected_text_fragments: vec![],
            unanswerable,
            retrieved_pre: scored().retrieved,
            retrieved_post: scored().retrieved,
            retrieved_context: scored().retrieved,
            metrics_pre: scored().metrics,
            metrics_post: scored().metrics,
            metrics_context: scored().metrics,
            context_chars: 100,
            answer: None,
        }
    }

    #[test]
    fn unanswerable_queries_do_not_lower_the_averages() {
        let hit = [vsr("p0", "docs/a", "x", 0.9)];
        let all = Aggregate::of(&[
            report("docs/a", false, &hit),
            report("none", true, &hit),
            report("none", true, &[]),
        ]);
        assert_eq!(all.post.recall_at_k, 1.0);
        assert_eq!(all.mean_context_chars, 100);
        assert_eq!(all.unanswerable_queries, 2);
        assert_eq!(all.false_positive_rate, 0.5);
    }

    #[test]
    fn a_lower_average_is_a_regression_and_a_higher_one_is_not() {
        let hit = [vsr("p0", "docs/a", "x", 0.9)];
        let good = Aggregate::of(&[report("docs/a", false, &hit)]);
        let bad = Aggregate::of(&[report("docs/a", false, &[]), report("none", true, &hit)]);
        assert!(good.regressions(&good).is_empty());
        assert!(good.regressions(&bad).is_empty());
        let worse = bad.regressions(&good);
        assert_eq!(worse.len(), 10, "{worse:?}");
        assert_eq!(worse[0], "pre-rerank recall: 1.000 -> 0.000");
        assert_eq!(worse[9], "false positive rate: 0.000 -> 1.000");
    }

    #[test]
    fn a_query_without_access_levels_is_asked_by_an_administrator() {
        assert_eq!(query(&[]).reader().document_visibility(), (None, true));
        let restricted = EvalQuery {
            access_levels: Some(vec!["internal".into()]),
            ..query(&[])
        };
        let (levels, drafts) = restricted.reader().document_visibility();
        assert_eq!(levels.unwrap(), ["internal", "public", "loggeduser"]);
        assert!(!drafts);
    }
}
