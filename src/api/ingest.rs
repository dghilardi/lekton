#[cfg(feature = "ssr")]
use crate::db::models::{IngestRequest, IngestResponse};
#[cfg(feature = "ssr")]
use crate::error::AppError;

#[cfg(feature = "ssr")]
use crate::db::access_level_repository::AccessLevelRepository;
#[cfg(feature = "ssr")]
use crate::db::asset_repository::AssetRepository;
#[cfg(feature = "ssr")]
use crate::db::document_revision_repository::DocumentRevisionRepository;
#[cfg(feature = "ssr")]
use crate::db::models::{Document, DocumentReference};
#[cfg(feature = "ssr")]
use crate::db::provenance::{
    DocumentProvenance, ProvenanceFingerprint, ProvenanceKey, ProvenanceUpdate,
};
#[cfg(feature = "ssr")]
use crate::db::repository::DocumentRepository;
#[cfg(feature = "ssr")]
use crate::db::service_token_repository::ServiceTokenRepository;
#[cfg(feature = "ssr")]
use crate::rag::service::RagService;
#[cfg(feature = "ssr")]
use crate::rendering::links::{extract_asset_keys, extract_internal_links};
#[cfg(feature = "ssr")]
use crate::search::attachment_search::AttachmentSearchService;
#[cfg(feature = "ssr")]
use crate::search::client::SearchService;
#[cfg(feature = "ssr")]
use crate::storage::client::StorageClient;
#[cfg(feature = "ssr")]
use chrono::Utc;
#[cfg(feature = "ssr")]
use std::sync::Arc;

#[cfg(feature = "ssr")]
pub const SUMMARY_RECOMMENDED_MIN_CHARS: usize = 50;
#[cfg(feature = "ssr")]
pub const SUMMARY_RECOMMENDED_MAX_CHARS: usize = 200;

/// Bundles the service references needed by [`process_ingest`].
#[cfg(feature = "ssr")]
pub struct IngestContext<'a> {
    pub repo: &'a dyn DocumentRepository,
    pub asset_repo: &'a dyn AssetRepository,
    pub storage: &'a dyn StorageClient,
    pub search: Option<&'a dyn SearchService>,
    pub access_level_repo: &'a dyn AccessLevelRepository,
    pub service_token_repo: &'a dyn ServiceTokenRepository,
    pub revision_repo: &'a dyn DocumentRevisionRepository,
    pub revision_keep_last: usize,
    /// Release catalogue, consulted to decide whether the document being
    /// ingested lands in the release currently aliased `latest`.
    pub release_repo: &'a dyn crate::db::release_repository::ReleaseRepository,
    pub rag: Option<&'a dyn RagService>,
    /// The legacy global token from the `SERVICE_TOKEN` env var (if set).
    pub legacy_token: Option<&'a str>,
}

/// Outcome returned by [`process_ingest`].
///
/// The caller decides whether to recompute RAG access levels synchronously or
/// via a background task, depending on the timeout constraints of the caller
/// (e.g. HTTP vs. a Leptos server function inside the app process).
#[cfg(feature = "ssr")]
#[derive(Debug)]
pub struct ProcessIngestOutcome {
    pub response: IngestResponse,
    /// Asset keys whose RAG access levels need recomputing. May be empty when
    /// the document references no assets or RAG is disabled.
    pub assets_to_recompute: Vec<String>,
}

#[cfg(feature = "ssr")]
pub(crate) fn spawn_attachment_acl_recompute(
    rag: Option<Arc<dyn RagService>>,
    asset_repo: Arc<dyn AssetRepository>,
    document_repo: Arc<dyn DocumentRepository>,
    storage: Arc<dyn StorageClient>,
    attachment_search: Option<Arc<dyn AttachmentSearchService>>,
    keys: Vec<String>,
) {
    if keys.is_empty() {
        return;
    }
    let Some(rag) = rag else {
        return;
    };

    tokio::spawn(async move {
        crate::rag::attachment_extraction::recompute_access_levels(
            rag.as_ref(),
            asset_repo.as_ref(),
            document_repo.as_ref(),
            storage.as_ref(),
            attachment_search.as_deref(),
            &keys,
        )
        .await;
    });
}

/// Core ingestion logic — separated from the HTTP layer for testability.
///
/// Validates the request, uploads content to S3, upserts metadata in MongoDB,
/// and optionally indexes the document in Meilisearch.
///
/// Access-level recomputation for referenced assets is NOT performed here;
/// instead the list of keys to recompute is returned in [`ProcessIngestOutcome`]
/// so the caller can choose sync vs. async execution.
#[cfg(feature = "ssr")]
pub async fn process_ingest(
    ctx: &IngestContext<'_>,
    request: IngestRequest,
) -> Result<ProcessIngestOutcome, AppError> {
    let token =
        validate_token(ctx, &request.service_token, &request.slug, &request.content).await?;
    process_authorized_ingest(ctx, request, &token.name, &token.scopes).await
}

