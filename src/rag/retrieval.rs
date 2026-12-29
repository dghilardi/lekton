//! The retrieval pipeline shared by chat, Learn and the MCP `search_documents`
//! tool: vector search, optional hybrid lexical search, duplicate removal,
//! optional reranking and the per-document cap. No step asks an LLM to write
//! anything: rewriting, analysis and HyDE belong to [`super::chat`].

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::auth::models::UserContext;
use crate::config::RagConfig;
use crate::db::chat_models::plain_text_line;
use crate::error::AppError;
use crate::rag::embedding::{EmbedPurpose, EmbeddingService};
use crate::rag::hybrid::LexicalSearch;
use crate::rag::reranker::Reranker;
use crate::rag::vectorstore::{SearchFilter, SourceKind, VectorSearchResult, VectorStore};
use crate::search::attachment_search::AttachmentSearchService;
use crate::search::client::SearchService;
use crate::usage::UsageKey;

/// Small hybrid overfetch when no reranker is active. Reranking uses its
/// independent configured candidate limit instead.
const CANDIDATE_MULTIPLIER: usize = 3;

/// How much of the retrieval pipeline to run.
///
/// The optional steps — query rewriting, complexity analysis, HyDE and
/// reranking — each cost an extra model call per turn and buy accuracy at the
/// margin. When a caller is nearly out of budget they are the first thing to
/// give up: a plainer answer now is worth more than a refusal in two turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrievalMode {
    /// Every configured step.
    Full,
    /// Vector search only: no rewriter, analyzer, HyDE, lexical search or reranker.
    Thrifty,
    /// Every configured step but lexical search.
    Semantic,
    /// Only passages with the exact words, in the order of the search index.
    Lexical,
}

impl RetrievalMode {
    pub(super) fn is_thrifty(self) -> bool {
        self == Self::Thrifty
    }
}

/// What to search for.
pub struct SearchText {
    /// The question, then its parts, if any. The reranker ranks against the first.
    pub queries: Vec<String>,
    /// The text to embed for each query, which is the query unless a HyDE
    /// answer stands in for it.
    pub to_embed: Vec<String>,
    /// What to search in the lexical indexes. The queries when empty.
    pub keywords: Vec<String>,
}

impl From<String> for SearchText {
    fn from(question: String) -> Self {
        Self {
            queries: vec![question.clone()],
            to_embed: vec![question],
            keywords: vec![],
        }
    }
}

/// Finds the passages that answer a query, within what the caller can read.
pub struct RetrievalEngine {
    embedding: Arc<dyn EmbeddingService>,
    vectorstore: Arc<dyn VectorStore>,
    retrieval_candidate_limit: usize,
    /// Whether [`RetrievalMode::Full`] adds lexical search.
    hybrid: bool,
    /// Meilisearch, for hybrid and lexical search. `None` when not configured.
    search_service: Option<Arc<dyn SearchService>>,
    /// Lexical search over attachment pages. `None` when
    /// attachments are excluded from retrieval or not searchable.
    attachment_search: Option<Arc<dyn AttachmentSearchService>>,
    /// Optional cross-encoder reranker applied after retrieval. `None` when
    /// both URL and Google project are empty.
    reranker: Option<Arc<dyn Reranker>>,
    /// When false, attachment-sourced chunks are filtered out of retrieval
    /// (e.g. the `attachment_indexing` feature is off but old chunks linger).
    include_attachments: bool,
}

/// What [`RetrievalEngine::search`] found.
pub struct SearchOutput {
    /// The texts that were embedded, without those the embedder left empty.
    pub queries_embedded: Vec<String>,
    /// The fused candidates, before reranking.
    pub pre_rerank: Vec<VectorSearchResult>,
    /// The selected passages, best first.
    pub post_rerank: Vec<VectorSearchResult>,
}

impl RetrievalEngine {
    pub fn from_rag_config(
        config: &RagConfig,
        embedding: Arc<dyn EmbeddingService>,
        vectorstore: Arc<dyn VectorStore>,
        search_service: Option<Arc<dyn SearchService>>,
        attachment_search: Option<Arc<dyn AttachmentSearchService>>,
        reranker: Option<Arc<dyn Reranker>>,
        include_attachments: bool,
    ) -> Self {
        if config.hybrid_search_enabled {
            if search_service.is_some() {
                tracing::info!("RAG hybrid search (RRF) enabled");
            } else {
                tracing::warn!(
                    "hybrid_search_enabled = true but Meilisearch is not configured — \
                     falling back to vector-only retrieval"
                );
            }
        }
        if reranker.is_some() {
            tracing::info!("RAG cross-encoder reranker enabled");
        }

        Self {
            embedding,
            vectorstore,
            retrieval_candidate_limit: config.retrieval_candidate_limit,
            hybrid: config.hybrid_search_enabled,
            search_service,
            attachment_search: attachment_search.filter(|_| include_attachments),
            reranker,
            include_attachments,
        }
    }

