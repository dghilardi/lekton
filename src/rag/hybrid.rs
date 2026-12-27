//! Lexical document and attachment discovery plus visibility-filtered, relevance-ranked passage
//! retrieval. This uses existing indexes and never turns search previews into context.
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    hash::Hash,
    time::Duration,
};

use futures::future::join_all;

use super::vectorstore::{SourceKind, VectorSearchResult, VectorStore};
use crate::{
    error::AppError,
    search::{attachment_search::AttachmentSearchService, client::SearchService},
};

/// The standalone original plus up to four analyzer sub-queries.
pub(super) const MAX_QUERY_VARIANTS: usize = 5;
pub(super) const MAX_LEXICAL_DOCUMENTS: usize = 8;
/// On top of the documents, so attachments never take a document's place.
pub(super) const MAX_LEXICAL_ATTACHMENT_PAGES: usize = 4;
pub(super) const PASSAGES_PER_DOCUMENT: usize = 3;
const HITS_PER_QUERY: usize = 20;

/// Deadline for each of the two sequential phases (discovery, passage lookup),
/// so the lexical branch adds at most ~10 seconds to a turn.
const PHASE_TIMEOUT: Duration = Duration::from_secs(5);

async fn bounded<T>(future: impl Future<Output = Result<T, AppError>>) -> Result<T, AppError> {
    tokio::time::timeout(PHASE_TIMEOUT, future)
        .await
        .map_err(|_| AppError::Internal("hybrid lookup timed out".into()))?
}

/// Reuse the same bounded natural-language variants for both retrieval branches.
/// Original intent and exact identifiers survive decomposition and HyDE.
pub(super) fn natural_queries(original: &str, sub_queries: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    std::iter::once(original)
        .chain(sub_queries.iter().map(String::as_str))
        .map(str::trim)
        .filter(|q| !q.is_empty() && seen.insert((*q).to_string()))
        .take(MAX_QUERY_VARIANTS)
        .map(str::to_string)
        .collect()
}

/// Rank the sources each query found with a balanced RRF. Each source comes
/// with the index of the query that ranked it best, for passage selection;
/// ties go to the earlier query.
fn rank_sources<S: Clone + Eq + Hash + Ord>(
    responses: Vec<Result<Vec<S>, AppError>>,
) -> Vec<(S, usize)> {
    struct Match {
        score: f64,
        query_index: usize,
        rank: usize,
    }

    let mut matches: HashMap<S, Match> = HashMap::new();
    for (query_index, response) in responses.into_iter().enumerate() {
        let sources = match response {
            Ok(sources) => sources,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "hybrid lexical search failed; retaining other retrieval results"
                );
                continue;
            }
        };
        let mut seen = HashSet::new();
        let sources = sources
            .into_iter()
            .filter(|source| seen.insert(source.clone()))
            .take(HITS_PER_QUERY);
        for (rank, source) in sources.enumerate() {
            let entry = matches.entry(source).or_insert(Match {
                score: 0.0,
                query_index,
                rank,
            });
            entry.score += 1.0 / (60 + rank + 1) as f64;
            if rank < entry.rank {
                entry.query_index = query_index;
                entry.rank = rank;
            }
        }
    }
    let mut matches: Vec<_> = matches.into_iter().collect();
    matches.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then_with(|| a.0.cmp(&b.0)));
    matches
        .into_iter()
        .map(|(source, matched)| (source, matched.query_index))
        .collect()
}

/// Passages of the documents and, when `attachments` is given, of the
/// attachment pages that lexical search finds for `queries`.
pub(super) async fn lexical_candidates(
    search: &dyn SearchService,
    attachments: Option<&dyn AttachmentSearchService>,
    store: &dyn VectorStore,
    queries: &[String],
    vectors: &[Vec<f32>],
    levels: Option<&[String]>,
    include_draft: bool,
) -> Vec<VectorSearchResult> {
    let queries = &queries[..queries.len().min(MAX_QUERY_VARIANTS)];
    let include_attachments = attachments.is_some();
    let (documents, pages) = tokio::join!(
        join_all(queries.iter().map(|query| bounded(async move {
            let hits = search.discover(query, levels, include_draft).await?;
            Ok(hits
                .into_iter()
                .filter(|hit| include_attachments || hit.attachment_key.is_none())
                .map(|hit| hit.slug)
                .filter(|slug| !slug.is_empty())
                .collect())
        }))),
        join_all(attachments.iter().flat_map(|attachments| {
            queries
                .iter()
                .map(|query| bounded(attachments.discover(query, levels)))
        })),
    );

    let vector = |query_index: usize| vectors.get(query_index).filter(|v| !v.is_empty()).cloned();
    let documents = rank_sources(documents);
    let document_lookups =
        documents
            .iter()
            .take(MAX_LEXICAL_DOCUMENTS)
            .filter_map(|(slug, query_index)| {
                let lookup = store.search_document_chunks(
                    vector(*query_index)?,
                    slug,
                    PASSAGES_PER_DOCUMENT,
                    levels,
                    include_draft,
                    include_attachments,
                );
                // Defense in depth for custom backends: never accept chunks
                // for a different document or a disabled attachment source.
                Some(passages(lookup, move |c| {
                    c.document_slug == *slug
                        && (include_attachments || c.source_kind != SourceKind::Attachment)
                }))
            });
    let pages = rank_sources(pages);
    let page_lookups =
        pages
            .iter()
            .take(MAX_LEXICAL_ATTACHMENT_PAGES)
            .filter_map(|((key, page), query_index)| {
                let lookup = store.search_attachment_chunks(
                    vector(*query_index)?,
                    key,
                    *page,
                    PASSAGES_PER_DOCUMENT,
                    levels,
                );
                Some(passages(lookup, move |c| {
                    c.attachment_key.as_ref() == Some(key)
                        && (page.is_none() || c.source_page == *page)
                }))
            });
    let (documents, pages) = tokio::join!(join_all(document_lookups), join_all(page_lookups));

    // Alternate documents and attachment pages, both best first. Round robin
    // then gives every discovered source a chance before second passages.
    let mut sources = Vec::with_capacity(documents.len() + pages.len());
    let mut pages = pages.into_iter();
    for document in documents {
        sources.push(document);
        sources.extend(pages.next());
    }
    sources.extend(pages);
    let mut ranked = Vec::new();
    for rank in 0..PASSAGES_PER_DOCUMENT {
        ranked.extend(
            sources
                .iter()
                .filter_map(|chunks| chunks.get(rank).cloned()),
        );
    }
    ranked
}

/// The passages of one source that really belong to it.
async fn passages(
    lookup: impl Future<Output = Result<Vec<VectorSearchResult>, AppError>>,
    belongs: impl Fn(&VectorSearchResult) -> bool,
) -> Vec<VectorSearchResult> {
    match bounded(lookup).await {
        Ok(chunks) => chunks
            .into_iter()
            .filter(belongs)
            .take(PASSAGES_PER_DOCUMENT)
            .collect(),
        Err(error) => {
            tracing::warn!(
                %error,
                "hybrid passage lookup failed; retaining other retrieval results"
            );
            Vec::new()
        }
    }
}
