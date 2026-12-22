//! Delivery completion for `lekton-sync` (ADR-0001).
//!
//! After a sync, `lekton-sync` reads the change descriptions since the
//! source's last sync reference, collects the `Lekton-Delivery:` trailers and
//! reports them here. Matching pending deliveries are completed; anything else
//! is reported back as skipped, so retries are safe.

use serde::{Deserialize, Serialize};

use crate::api::feedback_audit::FeedbackAudit;
use crate::api::source_binding::{bindings, ensure_publisher};
use crate::api::token_validation::{resolve_service_token, ResolvedServiceToken};
use crate::db::audit_repository::{AuditRepository, FeedbackAction, Outcome};
use crate::db::documentation_feedback_models::{DeliveryCompletion, SyncReference};
use crate::db::documentation_feedback_repository::DocumentationFeedbackRepository;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::db::source_token_repository::SourceTokenRepository;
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
async fn writable_token(
    tokens: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    raw_token: &str,
) -> Result<ResolvedServiceToken, AppError> {
    let token = resolve_service_token(tokens, legacy_token, raw_token).await?;
    if !token.can_write {
        return Err(AppError::Forbidden(
            "Token does not have write permission".into(),
        ));
    }
    Ok(token)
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
    bindings: Option<&dyn SourceTokenRepository>,
    legacy_token: Option<&str>,
    request: LastSyncRequest,
) -> Result<LastSyncResponse, AppError> {
    let token = writable_token(tokens, legacy_token, &request.service_token).await?;
    let source_id = required_source_id(&request.source_id)?;
    ensure_publisher(bindings, tokens, source_id, token.id.as_deref()).await?;
    Ok(LastSyncResponse {
        reference: repo.last_sync_reference(source_id).await?,
    })
}

pub async fn process_complete_deliveries(
    repo: &dyn DocumentationFeedbackRepository,
    tokens: &dyn ServiceTokenRepository,
    bindings: Option<&dyn SourceTokenRepository>,
    legacy_token: Option<&str>,
    audit_repo: &dyn AuditRepository,
    request: CompleteDeliveriesRequest,
) -> Result<CompleteDeliveriesResponse, AppError> {
    let token = resolve_service_token(tokens, legacy_token, &request.service_token).await?;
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
    if let Err(error) = ensure_publisher(bindings, tokens, source_id, token.id.as_deref()).await {
        if matches!(error, AppError::Forbidden(_)) {
            audit.finish(Outcome::Denied, None).await;
        }
        return Err(error);
    }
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
    let mut had_conflict = false;
    for id in ids {
        match complete_one(repo, id, &completion, bindings.is_some(), audit.clone()).await? {
            CompleteOutcome::Completed => response.completed.push(id.to_string()),
            CompleteOutcome::Skipped(reason) => response.skipped.push(SkippedDelivery {
                id: id.to_string(),
                reason,
            }),
            CompleteOutcome::Conflicted(reason) => {
                had_conflict = true;
                response.skipped.push(SkippedDelivery {
                    id: id.to_string(),
                    reason,
                });
            }
        }
    }

    // Stored last, and only if no delivery exhausted conflict retries, so the
    // next sync rescans from the previous reference instead of dropping it.
    if !had_conflict {
        if let Some(reference) = request.reference {
            repo.record_sync_reference(source_id, reference, &token_name)
                .await?;
        }
    }
    Ok(response)
}

enum CompleteOutcome {
    Completed,
    Skipped(String),
    Conflicted(String),
}