    /// The `limit` best passages for `text`.
    pub async fn search(
        &self,
        user_ctx: &UserContext,
        text: SearchText,
        limit: usize,
        mode: RetrievalMode,
        filter: &SearchFilter,
    ) -> Result<SearchOutput, AppError> {
        let SearchText {
            queries,
            to_embed: queries_to_embed,
            keywords,
        } = text;
        let key = user_ctx.usage_key();
        let question = queries.first().cloned().unwrap_or_default();
        let exact = mode == RetrievalMode::Lexical;
        if exact && self.search_service.is_none() {
            return Err(AppError::BadRequest(
                "Lexical search is not available: this portal has no search index".into(),
            ));
        }
        let mut filter = filter.clone();
        if !self.include_attachments {
            if filter.source_kind == Some(SourceKind::Attachment) {
                return Err(AppError::BadRequest(
                    "Attachments are not indexed on this portal".into(),
                ));
            }
            filter.source_kind = Some(SourceKind::Document);
        }

        let (allowed_levels, include_draft) = user_ctx.document_visibility();
        let all_vectors =
            embed_queries(self.embedding.as_ref(), &key, &queries, &queries_to_embed).await?;

        // Drop (query, vector) pairs where the embedding returned an empty vector —
        // sending a zero-dim vector to Qdrant causes a hard dimension-mismatch error
        // that aborts the entire retrieval. Mirrors the index-time guard in service.rs.
        let mut natural_filtered = Vec::new();
        let mut embedded_filtered = Vec::new();
        let mut vectors_filtered = Vec::new();
        for ((natural, embedded), vector) in
            queries.into_iter().zip(queries_to_embed).zip(all_vectors)
        {
            if vector.is_empty() {
                tracing::warn!("RAG: skipping empty query embedding");
                continue;
            }
            natural_filtered.push(natural);
            embedded_filtered.push(embedded);
            vectors_filtered.push(vector);
        }
        let queries = natural_filtered;
        let queries_to_embed = embedded_filtered;
        let all_vectors = vectors_filtered;

        if queries_to_embed.is_empty() {
            return Err(AppError::Internal(
                "all query embeddings are empty, cannot search".into(),
            ));
        }

        let reranker = self
            .reranker
            .as_deref()
            .filter(|_| !mode.is_thrifty() && !exact);
        let hybrid = self
            .search_service
            .as_deref()
            .filter(|_| self.hybrid && mode == RetrievalMode::Full);
        // MCP callers choose their own limit, which can exceed the configured pool.
        let candidate_limit = self.retrieval_candidate_limit.max(limit);
        let vector_limit = if reranker.is_some() {
            candidate_limit
        } else if hybrid.is_some() {
            // Preserve the existing small hybrid overfetch without paying for
            // the enlarged reranker pool when no reranker is active.
            (limit * CANDIDATE_MULTIPLIER).min(candidate_limit)
        } else {
            limit
        };
        // The whole fused pool reaches the final selection in every mode, so
        // the per-document cap can reach past the first chunks of any query.
        // The fetch sizes above keep the pool small without a reranker.
        tracing::debug!(
            %question,
            sub_queries = queries_to_embed.len(),
            vector_limit,
            hybrid = hybrid.is_some(),
            reranker = reranker.is_some(),
            allowed_levels = ?allowed_levels,
            include_draft,
            "RAG: searching vector store"
        );

        // Vector retrieval and lexical document discovery run concurrently.
        // Lexical discovery independently resolves relevant, visible passages
        // from its documents and attachment pages, even when global vector search
        // missed them.
        let vectors_to_search = if exact { &[][..] } else { &all_vectors[..] };
        let vector_searches = vectors_to_search.iter().cloned().map(|vector| {
            self.vectorstore.search(
                vector,
                vector_limit,
                allowed_levels.as_deref(),
                include_draft,
                &filter,
            )
        });
        let documents_only = filter.source_id.is_some()
            || filter.slug_prefix.is_some()
            || filter.source_kind == Some(SourceKind::Document);
        let lexical = LexicalSearch {
            documents: self
                .search_service
                .as_deref()
                .filter(|_| filter.source_kind != Some(SourceKind::Attachment)),
            attachments: self
                .attachment_search
                .as_deref()
                .filter(|_| !documents_only),
            store: self.vectorstore.as_ref(),
            levels: allowed_levels.as_deref(),
            include_draft,
            filter: &filter,
        };
        let lexical_search = async {
            if exact {
                lexical.exact(&question, &all_vectors[0]).await
            } else if hybrid.is_some() && keywords.is_empty() {
                Ok(lexical.candidates(&queries, &all_vectors).await)
            } else if hybrid.is_some() {
                // The words find the pages, the question their best passages.
                let vectors = vec![all_vectors[0].clone(); keywords.len()];
                Ok(lexical.candidates(&keywords, &vectors).await)
            } else {
                Ok(Vec::new())
            }
        };
        let (vector_results_nested, lexical_chunks) =
            tokio::join!(futures::future::join_all(vector_searches), lexical_search);
        let lexical_chunks = lexical_chunks?;

        // Collect per-sub-query results, preserving the list structure needed
        // for RRF-based merging with per-sub-query diversity guarantees.
        let mut chunks_per_subquery: Vec<Vec<VectorSearchResult>> = Vec::new();
        for (sub_query, result) in queries_to_embed.iter().zip(vector_results_nested) {
            // Filter stale attachment hits before diversity selection, fusion,
            // candidate capping and external reranking so they cannot consume
            // slots or be sent to a provider when attachment indexing is off.
            let chunks: Vec<_> = result?
                .into_iter()
                .filter(|r| self.include_attachments || r.source_kind != SourceKind::Attachment)
                .collect();
            tracing::debug!(
                sub_query = %preview_text(sub_query, 200),
                hits = chunks.len(),
                chunk_ids = ?chunks.iter().map(|c| c.point_id.as_str()).collect::<Vec<_>>(),
                scores = ?chunks.iter().map(|c| c.score).collect::<Vec<_>>(),
                "RAG: sub-query hits"
            );
            chunks_per_subquery.push(chunks);
        }

        let pre_rerank = select_candidates(chunks_per_subquery, lexical_chunks, candidate_limit);

        tracing::debug!(
            pre_rerank_ids = ?pre_rerank.iter().map(|c| c.point_id.as_str()).collect::<Vec<_>>(),
            pre_rerank_scores = ?pre_rerank.iter().map(|c| c.score).collect::<Vec<_>>(),
            "RAG: pre-rerank candidates"
        );

        // Rank the whole enlarged pool, then select the independent final
        // context budget with a per-document cap.
        let ranked = if let Some(reranker) = reranker {
            super::reranker::rerank_or_fallback(
                reranker,
                &key,
                &question,
                &pre_rerank,
                pre_rerank.len(),
            )
            .await
        } else {
            pre_rerank.clone()
        };
        let post_rerank = select_context(ranked, limit);

        let post_rerank_summary = summarize_search_results(&post_rerank);
        tracing::debug!(
            %question,
            results = ?post_rerank_summary,
            "RAG: retrieval complete"
        );

        Ok(SearchOutput {
            queries_embedded: queries_to_embed,
            pre_rerank,
            post_rerank,
        })
    }

