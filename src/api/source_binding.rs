//! Which service token may publish a documentation source.
//!
//! A source with no active token accepts any token whose scopes match, and is
//! bound to the first one that publishes and covers all its pages. From then
//! on other tokens are refused until someone managing the source adds them.
//! Active only with the source registry, whose panel manages the bindings.

use crate::api::publication_audit::PublicationAudit;
use crate::api::source_audit::SourceAudit;
use crate::api::token_validation::ResolvedServiceToken;
use crate::app::AppState;
use crate::auth::authorization::Scope;
use crate::db::audit_repository::{Channel, Outcome, PublicationOperation, SourceOperation};
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::db::source_token_repository::SourceTokenRepository;
use crate::error::AppError;

/// The bindings to enforce, or `None` when the source registry is off.
pub(crate) fn bindings(state: &AppState) -> Option<&dyn SourceTokenRepository> {
    state
        .features
        .sources
        .then_some(state.source_token_repo.as_ref())
}

/// Deactivated tokens hold nothing: a source left without an active token is
/// bound to the next one that publishes it.
async fn any_active(tokens: &dyn ServiceTokenRepository, ids: &[String]) -> Result<bool, AppError> {
    for id in ids {
        if tokens.find_by_id(id).await?.is_some_and(|t| t.is_active) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuse a token when the source is bound to others. `token_id` is `None`
/// for the shared environment token, which can never be bound.
pub(crate) async fn ensure_publisher(
    bindings: Option<&dyn SourceTokenRepository>,
    tokens: &dyn ServiceTokenRepository,
    source_id: &str,
    token_id: Option<&str>,
) -> Result<(), AppError> {
    let Some(bindings) = bindings else {
        return Ok(());
    };
    let bound = bindings.find(source_id).await?;
    if token_id.is_some_and(|id| bound.iter().any(|b| b == id))
        || !any_active(tokens, &bound).await?
    {
        return Ok(());
    }
    Err(AppError::Forbidden(format!(
        "Source '{source_id}' is published by another service token. Ask a \
         maintainer of the source or a Super Admin to add this token to it \
         under Admin > Sources"
    )))
}

/// [`ensure_publisher`] for an import, recording a refusal in the Audit Log.
/// Once the source publishes releases the import must name one, as `sync`
/// demands: an unversioned copy would compete with the page of `latest`.
pub(crate) async fn authorize_import(
    state: &AppState,
    token: &ResolvedServiceToken,
    source_id: &str,
    release: Option<&str>,
) -> Result<(), AppError> {
    let result = ensure_publisher(
        bindings(state),
        state.service_token_repo.as_ref(),
        source_id,
        token.id.as_deref(),
    )
    .await;
    if matches!(result, Err(AppError::Forbidden(_))) {
        PublicationAudit::new(
            state.audit_repo.as_ref(),
            token.id.as_deref().unwrap_or("legacy"),
            PublicationOperation::Ingest,
            source_id,
            release,
        )
        .finish(Outcome::Denied, None)
        .await;
    }
    result?;
    if release.is_none() && state.release_repo.is_release_managed(source_id).await? {
        return Err(AppError::BadRequest(format!(
            "source '{source_id}' is release-managed; --version is required"
        )));
    }
    Ok(())
}

/// Bind a source without an active token to the one that just published it.
/// The publication has already succeeded, so a failure here is only logged:
/// the next one tries again.
pub(crate) async fn claim_source(
    state: &AppState,
    source_id: &str,
    token_id: Option<&str>,
    scopes: &[String],
) {
    if let Err(error) = try_claim(state, source_id, token_id, scopes).await {
        tracing::error!(source_id, %error, "Cannot bind the source to its service token");
    }
}

async fn try_claim(
    state: &AppState,
    source_id: &str,
    token_id: Option<&str>,
    scopes: &[String],
) -> Result<(), AppError> {
    let (Some(bindings), Some(token_id)) = (bindings(state), token_id) else {
        return Ok(());
    };
    // Permissions cannot name such a source, so nobody could manage it.
    if !Scope::Source(source_id.to_owned()).is_well_formed() {
        return Ok(());
    }
    let bound = bindings.find(source_id).await?;
    if bound.iter().any(|id| id == token_id)
        || any_active(state.service_token_repo.as_ref(), &bound).await?
    {
        return Ok(());
    }
    // A token for part of the source must not lock out the one for the rest.
    let pages = state.document_repo.find_all_by_source_id(source_id).await?;
    if pages.is_empty() || crate::api::releases::ensure_documents_in_scope(&pages, scopes).is_err()
    {
        return Ok(());
    }
    let mut audit = SourceAudit::new(
        state.audit_repo.as_ref(),
        token_id,
        SourceOperation::AddToken,
    )
    .channel(Channel::Rest);
    audit.target(source_id);
    audit.token(token_id);
    audit.request().await?;
    let claimed = bindings.claim(source_id, &bound, token_id).await;
    audit
        .finish(match &claimed {
            Ok(true) => Outcome::Applied,
            Ok(false) => Outcome::Conflict,
            Err(_) => Outcome::Unknown,
        })
        .await;
    claimed.map(|_| ())
}
