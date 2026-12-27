//! `POST /api/v1/releases/promote` — move a source's `latest` alias.
//!
//! Called by `lekton-sync --latest` *after* the documents have been uploaded, so
//! the alias only ever moves onto a fully published release. Promoting first
//! would leave readers on a half-uploaded one if the run failed partway.

use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::{
    api::publication_audit::PublicationAudit, db::audit_repository::PublicationOperation,
    error::AppError,
};

/// Request payload for `POST /api/v1/releases/promote`.
#[derive(Debug, Deserialize)]
pub struct PromoteReleaseRequest {
    /// Service authentication token (legacy or scoped).
    pub service_token: String,
    /// The source whose alias should move.
    pub source_id: String,
    /// The release to alias as `latest`. Must already be published.
    pub release: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct PromoteReleaseResponse {
    pub source_id: String,
    pub release: String,
    /// Documents whose `is_latest` flag changed, and which are therefore marked
    /// stale for search and RAG.
    pub reindex_pending: usize,
}

/// Request payload for `POST /api/v1/releases/finalize`.
#[derive(Debug, Deserialize)]
pub struct FinalizeReleaseRequest {
    pub service_token: String,
    pub source_id: String,
    pub release: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct FinalizeReleaseResponse {
    pub source_id: String,
    pub release: String,
    /// Slugs archived because this was the source's first release, superseding
    /// the unversioned set it used to publish. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub superseded_unversioned: Vec<String>,
    /// `true` when finalization also aliased this release as `latest`, because
    /// the source had no alias yet.
    pub became_latest: bool,
    /// Documents search and RAG are being updated for: those whose `latest`
    /// membership changed when `became_latest`, or those an interrupted
    /// finalization of this release left behind.
    pub reindex_pending: usize,
}

#[cfg(feature = "ssr")]
fn incomplete_release_documents(
    expected: &[crate::db::release_repository::ReleaseDocumentExpectation],
    documents: &[crate::db::models::Document],
) -> Vec<String> {
    expected
        .iter()
        .filter(|expectation| {
            !documents.iter().any(|document| {
                document.slug == expectation.slug
                    && document.source_path.as_deref() == Some(expectation.source_path.as_str())
                    && document.content_hash.as_deref() == Some(expectation.content_hash.as_str())
                    && expectation
                        .metadata_hash
                        .as_deref()
                        .is_none_or(|hash| document.metadata_hash.as_deref() == Some(hash))
            })
        })
        .map(|expectation| expectation.slug.clone())
        .collect()
}

/// The refusal names no slug: the documents are read from the server, for a
/// source the caller merely named.
#[cfg(feature = "ssr")]
pub(crate) fn ensure_documents_in_scope(
    documents: &[crate::db::models::Document],
    scopes: &[String],
) -> Result<(), AppError> {
    if documents
        .iter()
        .any(|document| !crate::api::sync::scope_matches_any(&document.slug, scopes))
    {
        return Err(AppError::Forbidden(
            "Token scopes do not cover every document of this source".into(),
        ));
    }
    Ok(())
}

/// Held while a finalization or a promotion decides and moves `latest`. The
/// alias, its backlog and the `is_latest` flags are separate writes: interleaved
/// with another promotion's they could undo it, or leave no page `latest`.
///
/// shortcut: one lock per process for all sources, as promotions are rare; move
/// it to MongoDB if Lekton ever runs several replicas.
#[cfg(feature = "ssr")]
static MOVING_LATEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Verify a staged manifest and publish it to the release catalogue.
///
/// Returns the response plus the slugs the caller feeds to
/// [`reindex_promoted`], as [`process_promote_release`] does.
#[cfg(feature = "ssr")]
pub async fn process_finalize_release(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    service_token_repo: &dyn crate::db::service_token_repository::ServiceTokenRepository,
    legacy_token: Option<&str>,
    request: FinalizeReleaseRequest,
) -> Result<(FinalizeReleaseResponse, Vec<String>), AppError> {
    let scopes = crate::api::sync::validate_sync_token(
        service_token_repo,
        legacy_token,
        &request.service_token,
    )
    .await?;

    // A release is source-wide: the first one archives the source's unversioned
    // set and makes every later sync of it name a release. So the token has to
    // cover the whole source, and is checked before anything is written.
    let source_documents = repo.find_all_by_source_id(&request.source_id).await?;
    ensure_documents_in_scope(&source_documents, &scopes)?;

    let staged = release_repo
        .find(&request.source_id, &request.release)
        .await?
        .ok_or_else(|| {
            AppError::BadRequest(format!(
                "release '{}' is not staged for source '{}'",
                request.release, request.source_id
            ))
        })?;

    if staged
        .expected_documents
        .iter()
        .any(|expectation| !crate::api::sync::scope_matches_any(&expectation.slug, &scopes))
    {
        return Err(AppError::Forbidden(
            "Token scopes do not cover every document of this release".into(),
        ));
    }

    let documents = repo
        .find_all_by_source_id_and_release(&request.source_id, Some(&request.release))
        .await?;
    ensure_documents_in_scope(&documents, &scopes)?;

    let incomplete = incomplete_release_documents(&staged.expected_documents, &documents);
    if !incomplete.is_empty() {
        return Err(AppError::BadRequest(format!(
            "release '{}' is incomplete; missing or stale documents: {}",
            request.release,
            incomplete.join(", ")
        )));
    }

    let _moving_latest = MOVING_LATEST.lock().await;
    release_repo
        .finalize(&request.source_id, &request.release)
        .await?;

    // Everything below happens only for a source's *first* finalized release,
    // and only now that the manifest above has been verified: this is the
    // transition from "publishes one unversioned set" to "publishes releases".
    let published = release_repo.list_by_source(&request.source_id).await?;
    let is_first_release = published.len() == 1;

    // The unversioned set is unreachable from here on, because readers of this
    // source resolve through releases. Archive rather than delete, so the rows
    // stay recoverable. Deferred to finalization on purpose: doing it during sync
    // would take the previously-live documents down even when the uploads that
    // were meant to replace them failed.
    let mut superseded_unversioned = Vec::new();
    if is_first_release {
        // Only what the scope check above covered: nothing after `finalize` may
        // fail on scopes, or the release would stay published halfway.
        for document in source_documents
            .into_iter()
            .filter(|document| document.release.is_none())
        {
            repo.set_archived(&document.slug, None, true).await?;
            superseded_unversioned.push(document.slug);
        }
        superseded_unversioned.sort();
        if !superseded_unversioned.is_empty() {
            tracing::info!(
                source_id = %request.source_id,
                count = superseded_unversioned.len(),
                "first release supersedes the source's unversioned documents; archived"
            );
        }
    }

    // A release nothing aliases resolves for nobody: unpinned readers, search and
    // RAG all follow `latest`. So the first release a source publishes becomes
    // `latest` — otherwise `--version` without `--latest` would archive the
    // unversioned set above and leave the source with no reachable documents at
    // all. Later releases still need an explicit `--latest`, which is the point
    // of tagging them.
    let latest = release_repo.latest(&request.source_id).await?;
    let became_latest = latest.is_none();
    // An attempt that failed after moving the alias left its backlog behind, and
    // nothing else resumes it: the retry has to complete the promotion.
    let interrupted = latest.as_deref() == Some(request.release.as_str())
        && !release_repo
            .pending_reindex(&request.source_id)
            .await?
            .is_empty();
    let mut pending = Vec::new();
    if became_latest || interrupted {
        pending =
            promote_to_latest(repo, release_repo, &request.source_id, &request.release).await?;
    }

    Ok((
        FinalizeReleaseResponse {
            source_id: request.source_id,
            release: request.release,
            superseded_unversioned,
            became_latest,
            reindex_pending: pending.len(),
        },
        pending,
    ))
}

/// Move a source's `latest` alias onto `release` and bring the denormalized
/// `is_latest` flags in line, returning the slugs whose search and RAG state has
/// to be reconciled.
///
/// The alias moves first (a single atomic write), then the flags. If the second
/// step failed, the flags would be repaired by re-running the promotion — whereas
/// flags without an alias would leave the two disagreeing with nothing to
/// reconcile them.
///
/// Shared by explicit promotion and by the implicit one that finalization
/// performs for a source's first release, so both record the same backlog.
#[cfg(feature = "ssr")]
async fn promote_to_latest(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    source_id: &str,
    release: &str,
) -> Result<Vec<String>, AppError> {
    // Slugs left over by an earlier promotion whose re-indexing never completed.
    // Read before the alias moves: a read failing afterwards would leave the
    // release live with nobody updating search and RAG.
    let mut pending = release_repo.pending_reindex(source_id).await?;

    // The backlog has to be durable *before* the flags move, because afterwards
    // the two sets are no longer distinguishable by `is_latest`. Computed
    // exactly, so promoting a release does not re-embed every document the
    // source has ever published.
    let affected = repo.affected_by_promotion(source_id, release).await?;

    release_repo
        .set_latest_with_pending(source_id, release, &affected)
        .await?;
    repo.promote_release(source_id, release).await?;

    pending.extend(affected);
    pending.sort();
    pending.dedup();
    Ok(pending)
}

/// Core promotion logic — separated from the HTTP layer for testability.
///
/// Returns the response plus the slugs whose `latest` membership changed, which
/// the caller feeds to [`reindex_promoted`].
#[cfg(feature = "ssr")]
pub async fn process_promote_release(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    service_token_repo: &dyn crate::db::service_token_repository::ServiceTokenRepository,
    legacy_token: Option<&str>,
    request: PromoteReleaseRequest,
) -> Result<(PromoteReleaseResponse, Vec<String>), AppError> {
    // Promotion is a write, so reuse the sync token rules (must have can_write).
    let scopes = crate::api::sync::validate_sync_token(
        service_token_repo,
        legacy_token,
        &request.service_token,
    )
    .await?;

    // Refuse to alias a release nobody published: otherwise a typo would point
    // `latest` at nothing and hide the whole source.
    let published = release_repo.list_by_source(&request.source_id).await?;
    if !published.iter().any(|r| r.release == request.release) {
        return Err(AppError::BadRequest(format!(
            "release '{}' is not published for source '{}'",
            request.release, request.source_id
        )));
    }

    let target_documents = repo
        .find_all_by_source_id_and_release(&request.source_id, Some(&request.release))
        .await?;
    ensure_documents_in_scope(&target_documents, &scopes)?;

    let source_documents = repo.find_all_by_source_id(&request.source_id).await?;
    ensure_documents_in_scope(&source_documents, &scopes)?;

    let _moving_latest = MOVING_LATEST.lock().await;
    let pending =
        promote_to_latest(repo, release_repo, &request.source_id, &request.release).await?;

    Ok((
        PromoteReleaseResponse {
            source_id: request.source_id,
            release: request.release,
            reindex_pending: pending.len(),
        },
        pending,
    ))
}

#[cfg(feature = "ssr")]
async fn begin_release<'a>(
    state: &'a crate::app::AppState,
    operation: PublicationOperation,
    source_id: &str,
    release: &str,
    raw_token: &str,
) -> Result<PublicationAudit<'a>, AppError> {
    if !state.features.doc_versioning {
        return Err(AppError::BadRequest(
            "documentation versioning is disabled on this instance".into(),
        ));
    }
    let token = crate::api::token_validation::resolve_service_token(
        state.service_token_repo.as_ref(),
        state.service_token.as_deref(),
        raw_token,
    )
    .await?;
    let audit = PublicationAudit::new(
        state.audit_repo.as_ref(),
        token.id.as_deref().unwrap_or("legacy"),
        operation,
        source_id,
        Some(release),
    );
    let checks = async {
        crate::api::ingest_jobs::check_source_idle(state, source_id).await?;
        crate::api::source_binding::ensure_publisher(
            crate::api::source_binding::bindings(state),
            state.service_token_repo.as_ref(),
            source_id,
            token.id.as_deref(),
        )
        .await
    }
    .await;
    audit.begin(checks).await?;
    Ok(audit)
}

