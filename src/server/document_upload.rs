use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::auth::models::{AuthenticatedUser, UserContext};
#[cfg(feature = "ssr")]
use crate::db::models::{Asset, Document};
#[cfg(feature = "ssr")]
use crate::db::usage_models::UsageKey;
#[cfg(feature = "ssr")]
use crate::editor::access::{check_levels, StoredPage};
#[cfg(feature = "ssr")]
use crate::error::AppError;

/// Number of leading PDF pages read to generate a summary. Enough to convey the
/// document's topic without feeding the whole file to the LLM.
#[cfg(feature = "ssr")]
const SUMMARY_PREVIEW_PAGES: usize = 3;

#[cfg(feature = "ssr")]
pub(crate) const PDF_DENIED: &str = "You can't use this PDF";

/// Who may use the upload form: a Super Admin (`None`), or a global Content
/// Manager within the levels they read, as in the page editor.
#[cfg(feature = "ssr")]
pub(crate) async fn upload_reader(
    state: &AppState,
    user: &AuthenticatedUser,
) -> Result<Option<UserContext>, AppError> {
    let reader = crate::editor::access::editor_reader(state, user).await?;
    if !state.features.document_upload {
        return Err(AppError::BadRequest("Document upload is disabled".into()));
    }
    Ok(reader)
}

/// The asset behind `key`, if the caller may summarize or link it.
#[cfg(feature = "ssr")]
pub(crate) async fn usable_asset(
    state: &AppState,
    reader: Option<&UserContext>,
    key: &str,
) -> Result<Asset, AppError> {
    let asset = state
        .asset_repo
        .find_by_key(key)
        .await?
        .ok_or_else(|| AppError::NotFound("Asset not found".into()))?;
    let Some(reader) = reader else {
        return Ok(asset);
    };
    let mut pages = Vec::with_capacity(asset.referenced_by.len());
    for reference in &asset.referenced_by {
        pages.push(state.document_repo.find_by_slug(&reference.slug).await?);
    }
    let pages: Vec<_> = pages.iter().map(|page| page.as_ref().map(stored)).collect();
    match asset_usable(reader, &asset.uploaded_by, &pages) {
        true => Ok(asset),
        false => Err(AppError::Forbidden(PDF_DENIED.into())),
    }
}

/// A Content Manager may use a file they uploaded that no page links yet, or
/// one whose pages they can all read. Anything else could expose a file to
/// readers its pages keep it from.
#[cfg(feature = "ssr")]
fn asset_usable(reader: &UserContext, uploaded_by: &str, pages: &[Option<StoredPage<'_>>]) -> bool {
    if pages.is_empty() {
        return uploaded_by == reader.user.email;
    }
    pages
        .iter()
        .all(|page| page.is_some_and(|page| check_levels(reader, Some(page), None).is_ok()))
}

#[cfg(feature = "ssr")]
fn stored(doc: &Document) -> StoredPage<'_> {
    StoredPage {
        level: &doc.access_level,
        draft: doc.is_draft,
    }
}

#[cfg(feature = "ssr")]
fn upload_error(error: AppError) -> ServerFnError {
    match error {
        AppError::BadRequest(message) => crate::server::bad_request(message),
        AppError::Forbidden(message) | AppError::NotFound(message) => ServerFnError::new(message),
        other => ServerFnError::new(other.to_string()),
    }
}

/// Generate an AI summary from the first pages of an already-uploaded PDF asset.
///
/// `asset_key` is the logical asset key returned by the upload endpoint. The
/// PDF's leading pages are extracted (native text only — fast, no VLM) and sent
/// to the chat LLM for a short description. Requires a Super Admin or Content
/// Manager allowed to use the PDF, the `document_upload` feature, and RAG (for
/// the chat LLM).
#[server(GenerateDocumentSummary, "/api")]
pub async fn generate_document_summary(asset_key: String) -> Result<String, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = crate::server::require_any_user(&state).await?;

    async {
        let reader = upload_reader(&state, &user).await?;
        let chat = state
            .chat_service
            .as_ref()
            .ok_or_else(|| AppError::BadRequest("AI summary requires RAG to be enabled".into()))?;
        let asset = usable_asset(&state, reader.as_ref(), &asset_key).await?;
        if !asset.content_type.starts_with("application/pdf") {
            return Err(AppError::BadRequest(
                "Summary generation supports PDF files only".into(),
            ));
        }

        let bytes = state
            .storage_client
            .get_object(&asset.s3_key)
            .await?
            .ok_or_else(|| AppError::NotFound("Asset content not found in storage".into()))?;
        let preview =
            crate::rag::extraction::extract_preview(&bytes, SUMMARY_PREVIEW_PAGES).await?;
        if preview.trim().is_empty() {
            return Err(AppError::BadRequest(
                "Couldn't extract any text from the first pages of this PDF".into(),
            ));
        }

        chat.summarize(&UsageKey::User(user.user_id.clone()), None, &preview)
            .await
    }
    .await
    .map_err(upload_error)
}