/// Complete one delivery. Returns why it was skipped or conflicted, if it was.
async fn complete_one(
    repo: &dyn DocumentationFeedbackRepository,
    delivery_id: &str,
    completion: &DeliveryCompletion,
    own_source_only: bool,
    mut audit: FeedbackAudit<'_>,
) -> Result<CompleteOutcome, AppError> {
    for attempt in 0..SAVE_ATTEMPTS {
        let Some(mut item) = repo.find_by_delivery_id(delivery_id).await? else {
            return Ok(CompleteOutcome::Skipped("unknown delivery".into()));
        };
        audit.target(&item.id);
        if let Some(delivery) = item.deliveries.iter().find(|d| d.id == delivery_id) {
            audit.delivery(&delivery.id);
            // Otherwise a token could complete any delivery by naming its own source.
            if own_source_only && completion.source_id.as_ref() != Some(&delivery.source_id) {
                audit.finish(Outcome::Rejected, None).await;
                return Ok(CompleteOutcome::Skipped(
                    "delivery belongs to another source".into(),
                ));
            }
        }
        match item.complete_delivery(delivery_id, completion.clone()) {
            Ok(()) => {}
            Err(AppError::BadRequest(reason) | AppError::NotFound(reason)) => {
                audit.finish(Outcome::Rejected, None).await;
                return Ok(CompleteOutcome::Skipped(reason));
            }
            Err(e) => return Err(e),
        }
        if attempt == 0 {
            audit.request().await?;
        }
        match repo.save_if_unchanged(item).await {
            Ok(true) => {
                audit.finish(Outcome::Applied, None).await;
                return Ok(CompleteOutcome::Completed);
            }
            Ok(false) => continue,
            Err(e) => {
                audit.finish(Outcome::Unknown, None).await;
                return Err(e);
            }
        }
    }
    audit.finish(Outcome::Conflict, None).await;
    Ok(CompleteOutcome::Conflicted(
        "the feedback item kept changing; retry".into(),
    ))
}