/// Axum handler for `POST /api/v1/releases/finalize`.
#[cfg(feature = "ssr")]
pub async fn finalize_release_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<FinalizeReleaseRequest>,
) -> Result<axum::Json<FinalizeReleaseResponse>, AppError> {
    let audit = begin_release(
        &state,
        PublicationOperation::FinalizeRelease,
        &request.source_id,
        &request.release,
        &request.service_token,
    )
    .await?;
    let result = process_finalize_release(
        state.document_repo.as_ref(),
        state.release_repo.as_ref(),
        state.service_token_repo.as_ref(),
        state.service_token.as_deref(),
        request,
    )
    .await;
    // Finalizing a source's first release also aliases it, which makes the same
    // index reconciliation due as an explicit promotion: the superseded
    // unversioned entries have to leave search and RAG, and the slugs the new
    // release ships have to enter them. Started before awaiting the audit, for
    // the reason given in `promote_release_handler`.
    if let Ok((response, pending)) = &result {
        spawn_promotion_reindex(&state, response.source_id.clone(), pending.clone());
    }
    let (response, _) = audit.complete(result, |_| None).await?;

    Ok(axum::Json(response))
}

/// Finish the search and RAG updates that a previous run left behind, so that a
/// restart does not leave them on the old release until the next promotion.
///
/// Whatever fails again stays in the backlog for the next start.
#[cfg(feature = "ssr")]
pub async fn resume_promotion_reindexes(state: &crate::app::AppState) {
    let sources = match state.release_repo.sources_pending_reindex().await {
        Ok(sources) => sources,
        Err(e) => {
            tracing::warn!("cannot list the search updates to resume: {e}");
            return;
        }
    };
    for source_id in sources {
        match resumable_backlog(
            state.document_repo.as_ref(),
            state.release_repo.as_ref(),
            &source_id,
        )
        .await
        {
            Ok(slugs) => {
                tracing::info!(source_id = %source_id, count = slugs.len(), "resuming the search update of a release");
                reindex_promoted(
                    state.document_repo.as_ref(),
                    state.release_repo.as_ref(),
                    &source_id,
                    state.storage_client.as_ref(),
                    state.search_service.as_deref(),
                    state.rag_service.as_deref(),
                    &slugs,
                )
                .await;
            }
            Err(e) => {
                tracing::warn!(source_id = %source_id, "cannot resume the search update of a release: {e}");
            }
        }
    }
}