/// Fields submitted by the admin document-upload form.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentUploadForm {
    /// Existing document slug when editing; `None` to create a new document
    /// (the slug is then derived from the title and must not already exist).
    pub slug: Option<String>,
    pub title: String,
    /// Short description shown on the document page and used as its summary.
    pub summary: String,
    pub access_level: String,
    /// Key of the already-uploaded PDF asset the document links to.
    pub asset_key: String,
    /// Optional parent slug for tree placement.
    pub parent_slug: Option<String>,
    /// Sort order among siblings.
    pub order: u32,
}

/// Create or update a document from an uploaded PDF: build a markdown page
/// (description + download link) and run it through the ingest pipeline, which
/// indexes it for search and RAG and links the PDF so its chunks inherit the
/// document's access level.
///
/// Requires a Super Admin, or a global Content Manager within the levels they
/// read, and the `document_upload` feature. When `form.slug` is `None` the slug
/// is derived from the title and must be free; when set, that document is
/// updated. Every save is audited as `documents.edit`.
#[server(SaveDocumentWithAttachment, "/api")]
pub async fn save_document_with_attachment(
    form: DocumentUploadForm,
) -> Result<String, ServerFnError> {
    use crate::auth::authorization::Permission;
    use crate::editor::access::{outcome, ContentAudit};

    let state = expect_context::<AppState>();
    let user = crate::server::require_any_user(&state).await?;
    let mut audit = ContentAudit::new(&state, &user.user_id, Permission::DocumentsEdit);
    let result = save_upload(&state, &user, &mut audit, form).await;
    audit.finish(outcome(&result)).await;
    result.map_err(upload_error)
}