    /// Replace the passages with the whole sections they come from. Passages of
    /// attachments, which have none, stay as they are.
    pub async fn expand_to_sections(
        &self,
        user_ctx: &UserContext,
        results: Vec<VectorSearchResult>,
    ) -> Result<Vec<VectorSearchResult>, AppError> {
        let (allowed_levels, include_draft) = user_ctx.document_visibility();
        let parents: HashSet<_> = results.iter().filter_map(parent_section).collect();
        tracing::debug!(
            parents = parents.len(),
            "RAG: expanding reranked chunks to parent sections"
        );

        let allowed_levels = allowed_levels.as_deref();
        let section_fetches = parents.into_iter().map(|parent| async move {
            let siblings = self
                .vectorstore
                .get_section_chunks(&parent.0, &parent.1, allowed_levels, include_draft)
                .await?;
            Ok::<_, AppError>((parent, siblings))
        });
        let sections = futures::future::try_join_all(section_fetches).await?;
        let merged = merge_parent_sections(results, sections.into_iter().collect());

        tracing::debug!(
            expanded = ?summarize_search_results(&merged),
            "RAG: parent expansion complete"
        );

        Ok(merged)
    }
}

/// The vector of each text to embed. One batched call for the queries and one
/// for the HyDE answers, which are written like documents. Where HyDE failed,
/// the text is still the query.
async fn embed_queries(
    embedding: &dyn EmbeddingService,
    key: &UsageKey,
    queries: &[String],
    to_embed: &[String],
) -> Result<Vec<Vec<f32>>, AppError> {
    let mut vectors = vec![Vec::new(); to_embed.len()];
    for purpose in [EmbedPurpose::Query, EmbedPurpose::Document] {
        let (positions, texts): (Vec<usize>, Vec<String>) = to_embed
            .iter()
            .zip(queries)
            .enumerate()
            .filter(|(_, (text, query))| (text == query) == (purpose == EmbedPurpose::Query))
            .map(|(position, (text, _))| (position, text.clone()))
            .unzip();
        if texts.is_empty() {
            continue;
        }
        let embedded = embedding.embed(key, purpose, &texts).await?;
        for (position, vector) in positions.into_iter().zip(embedded) {
            vectors[position] = vector;
        }
    }
    Ok(vectors)
}

