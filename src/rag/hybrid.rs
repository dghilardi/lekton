//! Lexical document and attachment discovery plus visibility-filtered, relevance-ranked passage
//! retrieval. This uses existing indexes and never turns search previews into context.
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    hash::Hash,
    time::Duration,
};

use futures::future::join_all;

use super::vectorstore::{SearchFilter, SourceKind, VectorSearchResult, VectorStore};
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
/// Passages of one source read to find those with the exact words.
const EXACT_SCAN_LIMIT: usize = 256;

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
/// ties go to the earlier query. A failed query is skipped unless `strict`.
fn rank_sources<S: Clone + Eq + Hash + Ord>(
    responses: Vec<Result<Vec<S>, AppError>>,
    strict: bool,
) -> Result<Vec<(S, usize)>, AppError> {
    struct Match {
        score: f64,
        query_index: usize,
        rank: usize,
    }

    let mut matches: HashMap<S, Match> = HashMap::new();
    for (query_index, response) in responses.into_iter().enumerate() {
        let sources = match response {
            Ok(sources) => sources,
            Err(error) if strict => return Err(error),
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
    Ok(matches
        .into_iter()
        .map(|(source, matched)| (source, matched.query_index))
        .collect())
}

/// Keyword search over documents and attachment pages, and the passages it
/// leads to.
pub(super) struct LexicalSearch<'a> {
    /// `None` to leave documents out.
    pub documents: Option<&'a dyn SearchService>,
    /// `None` to leave attachments out.
    pub attachments: Option<&'a dyn AttachmentSearchService>,
    pub store: &'a dyn VectorStore,
    pub levels: Option<&'a [String]>,
    pub include_draft: bool,
    pub filter: &'a SearchFilter,
}

impl LexicalSearch<'_> {
    /// Candidates to fuse with vector search. A failing step is skipped.
    pub(super) async fn candidates(
        &self,
        queries: &[String],
        vectors: &[Vec<f32>],
    ) -> Vec<VectorSearchResult> {
        self.find(queries, vectors, &[]).await.unwrap_or_default()
    }

    /// The passages with the exact words of `query`: `"double quotes"` keep
    /// words together. A page must have them all; its passages with the most of
    /// them come first. There is no other search to fall back on, so a failing
    /// step is an error.
    pub(super) async fn exact(
        &self,
        query: &str,
        vector: &[f32],
    ) -> Result<Vec<VectorSearchResult>, AppError> {
        let terms = exact_terms(query);
        if terms.is_empty() {
            return Err(AppError::BadRequest(
                "A lexical search needs at least one word".into(),
            ));
        }
        let quoted: Vec<String> = terms.iter().map(|term| format!("\"{term}\"")).collect();
        self.find(&[quoted.join(" ")], &[vector.to_vec()], &terms)
            .await
    }

    /// `exact_terms` is empty for a natural-language search.
    async fn find(
        &self,
        queries: &[String],
        vectors: &[Vec<f32>],
        exact_terms: &[String],
    ) -> Result<Vec<VectorSearchResult>, AppError> {
        let strict = !exact_terms.is_empty();
        let queries = &queries[..queries.len().min(MAX_QUERY_VARIANTS)];
        let include_attachments = self.attachments.is_some();
        let (documents, pages) = tokio::join!(
            join_all(self.documents.iter().flat_map(|search| {
                queries.iter().map(move |query| {
                    bounded(async move {
                        let hits = search
                            .discover(query, self.levels, self.include_draft, self.filter)
                            .await?;
                        Ok(hits
                            .into_iter()
                            .filter(|hit| include_attachments || hit.attachment_key.is_none())
                            .map(|hit| hit.slug)
                            .filter(|slug| !slug.is_empty())
                            .collect())
                    })
                })
            })),
            // shortcut: this index has no tags, so a tag filter applies only to
            // the pages found. Index the tags if filtered searches miss pages.
            join_all(self.attachments.iter().flat_map(|attachments| {
                queries
                    .iter()
                    .map(|query| bounded(attachments.discover(query, self.levels)))
            })),
        );
        let documents = rank_sources(documents, strict)?;
        let pages = rank_sources(pages, strict)?;

        let vector =
            |query_index: usize| vectors.get(query_index).filter(|v| !v.is_empty()).cloned();
        // The closest passages may not be those with the words.
        let limit = if strict {
            EXACT_SCAN_LIMIT
        } else {
            PASSAGES_PER_DOCUMENT
        };
        let document_lookups =
            documents
                .iter()
                .take(MAX_LEXICAL_DOCUMENTS)
                .filter_map(|(slug, query_index)| {
                    let lookup = self.store.search_document_chunks(
                        vector(*query_index)?,
                        slug,
                        limit,
                        self.levels,
                        self.include_draft,
                        self.filter,
                    );
                    // Defense in depth for custom backends: never accept chunks
                    // for a different document or a disabled attachment source.
                    Some(passages(lookup, exact_terms, move |c| {
                        c.document_slug == *slug
                            && (include_attachments || c.source_kind != SourceKind::Attachment)
                    }))
                });
        let page_lookups = pages.iter().take(MAX_LEXICAL_ATTACHMENT_PAGES).filter_map(
            |((key, page), query_index)| {
                let lookup = self.store.search_attachment_chunks(
                    vector(*query_index)?,
                    key,
                    *page,
                    limit,
                    self.levels,
                    self.filter,
                );
                Some(passages(lookup, exact_terms, move |c| {
                    c.attachment_key.as_ref() == Some(key)
                        && (page.is_none() || c.source_page == *page)
                }))
            },
        );
        let (documents, pages) = tokio::join!(join_all(document_lookups), join_all(page_lookups));

        // Alternate documents and attachment pages, both best first. Round robin
        // then gives every discovered source a chance before second passages.
        let mut sources = Vec::with_capacity(documents.len() + pages.len());
        let mut pages = pages.into_iter();
        for document in documents {
            sources.push(document?);
            sources.extend(pages.next().transpose()?);
        }
        for page in pages {
            sources.push(page?);
        }
        let mut ranked = Vec::new();
        for rank in 0..PASSAGES_PER_DOCUMENT {
            ranked.extend(
                sources
                    .iter()
                    .filter_map(|chunks| chunks.get(rank).cloned()),
            );
        }
        Ok(ranked)
    }
}