#[cfg(feature = "ssr")]
async fn save_upload(
    state: &AppState,
    user: &AuthenticatedUser,
    audit: &mut crate::editor::access::ContentAudit<'_>,
    form: DocumentUploadForm,
) -> Result<String, AppError> {
    use crate::db::audit_repository::ContentOperation;

    let reader = upload_reader(state, user).await?;

    let title = form.title.trim();
    if title.is_empty() {
        return Err(AppError::BadRequest("Title is required".into()));
    }
    if form.access_level.trim().is_empty() {
        return Err(AppError::BadRequest("Access level is required".into()));
    }

    let is_edit = form.slug.is_some();
    // The asset the document currently links to, captured before the edit so a
    // replaced PDF can be cleaned up afterwards.
    let mut old_asset_key: Option<String> = None;
    let (slug, existing) = match form.slug {
        Some(s) => {
            let existing = state
                .document_repo
                .find_by_slug(&s)
                .await?
                .filter(|d| !d.is_archived)
                .ok_or_else(|| AppError::BadRequest(format!("No document at '{s}' to edit")))?;
            let old_content = state
                .storage_client
                .get_object(&existing.s3_key)
                .await?
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default();
            old_asset_key = crate::rendering::links::extract_asset_keys(&old_content)
                .into_iter()
                .next();
            (s, Some(existing))
        }
        None => {
            let title_slug = slugify(title);
            if title_slug.is_empty() {
                return Err(AppError::BadRequest(
                    "Title must contain at least one alphanumeric character".into(),
                ));
            }
            let parent_slug =
                crate::api::ingest::normalize_parent_slug(form.parent_slug.as_deref())?;
            let slug = match parent_slug {
                Some(parent) => format!("{parent}/{title_slug}"),
                None => title_slug,
            };
            let existing = state.document_repo.find_by_slug(&slug).await?;
            if existing.as_ref().is_some_and(|d| !d.is_archived) {
                return Err(AppError::BadRequest(format!(
                    "A document already exists at '{slug}'"
                )));
            }
            // An archived page at this slug keeps its level rules.
            (slug, existing)
        }
    };

    let operation = match is_edit {
        true => ContentOperation::Update,
        false => ContentOperation::Create,
    };
    audit.target(Some(operation), &slug, &form.access_level);
    if let Some(reader) = &reader {
        check_levels(
            reader,
            existing.as_ref().map(stored),
            Some(&form.access_level),
        )?;
    }
    let asset = usable_asset(state, reader.as_ref(), &form.asset_key).await?;
    if !asset.content_type.starts_with("application/pdf") {
        return Err(AppError::BadRequest(
            "Only PDF attachments are supported".into(),
        ));
    }
    audit.request().await?;

    let content = build_stub_markdown(&form.summary, &form.asset_key);

    let request = crate::db::models::IngestRequest {
        provenance: None,
        service_token: String::new(),
        slug: slug.clone(),
        title: title.to_string(),
        summary: Some(form.summary.trim().to_string()).filter(|s| !s.is_empty()),
        content,
        access_level: form.access_level,
        is_draft: false,
        service_owner: "document-upload".to_string(),
        tags: vec![],
        parent_slug: form.parent_slug.filter(|s| !s.trim().is_empty()),
        order: form.order,
        is_hidden: false,
        // The stub body is just the summary + PDF link; the PDF itself is
        // indexed as an attachment, so keep the stub out of RAG (it stays in
        // Meilisearch, so the page remains discoverable by keyword search).
        skip_rag: true,
        source_path: format!("document-upload/{slug}.md"),
        source_id: "document-upload".to_string(),
        release: None,
    };

    let ctx = crate::api::ingest::IngestContext {
        repo: state.document_repo.as_ref(),
        asset_repo: state.asset_repo.as_ref(),
        storage: state.storage_client.as_ref(),
        search: state.search_service.as_deref(),
        access_level_repo: state.access_level_repo.as_ref(),
        service_token_repo: state.service_token_repo.as_ref(),
        revision_repo: state.document_revision_repo.as_ref(),
        revision_keep_last: state.revision_keep_last,
        release_repo: state.release_repo.as_ref(),
        rag: state.rag_service.as_deref(),
        legacy_token: state.service_token.as_deref(),
    };

    // The caller's rights were checked above, so no service token is involved.
    let outcome = crate::api::ingest::process_authorized_ingest(
        &ctx,
        request,
        "document-upload",
        &["*".to_string()],
    )
    .await?;

    // Index the linked PDF into RAG now that the document (and its access level)
    // exists — the upload endpoint no longer does this, so extraction/embedding
    // does not compete with AI summary generation for LLM quota. Only enqueue
    // when the PDF is new or was replaced during an edit; an unchanged PDF is
    // already indexed and must not be re-embedded on every save.
    if outcome.response.changed && old_asset_key.as_deref() != Some(form.asset_key.as_str()) {
        if let Some(queue) = &state.attachment_queue {
            queue.enqueue(&form.asset_key);
        }
    }

    // Spawn background task to recompute RAG access levels for referenced assets.
    // Using tokio::spawn avoids blocking the Leptos server function response while
    // Qdrant updates chunk payloads (can take >30s for large PDFs, which would
    // trigger a GCP Load Balancer timeout).
    if !outcome.assets_to_recompute.is_empty() {
        if let Some(rag) = state.rag_service.clone() {
            let asset_repo = state.asset_repo.clone();
            let doc_repo = state.document_repo.clone();
            let storage = state.storage_client.clone();
            let attachment_search = state.attachment_search_service.clone();
            let keys = outcome.assets_to_recompute;
            tokio::spawn(async move {
                crate::rag::attachment_extraction::recompute_access_levels(
                    rag.as_ref(),
                    asset_repo.as_ref(),
                    doc_repo.as_ref(),
                    storage.as_ref(),
                    attachment_search.as_deref(),
                    &keys,
                )
                .await;
            });
        }
    }

    // On edit, the access level may have changed while the linked asset stayed
    // the same. process_ingest only recomputes attachment ACLs when the
    // *reference set* changes, so explicitly recompute here to propagate an
    // access-level change to the (already-indexed) PDF's chunks. Spawn as a
    // background task for the same GCP LB timeout reason as above.
    if is_edit {
        if let Some(rag) = state.rag_service.clone() {
            let asset_repo = state.asset_repo.clone();
            let doc_repo = state.document_repo.clone();
            let storage = state.storage_client.clone();
            let attachment_search = state.attachment_search_service.clone();
            let key = form.asset_key.clone();
            tokio::spawn(async move {
                crate::rag::attachment_extraction::recompute_access_levels(
                    rag.as_ref(),
                    asset_repo.as_ref(),
                    doc_repo.as_ref(),
                    storage.as_ref(),
                    attachment_search.as_deref(),
                    std::slice::from_ref(&key),
                )
                .await;
            });
        }
    }

    // A PDF replaced during this edit is cleaned up by the recompute_access_levels
    // call further up (the `assets_to_recompute` block): process_ingest already
    // unlinked this document from the old asset and included it there, so once
    // nothing else references it, that call deletes its S3 object, MongoDB
    // record, and RAG chunks (see src/rag/attachment_extraction.rs).

    metrics::counter!("lekton_document_uploads_total").increment(1);

    Ok(slug)
}

