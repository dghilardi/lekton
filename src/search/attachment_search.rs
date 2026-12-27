//! Keyword search over PDF attachment content, indexed separately from
//! documents (see [`crate::search::client`]) so an exact term that only
//! appears inside a PDF — a part number, an error code, an acronym — can
//! still be found via keyword search, complementing RAG's semantic search.
//!
//! Indexed at page granularity: one Meilisearch document per extracted page
//! (or one document for non-paginated plain-text attachments), carrying
//! enough of the owning document's identity to link a hit back to
//! `/docs/{slug}` and show which page to look at. The page's full text is
//! searchable; hits show a snippet around the match, never the whole page.

use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::error::AppError;
#[cfg(feature = "ssr")]
use crate::rag::service::AttachmentPage;
#[cfg(feature = "ssr")]
use crate::search::client::{
    apply_settings, delete_index, formatted_field, preview_or_body_snippet, wait_for_task,
    HIGHLIGHT_END, HIGHLIGHT_START, SNIPPET_WORDS,
};
#[cfg(feature = "ssr")]
use async_trait::async_trait;

/// One indexed page of an attachment.
#[cfg(feature = "ssr")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentChunkDocument {
    /// Primary key: `slug_to_id(attachment_key)` + the page number (or `"0"`
    /// for non-paginated content), so re-indexing the same page overwrites it.
    pub id: String,
    /// The asset key, e.g. `"project-a/datasheet.pdf"`. Filterable, so a
    /// re-index can delete every page for this attachment before re-adding.
    pub attachment_key: String,
    /// Display filename (last path segment of `attachment_key`).
    pub filename: String,
    /// Slug of the (first) document that references this attachment, used to
    /// link a hit back to `/docs/{slug}`. Empty while no document references
    /// it; such pages are not returned by search.
    pub document_slug: String,
    /// Title of that document, shown alongside the filename in results.
    pub document_title: String,
    /// 1-based page number, or `None` for non-paginated (plain text) content.
    pub page: Option<u32>,
    /// First ~200 characters of the page's extracted text.
    pub content_preview: String,
    /// The page's full extracted text. Searchable, but a search never returns
    /// it whole: hits carry [`RETRIEVED_ATTRIBUTES`] and at most a cropped
    /// snippet. `None` for pages indexed before full-text attachment search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Access levels inherited from the referencing document(s); mirrors the
    /// RAG attachment ACL derivation (`referencing_acl`) — no draft gating,
    /// since attachment content is treated as published-or-invisible there
    /// too. An empty list makes the page unreachable by search.
    pub access_levels: Vec<String>,
}

/// A search result returned to the client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentSearchHit {
    pub document_slug: String,
    pub document_title: String,
    pub attachment_key: String,
    pub filename: String,
    pub page: Option<u32>,
    pub content_preview: String,
    /// Character ranges (`[start, end)`) of `document_title` that match the query.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub title_matches: Vec<[usize; 2]>,
    /// Character ranges (`[start, end)`) of `content_preview` that match the query.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_matches: Vec<[usize; 2]>,
}

impl From<AttachmentSearchHit> for crate::search::client::SearchHit {
    /// Shown in the search results under the linking document.
    fn from(hit: AttachmentSearchHit) -> Self {
        Self {
            slug: hit.document_slug,
            title: hit.document_title,
            tags: vec![],
            content_preview: hit.content_preview,
            attachment_key: Some(hit.attachment_key),
            page: hit.page,
            title_matches: hit.title_matches,
            preview_matches: hit.preview_matches,
        }
    }
}

/// Trait for attachment keyword search, enabling mock testing.
#[cfg(feature = "ssr")]
#[async_trait]
pub trait AttachmentSearchService: Send + Sync {
    /// Replace every indexed page for `attachment_key` with `pages`. Pages
    /// are deleted first, then the fresh set is added — a brief window where
    /// the attachment has no search results, traded for not having to track
    /// which page ids became stale (attachments are re-indexed as a whole on
    /// every content change, unlike RAG's finer-grained upsert-then-delete).
    async fn index_pages(
        &self,
        attachment_key: &str,
        filename: &str,
        document_slug: &str,
        document_title: &str,
        pages: &[AttachmentPage],
        access_levels: &[String],
    ) -> Result<(), AppError>;

    /// Remove every indexed page for an attachment.
    async fn delete_attachment(&self, attachment_key: &str) -> Result<(), AppError>;

