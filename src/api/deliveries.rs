//! Delivery completion for `lekton-sync` (ADR-0001).
//!
//! After a sync, `lekton-sync` reads the change descriptions since the
//! source's last sync reference, collects the `Lekton-Delivery:` trailers and
//! reports them here. Matching pending deliveries are completed; anything else
//! is reported back as skipped, so retries are safe.

use serde::{Deserialize, Serialize};

use crate::api::feedback_audit::FeedbackAudit;
use crate::db::audit_repository::{AuditRepository, FeedbackAction, Outcome};
use crate::db::documentation_feedback_models::{DeliveryCompletion, SyncReference};
use crate::db::documentation_feedback_repository::DocumentationFeedbackRepository;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::error::AppError;

/// Most delivery ids accepted in one completion call.
const MAX_DELIVERY_IDS: usize = 500;
/// Longest accepted reference type or value.
const MAX_REFERENCE_LEN: usize = 256;
/// Attempts per delivery when the item changes concurrently.
const SAVE_ATTEMPTS: usize = 3;

/// Request body for `POST /api/v1/deliveries/last-sync`.
#[derive(Debug, Deserialize)]
pub struct LastSyncRequest {
    pub service_token: String,
    pub source_id: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct LastSyncResponse {
    /// `None` until a sync of the source has reported one.
    pub reference: Option<SyncReference>,
}

/// Request body for `POST /api/v1/deliveries/complete`.
#[derive(Debug, Deserialize)]
pub struct CompleteDeliveriesRequest {
    pub service_token: String,
    pub source_id: String,
    /// Where this sync stopped; the next sync scans from here.
    #[serde(default)]
    pub reference: Option<SyncReference>,
    /// Ids read from `Lekton-Delivery:` trailers.
    #[serde(default)]
    pub delivery_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct CompleteDeliveriesResponse {
    pub completed: Vec<String>,
    pub skipped: Vec<SkippedDelivery>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct SkippedDelivery {
    pub id: String,
    pub reason: String,
}

/// Resolve the token and require write access, as for document upload.
async fn writable_token_name(
    tokens: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    raw_token: &str,
) -> Result<String, AppError> {
    let token =
        crate::api::token_validation::resolve_service_token(tokens, legacy_token, raw_token)
            .await?;
    if !token.can_write {
        return Err(AppError::Forbidden(
            "Token does not have write permission".into(),
        ));
    }
    Ok(token.name)
}

fn required_source_id(source_id: &str) -> Result<&str, AppError> {
    let source_id = source_id.trim();
    if source_id.is_empty() {
        return Err(AppError::BadRequest("source_id is required".into()));
    }
    Ok(source_id)
}

pub async fn process_last_sync(
    repo: &dyn DocumentationFeedbackRepository,
    tokens: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    request: LastSyncRequest,
) -> Result<LastSyncResponse, AppError> {
    writable_token_name(tokens, legacy_token, &request.service_token).await?;
    let source_id = required_source_id(&request.source_id)?;
    Ok(LastSyncResponse {
        reference: repo.last_sync_reference(source_id).await?,
    })
}

pub async fn process_complete_deliveries(
    repo: &dyn DocumentationFeedbackRepository,
    tokens: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    audit_repo: &dyn AuditRepository,
    request: CompleteDeliveriesRequest,
) -> Result<CompleteDeliveriesResponse, AppError> {
    let token = crate::api::token_validation::resolve_service_token(
        tokens,
        legacy_token,
        &request.service_token,
    )
    .await?;
    let token_name = token.name;
    let audit = FeedbackAudit::new(
        audit_repo,
        &token_name,
        "rest",
        FeedbackAction::SyncDelivery,
    );
    if !token.can_write {
        audit.finish(Outcome::Denied, None).await;
        return Err(AppError::Forbidden(
            "Token does not have write permission".into(),
        ));
    }
    let source_id = required_source_id(&request.source_id)?;
    if request.delivery_ids.len() > MAX_DELIVERY_IDS {
        return Err(AppError::BadRequest(format!(
            "At most {MAX_DELIVERY_IDS} delivery ids per call"
        )));
    }
    if let Some(reference) = &request.reference {
        let valid = |part: &str| !part.trim().is_empty() && part.len() <= MAX_REFERENCE_LEN;
        if !valid(&reference.kind) || !valid(&reference.value) {
            return Err(AppError::BadRequest(format!(
                "reference type and value must be non-empty and at most {MAX_REFERENCE_LEN} characters"
            )));
        }
    }

    let completion = DeliveryCompletion {
        completed_by: token_name.clone(),
        source_id: Some(source_id.to_string()),
        reference: request.reference.clone(),
        completed_at: chrono::Utc::now(),
        note: None,
    };
    let mut ids: Vec<&str> = request
        .delivery_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort_unstable();
    ids.dedup();

    let mut response = CompleteDeliveriesResponse {
        completed: vec![],
        skipped: vec![],
    };
    for id in ids {
        match complete_one(repo, id, &completion, audit.clone()).await? {
            None => response.completed.push(id.to_string()),
            Some(reason) => response.skipped.push(SkippedDelivery {
                id: id.to_string(),
                reason,
            }),
        }
    }

    // Stored last, so a failed call is rescanned from the previous reference.
    if let Some(reference) = request.reference {
        repo.record_sync_reference(source_id, reference, &token_name)
            .await?;
    }
    Ok(response)
}

/// Complete one delivery. Returns why it was skipped, if it was.
async fn complete_one(
    repo: &dyn DocumentationFeedbackRepository,
    delivery_id: &str,
    completion: &DeliveryCompletion,
    mut audit: FeedbackAudit<'_>,
) -> Result<Option<String>, AppError> {
    for attempt in 0..SAVE_ATTEMPTS {
        let Some(mut item) = repo.find_by_delivery_id(delivery_id).await? else {
            return Ok(Some("unknown delivery".into()));
        };
        audit.target(&item.id);
        if let Some(delivery) = item.deliveries.iter().find(|d| d.id == delivery_id) {
            audit.delivery(&delivery.id);
        }
        match item.complete_delivery(delivery_id, completion.clone()) {
            Ok(()) => {}
            Err(AppError::BadRequest(reason) | AppError::NotFound(reason)) => {
                audit.finish(Outcome::Rejected, None).await;
                return Ok(Some(reason));
            }
            Err(e) => return Err(e),
        }
        if attempt == 0 {
            audit.request().await?;
        }
        match repo.save_if_unchanged(item).await {
            Ok(true) => {
                audit.finish(Outcome::Applied, None).await;
                return Ok(None);
            }
            Ok(false) => continue,
            Err(e) => {
                audit.finish(Outcome::Unknown, None).await;
                return Err(e);
            }
        }
    }
    audit.finish(Outcome::Conflict, None).await;
    Ok(Some("the feedback item kept changing; retry".into()))
}

/// Axum handler for `POST /api/v1/deliveries/last-sync`.
pub async fn last_sync_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<LastSyncRequest>,
) -> Result<axum::Json<LastSyncResponse>, AppError> {
    process_last_sync(
        state.documentation_feedback_repo.as_ref(),
        state.service_token_repo.as_ref(),
        Some(&state.service_token),
        request,
    )
    .await
    .map(axum::Json)
}

/// Axum handler for `POST /api/v1/deliveries/complete`.
pub async fn complete_deliveries_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<CompleteDeliveriesRequest>,
) -> Result<axum::Json<CompleteDeliveriesResponse>, AppError> {
    process_complete_deliveries(
        state.documentation_feedback_repo.as_ref(),
        state.service_token_repo.as_ref(),
        Some(&state.service_token),
        state.audit_repo.as_ref(),
        request,
    )
    .await
    .map(axum::Json)
}