/// Prefill data for editing a document created through the upload form.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentEditData {
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub access_level: String,
    pub asset_key: String,
    pub parent_slug: Option<String>,
    pub order: u32,
}

/// Load a document's fields to prefill the upload form for editing. The linked
/// PDF asset key is recovered from the document's markdown body.
///
/// Requires a Super Admin, or a global Content Manager who can read the
/// document, and the `document_upload` feature.
#[server(GetDocumentForEdit, "/api")]
pub async fn get_document_for_edit(slug: String) -> Result<DocumentEditData, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = crate::server::require_any_user(&state).await?;

    async {
        let reader = upload_reader(&state, &user).await?;
        let doc = state
            .document_repo
            .find_by_slug(&slug)
            .await?
            .filter(|d| !d.is_archived)
            .ok_or_else(|| AppError::NotFound("Document not found".into()))?;
        if let Some(reader) = &reader {
            check_levels(reader, Some(stored(&doc)), None)?;
        }

        let content = state
            .storage_client
            .get_object(&doc.s3_key)
            .await?
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let asset_key = crate::rendering::links::extract_asset_keys(&content)
            .into_iter()
            .next()
            .unwrap_or_default();

        Ok(DocumentEditData {
            slug: doc.slug,
            title: doc.title,
            summary: doc.summary.unwrap_or_default(),
            access_level: doc.access_level,
            asset_key,
            parent_slug: doc.parent_slug,
            order: doc.order,
        })
    }
    .await
    .map_err(upload_error)
}

/// Archive an upload document: sets `is_archived`, removes it from Meilisearch
/// and RAG, and unlinks the PDF it referenced (so the attachment's access
/// levels are recomputed once nothing references it, mirroring sync's
/// archive-missing behavior at `src/api/sync.rs`). The underlying PDF asset
/// and content are not deleted, only unreferenced.
///
/// Requires a Super Admin, or a global Content Manager who can read the
/// document, and the `document_upload` feature. Audited as `documents.archive`.
#[server(ArchiveDocument, "/api")]
pub async fn archive_document(slug: String) -> Result<(), ServerFnError> {
    use crate::auth::authorization::Permission;
    use crate::editor::access::{content_reader, outcome, ContentAudit};

    let state = expect_context::<AppState>();
    let user = crate::server::require_any_user(&state).await?;
    let mut audit = ContentAudit::new(&state, &user.user_id, Permission::DocumentsArchive);

    let result = async {
        let reader = content_reader(&state, &user, Permission::DocumentsArchive).await?;
        if !state.features.document_upload {
            return Err(AppError::BadRequest("Document upload is disabled".into()));
        }
        let doc = state
            .document_repo
            .find_by_slug(&slug)
            .await?
            .filter(|d| !d.is_archived)
            .ok_or_else(|| AppError::NotFound("Document not found".into()))?;
        audit.target(None, &slug, &doc.access_level);
        if let Some(reader) = &reader {
            check_levels(reader, Some(stored(&doc)), None)?;
        }
        if doc.service_owner != "document-upload" {
            return Err(AppError::BadRequest(
                "Only documents created via upload can be archived here".into(),
            ));
        }
        audit.request().await?;

        state.document_repo.set_archived(&slug, None, true).await
    }
    .await;
    audit.finish(outcome(&result)).await;
    result.map_err(upload_error)?;

    if let Some(search_svc) = &state.search_service {
        if let Err(e) = search_svc.delete_document(&slug).await {
            tracing::warn!("Failed to deindex archived document '{slug}' from search: {e}");
        }
    }

    if let Some(rag_svc) = &state.rag_service {
        if let Err(e) = rag_svc.delete_document(&slug).await {
            tracing::warn!("Failed to remove archived document '{slug}' from RAG: {e}");
        }

        match state.asset_repo.set_references(&slug, &[]).await {
            Ok(affected) if !affected.is_empty() => {
                crate::rag::attachment_extraction::recompute_access_levels(
                    rag_svc.as_ref(),
                    state.asset_repo.as_ref(),
                    state.document_repo.as_ref(),
                    state.storage_client.as_ref(),
                    state.attachment_search_service.as_deref(),
                    &affected,
                )
                .await;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("Failed to update asset references for archived '{slug}': {e}")
            }
        }
    }

    Ok(())
}