    /// Update the linked document (`document_slug`, `document_title`) and the
    /// `access_levels` of every indexed page for an attachment, without
    /// re-indexing its text — for when the referencing documents change but
    /// the attachment content did not. A no-op if the attachment has no
    /// indexed pages.
    async fn update_reference(
        &self,
        attachment_key: &str,
        document_slug: &str,
        document_title: &str,
        access_levels: &[String],
    ) -> Result<(), AppError>;

    /// Search attachment pages visible to the caller.
    ///
    /// `allowed_levels`: the access level names the caller can read. `None`
    /// means admin (no level restriction); `Some(&[])` means nothing is
    /// visible.
    async fn search(
        &self,
        query: &str,
        allowed_levels: Option<&[String]>,
    ) -> Result<Vec<AttachmentSearchHit>, AppError>;

    /// The `(attachment_key, page)` of the pages matching a natural-language
    /// `query` that the caller can read, best first, for retrieval discovery.
    async fn discover(
        &self,
        query: &str,
        allowed_levels: Option<&[String]>,
    ) -> Result<Vec<(String, Option<u32>)>, AppError> {
        let hits = self.search(query, allowed_levels).await?;
        Ok(hits
            .into_iter()
            .map(|hit| (hit.attachment_key, hit.page))
            .collect())
    }

    /// Configure the index (filterable/searchable attributes) and wait until
    /// the engine applies it. Called on startup and before a search re-index.
    async fn configure_index(&self) -> Result<(), AppError>;

    /// The indexed pages of `attachment_key` that have no full text yet
    /// (`content` absent: written before full-text attachment search), for
    /// the search re-index's backfill. Defaults to none.
    async fn pages_without_text(
        &self,
        _attachment_key: &str,
    ) -> Result<Vec<AttachmentChunkDocument>, AppError> {
        Ok(Vec::new())
    }

    /// Write already-indexed pages back whole (e.g. with their `content`
    /// filled in), keyed by `id`. Defaults to doing nothing.
    async fn update_pages(&self, _pages: &[AttachmentChunkDocument]) -> Result<(), AppError> {
        Ok(())
    }

    /// Every distinct attachment key the index holds, for the full-reindex
    /// orphan sweep. Defaults to nothing, so nothing is ever swept.
    async fn list_indexed_attachment_keys(&self) -> Result<Vec<String>, AppError> {
        Ok(Vec::new())
    }
}

/// Searchable attributes in ranking precedence, mirroring the document index:
/// the preview and the identifying metadata outrank matches only in the body.
#[cfg(feature = "ssr")]
const SEARCHABLE_ATTRIBUTES: [&str; 4] =
    ["content_preview", "filename", "document_title", "content"];

/// Attributes a search returns: everything except the full page text.
#[cfg(feature = "ssr")]
const RETRIEVED_ATTRIBUTES: [&str; 8] = [
    "id",
    "attachment_key",
    "filename",
    "document_slug",
    "document_title",
    "page",
    "content_preview",
    "access_levels",
];

/// Length of the stored preview, in bytes.
#[cfg(feature = "ssr")]
const PREVIEW_LEN: usize = 200;

/// Truncate to at most `max_len` bytes, on a char boundary.
#[cfg(feature = "ssr")]
fn truncate_preview(text: &str, max_len: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max_len {
        return trimmed.to_string();
    }
    let boundary = (0..=max_len)
        .rev()
        .find(|&i| trimmed.is_char_boundary(i))
        .unwrap_or(0);
    trimmed[..boundary].to_string()
}

/// The preview stored for a page's text.
#[cfg(feature = "ssr")]
pub fn page_preview(text: &str) -> String {
    truncate_preview(text, PREVIEW_LEN)
}

/// Build the id for one page: stable across re-indexes of the same
/// attachment/page, distinct across pages, safe for use as a Meilisearch
/// primary key (alphanumeric/-/_ only).
pub fn page_id(attachment_key: &str, page: Option<u32>) -> String {
    format!(
        "{}_{}",
        crate::search::client::slug_to_id(attachment_key),
        page.unwrap_or(0)
    )
}

/// Meilisearch implementation of [`AttachmentSearchService`], targeting a
/// dedicated index (separate from the document index) on the same instance.
#[cfg(feature = "ssr")]
pub struct MeilisearchAttachmentService {
    client: meilisearch_sdk::client::Client,
    index_name: String,
}

#[cfg(feature = "ssr")]
impl MeilisearchAttachmentService {
    /// Create from the application's centralised search config (same
    /// Meilisearch instance/credentials as the document index, different
    /// index name — no separate connection config needed).
    ///
    /// Returns `Err` when `search.url` is empty or unset.
    pub fn from_app_config(search: &crate::config::SearchConfig) -> Result<Self, AppError> {
        if search.url.is_empty() {
            return Err(AppError::Internal("search.url is not configured".into()));
        }
        let api_key = if search.api_key.is_empty() {
            None
        } else {
            Some(search.api_key.as_str())
        };
        Self::new(&search.url, api_key)
    }