/// Axum handler for `POST /api/v1/deliveries/last-sync`.
pub async fn last_sync_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<LastSyncRequest>,
) -> Result<axum::Json<LastSyncResponse>, AppError> {
    process_last_sync(
        state.documentation_feedback_repo.as_ref(),
        state.service_token_repo.as_ref(),
        bindings(&state),
        state.service_token.as_deref(),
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
        bindings(&state),
        state.service_token.as_deref(),
        state.audit_repo.as_ref(),
        request,
    )
    .await
    .map(axum::Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::audit_repository::{
        AccessEvent, AuditEvent, AuditFilter, AuditPage, AuditRecord, FeedbackEvent,
    };
    use crate::db::documentation_feedback_models::{
        DeliveryStatus, DocumentationFeedback, DocumentationFeedbackKind,
        DocumentationFeedbackStatus, FeedbackDelivery,
    };
    use crate::db::documentation_feedback_repository::{
        DocumentationFeedbackListParams, DocumentationFeedbackPage,
    };
    use crate::db::service_token_models::ServiceToken;
    use async_trait::async_trait;
    use std::sync::Mutex;

    struct ConflictingRepo {
        item: DocumentationFeedback,
        recorded_refs: Mutex<Vec<SyncReference>>,
    }

    #[async_trait]
    impl DocumentationFeedbackRepository for ConflictingRepo {
        async fn create(&self, _: DocumentationFeedback) -> Result<(), AppError> {
            unreachable!()
        }
        async fn find_by_id(&self, _: &str) -> Result<Option<DocumentationFeedback>, AppError> {
            unreachable!()
        }
        async fn search(
            &self,
            _: &str,
            _: Option<DocumentationFeedbackKind>,
            _: Option<DocumentationFeedbackStatus>,
            _: usize,
            _: Option<&str>,
        ) -> Result<Vec<DocumentationFeedback>, AppError> {
            unreachable!()
        }
        async fn list(
            &self,
            _: DocumentationFeedbackListParams,
        ) -> Result<DocumentationFeedbackPage, AppError> {
            unreachable!()
        }
        async fn resolve(&self, _: &str, _: Option<String>) -> Result<(), AppError> {
            unreachable!()
        }
        async fn mark_duplicate(
            &self,
            _: &str,
            _: &str,
            _: Option<String>,
        ) -> Result<(), AppError> {
            unreachable!()
        }
        async fn find_by_delivery_id(
            &self,
            delivery_id: &str,
        ) -> Result<Option<DocumentationFeedback>, AppError> {
            if self.item.deliveries.iter().any(|d| d.id == delivery_id) {
                Ok(Some(self.item.clone()))
            } else {
                Ok(None)
            }
        }
        async fn save_if_unchanged(&self, _: DocumentationFeedback) -> Result<bool, AppError> {
            // Simulate continuous concurrent modification causing conflict exhaustion.
            Ok(false)
        }
        async fn reopen_stale_claims(&self, _: chrono::DateTime<Utc>) -> Result<u64, AppError> {
            unreachable!()
        }
        async fn last_sync_reference(&self, _: &str) -> Result<Option<SyncReference>, AppError> {
            unreachable!()
        }
        async fn record_sync_reference(
            &self,
            _: &str,
            reference: SyncReference,
            _: &str,
        ) -> Result<(), AppError> {
            self.recorded_refs.lock().unwrap().push(reference);
            Ok(())
        }
    }

    struct EmptyTokens;

    #[async_trait]
    impl ServiceTokenRepository for EmptyTokens {
        async fn limit_unlimited_pat(
            &self,
            _: &str,
            _: &[crate::auth::authorization::Grant],
            _: Option<&[String]>,
            _: bool,
        ) -> Result<bool, AppError> {
            unimplemented!()
        }
        async fn create(&self, _: ServiceToken) -> Result<(), AppError> {
            unreachable!()
        }
        async fn find_by_hash(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(None)
        }
        async fn find_by_name(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn find_by_id(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn list_all(&self) -> Result<Vec<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn deactivate(&self, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
        async fn touch_last_used(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn check_scope_overlap(
            &self,
            _: &[String],
            _: Option<&str>,
        ) -> Result<bool, AppError> {
            unreachable!()
        }
        async fn set_active(&self, _: &str, _: bool) -> Result<(), AppError> {
            unreachable!()
        }
        async fn list_by_user_id(&self, _: &str) -> Result<Vec<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn list_pats_paginated(
            &self,
            _: u64,
            _: u64,
        ) -> Result<(Vec<ServiceToken>, u64), AppError> {
            unreachable!()
        }
        async fn delete_pat(&self, _: &str, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct StubAudit(Mutex<Vec<FeedbackEvent>>);

    #[async_trait]
    impl AuditRepository for StubAudit {
        async fn append(&self, _: AuditEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_access(&self, _: AccessEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_feedback(&self, event: FeedbackEvent) -> Result<(), AppError> {
            self.0.lock().unwrap().push(event);
            Ok(())
        }
        async fn history(
            &self,
            _: AuditFilter,
            _: Option<String>,
        ) -> Result<AuditPage<AuditRecord>, AppError> {
            unreachable!()
        }
        async fn role_history(
            &self,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
        ) -> Result<AuditPage, AppError> {
            unreachable!()
        }
    }

    use chrono::Utc;

    #[tokio::test]
    async fn conflict_exhaustion_does_not_advance_last_sync_reference() {
        let mut item = DocumentationFeedback {
            id: "df_conflict".into(),
            kind: DocumentationFeedbackKind::MissingInfo,
            status: DocumentationFeedbackStatus::Open,
            title: "t".into(),
            summary: "s".into(),
            related_resources: vec![],
            search_queries: vec![],
            created_by: "reporter".into(),
            created_at: Utc::now(),
            duplicate_of: None,
            resolution_note: None,
            related_feedback_ids: vec![],
            user_goal: None,
            missing_information: None,
            impact: None,
            suggested_target_resource: None,
            target_resource_uri: None,
            problem_summary: None,
            proposal: None,
            supporting_resources: vec![],
            expected_benefit: None,
            revision: 0,
            claimed_by: None,
            claimed_at: None,
            deliveries: vec![],
        };
        item.claim("agent", Utc::now()).unwrap();
        item.add_delivery(
            "agent",
            FeedbackDelivery {
                id: "lkd_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                source_id: "docs".into(),
                status: DeliveryStatus::Pending,
                pull_request_url: None,
                created_by: "agent".into(),
                created_at: Utc::now(),
                completion: None,
            },
        )
        .unwrap();
        item.submit_for_review("agent").unwrap();

        let repo = ConflictingRepo {
            item,
            recorded_refs: Mutex::new(vec![]),
        };
        let audit = StubAudit::default();
        let response = process_complete_deliveries(
            &repo,
            &EmptyTokens,
            None,
            Some("legacy-tok"),
            &audit,
            CompleteDeliveriesRequest {
                service_token: "legacy-tok".into(),
                source_id: "docs".into(),
                reference: Some(SyncReference {
                    kind: "git-commit".into(),
                    value: "sha123".into(),
                }),
                delivery_ids: vec!["lkd_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()],
            },
        )
        .await
        .unwrap();

        assert!(response.completed.is_empty());
        assert_eq!(response.skipped.len(), 1);
        assert!(repo.recorded_refs.lock().unwrap().is_empty());
        let outcomes: Vec<Outcome> = audit.0.lock().unwrap().iter().map(|e| e.outcome).collect();
        assert_eq!(outcomes, vec![Outcome::Requested, Outcome::Conflict]);
    }
}