/// Called only after the queue has authenticated and authorized the upload.
/// `scopes` are the authorizing token's, which also bound the document a
/// rename may take over.
#[cfg(feature = "ssr")]
pub(crate) async fn process_authorized_ingest(
    ctx: &IngestContext<'_>,
    mut request: IngestRequest,
    actor: &str,
    scopes: &[String],
) -> Result<ProcessIngestOutcome, AppError> {
    // 2. Validate the slug
    let normalized_slug = normalize_document_slug(&request.slug);
    let sent_slug = std::mem::replace(&mut request.slug, normalized_slug);
    if request.slug.is_empty() {
        return Err(AppError::BadRequest("Slug cannot be empty".into()));
    }
    if request.slug.contains("..") {
        return Err(AppError::BadRequest("Slug must not contain '..'".into()));
    }
    if request.slug.starts_with('/') {
        return Err(AppError::BadRequest("Slug must not start with '/'".into()));
    }
    let mut normalized_parent_slug = normalize_parent_slug(request.parent_slug.as_deref())?;
    if normalized_parent_slug.as_deref() == Some(request.slug.as_str()) {
        if request.parent_slug.as_deref().map(str::trim) == Some(sent_slug.trim()) {
            return Err(AppError::BadRequest(
                "Parent slug must not equal document slug".into(),
            ));
        }
        // Older lekton-sync releases sent a prefixed root index as
        // `prefix/` with the prefix as its parent; once normalized the page
        // is the prefix itself, so it hangs off the prefix's parent.
        normalized_parent_slug = request
            .slug
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_string());
    }
    let summary = normalize_summary(request.summary.as_deref());
    warn_about_summary(&request.slug, summary.as_deref());

    // 3. Validate the access_level name exists in the registry.
    if request.access_level.trim().is_empty() {
        return Err(AppError::BadRequest("Access level cannot be empty".into()));
    }
    // Normalise to lowercase so "Public" and "public" are the same.
    let access_level = request.access_level.to_lowercase();
    if !ctx.access_level_repo.exists(&access_level).await? {
        return Err(AppError::BadRequest(format!(
            "Unknown access level: '{access_level}'"
        )));
    }

    // 4. Compute content hash (used for S3 upload decision)
    let new_hash = format!(
        "sha256:{}",
        crate::auth::token_service::TokenService::hash_token(&request.content)
    );

    request.validate_provenance()?;
    let provenance_key = ProvenanceKey {
        source_id: request.source_id.clone(),
        source_path: request.source_path.clone(),
        release: request.release.clone(),
    };

    // Compute metadata hash (sent by CLI alongside content_hash; stored separately
    // so that metadata-only changes can be detected during sync without requiring
    // a full content re-upload).
    let new_metadata_hash = compute_metadata_hash(MetadataHashInput {
        title: &request.title,
        summary: summary.as_deref(),
        access_level: &access_level,
        service_owner: &request.service_owner,
        tags: &request.tags,
        parent_slug: normalized_parent_slug.as_deref(),
        order: request.order,
        is_hidden: request.is_hidden,
    });

    // 5. Extract internal links from content
    let links_out = extract_internal_links(&request.content);

    // 6. Get old document to diff backlinks and detect changes.
    //    If the slug is new or archived, check for an in-place rename via source_path:
    //    a doc with the same source_path + source_id but a different slug was renamed.
    //    Scoped to the release being written: `create_or_update` upserts on
    //    (slug, release), so the existence check has to match the same key or a
    //    new release would be mistaken for an update of an older one.
    let same_slug = ctx.repo.find_all_by_slug(&request.slug).await?;
    // A slug belongs to one source across all its releases. Checked before the
    // rename below writes anything.
    if let Some(owner) = same_slug
        .iter()
        .filter(|d| !d.is_archived)
        .filter_map(|d| d.source_id.as_deref())
        .find(|owner| *owner != request.source_id)
    {
        return Err(AppError::Forbidden(format!(
            "Document '{}' belongs to source '{owner}' and cannot be overwritten by source '{}'",
            request.slug, request.source_id
        )));
    }
    let by_slug = same_slug
        .into_iter()
        .find(|d| d.release.as_deref() == request.release.as_deref());
    let (old_doc, old_s3_key_before_rename, renamed_from) = if by_slug
        .as_ref()
        .map(|d| d.is_archived)
        .unwrap_or(true)
    {
        let by_source = ctx
            .repo
            .find_by_source_path_and_release(
                &request.source_id,
                &request.source_path,
                request.release.as_deref(),
            )
            .await?;
        if let Some(found) = by_source {
            if found.slug != request.slug && !found.is_archived {
                // The source is only named by the caller, who was authorized for
                // the new slug alone: renaming must not pull in another team's page.
                if !crate::api::sync::scope_matches_any(&found.slug, scopes) {
                    return Err(AppError::Forbidden(
                        "Token does not have access to the document already published from this source path".into(),
                    ));
                }
                ctx.repo
                    .rename_slug_in_release(&found.slug, &request.slug, request.release.as_deref())
                    .await?;
                let old_key = found.s3_key.clone();
                let old_slug = found.slug.clone();
                let renamed = Document {
                    slug: request.slug.clone(),
                    ..found
                };
                (Some(renamed), Some(old_key), Some(old_slug))
            } else {
                (by_slug, None, None)
            }
        } else {
            (by_slug, None, None)
        }
    } else {
        (by_slug, None, None)
    };

    let (old_links, old_backlinks, old_hash) = match &old_doc {
        Some(d) => (
            d.links_out.clone(),
            d.backlinks.clone(),
            d.content_hash.clone(),
        ),
        None => (vec![], vec![], None),
    };

    let source_path_changed = old_doc
        .as_ref()
        .is_none_or(|d| d.source_path.as_deref() != Some(&request.source_path));

    let source_id_changed = old_doc
        .as_ref()
        .is_none_or(|d| d.source_id.as_deref() != Some(&request.source_id));

    let content_changed = old_hash.as_deref() != Some(&new_hash);

    // A document whose previous ingest failed to index is re-processed even when
    // nothing else changed, so the retry re-runs indexing and clears the flag.
    let old_doc_needs_reindex = old_doc.as_ref().is_some_and(|d| d.needs_reindex);

    // The request is authoritative: use its values directly.
    // This allows clearing is_hidden, order=0, and parent_slug=None via the sync path.
    let effective_parent_slug = normalized_parent_slug;
    let effective_order = request.order;
    let effective_is_hidden = request.is_hidden;

    // Check if metadata changed (compared to existing doc)
    let metadata_changed = old_doc.as_ref().is_none_or(|d| {
        d.title != request.title
            || d.summary != summary
            || d.access_level != access_level
            || d.is_draft != request.is_draft
            || d.service_owner != request.service_owner
            || d.tags != request.tags
            || d.parent_slug != effective_parent_slug
            || d.order != effective_order
            || d.is_hidden != effective_is_hidden
            || d.links_out != links_out
            // Uploading an archived document publishes it again.
            || d.is_archived
    });

    // 7. Build the S3 key. An unchanged body is not uploaded again, so it stays
    //    where it is: once the page was renamed, not at the key of its slug.
    let s3_key = match &old_doc {
        Some(old) if !content_changed => old.s3_key.clone(),
        _ => document_s3_key(&request.slug, request.release.as_deref()),
    };

    // If nothing changed, return early (but not if we just renamed the slug)
    if !content_changed
        && !metadata_changed
        && !source_path_changed
        && !source_id_changed
        && old_s3_key_before_rename.is_none()
        && !old_doc_needs_reindex
    {
        let changed =
            apply_provenance(ctx.repo, provenance_key, &new_hash, request.provenance).await?;
        return Ok(ProcessIngestOutcome {
            response: IngestResponse {
                message: if changed {
                    "Attribution updated"
                } else {
                    "Document unchanged"
                }
                .into(),
                slug: request.slug,
                s3_key,
                changed,
                indexed: true,
            },
            assets_to_recompute: vec![],
        });
    }

    // Keep raw content for search indexing
    let raw_content = request.content.clone();

    // 8. Record a revision of the outgoing content before overwriting it (only
    //    when the content changed and there is an old document to preserve).
    if content_changed {
        if let Some(ref old) = old_doc {
            // Best effort: a failed archive is logged and the import goes on.
            archive_revision(
                ctx.revision_repo,
                ctx.storage,
                old,
                request.content.as_bytes(),
                actor,
                ctx.revision_keep_last,
            )
            .await?;
        }

        // 9. Upload new content to S3
        ctx.storage
            .put_object(&s3_key, request.content.into_bytes())
            .await?;
    } else if let Ok(None) = ctx.storage.get_object(&s3_key).await {
        // Older versions could point a renamed page at a key they never wrote.
        ctx.storage
            .put_object(&s3_key, request.content.into_bytes())
            .await?;
    }

    // A replacement is published only after the new body is stored.
    let clear_old = (source_path_changed || source_id_changed)
        || (content_changed && request.provenance.is_none());
    if let Some(old) = old_doc.as_ref().filter(|_| clear_old) {
        if let (Some(key), Some(hash)) = (ProvenanceKey::for_document(old), old_hash.as_deref()) {
            ctx.repo.clear_provenance(&key, Some(hash)).await?;
        }
    }
    apply_provenance(ctx.repo, provenance_key, &new_hash, request.provenance).await?;

    // 9. Build the document. `needs_reindex` is set below from the indexing outcome.
    //
    // `is_latest` is derived from the alias rather than assumed: re-syncing the
    // release that currently *is* latest must keep it resolvable, and publishing
    // an older release must not steal the alias. Unversioned documents are
    // always latest — they are the only copy their source has.
    let is_latest = match request.release.as_deref() {
        None => true,
        Some(release) => {
            ctx.release_repo
                .latest(&request.source_id)
                .await?
                .as_deref()
                == Some(release)
        }
    };

    let mut doc = Document {
        slug: request.slug.clone(),
        title: request.title,
        summary,
        s3_key: s3_key.clone(),
        access_level,
        is_draft: request.is_draft,
        service_owner: request.service_owner,
        last_updated: Utc::now(),
        tags: request.tags,
        links_out: links_out.clone(),
        backlinks: old_backlinks,
        parent_slug: effective_parent_slug,
        order: effective_order,
        is_hidden: effective_is_hidden,
        content_hash: Some(new_hash),
        metadata_hash: Some(new_metadata_hash),
        is_archived: false,
        source_path: Some(request.source_path.clone()),
        source_id: Some(request.source_id.clone()),
        release: request.release.clone(),
        is_latest,
        needs_reindex: false,
        skip_rag: request.skip_rag,
    };

    // 10. (Re)index in Meilisearch + RAG *before* persisting, so the stored
    //     document records whether it is in sync with the indexes. A transient
    //     search/embedding outage now leaves a durable `needs_reindex` flag and
    //     an `indexed: false` response instead of silently drifting from MongoDB.
    //     Search and RAG carry only `latest`, so a write to an older release is
    //     not indexed at all. Note it must not *delete* either: the slug's index
    //     entry belongs to whichever release currently is latest, and clearing it
    //     would take that release's content down with it.
    //     A hidden document must not be in either index at all, so it is
    //     removed instead, which also clears out a document that just became
    //     hidden.
    let mut indexed_ok = true;
    if doc.is_latest {
        let targets = crate::indexing::IndexTargets {
            search: ctx.search,
            rag: ctx.rag,
        };
        let failures = if doc.is_hidden {
            crate::indexing::remove_everywhere(targets, &doc.slug).await
        } else {
            crate::indexing::index_everywhere_replacing(
                targets,
                &doc,
                &raw_content,
                old_doc
                    .as_ref()
                    .map(|old| (old.access_level.as_str(), old.is_draft)),
            )
            .await
        };
        for failure in &failures {
            tracing::warn!(slug = %doc.slug, "Failed to reconcile document indexes: {failure}");
        }
        indexed_ok = failures.is_empty();
    }

    doc.needs_reindex = !indexed_ok;

    // A rename leaves the old slug's entries behind: nothing else ever names
    // that slug again. Removed after the new slug is indexed so the document
    // never drops out of search. Only a latest copy owns the slug's entries.
    // A failure here is logged, not flagged on this document: its own entries
    // are fine, and the next full reindex sweeps the orphans.
    if let Some(old_slug) = renamed_from.as_deref().filter(|_| doc.is_latest) {
        let targets = crate::indexing::IndexTargets {
            search: ctx.search,
            rag: ctx.rag,
        };
        for failure in crate::indexing::remove_everywhere(targets, old_slug).await {
            tracing::warn!(slug = %old_slug, "Failed to remove renamed slug: {failure}");
        }
    }

    // 11. Upsert document metadata in MongoDB (records `needs_reindex`).
    ctx.repo.create_or_update(doc).await?;

    // A rename that also changed the content wrote the body to the new slug's
    // key; the old body is already copied to history and no row points at it.
    if let Some(old_key) = old_s3_key_before_rename.filter(|k| *k != s3_key) {
        if let Err(e) = ctx.storage.delete_object(&old_key).await {
            tracing::warn!(key = %old_key, "Failed to delete the renamed document's old body: {e}");
        }
    }

    // 12. Update backlinks on referenced documents.
    //     Note: this is not atomic with the create_or_update above.
    //     Both operations are idempotent, so partial failure leaves
    //     consistent (if stale) state that self-heals on re-ingest.
    ctx.repo
        .update_backlinks(&request.slug, &old_links, &links_out)
        .await?;

    // 13. Reconcile asset references so each referenced asset records this
    //     document in its `referenced_by` (and drops it where no longer linked).
    //     This drives attachment access levels for RAG and asset-serve access.
    let asset_keys = extract_asset_keys(&raw_content);
    let document_reference = DocumentReference::new(request.slug.clone(), request.release.clone());
    // The old slug's references would otherwise keep granting its readers
    // access to the assets and pin them against orphan cleanup.
    let mut detached_from_old_slug = Vec::new();
    if let Some(old_slug) = renamed_from.as_deref() {
        let old_reference = DocumentReference::new(old_slug, request.release.clone());
        match ctx
            .asset_repo
            .set_release_references(&old_reference, &[])
            .await
        {
            Ok(affected) => detached_from_old_slug = affected,
            Err(e) => {
                tracing::warn!(slug = %old_slug, "Failed to detach renamed slug from assets: {e}")
            }
        }
    }
    let assets_to_recompute = match ctx
        .asset_repo
        .set_release_references(&document_reference, &asset_keys)
        .await
    {
        Ok(mut affected) => {
            for key in detached_from_old_slug {
                if !affected.contains(&key) {
                    affected.push(key);
                }
            }
            // Collect the full set of asset keys to recompute: changed references
            // plus all currently-referenced assets (so an access_level change on
            // the document propagates to existing attachment chunks even when the
            // referenced set did not change). Only populate when RAG is enabled.
            if ctx.rag.is_some() {
                let mut to_recompute = affected;
                for key in &asset_keys {
                    if !to_recompute.contains(key) {
                        to_recompute.push(key.clone());
                    }
                }
                to_recompute
            } else {
                vec![]
            }
        }
        Err(e) => {
            tracing::warn!(slug = %request.slug, "Failed to update asset references: {e}");
            vec![]
        }
    };

    Ok(ProcessIngestOutcome {
        response: IngestResponse {
            message: "Document ingested successfully".to_string(),
            slug: request.slug,
            s3_key,
            changed: true,
            indexed: indexed_ok,
        },
        assets_to_recompute,
    })
}

/// Input for [`compute_metadata_hash`].
#[cfg(feature = "ssr")]
pub(crate) struct MetadataHashInput<'a> {
    pub title: &'a str,
    pub summary: Option<&'a str>,
    pub access_level: &'a str,
    pub service_owner: &'a str,
    pub tags: &'a [String],
    pub parent_slug: Option<&'a str>,
    pub order: u32,
    pub is_hidden: bool,
}

/// Build a canonical JSON object from document metadata and hash it.
///
/// Uses a BTreeMap so keys are always alphabetically sorted, ensuring a
/// deterministic representation identical to what `lekton-sync` (the CLI) computes.
///
/// Fields included: title, summary, access_level (already lowercase), service_owner,
/// tags (comma-joined, sorted), parent_slug, order, is_hidden.
/// `is_draft` and `source_id` are intentionally excluded (not sent by the CLI).
#[cfg(feature = "ssr")]
pub(crate) fn compute_metadata_hash(input: MetadataHashInput<'_>) -> String {
    use std::collections::BTreeMap;
    let mut sorted_tags: Vec<&str> = input.tags.iter().map(|s| s.as_str()).collect();
    sorted_tags.sort_unstable();
    let tags_str = sorted_tags.join(",");
    let order_str = input.order.to_string();
    let is_hidden_str = input.is_hidden.to_string();
    let mut map = BTreeMap::new();
    map.insert("access_level", input.access_level);
    map.insert("is_hidden", is_hidden_str.as_str());
    map.insert("order", order_str.as_str());
    map.insert("parent_slug", input.parent_slug.unwrap_or(""));
    map.insert("service_owner", input.service_owner);
    map.insert("summary", input.summary.unwrap_or(""));
    map.insert("tags", tags_str.as_str());
    map.insert("title", input.title);
    let canonical =
        serde_json::to_string(&map).expect("BTreeMap<&str,&str> serialization is infallible");
    format!(
        "sha256:{}",
        crate::auth::token_service::TokenService::hash_token(&canonical)
    )
}