/// Fuse vector and lexical passage rankings with equal branch weight. Query
/// fan-out cannot give lexical retrieval more votes than the vector branch.
pub(super) fn select_candidates(
    lists: Vec<Vec<VectorSearchResult>>,
    lexical_chunks: Vec<VectorSearchResult>,
    limit: usize,
) -> Vec<VectorSearchResult> {
    let (merged, vector_guarantees) = if lists.len() > 1 {
        merge_subquery_chunks(lists)
    } else {
        (lists.into_iter().flatten().collect(), Vec::new())
    };
    let (fused, guarantees) = if lexical_chunks.is_empty() {
        (merged, vector_guarantees)
    } else {
        let (fused, mut guarantees) = merge_subquery_chunks(vec![merged, lexical_chunks]);
        // Reserve a top hit from each branch before additional vector subqueries,
        // subject to the overall cap. With a one-slot budget vectors retain priority.
        guarantees.extend(vector_guarantees);
        (fused, guarantees)
    };
    // Collapse copies before the cutoff so they cannot take candidate slots.
    let (fused, replaced) = collapse_duplicate_text(fused);
    let guarantees: Vec<String> = guarantees
        .into_iter()
        .map(|id| replaced.get(&id).cloned().unwrap_or(id))
        .collect();
    take_with_guarantee(fused, &guarantees, limit)
}

/// Chunk text as plain words. The same passage is often indexed under several
/// identities: a page and its `.md` copy attached elsewhere (whose relative
/// links the page rewrites to asset URLs), or two active documents with the
/// same content under different slugs. Comparing the plain text, without link
/// targets, markup or whitespace differences, recognises all of them. Code,
/// blocks and inline spans alike, is compared verbatim: `Vec<u8>` is not HTML,
/// and differs from `Vec<u64>`.
fn text_identity(chunk: &VectorSearchResult) -> String {
    let text = chunk.chunk_text.as_str();
    let prose = |segment: &str| {
        segment
            .lines()
            .map(plain_text_line)
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut parts = Vec::new();
    let mut cursor = 0;
    for code in code_ranges(text) {
        parts.push(prose(&text[cursor..code.start]));
        parts.push(text[code.clone()].trim_end().to_string());
        cursor = code.end;
    }
    parts.push(prose(&text[cursor..]));
    parts.retain(|part| !part.is_empty());
    parts.join("\n")
}

/// Byte ranges of all code in `text`, blocks and inline spans (any number of
/// backticks, wrapped across lines), as the page renderer parses it.
fn code_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    use pulldown_cmark::{Event, Parser, Tag};

    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for (event, range) in
        Parser::new_ext(text, crate::rendering::markdown::MARKDOWN_OPTIONS).into_offset_iter()
    {
        let is_code = matches!(event, Event::Start(Tag::CodeBlock(_)) | Event::Code(_));
        if is_code && ranges.last().is_none_or(|last| range.start >= last.end) {
            ranges.push(range);
        }
    }
    ranges
}

/// Keep the best-ranked chunk of each distinct text. Returns the dropped
/// chunk identities mapped to the identity of the copy that was kept.
fn collapse_duplicate_text(
    chunks: Vec<VectorSearchResult>,
) -> (Vec<VectorSearchResult>, HashMap<String, String>) {
    let mut kept_by_text: HashMap<String, String> = HashMap::new();
    let mut replaced = HashMap::new();
    let mut kept = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let text = text_identity(&chunk);
        if text.is_empty() {
            kept.push(chunk);
            continue;
        }
        match kept_by_text.get(&text) {
            Some(original) => {
                replaced.insert(chunk_identity(&chunk), original.clone());
            }
            None => {
                kept_by_text.insert(text, chunk_identity(&chunk));
                kept.push(chunk);
            }
        }
    }
    (kept, replaced)
}

/// Most chunks a single document may contribute to a `limit`-sized context
/// while other relevant documents are still waiting for a slot.
pub(super) fn per_document_cap(limit: usize) -> usize {
    limit.div_ceil(3).max(2)
}

/// Pick the final context from ranked candidates: the existing order is kept,
/// but one document cannot take more than [`per_document_cap`] slots unless
/// there are not enough other candidates to fill the budget.
pub(super) fn select_context(
    ranked: Vec<VectorSearchResult>,
    limit: usize,
) -> Vec<VectorSearchResult> {
    let cap = per_document_cap(limit);
    let mut per_document: HashMap<(&str, &str), usize> = HashMap::new();
    let mut selected = vec![false; ranked.len()];
    let mut taken = 0;
    for (i, chunk) in ranked.iter().enumerate() {
        if taken == limit {
            break;
        }
        let document = match (chunk.source_kind, &chunk.attachment_key) {
            (SourceKind::Attachment, Some(key)) => ("attachment", key.as_str()),
            (kind, _) => (kind.as_str(), chunk.document_slug.as_str()),
        };
        let count = per_document.entry(document).or_default();
        if *count < cap {
            *count += 1;
            selected[i] = true;
            taken += 1;
        }
    }
    // Not enough distinct documents: give the free slots back to the best
    // capped chunks.
    for flag in selected.iter_mut() {
        if taken == limit {
            break;
        }
        if !*flag {
            *flag = true;
            taken += 1;
        }
    }
    ranked
        .into_iter()
        .zip(selected)
        .filter_map(|(chunk, keep)| keep.then_some(chunk))
        .collect()
}