/// The backlog of `source_id`, unless its promotion stopped between moving the
/// alias and the flags: indexing by the old flags would clear the backlog and
/// keep the previous release. Not repaired here, as another server process may
/// be the one promoting: publishing the release again completes it.
#[cfg(feature = "ssr")]
async fn resumable_backlog(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    source_id: &str,
) -> Result<Vec<String>, AppError> {
    let _moving_latest = MOVING_LATEST.lock().await;
    if let Some(latest) = release_repo.latest(source_id).await? {
        let mismatched = repo.affected_by_promotion(source_id, &latest).await?;
        if !mismatched.is_empty() {
            return Err(AppError::Internal(format!(
                "promotion of '{latest}' did not complete; publish that release again"
            )));
        }
    }
    release_repo.pending_reindex(source_id).await
}

/// Run [`reindex_promoted`] detached.
///
/// It re-embeds documents, which can take far longer than the CLI is willing to
/// wait on a tag operation. `needs_reindex` and the alias backlog stay set until
/// it succeeds, so nothing is lost if this task dies.
#[cfg(feature = "ssr")]
fn spawn_promotion_reindex(state: &crate::app::AppState, source_id: String, slugs: Vec<String>) {
    if slugs.is_empty() {
        return;
    }
    let repo = state.document_repo.clone();
    let release_repo = state.release_repo.clone();
    let storage = state.storage_client.clone();
    let search = state.search_service.clone();
    let rag = state.rag_service.clone();
    tokio::spawn(async move {
        reindex_promoted(
            repo.as_ref(),
            release_repo.as_ref(),
            &source_id,
            storage.as_ref(),
            search.as_deref(),
            rag.as_deref(),
            &slugs,
        )
        .await;
    });
}