#[cfg(feature = "ssr")]
async fn apply_provenance(
    repo: &dyn DocumentRepository,
    key: ProvenanceKey,
    content_hash: &str,
    update: Option<ProvenanceUpdate>,
) -> Result<bool, AppError> {
    match update {
        None => Ok(false),
        Some(ProvenanceUpdate::Clear) => repo.clear_provenance(&key, None).await,
        Some(ProvenanceUpdate::Replace { attribution }) => {
            let digest = attribution.digest()?;
            if repo.find_provenance(&key).await?.is_some_and(|existing| {
                existing.fingerprint.content_hash == content_hash
                    && existing.fingerprint.digest == digest
            }) {
                return Ok(false);
            }
            repo.store_provenance(&DocumentProvenance {
                key,
                fingerprint: ProvenanceFingerprint {
                    content_hash: content_hash.into(),
                    digest,
                },
                attribution,
            })
            .await?;
            Ok(true)
        }
    }
}

#[cfg(feature = "ssr")]
fn normalize_summary(summary: Option<&str>) -> Option<String> {
    summary
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(feature = "ssr")]
/// A document slug as stored and served: trailing slashes removed. Older
/// lekton-sync releases sent a prefixed root `index.md` as `prefix/`, which
/// no reader URL matched.
pub(crate) fn normalize_document_slug(slug: &str) -> String {
    slug.trim().trim_end_matches('/').to_string()
}

#[cfg(feature = "ssr")]
pub(crate) fn normalize_parent_slug(parent_slug: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(parent_slug) = parent_slug
        .map(str::trim)
        .filter(|parent| !parent.is_empty())
    else {
        return Ok(None);
    };

    if parent_slug.contains("..") {
        return Err(AppError::BadRequest(
            "Parent slug must not contain '..'".into(),
        ));
    }
    if parent_slug.starts_with('/') {
        return Err(AppError::BadRequest(
            "Parent slug must not start with '/'".into(),
        ));
    }
    if parent_slug.ends_with('/') {
        return Err(AppError::BadRequest(
            "Parent slug must not end with '/'".into(),
        ));
    }

    Ok(Some(parent_slug.to_owned()))
}

#[cfg(feature = "ssr")]
fn warn_about_summary(slug: &str, summary: Option<&str>) {
    match summary {
        None => tracing::warn!(
            slug,
            min = SUMMARY_RECOMMENDED_MIN_CHARS,
            max = SUMMARY_RECOMMENDED_MAX_CHARS,
            "Ingesting document without summary"
        ),
        Some(summary) => {
            let len = summary.chars().count();
            if !(SUMMARY_RECOMMENDED_MIN_CHARS..=SUMMARY_RECOMMENDED_MAX_CHARS).contains(&len) {
                tracing::warn!(
                    slug,
                    len,
                    min = SUMMARY_RECOMMENDED_MIN_CHARS,
                    max = SUMMARY_RECOMMENDED_MAX_CHARS,
                    "Document summary length is outside the recommended range"
                );
            }
        }
    }
}

/// Before `new_body` replaces the stored body of `page`, copy the latter to the
/// page's history and prune what exceeds `keep_last`. Returns `false` when there
/// was a body to keep and it could not be archived: the failure is logged, and
/// the caller decides whether to overwrite it anyway.
#[cfg(feature = "ssr")]
pub(crate) async fn archive_revision(
    revision_repo: &dyn DocumentRevisionRepository,
    storage: &dyn StorageClient,
    page: &Document,
    new_body: &[u8],
    updated_by: &str,
    keep_last: usize,
) -> Result<bool, AppError> {
    let body = match storage.get_object(&page.s3_key).await {
        Ok(Some(body)) if body == new_body => return Ok(true),
        Ok(Some(body)) => body,
        Ok(None) => {
            tracing::warn!(key = %page.s3_key, "Cannot archive the previous revision: S3 body is missing");
            return Ok(true);
        }
        Err(e) => {
            tracing::warn!(key = %page.s3_key, "Cannot read the previous revision from S3: {e}");
            return Ok(false);
        }
    };

    let revision = revision_repo.next_revision_number(&page.slug).await?;
    let s3_key = format!("docs/history/{}/{revision}.md", page.slug.replace('/', "_"));
    let content_hash = crate::api::assets::compute_content_hash(&body);
    // A row must only own a successfully archived body. Otherwise retention
    // could evict valid history for an unreadable revision.
    if let Err(e) = storage.put_object(&s3_key, body).await {
        tracing::warn!(key = %s3_key, "Failed to archive the previous revision to S3: {e}");
        return Ok(false);
    }

    let row = crate::db::document_revision_repository::DocumentRevision {
        id: uuid::Uuid::new_v4().to_string(),
        slug: page.slug.clone(),
        revision,
        content_hash,
        s3_key,
        updated_by: updated_by.to_string(),
        created_at: Utc::now(),
    };
    if let Err(e) = revision_repo.create(row).await {
        tracing::warn!("Failed to create revision record: {e}");
        return Ok(false);
    }
    crate::jobs::revision_retention::prune_slug(revision_repo, storage, &page.slug, keep_last)
        .await;
    Ok(true)
}

/// Validate the service token — either legacy global token or scoped token.
///
/// `content` is the document body: every asset it links must also be inside
/// the token's scopes, because a document's references grant its readers
/// access to those assets. Pass `""` when only re-authenticating a caller.
/// Returns the authorizing service token.
#[cfg(feature = "ssr")]
pub(crate) async fn validate_token(
    ctx: &IngestContext<'_>,
    raw_token: &str,
    slug: &str,
    content: &str,
) -> Result<crate::api::token_validation::ResolvedServiceToken, AppError> {
    let resolved = crate::api::token_validation::resolve_service_token(
        ctx.service_token_repo,
        ctx.legacy_token,
        raw_token,
    )
    .await?;

    if !resolved.can_write {
        return Err(AppError::Forbidden(
            "Token does not have write permission".into(),
        ));
    }

    if !crate::api::sync::scope_matches_any(slug, &resolved.scopes) {
        return Err(AppError::Forbidden(
            "Token does not have access to this document scope".into(),
        ));
    }

    if let Some(key) = extract_asset_keys(content)
        .into_iter()
        .find(|key| !crate::api::assets::asset_key_in_scopes(key, &resolved.scopes))
    {
        return Err(AppError::Forbidden(format!(
            "Token does not have access to linked asset '{key}'"
        )));
    }

    Ok(resolved)
}

/// The S3 key holding a document's markdown body.
///
/// Unversioned documents keep the historical slug-derived key, so nothing needs
/// migrating. Release-scoped documents get the release in the key: without it,
/// every release of a slug would share one object and publishing a new release
/// would overwrite the body that older releases still point at.
///
/// Identical content across releases is therefore stored once per release rather
/// than deduplicated by hash. That trades a few kilobytes of markdown for
/// leaving the rename, history and unchanged-detection paths untouched.
#[cfg(feature = "ssr")]
pub(crate) fn document_s3_key(slug: &str, release: Option<&str>) -> String {
    let flat_slug = slug.replace('/', "_");
    match release {
        None => format!("docs/{flat_slug}.md"),
        Some(release) => {
            let flat_release = release.replace('/', "_");
            format!("docs/{flat_slug}@{flat_release}.md")
        }
    }
}