/// The words of a query and, kept together, those in double quotes, in lower
/// case. Text without a letter or a digit is not searchable.
fn exact_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    query
        .to_lowercase()
        .split('"')
        .enumerate()
        .flat_map(|(i, part)| -> Vec<String> {
            if i % 2 == 1 {
                vec![part.trim().to_string()]
            } else {
                part.split_whitespace().map(str::to_string).collect()
            }
        })
        .filter(|term| term.contains(char::is_alphanumeric) && seen.insert(term.clone()))
        .collect()
}

/// The best passages of one source that really belong to it. With
/// `exact_terms`, those that contain the most of them, and a failed lookup is
/// an error.
async fn passages(
    lookup: impl Future<Output = Result<Vec<VectorSearchResult>, AppError>>,
    exact_terms: &[String],
    belongs: impl Fn(&VectorSearchResult) -> bool,
) -> Result<Vec<VectorSearchResult>, AppError> {
    let mut chunks = match bounded(lookup).await {
        Ok(chunks) => chunks,
        Err(error) if !exact_terms.is_empty() => return Err(error),
        Err(error) => {
            tracing::warn!(
                %error,
                "hybrid passage lookup failed; retaining other retrieval results"
            );
            return Ok(Vec::new());
        }
    };
    chunks.retain(belongs);
    if !exact_terms.is_empty() {
        let found = |chunk: &VectorSearchResult| {
            let text = chunk.chunk_text.to_lowercase();
            exact_terms
                .iter()
                .filter(|term| text.contains(*term))
                .count()
        };
        chunks.sort_by_cached_key(|chunk| std::cmp::Reverse(found(chunk)));
        // Without the words in any passage, the match was in the title or the
        // tags: the closest passages stand for the page.
        if chunks.first().is_some_and(|best| found(best) > 0) {
            chunks.retain(|chunk| found(chunk) > 0);
        }
    }
    chunks.truncate(PASSAGES_PER_DOCUMENT);
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::exact_terms;

    #[test]
    fn exact_terms_keep_quoted_words_together_and_drop_punctuation() {
        assert_eq!(
            exact_terms(r#"ERR_4711 "Connection refused" => /api/v1 err_4711"#),
            ["err_4711", "connection refused", "/api/v1"]
        );
        assert_eq!(
            exact_terms(r#"unclosed "quote here"#),
            ["unclosed", "quote here"]
        );
        assert!(exact_terms(r#" -> "" "#).is_empty());
    }
}