pub(super) fn chunk_identity(chunk: &VectorSearchResult) -> String {
    if !chunk.point_id.is_empty() {
        return chunk.point_id.clone();
    }
    // Legacy stores may omit point IDs. Keep distinct source chunks instead
    // of collapsing all missing IDs into one candidate.
    format!(
        "missing-id:{:?}",
        (
            &chunk.document_slug,
            chunk.source_kind.as_str(),
            &chunk.attachment_key,
            chunk.source_page,
            chunk.chunk_index,
            &chunk.section_anchor,
        )
    )
}

/// Merge and deduplicate chunks from multiple sub-query searches.
///
/// Applies RRF (Reciprocal Rank Fusion) across sub-queries — each chunk
/// accumulates `1/(K + rank + 1)` for every sub-query where it appears —
/// and guarantees the top-ranked chunk from each sub-query is present in
/// the output. This prevents a single high-scoring topic from claiming all
/// context slots in a multi-hop query (e.g. "compare X and Y" where X and Y
/// come from different documents with different cosine similarity ranges).
///
/// Output order: guaranteed chunks first (one per sub-query, in sub-query
/// order), then remaining candidates sorted by RRF score descending.
/// Returns `(rrf_sorted_candidates, guaranteed_ids)`.
///
/// `guaranteed_ids` contains the chunk identity (point ID, or legacy source
/// identity when missing) of the top-ranked chunk from each
/// unique sub-query (in sub-query order, deduplicated). Callers should pass
/// this to [`take_with_guarantee`] so the diversity contract survives any
/// subsequent reordering (e.g. fusion with lexical passages).
fn merge_subquery_chunks(
    chunks_per_subquery: Vec<Vec<VectorSearchResult>>,
) -> (Vec<VectorSearchResult>, Vec<String>) {
    const K: usize = 60;

    let mut rrf: HashMap<String, (VectorSearchResult, f64)> = HashMap::new();
    let mut guaranteed_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for sub_query_chunks in &chunks_per_subquery {
        if let Some(chunk) = sub_query_chunks.first() {
            if seen.insert(chunk_identity(chunk)) {
                guaranteed_ids.push(chunk_identity(chunk));
            }
        }
        let mut query_seen = HashSet::new();
        for (rank, chunk) in sub_query_chunks.iter().enumerate() {
            if !query_seen.insert(chunk_identity(chunk)) {
                continue;
            }
            let contrib = 1.0 / (K + rank + 1) as f64;
            let entry = rrf
                .entry(chunk_identity(chunk))
                .or_insert_with(|| (chunk.clone(), 0.0));
            entry.1 += contrib;
            if chunk.score > entry.0.score {
                entry.0 = chunk.clone();
            }
        }
    }

    let mut sorted: Vec<(String, VectorSearchResult, f64)> = rrf
        .into_iter()
        .map(|(id, (mut chunk, score))| {
            chunk.fusion_score = Some(score as f32);
            (id, chunk, score)
        })
        .collect();
    // Chunks at the same rank of two lists tie. The similarity decides, because
    // the id is random: the order would change at every reindex.
    sorted.sort_by(|a, b| {
        b.2.total_cmp(&a.2)
            .then_with(|| b.1.score.total_cmp(&a.1.score))
            .then_with(|| a.0.cmp(&b.0))
    });

    let sorted_idx: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, (id, _, _))| (id.as_str(), i))
        .collect();

    let guaranteed_set: HashSet<&str> = guaranteed_ids.iter().map(|s| s.as_str()).collect();

    let mut result: Vec<VectorSearchResult> = guaranteed_ids
        .iter()
        .filter_map(|id| sorted_idx.get(id.as_str()).map(|&i| sorted[i].1.clone()))
        .collect();

    for (id, chunk, _) in &sorted {
        if !guaranteed_set.contains(id.as_str()) {
            result.push(chunk.clone());
        }
    }

    (result, guaranteed_ids)
}

/// Truncate `candidates` to `limit`, ensuring every `guaranteed_ids` entry
/// appears in the output.
///
/// Guaranteed chunks are placed first (in the order given), then remaining
/// slots are filled from `candidates` in their existing order. This preserves
/// the diversity guarantee even after `candidates` has been reordered by an
/// external step such as fusion with lexical passages.
fn take_with_guarantee(
    candidates: Vec<VectorSearchResult>,
    guaranteed_ids: &[String],
    limit: usize,
) -> Vec<VectorSearchResult> {
    let candidate_map: HashMap<String, VectorSearchResult> = candidates
        .iter()
        .map(|c| (chunk_identity(c), c.clone()))
        .collect();

    let mut result: Vec<VectorSearchResult> = Vec::with_capacity(limit);
    let mut included: HashSet<String> = HashSet::new();

    for id in guaranteed_ids {
        if result.len() >= limit {
            break;
        }
        if let Some(chunk) = candidate_map.get(id.as_str()) {
            if included.insert(id.clone()) {
                result.push(chunk.clone());
            }
        }
    }

    for chunk in candidates {
        if result.len() >= limit {
            break;
        }
        if included.insert(chunk_identity(&chunk)) {
            result.push(chunk);
        }
    }

    result
}