/// Axum handler for `POST /api/v1/ingest`.
///
/// Only available when the `ssr` feature is enabled.
#[cfg(feature = "ssr")]
pub async fn ingest_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    headers: axum::http::HeaderMap,
    axum::Json(request): axum::Json<IngestRequest>,
) -> Result<axum::response::Response, AppError> {
    use axum::response::IntoResponse;
    if state.ingest_queue.is_some() {
        return crate::api::ingest_jobs::submit(state, headers, request).await;
    }
    // Same gate as sync: a release-scoped write is meaningless while the reader
    // side of versioning is off.
    if request.release.is_some() && !state.features.doc_versioning {
        return Err(AppError::BadRequest(
            "documentation versioning is disabled on this instance; \
             remove --version or enable LKN__FEATURES__DOC_VERSIONING"
                .into(),
        ));
    }

    let ctx = IngestContext {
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

    let token = validate_token(
        &ctx,
        &request.service_token,
        &request.slug,
        &request.content,
    )
    .await?;
    crate::api::source_binding::authorize_import(
        &state,
        &token,
        &request.source_id,
        request.release.as_deref(),
    )
    .await?;
    let source_id = request.source_id.clone();
    let audit = crate::api::publication_audit::PublicationAudit::new(
        state.audit_repo.as_ref(),
        token.id.as_deref().unwrap_or("legacy"),
        crate::db::audit_repository::PublicationOperation::Ingest,
        &request.source_id,
        request.release.as_deref(),
    );
    audit.request().await?;
    let result = process_authorized_ingest(&ctx, request, &token.name, &token.scopes).await;
    use crate::db::audit_repository::Outcome;
    match &result {
        Ok(done) => {
            audit
                .finish(Outcome::Applied, Some((&done.response).into()))
                .await
        }
        Err(_) => audit.finish(Outcome::Unknown, None).await,
    }
    let outcome = result?;
    crate::api::source_binding::claim_source(
        &state,
        &source_id,
        token.id.as_deref(),
        &token.scopes,
    )
    .await;

    spawn_attachment_acl_recompute(
        state.rag_service.clone(),
        state.asset_repo.clone(),
        state.document_repo.clone(),
        state.storage_client.clone(),
        state.attachment_search_service.clone(),
        outcome.assets_to_recompute,
    );

    Ok(axum::Json(outcome.response).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};
    use tokio::sync::Notify;
    use tokio::time::{timeout, Duration};

    use crate::db::access_level_repository::AccessLevelRepository;
    use crate::db::asset_repository::ExtractionUpdate;
    use crate::db::auth_models::AccessLevelEntity;
    use crate::db::models::{Asset, ExtractionStatus};
    use crate::db::service_token_models::ServiceToken;
    use crate::db::service_token_repository::ServiceTokenRepository;
    use crate::test_utils::MockStorage;

    /// A mock access level repo that accepts any non-empty level name.
    struct MockAccessLevelRepo;

    #[async_trait]
    impl AccessLevelRepository for MockAccessLevelRepo {
        async fn create(&self, _level: AccessLevelEntity) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_name(&self, _name: &str) -> Result<Option<AccessLevelEntity>, AppError> {
            Ok(None)
        }
        async fn list_all(&self) -> Result<Vec<AccessLevelEntity>, AppError> {
            Ok(vec![])
        }
        async fn update(
            &self,
            _: &AccessLevelEntity,
            _level: AccessLevelEntity,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn delete(&self, _name: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn exists(&self, _name: &str) -> Result<bool, AppError> {
            Ok(true)
        }
        async fn references(&self, _name: &str) -> Result<Vec<&'static str>, AppError> {
            Ok(vec![])
        }
        async fn seed_defaults(&self) -> Result<(), AppError> {
            Ok(())
        }
        async fn compute_effective_levels(
            &self,
            roots: &[String],
        ) -> Result<Vec<String>, AppError> {
            Ok(roots.to_vec())
        }
    }

    /// A mock service token repo for unit tests.
    struct MockServiceTokenRepo {
        tokens: Mutex<Vec<ServiceToken>>,
    }

    impl MockServiceTokenRepo {
        fn new() -> Self {
            Self {
                tokens: Mutex::new(vec![]),
            }
        }

        fn with_token(token: ServiceToken) -> Self {
            Self {
                tokens: Mutex::new(vec![token]),
            }
        }
    }

    #[async_trait]
    impl ServiceTokenRepository for MockServiceTokenRepo {
        async fn limit_unlimited_pat(
            &self,
            _: &str,
            _: &[crate::auth::authorization::Grant],
            _: Option<&[String]>,
            _: bool,
        ) -> Result<bool, AppError> {
            unimplemented!()
        }
        async fn create(&self, token: ServiceToken) -> Result<(), AppError> {
            self.tokens.lock().unwrap().push(token);
            Ok(())
        }
        async fn find_by_hash(&self, token_hash: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(self
                .tokens
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.token_hash == token_hash)
                .cloned())
        }
        async fn find_by_name(&self, name: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(self
                .tokens
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.name == name)
                .cloned())
        }
        async fn find_by_id(&self, id: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(self
                .tokens
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.id == id)
                .cloned())
        }
        async fn list_all(&self) -> Result<Vec<ServiceToken>, AppError> {
            Ok(self.tokens.lock().unwrap().clone())
        }
        async fn deactivate(&self, id: &str) -> Result<(), AppError> {
            let mut tokens = self.tokens.lock().unwrap();
            if let Some(t) = tokens.iter_mut().find(|t| t.id == id) {
                t.is_active = false;
            }
            Ok(())
        }
        async fn touch_last_used(&self, _id: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn check_scope_overlap(
            &self,
            _scopes: &[String],
            _exclude_id: Option<&str>,
        ) -> Result<bool, AppError> {
            Ok(false)
        }
        async fn set_active(&self, _: &str, _: bool) -> Result<(), AppError> {
            Ok(())
        }
        async fn list_by_user_id(&self, _: &str) -> Result<Vec<ServiceToken>, AppError> {
            Ok(vec![])
        }
        async fn list_pats_paginated(
            &self,
            _: u64,
            _: u64,
        ) -> Result<(Vec<ServiceToken>, u64), AppError> {
            Ok((vec![], 0))
        }
        async fn delete_pat(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
    }

    struct MockRepo {
        documents: Mutex<Vec<Document>>,
    }

    impl MockRepo {
        fn new() -> Self {
            Self {
                documents: Mutex::new(vec![]),
            }
        }
    }

    #[async_trait]
    impl DocumentRepository for MockRepo {
        async fn create_or_update(&self, doc: Document) -> Result<(), AppError> {
            let mut docs = self.documents.lock().unwrap();
            docs.retain(|d| d.slug != doc.slug);
            docs.push(doc);
            Ok(())
        }

        async fn find_by_slug(&self, slug: &str) -> Result<Option<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.slug == slug)
                .cloned())
        }

        async fn find_by_slugs(&self, slugs: &[String]) -> Result<Vec<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .filter(|d| slugs.iter().any(|slug| slug == &d.slug))
                .cloned()
                .collect())
        }

        async fn list_all(&self) -> Result<Vec<Document>, AppError> {
            Ok(self.documents.lock().unwrap().clone())
        }

        async fn list_by_access_levels(
            &self,
            allowed_levels: Option<&[String]>,
            include_draft: bool,
            _pins: &crate::versioning::ReleasePins,
        ) -> Result<Vec<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .filter(|d| {
                    let level_ok = allowed_levels
                        .map(|lvls| lvls.contains(&d.access_level))
                        .unwrap_or(true);
                    let draft_ok = include_draft || !d.is_draft;
                    level_ok && draft_ok
                })
                .cloned()
                .collect())
        }

        async fn update_backlinks(
            &self,
            source_slug: &str,
            old_links: &[String],
            new_links: &[String],
        ) -> Result<(), AppError> {
            let mut docs = self.documents.lock().unwrap();

            let removed: Vec<String> = old_links
                .iter()
                .filter(|l| !new_links.contains(l))
                .cloned()
                .collect();

            for doc in docs.iter_mut() {
                if removed.contains(&doc.slug) {
                    doc.backlinks.retain(|b| b != source_slug);
                }
            }

            let added: Vec<String> = new_links
                .iter()
                .filter(|l| !old_links.contains(l))
                .cloned()
                .collect();

            for doc in docs.iter_mut() {
                if added.contains(&doc.slug) && !doc.backlinks.contains(&source_slug.to_string()) {
                    doc.backlinks.push(source_slug.to_string());
                }
            }

            Ok(())
        }

        async fn find_by_slug_prefix(&self, prefix: &str) -> Result<Vec<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .filter(|d| {
                    !d.is_archived
                        && (prefix.is_empty()
                            || d.slug == prefix
                            || d.slug.starts_with(&format!("{prefix}/")))
                })
                .cloned()
                .collect())
        }

        async fn set_archived(
            &self,
            slug: &str,
            _: Option<&str>,
            archived: bool,
        ) -> Result<(), AppError> {
            let mut docs = self.documents.lock().unwrap();
            if let Some(doc) = docs.iter_mut().find(|d| d.slug == slug) {
                doc.is_archived = archived;
            }
            Ok(())
        }
        async fn rename_slug(&self, old_slug: &str, new_slug: &str) -> Result<(), AppError> {
            let mut docs = self.documents.lock().unwrap();
            if let Some(doc) = docs.iter_mut().find(|d| d.slug == old_slug) {
                doc.slug = new_slug.to_string();
            }
            Ok(())
        }
        async fn find_by_source_path(
            &self,
            source_path: &str,
        ) -> Result<Option<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.source_path.as_deref() == Some(source_path))
                .cloned())
        }

        async fn find_all_by_source_id(&self, source_id: &str) -> Result<Vec<Document>, AppError> {
            Ok(self
                .documents
                .lock()
                .unwrap()
                .iter()
                .filter(|d| !d.is_archived && d.source_id.as_deref() == Some(source_id))
                .cloned()
                .collect())
        }
    }

    fn make_request(token: &str, slug: &str) -> IngestRequest {
        IngestRequest {
            provenance: None,
            service_token: token.to_string(),
            source_path: format!("{slug}.md"),
            source_id: "test-source-id".to_string(),
            slug: slug.to_string(),
            title: "Test Doc".to_string(),
            summary: Some("A test document used to exercise ingestion behavior.".to_string()),
            content: "# Hello\nWorld".to_string(),
            access_level: "internal".to_string(),
            is_draft: false,
            service_owner: "test-team".to_string(),
            tags: vec!["test".to_string()],
            parent_slug: None,
            order: 0,
            is_hidden: false,
            skip_rag: false,
            release: None,
        }
    }

    /// No source is release-managed and no alias is set, so every ingest in
    /// these tests lands in the unversioned bucket — the pre-versioning path.
    struct MockReleaseRepo;

    #[async_trait]
    impl crate::db::release_repository::ReleaseRepository for MockReleaseRepo {
        async fn stage(
            &self,
            _: &str,
            _: &str,
            _: &[crate::db::release_repository::ReleaseDocumentExpectation],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn find(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Option<crate::db::release_repository::SourceRelease>, AppError> {
            Ok(None)
        }
        async fn finalize(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn list_by_source(
            &self,
            _: &str,
        ) -> Result<Vec<crate::db::release_repository::SourceRelease>, AppError> {
            Ok(vec![])
        }
        async fn is_release_managed(&self, _: &str) -> Result<bool, AppError> {
            Ok(false)
        }
        async fn latest(&self, _: &str) -> Result<Option<String>, AppError> {
            Ok(None)
        }
        async fn set_latest_with_pending(
            &self,
            _: &str,
            _: &str,
            _: &[String],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn pending_reindex(&self, _: &str) -> Result<Vec<String>, AppError> {
            Ok(vec![])
        }
        async fn sources_pending_reindex(&self) -> Result<Vec<String>, AppError> {
            Ok(vec![])
        }
        async fn clear_reindex_pending(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
    }

    struct MockRevisionRepo;

    #[async_trait]
    impl crate::db::document_revision_repository::DocumentRevisionRepository for MockRevisionRepo {
        async fn key_is_referenced(&self, _: &str) -> Result<bool, AppError> {
            Ok(false)
        }
        async fn list_slugs(&self) -> Result<Vec<String>, AppError> {
            Ok(vec![])
        }
        async fn delete(&self, _: &str) -> Result<bool, AppError> {
            Ok(false)
        }

        async fn create(
            &self,
            _: crate::db::document_revision_repository::DocumentRevision,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_latest(
            &self,
            _: &str,
        ) -> Result<Option<crate::db::document_revision_repository::DocumentRevision>, AppError>
        {
            Ok(None)
        }
        async fn list_by_slug(
            &self,
            _: &str,
        ) -> Result<Vec<crate::db::document_revision_repository::DocumentRevision>, AppError>
        {
            Ok(vec![])
        }
        async fn next_revision_number(&self, _: &str) -> Result<u64, AppError> {
            Ok(1)
        }
    }

    #[derive(Default)]
    struct RetentionRevisionRepo {
        rows: Mutex<Vec<crate::db::document_revision_repository::DocumentRevision>>,
    }

    #[async_trait]
    impl DocumentRevisionRepository for RetentionRevisionRepo {
        async fn list_slugs(&self) -> Result<Vec<String>, AppError> {
            Ok(vec!["docs/hello".into()])
        }
        async fn key_is_referenced(&self, key: &str) -> Result<bool, AppError> {
            Ok(self.rows.lock().unwrap().iter().any(|r| r.s3_key == key))
        }
        async fn delete(&self, id: &str) -> Result<bool, AppError> {
            let mut rows = self.rows.lock().unwrap();
            let before = rows.len();
            rows.retain(|r| r.id != id);
            Ok(rows.len() != before)
        }
        async fn create(
            &self,
            row: crate::db::document_revision_repository::DocumentRevision,
        ) -> Result<(), AppError> {
            self.rows.lock().unwrap().push(row);
            Ok(())
        }
        async fn find_latest(
            &self,
            slug: &str,
        ) -> Result<Option<crate::db::document_revision_repository::DocumentRevision>, AppError>
        {
            Ok(self.list_by_slug(slug).await?.into_iter().next())
        }
        async fn list_by_slug(
            &self,
            slug: &str,
        ) -> Result<Vec<crate::db::document_revision_repository::DocumentRevision>, AppError>
        {
            let mut rows: Vec<_> = self
                .rows
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.slug == slug)
                .cloned()
                .collect();
            rows.sort_by_key(|r| std::cmp::Reverse(r.revision));
            Ok(rows)
        }
        async fn next_revision_number(&self, slug: &str) -> Result<u64, AppError> {
            Ok(self.find_latest(slug).await?.map_or(1, |r| r.revision + 1))
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum ArchiveOutcome {
        ReadError,
        Missing,
        WriteError,
        Success,
    }

    struct ArchiveStorage<'a> {
        inner: &'a MockStorage,
        outcome: ArchiveOutcome,
    }

    #[async_trait]
    impl StorageClient for ArchiveStorage<'_> {
        async fn get_object(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
            match self.outcome {
                ArchiveOutcome::ReadError => Err(AppError::Storage("archive read failed".into())),
                ArchiveOutcome::Missing => Ok(None),
                _ => self.inner.get_object(key).await,
            }
        }
        async fn put_object(&self, key: &str, body: Vec<u8>) -> Result<(), AppError> {
            if key.starts_with("docs/history/") && self.outcome == ArchiveOutcome::WriteError {
                return Err(AppError::Storage("archive write failed".into()));
            }
            self.inner.put_object(key, body).await
        }
        async fn delete_object(&self, key: &str) -> Result<(), AppError> {
            self.inner.delete_object(key).await
        }
        async fn list(
            &self,
            prefix: &str,
            continuation: Option<&str>,
        ) -> Result<crate::storage::client::ListPage, AppError> {
            self.inner.list(prefix, continuation).await
        }
    }

    async fn assert_archive_retention_at_limit(outcome: ArchiveOutcome) {
        use crate::db::document_revision_repository::DocumentRevision;

        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let revisions = RetentionRevisionRepo::default();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        ctx.revision_repo = &revisions;
        ctx.revision_keep_last = 2;
        let mut request = make_request("valid-token", "docs/hello");
        let outgoing = request.content.clone();
        process_ingest(&ctx, request.clone()).await.unwrap();
        for n in 1..=2 {
            let key = format!("docs/history/docs_hello/{n}.md");
            storage
                .put_object(&key, format!("history {n}").into_bytes())
                .await
                .unwrap();
            revisions
                .create(DocumentRevision {
                    id: format!("rev-{n}"),
                    slug: request.slug.clone(),
                    revision: n,
                    content_hash: format!("hash-{n}"),
                    s3_key: key,
                    updated_by: "earlier".into(),
                    created_at: Utc::now(),
                })
                .await
                .unwrap();
        }
        let archive_storage = ArchiveStorage {
            inner: &storage,
            outcome,
        };
        ctx.storage = &archive_storage;
        request.content = "replacement body".into();
        let result = process_ingest(&ctx, request)
            .await
            .expect("archive failures must not fail ingest");
        assert!(result.response.changed);
        assert_eq!(
            storage.get_object(&result.response.s3_key).await.unwrap(),
            Some(b"replacement body".to_vec())
        );
        let rows = revisions.list_by_slug("docs/hello").await.unwrap();
        let expected = if outcome == ArchiveOutcome::Success {
            vec![3, 2]
        } else {
            vec![2, 1]
        };
        assert_eq!(
            rows.iter().map(|r| r.revision).collect::<Vec<_>>(),
            expected
        );
        for row in &rows {
            assert!(
                storage.get_object(&row.s3_key).await.unwrap().is_some(),
                "retained revision must have its body"
            );
        }
        assert_eq!(
            storage
                .get_object("docs/history/docs_hello/2.md")
                .await
                .unwrap(),
            Some(b"history 2".to_vec())
        );
        if outcome == ArchiveOutcome::Success {
            assert_eq!(
                storage
                    .get_object("docs/history/docs_hello/3.md")
                    .await
                    .unwrap(),
                Some(outgoing.into_bytes())
            );
            assert!(storage
                .get_object("docs/history/docs_hello/1.md")
                .await
                .unwrap()
                .is_none());
        } else {
            assert_eq!(
                storage
                    .get_object("docs/history/docs_hello/1.md")
                    .await
                    .unwrap(),
                Some(b"history 1".to_vec())
            );
            assert!(storage
                .get_object("docs/history/docs_hello/3.md")
                .await
                .unwrap()
                .is_none());
        }
    }

    #[tokio::test]
    async fn archive_read_error_preserves_history_at_retention_limit() {
        assert_archive_retention_at_limit(ArchiveOutcome::ReadError).await;
    }

    #[tokio::test]
    async fn archive_missing_body_preserves_history_at_retention_limit() {
        assert_archive_retention_at_limit(ArchiveOutcome::Missing).await;
    }

    #[tokio::test]
    async fn archive_write_error_preserves_history_at_retention_limit() {
        assert_archive_retention_at_limit(ArchiveOutcome::WriteError).await;
    }

    #[tokio::test]
    async fn archive_success_prunes_history_at_retention_limit() {
        assert_archive_retention_at_limit(ArchiveOutcome::Success).await;
    }

    /// Stateless no-op asset repository for ingest tests that don't assert on
    /// asset reference maintenance.
    struct NoopAssetRepo;

    #[async_trait]
    impl crate::db::asset_repository::AssetRepository for NoopAssetRepo {
        async fn create_or_update(&self, _: crate::db::models::Asset) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_key(&self, _: &str) -> Result<Option<crate::db::models::Asset>, AppError> {
            Ok(None)
        }
        async fn find_by_keys(
            &self,
            _: &[String],
        ) -> Result<Vec<crate::db::models::Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_all(&self) -> Result<Vec<crate::db::models::Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_by_prefix(&self, _: &str) -> Result<Vec<crate::db::models::Asset>, AppError> {
            Ok(vec![])
        }
        async fn delete(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_extraction(
            &self,
            _: &str,
            _: crate::db::asset_repository::ExtractionUpdate,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn set_release_references(
            &self,
            _: &crate::db::models::DocumentReference,
            _: &[String],
        ) -> Result<Vec<String>, AppError> {
            Ok(vec![])
        }
        async fn list_unfinished_extractions(
            &self,
        ) -> Result<Vec<crate::db::models::Asset>, AppError> {
            Ok(vec![])
        }
    }

    struct StaticAssetRepo {
        asset: Mutex<Option<Asset>>,
    }

    impl StaticAssetRepo {
        fn new(asset: Asset) -> Self {
            Self {
                asset: Mutex::new(Some(asset)),
            }
        }
    }

    #[async_trait]
    impl crate::db::asset_repository::AssetRepository for StaticAssetRepo {
        async fn create_or_update(&self, _: Asset) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_key(&self, key: &str) -> Result<Option<Asset>, AppError> {
            Ok(self
                .asset
                .lock()
                .unwrap()
                .clone()
                .filter(|asset| asset.key == key))
        }
        async fn find_by_keys(&self, keys: &[String]) -> Result<Vec<Asset>, AppError> {
            Ok(self
                .asset
                .lock()
                .unwrap()
                .clone()
                .filter(|asset| keys.contains(&asset.key))
                .into_iter()
                .collect())
        }
        async fn list_all(&self) -> Result<Vec<Asset>, AppError> {
            Ok(self.asset.lock().unwrap().clone().into_iter().collect())
        }
        async fn list_by_prefix(&self, prefix: &str) -> Result<Vec<Asset>, AppError> {
            Ok(self
                .asset
                .lock()
                .unwrap()
                .clone()
                .into_iter()
                .filter(|asset| asset.key.starts_with(prefix))
                .collect())
        }
        async fn delete(&self, key: &str) -> Result<(), AppError> {
            let mut guard = self.asset.lock().unwrap();
            if guard.as_ref().map(|asset| asset.key.as_str()) == Some(key) {
                *guard = None;
            }
            Ok(())
        }
        async fn update_extraction(
            &self,
            _key: &str,
            _update: ExtractionUpdate,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn set_release_references(
            &self,
            _: &crate::db::models::DocumentReference,
            _: &[String],
        ) -> Result<Vec<String>, AppError> {
            Ok(vec![])
        }
        async fn list_unfinished_extractions(
            &self,
        ) -> Result<Vec<crate::db::models::Asset>, AppError> {
            Ok(vec![])
        }
    }

    fn make_ctx<'a>(
        repo: &'a MockRepo,
        storage: &'a MockStorage,
        token_repo: &'a dyn ServiceTokenRepository,
        legacy_token: Option<&'a str>,
    ) -> IngestContext<'a> {
        IngestContext {
            repo,
            asset_repo: &NoopAssetRepo,
            storage,
            search: None,
            access_level_repo: &MockAccessLevelRepo,
            service_token_repo: token_repo,
            revision_repo: &MockRevisionRepo,
            revision_keep_last: 10,
            release_repo: &MockReleaseRepo,
            rag: None,
            legacy_token,
        }
    }

    /// A RAG service whose `index_document` always fails, to exercise the
    /// partial-indexing path (BUG-6).
    struct FailingRagService;

    #[async_trait]
    impl crate::rag::service::RagService for FailingRagService {
        async fn index_document(
            &self,
            _slug: &str,
            _title: &str,
            _content: &str,
            _access_level: &str,
            _is_draft: bool,
            _tags: &[String],
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), AppError> {
            Err(AppError::Internal("rag down".to_string()))
        }
        async fn delete_document(&self, _slug: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn index_attachment(
            &self,
            _attachment_key: &str,
            _filename: &str,
            _pages: &[crate::rag::service::AttachmentPage],
            _access_levels: &[String],
            _tags: &[String],
        ) -> Result<usize, AppError> {
            Ok(0)
        }
        async fn delete_attachment(&self, _attachment_key: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_attachment_access_levels(
            &self,
            _attachment_key: &str,
            _access_levels: &[String],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn health_check(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_ingest_index_failure_flags_needs_reindex() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let failing_rag = FailingRagService;
        ctx.rag = Some(&failing_rag);

        let outcome = process_ingest(&ctx, make_request("valid-token", "docs/hello"))
            .await
            .unwrap();

        // The document is persisted but the caller is told indexing did not succeed.
        assert!(!outcome.response.indexed);
        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(doc.needs_reindex);
    }

    /// A RAG service that records whether each method was invoked, so tests can
    /// assert that `skip_rag` documents bypass indexing.
    #[derive(Default)]
    struct RecordingRagService {
        indexed: std::sync::atomic::AtomicBool,
        deleted: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl crate::rag::service::RagService for RecordingRagService {
        async fn index_document(
            &self,
            _slug: &str,
            _title: &str,
            _content: &str,
            _access_level: &str,
            _is_draft: bool,
            _tags: &[String],
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), AppError> {
            self.indexed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn delete_document(&self, _slug: &str) -> Result<(), AppError> {
            self.deleted
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn index_attachment(
            &self,
            _attachment_key: &str,
            _filename: &str,
            _pages: &[crate::rag::service::AttachmentPage],
            _access_levels: &[String],
            _tags: &[String],
        ) -> Result<usize, AppError> {
            Ok(0)
        }
        async fn delete_attachment(&self, _attachment_key: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_attachment_access_levels(
            &self,
            _attachment_key: &str,
            _access_levels: &[String],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn health_check(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    struct BlockingAclRagService {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl crate::rag::service::RagService for BlockingAclRagService {
        async fn index_document(
            &self,
            _slug: &str,
            _title: &str,
            _content: &str,
            _access_level: &str,
            _is_draft: bool,
            _tags: &[String],
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn delete_document(&self, _slug: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn index_attachment(
            &self,
            _attachment_key: &str,
            _filename: &str,
            _pages: &[crate::rag::service::AttachmentPage],
            _access_levels: &[String],
            _tags: &[String],
        ) -> Result<usize, AppError> {
            Ok(0)
        }
        async fn delete_attachment(&self, _attachment_key: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_attachment_access_levels(
            &self,
            _attachment_key: &str,
            _access_levels: &[String],
        ) -> Result<(), AppError> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(())
        }
        async fn health_check(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_ingest_skip_rag_bypasses_rag_indexing() {
        use std::sync::atomic::Ordering::SeqCst;

        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let rag = RecordingRagService::default();
        ctx.rag = Some(&rag);

        let mut request = make_request("valid-token", "docs/hello");
        request.skip_rag = true;
        let outcome = process_ingest(&ctx, request).await.unwrap();

        // RAG indexing is skipped; any pre-existing chunks are cleaned up instead.
        assert!(
            !rag.indexed.load(SeqCst),
            "skip_rag must not index the document in RAG"
        );
        assert!(
            rag.deleted.load(SeqCst),
            "skip_rag should delete any pre-existing RAG chunks"
        );
        // Skipping RAG is intentional, not a failure, so the doc stays in sync.
        assert!(outcome.response.indexed);
        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(!doc.needs_reindex);
        assert!(doc.skip_rag);
    }

    /// Search and RAG carry only `latest`. Publishing an older release must not
    /// index it — doing so would put two releases of one slug in the index — and
    /// must not delete either, since the existing entry belongs to whichever
    /// release currently is latest.
    #[tokio::test]
    async fn ingesting_a_non_latest_release_does_not_touch_the_indexes() {
        use std::sync::atomic::Ordering::SeqCst;

        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let rag = RecordingRagService::default();
        ctx.rag = Some(&rag);

        // The mock release repo reports no alias, so a release-scoped write is by
        // definition not latest.
        let mut request = make_request("valid-token", "docs/hello");
        request.release = Some("1.0.0".to_string());
        let outcome = process_ingest(&ctx, request).await.unwrap();

        assert!(
            !rag.indexed.load(SeqCst),
            "an older release must not be indexed alongside latest"
        );
        assert!(
            !rag.deleted.load(SeqCst),
            "and must not delete the entry that belongs to latest"
        );

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert_eq!(doc.release.as_deref(), Some("1.0.0"));
        assert!(!doc.is_latest, "no alias points here, so it is not latest");
        assert!(
            !doc.needs_reindex,
            "skipping by design is not drift, so the document must not be flagged stale"
        );
        assert!(outcome.response.indexed);
    }

    #[tokio::test]
    async fn test_unchanged_doc_is_reprocessed_when_needs_reindex() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();

        // First ingest fails to index → doc flagged needs_reindex.
        {
            let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
            let failing_rag = FailingRagService;
            ctx.rag = Some(&failing_rag);
            process_ingest(&ctx, make_request("valid-token", "docs/hello"))
                .await
                .unwrap();
        }

        // Second ingest with identical content, RAG now healthy (absent): the
        // unchanged doc is re-processed (not skipped) and the flag is cleared.
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let outcome = process_ingest(&ctx, make_request("valid-token", "docs/hello"))
            .await
            .unwrap();

        assert!(outcome.response.changed);
        assert!(outcome.response.indexed);
        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(!doc.needs_reindex);
    }

    /// A page whose file comes back unchanged must be published and indexed
    /// again, not answered "unchanged" while it stays archived.
    #[tokio::test]
    async fn republishing_an_archived_doc_unchanged_restores_it() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        process_ingest(&ctx, make_request("valid-token", "docs/hello"))
            .await
            .unwrap();
        repo.set_archived("docs/hello", None, true).await.unwrap();

        let rag = RecordingRagService::default();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        ctx.rag = Some(&rag);
        let outcome = process_ingest(&ctx, make_request("valid-token", "docs/hello"))
            .await
            .unwrap();

        assert!(outcome.response.changed);
        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(!doc.is_archived);
        assert!(rag.indexed.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            storage.put_count.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the body did not change, so it is not uploaded again"
        );
    }

    fn make_scoped_token(raw_token: &str, scopes: Vec<&str>) -> ServiceToken {
        use crate::auth::token_service::TokenService;
        ServiceToken {
            id: "st-1".to_string(),
            name: "test-scoped".to_string(),
            token_hash: TokenService::hash_token(raw_token),
            allowed_scopes: scopes.into_iter().map(String::from).collect(),
            token_type: "service".to_string(),
            user_id: None,
            can_write: true,
            access_levels: None,
            grants: None,
            created_by: "admin".to_string(),
            created_at: Utc::now(),
            last_used_at: None,
            is_active: true,
        }
    }

    #[tokio::test]
    async fn test_ingest_success() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let request = make_request("valid-token", "docs/hello");

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_ok());

        let outcome = result.unwrap();
        assert_eq!(outcome.response.slug, "docs/hello");
        assert!(outcome.response.s3_key.contains("docs_hello"));

        // Verify content was stored
        let stored = storage
            .objects
            .lock()
            .unwrap()
            .get(&outcome.response.s3_key)
            .cloned();
        assert!(stored.is_some());
        assert_eq!(
            String::from_utf8(stored.unwrap()).unwrap(),
            "# Hello\nWorld"
        );

        // Verify metadata was saved with access_level normalised to lowercase
        let doc = repo.find_by_slug("docs/hello").await.unwrap();
        assert!(doc.is_some());
        let doc = doc.unwrap();
        assert_eq!(doc.title, "Test Doc");
        assert_eq!(doc.access_level, "internal");
        assert!(!doc.is_draft);
    }

    #[tokio::test]
    async fn test_ingest_draft_flag_preserved() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let mut request = make_request("valid-token", "docs/wip");
        request.is_draft = true;

        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/wip").await.unwrap().unwrap();
        assert!(doc.is_draft);
    }

    #[tokio::test]
    async fn spawn_attachment_acl_recompute_returns_before_blocking_acl_update_finishes() {
        let repo = Arc::new(MockRepo::new());
        repo.create_or_update(Document {
            slug: "docs/hello".to_string(),
            title: "Hello".to_string(),
            summary: None,
            s3_key: "docs_hello.md".to_string(),
            access_level: "internal".to_string(),
            is_draft: false,
            service_owner: "test-team".to_string(),
            last_updated: Utc::now(),
            tags: vec![],
            links_out: vec![],
            backlinks: vec![],
            parent_slug: None,
            order: 0,
            is_hidden: false,
            content_hash: None,
            metadata_hash: None,
            is_archived: false,
            source_path: Some("docs/hello.md".to_string()),
            source_id: Some("test-source-id".to_string()),
            release: None,
            is_latest: true,
            needs_reindex: false,
            skip_rag: false,
        })
        .await
        .unwrap();
        let asset_repo = Arc::new(StaticAssetRepo::new(Asset {
            key: "pdfs/hello.pdf".to_string(),
            content_type: "application/pdf".to_string(),
            size_bytes: 42,
            s3_key: "assets/pdfs/hello.pdf".to_string(),
            uploaded_at: Utc::now(),
            uploaded_by: "tester@example.com".to_string(),
            referenced_by: vec!["docs/hello".into()],
            content_hash: None,
            extraction_status: ExtractionStatus::Done,
            extraction_error: None,
            extracted_content_hash: None,
            extracted_at: None,
            indexed_chunks: Some(1),
        }));
        let storage = Arc::new(MockStorage::new());
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let rag = Arc::new(BlockingAclRagService {
            started: started.clone(),
            release: release.clone(),
        });

        spawn_attachment_acl_recompute(
            Some(rag),
            asset_repo,
            repo,
            storage,
            None,
            vec!["pdfs/hello.pdf".to_string()],
        );

        timeout(Duration::from_millis(50), started.notified())
            .await
            .expect("background recompute should start promptly");
        release.notify_waiters();
    }

    #[tokio::test]
    async fn test_ingest_invalid_token() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let request = make_request("wrong-token", "docs/hello");

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Auth(msg) => assert!(msg.contains("Invalid service token")),
            other => panic!("Expected Auth error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_empty_slug() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let request = make_request("valid-token", "");

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => assert!(msg.contains("Slug cannot be empty")),
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_empty_access_level() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let mut request = make_request("valid-token", "docs/hello");
        request.access_level = "  ".to_string();

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => assert!(msg.contains("Access level cannot be empty")),
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_normalises_access_level_to_lowercase() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let mut request = make_request("valid-token", "docs/hello");
        request.access_level = "Internal".to_string();

        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert_eq!(doc.access_level, "internal");
    }

    #[tokio::test]
    async fn test_ingest_upsert() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest
        let request1 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request1).await.unwrap();

        // Second ingest (update)
        let mut request2 = make_request("valid-token", "docs/hello");
        request2.title = "Updated Doc".to_string();
        process_ingest(&ctx, request2).await.unwrap();

        // Should have only one document
        let docs = repo
            .list_by_access_levels(
                Some(&["internal".to_string()]),
                false,
                &crate::versioning::ReleasePins::default(),
            )
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].title, "Updated Doc");
    }

    #[tokio::test]
    async fn test_ingest_rejects_path_traversal() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request = make_request("valid-token", "../etc/passwd");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_ingest_rejects_absolute_slug() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request = make_request("valid-token", "/absolute/path");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_ingest_rejects_self_referential_parent_slug() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("docs/hello".to_string());

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => {
                assert!(msg.contains("Parent slug must not equal document slug"))
            }
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_rejects_parent_slug_path_traversal() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("../parent".to_string());

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => {
                assert!(msg.contains("Parent slug must not contain '..'"))
            }
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_rejects_absolute_parent_slug() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("/parent".to_string());

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => {
                assert!(msg.contains("Parent slug must not start with '/'"))
            }
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_rejects_parent_slug_with_trailing_slash() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("parent/".to_string());

        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => {
                assert!(msg.contains("Parent slug must not end with '/'"))
            }
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_trims_parent_slug() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("  parent-doc  ".to_string());

        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert_eq!(doc.parent_slug.as_deref(), Some("parent-doc"));
    }

    #[tokio::test]
    async fn test_ingest_blank_parent_slug_is_treated_as_absent() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "docs/hello");
        request.parent_slug = Some("   ".to_string());

        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert_eq!(doc.parent_slug, None);
    }

    #[tokio::test]
    async fn a_trailing_slash_slug_is_stored_without_it_under_its_parent() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // What older lekton-sync releases sent for `team/handbook/index.md`.
        let mut request = make_request("valid-token", "team/handbook/");
        request.parent_slug = Some("team/handbook".to_string());
        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("team/handbook").await.unwrap().unwrap();
        assert_eq!(doc.parent_slug.as_deref(), Some("team"));
        assert!(repo.find_by_slug("team/handbook/").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_top_level_trailing_slash_slug_becomes_a_root_page() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut request = make_request("valid-token", "handbook/");
        request.parent_slug = Some("handbook".to_string());
        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("handbook").await.unwrap().unwrap();
        assert_eq!(doc.parent_slug, None);
    }

    // ── Scoped token tests ───────────────────────────────────────────────

    #[tokio::test]
    async fn test_ingest_scoped_token_success() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let scoped = make_scoped_token("scoped-secret", vec!["docs/*"]);
        let token_repo = MockServiceTokenRepo::with_token(scoped);
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        let request = make_request("scoped-secret", "docs/hello");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_ingest_scoped_token_out_of_scope() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let scoped = make_scoped_token("scoped-secret", vec!["protocols/*"]);
        let token_repo = MockServiceTokenRepo::with_token(scoped);
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        let request = make_request("scoped-secret", "docs/hello");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Forbidden(msg) => assert!(msg.contains("scope")),
            other => panic!("Expected Forbidden error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_rejects_links_to_assets_outside_the_token_scope() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let scoped = make_scoped_token("scoped-secret", vec!["docs/*"]);
        let token_repo = MockServiceTokenRepo::with_token(scoped);
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        // Referencing an asset grants its readers access, so a document may only
        // link assets its token could have uploaded.
        let mut request = make_request("scoped-secret", "docs/hello");
        request.content =
            "[report](/api/v1/assets/attachments/private/payroll/report.pdf)".to_string();
        match process_ingest(&ctx, request).await {
            Err(AppError::Forbidden(msg)) => assert!(msg.contains("attachments/private")),
            other => panic!("Expected Forbidden error, got: {:?}", other.map(|_| ())),
        }
        assert!(repo.find_by_slug("docs/hello").await.unwrap().is_none());

        let mut request = make_request("scoped-secret", "docs/hello");
        request.content = "![diagram](/api/v1/assets/attachments/docs/hello/a.png)".to_string();
        assert!(process_ingest(&ctx, request).await.is_ok());
    }

    #[tokio::test]
    async fn test_ingest_legacy_token_bypasses_scopes() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new(); // no scoped tokens
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        // Using the legacy token should work for any slug
        let request = make_request("legacy-token", "any/slug/here");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_ingest_inactive_token_rejected() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let mut scoped = make_scoped_token("inactive-secret", vec!["docs/*"]);
        scoped.is_active = false;
        let token_repo = MockServiceTokenRepo::with_token(scoped);
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        let request = make_request("inactive-secret", "docs/hello");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Auth(msg) => assert!(msg.contains("deactivated")),
            other => panic!("Expected Auth error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_read_only_token_rejected() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let mut scoped = make_scoped_token("readonly-secret", vec!["docs/*"]);
        scoped.can_write = false;
        let token_repo = MockServiceTokenRepo::with_token(scoped);
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("legacy-token"));

        let request = make_request("readonly-secret", "docs/hello");
        let result = process_ingest(&ctx, request).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Forbidden(msg) => assert!(msg.contains("write permission")),
            other => panic!("Expected Forbidden error, got: {:?}", other),
        }
    }

    // ── Content hash tests ───────────────────────────────────────────────

    #[tokio::test]
    async fn test_ingest_unchanged_content_skips_upload() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest
        let request1 = make_request("valid-token", "docs/hello");
        let r1 = process_ingest(&ctx, request1).await.unwrap();
        assert!(r1.response.changed);
        assert_eq!(
            storage.put_count.load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        // Second ingest with identical content and metadata
        let request2 = make_request("valid-token", "docs/hello");
        let r2 = process_ingest(&ctx, request2).await.unwrap();
        assert!(!r2.response.changed);
        // S3 upload should NOT have happened again
        assert_eq!(
            storage.put_count.load(std::sync::atomic::Ordering::Relaxed),
            1
        );
    }

    #[tokio::test]
    async fn test_ingest_changed_content_uploads() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest
        let request1 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request1).await.unwrap();

        // Second ingest with different content
        let mut request2 = make_request("valid-token", "docs/hello");
        request2.content = "# Updated\nNew content".to_string();
        let r2 = process_ingest(&ctx, request2).await.unwrap();
        assert!(r2.response.changed);
        // 3 puts: initial upload + history copy + new upload
        assert_eq!(
            storage.put_count.load(std::sync::atomic::Ordering::Relaxed),
            3
        );
    }

    #[tokio::test]
    async fn test_ingest_same_content_different_metadata_updates_db() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest
        let request1 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request1).await.unwrap();

        // Second ingest: same content, different title
        let mut request2 = make_request("valid-token", "docs/hello");
        request2.title = "New Title".to_string();
        let r2 = process_ingest(&ctx, request2).await.unwrap();
        assert!(r2.response.changed);
        // S3 upload should NOT happen (content is the same)
        assert_eq!(
            storage.put_count.load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        // But DB should be updated with new title
        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert_eq!(doc.title, "New Title");
    }

    #[tokio::test]
    async fn test_ingest_stores_content_hash() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(doc.content_hash.is_some());
        assert!(doc.content_hash.unwrap().starts_with("sha256:"));
    }

    #[tokio::test]
    async fn test_ingest_stores_metadata_hash() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        assert!(doc.metadata_hash.is_some());
        assert!(doc.metadata_hash.as_ref().unwrap().starts_with("sha256:"));

        // metadata_hash must differ from content_hash (they cover different input)
        assert_ne!(doc.metadata_hash, doc.content_hash);
    }

    #[tokio::test]
    async fn test_ingest_metadata_hash_changes_when_access_level_changes() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request1 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request1).await.unwrap();
        let hash1 = repo
            .find_by_slug("docs/hello")
            .await
            .unwrap()
            .unwrap()
            .metadata_hash
            .unwrap();

        let mut request2 = make_request("valid-token", "docs/hello");
        request2.access_level = "public".to_string();
        process_ingest(&ctx, request2).await.unwrap();
        let hash2 = repo
            .find_by_slug("docs/hello")
            .await
            .unwrap()
            .unwrap()
            .metadata_hash
            .unwrap();

        assert_ne!(
            hash1, hash2,
            "metadata_hash must change when access_level changes"
        );
    }

    #[tokio::test]
    async fn test_ingest_metadata_hash_stable_when_nothing_changes() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let request1 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request1).await.unwrap();
        let hash1 = repo
            .find_by_slug("docs/hello")
            .await
            .unwrap()
            .unwrap()
            .metadata_hash
            .unwrap();

        // Second ingest with identical data — unchanged, no DB write
        let request2 = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, request2).await.unwrap();
        let hash2 = repo
            .find_by_slug("docs/hello")
            .await
            .unwrap()
            .unwrap()
            .metadata_hash
            .unwrap();

        assert_eq!(
            hash1, hash2,
            "metadata_hash must be stable when nothing changes"
        );
    }

    #[tokio::test]
    async fn test_ingest_cross_source_overwrite_is_rejected() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest: source-a claims docs/shared
        let mut req_a = make_request("valid-token", "docs/shared");
        req_a.source_id = "source-a".to_string();
        process_ingest(&ctx, req_a).await.unwrap();

        // Second ingest: source-b tries to overwrite docs/shared → must be rejected
        let mut req_b = make_request("valid-token", "docs/shared");
        req_b.source_id = "source-b".to_string();
        let result = process_ingest(&ctx, req_b).await;
        match result.unwrap_err() {
            AppError::Forbidden(msg) => assert!(msg.contains("source-a")),
            other => panic!("Expected Forbidden, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_cross_source_is_rejected_in_another_release() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut req_a = make_request("valid-token", "docs/shared");
        req_a.source_id = "source-a".to_string();
        req_a.release = Some("1.0".to_string());
        process_ingest(&ctx, req_a).await.unwrap();

        for release in [None, Some("2.0".to_string())] {
            let mut req_b = make_request("valid-token", "docs/shared");
            req_b.source_id = "source-b".to_string();
            req_b.release = release;
            let result = process_ingest(&ctx, req_b).await;
            assert!(matches!(result, Err(AppError::Forbidden(m)) if m.contains("source-a")));
        }
    }

    #[tokio::test]
    async fn test_ingest_cross_source_allowed_after_archive() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // source-a creates docs/migrated, then it gets archived
        let mut req_a = make_request("valid-token", "docs/migrated");
        req_a.source_id = "source-a".to_string();
        process_ingest(&ctx, req_a).await.unwrap();
        repo.set_archived("docs/migrated", None, true)
            .await
            .unwrap();

        // source-b can now claim the slug (the document was archived by source-a)
        let mut req_b = make_request("valid-token", "docs/migrated");
        req_b.source_id = "source-b".to_string();
        let result = process_ingest(&ctx, req_b).await;
        assert!(
            result.is_ok(),
            "source-b should be able to claim an archived slug"
        );
    }

    /// Regression tests for BUG-4: is_hidden, order, and parent_slug must be clearable via ingest.
    /// Previously a "keep old value" fallback made these fields impossible to unset.
    #[tokio::test]
    async fn test_ingest_clears_is_hidden_when_request_says_false() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        // First ingest: hidden doc
        let mut req = make_request("valid-token", "docs/hidden");
        req.is_hidden = true;
        process_ingest(&ctx, req).await.unwrap();
        let doc = repo.find_by_slug("docs/hidden").await.unwrap().unwrap();
        assert!(
            doc.is_hidden,
            "document should be hidden after first ingest"
        );

        // Second ingest: un-hide
        let mut req2 = make_request("valid-token", "docs/hidden");
        req2.is_hidden = false;
        process_ingest(&ctx, req2).await.unwrap();
        let doc2 = repo.find_by_slug("docs/hidden").await.unwrap().unwrap();
        assert!(!doc2.is_hidden, "is_hidden must be clearable via ingest");
    }

    #[tokio::test]
    async fn test_ingest_clears_order_when_request_sends_zero() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut req = make_request("valid-token", "docs/ordered");
        req.order = 5;
        process_ingest(&ctx, req).await.unwrap();
        let doc = repo.find_by_slug("docs/ordered").await.unwrap().unwrap();
        assert_eq!(doc.order, 5);

        // Reset order to 0
        let mut req2 = make_request("valid-token", "docs/ordered");
        req2.order = 0;
        process_ingest(&ctx, req2).await.unwrap();
        let doc2 = repo.find_by_slug("docs/ordered").await.unwrap().unwrap();
        assert_eq!(doc2.order, 0, "order must be clearable to 0 via ingest");
    }

    #[tokio::test]
    async fn test_ingest_clears_parent_slug_when_request_sends_none() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut req = make_request("valid-token", "docs/child");
        req.parent_slug = Some("docs/parent".to_string());
        process_ingest(&ctx, req).await.unwrap();
        let doc = repo.find_by_slug("docs/child").await.unwrap().unwrap();
        assert_eq!(doc.parent_slug.as_deref(), Some("docs/parent"));

        // Remove parent
        let mut req2 = make_request("valid-token", "docs/child");
        req2.parent_slug = None;
        process_ingest(&ctx, req2).await.unwrap();
        let doc2 = repo.find_by_slug("docs/child").await.unwrap().unwrap();
        assert!(
            doc2.parent_slug.is_none(),
            "parent_slug must be clearable via ingest"
        );
    }

    /// Shared wire vector with `cli/src/hash.rs::document_metadata_hash_wire_vector`.
    /// If the canonical string format ever changes on one side, this test catches it.
    #[cfg(feature = "ssr")]
    #[test]
    fn document_metadata_hash_wire_vector() {
        let got = compute_metadata_hash(MetadataHashInput {
            title: "Test Doc",
            summary: Some("A test document"),
            access_level: "internal",
            service_owner: "platform",
            tags: &["rust".to_string(), "web".to_string()],
            parent_slug: Some("guides"),
            order: 5,
            is_hidden: false,
        });
        assert_eq!(
            got, "sha256:zwiTusSDUfQZa8E3I2cGxlQ21XSoiQW4u3R8GgXT0bc",
            "document metadata hash wire contract with CLI"
        );
    }

    // ── S3 key derivation ────────────────────────────────────────────────

    #[test]
    fn unversioned_documents_keep_the_historical_key() {
        assert_eq!(
            document_s3_key("guides/intro", None),
            "docs/guides_intro.md",
            "changing the key for unversioned documents would orphan every stored object"
        );
    }

    /// The bug this guards: with a slug-only key, publishing 1.2.0 would
    /// overwrite the body that the 1.0.0 row still points at.
    #[test]
    fn releases_of_one_slug_get_distinct_keys() {
        let a = document_s3_key("api/auth", Some("1.0.0"));
        let b = document_s3_key("api/auth", Some("1.2.0"));

        assert_ne!(a, b, "two releases must never share one S3 object");
        assert_eq!(a, "docs/api_auth@1.0.0.md");
        assert_eq!(b, "docs/api_auth@1.2.0.md");
    }

    #[test]
    fn the_same_release_of_a_slug_is_stable() {
        assert_eq!(
            document_s3_key("api/auth", Some("1.0.0")),
            document_s3_key("api/auth", Some("1.0.0")),
            "re-ingesting a release must target the same object, not accumulate copies"
        );
    }

    /// Release tags are free-form, so a slash in one must not create a nested
    /// key that collides with another document's path.
    #[test]
    fn slashes_in_a_release_tag_are_flattened() {
        assert_eq!(
            document_s3_key("api/auth", Some("release/2024-06")),
            "docs/api_auth@release_2024-06.md"
        );
    }

    /// Records every `set_release_references` call, so tests can see which
    /// document references were attached to or detached from assets.
    #[derive(Default)]
    struct ReferenceRecordingAssetRepo {
        calls: Mutex<Vec<(crate::db::models::DocumentReference, Vec<String>)>>,
    }

    #[async_trait]
    impl crate::db::asset_repository::AssetRepository for ReferenceRecordingAssetRepo {
        async fn create_or_update(&self, _: Asset) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_key(&self, _: &str) -> Result<Option<Asset>, AppError> {
            Ok(None)
        }
        async fn find_by_keys(&self, _: &[String]) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_all(&self) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn list_by_prefix(&self, _: &str) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
        async fn delete(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn update_extraction(&self, _: &str, _: ExtractionUpdate) -> Result<(), AppError> {
            Ok(())
        }
        async fn set_release_references(
            &self,
            source: &crate::db::models::DocumentReference,
            keys: &[String],
        ) -> Result<Vec<String>, AppError> {
            self.calls
                .lock()
                .unwrap()
                .push((source.clone(), keys.to_vec()));
            // The old slug's reference is what the rename detaches.
            Ok(if keys.is_empty() {
                vec!["assets/old.pdf".to_string()]
            } else {
                vec![]
            })
        }
        async fn list_unfinished_extractions(&self) -> Result<Vec<Asset>, AppError> {
            Ok(vec![])
        }
    }

    #[tokio::test]
    async fn test_slug_rename_removes_old_slug_from_indexes_and_asset_references() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        let asset_repo = ReferenceRecordingAssetRepo::default();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        ctx.search = Some(&search);
        ctx.rag = Some(&rag);
        ctx.asset_repo = &asset_repo;

        let mut first = make_request("valid-token", "docs/old-name");
        first.source_path = "docs/guide.md".to_string();
        process_ingest(&ctx, first).await.unwrap();

        // Same source file, new slug: an in-place rename.
        let mut renamed = make_request("valid-token", "docs/new-name");
        renamed.source_path = "docs/guide.md".to_string();
        let outcome = process_ingest(&ctx, renamed).await.unwrap();

        assert!(outcome.response.indexed);
        assert_eq!(search.indexed(), vec!["docs/old-name", "docs/new-name"]);
        assert_eq!(search.deleted(), vec!["docs/old-name"]);
        assert_eq!(rag.deleted(), vec!["docs/old-name"]);
        let calls = asset_repo.calls.lock().unwrap().clone();
        assert!(
            calls.contains(&(
                crate::db::models::DocumentReference::new("docs/old-name", None),
                vec![]
            )),
            "the old slug must be detached from every asset, got {calls:?}"
        );
        // Assets that lost the old slug's reference get their ACL recomputed.
        assert!(outcome
            .assets_to_recompute
            .contains(&"assets/old.pdf".to_string()));
    }

    #[tokio::test]
    async fn test_rename_refuses_a_document_outside_token_scope() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        // Team B's page, published under source "team-b".
        let legacy_tokens = MockServiceTokenRepo::new();
        let legacy_ctx = make_ctx(&repo, &storage, &legacy_tokens, Some("valid-token"));
        let mut original = make_request("valid-token", "team-b/guide");
        original.source_id = "team-b".to_string();
        original.source_path = "docs/guide.md".to_string();
        process_ingest(&legacy_ctx, original).await.unwrap();

        // Team A's token covers only team-a/*, but names team B's source and file.
        let scoped =
            MockServiceTokenRepo::with_token(make_scoped_token("team-a-token", vec!["team-a/*"]));
        let ctx = make_ctx(&repo, &storage, &scoped, None);
        let mut hijack = make_request("team-a-token", "team-a/guide");
        hijack.source_id = "team-b".to_string();
        hijack.source_path = "docs/guide.md".to_string();
        hijack.content = "# Replaced by team A".to_string();

        match process_ingest(&ctx, hijack).await {
            Err(AppError::Forbidden(msg)) => {
                assert!(
                    !msg.contains("team-b/guide"),
                    "must not disclose the slug: {msg}"
                )
            }
            other => panic!("Expected Forbidden, got: {:?}", other.map(|_| ())),
        }
        let original = repo.find_by_slug("team-b/guide").await.unwrap();
        assert!(original.is_some_and(|d| !d.is_archived));
        assert!(repo.find_by_slug("team-a/guide").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_slug_rename_with_new_content_deletes_the_old_body() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));

        let mut first = make_request("valid-token", "docs/old-name");
        first.source_path = "docs/guide.md".to_string();
        process_ingest(&ctx, first).await.unwrap();

        // Renamed and edited in one sync: the body moves to the new slug's key.
        let mut renamed = make_request("valid-token", "docs/new-name");
        renamed.source_path = "docs/guide.md".to_string();
        renamed.content = "# Hello\nEdited".to_string();
        process_ingest(&ctx, renamed).await.unwrap();

        let doc = repo.find_by_slug("docs/new-name").await.unwrap().unwrap();
        assert_eq!(doc.s3_key, "docs/docs_new-name.md");
        let objects = storage.objects.lock().unwrap();
        assert!(objects.contains_key("docs/docs_new-name.md"));
        assert!(
            !objects.contains_key("docs/docs_old-name.md"),
            "no row owns the old body any more, so it must not be left behind"
        );
    }

    /// A rename leaves the body at the key of the old slug. Uploads that do not
    /// write it again must keep pointing there.
    #[tokio::test]
    async fn a_renamed_page_keeps_its_text_until_its_content_changes() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let mut page = make_request("valid-token", "docs/old-name");
        page.source_path = "docs/guide.md".to_string();
        process_ingest(&ctx, page.clone()).await.unwrap();
        page.slug = "docs/new-name".to_string();
        process_ingest(&ctx, page.clone()).await.unwrap();
        let mut retitled = page.clone();
        retitled.title = "New title".to_string();

        // Archived, then back unchanged; then only its title changes.
        repo.set_archived("docs/new-name", None, true)
            .await
            .unwrap();
        for upload in [page, retitled] {
            let expected = upload.content.clone().into_bytes();
            process_ingest(&ctx, upload).await.unwrap();
            let doc = repo.find_by_slug("docs/new-name").await.unwrap().unwrap();
            assert!(!doc.is_archived);
            let body = storage.get_object(&doc.s3_key).await.unwrap();
            assert_eq!(body, Some(expected), "{}", doc.title);
        }
    }

    /// Older versions pointed a renamed page at a key they never wrote.
    #[tokio::test]
    async fn an_upload_with_unchanged_content_restores_a_lost_body() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        let mut page = make_request("valid-token", "docs/hello");
        process_ingest(&ctx, page.clone()).await.unwrap();
        storage.objects.lock().unwrap().clear();

        page.title = "New title".to_string();
        process_ingest(&ctx, page.clone()).await.unwrap();

        let doc = repo.find_by_slug("docs/hello").await.unwrap().unwrap();
        let body = storage.get_object(&doc.s3_key).await.unwrap();
        assert_eq!(body, Some(page.content.into_bytes()));
    }

    #[tokio::test]
    async fn test_hidden_document_is_removed_from_search_and_rag_instead_of_indexed() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let search = crate::test_utils::RecordingSearch::default();
        let rag = crate::test_utils::RecordingRag::default();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        ctx.search = Some(&search);
        ctx.rag = Some(&rag);

        process_ingest(&ctx, make_request("valid-token", "docs/page"))
            .await
            .unwrap();

        // The document becomes hidden: its entries must go.
        let mut hidden = make_request("valid-token", "docs/page");
        hidden.is_hidden = true;
        let outcome = process_ingest(&ctx, hidden).await.unwrap();

        assert!(outcome.response.indexed);
        assert_eq!(search.indexed(), vec!["docs/page"], "indexed once, visible");
        assert_eq!(rag.indexed(), vec!["docs/page"]);
        assert_eq!(search.deleted(), vec!["docs/page"]);
        assert_eq!(rag.deleted(), vec!["docs/page"]);
        let doc = repo.find_by_slug("docs/page").await.unwrap().unwrap();
        assert!(doc.is_hidden);
        assert!(!doc.needs_reindex);
    }

    #[tokio::test]
    async fn test_failed_rag_index_after_an_access_change_drops_the_old_chunks() {
        let storage = MockStorage::new();
        let repo = MockRepo::new();
        let token_repo = MockServiceTokenRepo::new();
        let rag = crate::test_utils::RecordingRag::default();
        let mut ctx = make_ctx(&repo, &storage, &token_repo, Some("valid-token"));
        ctx.rag = Some(&rag);

        let mut public = make_request("valid-token", "docs/page");
        public.access_level = "public".to_string();
        process_ingest(&ctx, public).await.unwrap();

        // Narrowed to internal while embedding fails: the public chunks would
        // stay retrievable by everyone, so they go.
        rag.fail_index
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let outcome = process_ingest(&ctx, make_request("valid-token", "docs/page"))
            .await
            .unwrap();
        assert!(!outcome.response.indexed);
        assert_eq!(rag.deleted(), vec!["docs/page"]);
        assert!(
            repo.find_by_slug("docs/page")
                .await
                .unwrap()
                .unwrap()
                .needs_reindex
        );

        // Same access, new body, still failing: the old chunks stay.
        let mut changed = make_request("valid-token", "docs/page");
        changed.content = "# Hello\nAgain".to_string();
        process_ingest(&ctx, changed).await.unwrap();
        assert_eq!(rag.deleted(), vec!["docs/page"]);
    }
}