/// Held while one slug is read, indexed and acknowledged. A slower run would
/// otherwise put the release it read earlier over the one a later run indexed.
///
/// shortcut: per process, like [`MOVING_LATEST`].
#[cfg(feature = "ssr")]
static RECONCILING_SLUG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Bring search and RAG in line with a promotion, for the documents whose
/// `latest` membership changed.
///
/// Only `latest` is indexed, so moving the alias makes the index stale in two
/// ways at once, and both have to be handled per slug:
/// - a slug the new release still ships must be re-indexed from the new
///   release's body (the entry currently holds the old release's content);
/// - a slug the new release dropped is no longer latest anywhere, so its entry
///   has to go.
///
/// Failures are logged and leave `needs_reindex` set, so an operator can see
/// what is stale and retry, rather than the drift being silent.
#[cfg(feature = "ssr")]
pub async fn reindex_promoted(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    source_id: &str,
    storage: &dyn crate::storage::client::StorageClient,
    search: Option<&dyn crate::search::client::SearchService>,
    rag: Option<&dyn crate::rag::service::RagService>,
    slugs: &[String],
) {
    for slug in slugs {
        let _reconciling = RECONCILING_SLUG.lock().await;
        let candidates = match repo.find_all_by_slug(slug).await {
            Ok(candidates) => candidates,
            Err(e) => {
                tracing::warn!(slug = %slug, "promotion reindex: cannot load document: {e}");
                continue;
            }
        };

        let latest = crate::db::repository::resolve_by_release(
            candidates,
            &crate::versioning::ReleasePins::default(),
        )
        .filter(|d| !d.is_archived);

        let Some(doc) = latest else {
            // Dropped by the promoted release: nothing is latest under this slug.
            delete_demoted_slug(release_repo, source_id, search, rag, slug).await;
            continue;
        };

        let targets = crate::indexing::IndexTargets { search, rag };

        // A hidden document must not be in either index: remove the entry the
        // previous latest copy left instead of indexing this one.
        if doc.is_hidden {
            let failures = crate::indexing::remove_everywhere(targets, slug).await;
            for failure in &failures {
                tracing::warn!(slug = %slug, "promotion reindex: removing hidden document failed: {failure}");
            }
            acknowledge_promoted(repo, release_repo, source_id, &doc, failures.is_empty()).await;
            continue;
        }

        let content = match storage.get_object(&doc.s3_key).await {
            Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            Ok(None) => {
                tracing::warn!(slug = %slug, "promotion reindex: body missing from storage");
                continue;
            }
            Err(e) => {
                tracing::warn!(slug = %slug, "promotion reindex: cannot read body: {e}");
                continue;
            }
        };

        let failures = crate::indexing::index_everywhere(targets, &doc, &content).await;
        for failure in &failures {
            tracing::warn!(slug = %slug, "promotion reindex: indexing failed: {failure}");
        }
        acknowledge_promoted(repo, release_repo, source_id, &doc, failures.is_empty()).await;
    }
}