/// The `(slug, anchor)` of the section a hit can be expanded to. Attachment
/// passages have none.
fn parent_section(hit: &VectorSearchResult) -> Option<(String, String)> {
    (hit.source_kind != SourceKind::Attachment)
        .then(|| (hit.document_slug.clone(), hit.section_anchor.clone()))
}

/// Replace the best-ranked hit of each section with the whole section and drop
/// the section's other hits, keeping the ranking. Attachment hits stay as they
/// are, in their place.
fn merge_parent_sections(
    ranked: Vec<VectorSearchResult>,
    mut sections: HashMap<(String, String), Vec<VectorSearchResult>>,
) -> Vec<VectorSearchResult> {
    ranked
        .into_iter()
        .filter_map(|mut hit| {
            let Some(parent) = parent_section(&hit) else {
                return Some(hit);
            };
            // Already taken: a better-ranked hit stands for this section.
            let siblings = sections.remove(&parent)?;
            let Some(first) = siblings.first() else {
                return Some(hit);
            };
            hit.chunk_text = merge_chunk_texts(
                &siblings
                    .iter()
                    .map(|chunk| chunk.chunk_text.as_str())
                    .collect::<Vec<_>>(),
            );
            hit.chunk_index = first.chunk_index;
            hit.section_path = first.section_path.clone();
            if first.subsection_anchor.is_some() {
                hit.section_path.pop();
            }
            hit.subsection_anchor = None;
            hit.document_title = first.document_title.clone();
            Some(hit)
        })
        .collect()
}

fn merge_chunk_texts(chunks: &[&str]) -> String {
    let mut merged = String::new();

    for chunk in chunks {
        if chunk.is_empty() {
            continue;
        }

        if merged.is_empty() {
            merged.push_str(chunk);
            continue;
        }

        if merged.contains(chunk) {
            continue;
        }

        let mut overlap_start = 0usize;
        for (idx, _) in chunk.char_indices() {
            if merged.ends_with(&chunk[..idx]) {
                overlap_start = idx;
            }
        }

        if overlap_start == 0 && !merged.ends_with('\n') {
            merged.push_str("\n\n");
        }
        merged.push_str(&chunk[overlap_start..]);
    }

    merged
}

fn summarize_search_results(results: &[VectorSearchResult]) -> Vec<String> {
    results
        .iter()
        .map(|result| {
            format!(
                "id={} score={:.4} rerank_score={:?} slug={} anchor={} title={} chunk={}",
                result.point_id,
                result.score,
                result.rerank_score,
                result.document_slug,
                result.section_anchor,
                result.document_title,
                preview_text(&result.chunk_text, 240)
            )
        })
        .collect()
}