    pub fn new(
        url: impl Into<String>,
        api_key: Option<impl Into<String>>,
    ) -> Result<Self, AppError> {
        let client = meilisearch_sdk::client::Client::new(url, api_key)
            .map_err(|e| AppError::Internal(format!("Failed to create Meilisearch client: {e}")))?;

        Ok(Self {
            client,
            index_name: "attachment_chunks".to_string(),
        })
    }

    /// Use a separate index on the same Meilisearch instance.
    pub fn with_index_name(mut self, name: impl Into<String>) -> Self {
        self.index_name = name.into();
        self
    }

    /// Drop the whole index, if it exists.
    pub async fn delete_index(&self) -> Result<(), AppError> {
        delete_index(&self.client, self.index()).await
    }

    fn index(&self) -> meilisearch_sdk::indexes::Index {
        self.client.index(&self.index_name)
    }

    /// Meilisearch filter for the pages the caller can read, empty when
    /// unrestricted. `None` when the caller can read nothing.
    fn visibility_filter(allowed_levels: Option<&[String]>) -> Option<String> {
        match allowed_levels {
            None => Some(String::new()),
            Some([]) => None,
            Some(levels) => {
                let quoted: Vec<String> = levels.iter().map(|l| format!("\"{l}\"")).collect();
                Some(format!("access_levels IN [{}]", quoted.join(", ")))
            }
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl AttachmentSearchService for MeilisearchAttachmentService {
    async fn index_pages(
        &self,
        attachment_key: &str,
        filename: &str,
        document_slug: &str,
        document_title: &str,
        pages: &[AttachmentPage],
        access_levels: &[String],
    ) -> Result<(), AppError> {
        self.delete_attachment(attachment_key).await?;

        if pages.is_empty() {
            return Ok(());
        }

        let docs: Vec<AttachmentChunkDocument> = pages
            .iter()
            .filter(|p| !p.text.trim().is_empty())
            .map(|p| AttachmentChunkDocument {
                id: page_id(attachment_key, p.page_number),
                attachment_key: attachment_key.to_string(),
                filename: filename.to_string(),
                document_slug: document_slug.to_string(),
                document_title: document_title.to_string(),
                page: p.page_number,
                content_preview: page_preview(&p.text),
                content: Some(p.text.trim().to_string()),
                access_levels: access_levels.to_vec(),
            })
            .collect();

        if docs.is_empty() {
            return Ok(());
        }

        let task = self
            .index()
            .add_documents(&docs, Some("id"))
            .await
            .map_err(|e| AppError::Internal(format!("Meilisearch attachment index error: {e}")))?;

        // Tasks run in order per index, so this also covers the delete above.
        wait_for_task(
            &self.client,
            task,
            &format!("indexing attachment '{attachment_key}'"),
        )
        .await
    }

    async fn delete_attachment(&self, attachment_key: &str) -> Result<(), AppError> {
        use meilisearch_sdk::documents::DocumentDeletionQuery;

        let index = self.index();
        let filter = format!("attachment_key = \"{attachment_key}\"");
        let mut query = DocumentDeletionQuery::new(&index);
        query.with_filter(&filter);

        let task = index
            .delete_documents_with(&query)
            .await
            .map_err(|e| AppError::Internal(format!("Meilisearch attachment delete error: {e}")))?;
        match wait_for_task(
            &self.client,
            task,
            &format!("deleting attachment '{attachment_key}'"),
        )
        .await
        {
            // Nothing indexed yet: there is nothing to delete either.
            Err(e) if e.to_string().contains("index_not_found") => Ok(()),
            result => result,
        }
    }

    async fn update_reference(
        &self,
        attachment_key: &str,
        document_slug: &str,
        document_title: &str,
        access_levels: &[String],
    ) -> Result<(), AppError> {
        use meilisearch_sdk::documents::DocumentsQuery;

        const PAGE_SIZE: usize = 1000;

        #[derive(Deserialize)]
        struct IdOnly {
            id: String,
        }

        #[derive(Serialize)]
        struct PartialAcl<'a> {
            id: &'a str,
            document_slug: &'a str,
            document_title: &'a str,
            access_levels: &'a [String],
        }

        let index = self.index();
        let filter = format!("attachment_key = \"{attachment_key}\"");
        let mut offset = 0usize;

        loop {
            let mut query = DocumentsQuery::new(&index);
            query.with_filter(&filter);
            query.with_limit(PAGE_SIZE);
            query.with_offset(offset);
            query.with_fields(["id"]);

            let results: meilisearch_sdk::documents::DocumentsResults<IdOnly> =
                index.get_documents_with(&query).await.map_err(|e| {
                    AppError::Internal(format!("Meilisearch attachment ACL fetch error: {e}"))
                })?;

            if results.results.is_empty() {
                return Ok(());
            }

            let updates: Vec<PartialAcl> = results
                .results
                .iter()
                .map(|d| PartialAcl {
                    id: &d.id,
                    document_slug,
                    document_title,
                    access_levels,
                })
                .collect();

            // `add_or_update` merges by id (only the fields above are
            // overwritten, every other field is left untouched), unlike
            // `add_documents` which replaces the whole document.
            let task = self
                .index()
                .add_or_update(&updates, Some("id"))
                .await
                .map_err(|e| {
                    AppError::Internal(format!("Meilisearch attachment ACL update error: {e}"))
                })?;
            wait_for_task(
                &self.client,
                task,
                &format!("updating attachment '{attachment_key}'"),
            )
            .await?;

            if results.results.len() < PAGE_SIZE {
                return Ok(());
            }

            offset += results.results.len();
        }
    }

    async fn search(
        &self,
        query: &str,
        allowed_levels: Option<&[String]>,
    ) -> Result<Vec<AttachmentSearchHit>, AppError> {
        let Some(filter_str) = Self::visibility_filter(allowed_levels) else {
            return Ok(vec![]);
        };

        let index = self.index();
        let mut search_query = index.search();
        search_query
            .with_query(query)
            .with_limit(10)
            // Never the full page text; `content` only comes back cropped below.
            .with_attributes_to_retrieve(meilisearch_sdk::search::Selectors::Some(
                &RETRIEVED_ATTRIBUTES,
            ))
            .with_attributes_to_highlight(meilisearch_sdk::search::Selectors::Some(&[
                "document_title",
                "content_preview",
                "content",
            ]))
            .with_highlight_pre_tag(HIGHLIGHT_START)
            .with_highlight_post_tag(HIGHLIGHT_END)
            // A window around the first match rather than the opening words.
            .with_attributes_to_crop(meilisearch_sdk::search::Selectors::Some(&[
                ("content_preview", Some(SNIPPET_WORDS)),
                ("content", Some(SNIPPET_WORDS)),
            ]))
            .with_crop_marker("…");
        if !filter_str.is_empty() {
            search_query.with_filter(&filter_str);
        }

        let results: meilisearch_sdk::search::SearchResults<AttachmentChunkDocument> = search_query
            .execute()
            .await
            .map_err(|e| AppError::Internal(format!("Meilisearch attachment search error: {e}")))?;

        Ok(results
            .hits
            .into_iter()
            // Pages of an attachment no document links yet have nowhere to
            // point a hit at (and an empty ACL, so only admins would see them).
            .filter(|hit| !hit.result.document_slug.is_empty())
            .map(|hit| {
                let formatted = hit.formatted_result.as_ref();
                let (document_title, title_matches) = formatted_field(formatted, "document_title")
                    .unwrap_or_else(|| (hit.result.document_title.clone(), vec![]));
                let (content_preview, preview_matches) =
                    preview_or_body_snippet(formatted, &hit.result.content_preview);
                AttachmentSearchHit {
                    document_slug: hit.result.document_slug,
                    document_title,
                    attachment_key: hit.result.attachment_key,
                    filename: hit.result.filename,
                    page: hit.result.page,
                    content_preview,
                    title_matches,
                    preview_matches,
                }
            })
            .collect())
    }

    async fn discover(
        &self,
        query: &str,
        allowed_levels: Option<&[String]>,
    ) -> Result<Vec<(String, Option<u32>)>, AppError> {
        #[derive(Deserialize)]
        struct Page {
            attachment_key: String,
            page: Option<u32>,
        }

        let Some(filter) = Self::visibility_filter(allowed_levels) else {
            return Ok(vec![]);
        };
        let index = self.index();
        let mut search_query = index.search();
        search_query
            .with_query(query)
            .with_limit(20)
            .with_attributes_to_retrieve(meilisearch_sdk::search::Selectors::Some(&[
                "attachment_key",
                "page",
            ]))
            // Questions: drop the most common words first, not the last ones.
            .with_matching_strategy(meilisearch_sdk::search::MatchingStrategies::FREQUENCY);
        if !filter.is_empty() {
            search_query.with_filter(&filter);
        }

        let results: meilisearch_sdk::search::SearchResults<Page> = search_query
            .execute()
            .await
            .map_err(|e| AppError::Internal(format!("Meilisearch attachment search error: {e}")))?;
        Ok(results
            .hits
            .into_iter()
            .map(|hit| (hit.result.attachment_key, hit.result.page))
            .collect())
    }

    async fn configure_index(&self) -> Result<(), AppError> {
        let settings = meilisearch_sdk::settings::Settings::new()
            .with_filterable_attributes(["attachment_key", "access_levels"])
            .with_searchable_attributes(SEARCHABLE_ATTRIBUTES);
        apply_settings(&self.client, &self.index(), &settings).await
    }

    async fn pages_without_text(
        &self,
        attachment_key: &str,
    ) -> Result<Vec<AttachmentChunkDocument>, AppError> {
        use crate::search::client::{is_index_not_found, LIST_PAGE_SIZE};
        use meilisearch_sdk::documents::{DocumentsQuery, DocumentsResults};

        // `content` cannot be filtered on, so every page is read with it.
        let index = self.index();
        let filter = format!(
            "attachment_key = {}",
            serde_json::to_string(attachment_key).map_err(|e| AppError::Internal(e.to_string()))?
        );
        let mut missing = Vec::new();
        let mut offset = 0;
        loop {
            let mut query = DocumentsQuery::new(&index);
            query
                .with_filter(&filter)
                .with_limit(LIST_PAGE_SIZE)
                .with_offset(offset);
            let page: DocumentsResults<AttachmentChunkDocument> =
                match index.get_documents_with(&query).await {
                    Ok(page) => page,
                    Err(e) if is_index_not_found(&e) => break,
                    Err(e) => {
                        return Err(AppError::Internal(format!(
                            "Meilisearch attachment page fetch error: {e}"
                        )))
                    }
                };
            let fetched = page.results.len();
            offset += fetched;
            missing.extend(page.results.into_iter().filter(|p| p.content.is_none()));
            if fetched < LIST_PAGE_SIZE {
                break;
            }
        }
        Ok(missing)
    }

    async fn update_pages(&self, pages: &[AttachmentChunkDocument]) -> Result<(), AppError> {
        let Some(first) = pages.first() else {
            return Ok(());
        };
        let task = self
            .index()
            .add_or_update(pages, Some("id"))
            .await
            .map_err(|e| {
                AppError::Internal(format!("Meilisearch attachment page update error: {e}"))
            })?;
        wait_for_task(
            &self.client,
            task,
            &format!("updating pages of attachment '{}'", first.attachment_key),
        )
        .await
    }

    async fn list_indexed_attachment_keys(&self) -> Result<Vec<String>, AppError> {
        use crate::search::client::{is_index_not_found, LIST_PAGE_SIZE};
        use meilisearch_sdk::documents::{DocumentsQuery, DocumentsResults};

        #[derive(Deserialize)]
        struct KeyOnly {
            attachment_key: String,
        }

        let index = self.index();
        let mut keys = std::collections::BTreeSet::new();
        let mut offset = 0;
        loop {
            let mut query = DocumentsQuery::new(&index);
            query
                .with_fields(["attachment_key"])
                .with_limit(LIST_PAGE_SIZE)
                .with_offset(offset);
            let page: DocumentsResults<KeyOnly> = match index.get_documents_with(&query).await {
                Ok(page) => page,
                Err(e) if is_index_not_found(&e) => break,
                Err(e) => {
                    return Err(AppError::Internal(format!(
                        "Meilisearch attachment list error: {e}"
                    )))
                }
            };
            let fetched = page.results.len();
            offset += fetched;
            keys.extend(page.results.into_iter().map(|d| d.attachment_key));
            if fetched < LIST_PAGE_SIZE {
                break;
            }
        }
        Ok(keys.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "ssr")]
    fn truncate_preview_keeps_short_text_as_is() {
        assert_eq!(truncate_preview("  hello world  ", 200), "hello world");
    }

    #[test]
    #[cfg(feature = "ssr")]
    fn truncate_preview_cuts_long_text_on_char_boundary() {
        let text = "a".repeat(250);
        let truncated = truncate_preview(&text, 200);
        assert_eq!(truncated.len(), 200);
    }

    #[test]
    fn page_id_differs_per_page_and_matches_across_calls() {
        let a = page_id("pdfs/a.pdf", Some(3));
        let b = page_id("pdfs/a.pdf", Some(4));
        assert_ne!(a, b);
        assert_eq!(a, page_id("pdfs/a.pdf", Some(3)));
    }

    #[test]
    fn page_id_defaults_non_paginated_to_zero() {
        assert!(page_id("files/readme.txt", None).ends_with("_0"));
    }
}