/// After a promoted slug was reconciled: clear its stale flag and its backlog
/// entry, but only if every index took it (`ok`) and the document is still as
/// indexed. A write landing meanwhile (an ingest that may have failed to
/// index, another promotion) keeps both, so the next pass revisits the slug.
#[cfg(feature = "ssr")]
async fn acknowledge_promoted(
    repo: &dyn crate::db::repository::DocumentRepository,
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    source_id: &str,
    doc: &crate::db::models::Document,
    ok: bool,
) {
    if !ok {
        return;
    }
    let slug = &doc.slug;
    // Field-scoped and conditional, never a full write: replacing the document
    // from this stale snapshot would undo whatever landed meanwhile.
    match repo.clear_needs_reindex_if_unchanged(doc).await {
        Ok(true) => {
            // Known limitation: this pulls the slug from the backlog whichever
            // promotion added it, so with two overlapping promotions of one
            // source the earlier run can acknowledge the later one's entry.
            // Telling them apart needs a promotion generation; promotions are
            // rare manual operations, so it is accepted.
            if let Err(e) = release_repo.clear_reindex_pending(source_id, slug).await {
                tracing::warn!(slug = %slug, "promotion reindex: cannot acknowledge success: {e}");
            }
        }
        Ok(false) => {
            tracing::info!(slug = %slug, "promotion reindex: document changed meanwhile, left pending");
        }
        Err(e) => {
            tracing::warn!(slug = %slug, "promotion reindex: cannot clear needs_reindex: {e}");
        }
    }
}

#[cfg(feature = "ssr")]
async fn delete_demoted_slug(
    release_repo: &dyn crate::db::release_repository::ReleaseRepository,
    source_id: &str,
    search: Option<&dyn crate::search::client::SearchService>,
    rag: Option<&dyn crate::rag::service::RagService>,
    slug: &str,
) {
    let mut ok = true;
    if let Some(search) = search {
        if let Err(e) = search.delete_document(slug).await {
            tracing::warn!(slug, "promotion reindex: search delete failed: {e}");
            ok = false;
        }
    }
    if let Some(rag) = rag {
        if let Err(e) = rag.delete_document(slug).await {
            tracing::warn!(slug, "promotion reindex: RAG delete failed: {e}");
            ok = false;
        }
    }
    if ok {
        if let Err(e) = release_repo.clear_reindex_pending(source_id, slug).await {
            tracing::warn!(slug, "promotion reindex: cannot acknowledge delete: {e}");
        }
    }
}