pub(super) fn preview_text(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_chunk_texts_trims_overlapping_prefix() {
        let merged = merge_chunk_texts(&[
            "## Storage\n\nFirst half of the section.",
            "section.\n\nSecond half of the section.",
        ]);

        assert_eq!(
            merged,
            "## Storage\n\nFirst half of the section.\n\nSecond half of the section."
        );
    }

    #[test]
    fn merge_parent_sections_replaces_top_hits_with_full_parent_text() {
        let reranked = vec![
            VectorSearchResult {
                point_id: "p1".into(),
                chunk_text: "chunk-a".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 0,
                section_path: vec!["Architecture".into(), "Storage".into()],
                section_anchor: "architecture-storage".into(),
                score: 0.91,
                ..Default::default()
            },
            VectorSearchResult {
                point_id: "p2".into(),
                chunk_text: "chunk-b".into(),
                document_slug: "docs/b".into(),
                document_title: "Doc B".into(),
                chunk_index: 0,
                section_path: vec!["Usage".into()],
                section_anchor: "usage".into(),
                score: 0.77,
                ..Default::default()
            },
        ];
        let key = |slug: &str, anchor: &str| (slug.to_string(), anchor.to_string());
        let fetched = HashMap::from([
            (
                key("docs/a", "architecture-storage"),
                vec![
                    VectorSearchResult {
                        point_id: "f1".into(),
                        chunk_text: "## Storage\n\nPart one.".into(),
                        document_slug: "docs/a".into(),
                        document_title: "Doc A".into(),
                        chunk_index: 0,
                        section_path: vec!["Architecture".into(), "Storage".into()],
                        section_anchor: "architecture-storage".into(),
                        score: 0.0,
                        ..Default::default()
                    },
                    VectorSearchResult {
                        point_id: "f2".into(),
                        chunk_text: "Part one.\n\nPart two.".into(),
                        document_slug: "docs/a".into(),
                        document_title: "Doc A".into(),
                        chunk_index: 1,
                        section_path: vec!["Architecture".into(), "Storage".into()],
                        section_anchor: "architecture-storage".into(),
                        score: 0.0,
                        ..Default::default()
                    },
                ],
            ),
            (
                key("docs/b", "usage"),
                vec![VectorSearchResult {
                    point_id: "f3".into(),
                    chunk_text: "## Usage\n\nOnly chunk.".into(),
                    document_slug: "docs/b".into(),
                    document_title: "Doc B".into(),
                    chunk_index: 0,
                    section_path: vec!["Usage".into()],
                    section_anchor: "usage".into(),
                    score: 0.0,
                    ..Default::default()
                }],
            ),
        ]);

        let expanded = merge_parent_sections(reranked, fetched);

        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].score, 0.91);
        assert_eq!(
            expanded[0].chunk_text,
            "## Storage\n\nPart one.\n\nPart two."
        );
        assert_eq!(expanded[1].chunk_text, "## Usage\n\nOnly chunk.");
    }

    #[test]
    fn parent_expansion_keeps_the_ranking_with_attachments_in_place() {
        let hit = |id: &str, slug: &str, score: f32, rerank: f32| VectorSearchResult {
            point_id: id.into(),
            document_slug: slug.into(),
            chunk_text: format!("chunk {id}"),
            score,
            rerank_score: Some(rerank),
            ..Default::default()
        };
        let attachment = VectorSearchResult {
            source_kind: SourceKind::Attachment,
            attachment_key: Some("files/a.pdf".into()),
            source_page: Some(3),
            ..hit("pdf", "", 0.1, 0.8)
        };
        let ranked = vec![
            hit("a1", "docs/a", 0.2, 0.9),
            attachment.clone(),
            hit("b1", "docs/b", 0.3, 0.7),
            hit("a2", "docs/a", 0.95, 0.6),
        ];
        let section = |slug: &str| {
            (
                (slug.to_string(), String::new()),
                vec![VectorSearchResult {
                    chunk_text: format!("whole section of {slug}"),
                    ..Default::default()
                }],
            )
        };

        let expanded = merge_parent_sections(
            ranked,
            HashMap::from([section("docs/a"), section("docs/b")]),
        );

        // The reranker put a1 first: the later a2 joins its section even
        // though its similarity score is higher.
        let ids: Vec<_> = expanded.iter().map(|c| c.point_id.as_str()).collect();
        assert_eq!(ids, ["a1", "pdf", "b1"]);
        assert_eq!(expanded[0].chunk_text, "whole section of docs/a");
        assert_eq!(expanded[0].rerank_score, Some(0.9));
        assert_eq!(expanded[1].chunk_text, attachment.chunk_text);
        assert_eq!(expanded[1].source_page, Some(3));
        assert_eq!(expanded[2].chunk_text, "whole section of docs/b");
    }

    fn make_chunk(id: &str, score: f32) -> VectorSearchResult {
        VectorSearchResult {
            point_id: id.to_string(),
            chunk_text: format!("text for {id}"),
            document_slug: id.to_string(),
            document_title: id.to_string(),
            chunk_index: 0,
            section_path: Vec::new(),
            section_anchor: String::new(),
            score,
            ..Default::default()
        }
    }

    #[test]
    fn merge_subquery_guarantees_top1_per_subquery() {
        let sq_a = vec![
            make_chunk("a1", 0.69),
            make_chunk("a2", 0.68),
            make_chunk("a3", 0.67),
        ];
        let sq_b = vec![
            make_chunk("b1", 0.76),
            make_chunk("b2", 0.75),
            make_chunk("b3", 0.74),
            make_chunk("b4", 0.73),
            make_chunk("b5", 0.72),
        ];

        let (merged, guaranteed) = merge_subquery_chunks(vec![sq_a, sq_b]);
        let ids: Vec<&str> = merged.iter().map(|c| c.point_id.as_str()).collect();
        assert!(
            ids.contains(&"a1"),
            "top chunk from sub-query A must be present: {ids:?}"
        );
        assert!(
            ids.contains(&"b1"),
            "top chunk from sub-query B must be present: {ids:?}"
        );
        assert_eq!(guaranteed, vec!["a1", "b1"]);
    }

    #[test]
    fn merge_subquery_deduplicates_cross_subquery() {
        let sq_a = vec![make_chunk("shared", 0.80), make_chunk("a1", 0.70)];
        let sq_b = vec![make_chunk("shared", 0.75), make_chunk("b1", 0.65)];

        let (merged, _) = merge_subquery_chunks(vec![sq_a, sq_b]);
        let count = merged.iter().filter(|c| c.point_id == "shared").count();
        assert_eq!(
            count, 1,
            "shared chunk must appear exactly once: {merged:?}"
        );
    }

    #[test]
    fn a_passage_expanded_to_its_section_no_longer_points_to_an_h3() {
        let passage = |subsection: &str| VectorSearchResult {
            document_slug: "docs/deploy".into(),
            section_path: vec!["Deploy".into(), "Example".into(), subsection.into()],
            // The second section of the page with this heading.
            section_anchor: "example-1".into(),
            subsection_anchor: Some(subsection.to_lowercase()),
            chunk_text: subsection.into(),
            ..Default::default()
        };
        let section = vec![passage("Staging"), passage("Production")];
        let key = ("docs/deploy".to_string(), "example-1".to_string());
        let expanded =
            merge_parent_sections(vec![passage("Production")], HashMap::from([(key, section)]));
        assert_eq!(expanded[0].chunk_text, "Staging\n\nProduction");
        assert_eq!(expanded[0].section_path, ["Deploy", "Example"]);
        assert_eq!(expanded[0].link_anchor(), "example-1");
    }

    /// Returns the purpose and the length of each text as its vector.
    struct PurposeEmbedding;

    #[async_trait::async_trait]
    impl EmbeddingService for PurposeEmbedding {
        async fn embed(
            &self,
            _: &UsageKey,
            purpose: EmbedPurpose,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, AppError> {
            let purpose = f32::from(purpose == EmbedPurpose::Document);
            Ok(texts
                .iter()
                .map(|t| vec![purpose, t.len() as f32])
                .collect())
        }
    }

    #[tokio::test]
    async fn a_hyde_answer_is_embedded_as_a_document_in_the_place_of_its_query() {
        let queries = ["a", "bb", "ccc"].map(String::from);
        // HyDE failed for the first and the last query.
        let to_embed = ["a", "an answer", "ccc"].map(String::from);
        let vectors = embed_queries(&PurposeEmbedding, &UsageKey::System, &queries, &to_embed)
            .await
            .unwrap();
        assert_eq!(vectors, [[0.0, 1.0], [1.0, 9.0], [0.0, 3.0]]);
    }

    #[test]
    fn chunks_at_the_same_rank_are_ordered_by_similarity() {
        // The ids are in the opposite order, as random ones can be.
        let vector = vec![make_chunk("top", 0.9), make_chunk("z-close", 0.8)];
        let lexical = vec![make_chunk("top", 0.9), make_chunk("a-far", 0.2)];

        let (merged, _) = merge_subquery_chunks(vec![lexical, vector]);
        let ids: Vec<&str> = merged.iter().map(|c| c.point_id.as_str()).collect();
        assert_eq!(ids, ["top", "z-close", "a-far"]);
        assert_eq!(merged[1].fusion_score, merged[2].fusion_score);
        assert!(merged[0].fusion_score > merged[1].fusion_score);
    }

    #[test]
    fn merge_subquery_rrf_boosts_cross_subquery_chunks() {
        let sq_a = vec![make_chunk("unique", 0.90), make_chunk("cross", 0.80)];
        let sq_b = vec![make_chunk("cross", 0.75), make_chunk("other", 0.70)];

        let (merged, _) = merge_subquery_chunks(vec![sq_a, sq_b]);

        // "unique" is guaranteed (top of SQ-A), so it comes first.
        // After guaranteed slots, "cross" must outrank "other" due to multi-subquery RRF.
        let pos_cross = merged.iter().position(|c| c.point_id == "cross").unwrap();
        let pos_other = merged.iter().position(|c| c.point_id == "other").unwrap();
        assert!(
            pos_cross < pos_other,
            "cross should rank above other: {merged:?}"
        );
    }

    #[test]
    fn take_with_guarantee_keeps_guaranteed_after_reorder() {
        // Simulate hybrid fusion pushing guaranteed chunk "a1" to position 5
        // (beyond the limit of 3), which plain .take(3) would drop.
        let candidates = vec![
            make_chunk("b1", 0.80),
            make_chunk("b2", 0.78),
            make_chunk("b3", 0.76),
            make_chunk("b4", 0.74),
            make_chunk("a1", 0.69), // guaranteed but pushed to index 4
        ];
        let guaranteed = vec!["a1".to_string(), "b1".to_string()];

        let result = take_with_guarantee(candidates, &guaranteed, 3);
        let ids: Vec<&str> = result.iter().map(|c| c.point_id.as_str()).collect();

        assert_eq!(result.len(), 3);
        assert!(
            ids.contains(&"a1"),
            "guaranteed a1 must survive truncation: {ids:?}"
        );
        assert!(
            ids.contains(&"b1"),
            "guaranteed b1 must survive truncation: {ids:?}"
        );
    }

    #[test]
    fn take_with_guarantee_single_subquery_behaves_like_take() {
        let candidates = vec![
            make_chunk("c1", 0.90),
            make_chunk("c2", 0.80),
            make_chunk("c3", 0.70),
        ];

        // No guaranteed ids (single sub-query path)
        let result = take_with_guarantee(candidates.clone(), &[], 2);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].point_id, "c1");
        assert_eq!(result[1].point_id, "c2");
    }
}