/// Build the markdown body for an uploaded document: the description followed by
/// a download link to the asset. The link target is `/api/v1/assets/{key}` so
/// the ingest pipeline records the document as referencing the asset.
#[cfg(feature = "ssr")]
fn build_stub_markdown(summary: &str, asset_key: &str) -> String {
    let summary = summary.trim();
    let link = format!("[Download (PDF)](/api/v1/assets/{asset_key})");
    if summary.is_empty() {
        link
    } else {
        format!("{summary}\n\n{link}\n")
    }
}

/// Derive a URL-safe slug from a title: lowercase, alphanumerics kept, runs of
/// other characters collapsed to single hyphens, trimmed of leading/trailing
/// hyphens.
#[cfg(feature = "ssr")]
fn slugify(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_hyphen = false;
    for c in title.chars() {
        if c.is_alphanumeric() {
            for lower in c.to_lowercase() {
                slug.push(lower);
            }
            prev_hyphen = false;
        } else if !prev_hyphen && !slug.is_empty() {
            slug.push('-');
            prev_hyphen = true;
        }
    }
    slug.trim_end_matches('-').to_string()
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn content_managers_use_their_unlinked_pdfs_or_ones_whose_pages_they_read() {
        let reader = UserContext {
            user: AuthenticatedUser {
                user_id: "cm".into(),
                email: "cm@test".into(),
                name: None,
                is_admin: false,
            },
            effective_access_levels: vec!["internal".into()],
            budget_plan: None,
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
        };
        let page = |level| {
            Some(StoredPage {
                level,
                draft: false,
            })
        };
        assert!(asset_usable(&reader, "cm@test", &[]));
        assert!(!asset_usable(&reader, "admin@test", &[]));
        assert!(asset_usable(&reader, "admin@test", &[page("internal")]));
        assert!(!asset_usable(
            &reader,
            "cm@test",
            &[page("internal"), page("architect")]
        ));
        // A link from a page that no longer exists proves nothing.
        assert!(!asset_usable(&reader, "cm@test", &[None]));
    }

    #[test]
    fn slugify_normalizes_titles() {
        assert_eq!(slugify("Hello World"), "hello-world");
        assert_eq!(slugify("  Ferie & Permessi 2026!  "), "ferie-permessi-2026");
        assert_eq!(slugify("Già pronto"), "già-pronto");
        assert_eq!(slugify("---"), "");
    }

    #[test]
    fn stub_markdown_embeds_asset_link() {
        let md = build_stub_markdown("A summary.", "editor/123_doc.pdf");
        assert!(md.contains("A summary."));
        assert!(md.contains("(/api/v1/assets/editor/123_doc.pdf)"));
        // The link must be discoverable as an asset reference by the ingest pipeline.
        let keys = crate::rendering::links::extract_asset_keys(&md);
        assert_eq!(keys, vec!["editor/123_doc.pdf".to_string()]);
    }

    #[test]
    fn stub_markdown_without_summary_is_just_the_link() {
        let md = build_stub_markdown("   ", "editor/1_a.pdf");
        assert_eq!(md, "[Download (PDF)](/api/v1/assets/editor/1_a.pdf)");
    }
}