/// Axum handler for `POST /api/v1/releases/promote`.
#[cfg(feature = "ssr")]
pub async fn promote_release_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<PromoteReleaseRequest>,
) -> Result<axum::Json<PromoteReleaseResponse>, AppError> {
    let audit = begin_release(
        &state,
        PublicationOperation::PromoteRelease,
        &request.source_id,
        &request.release,
        &request.service_token,
    )
    .await?;
    let result = process_promote_release(
        state.document_repo.as_ref(),
        state.release_repo.as_ref(),
        state.service_token_repo.as_ref(),
        state.service_token.as_deref(),
        request,
    )
    .await;
    // Start this before awaiting the audit: a client that disconnects there
    // would otherwise leave search and RAG on the previous release.
    if let Ok((response, affected)) = &result {
        spawn_promotion_reindex(&state, response.source_id.clone(), affected.clone());
    }
    let (response, _) = audit.complete(result, |_| None).await?;

    Ok(axum::Json(response))
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use chrono::Utc;

    use super::*;
    use crate::db::models::Document;
    use crate::db::release_repository::{
        ReleaseDocumentExpectation, ReleaseRepository, SourceRelease,
    };
    use crate::search::client::{SearchDocument, SearchHit, SearchService};

    fn document(slug: &str, release: &str, content_hash: &str) -> Document {
        Document {
            slug: slug.to_string(),
            title: slug.to_string(),
            summary: None,
            s3_key: format!("docs/{release}/{slug}.md"),
            access_level: "public".to_string(),
            is_draft: false,
            service_owner: "platform".to_string(),
            last_updated: Utc::now(),
            tags: vec![],
            links_out: vec![],
            backlinks: vec![],
            parent_slug: None,
            order: 0,
            is_hidden: false,
            content_hash: Some(content_hash.to_string()),
            metadata_hash: Some("metadata".to_string()),
            is_archived: false,
            source_path: Some(format!("{slug}.md")),
            source_id: Some("source".to_string()),
            release: Some(release.to_string()),
            is_latest: false,
            needs_reindex: false,
            skip_rag: false,
        }
    }

    fn expectation(slug: &str, content_hash: &str) -> ReleaseDocumentExpectation {
        ReleaseDocumentExpectation {
            slug: slug.to_string(),
            source_path: format!("{slug}.md"),
            content_hash: content_hash.to_string(),
            metadata_hash: Some("metadata".to_string()),
        }
    }

    #[test]
    fn finalization_detects_missing_or_stale_documents() {
        let expected = vec![expectation("guide", "new"), expectation("api", "current")];
        let documents = vec![document("guide", "2.0.0", "old")];

        assert_eq!(
            incomplete_release_documents(&expected, &documents),
            vec!["guide".to_string(), "api".to_string()]
        );
    }

    #[test]
    fn finalization_accepts_the_exact_staged_snapshot() {
        let expected = vec![expectation("guide", "current")];
        let documents = vec![document("guide", "2.0.0", "current")];

        assert!(incomplete_release_documents(&expected, &documents).is_empty());
    }

    #[test]
    fn promotion_scope_check_covers_every_document_in_the_release() {
        let documents = vec![
            document("team/guide", "2.0.0", "a"),
            document("other/private", "2.0.0", "b"),
        ];

        // Refused without naming the page, which was read from the server.
        assert!(matches!(
            ensure_documents_in_scope(&documents, &["team/*".to_string()]),
            Err(AppError::Forbidden(message)) if !message.contains("other/private")
        ));
        assert!(ensure_documents_in_scope(&documents, &["*".to_string()]).is_ok());
    }

    #[derive(Default)]
    struct RecordingReleaseRepo {
        cleared: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ReleaseRepository for RecordingReleaseRepo {
        async fn stage(
            &self,
            _: &str,
            _: &str,
            _: &[ReleaseDocumentExpectation],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn find(&self, _: &str, _: &str) -> Result<Option<SourceRelease>, AppError> {
            Ok(None)
        }
        async fn finalize(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn list_by_source(&self, _: &str) -> Result<Vec<SourceRelease>, AppError> {
            Ok(vec![])
        }
        async fn is_release_managed(&self, _: &str) -> Result<bool, AppError> {
            Ok(true)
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
        async fn clear_reindex_pending(&self, _: &str, slug: &str) -> Result<(), AppError> {
            self.cleared.lock().unwrap().push(slug.to_string());
            Ok(())
        }
    }

    struct DeletingSearch {
        fail: AtomicBool,
    }

    #[async_trait]
    impl SearchService for DeletingSearch {
        async fn index_document(&self, _: &SearchDocument) -> Result<(), AppError> {
            Ok(())
        }
        async fn delete_document(&self, _: &str) -> Result<(), AppError> {
            if self.fail.load(Ordering::Relaxed) {
                Err(AppError::Internal("search unavailable".into()))
            } else {
                Ok(())
            }
        }
        async fn search(
            &self,
            _: &str,
            _: Option<&[String]>,
            _: bool,
        ) -> Result<Vec<SearchHit>, AppError> {
            Ok(vec![])
        }
        async fn configure_index(&self) -> Result<(), AppError> {
            Ok(())
        }
        async fn health_check(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn demoted_slug_backlog_is_cleared_only_after_successful_delete() {
        let release_repo = RecordingReleaseRepo::default();
        let search = DeletingSearch {
            fail: AtomicBool::new(true),
        };

        delete_demoted_slug(&release_repo, "source", Some(&search), None, "docs/removed").await;
        assert!(release_repo.cleared.lock().unwrap().is_empty());

        search.fail.store(false, Ordering::Relaxed);
        delete_demoted_slug(&release_repo, "source", Some(&search), None, "docs/removed").await;
        assert_eq!(
            &*release_repo.cleared.lock().unwrap(),
            &["docs/removed".to_string()]
        );
    }

    /// Answers the guarded clear with `matches` and records both kinds of clear.
    struct AckRepo {
        matches: bool,
        conditional: Mutex<Vec<String>>,
        unconditional: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl crate::db::repository::DocumentRepository for AckRepo {
        async fn create_or_update(&self, _: Document) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_slug(&self, _: &str) -> Result<Option<Document>, AppError> {
            Ok(None)
        }
        async fn find_by_slugs(&self, _: &[String]) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn list_all(&self) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn list_by_access_levels(
            &self,
            _: Option<&[String]>,
            _: bool,
            _: &crate::versioning::ReleasePins,
        ) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn update_backlinks(
            &self,
            _: &str,
            _: &[String],
            _: &[String],
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_slug_prefix(&self, _: &str) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn set_archived(&self, _: &str, _: Option<&str>, _: bool) -> Result<(), AppError> {
            Ok(())
        }
        async fn rename_slug(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_source_path(&self, _: &str) -> Result<Option<Document>, AppError> {
            Ok(None)
        }
        async fn find_all_by_source_id(&self, _: &str) -> Result<Vec<Document>, AppError> {
            Ok(vec![])
        }
        async fn clear_needs_reindex(&self, slug: &str, _: Option<&str>) -> Result<(), AppError> {
            self.unconditional.lock().unwrap().push(slug.to_string());
            Ok(())
        }
        async fn clear_needs_reindex_if_unchanged(
            &self,
            snapshot: &Document,
        ) -> Result<bool, AppError> {
            self.conditional.lock().unwrap().push(snapshot.slug.clone());
            Ok(self.matches)
        }
    }

    #[tokio::test]
    async fn promotion_acknowledges_only_a_document_unchanged_since_its_snapshot() {
        let mut indexed = document("docs/a", "2.0.0", "sha256:a");
        indexed.needs_reindex = true;

        // An ingest landed meanwhile (and may have failed): keep the flag and
        // the backlog entry.
        let repo = AckRepo {
            matches: false,
            conditional: Mutex::default(),
            unconditional: Mutex::default(),
        };
        let release_repo = RecordingReleaseRepo::default();
        acknowledge_promoted(&repo, &release_repo, "source", &indexed, true).await;
        assert!(repo.unconditional.lock().unwrap().is_empty());
        assert_eq!(*repo.conditional.lock().unwrap(), vec!["docs/a"]);
        assert!(release_repo.cleared.lock().unwrap().is_empty());

        // Unchanged: cleared, and the backlog entry acknowledged.
        let repo = AckRepo {
            matches: true,
            conditional: Mutex::default(),
            unconditional: Mutex::default(),
        };
        acknowledge_promoted(&repo, &release_repo, "source", &indexed, true).await;
        assert_eq!(*release_repo.cleared.lock().unwrap(), vec!["docs/a"]);

        // Indexing failed: nothing is acknowledged.
        let release_repo = RecordingReleaseRepo::default();
        acknowledge_promoted(&repo, &release_repo, "source", &indexed, false).await;
        assert!(release_repo.cleared.lock().unwrap().is_empty());
    }
}
